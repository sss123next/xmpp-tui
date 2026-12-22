#!/run/current-system/sw/bin/bash
# Prosody стенда в foreground (так её видно в логе фонового процесса).
# Конфиг и данные лежат вне read-only store; флаг -F, а не -c.
set -u
S=${SIM_ROOT:-/tmp/xmpp-srv}
export HOME=$S/home TMPDIR=/tmp
mkdir -p "$HOME" && chmod 700 "$HOME"
P=$(readlink -f "$S/gc/prosody")
exec "$P/bin/prosody" --config "$S/prosody/prosody.cfg.lua" -F "$@"
