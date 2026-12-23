#!/run/current-system/sw/bin/bash
# Драйвер симуляции: клиент живёт в tmux (нужен pty), управление — клавишами и
# control socket, результат — снимки экранов + лог клиента + лог сервера.
#
#   drive.sh <конфиг-клиента> [каталог-артефактов] [сценарий]
#
# Окружение клиента урезано (env -i): прокси и системные TLS-корни наружу не
# текут. Что нужно конкретному прогону — передаётся строкой SIM_CLIENT_ENV
# ("SSL_CERT_FILE=… NO_PROXY=localhost,127.0.0.1"), значения без пробелов.
#
# Сценарий — текстовый файл, по одной инструкции в строке:
#   key:<текст>      отправить строку в TUI и Enter
#   raw:<текст>      отправить строку в TUI без Enter
#   cmd:<команда>    то же, что key: (для читаемости сценария)
#   say:<jid> <текст> отправка через control socket (без клавиатуры)
#   ctl:<клавиши>    клавиши tmux как есть (`C-n`, `Up BSpace`, …) — переключить
#                    вкладку или подать служебную клавишу; `key:` печатает текст
#   pause:<сек>      пауза
#   cap:<имя>        снять экран в <каталог>/pane-<имя>.txt
#   wait-socket:<сек> ждать появления сокета
#   wait-line:<подстр> ждать, пока подстрока появится на экране (до 60 с):
#                    сценарий перестаёт зависеть от угаданной паузы
#   sh:<команда>     выполнить команду стенда и дождаться её — это вторая
#                    сторона разговора (peer.py), момент отправки теперь
#                    часть сценария, а не wall-clock
set -u
S=${SIM_ROOT:-/tmp/xmpp-srv}
BIN=${XMPP_TUI_BIN:-/tmp/xmpp-tui-target/debug/xmpp-tui}
JID=${SIM_JID:-tester@localhost}
CFG=${1:?нужен путь к конфигу клиента}
R=${2:-$S/run}
SC=${3:-}
TM="tmux -L xmps"
SOCK=$S/home/data/xmpp-tui/$JID/socket
E=$S/home
LOGS=${SIM_SERVER_LOG:-$S/ejabberd/logs/ejabberd.log}

mkdir -p "$E"/{cfg,data,state,cache} "$R"
# Свежесть бинарника: `cargo test` не пересобирает обычный debug/xmpp-tui, и
# без этой проверки стенд честно прогоняет сценарий на старом коде (именно
# так и случилось 2026-12-22: фикс был в дереве, а в панели — прежнее
# поведение).
if [ -n "${REPO:-}" ] && [ -n "$(find "$REPO/src" -name '*.rs' -newer "$BIN" -print -quit 2>/dev/null)" ]; then
  echo "ВНИМАНИЕ: $BIN старше, чем часть src/ — сначала cargo build --bins" >&2
fi
rm -f "$R"/pane-*.txt "$R"/client.log "$R"/server.log
# Мёртвый сокет прошлого прогона — ловушка: `wait_socket` видит файл и
# пропускает старт, а клавиши уходят в никуда (2026-12-22 прогон C прошёл
# «успешно» на дохлом клиенте: панели пустые, в логе только баннер).
rm -f "$SOCK"
# tmux-сервер наследует пространство монтирования создавшей его команды,
# поэтому всегда поднимаем свой и убиваем прежний.
$TM kill-server 2>/dev/null
$TM new-session -d -s sim -x 140 -y 40 \
  "env -i PATH=/run/current-system/sw/bin:/usr/bin:/bin HOME=$E \
     XDG_CONFIG_HOME=$E/cfg XDG_DATA_HOME=$E/data XDG_STATE_HOME=$E/state \
     XDG_CACHE_HOME=$E/cache TMPDIR=/tmp ${SIM_CLIENT_ENV:-} \
     $BIN --config $CFG; echo '--- клиент завершился, код '\$?' ---'; sleep 90"

pane() { $TM capture-pane -pt sim -S -80 > "$R/pane-$1.txt"; }
wait_socket() { for _ in $(seq 1 "${1:-30}"); do [ -S "$SOCK" ] && return 0; sleep 1; done; return 1; }

if ! wait_socket 30; then
  echo "НЕТ СОКЕТА: клиент не поднялся" >&2
  pane аварийный; $TM kill-server 2>/dev/null; exit 1
fi
# Сокет поднимается раньше первого кадра: клавиши, отправленные в эту щель,
# уходят в никуда (так терялась первая команда сценария).
for _ in $(seq 1 40); do
  $TM capture-pane -pt sim | grep -q "Input" && break
  sleep 0.5
done
pane 01-старт

if [ -n "$SC" ]; then
  while IFS= read -r line; do
    [ -z "$line" ] && continue
    case "$line" in
      \#*) continue ;;
      key:*) $TM send-keys -t sim -l "${line#key:}"; $TM send-keys -t sim Enter ;;
      raw:*) $TM send-keys -t sim -l "${line#raw:}" ;;
      cmd:*) $TM send-keys -t sim -l "${line#cmd:}"; $TM send-keys -t sim Enter ;;
      say:*) echo "${line#say:}" | socat - UNIX-CONNECT:"$SOCK" ;;
      # Расщепление без кавычек намеренное: «C-n C-p» — две клавиши tmux.
      ctl:*) $TM send-keys -t sim ${line#ctl:} ;;
      pause:*) sleep "${line#pause:}" ;;
      cap:*) pane "${line#cap:}" ;;
      wait-socket:*) wait_socket "${line#wait-socket:}" ;;
      wait-line:*)
        needle=${line#wait-line:}
        for _ in $(seq 1 60); do
          $TM capture-pane -pt sim -S -80 | grep -qF -- "$needle" && break
          sleep 1
        done ;;
      sh:*) bash -c "${line#sh:}" ;;
      *) echo "неизвестная инструкция сценария: $line" >&2 ;;
    esac
    sleep 1
  done < "$SC"
fi

cp "$E"/state/xmpp-tui/xmpp-tui.log "$R"/client.log 2>/dev/null || true
$TM send-keys -t sim "/quit" Enter; sleep 2
pane последняя-панель
$TM kill-server 2>/dev/null
cp "$E"/state/xmpp-tui/xmpp-tui.log "$R"/client.log 2>/dev/null || true
[ -f "$LOGS" ] && tail -c 300000 "$LOGS" > "$R"/server.log
echo "артефакты в $R:"; ls -l "$R" | sed 's/^/  /'
