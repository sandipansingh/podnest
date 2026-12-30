import os
import signal
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


class Hello(BaseHTTPRequestHandler):
    def do_GET(self):
        body = b"Hello from Podnest: Python\n"
        self.send_response(200)
        self.send_header("Content-Type", "text/plain; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


class Server(ThreadingHTTPServer):
    daemon_threads = False  # Finish open requests before stopping.


port = int(os.environ.get("PORT", "8080"))
signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
with Server(("0.0.0.0", port), Hello) as server:
    print(f"Listening on port {port}", flush=True)
    server.serve_forever()
