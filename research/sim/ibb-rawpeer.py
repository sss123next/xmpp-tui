"""IBB-ответчик на голом asyncio: SASL, bind, и result на каждый <iq type="set"/>.

Зачем: в Ш28 стоп-энд-вейт идёт блок↔result, и ритм замера задаёт ответчик.
Штатный ответчик — peer.py на slixmpp; чтобы отделить «съеденное библиотекой»
от «съеденного проводом и сервером», нужен собеседник без библиотечных слоёв.
Здесь рукопожатие и ответы пишутся руками в сокет, ответ на станцию уходит в
том же витке event loop, между чтением и записью нет ни роутера, ни плагина.

Отвечает и на <open/>, и на <data/>, и на <close/> — всем <iq type="set"/>
возвращается result с тем же id. Плюс печатает расстановку приходов, чтобы по
логу пира было видно, с каким шагом станции приходят СЕРВЕРУ.

ШАГ ПИРА — ЭТО И ВКЛАД САМОГО ПИРА. На этом споткнулась первая трактовка Ш28:
«шаг одинаков у клиента (45.7 мс/блок) и у пира (42.9 мс медианой), значит
ритм задаёт не ответчик». Нет: equal ≠ innocent. Пир на голом asyncio сидит на
сокете python, а он по умолчанию с Nagle — и сам вносил в петлю те самые
~40 мС. С TCP_NODELAY (см. login()) шаг приходов 42.35 → 1.54 мс, а петля
клиента 45.7 → 1.6 мс на блок. То есть ответчик задаёт ритм напрямую, и
мерить этим прибором сервер допустимо только после nodelay.

SASL: PLAIN, и SCRAM-SHA-1 как второй заход (Prosody не отдаёт PLAIN без TLS,
а SCRAM работает по открытому каналу — на нём стоят и стендовые slixmpp-пиры).

Запуск (стенд поднят, см. research/sim/README.md):
    nix-shell -p python3 --command \
      "python research/sim/ibb-rawpeer.py peer 5292"
"""
import asyncio
import base64
import hashlib
import hmac
import os
import re
import secrets
import socket
import sys
import time

DEBUG = bool(os.environ.get("RAW_DEBUG"))

USER = sys.argv[1] if len(sys.argv) > 1 else "peer"
PORT = int(sys.argv[2]) if len(sys.argv) > 2 else 5292
PASSWORD = "секрет123"
HOST = "localhost"
FULL_JID = f"{USER}@localhost/raw"

NS_SASL = "urn:ietf:params:xml:ns:xmpp-sasl"
NS_BIND = "urn:ietf:params:xml:ns:xmpp-bind"
STREAM = ("<stream:stream to='%s' xmlns='jabber:client' "
          "xmlns:stream='http://etherx.jabber.org/streams' version='1.0'>"
          % HOST)


def b64(b):
    return base64.b64encode(b).decode()


def scram_start(user, nonce):
    bare = f"n={user},r={nonce}"
    return b64(f"n,,{bare}".encode()), bare


def scram_final(bare, password, challenge, nonce):
    server_first = base64.b64decode(challenge).decode()
    attrs = dict(kv.split("=", 1) for kv in server_first.split(","))
    combined = attrs["r"]
    if not combined.startswith(nonce):
        raise RuntimeError("сервер подсунул чужой nonce")
    salted = hashlib.pbkdf2_hmac("sha1", password.encode(),
                                 base64.b64decode(attrs["s"]),
                                 int(attrs["i"]), 20)
    client_key = hmac.new(salted, b"Client Key", hashlib.sha1).digest()
    stored = hashlib.sha1(client_key).digest()
    without_user = f"c=biws,r={combined}"
    auth_msg = f"{bare},{server_first},{without_user}"
    sig = hmac.new(salted, auth_msg.encode(), hashlib.sha1).digest()
    proof = bytes(a ^ b for a, b in zip(client_key, sig))
    server_key = hmac.new(salted, b"Server Key", hashlib.sha1).digest()
    verify = b64(hmac.new(server_key, auth_msg.encode(), hashlib.sha1).digest())
    return b64(f"{without_user},p={b64(proof)}".encode()), verify


class RawPeer:
    def __init__(self, reader, writer):
        self.r, self.w = reader, writer
        self.buf = b""
        self.t_last = None
        self.n = 0

    def send(self, s):
        self.w.write(s.encode())

    async def until(self, *ends):
        while True:
            for e in ends:
                i = self.buf.find(e)
                if i >= 0:
                    head, self.buf = self.buf[:i + len(e)], self.buf[i + len(e):]
                    return head
            self.buf += await self.r.read(65536)

    async def element(self, *names):
        """Ближайший из top-level-элементов names (в т.ч. самозакрывающийся).

        Самозакрывающийся важен: Prosody на удачную SASL отдаёт <success/> без
        тела, и ожидание </success> вешает пир навсегда (первая версия именно
        так и висела).
        """
        while True:
            found = [(self.buf.find(b"<" + n), n) for n in names]
            found = [(i, n) for i, n in found if i >= 0]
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
            self.buf += await self.r.read(65536)

    async def auth(self, mech):
        self.send(STREAM)
        await self.until(b"</stream:features>")
        verify = None
        if mech == "PLAIN":
            self.send(f"<auth xmlns='{NS_SASL}' mechanism='PLAIN'>"
                      f"{b64((chr(0) + USER + chr(0) + PASSWORD).encode())}"
                      f"</auth>")
        else:
            nonce = secrets.token_hex(16)
            cred, bare = scram_start(USER, nonce)
            self.send(f"<auth xmlns='{NS_SASL}' mechanism='SCRAM-SHA-1'>"
                      f"{cred}</auth>")
            tag, ch = await self.element(b"challenge", b"failure")
            if tag == b"failure":
                raise RuntimeError(f"SASL-challenge: {ch[:200]!r}")
            body = re.search(rb">([^<]*)<", ch).group(1).decode()
            resp, verify = scram_final(bare, PASSWORD, body, nonce)
            self.send(f"<response xmlns='{NS_SASL}'>{resp}</response>")
        tag, done = await self.element(b"success", b"failure")
        if tag == b"failure":
            raise RuntimeError(f"{mech}: {done[:240]!r}")
        if verify is not None:
            got = re.search(rb">([^<]*)<", done)
            if got and base64.b64decode(got.group(1)).decode() != f"v={verify}":
                raise RuntimeError("сервер не подтвердил ключ")
        await self.bind()

    async def bind(self):
        self.send(STREAM)
        feats = await self.until(b"</stream:features>")
        if DEBUG:
            print(f"features: {feats[-200:]!r}", flush=True)
        self.send("<iq type='set' id='bind'><bind xmlns='"
                  f"{NS_BIND}'><resource>raw</resource></bind></iq>")
        bound = await self.until(b"</iq>")
        if b"error" in bound:
            raise RuntimeError(f"bind: {bound[:240]!r}")
        print("пир: онлайн", flush=True)

    async def serve(self):
        while True:
            chunk = await self.r.read(65536)
            if not chunk:
                print("пир: сервер закрыл поток", flush=True)
                return
            now = time.perf_counter()
            self.buf += chunk
            while True:
                i = self.buf.find(b"<iq ")
                gt = self.buf.find(b">", i) if i >= 0 else -1
                if i < 0 or gt < 0:
                    self.buf = self.buf[i:] if i >= 0 else b""
                    break
                close = self.buf.find(b"</iq>", i)
                selfclose = self.buf.find(b"/>", i)
                if selfclose >= 0 and selfclose < gt:
                    nxt = selfclose + 2                 # <iq .../> целиком
                elif close >= 0:
                    nxt = close + 5
                else:
                    self.buf = self.buf[i:]             # тело ещё не дошло
                    break
                head = self.buf[i + 3:gt].decode("utf-8", "replace")
                self.buf = self.buf[nxt:]
                if "type=\"set\"" not in head and "type='set'" not in head:
                    continue
                iq_id = re.search(r"""id=["']([^"']+)["']""", head)
                frm = re.search(r"""from=["']([^"']+)["']""", head)
                if not iq_id:
                    continue
                gap = 0.0 if self.t_last is None else (now - self.t_last) * 1000
                self.t_last = now
                self.n += 1
                self.send(f"<iq type='result' id='{iq_id.group(1)}' "
                          f"to='{frm.group(1) if frm else USER + chr(64) + HOST}'"
                          f" from='{FULL_JID}'/>")
                if self.n <= 400 or self.n % 200 == 0:
                    print(f"станция #{self.n} шаг={gap:.2f}мс "
                          f"t={now:.4f} wall={time.time():.6f}", flush=True)


async def login(mech):
    # Nagle на пире — не безобидность, а предмет Ш28: сокет python по умолчанию
    # с Nagle, а сервер платит за наш result чистым ACK'ом не сразу (piggybackить
    # ему нечего до прихода следующего блока) → запись result залождается на
    # ~40 мС. Ответчик замера не имеет права вносить свою задержку.
    #
    # get_extra_info("socket") в python 3.14 отдаёт None (первая версия правки
    # убила пир на AttributeError), поэтому сокет создаём руками и передаём в
    # open_connection(sock=).
    sock = socket.create_connection(("127.0.0.1", PORT))
    sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
    sock.setblocking(False)
    reader, writer = await asyncio.open_connection(sock=sock)
    peer = RawPeer(reader, writer)
    try:
        await peer.auth(mech)
    except Exception as exc:                          # noqa: BLE001
        writer.close()
        print(f"{mech}: {exc}", flush=True)
        return None
    return peer


async def main():
    for mech in ("PLAIN", "SCRAM-SHA-1"):
        peer = await login(mech)
        if peer is not None:
            await peer.serve()
            return
    raise SystemExit("ни одна механизма не прошла")


asyncio.run(main())
