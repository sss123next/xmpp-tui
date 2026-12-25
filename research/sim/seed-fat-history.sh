#!/run/current-system/sw/bin/bash
# Наслаивает на базу клиента ту форму, на которой Ш18 наблюдался живьём: 99
# строк одного разговора в потолке времени, 49 подтверждённых пустот между ними
# и гигантская реплика самой свежей строкой. Это стендовый близнец постоянного
# теста `test_открытие_буфера_на_жирной_базе_с_пустотами_в_потолке_времени`,
# только в живой базе прогона — чтобы иметь шанс поймать то, чего unit-тест не
# видит: живой MAM, живой сервер, живой терминал.
#
# Запускать ДО `drive.sh` (драйвер клиента не перезапускает и базу на ходу не
# перечитывает), и НЕ после `fresh-history.sh` — тот её как раз обнуляет.
# Разговор целевой вкладке соответствует учётка из конфига стенда, поэтому
# `jid_local` здесь — `tester@localhost`, а не `me@test` из теста.
set -u
S=${SIM_ROOT:-/tmp/xmpp-srv}
D=$S/home/cfg/xmpp-tui/${SIM_JID:-tester@localhost}/history.db
ME=${SIM_JID:-tester@localhost}
PEER=${SIM_PEER:-peer@localhost}
DAY=86400
NOW=$(date +%s)
# ЭПОХА ПРОГОНА, а не 1970+ε. Первый вариант наслоения лёг в 2023–2024 годы и
# прогон оказался неполноценным: боевой клиент вернул из архива Prosody строки
# П.5 с живыми метками (11 строк в 2026-12-25), они и встали в видимое окно, а
# гигант с 49 пустотами остался за верхней границей страницы — проверялось не
# то. Якорь от `now` делает наслоение и формой триггера, и тем, что клиент
# покажет первым кадром.
BASE=$((NOW - 300 * DAY))

if [ ! -f "$D" ]; then
  echo "НЕТ БАЗЫ: $D — сначала должен хотя бы один раз подняться клиент" >&2
  exit 1
fi

# Старые строки целевого разговора и весь журнал пустот долой: форма должна
# быть известной, а не «что накопилось за вчерашние прогоны». Проверка после
# удаления обязательна — в первый раз удаление прошло молча, а строки остались
# (111 вместо 100): их вернул клиент из архива сервера, и наслоение перестало
# быть известной формой.
sqlite3 "$D" ".timeout 4000" "
DELETE FROM messages WHERE jid_remote='$PEER';
DELETE FROM mam_gaps;
"
LEFT=$(sqlite3 "$D" ".timeout 4000" "select count(*) from messages where jid_remote='$PEER'")
if [ "$LEFT" != 0 ]; then
  echo "ВНИМАНИЕ: после удаления у '$PEER' осталось $LEFT строк — форма наслоения будет неизвестной (архив сервера догонит их при первом же MAM-запросе)" >&2
fi

{
  echo ".timeout 4000"
  # 99 строк пира с шагом 300_000_000/99 ≈ 3 суток — потолок времени, в котором
  # и живёт Ш18: между любыми двумя соседями есть куда записать пустоту.
  for i in $(seq 0 98); do
    ts=$((BASE + i * (300 * DAY / 99)))
    printf "INSERT INTO messages(jid_local,jid_remote,body,direction,timestamp) VALUES('%s','%s','строка %03d','in',%d);\n" "$ME" "$PEER" "$i" "$ts"
  done
  # Посторонний разговор — база прогона никогда не бывает однотактовой.
  for i in $(seq 0 22); do
    printf "INSERT INTO messages(jid_local,jid_remote,body,direction,timestamp) VALUES('%s','stranger@localhost','посторонняя %d','in',%d);\n" "$ME" "$i" "$((BASE + i * DAY))"
  done
  # Гигант — САМОЙ СВЕЖЕЙ строкой, иначе он не попадёт ни в первую страницу
  # архива, ни в видимое окно (на этом первый зонд Ш18 и промахнулся дважды:
  # сперва уехал в начало шкалы времени, потом в 2024 год).
  printf "INSERT INTO messages(jid_local,jid_remote,body,direction,timestamp) VALUES('%s','%s','ГИГАНТ-ПАРТИЯ ' || replace(hex(zeroblob(65515)),'00','ы'),'in',%d);\n" "$ME" "$PEER" "$((NOW - 60))"
} | sqlite3 "$D"

# По пустоте в каждую вторую дыру: 49 записей, ни одна не сливается (между ними
# живые строки). Слияние `record_mam_gap` здесь обходится — важна именно форма
# журнала в БД, а не способ её получить.
{
  echo ".timeout 4000"
  for k in $(seq 0 2 96); do
    a=$((BASE + k * (300 * DAY / 99) + 60))
    b=$((BASE + (k + 1) * (300 * DAY / 99) - 60))
    printf "INSERT OR REPLACE INTO mam_gaps(jid,from_ts,to_ts,confirmed_at) VALUES('%s',%d,%d,%d);\n" "$PEER" "$a" "$b" "$NOW"
  done
} | sqlite3 "$D"

echo "наслоено: строк=$(sqlite3 "$D" '.timeout 4000' 'select count(*) from messages') по пиру=$(sqlite3 "$D" ".timeout 4000" "select count(*) from messages where jid_remote='$PEER'") пустот=$(sqlite3 "$D" '.timeout 4000' 'select count(*) from mam_gaps') самое_длинное_тело=$(sqlite3 "$D" '.timeout 4000' 'select max(length(body)) from messages')"
