#!/usr/bin/env nix-shell
#! nix-shell -i python3 -p python313 python313Packages.slixmpp
"""
Тестирование MAM-запросов к ejabberd.
Отправляет сырые IQ-стэнсы — в точности как xmpp-tui.

Использование:
    XMPP_JID=sss@dark-alexandr.net XMPP_PASS='...' python3 test_mam.py
    XMPP_CONTACT=user@example.org python3 test_mam.py
"""
import asyncio, os, sys, logging, uuid
from datetime import datetime, timezone
from xml.etree import ElementTree as ET

logging.basicConfig(level=logging.WARNING, format='%(levelname)s: %(message)s')
mam_log = logging.getLogger('mam_test')
mam_log.setLevel(logging.INFO)

JID = os.environ.get('XMPP_JID', 'sss@dark-alexandr.net')
PASS = os.environ.get('XMPP_PASS')
CONTACT = os.environ.get('XMPP_CONTACT')
SERVER = os.environ.get('XMPP_SERVER', 'dark-alexandr.net')

if not PASS:
    mam_log.error("XMPP_PASS не задан")
    sys.exit(1)

try:
    import slixmpp
except ImportError as e:
    mam_log.error("slixmpp не установлен: %s", e)
    sys.exit(1)


def fmt_rfc3339(ts: int) -> str:
    dt = datetime.fromtimestamp(ts, tz=timezone.utc)
    return dt.strftime('%Y-%m-%dT%H:%M:%SZ')


def build_mam_query(jid: str, start: str = None, end: str = None,
                    no_with_filter: bool = False, rsm_before: bool = False,
                    max_: int = 50) -> str:
    """XML MAM-запроса, как в xmpp-tui."""
    lines = ['<query xmlns="urn:xmpp:mam:2">',
             '  <x xmlns="jabber:x:data" type="submit">',
             '    <field var="FORM_TYPE"><value>urn:xmpp:mam:2</value></field>']
    if start:
        lines.append(f'    <field var="start"><value>{start}</value></field>')
    if end:
        lines.append(f'    <field var="end"><value>{end}</value></field>')
    if not no_with_filter:
        lines.append(f'    <field var="with"><value>{jid}</value></field>')
    lines.append('  </x>')
    if max_ > 0:
        lines.append(f'  <set xmlns="http://jabber.org/protocol/rsm">')
        lines.append(f'    <max>{max_}</max>')
        if rsm_before:
            lines.append('    <before/>')
        lines.append('  </set>')
    lines.append('</query>')
    return '\n'.join(lines)


class MamTester(slixmpp.ClientXMPP):
    def __init__(self, jid, password):
        super().__init__(jid, password)
        self.add_event_handler('session_start', self.session_start)
        self.add_event_handler('message', self.on_message)
        self.add_event_handler('disconnected', self.on_disconnect)
        self.connected = asyncio.Event()
        self._results = []

    async def session_start(self, event):
        self.send_presence()
        self.connected.set()
        mam_log.info("Подключился как %s", self.boundjid)

    def on_disconnect(self, event):
        mam_log.info("Отключился")

    def on_message(self, msg):
        if not self._results is None:
            body = msg['body'] or ''
            stamp = None
            try:
                stamp = msg['delay']['stamp']
            except (KeyError, TypeError):
                pass
            from_ = str(msg['from'])
            self._results.append((stamp, from_, body[:120]))

    async def query_mam_raw(self, label: str, contact_jid: str,
                            start_ts: int = None, end_ts: int = None,
                            no_with_filter: bool = False,
                            rsm_before: bool = False,
                            max_: int = 50, timeout: float = 25.0) -> dict:
        """Отправить сырой MAM IQ-запрос и дождаться результата."""
        self._results = []

        start = fmt_rfc3339(start_ts) if start_ts else None
        end = fmt_rfc3339(end_ts) if end_ts else None

        mam_log.info("")
        mam_log.info("=== %s ===", label)
        mam_log.info("  jid=%s nwf=%s rsm_before=%s max=%d",
                     contact_jid, no_with_filter, rsm_before, max_)
        if start:
            mam_log.info("  range=[%s .. %s]", start, end or 'now')

        # Строим XML
        xml_str = build_mam_query(contact_jid, start, end, no_with_filter, rsm_before, max_)
        query_el = ET.fromstring(xml_str)

        # IQ
        iq_id = f'mam-{uuid.uuid4().hex[:8]}'
        iq = self.Iq()
        iq['type'] = 'set'
        iq['id'] = iq_id
        iq['to'] = SERVER
        iq.set_payload(query_el)

        mam_log.info("  Sending IQ id=%s ...", iq_id)

        try:
            # Отправляем и ждём IQ-result
            resp = await iq.send(timeout=timeout)

            # После IQ-result MAM-сообщения приходят как <message> стэнсы
            # Даём серверу время прислать все message стэнсы
            await asyncio.sleep(1.5)

            # Собираем результаты
            msgs = list(self._results)
            count = len(msgs)
            stamps = [(s, f, b) for (s, f, b) in msgs if s]
            if stamps:
                mam_log.info("  -> %d сообщений, диапазон: %s .. %s",
                             count, stamps[0][0], stamps[-1][0])
            else:
                mam_log.info("  -> 0 сообщений (пусто)")

            # Проверяем fin элемент в ответе
            complete = False
            for child in resp['xml']:
                if child.tag == '{urn:xmpp:mam:2}fin':
                    complete = child.get('complete') == 'true'
                    break

            if complete:
                mam_log.info("  MamFinished: complete=true")
            else:
                mam_log.warning("  MamFinished: complete=false (неполный архив)")

            return {'label': label, 'count': count, 'error': None}

        except asyncio.TimeoutError:
            mam_log.warning("  -> TIMEOUT (%ss)", timeout)
            return {'label': label, 'count': -1, 'error': 'timeout'}
        except Exception as e:
            mam_log.warning("  -> ERROR: %s", e)
            return {'label': label, 'count': -1, 'error': str(e)}

    async def get_roster(self):
        """Получить список контактов."""
        try:
            iq = self.Iq()
            iq['type'] = 'get'
            iq['to'] = self.boundjid.bare
            iq.set_payload(ET.fromstring('<query xmlns="jabber:iq:roster"/>'))
            resp = await iq.send(timeout=10)
            contacts = []
            for child in resp['xml']:
                if child.tag == '{jabber:iq:roster}query':
                    for item in child:
                        if item.tag == '{jabber:iq:roster}item':
                            jid = item.get('jid')
                            if jid:
                                contacts.append(jid)
            mam_log.info("Ростер: %d контактов", len(contacts))
            for c in contacts:
                mam_log.info("  - %s", c)
            return contacts
        except Exception as e:
            mam_log.warning("Не удалось получить ростер: %s", e)
            return []

    async def run_tests(self, contact_jid: str = None):
        """Запустить все MAM-тесты."""
        await self.connected.wait()
        await asyncio.sleep(1)
        mam_log.info("Сессия установлена, начинаем тесты")

        if contact_jid:
            jids = [contact_jid]
        else:
            jids = await self.get_roster()
            if not jids:
                mam_log.warning("Ростер пуст, тестируем с собой")
                jids = [str(self.boundjid.bare)]

        now = int(datetime.now(timezone.utc).timestamp())
        ts_2024 = int(datetime(2024, 1, 1, tzinfo=timezone.utc).timestamp())
        ts_2026 = int(datetime(2026, 1, 1, tzinfo=timezone.utc).timestamp())

        all_results = {}
        for jid in jids:
            mam_log.info("")
            mam_log.info("=" * 60)
            mam_log.info("ТЕСТЫ ДЛЯ %s", jid)
            mam_log.info("=" * 60)
            results = []

            tests = [
                (" 1. RSM before, no_with_filter",  jid, None, None, True, True, 50),
                (" 2. RSM before, with_filter",      jid, None, None, False, True, 50),
                (" 3. 1-day, no_with_filter",         jid, now-86400, now, True, False, 50),
                (" 4. 1-day, with_filter",            jid, now-86400, now, False, False, 50),
                (" 5. 2026 year, no_with_filter",     jid, ts_2026, now, True, False, 500),
                (" 6. 2026 year, with_filter",        jid, ts_2026, now, False, False, 500),
                (" 7. 2024 year, no_with_filter",     jid, ts_2024, ts_2026, True, False, 500),
                (" 8. 2024 year, with_filter",        jid, ts_2024, ts_2026, False, False, 500),
                (" 9. 2-week, no_with_filter",        jid, now-14*86400, now, True, False, 50),
                ("10. 2-week, with_filter",           jid, now-14*86400, now, False, False, 50),
                ("11. Full 2024-now, no_with_filter", jid, ts_2024, now, True, False, 500),
                ("12. Full 2024-now, with_filter",    jid, ts_2024, now, False, False, 500),
                ("13. No time range, no_with_filter", jid, None, None, True, False, 50),
            ]

            for (label, j, start_ts, end_ts, nwf, rsm_b, mx) in tests:
                r = await self.query_mam_raw(label, j,
                    start_ts=start_ts, end_ts=end_ts,
                    no_with_filter=nwf, rsm_before=rsm_b, max_=mx)
                results.append(r)

            all_results[jid] = results

        return all_results


async def main():
    tester = MamTester(JID, PASS)
    try:
        tester.connect((SERVER, 5222))
        await asyncio.wait_for(tester.connected.wait(), timeout=20.0)
    except Exception as e:
        mam_log.error("Не удалось подключиться: %s", e)
        return

    results = None
    try:
        results = await tester.run_tests(CONTACT)
    except Exception as e:
        mam_log.error("Ошибка тестов: %s", e)
        import traceback
        traceback.print_exc()
    finally:
        try:
            await tester.disconnect()
            await asyncio.sleep(0.5)
        except Exception:
            pass

    if not results:
        return

    print("\n" + "=" * 80)
    print("ИТОГОВЫЙ ОТЧЁТ ПО MAM-ТЕСТАМ")
    print("=" * 80)
    for jid, jid_results in results.items():
        print(f"\n--- {jid} ---")
        for r in jid_results:
            label = r['label']
            count = r['count']
            error = r.get('error')
            if error:
                print(f"  {label:<40s} ✗ {error}")
            else:
                status = '✓' if count > 0 else '·'
                print(f"  {label:<40s} {status} count={count}")


if __name__ == '__main__':
    asyncio.run(main())
