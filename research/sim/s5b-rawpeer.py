"""SOCKS5-bytestream (XEP-0065) собеседник на голом asyncio-совете: без slixmpp.

Зачем сырой, а не peer.py: пир обязан (а) ставить CONNECT к proxy65 ДО
answer'а на offer — ровно так, как требует XEP и наш же responder, (б)
молча принимать отказную ветку (`not-acceptable`, битый хеш) и (в) печатать
СВОЙ SOCKS-кадр hex'ом — по нему сценарий сверяет DST.ADDR с SHA1 от
sid+from+to. Библиотечный xep_0065 такие тонкости наружу не отдаёт.

Режимы (argv[1]):
  recv  — ждём один offer, CONNECT к первому streamhost, answer со
          streamhost-used, потом читаем сокет до EOF в $S5B_OUT.
  send  — сами заявитель: offer → ждём result (пир уже в сокете) → CONNECT
          → <activate/> по XMPP-потоку → льём $S5B_SENDFILE в сокет.
          Именно по XMPP: Prosody 13 после CONNECT сокет не читает, станцию
          он ждёт в c2s-потоке компонента (sox же делает slixmpp; сокета
          формулировка XEP §6.7.5 — dead letter).

Рычаги (env):
  S5B_OUT=/путь            файл для принятого (recv)
  S5B_SENDFILE=/путь       файл для отправки (send)
  S5B_TARGET=tester@localhost   цель offer'а (send)
  S5B_SID=s5bpeer-…        идентификатор сессии (send)
  S5B_TIMEOUT=60           потолок ожидания, сек
  S5B_WAIT_FIRST=0         пауза перед offer'ом (send), сек
  S5B_BAD_HASH=1           (recv) CONNECT с заведомо чужим DST.ADDR —
                           отрицательный контроль: activate у заявителя обязан
                           упасть, файл до нас не дойдёт
  S5B_EXPECT_ERROR=<cond>  (send) offer должен быть отвергнут именно с этим
                           условием — тогда выход 0
  S5B_EXPECT_BROKEN=1      (send) обрыв канала на записи — ожидаемое finale
                           (кап получателя), выход 0

Коды выхода: 0 успех (включая ожидаемый отказ/обрыв), 1 сбой протокола,
3 offer отвергнут не тем условием (или вообще не отвергнут), 4 нет offer'а
за таймаут, 5 activate отвергнут прокси, 6 непредвиденный обрыв записи.

Запуск (стенд поднят, см. research/sim/README.md):
    nix-shell -p python3 --command \
      "python research/sim/s5b-rawpeer.py recv 5292 peer"
"""
import hashlib
import os
import queue
import re
import socket
import sys
import threading
import time

USER = sys.argv[3] if len(sys.argv) > 3 else "peer"
MODE = sys.argv[1] if len(sys.argv) > 1 else "recv"
PORT = int(sys.argv[2]) if len(sys.argv) > 2 else 5292
PASSWORD = "секрет123"
HOST = "localhost"
RESOURCE = "s5b"
FULL_JID = f"{USER}@localhost/{RESOURCE}"
TIMEOUT = float(os.environ.get("S5B_TIMEOUT", "60"))

NS_SASL = "urn:ietf:params:xml:ns:xmpp-sasl"
NS_BIND = "urn:ietf:params:xml:ns:xmpp-bind"
NS_BS = "http://jabber.org/protocol/bytestreams"
STREAM = ("<stream:stream to='%s' xmlns='jabber:client' "
          "xmlns:stream='http://etherx.jabber.org/streams' version='1.0'>"
          % HOST)


def log(*a):
    print("PEER", *a, flush=True)


def sha1_hex(*parts):
    h = hashlib.sha1()
    for p in parts:
        h.update(p.encode())
    return h.hexdigest()


class Wire:
    """Голый XMPP-сокет: SASL/bind руками, станции — в очередь читателя."""

    def __init__(self, sock):
        sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        self.s = sock
        self.buf = b""
        self.iqs = queue.Queue()
        self.dead = threading.Event()

    # ---- чтение верхнего уровня -------------------------------------------
    def _fill(self):
        chunk = self.s.recv(65536)
        if not chunk:
            self.dead.set()
            self.iqs.put(None)
            return False
        self.buf += chunk
        return True

    def until(self, end):
        while end not in self.buf:
            if not self._fill():
                raise RuntimeError(f"поток закрыт до {end!r}")
        i = self.buf.find(end) + len(end)
        head, self.buf = self.buf[:i], self.buf[i:]
        return head

    def element(self, *names):
        """Ближайший top-level элемент (самозакрывающийся тоже: <success/>)."""
        while True:
            found = [(self.buf.find(b"<" + n), n) for n in names if self.buf.find(b"<" + n) >= 0]
            if found:
                i, n = min(found)
                gt = self.buf.find(b">", i)
                if gt >= 0:
                    head = self.buf[i:gt + 1]
                    if head.endswith(b"/>"):
                        self.buf = self.buf[gt + 1:]
                        return n, head
                    close = self.buf.find(b"</" + n, gt)
                    if close >= 0:
                        end = close + len(n) + 3
                        el = self.buf[i:end]
                        self.buf = self.buf[end:]
                        return n, el
            if not self._fill():
                raise RuntimeError(f"поток закрыт до {names}")

    # ---- авторизация (как в ibb-rawpeer: PLAIN, затем SCRAM-SHA-1) --------
    def auth(self):
        import base64
        import secrets
        for mech in ("PLAIN", "SCRAM-SHA-1"):
            try:
                self._auth_one(mech, base64, secrets)
                return
            except Exception as exc:                          # noqa: BLE001
                log(f"{mech}: {exc}")
                self.s.close()
                self.s = socket.create_connection(("127.0.0.1", PORT))
                self.s.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
                self.buf = b""
        raise SystemExit("ни одна механизма не прошла")

    def _auth_one(self, mech, base64, secrets):
        b64 = lambda x: base64.b64encode(x).decode()          # noqa: E731
        self.s.sendall(STREAM.encode())
        feats = self.until(b"</stream:features>")
        assert b"PLAIN" in feats or mech == "SCRAM-SHA-1" or mech == "PLAIN"
        if mech == "PLAIN":
            self.s.sendall(f"<auth xmlns='{NS_SASL}' mechanism='PLAIN'>"
                           f"{b64((chr(0) + USER + chr(0) + PASSWORD).encode())}"
                           f"</auth>".encode())
        else:
            nonce = secrets.token_hex(16)
            bare = f"n={USER},r={nonce}"
            self.s.sendall(f"<auth xmlns='{NS_SASL}' mechanism='SCRAM-SHA-1'>"
                           f"{b64(f'n,,{bare}'.encode())}</auth>".encode())
            tag, ch = self.element(b"challenge", b"failure")
            if tag == b"failure":
                raise RuntimeError(f"challenge: {ch[:180]!r}")
            first = base64.b64decode(re.search(rb">([^<]*)<", ch).group(1)).decode()
            attrs = dict(kv.split("=", 1) for kv in first.split(","))
            if not attrs["r"].startswith(nonce):
                raise RuntimeError("чужой nonce")
            salted = hashlib.pbkdf2_hmac("sha1", PASSWORD.encode(),
                                         base64.b64decode(attrs["s"]),
                                         int(attrs["i"]), 20)
            ckey = hmac_digest(salted, b"Client Key")
            stored = hashlib.sha1(ckey).digest()
            wu = "c=biws,r=" + attrs["r"]
            msg = f"{bare},{first},{wu}"
            proof = xor(ckey, hmac_digest(salted, msg.encode()))
            self.s.sendall(f"<response xmlns='{NS_SASL}'>"
                           f"{b64(f'{wu},p={b64(proof)}'.encode())}</response>".encode())
        tag, done = self.element(b"success", b"failure")
        if tag == b"failure":
            raise RuntimeError(f"{done[:180]!r}")
        # второй stream + bind
        self.s.sendall(STREAM.encode())
        self.until(b"</stream:features>")
        self.s.sendall(f"<iq type='set' id='bind'><bind xmlns='{NS_BIND}'>"
                       f"<resource>{RESOURCE}</resource></bind></iq>".encode())
        bound = self.until(b"</iq>")
        if b"error" in bound:
            raise RuntimeError(f"bind: {bound[:180]!r}")
        self.s.sendall(b"<presence/>")
        log("онлайн", FULL_JID)

    def reader(self):
        while True:
            i = self.buf.find(b"<iq ")
            if i < 0:
                self.buf = b""
                if not self._fill():
                    return
                continue
            gt = self.buf.find(b">", i)
            if gt < 0:
                if not self._fill():
                    return
                continue
            close = self.buf.find(b"</iq>", i)
            selfclose = self.buf.find(b"/>", i)
            if selfclose >= 0 and selfclose < gt:
                end = selfclose + 2
            elif close >= 0:
                end = close + 5
            else:
                if not self._fill():
                    return
                continue
            self.iqs.put(self.buf[i:end].decode("utf-8", "replace"))
            self.buf = self.buf[end:]

    def send(self, xml):
        self.s.sendall(xml.encode())

    def wait_iq(self, needle, timeout):
        """Первый iq с подстрокой needle (None — любой) за таймаут."""
        t0 = time.time()
        while True:
            left = timeout - (time.time() - t0)
            if left <= 0:
                return None
            try:
                el = self.iqs.get(timeout=min(left, 1.0))
            except queue.Empty:
                continue
            if el is None:
                raise RuntimeError("сервер закрыл поток")
            if needle is None or needle in el:
                return el


def hmac_digest(key, msg):
    import hmac
    return hmac.new(key, msg, hashlib.sha1).digest()


def xor(a, b):
    return bytes(x ^ y for x, y in zip(a, b))


def login():
    sock = socket.create_connection(("127.0.0.1", PORT))
    w = Wire(sock)
    w.auth()
    threading.Thread(target=w.reader, daemon=True).start()
    return w


# ---------------------------------------------------------------- SOCKS5 ----
def recv_exact(sock, n, tag):
    buf = b""
    while len(buf) < n:
        chunk = sock.recv(n - len(buf))
        if not chunk:
            raise RuntimeError(f"{tag}: поток закрыт на {len(buf)}/{n} байте")
        buf += chunk
    return buf


def socks_handshake(sock, dest_hex, tag):
    sock.sendall(b"\x05\x01\x00")
    hello = recv_exact(sock, 2, tag)
    log(f"{tag} greeting→ 050100 reply={hello.hex()}")
    if hello != b"\x05\x00":
        raise RuntimeError(f"{tag}: метод не принят: {hello.hex()}")
    frame = (b"\x05\x01\x00\x03" + bytes([len(dest_hex)])
             + dest_hex.encode() + b"\x00\x00")
    sock.sendall(frame)
    # Ответ читаем СТРОГО по протоколу, побайтовыми порциями. Два грабля:
    # (1) dict {1:…, 3: recv_exact(...)} вычисляет ВСЕ значения eagerly —
    # внеочередное чтение съедало начало файла; (2) Prosody отвечает не
    # 5 байтами: RPF эхом запроса (ATYP=3, DSTLEN=40 → хвост 42), и всё за
    # хвостом — уже данные. Голова для ATYP=3 — 4 байта + октет длины.
    head = recv_exact(sock, 4, tag)
    atyp = head[3]
    if atyp == 1:
        tail_b = recv_exact(sock, 6, tag)
    elif atyp == 4:
        tail_b = recv_exact(sock, 18, tag)
    elif atyp == 3:
        dstlen = recv_exact(sock, 1, tag)[0]
        tail_b = recv_exact(sock, dstlen + 2, tag)
    else:
        tail_b = recv_exact(sock, 6, tag)
    reply = head + tail_b
    log(f"{tag} connect→ {frame.hex()}")
    log(f"{tag} connect reply={head.hex()} rpf={tail_b.hex()}")
    if reply[:2] != b"\x05\x00":
        raise RuntimeError(f"{tag}: SOCKS отказ {reply[:4].hex()}")


def attr(el, name):
    m = re.search(r"""%s=["']([^"']+)["']""" % name, el)
    return m.group(1) if m else None


# ------------------------------------------------------------------ recv ----
def do_recv(w):
    el = w.wait_iq("xmlns='" + NS_BS + "'", TIMEOUT)
    if el is None or "type='set'" not in el and 'type="set"' not in el:
        log("NO-OFFER", (el or "")[:200])
        sys.exit(4)
    sid = attr(el, "sid")
    frm = attr(el, "from")
    to = attr(el, "to")
    iq_id = attr(el, "id")
    hosts = []
    for tag in re.findall(r"<streamhost\b[^>]*>", el):
        hj, hh, hp = attr(tag, "jid"), attr(tag, "host"), attr(tag, "port")
        if hj and hh and hp:
            hosts.append((hj, hh, hp))
    log(f"OFFER sid={sid} id={iq_id} from={frm} to={to} hosts={hosts}")
    if not hosts:
        log("RAW-OFFER", el[:400])
    if not sid or not frm or not hosts:
        sys.exit(1)
    used_jid, host, port = hosts[0]
    dest = sha1_hex(sid, frm, to or "")
    if os.environ.get("S5B_BAD_HASH"):
        dest = sha1_hex("corrupted", sid, frm, to or "")
        log("BAD-HASH включён: DST.ADDR =", dest)
    out = os.environ.get("S5B_OUT", "/tmp/s5b-peer-recv.bin")
    # RESULT — до подключения к прокси, не после рукопожатия: инициатор по
    # XEP-0065 §6.7.3 начинает SOCKS-сессию (и CONNECT-кадр) только узнав
    # streamhost-used. Ждать сначала CONNECT, чтобы потом ответить result, —
    # взаимное ожидание: result → CONNECT, CONNECT → result.
    w.send(f"<iq type='result' id='{iq_id}' to='{frm}'><query xmlns='{NS_BS}'"
           f" sid='{sid}'><streamhost-used jid='{used_jid}'/></query></iq>")
    log("RESULT-SENT used=" + used_jid)
    with socket.create_connection((host, int(port)), timeout=TIMEOUT) as ps:
        socks_handshake(ps, dest, "recv")
        data = b""
        deadline = time.time() + TIMEOUT
        while True:
            if time.time() > deadline:
                log("RECV-TIMEOUT", f"bytes={len(data)}")
                sys.exit(1)
            chunk = ps.recv(65536)
            if not chunk:
                break
            data += chunk
    with open(out, "wb") as f:
        f.write(data)
    log(f"RECV-DONE bytes={len(data)} sha256={hashlib.sha256(data).hexdigest()} path={out}")


# ------------------------------------------------------------------ send ----
def do_send(w):
    src = os.environ["S5B_SENDFILE"]
    target = os.environ.get("S5B_TARGET", "tester@localhost")
    sid = os.environ.get("S5B_SID", f"s5bpeer-{os.getpid()}")
    expect = os.environ.get("S5B_EXPECT_ERROR")
    time.sleep(float(os.environ.get("S5B_WAIT_FIRST", "0")))

    # свой собственный путь к прокси: disco#items домена → bytestreams-запрос
    w.send("<iq type='get' id='d1' to='localhost'><query xmlns="
           "'http://jabber.org/protocol/disco#items'/></iq>")
    items = w.wait_iq("id='d1'", TIMEOUT)
    proxy_jid = next((j for j in re.findall(r"""jid=['"]([^'"]+)['"]""", items or "")
                      if "proxy" in j), None)
    if proxy_jid is None:
        # ejabberd не обязан перечислять subhost в disco#items домена (у
        # Prosody прокси там есть). Пробуем каноническое имя — прокси всё
        # равно отвечает на собственный JID, если модуль загружен.
        proxy_jid = "proxy." + HOST
        log("PROXY-FALLBACK", proxy_jid)
    if items is None and proxy_jid is None:
        log("NO-PROXY-IN-ITEMS", (items or "")[:200])
        sys.exit(1)
    w.send(f"<iq type='get' id='a1' to='{proxy_jid}'><query xmlns='{NS_BS}'/></iq>")
    addr = w.wait_iq("id='a1'", TIMEOUT)
    host, port = attr(addr or "", "host"), attr(addr or "", "port")
    if not host or not port:
        log("NO-STREAMHOST", (addr or "")[:300])
        sys.exit(1)
    log(f"PROXY {proxy_jid} {host}:{port}")

    hosts = f"<streamhost jid='{proxy_jid}' host='{host}' port='{port}'/>"
    w.send(f"<iq type='set' id='s5bof-1' to='{target}'><query xmlns='{NS_BS}'"
           f" sid='{sid}'>{hosts}</query></iq>")
    ans = w.wait_iq("id='s5bof-1'", TIMEOUT)
    log("OFFER-ANSWER", (ans or "<nil>")[:400])
    if ans is None:
        sys.exit(4)
    if "<error" in ans:
        cond = re.search(r"<(\w+) xmlns='urn:ietf:params:xml:ns:xmpp-stanzas'", ans)
        cond = cond.group(1) if cond else "unknown"
        if expect and cond == expect:
            log(f"OFFER-REJECTED {cond} — как и ожидалось")
            return
        log(f"OFFER-REJECTED {cond}, ожидалось {expect!r}")
        sys.exit(3)
    if expect:
        log("OFFER-ACCEPTED, а ожидался отказ", expect)
        sys.exit(3)
    used = re.search(r"""<streamhost-used jid=['"]([^'"]+)['"]""", ans)
    log("OFFER-ACCEPTED used=" + (used.group(1) if used else "?"))

    dest = sha1_hex(sid, FULL_JID, target)
    with socket.create_connection((host, int(port)), timeout=TIMEOUT) as ps:
        socks_handshake(ps, dest, "send")
        # activate — по XMPP-потоку: Prosody 13 после CONNECT сокет не читает
        # (его iq-set/activate хук живёт только в c2s-потоке компонента);
        # slixmpp делает так же. from не пишем — сервер сам штампует полный
        # JID, и именно его прокси кладёт в хеш DST.ADDR.
        w.send(f"<iq type='set' id='s5bact-{sid}' to='{proxy_jid}'>"
               f"<query xmlns='{NS_BS}' sid='{sid}'>"
               f"<activate>{target}</activate></query></iq>")
        reply = w.wait_iq(f"id='s5bact-{sid}'", TIMEOUT)
        log("ACTIVATE", (reply or "<nil>")[:280])
        if reply is None or "type='result'" not in reply:
            sys.exit(5)
        data = open(src, "rb").read()
        sent = 0
        try:
            while sent < len(data):
                ps.sendall(data[sent:sent + 65536])
                sent += 65536
                log(f"WROTE {sent}/{len(data)}")
        except BrokenPipeError:
            code = 0 if os.environ.get("S5B_EXPECT_BROKEN") else 6
            log(f"PIPE-BROKEN на {sent} байте (ожидаемо={bool(os.environ.get('S5B_EXPECT_BROKEN'))})")
            sys.exit(code)
    time.sleep(0.5)
    log(f"SEND-DONE bytes={len(data)} sha256={hashlib.sha256(data).hexdigest()}")


w = login()
if MODE == "recv":
    do_recv(w)
elif MODE == "send":
    do_send(w)
else:
    raise SystemExit(f"неизвестный режим {MODE!r}")
