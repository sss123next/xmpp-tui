#!/usr/bin/env python3
"""Скриптуемый собеседник стенда: вторая сторона разговора с xmpp-tui.

Запуск (slixmpp из nix, в dev-оболочке клиента его нет):

    nix-shell -p python313Packages.slixmpp --command \
      "python research/sim/peer.py --jid peer@localhost --host 127.0.0.1 \
        --port 5322 --mode message --to tester@localhost --text 'привет'"

Режимы:
  message    — отправить --text адресату --to
  composing  — заранее набрать (XEP-0085) и отправить
  receipt    — отправить с запросом подтверждения доставки (XEP-0184)
  subscribe  — запросить подписку на присутствие
  muc        — войти в комнату --to и отправить groupchat
  watch      — ничего не слать, только печатать входящее (--timeout секунд)

Стандартный вывод пригоден для grep: строки вида `ВХОД: <от> <тело>`.
"""
import argparse
import asyncio
import sys
import time

import slixmpp


class Peer(slixmpp.ClientXMPP):
    def __init__(self, args):
        cfg = {}
        if not args.tls:
            # У feature_mechanisms по умолчанию unencrypted_plain=False и
            # unencrypted_scram=False: на открытотекстовом потоке остаётся
            # «No appropriate login method». Для loopback-стенда включаем.
            cfg["feature_mechanisms"] = {
                "unencrypted_plain": True,
                "unencrypted_scram": True,
            }
        super().__init__(args.jid, args.password, plugin_config=cfg)
        self.args = args
        if not args.tls:
            # В slixmpp 1.17 три независимых переключателя: прямой TLS,
            # STARTTLS и открытый текст. Для loopback-стенда нужен третий.
            self.enable_direct_tls = False
            self.enable_starttls = False
            self.enable_plaintext = True
        self.register_plugin("xep_0045")
        self.register_plugin("xep_0085")
        self.register_plugin("xep_0184")
        self.add_event_handler("session_start", self.on_start)
        self.add_event_handler("message", self.on_message)
        self.add_event_handler("presence_subscription", self.on_presence)

    def on_start(self, event):
        self.send_presence()
        self.get_roster()
        a = self.args
        if a.mode == "watch":
            print("ГОТОВ: сессия", flush=True)
            return
        if a.mode == "subscribe":
            self.send_presence_subscription(pto=a.to, ptype="subscribe")
            print("ИСХОД: subscribe ->", a.to, flush=True)
            return
        if a.mode == "muc":
            # slixmpp 1.17: `self["xep_0045"]` — deprecated-прокси, а метода
            # зовут `join_groupchat` (не `join_room`: `'XEP_0045' object has no
            # attribute 'join_room'`), и он coroutine. Блокирующий `time.sleep`
            # внутри event-колбэка вешает джойн («Task was destroyed but it is
            # pending»), поэтому вся сцена уходит задачей в цикл.
            plugin = self.plugin["xep_0045"]

            async def join_and_send():
                await plugin.join_groupchat(a.to, a.nick or a.jid.localpart)
                for i in range(a.repeat or 1):
                    ev = self.Message(sto=a.to, stype="groupchat")
                    ev["body"] = f"{a.text} #{i}"
                    ev.send()
                    print("ИСХОД: groupchat #{} ->".format(i), a.to, flush=True)

            asyncio.ensure_future(join_and_send())
            return
        msg = self.Message(sto=a.to, stype="chat")
        msg["body"] = a.text
        if a.mode == "composing":
            msg["chat_state"] = "composing"
            msg.send()
            time.sleep(0.5)
            msg = self.Message(sto=a.to, stype="chat")
            msg["body"] = a.text
        if a.mode == "receipt":
            msg.enable("receipt")
        msg.send()
        print("ИСХОД:", a.mode, "->", a.to, repr(a.text), flush=True)

    def on_message(self, msg):
        if msg["type"] in ("error",):
            print("ОШИБКА:", msg, flush=True)
            return
        body = msg["body"]
        state = msg.get("chat_state") if msg.get("chat_state") else ""
        print(f"ВХОД: {msg['from']} {state} {body!r}", flush=True)

    def on_presence(self, pres):
        print(f"ПРИСУТСТВИЕ: {pres['type'] or 'available'} {pres['from']}", flush=True)


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--jid", required=True)
    p.add_argument("--password", default="секрет123")
    p.add_argument("--host", default="127.0.0.1")
    p.add_argument("--port", type=int, default=5322)
    p.add_argument("--mode", default="message")
    p.add_argument("--to", default="")
    p.add_argument("--text", default="привет со скриптуемого пиринга")
    p.add_argument("--nick", default="")
    p.add_argument("--timeout", type=float, default=8.0)
    p.add_argument("--tls", action="store_true", help="не отключать STARTTLS")
    p.add_argument("--repeat", type=int, default=1, help="сколько раз повторить отправку (muc-режим)")
    a = p.parse_args()

    xmpp = Peer(a)
    xmpp.connect(a.host, a.port)
    # В slixmpp 1.17 нет process(): цикл крутится на asyncio-петле потока.
    loop = xmpp.loop
    loop.run_until_complete(asyncio.sleep(a.timeout))
    xmpp.disconnect()
    loop.run_until_complete(asyncio.sleep(0.3))
    return 0


if __name__ == "__main__":
    sys.exit(main())
