"""The page of what the demo's phone was sent: the messages the fake Pushover took, the newest first.

  phone.py ADDRESS PORT FILE   serve it at ADDRESS:PORT, reading FILE, a line of JSON for each
                               message, each time somebody looks
"""

import html
import json
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

PAGE = """<!doctype html>
<html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width">
<meta http-equiv="refresh" content="10"><title>Demo phone</title>
<style>body {{ font: 16px system-ui; margin: 0 auto; max-width: 28rem; padding: 1rem; background: #15171c; color: #e8e9ec }}
h1 {{ font-size: 1.1rem }} li {{ list-style: none; background: #23262e; border-radius: 12px; padding: .7rem .9rem; margin: .6rem 0 }}
ul {{ padding: 0 }} p {{ margin: .25rem 0; white-space: pre-line; overflow-wrap: anywhere }} small {{ color: #a3a8b4 }}</style>
<h1>Messages {count}</h1><ul>{rows}</ul></html>
"""
ROW = "<li><strong>{title}</strong><p>{message}</p><small>{url}</small></li>"


def messages(path):
    try:
        with open(path, encoding="utf-8") as file:
            return [json.loads(line) for line in file]
    except FileNotFoundError:
        return []


class Phone(BaseHTTPRequestHandler):
    def do_GET(self):
        sent = messages(self.server.path)
        rows = "".join(ROW.format(**{key: html.escape(message.get(key, "")) for key in ("title", "message", "url")})
                       for message in reversed(sent))
        body = PAGE.format(count=len(sent), rows=rows).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def main(args):
    if len(args) != 3:
        sys.exit(__doc__)
    server = ThreadingHTTPServer((args[0], int(args[1])), Phone)
    server.path = args[2]
    server.serve_forever()


if __name__ == "__main__":
    main(sys.argv[1:])
