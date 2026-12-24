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


async def configure_room(plugin, room):
    """Отправить форму конфигурации комнаты обратно (XEP-0045 §8.1).

    Без этого комната, рождённая первым join'ом, на Prosody остаётся залоченной:
    `muc/lock.lib.lua` при создании ставит лок (`muc_room_locking` по умолчанию
    true, `muc_room_lock_timeout` — 5 минут) и до `muc-config-submitted`
    отвечает `cancel/item-not-found` без `<text/>` на вход любого, кроме
    создателя. Отсюда и «You must be joined to access the message archive» у
    клиента: отказ входа, а архив лишь честно требует участничества. ejabberd
    комнаты не лочит — поэтому комнатный MAM на нём проходил с первого раза.

    `muc#roomconfig_persistentroom = 1` вдобавок держит комнату после ухода
    последнего участника: вместе с ней не исчезает комнатное хранилище, и
    архив комнаты можно спрашивать, когда пира в комнате уже нет.
    """
    try:
        form = await plugin.get_room_config(room)
    except Exception as e:                     # не владелец, сервер без формы
        print(f"ФОРМА: не запрошена ({e})", flush=True)
        return
    fields = form.get_fields()
    var = "muc#roomconfig_persistentroom"
    if var in fields:
        fields[var].set_value("1")
    else:
        form.add_field(var=var, value="1")
    try:
        await plugin.set_room_config(room, form)
        print("ФОРМА: принята — лок снят, persistent=1", flush=True)
    except Exception as e:
        print(f"ФОРМА: отклонена ({e})", flush=True)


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
                if not a.no_configure:
                    await configure_room(plugin, a.to)
                for i in range(a.repeat or 1):
                    ev = self.Message(sto=a.to, stype="groupchat")
                    ev["body"] = f"{a.text} #{i}"
                    ev.send()
                    print("ИСХОД: groupchat #{} ->".format(i), a.to, flush=True)

            asyncio.ensure_future(join_and_send())
            return
        if a.mode == "composing":
            msg = self.Message(sto=a.to, stype="chat")
            msg["body"] = a.text
            msg["chat_state"] = "composing"
            msg.send()
            time.sleep(0.5)
            msg = self.Message(sto=a.to, stype="chat")
            msg["body"] = a.text
            msg.send()
            print("ИСХОД:", a.mode, "->", a.to, repr(a.text), flush=True)
            return
        # `--repeat` работает и в обычном режиме: П.5 набивает архив пачкой
        # станций с нумерованными телами, чтобы потом вырезать из локальной
        # истории середину пачки и проверить, что `/mam fillgaps` приносит
        # именно её. Без номеров выборка «какие строки вырезали» невозможна.
        n = max(1, a.repeat or 1)
        for i in range(n):
            msg = self.Message(sto=a.to, stype="chat")
            msg["body"] = a.text if n == 1 else f"{a.text} #{i}"
            if a.mode == "receipt":
                msg.enable("receipt")
            msg.send()
            print("ИСХОД:", a.mode, "->", a.to, repr(msg["body"]), flush=True)
            if n > 1:
                time.sleep(0.3)

    def on_message(self, msg):
        if msg["type"] in ("error",):
            print("ОШИБКА:", msg, flush=True)
            return
        body = msg["body"]
        state = msg.get("chat_state") if msg.get("chat_state") else ""
        print(f"ВХОД: {msg['from']} {state} {body!r}", flush=True)

    def on_presence(self, pres):
        err = pres["error"] if pres["type"] == "error" else None
        print(f"ПРИСУТСТВИЕ: {pres['type'] or 'available'} {pres['from']}"
              + (f" ОТКАЗ: {err}" if err is not None else ""), flush=True)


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
    p.add_argument("--no-configure", action="store_true",
                   help="не отправлять форму комнаты (muc-режим: оставить её залоченной)")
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
