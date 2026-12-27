"""Замер RTT стоп-энд-вейт цикла XEP-0047 в тех же условиях, что и клиент.

Клиент (src/xmpp/mod.rs: ibb_advance/ibb_route) шлёт по одному <data/> и ждёт
result с тем же id — здесь ровно тот же цикл, но с таймером на каждом блоке:
видны медиана и хвост, а не среднее по файлу (среднее Ш28 = 45.1 мс/блок
прятало разброс). Ответчик поднимается отдельно — peer.py с IBB-ответчиком:
именно его время и есть предмет замера.

Две ловушки slixmpp 1.17, на которых первая версия зонда молча таймаутилась:
событие `iq` стреляет только на set/get (result/error забирает IqRouter в
future ответа), и add_event_handler("iq") не спасает от автоответа «no handlers
registered» — станция должна быть зарегистрирована в IqRouter. Поэтому ждём
future от iq.send().

СОСТОЯНИЕ (2026-12-27): на текущем стенде зонд не доходит до первого result
(ответчик peer.py `<open/>` принимает, но future `iq.send()` не разрешается), а
`RTT_SM=1` падает на `XEP_0198.enable_stream` — в slixmpp 1.17 этот метод
переименован. Опыт «одна переменная — XEP-0198» остался несыгранным; природу
40 мС в Ш28 меряет не зонд, а реле (см. ibb-cut.py).

Запуск (стенд поднят, см. research/sim/README.md):
    nix-shell -p python313Packages.slixmpp --command \
      "python research/sim/ibb-rtt.py peer@localhost 5292 200 4096"
"""
import asyncio
import logging
import os
import statistics
import sys
import time

if os.environ.get("RTT_DEBUG"):
    logging.basicConfig(level=logging.DEBUG, format="D %(message)s")

from slixmpp.xmlstream import ET  # noqa: E402

import slixmpp  # noqa: E402

BARE = sys.argv[1] if len(sys.argv) > 1 else "peer@localhost"
PORT = int(sys.argv[2]) if len(sys.argv) > 2 else 5292
BLOCKS = int(sys.argv[3]) if len(sys.argv) > 3 else 200
CHUNK = int(sys.argv[4]) if len(sys.argv) > 4 else 4096
IBB_NS = "http://jabber.org/protocol/ibb"


class Rtt(slixmpp.ClientXMPP):
    def __init__(self, jid, peer):
        super().__init__(jid, "секрет123", plugin_config={
            "feature_mechanisms": {"unencrypted_plain": True,
                                   "unencrypted_scram": True},
        })
        self.enable_direct_tls = False
        self.enable_starttls = False
        self.enable_plaintext = True
        self.peer = peer
        self.rtts = []
        self.error = None
        self.done = asyncio.Event()
        if os.environ.get("RTT_SM"):
            # Единственная переменная опыта: включённый XEP-0198. С ним сервер
            # на каждый наш блок пишет отдельный <a/> — и у следующей малой
            # записи сервера (нашего result) появляется повод залечь в Nagle.
            self.register_plugin("xep_0198")
            self.add_event_handler("session_start", self.enable_sm)
        self.add_event_handler("session_start", self.start)

    async def enable_sm(self, event):
        self["xep_0198"].enable_stream()

    async def start(self, event):
        self.loop.create_task(self.run())

    def mk(self, body_xml, iq_id):
        iq = self.Iq()
        iq["type"] = "set"
        iq["to"] = self.peer
        iq["id"] = iq_id
        iq.xml.append(ET.fromstring(body_xml))
        return iq

    async def roundtrip(self, body_xml, iq_id):
        t0 = time.monotonic()
        await self.mk(body_xml, iq_id).send()
        self.rtts.append(time.monotonic() - t0)

    async def run(self):
        try:
            await self.roundtrip(
                f'<open xmlns="{IBB_NS}" sid="rtt-1" block-size="{CHUNK}" '
                f'ack="0"/>', "rtt-open")
            payload = "a" * CHUNK
            for seq in range(BLOCKS):
                await self.roundtrip(
                    f'<data xmlns="{IBB_NS}" sid="rtt-1" seq="{seq}">'
                    f'{payload}</data>', f"rtt-data-{seq}")
        except Exception as exc:                      # noqa: BLE001
            self.error = exc
        finally:
            self.done.set()
            self.disconnect()

    def report(self):
        if self.error is not None:
            print(f"остановка: {type(self.error).__name__}")
        r = sorted(x * 1000 for x in self.rtts[1:])    # [0] — <open/>
        if not r:
            print("нет ни одного подтверждённого блока")
            return
        def pct(p):
            return r[min(len(r) - 1, int(len(r) * p))]
        print(f"блоков={len(r)} блок={CHUNK} "
              f"медиана={statistics.median(r):.2f}мс "
              f"мин={r[0]:.2f} п90={pct(.9):.2f} п99={pct(.99):.2f} "
              f"макс={r[-1]:.2f} cyclesуммарно={sum(r) / 1000:.3f}с")


async def _tick():
    await asyncio.sleep(0.05)


p = Rtt("tester@localhost/rtt", BARE)
p.connect("127.0.0.1", PORT)
deadline = time.monotonic() + 180
while not p.done.is_set() and time.monotonic() < deadline:
    p.loop.run_until_complete(_tick())
p.report()
