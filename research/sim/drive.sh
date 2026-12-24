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
#   check:<команда>  то же исполнение, но код ≠0 портит вердикт. Права файлов,
#                    замеры памяти, содержимое БД — на экране их нет, и как
#                    наблюдение (`sh:`) они красовались бы при зелёном прогоне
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
# Корень стенда и каталог артефактов наружу: `sh:`-шаги живут в дочерней
# оболочке и иначе не могут ни найти базу стенда, ни положить замер рядом с
# панелями, а хардкод `/tmp/xmpp-srv` в сценариях ломает прогон на любом другом
# корне (2026-12-24: в p5-mam-scope все шесть замеров истории упали кодом 1).
# Клиент этого не видит — он под `env -i`.
export SIM_ROOT="$S" R

# Одиночность. Драйвер не переносит параллелизма и прячет это за общими путями:
# сессия tmux всегда `sim` на сокете `xmps` (а на входе и выходе — `kill-server`,
# то есть второй прогон убивает панель первого), лог клиента — общий файл
# `$E/state/xmpp-tui/xmpp-tui.log`, база истории — общая на аккаунт. Итог
# 2026-12-24: форензик-прогон П.5 влез в середину `p4-muc-ejabberd-arch-pr9`, и
# в `client.log` обоих прогонов легли одни и те же байты (md5 совпали), а
# панельная часть arch-прогона была снята с уже убитой сессии. Молча продолжать
# такой прогон — значит делать вид, что артефакты имеют отношение к сценарию.
# `SIM_ALLOW_CONCURRENT=1` снимает запрет (например, для прогона под другим
# `$SIM_ROOT`).
LOCK=${SIM_LOCK:-$S/.drive.lock}
CREATED=0
if mkdir "$LOCK" 2>/dev/null; then
  CREATED=1
else
  LIVE=$(cat "$LOCK/pid" 2>/dev/null || true)
  if [ -z "${SIM_ALLOW_CONCURRENT:-}" ] && [ -n "${LIVE:-}" ] && kill -0 "$LIVE" 2>/dev/null; then
    echo "drive.sh уже идёт (pid $LIVE, блокировка $LOCK): сессия tmux, лог клиента и база истории общие — артефакты перемешаются. Намеренно? SIM_ALLOW_CONCURRENT=1." >&2
    exit 1
  fi
fi
if [ "$CREATED" = 1 ]; then
  echo $$ > "$LOCK/pid"
  trap 'rm -rf "$LOCK"' EXIT
fi

# Порт пира выводится из конфига клиента. `sh:`-шаги поднимают peer.py наружу к
# тому же серверу, где живёт клиент (П.6/П.7), и раньше порт приходилось
# экспортировать вручную: в `p7-remove-seeded-pr6` (2026-12-24) очередь забыла
# `SIM_PEER_PORT=5222`, посев ушёл на ejabberd (:5322), клиент сидел на
# Prosody — прогон честно «НЕ ДОЖДАЛИСЬ: peer» при полностью исправном клиенте.
# Явно переданное значение важнее выведенного.
if [ -z "${SIM_PEER_PORT:-}" ] && [ -f "$CFG" ]; then
  PEER_PORT=$(grep -m1 -oE '^[[:space:]]*port[[:space:]]*=[[:space:]]*[0-9]+' "$CFG" |
              grep -oE '[0-9]+$' || true)
  if [ -n "${PEER_PORT:-}" ]; then
    export SIM_PEER_PORT="$PEER_PORT"
  fi
fi

# Несуществующий сценарий — не «пустой прогон»: без этой проверки драйвер
# поднимал клиента, снимал две панели и возвращал 0 (2026-12-24 — прогон П.8 с
# несуществующим /tmp/p8-mirrors.txt прошёл «успешно»).
if [ -n "$SC" ] && [ ! -f "$SC" ]; then
  echo "СЦЕНАРИЙ НЕ НАЙДЕН: $SC" >&2
  exit 1
fi
# Вердикт прогона: без него набор сценариев неотличим от набора наблюдений —
# `wait-line:` молча доходил до 60 с и шёл дальше, как будто всё сошлось.
steps=0; missed=0; shn=0; shfail=0; chn=0; chfail=0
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
# Журнал клиента один на все прогоны и только дописывается: без обнуления замеры
# конкретного прогона (`sh:`-шаги p5 считают по `MAM query XML:`) читают строки
# вчерашнего прогона. Копия прежнего журнала лежит в артефактах того прогона.
: > "$E"/state/xmpp-tui/xmpp-tui.log 2>/dev/null || true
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
        found=0
        for _ in $(seq 1 60); do
          if $TM capture-pane -pt sim -S -80 | grep -qF -- "$needle"; then found=1; break; fi
          sleep 1
        done
        # Кадр с момента прогиба — иначе «чего именно не дождались» приходится
        # угадывать по следующему кадру, который уже успевает всё перезаписать.
        if [ "$found" = 0 ]; then
          missed=$((missed+1))
          echo "НЕ ДОЖДАЛИСЬ: $needle" >&2
          pane "недождались-$missed"
        fi ;;
      # pipefail: в сценариях нога Пи-пира заканчивается `| tail -3`, и без
      # него код пайплайна отдаёт tail — мёртвый пир выглядел успешным шагом
      # (2026-12-24, П.6: обе реплики не долетели при rc=0 пира). Вывод —
      # в каталог артефактов, иначе отказ пира неотличим от отказа клиента.
      sh:*)
        shn=$((shn+1))
        bash -o pipefail -c "${line#sh:}" > "$R/sh-$shn.log" 2>&1
        rc=$?
        echo "  внешний шаг #$shn: код $rc (вывод в sh-$shn.log)" >&2
        [ "$rc" = 0 ] || shfail=$((shfail+1)) ;;
      check:*)
        chn=$((chn+1))
        bash -o pipefail -c "${line#check:}" > "$R/check-$chn.log" 2>&1
        rc=$?
        echo "  проверка #$chn: код $rc (вывод в check-$chn.log)" >&2
        if [ "$rc" != 0 ]; then
          chfail=$((chfail+1))
          echo "ПРОВЕРКА НЕ ПРОШЛА #$chn: ${line#check:}" >&2
        fi ;;
      *) echo "неизвестная инструкция сценария: $line" >&2 ;;
    esac
    steps=$((steps+1))
    sleep 1
  done < "$SC"
fi

cp "$E"/state/xmpp-tui/xmpp-tui.log "$R"/client.log 2>/dev/null || true
$TM send-keys -t sim "/quit" Enter
# Ждём фактического выхода: раньше кадр снимался через две секунды, и если клиент
# медлил (или умирал по сигналу), строки «клиент завершился, код N» в панели не
# было — вердикт терял панику на /quit вместе с кодом возврата.
for _ in $(seq 1 12); do
  $TM capture-pane -pt sim 2>/dev/null | grep -q "клиент завершился, код" && break
  sleep 1
done
pane последняя-панель
$TM kill-server 2>/dev/null
cp "$E"/state/xmpp-tui/xmpp-tui.log "$R"/client.log 2>/dev/null || true
[ -f "$LOGS" ] && tail -c 300000 "$LOGS" > "$R"/server.log
echo "артефакты в $R:"; ls -l "$R" | sed 's/^/  /'
# Вердикт. Ошибка внешнего шага — наблюдение, а не провал: часть сценариев
# намеренно красная (П.3 без доверенного УЦ). Провал — это то, чего не дождались
# на экране, и смерть клиента с ненулевым кодом.
crash=$(grep -o 'клиент завершился, код [0-9]*' "$R"/pane-последняя-панель.txt 2>/dev/null | tail -1)
[ -n "$crash" ] && echo "клиент: $crash"
rc=0
[ "$missed" -gt 0 ] && rc=1
[ "$chfail" -gt 0 ] && rc=1
case "$crash" in
  '') ;;
  *'код 0') ;;
  *) rc=1 ;;
esac
echo "ВЕРДИКТ: шагов=$steps  недождано=$missed  провалено-проверок=$chfail  внешних-шагов-с-ошибкой=$shfail  $([ "$rc" = 0 ] && echo OK || echo ПРОВАЛ)"
exit "$rc"
