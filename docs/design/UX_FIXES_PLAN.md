# План: 9 UX-дефектов (ник в MUC, /search, /ft, ростер, локализация, /help, TAB, время, дубли)

Источник: разбор живого использования (Prosody 13.0.8, локаль по умолчанию). Формат каждого
шага: **тест → код → сборка → прогон теста → симуляция (где применимо) → коммит**. Шаг не
считается сделанным, пока не прогнан хотя бы один сценарий, покрывающий правку, и не закоммичен.

Общие команды (NixOS, все cargo-вызовы только так):

```bash
cd /home/sss/git/xmpp-tui
CARGO_TARGET_DIR=/tmp/xmpp-tui-target nix develop --command cargo test --lib
CARGO_TARGET_DIR=/tmp/xmpp-tui-target nix develop --command cargo build --release
S=/home/sss/git/.xmpp-srv
SIM_ROOT=$S SIM_SERVER_LOG=$S/prosody/logs-sim/prosody.log \
  bash research/sim/drive.sh $S/sim-prosody.toml $S/run-pXX research/scenarios/... # см. research/sim/README.md
```

Порядок выполнения: **Ш8 → Ш2 → Ш7 → Ш1 → Ш9 → Ш3 → Ш4 → Ш6 → Ш5**.
Обоснование: сначала дешёвые локальные правки с мгновенной проверкой (время, поиск, TAB),
затем сетевые (ник, дубли), потом перестройка команд (`/ft`, `/roster`), и лишь после
изменения набора команд — ревизия `/help` (Ш6) и локализация (Ш5, переводы зависят от
окончательного текста подсказок).

Рамка проверки «готово»: `cargo test --lib` зелёный (1958+ тестов), сценарий `pXX` зелёный,
`git status` чист после коммита.

---

## Что уже известно из разведки (чтобы не искать дважды)

| № | Где сидит | Статус гипотезы |
|---|---|---|
| 1 | `resolve_muc_nick` (`src/xmpp/mod.rs:543`), вызовы — `:1650` (join), `:2146` (autojoin). Приоритет уже правильный: закладка → `[account] nick` → localpart JID → `xmpp-tui` | Механизм есть и юнит-тестирован. Значит вживую цепочка обрывается **до** `resolve_muc_nick`: пустой `bookmark_engine` на момент джойна (гонка: закладки приходят PEP-событием после джойна), либо пустой `account.nick` **и** пустой localpart (JID без localpart / анонимный), либо строка `nick=` в закладке Prosody приходит пустой и `nick_for()` возвращает `""`, что считается «задан». Нужна симуляция, гадать бессмысленно |
| 2 | `parse_search_query` + `jid_hint` (`src/history.rs:40`,`:90`) — порядок аргументов уже не важен; `search_peer` (`src/history.rs:1019`) фильтрует `WHERE m.jid_remote = ?1` **сырым** введённым JID | Порядок — не баг (есть тесты). Реальный дефект: `jid_remote` в БД хранится в виде, извлечённом из stanza (часто с ресурсом), а запрос идёт по `bare` (ресурс отброшен в `jid_hint`) → строки не совпадают → «не ищет». Лечится нормализацией обеих сторон (`strx::bare_jid`) |
| 3 | Корневые `/upload`, `/ibb`, `/ft-status` (`src/app/commands.rs:1960+`, `:1481`) при уже существующем `/ft upload|ibb|status` (`FT_SUBCOMMANDS`) | Убрать корневые алиасы, оставить делегирование внутри `/ft`. Синхронизировать `COMMAND_HELP`, `completion.rs` (там отдельный список `ft`), `docs/USAGE.md`, сценарии `p3/p13/p27/p28` |
| 4 | `RosterRemove` (`src/xmpp/mod.rs:~1761`) — единственная ростерная команда, корневая. Ростер рендерится в сайдбаре, своего пространства нет | Новая пространства-команда `/roster` по образцу `/muc`/`/ox`: `list`, `add <jid> [nick]`, `rename <jid> <nick>`, `move <jid> <группы>` (он же `group`), `add-group`/`remove-group`, `remove`. IQ `jabber:iq:roster` (XEP-0013 + XEP-0368-игнор) — `item jid name group` |
| 5 | `autodetect_locale` (`src/i18n.rs:813`), `set lang` + `apply_language`. Симуляционных сценариев i18n **нет** вообще | Проверить автодетект в симе: `drive.sh` уже умеет `SIM_CLIENT_ENV` (`research/sim/drive.sh:133`) → `LANG=ru`/`LC_ALL=ru`/пустая окружение. Плюс смена `lang` в рантайме |
| 6 | `COMMAND_HELP` (`src/app/commands.rs:340+`) — единый источник `/help`; `src/help.rs` — browse-топики + уже есть тест-сторож «usage из COMMAND_HELP == разборы диспетчера» | После Ш3/Ш4 прогнать сторожа, вычитать каждую строку на соответствие аргументам, добавить недостающие (`/roster`), убрать лишние (`/upload`, `/ibb`, `/ft-status`) |
| 7 | `handle_tab` (`src/app/mod.rs:3119-3156`): непустое слово → `find_candidates` с фильтром (`src/completion.rs:375` для `/open `), единичный кандидат подставляется сразу, несколько → попап с `filter: String::new()` (`:3150`) | Фильтр для `/open` существует и тестирован (`completion.rs:741`). Значит ломающий слой — выбор: либо у пользователя `word` не доезжает (курсор не в конце токена / `word_bounds` режет по `@`), либо попап перетирает. Начать с падающего юнита на `find_candidates("andr", …, "/open andr")`, затем — на `apply_completion`/попап |
| 8 | `Cargo.toml:80`: `time = { features = ["formatting","macros","parsing"] }` — **нет `local-time`**, поэтому `OffsetDateTime::now_local()` всегда `Err` и `display_offset()` (`src/xmpp/util.rs:131`) возвращает UTC | Подтверждено статически. Правка — добавить фичу; проверить, что бинарь не теряет статичность и что `OnceLock`-кэш смещения не мешает (тест — через явный offset) |
| 9 | Дедуп живых входящих отсутствует: `XmppEvent::Message` в `src/app/event.rs:178+` дедупит **только**Stamped (MAM, `:311`). Двойная доставка = raw-stanza + carbon `<received/>` (сервер шлёт их с **разными** stanza id, поэтому `seen`/`store_message`-дедупы по id не срабатывают); печатается сырой `from`, отсюда «с ресурсом и без» | Лечить на уровне UI-дедупа по контенту: в активном буфере не печатать строку, совпадающую (sender-bare + body) с только что показанной в пределах короткого окна; плюс показывать нормализованный (bare) отправителя, как в исторических строках |

---

## Ш8. Время в чате — локальный часовой пояс

**Симптом:** метки времени в буферах рисуются по GMT при настройках по умолчанию.

**Тест (сначала падающий).** `src/xmpp/util_tests.rs`: проверяем, что форматирование
`OffsetDateTime` идёт не по UTC, когда смещение задано явно, и что `display_offset()` не
возвращает `UTC` при установленном `TZ`. Так как `display_offset()` кэширует в `OnceLock`,
юнит-тест на `TZ` неустойчив — поэтому: (а) юнит на `format_ts` с явным смещением через
`to_offset(...)` (фиксирует, что форматёр *уважает* смещение), (б) отдельный `#[test]`,
вызванный **до** прочих в том же модуле не гарантируется → вместо него читаемый прогон:
`TZ=Asia/Tokyo` + bin `--version`-подобный smoke не годится, значит проверяем в симуляции
(ниже) через `TZ` в `SIM_CLIENT_ENV`.

**Код.**
1. `Cargo.toml`: `time = { version = "0.3", features = ["formatting", "macros", "parsing", "local-time"] }`.
2. `src/xmpp/util.rs::display_offset` — оставить `now_local()`, но при `Err` писать
   debug-лог один раз (не молча в UTC) и закомментировать причину (например, `TZ` отсутствует
   в окружении). Проверить, что `local-time` не тянет `libc`-проблем в статичной сборке.
3. Пройти все места формата времени: `format_ts` (util), `format_ts_unix`,
   `format_ts_config`, `now`, `format_stamp` — все обязаны идти через `display_offset()`;
   если где-то всплывает `time::UtcOffset::UTC` напрямую — исправить.

**Сборка/тесты.** `cargo test --lib` (ютилити-тесты) → `cargo build --release`.

**Симуляция.** Новый `scenarios/p33-time-local.txt` на Prosody: `SIM_CLIENT_ENV="TZ=Asia/Tokyo"`,
шаг `sh:date +%H:%M` (tmux sh-окно) + `check:re:`-проверка, что метка входящего совпадает с
токийским временем, а не с UTC (сравниваем через `wait` на regexp, собранный в README-инструкциях;
допустимо проверять «минуты не совпадают с UTC-минутами +12/-0» — фиксируем факт смещения,
а не абсолютное время, чтобы тест не был хрупким).

**Коммит.** `fix(time): локальный часовой пояс в метках чата (фича local-time)` + трейлер.

---

## Ш2. `/search <jid> <keyword>` — поиск по keyword в истории собеседника

**Симптом:** keyword внутри истории с нужным JID не находится; порядок аргументов в `help`
обещает свободу.

**Разбор уже корректен** (`jid_hint` сам отбрасывает ресурс и понимает `myself`), поэтому
правим совпадение JID в запросе.

**Тест (падающий).** `src/history_tests.rs`:
- `search_peer_bare_matches_resourced_rows`: пишем сообщения с `jid_remote =
  "peer@localhost/res1"` и `"peer@localhost"`, ищем `search_peer("peer@localhost/res1", …)`
  и `search_peer("peer@localhost", …)` — обе выборки обязаны вернуть **оба** ряда (сейчас —
  пусто/один).
- `search_command_args_both_orders`: `parse_search_query("keyword jid@x")` и
  `("jid@x keyword")` дают одинаковый `(jid=Some(jid@x), query=keyword)` (закрепляем
  контракт, который обещает `help`).

**Код.** В `search_peer` (`src/history.rs:1019`): нормализовать аргумент
(`strx::bare_jid(&jid)`), и заменить `WHERE m.jid_remote = ?1` на
`WHERE replace(m.jid_remote, ...) ...` — корректный вариант:
`WHERE m.jid_remote = ?1 OR substr(m.jid_remote, 1, instr(m.jid_remote || '/', '/') - 1) = ?1`.
Если `jid_hint` вернул `myself`, оставить направление-фильтр как есть. Проверить, что
`conversation_partner` уже возвращает bare (тогда основной путь — просто `= bare`).

**Сборка/тесты.** `cargo test --lib history` → полный `cargo test --lib`.

**Симуляция.** Расширить `research/sim/scenarios/p30-search.txt` (он уже есть, Prosody):
добавить шаги `/search <jid> <keyword>`, `/search <keyword> <jid>`, `/search <jid/ресурс>
<keyword>` и `check-pane:ri:` на найденное сообщение + «не найдено» на заведомо отсутствующем.
Гонять как раньше (`sim-prosody.toml`).

**Коммит.** `fix(search): поиск по JID игнорировал ресурс в хранённых JID`.

---

## Ш7. TAB: фильтр по уже набранному аргументу

**Симптом:** `/open andr<TAB>` не фильтрует по `andr`.

**Тест (падающий), слой за слоем.**
1. `src/completion_tests.rs`: `find_candidates("andr", &["andrew@x", "anna@y"], &[], &[],
   "/open andr")` → только `andrew@x`. *(Если уже проходит — дефект глубже, идём к п.2; тест
   всё равно оставляем как сторож контракта.)*
2. `word_under_cursor("/open andr", 10)` → `(6, 10)`; отдельно — с курсором **не** в конце.
3. `word_bounds("/open andr", 10)` — проверить, что `@`/`.` не режут токен (в candidate-mode
   вырезается `trim_start_matches('@')`, и если `word_bounds` считает `@` разделителем,
   `word` приезжает пустым → фильтр «схлопывается»).
4. `src/app_tests.rs`: ключевой тест через `key_event(KeyEvent::Tab)` — набрать `/open andr`,
   `handle_tab`, затем (а) при единственном кандидате строка дополнена целиком, (б) при
   нескольких — попап `Popup::Completion { filter }` содержит **набранное слово** и
   `filter_from` = начало слова, т.е. список показан уже отфильтрованным.

**Код.**
1. Если виноват `word_bounds` — добавить в candidate-ветку (`src/app/mod.rs:3114`) тот же
   разбор, что в `word_under_cursor`, либо передавать в `find_candidates` `word` из
   `token_span`. Не переписывать `word_bounds` глобально: он используется путями файлов
   (`/theme`, `/upload`) и должен резать по `/`.
2. В `handle_tab` (`src/app/mod.rs:3144-3156`) для `Mode::Candidate` подставлять в попап
   `filter: word.to_string()` (или `word` без ведущего `@`) и
   `filter_from: bounds.0`, а не пустую строку — тогда и ручная дофильтрация работает, и
   пользователь видит, почему список короткий.
3. Прогнать остальные контексты: `/msg `, `/target `, `/remove `, `/ox fetch `, `/mam`
   (`CompletionContext::Argument`) — единый механизм, попап с фильтром обязан работать везде.

**Сборка/тесты.** `cargo test --lib completion` → `cargo test --lib app_tests` → полный прогон.

**Симуляция.** `scenarios/p34-tab-filter.txt` (Prosody): `keys "/open andr"`, `keys "C-b"` —
нет, tmux-клавиши: `keys "/open andr"` + `send-keys \t` (как в `p4-completion.txt`), затем
`check-pane:ri:` на подставленный полный JID (единственный кандидат) и вторым шагом —
`/open a<TAB>` при двух кандидатах: в попапе не должно быть строк без `a`
(`check-pane-not:ri:` на заведомо лишнее имя).

**Коммит.** `fix(completion): TAB учитывает уже набранный аргумент`.

---

## Ш1. `/join <room>` — ник из закладки, иначе localpart JID (не `xmpp-tui`)

**Симптом:** в комнату заходит как `xmpp-tui`, ник из закладки игнорируется; при отсутствии
ника в закладке ожиданием является login-часть JID.

Цепочка приоритета (`resolve_muc_nick`) уже верна, поэтому сначала **воспроизведение**, потом правка.

**Симуляция-воспроизведение (первым делом).** Новый `scenarios/p35-nick-prosody.txt` — копия
`p1-nick-from-bookmark.txt`, но на Prosody (`sim-prosody.toml`), где закладка создаётся из TUI
(`/bookmark add <room>` без ника — именно «закладка без ника») и со вторым вариантом: закладка **с**
ником. Шаги: (1) создать закладку с ником → `/join` → `check:re:MUC presence accepted:
<room> as <ник>`; (2) закладка без ника → `as <login>`; (3) ни того ни другого → `as xmpp-tui`.
Первый прогон покажет реальную ветку (в `xmpp.log` видно `nick_for`, `resolve_muc_nick` и
содержимое PEP-ответа), после чего правка точечная.

**Тест.** `src/xmpp/mod_tests.rs`: уже есть `resolve_muc_nick`-матрица — расширить её
случаем «пустая строка ника в закладке» (не должна забивать localpart), и случаем
«JID без localpart» (`anonymous@host` → `anonymous`, `xmpp.example.org` без localpart →
детерминированный вывод, а не `xmpp-tui`). Юнит на `BookmarkEngine::nick_for` (пустой `<nick/>`
→ `None`) — в `src/xep_0402_tests.rs`.

**Код (по итогам воспроизведения, типовые варианты).**
- Гонка: `join` до прихода ответа на `build_request_iq()` закладок (`src/xmpp/mod.rs:2358`) →
  хранить pending-джойны и выполнять после первого ответа закладок, либо при пустом движке
  откладывать join на один такт (с лимитом). Никак не «молча xmpp-tui».
- `nick_for` возвращает `Some("")` → пустой ник обязан считаться отсутствующим.
- Автоjoin (`:2146`) — тот же путь, проверить, что он не читает `account.nick` иначе.
- Если выяснится, что Prosody не отдаёт PEP-закладки в нашей конфигурации — задокументировать
  в `docs/BOOKMARKS.md` и добавить явный fetch перед join.

**Сборка/тесты/прогон.** `cargo test --lib xep_0402` + `cargo test --lib xmpp` → release →
`p35-nick-prosody.txt` (Prosody) и `p1-nick-from-bookmark.txt` (ejabberd, регрессия).

**Коммит.** `fix(muc): ник для входа в комнату — закладка, затем localpart JID`.

---

## Ш9. Двойные входящие в активном буфере (ресурс + bare)

**Симптом:** в активном буфере сообщение видно дважды (разные формы `from`), после
закрытия/открытия буфера — один раз.

**Тест (падающий).** `src/app_tests.rs` (или `src/app/event_tests.rs`): в активный чат-буфер
подряд доставляются два `XmppEvent::Message` с одинаковым `body`, `from =
"peer@localhost/res"` и `from = "peer@localhost"`, оба без stamp → в ленте должна появиться
**одна** строка. Вторым тестом — два разных сообщения от одного отправителя (не должны
схлопнуться). Третьим — живое + MAM (`Some(stamp)`) с тем же телом: дедуп уже есть, закрепить.

**Код.**
1. В активном пути (`src/app/event.rs:~230`) показывать нормализованного отправителя
   (`strx::bare_jid` для 1-на-1, ник — для MUC), как это делают исторические строки:
   «ресурс + bare» перестаёт быть разным текстом.
2. Добавить контентный дедуп живых строк: `ChatBuffer::push`-хелпер (или поле
   `last_seen_incoming: Option<(String /*bare*/, String /*body*/)>` + счётчик/время) —
   не печатать строку, совпадающую с предыдущей входящей по (bare, body). Без глобального
   «seen» по телу: только соседние повторы, иначе потеряем легитимные дубли-фразы.
3. Проверить источник второго события в `src/xmpp/mod.rs`: карбон `<received/>` (`:2590`) уже
   прибивается `store_message`-дедупом по id, но stanza id карбона отличается от raw — если
   второй показ приходит именно оттуда, корректнее гасить на уровне показа (`show` уже
   вычисляется), а не в UI. Решение по итогам шага 1 симуляции; UI-дедуп оставляем как
   вторую линию обороны.

**Сборка/тесты.** `cargo test --lib app` → полный прогон.

**Симуляция.** `scenarios/p36-carbon-dup.txt` (Prosody, `carbon` уже выключен в конфиге —
**включить** `mod_carbons` в `prosody.cfg.lua` и завести второй ресурс `peer`/или второй
клиентский ресурс в `peer.py`): отправляем сообщение при активном буфере → `check-pane-not:`
на удвоение строки (посчитать нельзя; проверяем отсутствие второй копии по уникальному
маркеру в теле + `wait:pane-lines-count`, если такой есть — иначе через `check:re:` на лог
вида «duplicate suppressed»). Если `peer.py` не умеет два ресурса — расширить (одна
`Connection` + второй `slixmpp`-ресурс либо `receipt`-режим), это допустимая правка sim-обвязки.

**Коммит.** `fix(ui): входящие не дублируются в активном буфере (ресурс + bare)`.

---

## Ш3. Передача файлов — только внутри `/ft`

**Симптом:** файловые команды торчат в корне (`/upload`, `/ibb`, `/ft-status`).

**Тест.** `src/app/commands_tests.rs` (или `help_tests`):
- `/upload x` больше **не** принимается как корневая команда (даёт unknown-command с
  подсказкой `/ft upload`);
- `/ft upload x` работает как раньше;
- в `COMMAND_HELP` нет корневых записей `upload`, `ibb`, `ft-status`;
- `/ft` без аргумента печатает usage со списком подкоманд.

**Код.**
1. Удалить корневые ветки `/upload`, `/ibb`, `/ft-status` (`src/app/commands.rs:1481`,
   `:1960`, `:1990`), оставив их реализацию за делегированием `/ft <sub>` (уже есть —
   `/ft upload x` редиректит на внутреннюю ветку). Для `/ft`reuse тот же разбор аргументов.
2. Убрать соответствующие строки из `COMMAND_HELP`; `FT_SUBCOMMANDS` дополнить если нужно;
   в `completion.rs` убрать `upload`/`ft-status` из корневого списка и оставить под `/ft`.
3. Понятная ошибка: неизвестная подкоманда `/ft` обязана предлагать список.
4. `docs/USAGE.md`, `docs/FILE_TRANSFER.md`, `research/sim/scenarios/p3`,
   `p13-interactive.txt`, `p13-file.txt`, `p27`, `p28` — заменить вызовы на `/ft …`.

**Сборка/тесты.** `cargo test --lib` (в т.ч. hygiene-тесты, читающие README/docs) → release.

**Симуляция.** Обновлённые `p13-interactive.txt` + `p27`/`p28` (XEP-0066/out-band и
file-tunnel) — прогнать как регрессию файлового пути, чтобы делегирование не сломало
реальный трансфер.

**Коммит.** `refactor(commands): файловые команды переехали в /ft`.

---

## Ш4. Ростер: `/roster` + add/rename/move/группы

**Тест.** `src/app/commands_tests.rs` + `src/xmpp/mod_tests.rs`:
- `/roster` и `/roster list` — разбор в `XmppCommand::Roster(RosterAction::List)`;
- `/roster add <jid> [nick]`, `/roster rename <jid> <nick…>`, `/roster move <jid>
  g1,g2` (он же `group`), `/roster remove <jid>`, `/roster groups`,
  `/roster add-group <jid> <g>` / `remove-group` — парсятся;
- IQ-билдеры: подписка-запрос для `add` (`<iq type="set"><query xmlns="jabber:iq:roster">
  <item jid="…" name="…"><group>…</group></item></query></iq>`), `rename` меняет только
  `name`, сохраняя группы, `move` заменяет набор групп, `remove` → `subscription="remove"`;
- `/remove <jid>` остаётся работающим алиасом `roster remove` (обратная совместимость —
  иначе сломаем существующие привычки и сценарии).

**Код.**
1. `src/app/commands.rs`: новое пространство `/roster` (`RosterAction` enum в
   `src/xmpp/mod.rs`, парсер аргументов), usage-строка в `COMMAND_HELP`, запись в
   `ROSTER_SUBCOMMANDS`, completion-контекст для 2-го аргумента (JID-кандидаты).
2. `src/xmpp/mod.rs`: `XmppCommand::Roster(RosterAction)` + обработчики, шлющие IQ
   `jabber:iq:roster`; успешный `result` → обновление `roster::Roster` (переиспользовать
   `upsert_from_query` с флагом replace-групп) + статус-строка в чат; `error` →
   человекочитаемая ошибка.
3. `rename` = `item jid name="<новый>"` со **старыми** группами; `move` = те же группы
   заменены; допускаем `rename <jid> <nick> | g1,g2`? — **нет**, оставляем раздельные
   команды (проще и предсказуемее), а `move`/`group` — синонимы.
4. `docs/USAGE.md` + `/help`: описание пространства.

**Сборка/тесты.** `cargo test --lib` → release.

**Симуляция.** `scenarios/p37-roster.txt` (Prosody): `/roster add peer@host напарник`,
`/roster rename peer@host Партнёр`, `/roster move peer@host friends,work`,
`/roster groups`, `/roster remove peer@host`; проверки — по pane (ник в сайдбаре/буфере
обновился) и по серверному логу/`peer.py`-ответу (Prosody обязан принять IQ без error).
Отдельно `check-pane:ri:` на `iq type='error'` отсутствие.

**Коммит.** `feat(roster): пространство /roster — add/rename/move/группы`.

---

## Ш6. Актуализация `/help` (после Ш3/Ш4)

**Тест.** Существующий сторож в `src/help.rs` («usage из COMMAND_HELP совпадает с реальными
разборами») + новый: каждая подкоманда пространств (`ft`, `roster`, `muc`, `ox`, `mam`,
`config`) упоминается в usage родительской команды; каждая команда из `COMMAND_HELP`
упоминается в `docs/USAGE.md` (hygiene-тест), и наоборот.

**Работа.**
1. Пройти `COMMAND_HELP` построчно (`src/app/commands.rs:340+`) против фактических
   разборов: аргументы, обязательность, алиасы (`COMMAND_ALIASES`), пробелы в описаниях,
   где `requires_args` противоречит парсеру (пример из разведки: `/status` и `/mood`
   объявлены как «без аргументов», но аргументы принимают — а `/mood` ещё и не имеет
   записи в help при существовании `MOOD_PRESETS`).
2. Добавить `/roster`, убрать переехавшие в `/ft` (Ш3), сверить `/search` (оба порядка),
   `/join` (ник), `/ox`, `/mam`.
3. Обновить browse-топики `src/help.rs` и `docs/USAGE.md`/`docs/COMMANDS.md`, README —
   hygiene-тесты читают их содержимое.

**Сборка/тесты/симуляция.** `cargo test --lib help` + `cargo test --lib hygiene` →
в симе `p38-help.txt`: `/help`, `/help ft`, `/help roster`, `/help search`,
`check-pane:ri:` на ключевые подстроки (в т.ч. `/ft upload`, `roster move`).

**Коммит.** `docs(help): /help приведён в соответствие с реальными командами`.

---

## Ш5. Локализация: автодетект при смене локали (через симуляцию)

**Тест.** `src/i18n_tests.rs`: `autodetect_locale` — матрица `LANGUAGE`/`LC_ALL`/
`LC_MESSAGES`/`LANG` (приоритет, `C`/`POSIX` → None, `ru_RU.UTF-8` → `ru`), уже покрыта —
добавить случай «неизвестный код → fallback на английский без паники» и случай «`lang=auto`
+ смена переменной → `apply_language` обязан передетектить» (чистый юнит возможен, если
`autodetect_locale` читает окружение в момент вызова — проверить, что кэша нет).

**Симуляция (главная).** `scenarios/p39-i18n.txt`, гоняется несколько раз с разным
`SIM_CLIENT_ENV`:
1. `LANG=ru_RU.UTF-8` → `/help` выводит русские строки (`check-pane:ri:` на русский заголовок),
   `/status`/ошибки команд — по-русски.
2. `LC_ALL=C` → английский.
3. Без переменных locale вообще → английский (дефолт), плюс отсутствие «сырых msgid» в pane.
4. Смена в рантайме: `/lang ru` → русские строки; `/lang auto` → снова автодетект по
   окружению (`check-pane:ri:`).
Если `.po` не покрывает новые строки из Ш3/Ш4/Ш6 — обновить каталог (`po/`), иначе
«автодетект работает, а перевода нет» будет выглядеть как баг.

**Код.** По итогам прогонов: устранять конкретные дыры (кэш локали, строки мимо `tr()`,
msgfmt-шаги сборки). Проверить, что `nix develop`/release-сборка действительно компилирует
`.po` (`build.rs`/gettext), иначе русская локаль в релизе недоступна в принципе.

**Сборка/тесты.** `cargo test --lib i18n` → `cargo build --release`.

**Коммит.** `fix(i18n): автодетект локали проверяется симуляцией` (+ переводы).

---

## ФИНАЛ

1. `cargo test --lib` — всё зелёное (1958+), `cargo clippy --all-targets -- -D warnings` (если
   проект это требует — смотреть `DEVELOPMENT.md`).
2. Прогнать затронутые сценарии одним заходом: `p30-search`, `p1-nick`, `p13-*`, `p27`, `p28`,
   `p33`…`p39`, плюс общий `p12-matrix`/`p17-e2e` как смоук.
3. Релизная сборка: `cargo build --release` (статичность не ломаем — `local-time` проверить).
4. Обновить `docs/design/UX_FIXES_PLAN.md` статусами и `docs/USAGE.md`; итоговый отчёт по 9 пунктам.

## Риски и ограничения

- **Ш1/Ш9** воспроизводятся только на живом сервере; если Prosody не воспроизводит симптом
  (например, дубли рождались особенностями ejabberd), воспроизводящий тест пишется на тот сервер, где
  симптом есть, а фикс делается общим (UI-дедуп), с честной оговоркой в отчёте.
- **Ш7**: если падающий юнит ничего не ловит на уровне `find_candidates`, виноват tmux-слой
  (скриншот-проверка попапа) — тогда фикс в отображении попапа, а тест через `app_tests`.
- **Ш8** не даёт проверить `TZ` юнитом из-за `OnceLock` — проверяем симуляцией.
- `cargo fmt` запрещён; `git push` не авторизован — коммиты локальные, heredoc-сообщения с
  трейлером `Co-authored-by: Qwen-Coder <qwen-coder@alibabacloud.com>`.
