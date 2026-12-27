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
  presence   — чат + запрос подписки; пир рапортует присутствие
               `--show`/`--status` и публикует настроение `--mood`/`--mood-text`
               через PEP (XEP-0107). Триггер — ПЕРВОЕ из двух: встречная
               подписка клиента (`subscribe`/`subscribed` на проводе) либо
               таймер `--report-after`. Таймер — страховка, чтобы мёртвая
               сцена не выглядела живой: подписочная станция доходит ровно
               пока она МЕНЯЕТ ростер получателя. ejabberd 26 при неизменном
               ростере выбрасывает её молча (`ejabberd_sm:do_route/1`
               сворачивает `roster_in_subscription` с аккумулятором `false`,
               а `in_state_change(from|both, _, subscribe) -> none`), поэтому
               второй прогон той же сцены мёртв по построению — пул сервера
               переживает прогоны. Решает накопленный ростер, а не имя
               сервера (подробности — README, «Грабли серверов»); отсюда и
               `roster remove` с обеих сторон перед сценой.
  roster     — завести --to в ростере владельца: подключаться надо ВЛАДЕЛЬЦЕМ
               (--jid tester@localhost/seed), сервер сам разошлёт roster push
               по остальным ресурсам, включая живой клиент;
               `--subscription remove` — наоборот, стереть запись: сценарию
               нужно известное состояние подписки, а спул сервера переживает
               прогоны (см. про `both` выше)
  muc        — войти в комнату --to и отправить groupchat
  watch      — ничего не слать, только печатать входящее (--timeout секунд)

Входящий `subscribe` пир всегда подтверждает сам — без этого живой клиент
не получал бы нашего присутствия даже после своей подписки на нас.

Стандартный вывод пригоден для grep: строки вида `ВХОД: <от> <тело>`.
"""
import argparse
import asyncio
import sys
import time

import slixmpp
from slixmpp.xmlstream import ET

MOOD_NS = "http://jabber.org/protocol/mood"
PUBSUB_EVENT_NS = "http://jabber.org/protocol/pubsub#event"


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
        # Ш28: пир — собеседник IBB-замеров. Родной xep_0047 принимает
        # <open/> (authorized по умолчанию), отвечает result на каждый <data/>
        # и сам шлёт ack — ровно то, что требует стоп-энд-вейт машина клиента.
        cfg["xep_0047"] = {"auto_accept": True}
        super().__init__(args.jid, args.password, plugin_config=cfg)
        self.args = args
        if not args.tls:
            # В slixmpp 1.17 три независимых переключателя: прямой TLS,
            # STARTTLS и открытый текст. Для loopback-стенда нужен третий.
            self.enable_direct_tls = False
            self.enable_starttls = False
            self.enable_plaintext = True
        self.register_plugin("xep_0045")
        self.register_plugin("xep_0047")
        self.register_plugin("xep_0085")
        self.register_plugin("xep_0184")
        # Рапорт присутствия в режиме presence — ровно один раз, на первое
        # встречное подтверждение.
        self.reported = False
        self.add_event_handler("session_start", self.on_start)
        self.add_event_handler("message", self.on_message)
        # Событие называется `presence_<type>` (slixmpp/basexmpp.py:830-831),
        # `presence_subscription` — имя метода `send_presence_subscription`,
        # а не событие; `add_event_handler` (xmlstream.py:1028) принимает любое
        # имя молча, поэтому с прошлым именем обработчик не звался НИ РАЗУ: пир
        # не подтвержал подписку и не рапортовал присутствие/mood, и П.10
        # падал на обоих серверах, хотя их debug-логи показывали станции
        # клиента доставленными на сокет пира. Рапорт нужен сразу после
        # встречной подписки, берём обе ветки (`subscribe` — нас просят,
        # `subscribed` — нас подтвердили); `reported` не даст отработать дважды.
        self.add_event_handler("presence_subscribe", self.on_presence)
        self.add_event_handler("presence_subscribed", self.on_presence)
        self.add_event_handler("iq", self.on_iq)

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
        if a.mode == "presence":
            # Сцена для проверки статуса и настроения контакта: сообщение
            # открывает клиенту возможность implicit-подписаться (RFC 6121
            # §3.2), а своя просьба `subscribe` даёт клиенту повод нас
            # подтверждать. Рапорт presence+mood отложен до встречной подписки
            # от клиента (см. on_presence) — до него сервер не стал бы
            # доставлять наше присутствие.
            msg = self.Message(sto=a.to, stype="chat")
            msg["body"] = a.text
            msg.send()
            print("ИСХОД: chat ->", a.to, repr(a.text), flush=True)
            self.send_presence_subscription(pto=a.to, ptype="subscribe")
            print("ИСХОД: subscribe ->", a.to, flush=True)
            # Страховка, а не основной путь: на стендовом ejabberd станции
            # подписки до нас могут не дойти (см. docstring режима), и без
            # таймера сцена висела бы мёртвой — не из-за клиента, а из-за
            # молчания сервера. Основным путём остаётся on_presence: он
            # срабатывает на порядок раньше, а таймер лишь не даёт сцене
            # задохнуться, когда подписочного обмена на проводе нет.
            if a.report_after > 0:
                async def late_report():
                    await asyncio.sleep(a.report_after)
                    self.report_back("таймер")

                asyncio.ensure_future(late_report())
            return
        if a.mode == "roster":
            # Ростер клиента наполняется только сервером (клиент умеет читать и
            # удалять, добавлять — нет), а `/remove` спрашивает подтверждение
            # лишь у тех, кто в ростере лежит. Без посева сценарий П.7 проходил
            # по ветке «сразу удалили», ничего не проверяя.
            #
            # IQ-set от собственного ресурса — законный путь (RFC 6121 §2.3.3):
            # сервер сохраняет запись и сам рассылает roster push остальным
            # ресурсам, так что живой клиент получает контакт не перезапускаясь.
            # `send(str)` в slixmpp на провод не уходит (проверено 2026-12-24),
            # здесь `send_raw` — он пишет байты прямо в транспорт.
            name = a.nick or a.to.split("@")[0]
            if a.subscription == "remove":
                # RFC 6121 §2.4.3: у удаляемой записи кроме jid обязан быть
                # только subscription — `name` в ивенте лишний, серверы на него
                # не смотрят, но и молча проигнорировать могут.
                item = f"<item jid='{a.to}' subscription='remove'/>"
            else:
                item = (f"<item jid='{a.to}' name='{name}'"
                        f" subscription='{a.subscription}'/>")
            self.send_raw("<iq type='set' id='seed-roster-1'>"
                          f"<query xmlns='jabber:iq:roster'>{item}</query>"
                          "</iq>")
            print("ИСХОД: roster set ->", a.to, flush=True)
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

    def on_iq(self, iq):
        # IBB сюда не доходит: xep_0047 зарегистрирован с auto_accept и
        # съедает <open/>/<data/>/<close/> раньше, чем диспатч коснётся
        # событий ('iq' с неизвестным ns slixmpp вообще не зовёт — Ш28).
        # Ответ на посев ростера — единственное доказательство кроме панели
        # клиента, что сервер запись принял (без `<query xmlns=roster>` станции
        # не печатаем: в watch/muc-режимах лог остаётся про сообщения).
        if "jabber:iq:roster" not in str(iq.xml):
            return
        print(f"IQ: {iq['type']} от={iq['from']} id={iq['id']}", flush=True)
        if iq["type"] == "set":
            # Ростер-пуш требует пустой result (RFC 6121 §2.6); без ответа
            # slixmpp вернёт ошибку и сервер зальёт журнал ею.
            try:
                self.make_iq_result(ien=iq).send()
            except Exception as e:
                print(f"IQ: ответ не отправлен ({e})", flush=True)

    def on_presence(self, pres):
        err = pres["error"] if pres["type"] == "error" else None
        print(f"ПРИСУТСТВИЕ: {pres['type'] or 'available'} {pres['from']}"
              + (f" ОТКАЗ: {err}" if err is not None else ""), flush=True)
        if pres["type"] == "subscribe":
            # Автоматическое подтверждение (RFC 6121 §3.2.1): скриптуемый пир
            # — не человек, спрашивать некого.
            self.send_presence_subscription(pto=pres["from"], ptype="subscribed")
            print(f"ОДОБРЕНИЕ: subscribe от {pres['from']} → subscribed", flush=True)
        self.report_back("подписка")

    def report_back(self, why="подписка"):
        """Рапорт присутствия и настроения — после встречной подписки клиента.

        Держимся за `subscribed`: до него сервер не пересылает нашему
        подписчику ничего, и станция ушла бы в пустоту (ровно та причина,
        по которой статус контакта не работал и у настоящего клиента).
        Причина рапорта печатается в журнал: `подписка` означает, что станция
        дошла, `таймер` — что сервер её проглотил (на стендовом ejabberd так
        бывает при уже подписанном ростере) и сцену вытащил страховочный путь.
        """
        if self.args.mode != "presence" or self.reported:
            return
        self.reported = True
        a = self.args
        print(f"РАПОРТ: {why}", flush=True)
        self.send_presence(pto=a.to, pshow=a.show or None, pstatus=a.status or None)
        print(f"ИСХОД: presence show={a.show!r} status={a.status!r} -> {a.to}",
              flush=True)
        if a.mood:
            self.send_mood_pep(a.to, a.mood, a.mood_text)

    def send_mood_pep(self, to, mood, text=""):
        """XEP-0107 через PEP: headline с pubsub-событием на узел mood.

        Неперсистентный узел — payload (`<mood>`) лежит в `<items/>` напрямую,
        без обёртки `<item/>`; так это делают Gajim и Movim.
        """
        inner = f"<{mood} xmlns='{MOOD_NS}'/>"
        if text:
            inner += f"<text xmlns='{MOOD_NS}'>{text}</text>"
        xml = (f"<event xmlns='{PUBSUB_EVENT_NS}'>"
               f"<items node='{MOOD_NS}'>"
               f"<mood xmlns='{MOOD_NS}'>{inner}</mood>"
               "</items></event>")
        msg = self.Message(sto=to, stype="headline")
        msg.append(ET.fromstring(xml))
        msg.send()
        print(f"ИСХОД: mood PEP {mood} ({text!r}) -> {to}", flush=True)


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--jid", required=True)
    p.add_argument("--password", default="секрет123")
    p.add_argument("--host", default="127.0.0.1")
    p.add_argument("--port", type=int, default=5322)
    p.add_argument("--mode", default="message")
    p.add_argument("--to", default="")
    p.add_argument("--text", default="привет со скриптуемого пиринга")
    p.add_argument("--text-bytes", type=int, default=0,
                   help="дополнить --text латиницей до ровно N байт (гигантская станция)")
    p.add_argument("--nick", default="")
    p.add_argument("--timeout", type=float, default=8.0)
    p.add_argument("--tls", action="store_true", help="не отключать STARTTLS")
    p.add_argument("--repeat", type=int, default=1, help="сколько раз повторить отправку (muc-режим)")
    p.add_argument("--no-configure", action="store_true",
                   help="не отправлять форму комнаты (muc-режим: оставить её залоченной)")
    p.add_argument("--subscription", default="both",
                   help="атрибут subscription у записи ростера (roster-режим)")
    p.add_argument("--show", default="",
                   help="presence show для presence-режима (chat|away|xa|dnd)")
    p.add_argument("--status", default="",
                   help="текст <status/> для presence-режима")
    p.add_argument("--mood", default="",
                   help="имя настроения XEP-0107 для presence-режима (напр. happy)")
    p.add_argument("--mood-text", default="",
                   help="произвольный текст настроения")
    p.add_argument("--report-after", type=float, default=5.0,
                   help="страховочная задержка рапорта в presence-режиме, сек "
                        "(0 — рапортовать только по подписочной станции)")
    a = p.parse_args()
    if a.text_bytes:
        # Размер считаем в байтах UTF-8, не в знаках: кап на стороне клиента
        # (`scrub::MAX_INBOUND_BODY`) измеряется байтами, и «отправлено 5 MiB»
        # должно означать ровно 5 MiB на проводе. Кириллица здесь не годится —
        # она двубайтная, поэтому добиваем латиницей.
        pad = a.text_bytes - len(a.text.encode("utf-8"))
        if pad > 0:
            a.text += "x" * pad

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
