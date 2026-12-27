#!/run/current-system/sw/bin/bash
# Засевает ЛОКАЛЬНУЮ базу клиента стенда строками с маркерами p30*, чтобы
# прогонам `/search` не приходилось полагаться на то, что накопилось за прежние
# прогоны. Для поиска нужны три разных разговора, оба направления и комнатный
# ник — иначе «фильтр по контакту» неотличим от «фильтра по тексту»: в одной
# переписке любой фильтр выглядит починенным.
#
#   seed-search.sh [jid]
#
# Пишет прямо в `messages`: `messages_ai` (триггер FTS5, `src/history.rs`)
# индексирует тело сам, поэтому ручная вставка неотличима от написанной
# клиентом. Схема — ответственность клиента: базы нет ⇒ выходить не сюда, а
# сначала поднять клиента хотя бы раз.
#
# Клиент обязан быть выключен: SQLite допускает одного писателя, и вставка под
# живым клиентом кончится `database is locked` (проверка — как в
# `fresh-history.sh`, по живому слушателю сокета, а не по наличию файла).
set -eu
S=${SIM_ROOT:-/tmp/xmpp-srv}
JID=${1:-tester@localhost}
SOCK=$S/home/data/xmpp-tui/$JID/socket
DB=$S/home/cfg/xmpp-tui/$JID/history.db

if [ -S "$SOCK" ] && ss -xlp 2>/dev/null | grep -qF "$SOCK"; then
  echo "клиент жив (слушатель на $SOCK) — сначала /quit" >&2
  exit 1
fi
[ -f "$DB" ] || { echo "нет базы $DB — сначала поднимите клиента" >&2; exit 1; }

now=$(date +%s)
t=$((now - 600))
sqlite3 "$DB" <<SQL
DELETE FROM messages WHERE body LIKE 'p30%';
INSERT INTO messages (jid_local, jid_remote, body, direction, timestamp, sender_jid, sender_nick) VALUES
  ('$JID', 'peer@localhost',            'p30alpha первая http://link.example/p30peer', 'in',  $((t+1)), NULL, NULL),
  ('$JID', 'peer@localhost',            'p30alpha вторая, без ссылки',                 'in',  $((t+2)), NULL, NULL),
  ('$JID', 'peer@localhost',            'p30mine так я ответил peer',                  'out', $((t+3)), NULL, NULL),
  ('$JID', 'stranger@localhost',        'p30beta чужой http://link.example/p30stranger','in', $((t+4)), NULL, NULL),
  ('$JID', 'stranger@localhost',        'p30gamma так я ответил stranger',             'out', $((t+5)), NULL, NULL),
  ('$JID', 'nicktest@muc.localhost',    'p30delta из комнаты http://link.example/p30room','in',$((t+6)), 'alice@localhost', 'alice'),
  ('$JID', 'nicktest@muc.localhost',    'p30epsilon из комнаты, от bob',               'in',  $((t+7)), 'bob@localhost', 'bob');
SELECT 'засеяно p30*: ' || COUNT(*) FROM messages WHERE body LIKE 'p30%';
SQL
