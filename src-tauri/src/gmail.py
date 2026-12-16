"""Single read-only Gmail request. JSON over private pipes, never command arguments."""
import email.policy
import imaplib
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


def main():
    request = json.load(sys.stdin)
    with imaplib.IMAP4_SSL('imap.gmail.com', ssl_context=ssl.create_default_context(), timeout=20) as client:
        try:
            client.login(request['email'], request['password'])
        except imaplib.IMAP4.error:
            return {'error': 'Google rejected sign-in. Check the Gmail address and app password.'}
        return read(client, request['offset'], request['uid'], request['validity'])


if __name__ == '__main__':
    try:
        print(json.dumps(main()))
    except Exception:
        print(json.dumps({'error': 'Could not read Gmail. Check your connection and IMAP access, then retry.'}))
