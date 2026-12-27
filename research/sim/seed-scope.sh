#!/run/current-system/sw/bin/bash
# Засевает ЛОКАЛЬНУЮ базу клиента стенда строками-фикстурой для Ш35 (скоуп
# `/search` на открытый разговор). Маркерное пространство своё: p30* занято
# Ш30, а их живые «p30живой» оседают в MAM и возвращаются из архива, так что
# соседство с ними отрицательных игл было бы часовой бомбой. Здесь каждая
# отрицательная игла — тело из ДРУГОГО разговора, и ни одно скоуптест-тело не
# приезжает живьём: DELETE делает прогон идемпотентным.
#
# ВАЖНО (урок первого прогона Ш35): FTS5 матчит СЛОВА, не подстроки — маркер
# обязан быть ОТДЕЛЬНЫМ СЛОВОМ в теле. Глобальный запрос ищет `скоуптест`
# (он стоит первым словом в каждой строке), скоупированные — уникальное
# второе слово (альфа/гамма/бета/одиночка/дельта).
#
#   seed-scope.sh [jid]
#
# Механика — как в `seed-search.sh`: прямая вставка в `messages`, триггер
# `messages_ai` индексирует тело сам. Клиент обязан быть выключен (один
# писатель в SQLite, проверка по слушателю сокета).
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
DELETE FROM messages WHERE body LIKE '%скоуптест%' OR body LIKE '%sc35%' OR body IN (
  'гамма так я ответил peer',
  'одиночка только у stranger',
  'эпсилон ещё одна из комнаты');
INSERT INTO messages (jid_local, jid_remote, body, direction, timestamp, sender_jid, sender_nick) VALUES
  ('$JID', 'peer@localhost',         'скоуптест альфа от peer в личке', 'in',  $((t+1)), NULL, NULL),
  ('$JID', 'peer@localhost',         'гамма так я ответил peer',        'out', $((t+2)), NULL, NULL),
  ('$JID', 'stranger@localhost',     'скоуптест бета из чужой лички',   'in',  $((t+3)), NULL, NULL),
  ('$JID', 'stranger@localhost',     'одиночка только у stranger',      'in',  $((t+4)), NULL, NULL),
  ('$JID', 'nicktest@muc.localhost', 'скоуптест дельта из комнаты',     'in',  $((t+5)), 'alice@localhost', 'alice'),
  ('$JID', 'nicktest@muc.localhost', 'эпсилон ещё одна из комнаты',     'in',  $((t+6)), 'bob@localhost', 'bob');
SELECT 'засеяно скоуптест*: ' || COUNT(*) FROM messages WHERE body LIKE '%скоуптест%';
SQL
