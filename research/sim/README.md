# Стенд симуляции

Живые XMPP-серверы для шага «симуляция» из цикла разработки
(см. `docs/PLAN-2026-12-22.md`, раздел «Стенд симуляции и полная матрица
проверок»). Клиент здесь гоняется не против заглушки: настоящий ejabberd как
целевая платформа, Prosody как лёгкий кросс-чек, скриптуемый собеседник на
slixmpp и TLS на собственном УЦ — ровно те условия, что сломали загрузку файла.

## Состав

| Файл | Назначение |
|---|---|
| `mk-tls.sh` | свой УЦ + серверный сертификат с SAN (`upload.localhost` и др.) |
| `ejabberd.yml` | конфиг ejabberd 26.09: c2s `127.0.0.1:5322`, HTTPS `:5380` (`/upload`, `/api`), MAM `default: always`, MUC с `mam: true` |
| `prosody.cfg.lua` | Prosody 13.0.8: c2s `:5222`, `muc.localhost`, `upload.localhost`, MAM, bookmarks, carboncopies, smacks; `run_as_root = true` — неизбежно в песочнице без uid-маппинга |
| `ejabctl.sh` | `ejabberdctl` с каталогами стенда; `start` поднимает демон |
| `prosody-run.sh` | Prosody в foreground (для фонового процесса) |
| `sim-ejabberd.toml`, `sim-prosody.toml` | конфиги клиента под каждый сервер |
| `drive.sh` | прогон клиента в tmux по сценарию, снимки экранов + логи |
| `peer.py` | вторая сторона: сообщения, chat states, receipts, подписки, комната |
| `mk-long-history.py` | надувает комнатный архив Prosody до 2000 станций за 2019→2026 с дырами от 6 часов до 2,2 лет (см. «Длинная история с дырами») |

## Подъём

```bash
S=/tmp/xmpp-srv; mkdir -p $S/home $S/run $S/gc && chmod 700 $S/home
# серверы в GC-корни: без этого nix съедает содержимое пути между командами
for p in ejabberd prosody; do
  o=$(nix build nixpkgs#$p --no-link --print-out-paths)
  nix-store --realise "$o" --add-root $S/gc/$p --indirect
done
bash research/sim/mk-tls.sh
mkdir -p $S/ejabberd $S/prosody
# Конфиги серверов параметризуются только подменой корня: YAML у ejabberd и
# ограниченная Lua-песочница у Prosody (configmanager.lua не даёт ни `local`,
# ни методов строк) переменных окружения не видят.
sed "s|/tmp/xmpp-srv|$S|g" research/sim/ejabberd.yml    > $S/ejabberd/ejabberd.yml
sed "s|/tmp/xmpp-srv|$S|g" research/sim/prosody.cfg.lua > $S/prosody/prosody.cfg.lua
cp research/sim/sim-ejabberd.toml $S/sim-2.toml && cp research/sim/sim-prosody.toml $S/sim-1.toml
bash research/sim/ejabctl.sh start                      # узел-демон
bash research/sim/prosody-run.sh &                      # в фоновый процесс
for u in tester peer stranger; do bash research/sim/ejabctl.sh register $u localhost секрет123; done
P=$(readlink -f $S/gc/prosody)
for u in tester peer stranger; do
  HOME=$S/home SIM_ROOT=$S $P/bin/prosodyctl --config $S/prosody/prosody.cfg.lua \
    register $u localhost секрет123
done
```

Не держите `$S` в `tmpfs`: `/tmp` здесь — tmpfs, и 2026-12-23 песочница
перезапустилась на нехватке памяти вместе с конфигами, базами и артефактами
провгона, а серверы доживали на открытых дескрипторах (`run` на диске, `TMPDIR`
клиенту всё равно выдаётся `/tmp` — drive.sh задаёт его явно).

Порты выбраны невостребованными (5322/5380 вместо 5222/5280), чтобы стенд не
конфликтовал с чужой Prosody на машине; оба сервера слушают только loopback, а
отсутствие обязательного STARTTLS безопасно ровно по этой же причине.

Учётки: `tester` (клиент), `peer`, `stranger` (пирует slixmpp), пароль
`секрет123`. Комнаты: `bots@conference.localhost` (ejabberd),
`nicktest@muc.localhost` (Prosody).

## Прогон

```bash
nix develop --command bash -c "CARGO_TARGET_DIR=/tmp/xmpp-tui-target cargo build --bins --offline"
cat > /tmp/scenario.txt <<'SC'
cmd:/rawxml on
pause:2
cmd:/join bots@conference.localhost
pause:5
cap:после-join
say:peer@localhost привет из сокета
pause:2
key:привет из TUI
pause:3
cap:после-сообщений
SC
XMPP_TUI_BIN=/tmp/xmpp-tui-target/debug/xmpp-tui \
  bash research/sim/drive.sh /tmp/xmpp-srv/sim-2.toml /tmp/xmpp-srv/run /tmp/scenario.txt
```

Артефакты: `pane-*.txt` (снимки терминала), `client.log` (tracing-лог клиента),
`server.log` (хвост журнала ejabberd, `loglevel: 4`).

Собеседник:

```bash
nix-shell -p python313Packages.slixmpp --command \
  "python research/sim/peer.py --jid peer@localhost --port 5322 \
     --mode message --to tester@localhost --text 'привет от пира'"
```

## Грабли серверов

* **Лок комнаты на Prosody.** Prosody 13.0.8 лочит комнату, рождённую первым
  join'ом, на её создателя: `muc/lock.lib.lua` при создании ставит лок
  (`muc_room_locking` по умолчанию `true`, `muc_room_lock_timeout` — 5 минут), а
  хук `muc-occupant-pre-join` (приоритет −30) до `muc-config-submitted` отвечает
  второму участнику `cancel/item-not-found` **без `<text/>`**. Снимается лок
  только формой конфигурации комнаты (XEP-0045 §8.1) либо истечением таймаута.
  Сверху это выглядит как баг клиента: «Nick `tester` refused — item-not-found,
  no attempts left» (не `conflict` — ретрая нет, и правильно), а комнатный MAM
  отвечает «You must be joined to access the message archive» — `mod_muc_mam`
  лишь честно требует участия в комнате (в журнале Prosody —
  `muc_mam warn Forbidding archive access ... - not joined`). Виноват стенд:
  пир-создатель не слал форму. `peer.py` теперь по умолчанию делает
  `get_room_config` → `muc#roomconfig_persistentroom = 1` → `set_room_config`
  (флаг `--no-configure` оставляет комнату залоченной — для диагностики);
  persistent-комната переживает уход последнего участника, как и
  `default_room_options: persistent: true` у ejabberd.
* Проверено 2026-12-23 (`scenarios/p7-muc-persistent-prosody.txt`, артефакты
  `$S/runs/p7-persist*`): после выхода последних участников Prosody держит и
  комнату, и архив — `data/muc.localhost/persistent.dat` содержит
  `["muc-mam@muc.localhost"] = true`, станции лежат в
  `data/muc.localhost/muc_log/muc-mam.list` (с XEP-0421 `<occupant-id/>`), а
  клиент забирает архив в одиночку. Своя реплика из архива второй строкой не
  легла: `history: дубликат станзы пропущен` ×6 — архивная копия приходит с тем
  же `@id`, что клиент отправлял, и опознаётся по нему.
* ejabberd 26.09 комнаты не лочит — комнатный MAM на нём проходил с первого
  раза; расхождение стендов, а не поведения клиента.

## Длинная история с дырами (П.9)

Короткого архива («пара сотен станций за неделю») для MAM-движка мало: в нём нет
ни дыры мельче окна, ни дыры крупнее сегмента, ни упора в границы буфера. Такой
архив генерируется прямо в хранилище Prosody — `mk-long-history.py` пишет 2000
станций в 17 блоках за 2019→2026, разрывы между блоками от 6 часов до 2,2 лет
(мелкие в дни-недели и крупные в месяцы-годы — и те, и другие нужны: мелкие
ловят авто-fill, крупные — потолок `MAX_WALK_SEGMENTS`).

```bash
# Сервер И клиент обязаны быть остановлены: иначе Prosody перезапишет файл из
# своего кэша, а клиент — локальную БД поверх замеров.
python research/sim/mk-long-history.py --dry-run   # план блоков, без записи
python research/sim/mk-long-history.py             # пишет + сносит .lidx
```

* Формат хранилища — lua-чанк `item({...});` в
  `data/muc%2elocalhost/muc_log/muc%2dmam.list`; порядок станций в файле не
  играет роли, но `when` обязан расти строго, а `key` — быть UUIDv7 (старшие 48
  бит = unix-ms), иначе `mod_storage_internal.lua` (бинарный поиск по `when`,
  точное совпадение по `key`) начнёт терять страницы.
* Бинарный индекс `.lidx` после ручной правки удалять — он переживает перезапуск
  и читает устаревщие смещения.
* **Ретеншн съедает историю.** `muc_log_expires_after` по умолчанию `"1w"`: без
  `muc_log_expires_after = false` в `prosody.cfg.lua` многолетний архив сгорает
  за первые же сутки стенда (проверено — генерация молча возвращалась к паре
  сотен станций).
* Замер 2026-12-23 (`scenarios/p9-long-history.txt`, артефакты
  `$S/runs/p9-архив/01..11-*.txt`, панели `$S/runs/p9/pane-*.txt`): 2003 станции
  (2000 сгенерированных + 3 живые), разброс `1551776400 .. 1798026715`,
  **дублей по (jid_remote, body, timestamp) — 0**, `direction='in'` и
  заполненный `sender_nick` у всех 2003; гистограмма по месяцам совпала с
  таблицей блоков генератора.

### Потолки страницы — их два, и оба режут

`/mam history 200` приносит 50 станций, а не 200, и это конфигурация стенда, а
не клиентский баг: страницу клампят **и** клиент (`max_stanzas = 50` в
`sim-1.toml`), **и** сервер — `mod_muc_mam.lua:35` задаёт
`default_max_items, max_max_items = 20, get_option_integer("max_archive_query_results", 50, 0)`,
откуда `qmax = min(qset.max or 20, 50)` и `limit = qmax + 1`.

Ответ комнатного архива содержит только `<first/>`/`<last/>`/`<count/>` —
**`<after/>` Prosody не отправляет никогда**, а при `reverse` меняет
`first`/`last` местами. Отсюда жёсткое требование к клиенту: backward-ход живёт
на `<first/>` (он же самый старый UID страницы), а не на `<after/>`.

### Режимы: что есть на самом деле

* `/mam history --all` требует **подтверждения повторным вводом**
  (`confirm_twice`): первый запрос только печатает «Для подтверждения введите
  /mam history --all ещё раз.» и на провод не идёт. Сценарий, который вводит её
  один раз, снимает пустой дамп — это не баг.
* Флаг `--all` реализован **только** у `history`. У `fillgaps` его нет, и
  ругань честная: `ℹ Архив: '--all' не похоже на адрес и не находится среди
  контактов и комнат.` Сам `fillgaps` выбирает `FillGapsAll`, когда самая старая
  видимая строка отсутствует (`oldest = None`), то есть «докопай до начала» и
  так включено.
* Полный прогон (`06-all.txt`, `07-all-повтор.txt`): 93 backward-страницы по
  `<first/>`, в буфере **2003 из 2003**, финальный `<fin complete='true'/>`,
  курсор `rsm_first` = самая первая станция архива. Повторный `--all` не добавил
  ни одной строки — синхронизация идемпотентна.
* `fillgaps` против дыры в год (`pane-mam-fillgaps.txt`): «→ Сегмент 23 … 29 /
  последний» + «✓ Архив загружен.» — 29 сегментов вместо 365 запросов, то есть
  в пределах `MAX_WALK_SEGMENTS = 30`; внутри сегмента листается настоящим
  `<before>uid</before>`.

### Найденный баг: `/mam more` прыгал в начало архива и зацикливался

Первый прогон (артефакты `$S/runs/p9-архив.прогон1/`, лог `client.log`) показал,
что восемь `/mam more` вместо вчерашних страниц выложили 50 станций **2019**
года — `03-more.txt`: минимум прыгнул с 2026-го на `1551776400`, дальше курсору
двигаться было нечему и запросы `mam-7..mam-11` повторялись с одним и тем же
`end=2019-03-05T09:00:00Z` каждые ~15 с.

Вина клиента: ветка `MamUserCmd::Older` слала `<field var='end'>` + `<max>50</max>`
**без `<before/>`** — в клиентском дампе станций это видно напрямую. Дальше
работает серверная логика: прямой (не `reverse`) запрос с одним лишь `end` Prosody
начинает с самого начала архива, а не с хвоста. Защита от зацикливания
(`Ending::CursorStuck`) тут бессильна — она сравнивает курсор, а курсора не было.

Исправление (`src/mam.rs`, `MamUserCmd::Older`): слать пустой `<before/>` — по
XEP-0059 §2.5 это «последняя страница до границы», тем же ходом ходит `Latest`.
Тест, который закреплял заблуждение
(`mam_protocol_tests::t_older_page_is_bounded_by_the_oldest_visible_message`
утверждал `p.before == None`), переписан на `Some("")` — иначе зелёный набор
тестов охранял баг.

Перепроверка на том же стенде (`$S/runs/p9-архив/`, прогон 15:39–15:50): запрос
`/mam more` ушёл как `<field var='end'><value>2025-12-26T21:06:00Z</value>` +
`<max>50</max>` + `<before/>`, а `03-more.txt` даёт **491 строку с разбросом
`1766765520 .. 1798026715`** (26-Dec-2025 → сегодня) вместо прыжка в март 2019.
Дальше по сценарию: `05-all-без-подтверждения` = те же 491 (подтверждение не
введено — трафика нет), `06-all` = **2003 из 2003**, `07-all-повтор` = те же
2003, `09-дубли` = 0, `10-подписи` = 2003 × `in` без пустых ников.

* Побочная находка про `fillgaps`: когда архив уже выгружен целиком, второй
  `/mam fillgaps` всё равно идёт по **всему** диапазону (29 сегментов по ~3
  месяца от 2026-09 до 2019-03-05), честно упирается в самую первую станцию и
  не добавляет ни строки. Дыра, которой нет в архиве, клиенту не запомнится —
  ход бесплатный по корректности, но стоит 30 запросов; правка не требуется,
  просто не стоит пугаться длинного списка сегментов после `--all`.

### Локальная работа без сервера (П.8)

`scenarios/p8-offline-no-server.txt` поднимает клиента на конфиге с заведомо
мёртвым портом (`sim-offline.toml` = `sim-1.toml` с `port = 5999`), каталог
аккаунта и база — боевые. Порядок шагов важен: **`/join` идёт первым** — без
соединения ростер не загружен, вкладки контакта нет, а `/mam` и отправка без
вкладки жалуются на «нет адреса» и падают в строку поиска. Наполненную базу для
офлайна удобно брать из П.9: `$S/runs/p9-прогон1-full.db` (2003 строки, история
2019 года) — после подмены в `$S/home/cfg/xmpp-tui/tester@localhost/history.db`
офлайн-поиск обязан находить `история-01` без единого запроса к серверу.

Что стенд подтвердил: клиент стартует при висящем порту (13 × `Connection
refused`, backoff растёт до 60 с), UI живой, статус-режим — офлайн, история из
`history.db` вкладки видна, `/join muc@localhost` в офлайне создаёт вкладку.

### Найденный баг: `/search` в офлайне навечно оставался «Searching…»

Замер `$S/runs/p8-offline.до-починки/` (прогон 16:29, панель
`pane-локальный-поиск.txt`): в базе 3 станций с иском словом, а буфер показал
одну строку `🔍 Searching for 'реплика'...` и всё. Причина в архитектуре команд:
ветка `XmppCommand::Search` разбирается в `src/xmpp/mod.rs` **внутри цикла
соединения**, который между попытками переподключения (голый `sleep` backoff)
`cmd_rx` не читает — запрос висел в очереди до первого коннекта. Хуже того,
`XmppEvent::SearchResult` с пустыми `items` и пустыми `lines` раньше не трогал
буфер вовсе, то есть и пустой ответ выглядел зависанием.

Исправление: `xmpp::search_items` стал `pub(crate)` (поиск ходит только в
локальный SQLite, сервер ему не нужен), рендер выдачи вынесен из обработчика
событий в `App::render_search_results`, и `/search` при `!app.connected`
отвечает сразу, минуя очередь команд (иначе на восстановлении соединения
прилетел бы дублирующий ответ поверх первого). Туда же — новая ветка «ничего не
найдено» для пустого результата. Покрыто тестами
`app_tests::test_search_offline_answers_from_local_history` (оффлайн: в
`cmd_rx` ничего не ушло, вкладка создалась, станция найдена) и
`test_search_offline_empty_answer_replaces_the_waiting_line` (пустой ответ
вытесняет «Searching…»).

Перепроверка тем же сценарием на исправленном бинарнике
(`$S/runs/p8-offline/pane-локальный-поиск.txt`, сервер по-прежнему мёртв):
`🔍 Search results for 'реплика' (3):` и 6 строк выдачи.

## Ограничения стенда

* `tcpdump` недоступен (в пользовательском namespace нет `CAP_NET_RAW`) —
  сырые станзы берутся из клиента (`/rawxml on`, пишет во вкладку **Debug**,
  переключить Alt+P) и из логов серверов: Prosody с `console = "debug"` станции
  в stdout не печатает, трассировка разговорного потока живёт только в клиенте.
* D-Bus и X11/Wayland нет: уведомления и буфер обмена проверяются только в
  ветке деградации.
* OMEMO (XEP-0384) в клиенте реализован лишь как слой хранения ключей и в
  сессию не подключён, так что сквозное шифрование здесь не проверить.
