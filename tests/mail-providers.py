import runpy
import unittest
from pathlib import Path
from unittest.mock import patch

worker = runpy.run_path(str(Path(__file__).resolve().parents[1] / 'src-tauri/src/gmail.py'))


class Providers(unittest.TestCase):
    def setUp(self):
        self.config = dict(host='mail.example.test', security='starttls', port=143, protocol='imap')
        self.request = dict(email='me@example.test', password=' x ' * 32, action='add',
                            offset=0, uid=None, validity=None, settings=self.config)

    @patch('imaplib.IMAP4')
    def test_imap(self, constructor):
        client = constructor.return_value
        client.capabilities = ('AUTH=PLAIN',)
        client.select.return_value = 'OK', [b'1']
        client.response.return_value = 'UIDVALIDITY', [b'42']
        client.fetch.return_value = 'OK', [(b'1 (UID 5 FLAGS ()', b'Subject: Hello\r\n')]
        result = worker['run'](self.request)
        self.assertEqual(result['rows'][0]['subject'], 'Hello')
        client.starttls.assert_called_once()
        client.select.assert_called_with('INBOX', readonly=True)
        self.assertIn('BODY.PEEK', client.fetch.call_args.args[1])
        self.assertTrue(client.authenticate.call_args.args[1](None).endswith(self.request['password'].encode()))
        client.starttls.side_effect = OSError()
        with self.assertRaises(OSError):
            worker['run'](self.request)
        client.authenticate.assert_called_once()

    @patch('poplib.POP3_SSL')
    def test_pop(self, constructor):
        self.config.update(protocol='pop3', port=995, security='tls')
        client = constructor.return_value
        client.uidl.return_value = b'+OK', [b'1 first', b'2 second'], 0
        client.top.return_value = b'+OK', [b'Subject: Hello'], 0
        self.assertEqual(worker['run'](self.request)['rows'][0]['uid'], 'second')
        self.request.update(action='read', uid='second')
        client.uidl.return_value = b'+OK', [b'1 second'], 0
        client.retr.return_value = b'+OK', [b'Subject: Hello', b'', b'Content'], 0
        self.assertEqual(worker['run'](self.request)['text'], 'Content')
        client.retr.assert_called_once_with(1)
        client.dele.assert_not_called()

    @patch('smtplib.SMTP')
    def test_send(self, constructor):
        self.config['smtp'] = dict(host='smtp.example.test', port=587, security='starttls', user='me', password='x')
        self.request.update(action='send', message=dict(to='you@example.test', subject='Test', body='Hi'))
        self.assertTrue(worker['run'](self.request)['sent'])
        client = constructor.return_value
        client.starttls.assert_called_once()
        client.login.assert_called_once_with('me', 'x')
        self.assertEqual(client.send_message.call_args.args[0]['To'], 'you@example.test')


if __name__ == '__main__':
    unittest.main()
