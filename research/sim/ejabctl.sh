#!/run/current-system/sw/bin/bash
# Обёртка ejabberdctl стенда: каталоги вне read-only store, HOME в /tmp
# (в песочнице нет /root, а Erlang пишет туда .erlang.cookie).
# Узел поднимается демоном: `ejabctl.sh start`, иначе он умирает вместе с
# командой, которая его запустила.
set -u
S=${SIM_ROOT:-/tmp/xmpp-srv}
export HOME=$S/home TMPDIR=/tmp
mkdir -p "$HOME" && chmod 700 "$HOME"
EJ=$(readlink -f "$S/gc/ejabberd")/bin/ejabberdctl
D=$S/ejabberd
exec "$EJ" -n ejabberd@localhost -d "$D" -f "$D/ejabberd.yml" \
  -s "$D/spool" -l "$D/logs" "$@"
