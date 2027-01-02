#!/usr/bin/env python3
"""Backs up and restores an app with a large volume, and measures it. Only for a throwaway machine, as root.

  cargo build --release -p podnest-server
  scripts/large-backup.py 20      # GB. Try 1 first. It needs about 2.5 times as much free disk.

It runs the real web, engine and Caddy, and RustFS as the S3 storage. The volume holds a few large files and
many small ones of random data. Each step is checked by the checksum, owner, mode and time of every file:
  1. a backup   2. the data is spoiled, and restored   3. engine is killed in a backup, and in a restore
Everything is removed at the end, unless KEEP=1.
"""
import hashlib, http.client, json, os, random, shutil, signal, socket, ssl, stat, subprocess, sys, threading, time
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path

GB = 1024**3
SIZE = float(sys.argv[1]) if len(sys.argv) > 1 else 1
ROOT = Path(__file__).resolve().parent.parent
SERVER = os.environ.get("SERVER", ROOT / "target/release/podnest-server")
WORK = Path(os.environ.get("WORK", "/tmp/large-backup"))
DATA, KEPT = WORK / "data", WORK / "s3"
S3_KEY, S3_SECRET = "large-backup", "large-backup-secret"
MADE = ["podnest-caddy", "large-backup-s3"]


def sh(*command, **more):
    return subprocess.run(command, check=True, capture_output=True, text=True, **more).stdout.strip()


def log(text):
    print(f"{time.strftime('%T')} {text}", flush=True)


# The files. Their content comes from a number, so it is made on all cores.
def fill(job):
    path, size, seed = job
    made = random.Random(seed)
    with open(path, "wb") as file:
        while size > 0:
            file.write(made.randbytes(min(size, 1 << 20)))
            size -= 1 << 20
    os.utime(path, (1_600_000_000 + seed, 1_600_000_000 + seed))


def make_files(folder, pool):
    jobs = [(f"{folder}/large-{i}", int(part * SIZE * GB), i) for i, part in enumerate([0.45, 0.2, 0.1, 0.05])]
    left, i = 0.2 * SIZE * GB, 4
    while left > 0:
        size = random.Random(i).randrange(200, 40_000)
        place = f"{folder}/small/{i % 97}/a folder {i % 53}"
        if i < 97 * 53 * 2:
            os.makedirs(place, exist_ok=True)
        jobs.append((f"{place}/ü {i}", size, i))
        left, i = left - size, i + 1
    list(pool.map(fill, jobs[4:], chunksize=500))
    list(pool.map(fill, jobs[:4]))
    os.chown(f"{folder}/large-1", 999, 33)
    os.chmod(f"{folder}/large-1", 0o4640)
    os.symlink("../nowhere", f"{folder}/link")
    os.link(f"{folder}/large-3", f"{folder}/same")
    return len(jobs)


def look(path):
    about = os.lstat(path)
    if os.path.islink(path):
        content = os.readlink(path)
    elif os.path.isdir(path):
        content = ""
    else:
        with open(path, "rb") as file:
            content = hashlib.file_digest(file, "sha256").hexdigest()
    when = int(about.st_mtime) if stat.S_ISREG(about.st_mode) else None  # busybox's tar gives others the time of now
    return path, (content, oct(about.st_mode), about.st_uid, about.st_gid, when, about.st_nlink)


def all_of(folder, pool):
    paths = [os.path.join(at, name) for at, folders, files in os.walk(folder) for name in folders + files]
    return dict(pool.map(look, paths, chunksize=200))


def spoil(folder):
    """Much is deleted, as after a bad command, so the copy of the data of now is smaller."""
    with open(f"{folder}/large-2", "r+b") as file:
        file.write(b"spoiled")
    os.truncate(f"{folder}/large-0", 5)
    os.remove(f"{folder}/large-1")
    for i in range(0, 97, 2):
        shutil.rmtree(f"{folder}/small/{i}", ignore_errors=True)
    Path(f"{folder}/new").write_text("new")


class Podnest:
    def __init__(self):
        self.cookies, self.web, self.engine = "", None, None
        self.env = os.environ | {
            "PODNEST_DATA_DIR": str(DATA), "PODNEST_WEB_ADDR": "127.0.0.1:3000", "PODNEST_TLS": "internal",
            "PODNEST_ENGINE_SOCKET": f"{DATA}/run/engine/engine.sock", "PODNEST_APPS_DOMAIN": "apps.localhost",
            "PODNEST_CADDY_SOCKET": f"{DATA}/run/caddy/admin.sock",
            # As in install/server/compose.yml.
            "MALLOC_ARENA_MAX": "2", "MALLOC_MMAP_THRESHOLD_": "131072",
        }  # fmt: skip

    def start(self, part):
        with open(WORK / f"{part}.log", "a") as out:
            setattr(self, part, subprocess.Popen([SERVER, part], env=self.env, stdout=out, stderr=out))

    def kill_engine(self):
        self.engine.send_signal(signal.SIGKILL)
        self.engine.wait()

    def call(self, method, path, body=None):
        ask = http.client.HTTPConnection("127.0.0.1", 3000, timeout=30)
        headers = {"Content-Type": "application/json", "Cookie": self.cookies}
        ask.request(method, f"/api/v1{path}", None if body is None else json.dumps(body), headers)
        answer = ask.getresponse()
        text = answer.read().decode()
        if answer.status >= 300:
            sys.exit(f"{method} {path}: {answer.status} {text}")
        if set_cookie := answer.headers.get_all("set-cookie"):
            self.cookies = "; ".join(one.split(";")[0] for one in set_cookie)
        return json.loads(text) if text else None


class Meter(threading.Thread):
    """Looks twice a second at memory, disk space and whether the app answers."""

    def __init__(self, podnest, host):
        super().__init__(daemon=True)
        self.podnest, self.host = podnest, host
        self.reset()
        self.start()

    def reset(self):
        self.since, self.engine, self.web, self.helper = time.time(), 0, 0, 0
        self.free = self.free_before = shutil.disk_usage(WORK).free
        self.away, self.down = [], None

    def run(self):
        while True:
            for part in ["engine", "web"]:
                try:
                    status = Path(f"/proc/{getattr(self.podnest, part).pid}/status").read_text()
                    used = int(status.split("VmRSS:")[1].split()[0]) // 1024
                    setattr(self, part, max(getattr(self, part), used))
                except (OSError, IndexError):
                    pass
            self.free = min(self.free, shutil.disk_usage(WORK).free)
            now, up = time.time(), self.answers()
            if not up and self.down is None:
                self.down = now
            if up and self.down is not None:
                self.away.append(now - self.down)
                self.down = None
            time.sleep(0.5)

    def answers(self):
        try:
            with socket.create_connection(("127.0.0.1", 8443), timeout=2) as line:
                with UNCHECKED.wrap_socket(line, server_hostname=self.host) as line:
                    line.sendall(f"GET / HTTP/1.0\r\nHost: {self.host}\r\n\r\n".encode())
                    return b" 200" in line.recv(64)
        except OSError:
            return False

    def report(self, what):
        used = (self.free_before - self.free) / GB
        away = ", ".join(f"{one:.0f} s" for one in self.away) or "never"
        log(f"RESULT {what}: {time.time() - self.since:.0f} s, app offline {away}, engine at most {self.engine} MB, "
            f"web {self.web} MB, {used:.1f} GB more disk at the peak")  # fmt: skip


UNCHECKED = ssl.create_default_context()
UNCHECKED.check_hostname, UNCHECKED.verify_mode = False, ssl.CERT_NONE


def wait(what, done, seconds=7200):
    end = time.time() + seconds
    while not (found := done()):
        if time.time() > end:
            sys.exit(f"Waited too long for {what}.")
        time.sleep(1)
    return found


def main():
    shutil.rmtree(WORK, ignore_errors=True)
    for folder in ["run/engine", "run/caddy", "caddy/data", "caddy/config"]:
        (DATA / folder).mkdir(parents=True)
    KEPT.mkdir()
    KEPT.chmod(0o777)
    podnest, pool = Podnest(), ProcessPoolExecutor()
    try:
        caddy = (ROOT / "install/server/caddy.json").read_text()
        caddy = caddy.replace("@DASHBOARD_DOMAIN@", "podnest.localhost").replace("@ISSUERS@", '{ "module": "internal" }')
        (DATA / "caddy.json").write_text(caddy)
        image = next(line for line in (ROOT / "install/server/versions.env").open() if line.startswith("CADDY_IMAGE="))
        subprocess.run(["docker", "network", "create", "podnest"], capture_output=True)
        sh("docker", "run", "-d", "--name", MADE[0], "--network", "podnest", "-p", "127.0.0.1:8080:80",
           "-p", "127.0.0.1:8443:443", "-v", f"{DATA}/caddy.json:/etc/caddy/caddy.json:ro", "-v", f"{DATA}/caddy/data:/data",
           "-v", f"{DATA}/caddy/config:/config", "-v", f"{DATA}/run/caddy:/run/caddy", image.strip().split("=", 1)[1],
           "caddy", "run", "--config", "/etc/caddy/caddy.json", "--resume")  # fmt: skip
        sh("docker", "run", "-d", "--name", MADE[1], "-v", f"{KEPT}:/data",
           "-e", f"RUSTFS_ACCESS_KEY={S3_KEY}", "-e", f"RUSTFS_SECRET_KEY={S3_SECRET}", "rustfs/rustfs:1.1.0", "/data")  # fmt: skip
        (DATA / "setup-token").write_text("large-backup-token")
        podnest.start("engine")
        podnest.start("web")
        run(podnest, pool)
    finally:
        if os.environ.get("KEEP") != "1":
            for part in [podnest.web, podnest.engine]:
                if part:
                    part.kill()
            ours = sh("docker", "ps", "-aq", "--filter", "label=dev.podnest.managed=true").split()
            subprocess.run(["docker", "rm", "-fv", *MADE, *ours], capture_output=True)
            volumes = (DATA / "volume").read_text().split() if (DATA / "volume").exists() else []
            subprocess.run(["docker", "volume", "rm", "-f", *volumes], capture_output=True)
            pool.shutdown()
            shutil.rmtree(WORK, ignore_errors=True)


def storage():
    """Podnest refuses the address of its own machine, so it gets the one of the container."""
    return sh("docker", "inspect", "-f", "{{.NetworkSettings.Networks.bridge.IPAddress}}", MADE[1])


def s3(method, path):
    return subprocess.run(
        ["curl", "-sS", "--noproxy", storage(), "--aws-sigv4", "aws:amz:us-east-1:s3", "-u", f"{S3_KEY}:{S3_SECRET}",
         "-X", method, f"http://{storage()}:9000/{path}"], capture_output=True, text=True).stdout  # fmt: skip


def run(podnest, pool):
    def up():
        try:
            return podnest.call("GET", "/system/health") is not None
        except OSError:
            return False

    wait("web", up, 60)
    login = {"token": "large-backup-token", "email": "ada@example.com", "name": "Ada", "password": "correct horse battery"}
    podnest.call("POST", "/setup", login)
    team = podnest.call("GET", "/teams")["items"][0]["id"]
    project = podnest.call("POST", "/projects", {"team_id": team, "name": "Large"})
    environment = podnest.call("GET", f"/environments?project_id={project['id']}")["items"][0]["id"]
    service = podnest.call("POST", "/services", {
        "environment_id": environment, "kind": "app", "name": "photos", "source": {"kind": "image", "repo": "caddy:2.11.9-alpine"},
        "settings": {"port": 8080, "start_command": "caddy respond --listen :8080 ok"}})["id"]  # fmt: skip
    volume = podnest.call("POST", f"/services/{service}/volumes", {"name": "files", "mount_path": "/files"})["id"]
    (DATA / "volume").write_text(volume)
    deploy = podnest.call("POST", f"/services/{service}/deploys", {})["id"]
    wait("the deploy", lambda: podnest.call("GET", f"/deploys/{deploy}")["live"], 300)
    folder = sh("docker", "volume", "inspect", "-f", "{{.Mountpoint}}", volume)
    count = make_files(folder, pool)
    sh("sync")
    log(f"{count} files, {int(sh('du', '-sb', folder).split()[0]) / GB:.1f} GB")
    good = all_of(folder, pool)

    meter = Meter(podnest, "photos.apps.localhost")
    wait("the app to answer", meter.answers, 60)
    wait("the bucket", lambda: s3("PUT", "backups") is not None and "<Name>backups</Name>" in s3("GET", ""), 60)
    store = podnest.call("POST", "/backup-stores", {"team_id": team, "kind": "s3", "name": "s3", "settings": {
        "url": f"http://{storage()}:9000", "region": "us-east-1", "bucket": "backups", "access_key": S3_KEY,
        "secret_key": S3_SECRET}})["id"]  # fmt: skip

    def backup():
        return podnest.call("POST", "/backups", {"service_id": service, "store_id": store})["id"]

    def ended(id):
        row = podnest.call("GET", f"/backups/{id}")
        return row if row["state"] in ("done", "failed") else None

    def unused(id):
        """Podnest checks new backups by itself, and then they cannot be deleted."""
        jobs = sqlite("SELECT payload FROM jobs WHERE state IN ('waiting', 'running')")
        return not any(id in job for (job,) in jobs)

    def restored():
        """The restore writes the newest job of this service."""
        jobs = sqlite("SELECT state, error FROM jobs WHERE kind='restore' ORDER BY id DESC LIMIT 1")
        return jobs if jobs and jobs[0][0] in ("done", "failed", "canceled") else None

    def compare(what):
        now = all_of(folder, pool)
        wrong = [path for path in good.keys() | now.keys() if good.get(path) != now.get(path)]
        log(f"RESULT {what}: {len(good)} files and folders, {len(wrong)} differ {[(path, good.get(path), now.get(path)) for path in wrong[:3]] or ''}")

    def settle():
        wait("the app to run again", meter.answers, 300)
        time.sleep(1)

    meter.reset()
    id = backup()
    row = wait("the backup", lambda: ended(id))
    settle()
    meter.report(f"backup {row['state']}, {(row.get('size_bytes') or 0) / GB:.1f} GB")
    compare("after the backup")

    spoil(folder)
    meter.reset()
    podnest.call("POST", f"/backups/{id}/restore")
    end = wait("the restore", restored)
    settle()
    meter.report(f"restore {end}")
    compare("after the restore")
    for row in podnest.call("GET", "/backups")["items"]:
        wait("the backup to be free", lambda: unused(row["id"]))
        podnest.call("DELETE", f"/backups/{row['id']}")
    time.sleep(5)

    halfway = float(os.environ.get("CUT", "0.35"))
    meter.reset()
    size = shutil.disk_usage(WORK).used
    second = backup()
    wait("half a backup", lambda: shutil.disk_usage(WORK).used - size > halfway * SIZE * GB, 3600)
    podnest.kill_engine()
    log(f"engine was killed in the backup: {podnest.call('GET', f'/backups/{second}')['state']}")
    time.sleep(3)
    podnest.start("engine")
    row = wait("the backup after the cut", lambda: ended(second))
    settle()
    meter.report(f"backup that was cut off {row['state']}")
    log(f"unfinished uploads: {s3('GET', 'backups?uploads=').count('<Upload>')}")
    compare("after the cut")
    spoil(folder)
    meter.reset()
    podnest.call("POST", f"/backups/{second}/restore")
    large = f"{folder}/large-0"
    half = lambda: os.path.exists(large) and os.stat(large).st_size > halfway * 0.45 * SIZE * GB
    wait("half a restore", half, 3600)
    podnest.kill_engine()
    log("engine was killed in the restore")
    time.sleep(3)
    podnest.start("engine")
    end = wait("the restore after the cut", restored)
    settle()
    meter.report(f"restore that was cut off {end}")
    compare("after the cut in the restore")


def sqlite(query):
    import sqlite3

    with sqlite3.connect(f"file:{DATA}/podnest.db?mode=ro", uri=True) as db:
        return db.execute(query).fetchall()


if __name__ == "__main__":
    main()
