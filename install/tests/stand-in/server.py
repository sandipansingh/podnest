"""Stands in for podnest-server until the real image exists. Only for the installer's tests.

It keeps the promises listed in install/README.md under "What the image must do", and no more.
Version 2 of its database cannot be read by version 1, so a test notices if going back forgets the
database. BREAK makes a version that fails: "crash" after changing the database, or "hang".
"""
import json, os, socket, socketserver, sqlite3, sys, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlparse

VERSION, SCHEMA, BREAK = os.environ["VERSION"], int(os.environ["SCHEMA"]), os.environ.get("BREAK", "")
DATA = os.environ["PODNEST_DATA_DIR"]
SOCKET = os.environ["PODNEST_ENGINE_SOCKET"]
TOKEN = DATA + "/setup-token"


def sql(statement, *args, url=None):
    URL = url or os.environ["PODNEST_DATABASE_URL"]
    if URL.startswith("sqlite:"):
        db, mark = sqlite3.connect(URL.removeprefix("sqlite://"), timeout=5), "?"
        db.execute("PRAGMA journal_mode=WAL")
    else:
        import pg8000.dbapi
        u = urlparse(URL)
        db, mark = pg8000.dbapi.connect(u.username, password=u.password, host=u.hostname, port=u.port, database=u.path[1:]), "%s"
    try:
        cur = db.cursor()
        cur.execute(statement.replace("?", mark), args)
        rows = cur.fetchall() if cur.description else []
        db.commit()
        return rows
    finally:
        db.close()


def migrate():
    for _ in range(60):
        try:
            sql("SELECT 1")
            break
        except Exception as e:
            print("waiting for the database:", e, flush=True)
            time.sleep(1)
    sql("CREATE TABLE IF NOT EXISTS version (n BIGINT)")
    now = (sql("SELECT n FROM version") or [[0]])[0][0]
    if now > SCHEMA:
        sys.exit(f"the database is version {now}, newer than this program ({SCHEMA})")
    if now < 1:
        sql("CREATE TABLE notes (body TEXT)")
        sql("INSERT INTO version VALUES (1)")
    if now < 2 <= SCHEMA:
        sql("ALTER TABLE notes RENAME COLUMN body TO words")
        sql("UPDATE version SET n = 2")


class Web(BaseHTTPRequestHandler):
    def answer(self, status, body):
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        url, column = urlparse(self.path), "body" if SCHEMA == 1 else "words"
        query = {k: v[0] for k, v in parse_qs(url.query).items()}
        if url.path == "/api/v1/system/health":
            self.answer(503 if BREAK == "hang" else 200, {"version": VERSION})
        elif url.path == "/setup":
            good = os.path.exists(TOKEN) and open(TOKEN).read().strip() == query.get("token")
            if good:
                os.remove(TOKEN)
            self.answer(200 if good else 403, {})
        elif url.path == "/test/add":
            sql(f"INSERT INTO notes ({column}) VALUES (?)", query["note"])
            self.answer(200, {})
        elif url.path == "/test/remove":
            sql(f"DELETE FROM notes WHERE {column} = ?", query["note"])
            self.answer(200, {})
        elif url.path == "/test/notes":
            self.answer(200, [r[0] for r in sql(f"SELECT {column} FROM notes ORDER BY 1")])
        elif url.path == "/test/engine":
            s = socket.socket(socket.AF_UNIX)
            s.connect(SOCKET)
            s.sendall(b"GET /health HTTP/1.0\r\n\r\n")
            self.answer(200, s.recv(9999).decode().splitlines()[0])
        else:
            self.answer(404, {})

    def log_message(self, *_):
        pass


def opens(path):
    try:
        socket.socket(socket.AF_UNIX).connect(path)
        return True
    except OSError as e:
        print("cannot open", path, e, flush=True)
        return False


class Engine(BaseHTTPRequestHandler):
    def do_GET(self):
        ok = opens("/var/run/docker.sock")  # like the real one, which also works while Caddy is stopped
        self.send_response(200 if ok else 503)
        self.end_headers()

    def address_string(self):
        return "socket"


class UnixServer(socketserver.ThreadingUnixStreamServer):
    pass


def copy_database():
    new, column = os.environ["PODNEST_NEW_DATABASE_URL"], "body" if SCHEMA == 1 else "words"
    if sql("SELECT count(*) FROM information_schema.tables WHERE table_schema = 'public'", url=new)[0][0]:
        sys.exit("stand-in: the new database is not empty")
    sql("CREATE TABLE version (n BIGINT)", url=new)
    sql(f"CREATE TABLE notes ({column} TEXT)", url=new)
    sql("INSERT INTO version VALUES (?)", sql("SELECT n FROM version")[0][0], url=new)
    for (note,) in sql(f"SELECT {column} FROM notes"):
        if note == "unlucky":
            sys.exit("stand-in: this copy fails on purpose")
        sql(f"INSERT INTO notes ({column}) VALUES (?)", note, url=new)


mode = sys.argv[1]
if mode == "web":
    key = DATA + "/secret.key"
    if not os.path.exists(key):
        os.close(os.open(key, os.O_CREAT | os.O_WRONLY, 0o600))
    migrate()
    if BREAK == "crash":
        sys.exit("stand-in: this version is broken on purpose")
    host, port = os.environ.get("PODNEST_WEB_ADDR", "0.0.0.0:3000").split(":")
    ThreadingHTTPServer((host, int(port)), Web).serve_forever()
elif mode == "engine":
    if os.path.exists(SOCKET):
        os.remove(SOCKET)
    server = UnixServer(SOCKET, Engine)
    os.chmod(SOCKET, 0o660)  # as the real engine does
    server.serve_forever()
elif mode == "admin" and sys.argv[2:] == ["copy-database"]:
    copy_database()
elif mode == "admin" and sys.argv[2:] == ["recovery-file"]:
    print("recovery", open(DATA + "/secret.key").read().strip())
elif mode == "admin" and sys.argv[2:] == ["restore-server"]:
    text = sys.stdin.read()
    if not text.startswith("recovery "):
        sys.exit("stand-in: this is not a recovery file")
    if not os.path.exists(TOKEN):
        sys.exit("stand-in: this Podnest is already set up")
    sql(f"INSERT INTO notes ({'body' if SCHEMA == 1 else 'words'}) VALUES ('restored')")
    os.remove(TOKEN)
    print("stand-in: restored")
elif mode == "admin" and sys.argv[2] in ("remember-address", "sign-everybody-out"):
    with open(DATA + "/asked", "a") as file:
        file.write(" ".join(sys.argv[2:]) + "\n")
elif mode == "admin" and sys.argv[2] == "check-domains":
    if sys.argv[3].startswith("taken."):
        sys.exit("stand-in: an app already uses " + sys.argv[3])
elif mode == "admin":
    print("admin", json.dumps(sys.argv[2:]), "stdin:", sys.stdin.read())
else:
    sys.exit("unknown mode " + mode)
