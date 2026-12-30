#!/usr/bin/env python3
"""Starts each sample app the way it runs on its own and checks that it answers on PORT.

Usage: python3 samples/check.py [name ...]
Needs Node, Python, Go, PHP and Docker on this machine.
"""

import os
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent

# name: (commands that prepare the app, command that starts it)
APPS = {
    "nextjs": (["npm ci", "npm run build"], "npm start"),
    "vite": (["npm ci", "npm run build"], "npm run preview"),
    "node": ([], "npm start"),
    "python": ([], "python3 main.py"),
    "go": (["go build -o app ."], "./app"),
    "php": ([], 'php -S "0.0.0.0:$PORT" index.php'),
    "dockerfile": (
        ["docker build -q -t podnest-sample-dockerfile ."],
        'exec docker run --rm --init --network host -e PORT="$PORT" podnest-sample-dockerfile',
    ),
}


def free_port():
    with socket.socket() as s:
        s.bind(("", 0))
        return s.getsockname()[1]


def address():
    """An address other than 127.0.0.1, so an app that only listens there fails."""
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
        try:
            s.connect(("10.255.255.255", 1))
            return s.getsockname()[0]
        except OSError:
            return "127.0.0.1"


def check(name, work):
    prepare, start = APPS[name]
    app = work / name
    shutil.copytree(ROOT / name, app, ignore=shutil.ignore_patterns("node_modules", "dist", ".next"))
    port = free_port()
    env = {**os.environ, "PORT": str(port), "NEXT_TELEMETRY_DISABLED": "1"}
    for command in prepare:
        subprocess.run(command, shell=True, cwd=app, env=env, check=True, stdout=subprocess.DEVNULL)
    server = subprocess.Popen(start, shell=True, cwd=app, env=env, start_new_session=True)
    try:
        url = f"http://{address()}:{port}/"
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        deadline = time.time() + 60
        while True:
            try:
                with opener.open(url, timeout=5) as reply:
                    body = reply.read().decode()
                break
            except OSError:
                if server.poll() is not None or time.time() > deadline:
                    raise RuntimeError(f"no answer on port {port}")
                time.sleep(0.3)
        # The Vite page is drawn in the browser, so its text is in the script it loads.
        if name == "vite":
            script = body.split('src="', 1)[1].split('"', 1)[0]
            with opener.open(url.rstrip("/") + script, timeout=5) as reply:
                body = reply.read().decode()
        if "Hello from Podnest" not in body:
            raise RuntimeError(f"unexpected answer: {body[:200]}")
    finally:
        try:
            os.killpg(server.pid, signal.SIGTERM)
            server.wait(timeout=15)
        except ProcessLookupError:
            pass


def main():
    failed = []
    names = sys.argv[1:] or list(APPS)
    for name in names:
        with tempfile.TemporaryDirectory() as work:
            try:
                check(name, Path(work))
                print(f"ok   {name}", flush=True)
            except Exception as error:
                failed.append(name)
                print(f"FAIL {name}: {error}", flush=True)
    print(f"{len(names) - len(failed)} of {len(names)} sample apps answer on PORT")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
