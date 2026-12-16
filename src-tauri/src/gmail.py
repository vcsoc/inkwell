"""One provider operation. JSON over private pipes, never command arguments."""
import email.policy
import imaplib
import poplib
import smtplib
from contextlib import closing
from email.message import EmailMessage
from email.utils import formatdate, make_msgid
import json
import re
import ssl
import sys
from email.parser import BytesParser
from html.parser import HTMLParser


class Text(HTMLParser):
    def __init__(self):
        super().__init__()
        self.parts = []
        self.skip = 0

    def handle_starttag(self, tag, attrs):
        if tag in ('script', 'style', 'head'):
            self.skip += 1
        elif tag in ('br', 'div', 'p', 'tr', 'li'):
            self.parts.append('\n')

    def handle_endtag(self, tag):
        if tag in ('script', 'style', 'head'):
            self.skip = max(0, self.skip - 1)

    def handle_data(self, data):
        if not self.skip:
            self.parts.append(data)


def body(message):
    part = message.get_body(preferencelist=('plain', 'html'))
    if not part:
        return 'No readable text part.'
    try:
        text = part.get_content()
    except LookupError:
        text = part.get_payload(decode=True).decode('utf8', 'replace')
    if part.get_content_type() == 'text/html':
        parser = Text()
        parser.feed(text)
        text = ''.join(parser.parts)
    return text.strip()[:500000]


def read(client, offset, uid, validity):
    status, counts = client.select('INBOX', readonly=True)
    if status != 'OK':
        raise ValueError()
    stamp = int(client.response('UIDVALIDITY')[1][0])
    if uid:
        if stamp != validity:
            return {'error': 'Inbox changed. Refresh and reopen this message.'}
        status, data = client.uid('FETCH', str(uid), '(UID BODY.PEEK[]<0.2097152>)')
        if status == 'OK':
            for record in data:
                if isinstance(record, tuple) and re.search(rb'\bUID (\d+)', record[0])[1] == str(uid).encode():
                    raw = record[1]
                    text = body(BytesParser(policy=email.policy.default).parsebytes(raw))
                    return {'text': text, 'limited': len(raw) >= 2097152 or len(text) == 500000}
        return {'error': 'Message unavailable. Refresh the inbox.'}
    total = int(counts[0])
    end = total - offset
    rows = []
    if end > 0:
        status, data = client.fetch(f'{max(1, end-39)}:{end}', '(UID FLAGS BODY.PEEK[HEADER.FIELDS (FROM SUBJECT DATE)])')
        if status != 'OK':
            raise ValueError()
        for record in data:
            if not isinstance(record, tuple):
                continue
            meta, raw = record
            message = BytesParser(policy=email.policy.default).parsebytes(raw, headersonly=True)
            row = {'uid': int(re.search(rb'\bUID (\d+)', meta)[1]), 'unread': b'\\Seen' not in imaplib.ParseFlags(meta)}
            for field in ('from', 'subject', 'date'):
                try:
                    row[field] = str(message.get(field, ''))[:1000]
                except (ValueError, IndexError, UnicodeError):
                    row[field] = ''
            rows.append(row)
    return {'rows': sorted(rows, key=lambda row: -row['uid']), 'total': total, 'validity': stamp}


def pop_read(client, request):
    # Message numbers can change between connections. Resolve by UIDL each time.
    ids = {key.decode('ascii'): int(num) for num, key in
           (entry.split() for entry in client.uidl()[1])}
    uid = request['uid']
    if uid:
        if uid not in ids:
            return {'error': 'Message unavailable. Refresh the inbox.'}
        raw = b'\r\n'.join(client.retr(ids[uid])[1])
        text = body(BytesParser(policy=email.policy.default).parsebytes(raw))
        return {'text': text, 'limited': len(text) == 500000}
    start = request['offset']
    rows = []
    for key in sorted(ids, key=ids.get, reverse=True)[start:start+40]:
        try:
            lines = client.top(ids[key], 0)[1]
        except poplib.error_proto:
            lines = client.retr(ids[key])[1]
        msg = BytesParser(policy=email.policy.default).parsebytes(b'\r\n'.join(lines), headersonly=True)
        rows.append(dict(uid=key, **{k: str(msg.get(k, ''))[:1000] for k in ('from', 'subject', 'date')}))
    return {'rows': rows, 'total': len(ids)}


def endpoint(config):
    host = config['host'].strip()
    port = int(config['port'])
    if not re.fullmatch(r'[a-zA-Z0-9.:-]+', host) or not 1 <= port <= 65535:
        raise ValueError()
    if config['security'] not in ('tls', 'starttls'):
        raise ValueError()
    return host, port, config['security'] == 'tls'


def smtp(request, config, context):
    host, port, tls = endpoint(config)
    server = smtplib.SMTP_SSL(host, port, timeout=20, context=context) if tls else smtplib.SMTP(host, port, timeout=20)
    with closing(server):
        if not tls:
            server.starttls(context=context)
        server.login(config['user'], config['password'])
        if request['action'] == 'send':
            draft = request['message']
            msg = EmailMessage()
            msg['From'] = request['email']
            msg['To'] = draft['to']
            msg['Date'] = formatdate(localtime=True)
            msg['Message-ID'] = make_msgid()
            msg['Subject'] = draft['subject']
            msg.set_content(draft['body'])
            if len(msg['To'].addresses) != 1 or msg['To'].defects:
                return {'error': 'Enter one valid recipient.'}
            server.send_message(msg)
            return {'sent': True}


def run(request):
    settings = request.get('settings') or {'protocol': 'imap', 'host': 'imap.gmail.com', 'port': 993, 'security': 'tls'}
    context = ssl.create_default_context()
    outgoing = settings.get('smtp')
    if request['action'] == 'send':
        if not outgoing:
            return {'error': 'SMTP not configured.'}
        return smtp(request, outgoing, context)
    host, port, tls = endpoint(settings)
    user = settings.get('user') or request['email']
    password = request['password']
    if any(c in user + password for c in '\r\n\0'):
        raise ValueError()
    if settings['protocol'] == 'pop3':
        server = poplib.POP3_SSL(host, port, timeout=20, context=context) if tls else poplib.POP3(host, port, timeout=20)
        with closing(server):
            if not tls:
                server.stls(context=context)
            server.user(user)
            server.pass_(password)
            result = pop_read(server, request)
    elif settings['protocol'] == 'imap':
        server = imaplib.IMAP4_SSL(host, port, ssl_context=context, timeout=20) if tls else imaplib.IMAP4(host, port, timeout=20)
        with server:
            if not tls:
                server.starttls(ssl_context=context)
            if 'AUTH=PLAIN' in server.capabilities:
                server.authenticate('PLAIN', lambda _: ('\0' + user + '\0' + password).encode())
            else:
                server.login(server._quote(user), password)
            result = read(server, request['offset'], request['uid'], request['validity'])
    else:
        raise ValueError()
    if outgoing and request['action'] == 'add':
        try:
            smtp(request, outgoing, context)
        except Exception:
            return {'error': 'SMTP connection failed. Check outgoing server, TLS and login.'}
    result['smtp'] = bool(outgoing)
    return result


if __name__ == '__main__':
    try:
        request = json.load(sys.stdin)
        print(json.dumps(run(request)))
    except Exception:
        print(json.dumps({'error': 'Mail request failed. Check server settings, TLS and credentials. For sends, verify delivery before retrying.'}))
