#!/usr/bin/env python3
"""Catches what Paritas sends, for the tests: web requests (push services and
webhooks) on 127.0.0.1:HTTP_PORT and mail (plain SMTP, no TLS) on
127.0.0.1:SMTP_PORT, each written to LOG as it arrives.

usage: notify-sink.py HTTP_PORT SMTP_PORT LOG
"""
import http.server
import socketserver
import sys
import threading

http_port, smtp_port, log_path = int(sys.argv[1]), int(sys.argv[2]), sys.argv[3]
lock = threading.Lock()


def write(text):
    with lock, open(log_path, "a", encoding="utf-8") as log:
        log.write(text + "\n---\n")


class Hook(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        headers = "".join(f"{k}: {v}\n" for k, v in self.headers.items())
        write(f"HTTP {self.path}\n{headers}\n{body.decode('utf-8', 'replace')}")
        reply = b'{"ok":true}'
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(reply)))
        self.end_headers()
        self.wfile.write(reply)

    def log_message(self, *args):
        pass


class Smtp(socketserver.StreamRequestHandler):
    def handle(self):
        say = lambda line: self.wfile.write(line.encode() + b"\r\n")
        say("220 sink ESMTP")
        lines = []
        while True:
            line = self.rfile.readline()
            if not line:
                return
            command = line.decode("utf-8", "replace").strip()
            verb = command.split(" ")[0].upper()
            if verb in ("EHLO", "HELO"):
                say("250 sink")
            elif verb in ("MAIL", "RCPT", "RSET", "NOOP"):
                lines.append(command)
                say("250 OK")
            elif verb == "DATA":
                say("354 go on")
                while True:
                    data = self.rfile.readline()
                    if not data or data in (b".\r\n", b".\n"):
                        break
                    lines.append(data.decode("utf-8", "replace").rstrip("\r\n"))
                write("SMTP\n" + "\n".join(lines))
                lines = []
                say("250 OK")
            elif verb == "QUIT":
                say("221 bye")
                return
            else:
                say("502 not here")


class Threads(socketserver.ThreadingMixIn, socketserver.TCPServer):
    allow_reuse_address = True
    daemon_threads = True


web = Threads(("127.0.0.1", http_port), Hook)
mail = Threads(("127.0.0.1", smtp_port), Smtp)
threading.Thread(target=mail.serve_forever, daemon=True).start()
web.serve_forever()
