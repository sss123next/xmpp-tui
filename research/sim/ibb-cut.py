"""Четырёхточечный распил петли XEP-0047 по свидетелям на проводе.

Три независимых свидетеля одного и того же блока N:
  реле (ibb-relay.py, сидит на ноге клиент↔сервер) — время, когда байты
    станции реально пересекли hop: out(N) = блок ушёл к серверу,
    res_wire(N) = result пира пришёл от сервера;
  пир (ibb-rawpeer.py) — wall прихода data#N (он отвечает в том же витке);
  журнал клиента — момент, когда tokio-xmpp разобрал result (метка
    «not handling IQ response … id "ibb-data-<sid>-N"»).

Отсюда петля блока распадается на четыре независимых куска:
  fwd  = peer(N)   - out(N)       провод клиент→сервер→пир,
  back = res_wire  - peer(N)      пир ответил → байты ответа на проводе (сервер),
  read = cli       - res_wire     байты на проводе → станция разобрана (наш I/O),
  react= out(N+1)  - cli(N)       наша реакция и запись следующего блока.

Запуск (стенд поднят, прогон с реле — см. scenarios/p28-ibb-rawpeer.txt):
    python3 research/sim/ibb-cut.py <run-dir> <relay.log> <rawpeer.log>

Медианы прогонов Ш28 (Prosody, loopback, 64 блока по 4 КиБ):
  реле с RELAY_QUICKACK=1 .... fwd 0.97 / back 0.39 / read 0.34 / react 0.68
  реле без QUICKACK .......... fwd ~0.9 / back 40.63 / read ~0.3 / react ~0.7
  пир с TCP_NODELAY, реле без QUICKACK ... fwd 0.85 / back ~1.5 / read 0.62 / react 0.77

ЧЕТЫРЕ ЧИСЛА СХОДЯТСЯ В ОДНУ ПРИЧИНУ, и она не в сервере. back — время между
«пир увидел data» и «result пира на проводе», то есть запись ответа на сокете
САМОГО ПИРА. Сокет python по умолчанию с Nagle: пока предыдущий сегмент не
подтверждён, новая запись ждёт. Первый вывод Ш28 («QUICKACK снимает 40 мС →
значит наглела серверная нога») неверен в обе стороны: реле и так снимало
Nagle у себя (up_sock.set_nodelay), поэтому Nagle серверной ноги экспериментом
закрыт не был; а QUICKACK помог не серверу, а пиру — он ускорил ACK в сторону
пира и тем разблокировал Nagle на пире. Прямая проверка — nodelay на самом
пире: back 40.75 → ~1.5 мС без всякого QUICKACK, и вся петля 45.7 → 1.6 мс/блок.
"""
import datetime
import re
import statistics
import sys

run, relay_log, peer_log = sys.argv[1], sys.argv[2], sys.argv[3]

ANSI = re.compile(r"\x1b\[[0-9;]*m")
RE_RELAY = re.compile(r"^t=([\d.]+) (?:c\d+ )?(C2S|S2C) len=\d+ (.*)", re.S)
RE_PEER = re.compile(r"^станция #(\d+) шаг=([\d.]+)мс t=[\d.]+ wall=([\d.]+)")
RE_CLI = re.compile(r'^(\S+Z).*not handling IQ response .*id "ibb-data-([^"]*?)-(\d+)"')
RE_SEQ = re.compile(r"<data[^>]*\bseq=['\"](\d+)['\"]")
RE_IQ = re.compile(r"<iq[^>]*>")
RE_IBB_ID = re.compile(r"\bid=['\"]ibb-data-[^'\"]*?-(\d+)['\"]")


def iso(s):
    return datetime.datetime.fromisoformat(ANSI.sub("", s).replace("Z", "+00:00")).timestamp()


out, res_wire = {}, {}
for line in open(relay_log, encoding="utf-8", errors="replace"):
    m = RE_RELAY.match(line)
    if not m:
        continue
    t, direction, body = float(m.group(1)), m.group(2), m.group(3)
    if direction == "C2S":
        for seq in RE_SEQ.findall(body):
            out.setdefault(int(seq), t)
    else:
        for tag in RE_IQ.finditer(body):
            head = tag.group(0)
            if not re.search(r"type=['\"]result['\"]", head):
                continue
            m_id = RE_IBB_ID.search(head)
            if m_id:
                res_wire.setdefault(int(m_id.group(1)), t)

peer = []
for line in open(peer_log, encoding="utf-8", errors="replace"):
    m = RE_PEER.match(line)
    if m:
        peer.append(float(m.group(3)))
# #1 = <open/>, #2.. = data#0.., последний = <close/>
peer_at = {i - 2: w for i, w in enumerate(peer, start=1) if i >= 2}
if peer_at:
    peer_at.pop(max(peer_at), None)

cli = {}
for line in open(f"{run}/client.log", encoding="utf-8", errors="replace"):
    m = RE_CLI.match(line)
    if m:
        cli.setdefault(int(m.group(3)), iso(m.group(1)))

rows = sorted(set(out) & set(res_wire) & set(peer_at) & set(cli))
fwd, back, read, react = [], [], [], []
print(f"блоков: реле-out={len(out)} реле-res={len(res_wire)} пир={len(peer_at)} "
      f"клиент={len(cli)} в пересечении={len(rows)}")
for n in rows:
    f = (peer_at[n] - out[n]) * 1000
    b = (res_wire[n] - peer_at[n]) * 1000
    r = (cli[n] - res_wire[n]) * 1000
    a = (out[n + 1] - cli[n]) * 1000 if (n + 1) in out else None
    fwd.append(f)
    back.append(b)
    read.append(r)
    if a is not None:
        react.append(a)
    if n < rows[0] + 8:
        print(f"  #{n}: fwd={f:.2f} back={b:.2f} read={r:.2f} "
              + (f"react={a:.2f}" if a is not None else "react=-"))


def rep(name, v):
    if not v:
        print(f"{name}: нет данных")
        return
    v = sorted(v)
    print(f"{name}: n={len(v)} медиана={statistics.median(v):.2f}мс "
          f"мин={v[0]:.2f} п90={v[int(len(v) * .9)]:.2f} макс={v[-1]:.2f}")


for name, v in (("fwd   клиент→сервер→пир", fwd),
                ("back  пир ответил → байты на проводе (СЕРВЕР)", back),
                ("read  байты на проводе → разобрано (НАШ I/O)", read),
                ("react разобрано → следующий блок на проводе", react)):
    rep(name, v)
