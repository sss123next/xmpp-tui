#!/usr/bin/env python3
"""Генератор длинной комнатной истории с дырами — прямо в хранилище Prosody.

Зачем: живым трафиком дыры в годы не сделать, а проверять `/mam` нужно ровно
на них. Скрипт дописывает в list-хранилище `mod_muc_mam` станции с нужными
штампами времени, поэтому история выглядит так, будто комната живёт годами.

Хранилище — обычный Lua-чанк (см. util/datamanager.lua): каждая станция —
вызов `item({...});` с начала строки; `archive:find` (mod_storage_internal.lua)
ищет начало временного диапазона через binary_search по полю `when`, поэтому
файл обязан быть строго по возрастанию `when`. RSM-пагинация режет список по
позиции и по `key`, а `key` у Prosody — UUIDv7: старшие 48 бит = unix-ms, так
что порядок ключей совпадает с хронологией. Генератор держит обе инварианты.

Порядок работы (иначе Prosody перезапишет/перекэширует файл):
  1. остановить Prosody и клиент;
  2. python3 mk-long-history.py <путь к muc%2dmam.list>;
  3. удалить соседний <имя>.lidx (индекс смещений — иначе устаревший);
  4. запустить Prosody.

Скрипт идемпотентен: станции, выпущенные им ранее (тело начинается с маркера),
при повторном запуске выбрасываются, чужие — сохраняются как есть.
"""

import argparse
import datetime as dt
import hashlib
import os
import re
import sys

MARKER = "история"  # префикс тела наших станций — по нему узнаём свои

# ─── Хронология стенда ────────────────────────────────────────────────────────
# (старт, число станций, шаг внутри блока в секундах, дыра ПЕРЕД блоком)
#
# Дыры намеренно двух масштабов: дни-недели (их замечает авто-fill по
# history_gap_fill_days) и месяцы-годы (их обязан выдержать /mam fillgaps и
# --all, не развалившись на тысячи сегментов).
BLOCKS = [
    ("2019-03-05T09:00:00Z", 70, 420, "старт"),
    ("2021-05-11T10:00:00Z", 90, 420, "2 г. 2 мес.  ← большая"),
    ("2022-06-15T12:00:00Z", 120, 420, "1 г. 1 мес.  ← большая"),
    ("2022-07-06T08:00:00Z", 100, 420, "3 нед.       ← маленькая"),
    ("2022-07-08T18:00:00Z", 80, 420, "2 дня        ← маленькая"),
    ("2023-01-10T11:00:00Z", 140, 360, "6 мес.       ← большая"),
    ("2023-01-15T20:00:00Z", 70, 420, "5 дней       ← маленькая"),
    ("2024-07-20T09:30:00Z", 180, 300, "1 г. 7 мес.  ← большая"),
    ("2024-07-23T14:00:00Z", 90, 420, "3 дня        ← маленькая"),
    ("2024-09-23T16:00:00Z", 130, 360, "2 мес.       ← средняя"),
    ("2025-09-24T10:00:00Z", 160, 300, "1 год        ← большая"),
    ("2025-09-30T12:00:00Z", 110, 360, "6 дней       ← маленькая"),
    ("2025-12-15T09:00:00Z", 140, 300, "2,5 мес.     ← большая"),
    ("2025-12-26T13:00:00Z", 110, 360, "11 дней      ← маленькая"),
    ("2026-12-20T21:00:00Z", 150, 180, "12 мес.      ← большая"),
    ("2026-12-22T19:00:00Z", 120, 120, "1,6 дня      ← маленькая"),
    ("2026-12-23T05:00:00Z", 140, 120, "6 часов      ← крошечная"),
]

NICKS = ["pal", "tester", "alice", "bob", "nadia"]


def parse_iso(text: str) -> dt.datetime:
    return dt.datetime.strptime(text, "%Y-%m-%dT%H:%M:%SZ").replace(
        tzinfo=dt.timezone.utc
    )


def uuid_v7(when: float, salt: int) -> str:
    """UUIDv7: 48 бит unix-ms, потом случайность с версиями 7 и variant."""
    ms = int(when * 1000)
    digest = hashlib.sha256(b"%d|%d" % (ms, salt)).digest()
    hex_raw = digest[:16].hex()
    body = "%012x" % ms
    ver = "7" + hex_raw[12:15]
    var = "%x" % (8 + (digest[6] & 0x3)) + hex_raw[16:19]
    tail = hex_raw[20:32]
    return f"{body[:8]}-{body[8:12]}-{ver}-{var}-{tail}"


def lua_str(text: str) -> str:
    r"""Строка Lua: печатные ASCII как есть, остальное — десятичные \ddd."""
    out = []
    for byte in text.encode("utf-8"):
        if byte in (0x22, 0x5C):
            out.append("\\%d" % byte)
        elif 0x20 <= byte < 0x7F:
            out.append(chr(byte))
        else:
            out.append("\\%d" % byte)
    return '"' + "".join(out) + '"'


def iso_stamp(when: float) -> str:
    micro = int(round((when - int(when)) * 1_000_000))
    return dt.datetime.fromtimestamp(int(when), dt.timezone.utc).strftime(
        "%Y-%m-%dT%H:%M:%S"
    ) + ".%06dZ" % micro


def render_item(when: float, room: str, nick: str, body: str, stanza_id: str,
                salt: int) -> str:
    """Одна станция в развёртке serialize из Prosody (табы, `item({` с нуля)."""
    key = uuid_v7(when, salt)
    occupant = hashlib.sha256(nick.encode()).digest()[:32].hex()
    import base64

    occ_id = base64.b64encode(bytes.fromhex(occupant)).decode()
    return "\n".join(
        [
            "item({",
            "\t{",
            "\t\t" + lua_str(body) + ";",
            "\t\t[\"attr\"] = {};",
            "\t\t[\"name\"] = \"body\";",
            "\t};",
            "\t{",
            "\t\t[\"attr\"] = {",
            "\t\t\t[\"xmlns\"] = \"urn:xmpp:occupant-id:0\";",
            "\t\t\t[\"id\"] = " + lua_str(occ_id) + ";",
            "\t\t};",
            "\t\t[\"name\"] = \"occupant-id\";",
            "\t};",
            "\t[\"with\"] = \"message<groupchat\";",
            "\t[\"key\"] = " + lua_str(key) + ";",
            "\t[\"when\"] = %.8f;" % when,
            "\t[\"attr\"] = {",
            "\t\t[\"xml:lang\"] = \"en\";",
            "\t\t[\"to\"] = " + lua_str(room) + ";",
            "\t\t[\"type\"] = \"groupchat\";",
            "\t\t[\"stamp\"] = " + lua_str(iso_stamp(when)) + ";",
            "\t\t[\"id\"] = " + lua_str(stanza_id) + ";",
            "\t\t[\"from\"] = " + lua_str("%s/%s" % (room, nick)) + ";",
            "\t};",
            "\t[\"name\"] = \"message\";",
            "});",
        ]
    ) + "\n"


FOREIGN_RE = re.compile(r"item\(\{.*?\n\}\);", re.S)


def existing_foreign(path: str) -> list:
    """Чужие станции существующего файла: (when, текст) — наши отбрасываются."""
    if not os.path.exists(path):
        return []
    text = open(path, encoding="utf-8").read()
    keep = []
    for chunk in FOREIGN_RE.findall(text):
        when = re.search(r'\["when"\] = ([0-9.]+);', chunk)
        body = re.search(r'^\t\t"(.*)";$', chunk, re.M)
        decoded = ""
        if body:
            decoded = re.sub(
                r"\\(\d{1,3})", lambda m: chr(int(m.group(1))), body.group(1)
            )
        if decoded.lstrip('"').startswith(MARKER + "-"):
            continue
        keep.append((float(when.group(1)) if when else 0.0, chunk + "\n"))
    return keep


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("list_path", help="путь к data/muc%%2elocalhost/muc_log/....list")
    ap.add_argument("--room", default="muc-mam@muc.localhost")
    ap.add_argument("--dry-run", action="store_true", help="только сводка по дырам")
    args = ap.parse_args()

    items = []  # (when, rendered)
    salt = 0
    for idx, (start, count, step, _gap) in enumerate(BLOCKS, start=1):
        base = parse_iso(start).timestamp()
        for n in range(1, count + 1):
            when = base + (n - 1) * step
            nick = NICKS[(idx + n) % len(NICKS)]
            body = "%s-%02d-%04d [%s]" % (MARKER, idx, n, iso_stamp(when)[:10])
            stanza_id = hashlib.sha256(
                ("%s|%s|%d" % (args.room, body, idx)).encode()
            ).hexdigest()[:32]
            salt += 1
            items.append(
                (
                    when,
                    render_item(when, args.room, nick, body, stanza_id, salt),
                )
            )

    foreign = existing_foreign(args.list_path)
    ours = len(items)
    all_items = sorted(items + foreign, key=lambda pair: pair[0])
    when_list = [w for w, _ in all_items]
    for a, b in zip(when_list, when_list[1:]):
        if b <= a:
            print("ОШИБКА: when не строго возрастает: %r -> %r" % (a, b), file=sys.stderr)
            return 1

    total = sum(len(text) for _, text in all_items)
    print(
        "станций: %d (наших %d, чужих %d), байт %d, диапазон %s .. %s"
        % (
            len(all_items),
            ours,
            len(foreign),
            total,
            iso_stamp(when_list[0]),
            iso_stamp(when_list[-1]),
        )
    )
    print("дыры между блоками:")
    prev = None
    for start, _count, _step, gap in BLOCKS:
        when = parse_iso(start).timestamp()
        if prev is not None:
            days = (when - prev) / 86400
            print("  %-11s %6.2f сут  %s" % (iso_stamp(when)[:10], days, gap))
        prev = when
    if foreign:
        last_start, last_count, last_step, _ = BLOCKS[-1]
        tail = max(w for w, _ in foreign) - (
            parse_iso(last_start).timestamp() + (last_count - 1) * last_step
        )
        print(
            "  %-11s %6.2f сут  до чужих (живых) станций"
            % (iso_stamp(max(w for w, _ in foreign))[:10], tail / 86400)
        )
    if args.dry_run:
        return 0

    if os.path.exists(args.list_path):
        backup = args.list_path + ".до-длинной"
        if not os.path.exists(backup):
            os.rename(args.list_path, backup)
            print("исходный файл сохранён в", backup)
        else:
            os.remove(args.list_path)
            print("прежняя генерация удалена, бэкап:", backup)
    with open(args.list_path, "w", encoding="utf-8") as fh:
        for _when, text in all_items:
            fh.write(text)

    for ext in ("lidx", "index"):
        stale = re.sub(r"\.list$", "." + ext, args.list_path)
        if os.path.exists(stale):
            os.remove(stale)
            print("удалён устаревший индекс", stale)
    return 0


if __name__ == "__main__":
    sys.exit(main())
