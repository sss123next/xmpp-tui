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
  openpgp    — независимая OpenPGP-половина (XEP-0373): ключ живёт в отдельном
               каталоге --keyring (GNUPGHOME) и сделан **gpg**, а не клиентом,
               поэтому проверка настоящая — читает наш шифротект чужая
               реализация. Пир публикует свой armor в PEP (`urn:xmpp:openpgp:0:
               public-keys:<fpr>`), ждёт, пока клиент вывесит свой, достаёт его
               оттуда же (`disco#items` + `pubsub items`) и импортирует; ждёт
               от клиента `<openpgp>`, расшифровывает gpg-ем и печатает
               `РАСШИФРОВАНО: <текст>` вместе с `GPG: [GNUPG:] SIG_ID/GOODSIG/
               VALIDSIG` — это доказательство и чтения, и того, что подпись
               сошлась; затем шлёт в ответ свой signcrypt. Перед публикацией
               заводит --to в своём ростере (`from`): доступ к PEP-узлу сервер
               считает по ростеру публикатора (XEP-0163 §5.3.3, модель
               `presence`), а без записи в ростере `disco#items` отвечает
               пустотой — клиент честно рапортует «не публикует ключей», и
               виноват был бы клиент, которого нет.

Входящий `subscribe` пир всегда подтверждает сам — без этого живой клиент
не получал бы нашего присутствия даже после своей подписки на нас.

Стандартный вывод пригоден для grep: строки вида `ВХОД: <от> <тело>`.
"""
import argparse
import asyncio
import base64
import os
import re
import subprocess
import sys
import time

import slixmpp
from slixmpp.exceptions import IqError, IqTimeout
from slixmpp.stanza.iq import Iq
from slixmpp.xmlstream import ET

MOOD_NS = "http://jabber.org/protocol/mood"
PUBSUB_EVENT_NS = "http://jabber.org/protocol/pubsub#event"
PUBSUB_NS = "http://jabber.org/protocol/pubsub"
DISCO_ITEMS_NS = "http://jabber.org/protocol/disco#items"
OX_NS = "urn:xmpp:openpgp:0"
OX_PUBKEYS_NS = "urn:xmpp:openpgp:0:public-keys"
# Тот же текст, что кладёт в `<body/>` клиент (`ENCRYPTED_STUB_BODY`);
# пир печатает его в журнал как есть — это и есть доказательство, что в
# открытой части станции текста нет.
OX_STUB_BODY = "This message is OpenPGP-encrypted."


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
        # OpenPGP-режим: приходящие `<openpgp>` копятся здесь, пока не найден
        # ключ клиента (без него подпись не сверить), и обрабатываются сразу,
        # когда ключ уже в руках. Порядок на проводе не гарантирован: клиент
        # успевает выслать маркер раньше, чем мы допросим его PEP.
        self.ox_blobs = []
        self.ox_peer_fpr = None
        self.ox_ready = False
        self.ox_pending = {}
        self.ox_replied = False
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
        if a.mode == "openpgp":
            # Вся сцена — одной задачей: публикация, ростер, поиск ключа
            # клиента, дешифровка и ответ. В event-колбэке блокироваться
            # нельзя (вешает джойн — см. muc-режим), поэтому в цикл.
            asyncio.ensure_future(self.openpgp_flow())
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
        if self.args.mode == "openpgp":
            blob = self.ox_extract_blob(msg)
            if blob is not None:
                # Тело при шифровании — заглушка: то, что в открытой части
                # станции текста нет, видно прямо здесь, в журнале.
                print(f"OPENPGP: станс от {msg['from']} несёт {len(blob)} байт "
                      f"OpenPGP, открытое тело: {body!r}", flush=True)
                self.ox_blobs.append((str(msg["from"]), blob))
                if self.ox_ready:
                    asyncio.ensure_future(self.ox_open_all())

    def on_iq(self, iq):
        # Ответы на собственные запросы сюда не попадают: их забирает slixmpp
        # (см. `ask`), и это событие — только для входящих запросов.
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

    # ------------------------------------------------------------------
    # OpenPGP (XEP-0373) — независимая половина на gpg
    # ------------------------------------------------------------------

    def gpg(self, *args, stdin=b""):
        """Вызов системного gpg в отдельном GNUPGHOME.

        Ключи, шифрование и дешифровку делает НЕ клиент и не slixmpp, а
        gpg: «интероп», сыгранный одной и той же библиотекой с двух сторон,
        ничего не проверяет.
        """
        env = dict(os.environ, GNUPGHOME=self.args.gnupg)
        return subprocess.run(
            ["gpg", "--batch", "--yes", "--no-tty", "--pinentry-mode", "loopback",
             *args],
            input=stdin, env=env, capture_output=True)

    def ox_primary_fprs(self):
        """Отпечатки первичных ключей кольцевой (подключей тут нет).

        В `--with-colons` отпечаток идёт строкой `fpr:` и для primary, и для
        каждого subkey; первичный — первый после строки `pub:`.
        """
        proc = self.gpg("--with-colons", "--list-keys")
        fprs, want = [], False
        for row in proc.stdout.decode(errors="replace").splitlines():
            f = row.split(":")
            if f[0] == "pub":
                want = True
            elif f[0] == "fpr" and want:
                fprs.append(f[9])
                want = False
        return fprs

    async def ask(self, xml, timeout=10):
        """Отправить IQ и дождаться ответа сервера (None — только по таймауту).

        `send_raw` для этого не годится, и это не догадка, а замер: на живом
        Prosody событие `iq` не вызывается НИ РАЗУ на ответы — зонд, поднявший
        за 30 с disco#info самого сервера, насчитал 0 событий. slixmpp забирает
        `result`/`error` себе, и станция до обработчиков не доходит: пир видел
        «нет ответа» ровно там, где сервер уже отдал `result` (видно в его
        debug.log). Отсюда единственный честный путь — штатный
        `await iq.send(timeout=)`, который возвращает станцию ответа.

        Ошибку сервера slixmpp превращает в IqError; её печатаем, а не глотаем:
        молчаливое `service-unavailable` неотличимо от «клиент не выложил
        ключ», а это ровно тот случай, ради которого сценарий и затеян.
        """
        try:
            return await Iq(self, xml=ET.fromstring(xml)).send(timeout=timeout)
        except IqTimeout:
            print(f"IQ: нет ответа за {timeout} с на {xml[:50]}…", flush=True)
            return None
        except IqError as e:
            print(f"IQ: сервер ответил ошибкой {e.etype}/{e.condition}",
                  flush=True)
            return e.iq

    async def openpgp_flow(self):
        """Публикация → поиск ключа клиента → дешифровка → ответ шифром."""
        a = self.args
        os.makedirs(a.gnupg, exist_ok=True)
        os.chmod(a.gnupg, 0o700)
        known = self.ox_primary_fprs()
        if a.fpr:
            fpr = a.fpr
        elif known:
            fpr = known[0]
            print(f"КОЛЬЦЕВАЯ: уже есть {fpr} — перегенерации нет", flush=True)
        else:
            # Отпечаток обязан переживать перезапуск стенда: с новым ключом
            # прежняя запись клиента падает на TOFU («отпечаток сменился») и
            # шифрование останавливается — прогон покраснел бы не по вине
            # проверяемого кода.
            proc = self.gpg("--passphrase", "", "--quick-gen-key",
                            a.gpg_name, "default", "default", "never")
            if proc.returncode != 0:
                print("КЛЮЧ: gpg не создал ключ: "
                      + proc.stderr.decode(errors="replace").strip()[-300:],
                      flush=True)
                return
            fresh = [f for f in self.ox_primary_fprs() if f not in known]
            if not fresh:
                print("КЛЮЧ: создан, но в кольцевой не найден", flush=True)
                return
            fpr = fresh[0]
        a.fpr = fpr
        print(f"ОТПЕЧАТОК: {fpr}", flush=True)

        proc = self.gpg("--armor", "--export", fpr)
        if proc.returncode != 0:
            print("КЛЮЧ: экспорт armor не удался: "
                  + proc.stderr.decode(errors="replace").strip()[-300:],
                  flush=True)
            return
        armor = proc.stdout.decode()
        with open(a.key_file, "w") as fh:
            fh.write(armor)
        print(f"КЛЮЧ: armor {len(armor)} байт → {a.key_file}", flush=True)

        # XEP-0373 §4: узел `urn:xmpp:openpgp:0:public-keys:<fpr>`, предмет с
        # id=отпечаток и `<public-key>` внутри `<openpgp/>`.
        node = f"{OX_PUBKEYS_NS}:{fpr}"
        iq = await self.ask(
            "<iq type='set' id='ox-pub-1'>"
            f"<pubsub xmlns='{PUBSUB_NS}'>"
            f"<publish node='{node}'>"
            f"<item id='{fpr}'>"
            f"<openpgp xmlns='{OX_NS}'><public-key>{armor}</public-key></openpgp>"
            "</item></publish></pubsub></iq>")
        print(f"PEP: публикация {node} → "
              f"{iq['type'] if iq is not None else 'нет ответа'}", flush=True)

        # Открытое приветствие + просьба подписки. Это не вежливость, а
        # протокольная необходимость: доступ к PEP-узлу сервер считает по
        # ростеру публикатора (XEP-0163 §5.3.3, модель `presence`), а записи
        # в ростере пира не появятся, пока клиент сам не попросит подписку.
        # Просьбу он шлёт сам — implicit subscription RFC 6121 §3.2 на первое
        # личное сообщение (`implicit_subscribe` в `src/xmpp/mod.rs`), а пир
        # подтверждает её автоматически (`on_presence`). Вот с этого момента
        # `disco#items` и начинает отвечать.
        hello = self.Message(sto=a.to, stype="chat")
        hello["body"] = a.text
        hello.send()
        print(f"ИСХОД: открытое приветствие → {a.to}: {a.text!r}", flush=True)
        self.send_presence_subscription(pto=a.to, ptype="subscribe")
        print("ИСХОД: subscribe ->", a.to, flush=True)

        got = await self.ox_find_client_key()
        if got is None:
            print("PEP: ключ клиента не найден — входящие расшифруем, "
                  "подпись сверить будет нечем", flush=True)
        else:
            self.ox_peer_fpr = got
            self.ox_ready = True
        if a.reply_now and self.ox_peer_fpr:
            # Ответ, не дожидаясь маркера: сценарию после рестарта нужно
            # проверить только одно — читает ли клиент шифротекст ключом,
            # загруженным с диска. Ждать для этого его исходящее — значило бы
            # проверять заодно и отправку, то есть ровно то, что уже
            # проверено в p31-ox-encrypt.
            self.ox_replied = True
            self.ox_send_encrypted(a.reply, self.ox_peer_fpr)
            if a.exit_after_reply > 0:
                asyncio.ensure_future(self.ox_go_away())
        await self.ox_open_all()

    async def ox_find_client_key(self):
        """disco#items → pubsub items → armor → gpg --import (XEP-0373 §4).

        Клиент публикует ключ по команде, а не по таймеру, поэтому опрос с
        дедлайном, а не одна попытка: иначе гонка стартов решилась бы
        временем, а не протоколом.
        """
        a = self.args
        deadline = time.time() + a.key_deadline
        attempt = 0
        while time.time() < deadline:
            attempt += 1
            iq = await self.ask(
                f"<iq type='get' to='{a.to}' id='ox-disco-{attempt}'>"
                f"<query xmlns='{DISCO_ITEMS_NS}'/></iq>")
            nodes = []
            if iq is not None:
                for item in iq.xml.iter(f"{{{DISCO_ITEMS_NS}}}item"):
                    node = item.get("node") or ""
                    if node.startswith(OX_PUBKEYS_NS + ":"):
                        nodes.append(node)
            if not nodes:
                print(f"PEP: у {a.to} пока нет узла OpenPGP "
                      f"(попытка {attempt})", flush=True)
                await asyncio.sleep(2)
                continue
            node = nodes[0]
            print(f"PEP: узел {node}", flush=True)
            iq = await self.ask(
                f"<iq type='get' to='{a.to}' id='ox-items-{attempt}'>"
                f"<pubsub xmlns='{PUBSUB_NS}'>"
                f"<items node='{node}'/></pubsub></iq>")
            armor = ""
            if iq is not None:
                # Формат два. Легаси `<openpgp><public-key>`armor` — публикуем
                # так сами (и клиент читает эту ветку). Спековый §4.1
                # `<pubkey><data>` base64 — публикует клиент; без её разбора
                # клиентский узел оставался бы пустым при живом PEP.
                for pk in iq.xml.iter(f"{{{OX_NS}}}public-key"):
                    armor = (pk.text or "").strip()
                    if armor:
                        break
            if not armor and iq is not None:
                for pk in iq.xml.iter(f"{{{OX_NS}}}pubkey"):
                    for d in pk.iter(f"{{{OX_NS}}}data"):
                        raw = "".join((d.text or "").split())
                        try:
                            armor = base64.b64decode(raw).decode("utf-8", "replace").strip()
                        except Exception:
                            continue
                        if armor:
                            break
                    if armor:
                        break
            if not armor:
                print("PEP: в узле нет ни `<public-key>`, ни `<pubkey><data>` "
                      "— ждём дальше", flush=True)
                await asyncio.sleep(2)
                continue
            with open(a.client_key_file, "w") as fh:
                fh.write(armor + "\n")
            if self.gpg("--import", stdin=armor.encode()).returncode != 0:
                print("PEP: gpg не принял ключ клиента", flush=True)
                return None
            # Отпечаток читается прямо из брони, а не диффом кольцевой: на
            # втором прогоне ключ клиента уже в keyring, gpg молча отвечает
            # «не изменено», список «свежих» пуст — и пир объявлял существующий
            # ключ «не найденным», глухо молчал на входящий шифротекст и
            # красил весь П.31 (прогон 2026-12-27).
            rep = self.gpg("--with-colons", "--show-keys", stdin=armor.encode())
            fpr = next((row.split(":")[9] for row in
                        rep.stdout.decode(errors="replace").splitlines()
                        if row.startswith("fpr:") and len(row.split(":")) > 9),
                       None)
            print(f"PEP: ключ клиента импортирован → {a.client_key_file}"
                  + (f" (отпечаток {fpr})" if fpr else " (отпечаток не прочитан)"),
                  flush=True)
            return fpr
        print(f"PEP: за {a.key_deadline} с узла OpenPGP у {a.to} не дождались",
              flush=True)
        return None

    def ox_extract_blob(self, msg):
        """Бинарный OpenPGP-блоб из `<openpgp><payload>base64</payload></openpgp>`.

        Профиль клиента (и наш) держит base64 в `<payload>`-потомке, а не
        текстом самого `<openpgp/>`, как §3 спеки; читаем обе раскладки, чтобы
        пир не отверг станс другой реализации.
        """
        for el in msg.xml.iter(f"{{{OX_NS}}}openpgp"):
            texts = [(c.text or "").strip()
                     for c in el.iter(f"{{{OX_NS}}}payload")]
            text = next((t for t in texts if t), (el.text or "").strip())
            if not text:
                continue
            try:
                return base64.b64decode(text)
            except Exception as e:
                print(f"OPENPGP: base64 не разобрался ({e})", flush=True)
                return None
        return None

    async def ox_open_all(self):
        while self.ox_blobs:
            frm, blob = self.ox_blobs.pop(0)
            self.ox_open_one(frm, blob)

    def ox_open_one(self, frm, blob):
        """Расшифровать пришедший контейнер и показать, что внутри.

        Статус gpg (`[GNUPG:] GOODSIG/VALIDSIG/ERRSIG/NO_PUBKEY`) печатается
        отдельными строками: он и есть доказательство, что подпись под
          шифротекстом сошлась с ключом отправителя, а не «дешифровка
        вернула какие-то байты».
        """
        proc = self.gpg("--status-fd", "2", "--decrypt", stdin=blob)
        if proc.returncode == 0:
            print(f"РАСШИФРОВАНО: {proc.stdout.decode('utf-8', 'replace')}",
                  flush=True)
        else:
            print(f"РАСШИФРОВАНО: НЕ ВЫШЛО (код {proc.returncode})", flush=True)
        for row in proc.stderr.decode(errors="replace").splitlines():
            if "[GNUPG:]" in row and any(k in row for k in
                                         ("GOODSIG", "VALIDSIG", "ERRSIG",
                                          "NO_PUBKEY", "TRUST_")):
                print("GPG:", row.strip()[:200], flush=True)
        if self.ox_ready and not self.ox_replied and proc.returncode == 0:
            self.ox_replied = True
            self.ox_send_encrypted(self.args.reply, self.ox_peer_fpr)
            if self.args.exit_after_reply > 0:
                asyncio.ensure_future(self.ox_go_away())

    async def ox_go_away(self):
        """Уйти через N секунд после ответа.

        Пир поднимается `nohup … &` и переживает свой `sh:`-шаг; без ухода он
        досиживал до `--timeout`, оставаясь сиротой после драйвера и держал
        сокет — следующий прогон видел живое соединение там, где его уже не
        должно быть.
        """
        await asyncio.sleep(self.args.exit_after_reply)
        print("ГОТОВ: сцена сыграна, пир уходит", flush=True)
        self.disconnect()
        await asyncio.sleep(0.3)
        os._exit(0)

    def ox_send_encrypted(self, text, recipient_fpr):
        """signcrypt от gpg: подписать своим и зашифровать на ключ клиента."""
        if not recipient_fpr:
            print("ШИФР: ключа клиента нет — отвечать шифротекстом нечем",
                  flush=True)
            return
        # Без «!» на хвосте: он велит gpg не искать шифрующий подключ и
        # брать ключ как назван — а первичный ключ клиента [SC] для
        # шифрования непригоден («Непригодный открытый ключ», прогон
        # П.31 2026-12-27). Полный 40-символьный отпечаток первичного
        # ключа и так исключает чужую кольцевую.
        proc = self.gpg("--trust-model", "always", "--compress-algo", "zip",
                        "--recipient", recipient_fpr,
                        "--local-user", self.args.fpr,
                        "--sign", "--encrypt", "--output", "-",
                        stdin=text.encode("utf-8"))
        if proc.returncode != 0:
            print("ШИФР: gpg не зашифровал", flush=True)
            return
        b64 = base64.b64encode(proc.stdout).decode()
        self.send_raw(
            f"<message to='{self.args.to}' type='chat'>"
            f"<body>{OX_STUB_BODY}</body>"
            f"<openpgp xmlns='{OX_NS}'>"
            f"<payload xmlns='{OX_NS}'>{b64}</payload></openpgp></message>")
        print(f"ИСХОД: signcrypt → {self.args.to} ({len(proc.stdout)} байт "
              f"OpenPGP, {len(b64)} base64), plaintext: {text!r}", flush=True)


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
    # --- openpgp-режим ---
    p.add_argument("--gnupg", default="/tmp/peer-gnupghome",
                   help="GNUPGHOME кольцевой пира (создаётся, ключ генерируется один раз)")
    p.add_argument("--gpg-name", default="Peer Bot <peer@localhost>",
                   help="UID генерируемого ключа")
    p.add_argument("--fpr", default="",
                   help="отпечаток ключа пира (пусто — взять из кольцевой или создать)")
    p.add_argument("--key-file", default="/tmp/peer-ox.asc",
                   help="куда положить armor публичного ключа пира")
    p.add_argument("--client-key-file", default="/tmp/client-ox.asc",
                   help="куда сохранить armor ключа клиента, вытащенный из его PEP")
    p.add_argument("--key-deadline", type=float, default=60.0,
                   help="сколько секунд опрашивать PEP клиента на узел OpenPGP")
    p.add_argument("--reply", default="ОТ-ПИРА-СКВОЗЬ-GPG",
                   help="текст, который пир зашифрует и пришлёт клиенту")
    p.add_argument("--reply-now", action="store_true",
                   help="ответить шифром сразу, как только найден ключ клиента, "
                        "не дожидаясь входящего шифротекста (сценарий после рестарта)")
    p.add_argument("--exit-after-reply", type=float, default=0.0,
                   help="уйти через N секунд после отправки шифротекста (0 — сидеть до --timeout)")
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
