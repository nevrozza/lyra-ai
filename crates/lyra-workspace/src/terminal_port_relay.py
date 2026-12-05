# Fixed relay inside the mandatory Linux sandbox, never on the host.
# Only connects to one fixed loopback port. Shell stdout/stderr/stdin remain
# ordinary subprocess streams, entirely separate from the bridge protocol.
import os, socket, struct, subprocess, sys, time
OPEN, DATA, EOF, CLOSE = 1, 2, 3, 4
HEADER, CHUNK, BUDGET, CONNECTIONS = 13, 16384, 256 * 1024, 16
port = int(sys.argv[1])
incoming = os.open("/scratch/port-to-sandbox", os.O_RDONLY | os.O_NONBLOCK)
outgoing = os.open("/scratch/port-from-sandbox", os.O_WRONLY | os.O_NONBLOCK)
child = subprocess.Popen(["/bin/sh", "-c", sys.argv[2]], close_fds=True)
peers, rx, tx = {}, bytearray(), bytearray()
def send(kind, ident, data=b""):
    if len(data) > CHUNK or len(tx) + HEADER + len(data) > BUDGET:
        raise RuntimeError("port relay budget exceeded")
    tx.extend(struct.pack("<BQI", kind, ident, len(data)))
    tx.extend(data)
def close(ident, notify=True):
    peer = peers.pop(ident, None)
    if peer:
        peer[0].close()
    if notify:
        send(CLOSE, ident)
try:
    while child.poll() is None:
        if tx:
            try:
                del tx[:os.write(outgoing, tx)]
            except BlockingIOError:
                pass
        try:
            rx.extend(os.read(incoming, CHUNK))
        except BlockingIOError:
            pass
        while len(rx) >= HEADER:
            kind, ident, n = struct.unpack_from("<BQI", rx)
            if not ident or n > CHUNK or kind not in (OPEN, DATA, EOF, CLOSE) or (kind != DATA and n):
                raise RuntimeError("invalid port relay frame")
            if len(rx) < HEADER + n:
                break
            data = bytes(rx[HEADER:HEADER+n])
            del rx[:HEADER+n]
            if kind == OPEN:
                if ident in peers or len(peers) >= CONNECTIONS:
                    close(ident)
                    continue
                try:
                    sock = socket.create_connection(("127.0.0.1", port), timeout=0.25)
                    sock.setblocking(False)
                    peers[ident] = [sock, bytearray(), False, False, time.monotonic()]
                except OSError:
                    send(CLOSE, ident)
            elif kind == CLOSE:
                close(ident, False)
            elif ident in peers:
                p = peers[ident]
                p[4] = time.monotonic()
                if kind == EOF:
                    p[3] = True
                elif p[3] or len(p[1]) + n > BUDGET:
                    close(ident)
                else:
                    p[1].extend(data)
        for ident, p in list(peers.items()):
            sock, pending, read_eof, write_eof, last = p
            if time.monotonic() - last >= 60:
                close(ident)
                continue
            try:
                if pending:
                    try:
                        n = sock.send(pending)
                        if not n:
                            close(ident)
                            continue
                        del pending[:n]
                        p[4] = time.monotonic()
                    except BlockingIOError:
                        pass
                if write_eof and not pending:
                    try:
                        sock.shutdown(socket.SHUT_WR)
                    except OSError:
                        pass
                if not read_eof and len(tx) + HEADER + CHUNK <= BUDGET:
                    try:
                        data = sock.recv(CHUNK)
                        if data:
                            send(DATA, ident, data)
                            p[4] = time.monotonic()
                        else:
                            p[2] = True
                            send(EOF, ident)
                    except BlockingIOError:
                        pass
                if p[2] and p[3] and not pending:
                    close(ident, False)
            except OSError:
                close(ident)
        time.sleep(0.005)
finally:
    for p in peers.values():
        p[0].close()
    os.close(incoming)
    os.close(outgoing)
    if child.poll() is None:
        child.terminate()
        try:
            child.wait(timeout=0.5)
        except subprocess.TimeoutExpired:
            child.kill()
            child.wait()
sys.exit(child.returncode if child.returncode >= 0 else 128-child.returncode)
