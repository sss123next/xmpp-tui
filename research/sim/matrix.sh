#!/run/current-system/sw/bin/bash
# Сводка матрицы «сценарий × сервер» по журналам очередей и артефактам прогонов.
#
#   matrix.sh [каталог-артефактов] [журналы-очередей...]
#
# Зачем: вердикт драйвера («OK») считает только снятые `wait-line:` и красные
# `sh:`-шаги, то есть клетки без игл не способны провалиться физически (см.
# README, «Грабли прогона»). По одному «OK» не понять, был ли разговор вообще.
# Поэтому к вердикту прикладываются улики из артефактов клетки: был ли допущен
# MUC-presence, сколько станций выгрузки посчитал клиент, есть ли дамп базы.
# Пустая клетка видна сразу: вердикт OK при `MUC presence=0` и `MAM msg=0` — это
# наблюдение над несостоявшимся соединением, а не тест.
set -u
S=${SIM_ROOT:-/tmp/xmpp-srv}
R=${1:-$S/runs}
shift 2>/dev/null || true
LOGS=${*:-$S/queue*.log}

printf '| клетка | сервер | сценарий | вердикт | MAM msg | MUC present | sh-замеров | строк в base |\n'
printf '|---|---|---|---|---|---|---|---|\n'

awk '
  /^===== / {
    sc = ""; cfg = ""
    for (i = 1; i <= NF; i++) {
      s = $i; gsub(/[()]/, "", s)
      if (s ~ /\.txt$/) sc = s
      if ($i ~ /^config=/) cfg = substr($i, 8)
    }
    cell = $2; pending = cell; next
  }
  /^ВЕРДИКТ/ {
    if (pending != "") {
      # Сервер: очередь 9+ пишет config= в шапку клетки, очереди 4–6 — нет, там
      # остаётся суффикс тега (-ej… / -pr…).
      srv = "?"
      if (cfg ~ /sim-2/) srv = "ejabberd"; else if (cfg ~ /sim-1/) srv = "Prosody"
      else if (cell ~ /-ej/) srv = "ejabberd"
      else if (cell ~ /-pr/) srv = "Prosody"
      v = $0; sub(/^ВЕРДИКТ: /, "", v)
      printf "%s\t%s\t%s\t%s\n", pending, srv, sc, v
      pending = ""
    }
  }
' $LOGS 2>/dev/null | sort -u | while IFS=$'\t' read -r cell srv sc verdict; do
  d=$R/$cell
  mam=0; muc=0; rows='—'; sh=0
  if [ -f "$d/client.log" ]; then
    mam=$(grep -ac 'MAM msg:' "$d/client.log" 2>/dev/null || true)
    muc=$(grep -ac 'MUC presence accepted' "$d/client.log" 2>/dev/null || true)
  fi
  [ -f "$d/base.txt" ] && rows=$(grep -ac '|' "$d/base.txt" 2>/dev/null || true)
  # Улика собственного замера: `sh:`-шаг с непустым выводом — игла, которая
  # что-то посчитала (например «строк фразы в этом прогоне = 1»). Строка в базе
  # — сильное доказательство состоявшегося разговора, даже если сервер не
  # эхоировал presence повторно (перевход в постоянную комнату).
  for f in "$d"/sh-*.log; do [ -s "$f" ] && sh=$((sh+1)); done
  flag=''
  case "$verdict" in
    *OK*)
      if [ "$muc" = 0 ] && [ "$mam" = 0 ] && [ "$sh" = 0 ]; then
        flag=' — нет улик разговора'
      elif [ "$muc" = 0 ] && [ "$mam" = 0 ]; then
        flag=' — по замеру'
      fi ;;
    *) flag=' — провал' ;;
  esac
  printf '| %s | %s | %s | %s | %s | %s | %s | %s%s |\n' \
    "$cell" "$srv" "$sc" "$verdict" "$mam" "$muc" "$sh" "$rows" "$flag"
done
