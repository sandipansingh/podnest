# The names and the way out of the played servers. net.py ADDRESS: listens there on port 53 and 443.
# x.1-2-3-4.sslip.io is 1.2.3.4, as in the real DNS. Every other name leads to this program, which passes the
# connection on to the host that the visitor names, through HTTPS_PROXY if there is one. It opens nothing.
import os, re, socket, struct, sys, threading
from urllib.parse import urlsplit

here = sys.argv[1]
proxy = urlsplit(os.environ.get("HTTPS_PROXY", ""))


def answer(ask):
    at, labels = 12, []
    while ask[at]:
        labels.append(ask[at + 1:at + 1 + ask[at]].decode().lower())
        at += ask[at] + 1
    end, kind, name = at + 5, struct.unpack(">H", ask[at + 1:at + 3])[0], ".".join(labels)
    known = re.search(r"(?:^|[.-])(\d+)[-.](\d+)[-.](\d+)[-.](\d+)\.sslip\.io$", name)
    exists = "." in name and not name.endswith((".arpa", ".local", ".internal"))
    address = ".".join(known.groups()) if known else here
    record = b"\xc0\x0c" + struct.pack(">HHIH", 1, 1, 60, 4) + socket.inet_aton(address) if exists and kind == 1 else b""
    return ask[:2] + struct.pack(">HHHHH", 0x8180 if exists else 0x8183, 1, bool(record), 0, 0) + ask[12:end] + record


def names():
    line = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    line.bind((here, 53))
    while True:
        ask, who = line.recvfrom(2048)
        try: line.sendto(answer(ask), who)
        except Exception as error: print("name:", repr(error), flush=True)


def wanted(hello):
    at = 43                                                        # record, handshake, version, random
    at += 1 + hello[at]                                            # session
    at += 2 + struct.unpack(">H", hello[at:at + 2])[0]             # ciphers
    at += 1 + hello[at] + 2                                        # compression, length of the extensions
    while at < len(hello):
        kind, size = struct.unpack(">HH", hello[at:at + 4])
        if kind == 0: return hello[at + 9:at + 4 + size].decode()
        at += 4 + size
    raise ValueError("it names no host")


def read(line, size):
    got = b""
    while len(got) < size:
        part = line.recv(size - len(got))
        if not part: raise EOFError("it ended early")
        got += part
    return got


def out(host):
    if not proxy.hostname: return socket.create_connection((host, 443), 30)
    line = socket.create_connection((proxy.hostname, proxy.port), 30)
    line.sendall(f"CONNECT {host}:443 HTTP/1.1\r\nHost: {host}:443\r\n\r\n".encode())
    said = b""
    while not said.endswith(b"\r\n\r\n"): said += read(line, 1)
    if b" 200" not in said.split(b"\r\n")[0]: raise OSError(f"the proxy refused {host}: {said.splitlines()[0]}")
    return line


def copy(a, b):
    try:
        while part := a.recv(65536): b.sendall(part)
    except OSError: pass
    try: b.shutdown(socket.SHUT_WR)
    except OSError: pass


def visitor(a):
    try:
        head = read(a, 5)
        hello = head + read(a, struct.unpack(">H", head[3:])[0])
        b = out(wanted(hello))
        a.settimeout(None); b.settimeout(None)
        b.sendall(hello)
        back = threading.Thread(target=copy, args=(b, a), daemon=True); back.start()
        copy(a, b); back.join(); b.close()
    except Exception as error: print("visitor:", repr(error), flush=True)
    a.close()


threading.Thread(target=names, daemon=True).start()
door = socket.socket()
door.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
door.bind((here, 443)); door.listen(200)
while True: threading.Thread(target=visitor, args=(door.accept()[0],), daemon=True).start()
