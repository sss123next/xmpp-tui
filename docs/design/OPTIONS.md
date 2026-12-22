# Карта опций конфигурации

Реальный API конфигурации по состоянию кода. Источник истины — `src/config.rs`;
все утверждения «ключ читается / не читается» проверены grep'ом по `src/` и
запуском бинаря на этом же примере (см. «Проверка примера»).

См. также: [`CLIENT.md`](CLIENT.md) §4 (проектные принципы),
[`THEMES.md`](THEMES.md) (роли цветов), [`../..`/README.md](../../README.md) (быстрый старт).

---

## 1. Где лежит конфиг и как запустить

| Что | Значение |
|---|---|
| Путь конфига | `$XDG_CONFIG_HOME/xmpp-tui/config.toml`, иначе `$HOME/.config/xmpp-tui/config.toml` (`config::config_path`) |
| Ключ конфига | `--config <PATH>`, `-c <PATH>` |
| Уровень журнала | `--log-level <FILTER>`, иначе `RUST_LOG`, иначе `info`. Синтаксис — полный env-filter (`"warn,tokio=trace"`); приоритет у флага, чтобы `--log-level error` перебивал забытый в профиле `export RUST_LOG=trace`. Невалидное значение не роняет клиент: в журнал пишется `WARN invalid …, falling back to "info"` и применяется `info` (`log_filter` в `main.rs`) |
| Файл журнала | `$XDG_STATE_HOME/xmpp-tui/xmpp-tui.log`, иначе `$HOME/.local/state/xmpp-tui/xmpp-tui.log`. Открывается на **append**: журнал переживает рестарт, каждая сессия начинается строкой `=== xmpp-tui <версия> pid <pid> ===`. Ротации нет — `tracing-appender` был в зависимостях, но не вызывался ни в одном модуле и 2026-12-09 удалён из `Cargo.toml`; размер журнала растёт только вверх, чистить надо руками |
| База истории | `$XDG_CONFIG_HOME/xmpp-tui/<jid>/history.db` (`history::History::open_for`) — **note: в конфиг-директории, не в data/state**. Подкаталог называется bare JID'ом аккаунта: см. §1.2 |
| Builtin-секреты | `$XDG_DATA_HOME/xmpp-tui/secrets.enc`, иначе `$HOME/.local/share/xmpp-tui/secrets.enc`. Файл пишется с правами `0600` (`write_private` в `secret.rs`), уже существующий файл с более широкими правами чинится при первом же сохранении. Общий на все аккаунты: хранит пароли **хостов** |
| Ключи OpenPGP | `$XDG_CONFIG_HOME/xmpp-tui/<jid>/openpgp/` (`paths::openpgp_dir`): `secret.key` + `public.key`. Секретный лежит **без пароля**, поэтому пишется тем же `write_private` с `0600`, а файл, доставшийся от прежней сборки (`0644`), сузится при первом открытии хранилища (`tighten_private`, вызов из `OxManager::load_keys`) |
| Ключи OMEMO | `$XDG_CONFIG_HOME/xmpp-tui/<jid>/omemo/` (`paths::omemo_dir`) — модуль XEP-0384 к подключению ещё не взят, но путь уже аккаунтный |
| Управляющий сокет | `$XDG_DATA_HOME/xmpp-tui/<jid>/socket` (`control::default_socket_path_for`) |
| Пользовательский словарь | `$XDG_DATA_HOME/xmpp-tui/dictionary.aff` (`spell::SpellChecker::new`). Общий: словарь языка аккаунта не различает |

Если конфиг не найден — клиент печатает подсказку и выходит с кодом 1, не паникует.

### 1.1. Правило XDG для всех путей (2026-12-09)

Все восемь путей выше строятся одним хелпером — `xdg_dir` (`src/lib.rs`),
журнал через его чистый близнец `xdg_dir_from`; оба следуют спецификации:
переменная задаёт путь, только если она **непустая**
(«if it is either not set or empty, a default equal to `$HOME/…` should be
used»).

До этого каждый путь делал `env::var(..).is_ok()`, то есть пустую переменную
считал заданной, а `PathBuf::from("")` склеивался с относительным путём.
На практике `XDG_CONFIG_HOME=` (профиль shell, `Environment=` в systemd
user-юните, `ENV XDG_DATA_HOME=` в образе) означало, что клиент заводит
`xmpp-tui/history.db`, `xmpp-tui/secrets.enc`, `xmpp-tui/openpgp/`,
`xmpp-tui/socket`, `xmpp-tui/dictionary.aff` и `xmpp-tui/xmpp-tui.log` **в
директории запуска**: история и секреты «исчезали» при следующем запуске из
другого каталога, а ключи OpenPGP генерировались заново — идентичность
начиналась с нуля.

Если не задано ни `$XDG_*`, ни `$HOME`, путь не строится вообще:
`config_path`, `History::open_for` / `OxManager::open_for` / `BuiltinStore::open`
отказывают внятной ошибкой, управляющий сокет не поднимается (`WARN` в
журнал), пользовательский словарь живёт только в памяти. Относительного пути
хелпер не возвращает ни при каких условиях. Проверено `test_xdg_dir_from_rules`
и `test_xdg_dir_treats_an_empty_variable_as_unset` (`src/lib.rs`) плюс по
одному тесту на каждый путь (`config`, `history`, `secret`, `openpgp`, `spell`,
`control`, `log_dir` в `main.rs`) и `test_пустой_xdg_config_home_не_делает_папку_аккаунта_относительной`
(`src/paths.rs`), где заодно проверяется путь OMEMO.

Раньше исключением был `omemo_dir` (`src/omemo.rs`): он читал переменную
по-старому и без `$HOME` возвращал относительный путь. С 2026-12-22 его нет —
путь OMEMO строит `paths::omemo_dir` и отказывается строиться без базы, а
`OmemoManager::open_for` в этом случае ошибается, а не заводит каталог в
директории запуска.

### 1.2. Каталоги по аккаунтам (2026-12-22)

Пока всё лежало в `xmpp-tui/` одним мешком, два запущенных клиента с разными
аккаунтами мешали друг другу тремя способами.

1. **Одна база на всех.** Выборки истории фильтруются по `jid_remote`, а
   контакт или комната у двух аккаунтов общие: второй клиент показывал
   переписку первого, включая его исходящие сообщения. `app_state`
   (последний статус, вид ростера) не различал аккаунты вовсе — побеждал
   последний записавший.
2. **Один управляющий сокет.** Второй клиент честно отказывался отбирать живой
   сокет (`control::socket_is_live`) и оставался без управляющего канала:
   `echo '/say …' | socat - …` работал ровно у одного процесса из двух.
3. **Один профиль OpenPGP.** При включённом OX в обоих конфигах сообщения от
   имени второго аккаунта подписывались ключом первого.

С 2026-12-22 база истории, ключи OpenPGP/OMEMO и сокет живут в подкаталоге
имени аккаунта, и все три беды исчезают. Имя каталога — голый bare JID,
пропущенный через `paths::account_dir_name`: `/`, `\`, `%`, NUL и ведущие
точки экранируются percent-кодированием (`../x@h` → `%2E%2E%2Fx@h`), поэтому
кривой JID из конфига не уведёт базу за пределы `xmpp-tui/`. Кодирование
инъективно (`a/b@h` и `a%2Fb@h` — разные папки), а имя длиннее 200 байтов
сворачивается в префикс плюс 64-битный FNV-1a от него, чтобы два JID с общим
началом не сошлись в одну папку. Пустой JID не получает папки вовсе —
клиент отказывается, а не выдумывает имя `default`.

Миграции нет намеренно. Прежняя `$XDG_CONFIG_HOME/xmpp-tui/history.db`
остаётся на диске нетронутой и больше не открывается ни в каком режиме; при
первом запуске аккаунта, у которого своей базы ещё нет, а общая есть, в журнал
ложится `WARN` с обоими путями — молча «потерять» историю было бы хуже, чем
попросить человека перенести её самому. Перенос — один запрос
`sqlite3` (`ATTACH` новой базы + `INSERT … SELECT` по нужным `jid_local`), и
он сознательно остаётся ручным.

Побочный эффект, о котором стоит знать: `tls_pins` и `stream_state` живут в
той же базе, поэтому разъехались вместе с ней. Пин, поставленный для хоста в
одном аккаунте, второму не виден (при разных аккаунтах на одном хосте пин
ставится дважды); состояние Stream Management и так ключуется аккаунтом, там
ничего не изменилось по сути.

Общими остались журнал (`xmpp-tui.log`), `secrets.enc` и `dictionary.aff`:
секреты хранят пароль **хоста**, а не аккаунта, словарь языком аккаунта не
различается, а журнал общего процесса проще читать, чем шесть.

---

## 2. Strict-валидация

Все 11 структур конфига помечены `#[serde(deny_unknown_fields)]`. Неизвестный
ключ — **фатальная ошибка старта**, не предупреждение:

```
0: Config parse error in "/tmp/doc4.toml": TOML parse error at line 2, column 1
     |
   2 | id               = "priv"
     | ^^
     unknown field `id`, expected one of `jid`, `password_command`, `resource`,
     `nick`, `network`, `mam`, `openpgp`
```

Подсказок по Левенштейну **нет** — serde перечисляет допустимые поля как есть.
Утверждение о «Levenshtein-подсказке» из раннего дизайна реализовано не было.

---

## 3. Корень

```toml
[ui]       # необязателен
[control]  # необязателен
[secrets]  # необязателен
[[account]] # массив; минимум один, иначе ошибка «No accounts in config»
```

Полей больше нет: секций `[history]`, `[keys]`, `[events]` в схеме **не
существует** — любой ключ внутри них роняет старт.

---

## 4. `[ui]`

| Ключ | Тип | По умолчанию | Статус |
|---|---|---|---|
| `roster_width` | `u16` | `26` | читается с 2026-12-09 (`App::roster_width()`); значение зажимается в `10..=60` — `0` или `500` иначе либо съедают ростер, либо не оставляют колонок чату. Проверено пиксельным тестом `test_roster_width_reaches_screen` |
| `theme` | `String` | `"edge"` | читается; неизвестное имя → warn + фолбэк на `edge`. От выбранной палитры до экрана доживает 19 цветов из 22 и все 3 модификатора — [`THEMES.md`](THEMES.md) |
| `send_mood` | `bool` | `false` | читается (`XEP-0107` в исходящих) |
| `tab_bar.enabled` | `bool` | `true` | читается; tab bar показывается только при >1 буфера |
| `mouse.enabled` | `bool` | `true` | читается: `run_tui` переносит его в `TerminalCapabilities::mouse_capture`; при `false` `?1000h…?1006h` не отправляются вообще |
| `mouse.scroll_lines` | `u16` | `3` | читается; `max(1)` при применении. Шаг и у колеса, и у `PageUp`/`PageDown` один ограничитель — `scroll_chat`, высота берётся из внутренней высоты блока (`chat_inner` для чата, `roster_inner` для ростера), а не из «основной зоны минус 2»: с 2026-12-09 геометрия мыши и рендера живёт в одной `screen_layout` (`Screen`). Знак для чата разворачивает `chat_scroll_delta` (тамошний `scroll` — смещение от нового конца), так что колесо вниз в чате и в ростере теперь двигает оба в одну сторону; раньше в чате направление было обратным, а `PageUp` не ограничивался вовсе и уводил окно в пустой экран |
| `mouse.right_click_menu` | `bool` | `true` | читается; контекстное меню по правому клику |
| `mouse.url_open_cmd` | `Vec<String>` | `[]` | читается с 2026-12-09 — argv для открытия ссылок: первый элемент программа, `{url}` в аргументе заменяется адресом, без плейсхолдера адрес доезжает последним. Пусто (дефолт) → `xdg-open` (Linux/прочее) или `open` (macOS). Действует и на левом клике по URL в чате, и на пункте меню `Open <хост>`; ошибка запуска не глотается — `⚠ Cannot open …` в активный чат. `url_open_args` + 5 тестов |
| `spelling.enabled` | `bool` | `false` | читается: при `true` `main.rs` создаёт `SpellChecker`, при `false` — `None`, и подчёркиваний в строке ввода нет вовсе |
| `spelling.lang` | `String` | `"en_US"` | читается; при отсутствии словаря — warn и проверка молча выключается |
| `spelling.check_commands` | `bool` | `false` | читается: `SpellChecker::check`; с `false` слово, начинающееся с `/`, помечается `Skipped` — как и JID (содержит `@`) и URL (содержит `://`) |
| `spelling.custom_dict` | `bool` | `true` | читается с 2026-12-09: `true` → пользовательский словарь `$XDG_DATA_HOME/xmpp-tui/dictionary.aff` (читается на старте, пишется в `add_word`), `false` → `CustomDict::Off`: файл не читается и не пишется, добавленные слова живут до конца процесса. С 2026-12-20 «пишется в `add_word`» — уже и пользовательский путь: слово туда кладется пунктом контекстного меню «Add to dictionary» (`src/ui/mod.rs`), так что при `false` добавленное исчезнет после выхода — обещание флага, а не дефект |
| `notifications.enabled` | `bool` | `true` | читается с 2026-12-21: OSC 777-тост при неактивном терминале (`src/app/event.rs`, `App::personal_notification` / `App::room_notification`). `false` — молчат и личные, и комнатные, включая обращения. `on\|off` на ходу меняет `/notify` |
| `notifications.muc` | `"mentions"` \| `"all"` | `"mentions"` | читается с 2026-12-21: `mentions` — тостить в комнате только обращение (ник, под которым мы в неё вошли, или `@all`/`@here`), `all` — каждую реплику. До появления ключа было `all`: в живой комнате это пуш-тайм, и молчание по умолчанию означало бы потерянные письма — поэтому выключен `all`, а не `mentions` |
| `input_expand_pct` | `u16` | `30` | макс. высота поля ввода в % высоты терминала (1–99); при вводе многострочного текста поле расширяется до этого предела |

> **Реальность (2026-12-09, `src/spell.rs`; дополнено 2026-12-20).** Из всей
> поверхности `SpellChecker` до приложения доживают четыре метода: `new`
> (`main.rs`), `is_available` и `check_line` (`update_spell_highlights` в
> `src/tui.rs`) и `add_word` — с 2026-12-20 его зовёт пункт контекстного меню
> «Add to dictionary» (`src/ui/mod.rs`), который сначала находит под курсором
> слово, помеченное `SpellCheckResult::Misspelled`, а без такого слова отказывает
> вслух. Раньше `add_word` не был вызван из TUI **никем** — слова добавляют
> только тесты, так что
> «пишется в `add_word`» выше описывал механику, а не пользовательский путь;
> теперь это пользовательский путь.
> Автоподсказок «возможно, вы имели в виду» нет по-прежнему — и они по-прежнему
> не вычисляются впустую: `SpellCheckResult::Misspelled` — единица, кандидатов
> просят отдельно через `SpellChecker::suggestions`. Показывать их есть кому с
> 2026-12-20: пункт контекстного меню «Suggest fixes» над словом, которого
> словарь не знает (и только когда варианты непусты), зовёт `suggestions` в
> момент выбора и печатает вариант в лог — по-прежнему по явной просьбе человека,
> а не на каждое слово строки.
> Раньше `check` на каждое неизвестное слово делал `entry(word).suggest()` —
> самую дорогую операцию словаря, — а единственный читатель результата,
> `update_spell_highlights`, проверял только «ошибка ли это» и список выбрасывал.
> Пересчёт подсветки теперь не делается и на каждый лишний виток цикла:
> только если изменились строка ввода или тема. `persists_custom_dict`,
> `lang`, `disabled` — тестовые геттеры. Ничего не удалено: `add_word` и
> `suggestions` с 2026-12-20 — уже исполняемый код интерфейса (пункты «Add to
> dictionary» и «Suggest fixes»), заделом остаются только геттеры,
> остальное держат тесты, а удаление —
> отдельное решение.
>
> Разбор строки на слова (`check_line`) с 2026-12-09 режет сначала по пробелам,
> и кусок, содержащий `@` или `://`, отдаётся целиком как адрес. Раньше `@` и `:`
> сидели в списке посимвольных разделителей, поэтому до `check` доходили уже
> `user` / `example` / `org`: пункт таблицы выше «как и JID (содержит `@`) и URL
> (содержит `://`)» работал ровно для прямого вызова `check` и никогда — для
> пути из TUI, где его разрезало на корню. Критерий адреса теперь один
> (`is_address_like`) и общий у `check` и `check_line`. Ссылка без схемы
> (`example.com/x`) адресом не считается и режется по точкам по-прежнему —
> отличить домен от сокращения можно только эвристикой.

Секции `[ui.tab_bar]`, `[ui.mouse]`, `[ui.spelling]`, `[ui.notifications]` —
вложенные таблицы, не префиксные ключи вида `mouse = true`.

## 5. `[control]`

| Ключ | Тип | По умолчанию | Статус |
|---|---|---|---|
| `enabled` | `bool` | `false` | читается |
| `socket_path` | `String?` | `null` → `$XDG_DATA_HOME/xmpp-tui/<jid>/socket` | читается: `control::ControlServer::listen`; сокет создаётся с правами 0600, при выходе не убирается. При `null` путь считает `control::default_socket_path_for`, и если он не построился (ни `XDG_DATA_HOME`, ни `HOME`) — сокет не поднимается, `WARN` в журнал. Подкаталог по имени аккаунта — с 2026-12-22: с общим путём второй клиент (другой аккаунт) находил живой сокет первого и отказывался поднять свой, так что канал был ровно у одного процесса из двух. Файл по этому пути убирается с `bind` только если проба `control::socket_is_live` не смогла соединиться: сокет живого клиента не отбирается, `listen` отказывает с «занят» (`ERROR` в журнал) — иначе вторая копия клиента глушила управляющий канал первой (для **того же** аккаунта так и осталось: два клиента одного аккаунта делят один сокет) |

Протокол сокета — текстовые slash-команды: `/say`, `/msg`, `/join`, `/leave`,
`/search`, `/quit` (`/q`, `/exit`). См. `src/control.rs`. `/quit` завершает
клиент целиком, а не только соединение: XMPP-задача после `Disconnect` больше
не перезапускается, цикл TUI видит закрытый канал событий и выходит (с
2026-12-09, `xmpp_task_gone`).

## 6. `[secrets]`

| Ключ | Тип | По умолчанию | Статус |
|---|---|---|---|
| `store` | `String` | `"auto"` | читается: `auto` \| `dbus` \| `builtin` \| прочее = «ни один бэкенд». При явном `builtin` отказ открыть хранилище — ошибка старта, а не тихий перевод на внешние команды (с 2026-12-09, симметрично `dbus`) |
| `builtin_master_command` | `Vec<String>` | `[]` | читается, только для `builtin`/`auto` без D-Bus. Пусто и файла нет → builtin-хранилище **не создаётся** (`BuiltinOpen::Uninitialized`), до 2026-12-09 его шифровало забытым случайным паролем |

Поведение при `store = "auto"` без D-Bus и при `builtin_master_command = []`
описано в [`CLIENT.md`](CLIENT.md) §4а — там же разбор закрытой 2026-12-09
ловушки с первым запуском.

### Как секрет попадает в builtin-хранилище

```sh
printf 'секрет\n' | xmpp-tui secret set xmpp/password
```

Значение читается **из stdin**, а не из argv: argv виден любому `ps`. Ключ
пишется тем же синтаксисом, каким его ждёт `password_command =
["@builtin:<ключ>"]`. Снимается ровно один завершающий перевод строки (и `\r` перед
ним), остальные пробельные символы — часть пароля; пустой stdin — ошибка,
а не пустой пароль. Хранилище выбирается этим же разделом, тем же
`Secrets::open`, что и на старте клиента: при `store = "dbus"` builtin-слота
нет, и подкоманда отказывает вместо того, чтобы написать `secrets.enc`,
который при таком конфиге не прочитает никто. `--config` у подкоманды действует
на тех же правах, что и у клиента, — иначе писали бы в один контейнер, а читали
из другого.

До 2026-12-10 подкоманды не было: `Secrets::builtin_set` не вызывался из
клиента ниоткуда, и `store = "builtin"` вместе с `@builtin:…` был чем читать и
нечем создавать — формат контейнера (`XMPPTUI1` + Argon2id + AES-256-GCM)
внешним инструментам не доступен.

## 7. `[[account]]`

Обязательные поля: `jid`, `password_command`. **Полей `id`, `priority`,
`priority_away`, `password`, `pgp_passphrase` в схеме нет.**

| Ключ | Тип | По умолчанию | Статус |
|---|---|---|---|
| `jid` | `String` | — (обязателен) | читается |
| `password_command` | `Vec<String>` | — (обязателен) | читается; один элемент с `@` → `SecretRef`, иначе argv-команда. Нулевой код возврата с пустым stdout = «секрета нет», а не пустой пароль (с 2026-12-10): старт падает с «Password resolved to empty value», а не идёт на SASL с пустой строкой |
| `resource` | `String?` | `null` | читается: подставляется в JID соединения (`connection_jid`), а `tokio-xmpp` берёт из него ресурс для `<bind/>` (`stanzastream/negotiation.rs`). Без него ресурс выбирает сервер. Невалидный ресурс — ошибка старта, а не «сервер выбрал за тебя»; стартовый лог печатает полный JID, так что ресурс видно |
| `nick` | `String?` | `null` | читается: ник по умолчанию для входа в комнату. Порядок разрешения — `resolve_muc_nick`: названный в `/join <room> <nick>` → `nick` закладки этой комнаты (XEP-0402, `BookmarkEngine::nick_for`: пустой или из одних пробелов = не задан) → `account.nick` (пустой или из одних пробелов = не задан) → логин аккаунта, локал-часть `jid` (`jid_localpart`: `sss@host/laptop` → `sss`; голый домен и `@host` локал-части не дают) → `DEFAULT_MUC_NICK` = `xmpp-tui`. Логин в ники потому, что `xmpp-tui` в комнате читается как бот, а логин — то имя, под которым человека знают его контакты. Закладка стоит выше `account.nick` намеренно: она про одну комнату и её заполняет сам пользователь (`/bookmark <room> --nick N`), ключ — про все комнаты сразу. Автозаход по закладкам (XEP-0402) раньше подставлял литерал, не глядя ни во что, — теперь `handle_bookmark_iq_result` и `handle_bookmark_pep_event` отдают `bm.nick` в `resolve_muc_nick(None, …)` (вторым аргументом, минуя движок закладок: ник уже пришёл из `handle_items`, и запрос к движку там недоступен по `&mut self`), то есть автозаход по-прежнему идёт с закладочным ником, но при пустом закладочномнике берёт `account.nick`/логин, а не `xmpp-tui`. До 2026-12-09 ключ не читал никто: и TUI, и управляющий сокет подставляли литерал `xmpp-tui`, так что в комнату клиент входил под ним при любом `nick` (`test_the_join_nick_prefers_the_command_then_the_config`, `test_ник_комнаты_берётся_из_локал_части_когда_ник_не_задан`, `test_ник_закладки_важнее_ника_аккаунта_но_не_важнее_команды`, `test_доменный_jid_без_локал_части_не_рождает_пустой_ник`, `test_локал_часть_срезается_и_не_несёт_ни_ресурса_ни_хоста`, `test_join_without_a_nick_defers_to_the_account`) |
| `network.server` | `String?` | `null` | читается: хост вместо SRV-запроса (`DnsConfig::NoSrv`); без него — `_xmpp-client._tcp` домена JID |
| `network.port` | `u16?` | `null` | читается: с `server` — порт соединения, без `server` — fallback-порт при неудачном SRV; по умолчанию 5222 |
| `network.tls` | `"required"`\|`"opportunistic"`\|`"disabled"` | `"required"` | читается: `required`/`opportunistic` → `Client::new_starttls`, `disabled` → `Client::new_plaintext` (ради него в `Cargo.toml` включена фича `insecure-tcp`). См. оговорку про `opportunistic` ниже |
| `network.tls_pins` | `[String]` | `[]` | читается: SHA-256 отпечатки сертификата сервера в формате `sha256:<base64>`. Если непуст, клиент использует `PinnedStartTlsConnector` вместо стандартного `StartTlsServerConnector` — после штатной цепочки доверия TLS-рукопожатие проверяет отпечаток end-entity сертификата. Несовпадение хотя бы с одним отпечатком обрывает соединение |
| `network.tls_tofu` | `bool` | `false` | читается: Trust On First Use — автоматически запоминать отпечаток сертификата сервера при первом подключении и проверять при последующих. Работает только если `tls_pins` пуст и `tls != "disabled"` |
| `mam.enabled` | `bool` | `true` | читается |
| `mam.max_stanzas` | `u32` | `1000` | читается; уходит в RSM `<set><max>`, `0` = без `<set/>` вовсе. Это размер одной страницы, а не потолок выгрузки: `MamEngine` по ней и ходит — назад по `<first>`, вперёд по `<after>`. С 2026-12-21 значение доезжает и до движка (`MamEngine::apply_user_config`, зовётся из `run_tui`); до этого движок строился с захардкоженным `page_size: 50`, и всё предложение про «движок ходит по ней» описывало намерение, а не код — читалось значение ровно в одном месте, `request_mam_for_jid`. Начальную выгрузку комнат движок не ведёт и теперь: она кончается первой страницей, и с 2026-12-20 этот обрыв называется в Status (CLIENT.md §3.3) |
| `mam.since` | `String?` | `null` | читается: дата XEP-0082, **переопределяет** расчётную границу backfill. Пустая/неразобранная — warning и расчёт, а не выключенный MAM. Формат — полный date-time RFC 3339 (`parse_xep0082_stamp`, он же читает `<delay stamp/>` и дату MAM-архива, он же пишет границу): пояс **обязателен** и допускается в обеих формах стандарта — «Z» и числовом смещении (`+03:00`), дробные секунды — любой длины. Голая дата (`2020-01-01`) и время без пояса — `None`, то есть warning и расчёт |
| `mam.overlap_minutes` | `u32` | `30` | читается: насколько минут раньше `MAX(timestamp)` из истории начинать докачку (`mam_start`). Страховка от станз, доставленных серверу ровно на границе окна; SM-resume недоступен, так что это единственный способ их не потерять. Граница зажимается сверху «сейчас», а снизу — 2010-01-01, и пол никогда не бывает позже потолка: на часах раньше 2010-го окно считается от «сейчас», а не паникуется (CLIENT.md §3.3) |
| `mam.log_muc` | `bool` | `false` | читается: писать ли комнатные сообщения в историю (`stores_in_history`). На показ не влияет — только на запись в БД |
| `mam.min_messages` | `u32` | `0` | читается: минимальное количество сообщений, которое надо набрать при MAM-дозагрузке скроллом (`try_auto_load_more`). `0` = одна пачка, расширение окна не делается |
| `openpgp.enabled` | `bool` | `false` | читается (`XEP-0373`) |
| `openpgp.auto_publish` | `bool` | `false` | читается — публикация ключа через PEP при коннекте |

Секций **`[account.auth]` и `[account.sm]` в схеме больше нет** (были
`auth.sasl_mechanisms`, `sm.enabled`, `sm.max_resume_time`). Их невозможно
соблюдать: порядок SASL-механизмов зашит в `tokio-xmpp`
(`client/login.rs`: SCRAM-SHA-256 → SCRAM-SHA-1 → PLAIN → ANONYMOUS, а «разрешённый
список» туда приходит *от сервера*, так что фильтровать его нечем), SM
торгуется в `stanzastream/stream_management.rs` автоматически, а
`max_resume_time` — атрибут серверного `<enabled/>`, а не клиентское желание.
При `deny_unknown_fields` конфиг, который их просит, падает на старте с
`unknown field \`auth\``, вместо того чтобы делать вид.

`network.tls = "opportunistic"` физически неотличим от `"required"`:
`StartTlsServerConnector::connect` возвращает `ProtocolError::NoTls`, если
сервер не предложил STARTTLS, — незашифрованного съезда у стека нет. Клиент не
делает из этого секрета и пишет в статус-буфер строку
`tls="opportunistic" is served as "required": no plaintext fallback`.
`"disabled"` симметрично предупреждает, что логин и переписка идут открытым
текстом.

Вложенные секции аккаунта называются **без имени аккаунта**: `[account.network]`,
`[account.mam]`, `[account.openpgp]`; `[account.auth]` и `[account.sm]` —
ошибка схемы. Вариант `[account.priv.auth]` из раннего дизайна — ошибка и подавно
(`id` ведь тоже нет). Несколько аккаунтов в конфиге парсятся, но клиент работает с
**первым**.

---

## 8. Полный валидный пример

```toml
[ui]
theme = "edge"
send_mood = false
roster_width = 26                      # ширина ростера в символах, зажимается в 10..=60
show_dates = true
date_format = "time"
history_auto_load_minutes = 0
history_gap_fill_days = 7              # порог пустоты в загруженной ленте (дни; 0 = отключено): активация буфера спрашивает сервер о пустом промежутке между соседними загруженными строками
history_gap_fill_step_days = 1         # размер куска обхода (дни); обход длиннее 30 шагов расширяет их сам, RSM-пагинация внутри куска сохраняет всё его содержимое
render_idle_ms = 200                   # минимальный интервал рендера в простое (мс)
max_buffer_lines = 2000                # макс. строк в буфере чата; снизу режем старые, назад лента растёт до 4× лимита, чтобы не есть ни читаемое, ни свежее; за потолком End догружает хвост из базы (0 = 2000)
max_message_size = 50000               # макс. байт тела сообщения (0 = без лимита, разбивается на части)
input_expand_pct = 30                  # макс. высота поля ввода в % высоты терминала
newline_modifier = "shift"             # модификатор Enter для новой строки: shift, alt, ctrl

[ui.tab_bar]
enabled = true

[ui.mouse]
enabled = true
scroll_lines = 3
right_click_menu = true
url_open_cmd = []                      # пусто → xdg-open/open; ["firefox","--new-window","{url}"] — свой браузер

[ui.spelling]
enabled = false
lang = "en_US"
custom_dict = true                     # false → словарь только в памяти
check_commands = false

[ui.notifications]
enabled = true                         # false → никаких OSC 777-тостов (`/notify` переключает на ходу)
muc = "mentions"                       # "mentions" — только обращение, "all" — каждая реплика комнаты

[ui.status]
save_on_exit = true                    # сохранять статус при выходе, восстанавливать при запуске
default_show = "chat"                  # chat, away, dnd, xa
default_status = ""                    # текстовое сообщение статуса

[ui.mood]
save_on_exit = true                    # сохранять настроение при выходе, восстанавливать при запуске
default_mood = ""                      # имя настроения (happy, sad, …)
default_mood_text = ""                 # текст настроения (необязательно)

[control]
enabled = false
socket_path = "/home/user/.local/share/xmpp-tui/user@example.org/socket"   # нет ключа → $XDG_DATA_HOME/xmpp-tui/<jid>/socket

[secrets]
store = "auto"
builtin_master_command = ["secret-tool", "lookup", "xmpp-tui", "master"]

[[account]]
jid = "user@example.org"
password_command = ["secret-tool", "lookup", "xmpp", "user@example.org"]
resource = "laptop"
nick = "sss"

[account.network]
server = "im.example.org"            # без него — SRV по домену JID
port = 5222                          # с server — порт соединения; без него — fallback при неудачном SRV
tls = "required"                     # "opportunistic" == "required", "disabled" = plaintext
tls_pins = []                        # SHA-256 отпечатки для certificate pinning
tls_tofu = false                     # Trust On First Use (автоматический пининг)

[account.mam]
enabled = true
max_stanzas = 1000
since = "2020-01-01"
overlap_minutes = 30                 # запас к границе докачки
log_muc = false                      # комнатные сообщения в историю
min_messages = 0                     # минимум сообщений при дозагрузке (0 = одна пачка)

[account.openpgp]
enabled = false
auto_publish = false

[account.bookmarks]
autojoin = true                     # автоматически входить в комнаты с autojoin=true

[account.upload]
enabled = true                      # HTTP File Upload (XEP-0363)
service = "upload.example.org"      # JID upload-компонента
ibb_enabled = true                  # In-Band Bytestreams (XEP-0047), по умолчанию включены
ibb_block_size = 4096               # блок IBB (1-65535; 0 вернёт рекомендованные 4096)
ibb_max_size = 10485760             # макс. размер файла для IBB (10 MiB; 0 — без лимита)
```

Минимум, достаточный для запуска:

```toml
[[account]]
jid = "user@example.org"
password_command = ["secret-tool", "lookup", "xmpp", "user"]
```

---

## 9. Проверка примера

Полноту примера с 2026-12-09 проверяет тест `test_the_documented_example_config_is_complete`:
имена полей он вытаскивает прямо из serde (все секции под `deny_unknown_fields`, поэтому
`unknown field` перечисляет схему целиком) и сверяет с ключами блока выше. Новый ключ схемы,
не попавший в пример, роняет сборку — ровно как и число ключей, названное в README. До этого
пример считался «полным» два дня и молча не досчитывался `ui.roster_width` и
`control.socket_path`.

Пример выше прогнан реальным бинарём (`--config`). Единственная поправка на время
прогона — `password_command = ["printf", "hunter2"]` вместо `secret-tool`: без
неё `resolve_password` падает ещё до коннекта, а проверить `network` и `resource`
хочется.

```
$ timeout 8 env -u DBUS_SESSION_BUS_ADDRESS HOME=/tmp/xtui-dochk \
    XDG_STATE_HOME=/tmp/xtui-dochk/state \
    /tmp/xmpp-tui-target/debug/xmpp-tui --config /tmp/xtui-dochk/full2.toml
# $XDG_STATE_HOME/xmpp-tui/xmpp-tui.log:
2026-12-09T08:59:19.882484Z  INFO Loaded 1 account(s)
2026-12-09T08:59:19.883374Z  INFO History store opened
2026-12-09T08:59:19.884120Z  WARN D-Bus unavailable, fallback to builtin: D-Bus handshake failed: …
2026-12-09T08:59:19.896944Z  WARN Builtin store unavailable: password_command exited with exit status: 1
2026-12-09T08:59:19.896978Z  WARN No secret store available — passwords from password_command only
2026-12-09T08:59:19.896997Z  INFO Secret store opened (available=false)
2026-12-09T08:59:19.898440Z  INFO Connecting as user@example.org/laptop
2026-12-09T08:59:19.952142Z ERROR Failed to connect: Dns(NoRecordsFound(… query: Query {
     name: Name("im.example.org."), query_type: A …})). Retrying in 1s.
```

Две строки в конце — это и есть доказательство, что новые ключи живут:

* `Connecting as user@example.org/laptop` — `account.resource` доехал до JID
  соединения (до 2026-12-09 лог печатал `account.jid`, ресурс терялся);
* `query_type: A` для `im.example.org` — запрос шёл напрямую к `network.server`,
  без SRV-записи `_xmpp-client._tcp.example.org`. Домен JID при этом остался
  `example.org`: хост и домен больше не одно и то же.

Мёртвые секции ловятся на старте, как и обещано в §7:

```
$ xmpp-tui --config oldauth.toml     # [account.auth] sasl_mechanisms = ["plain"]
   0: Config parse error in "…/oldauth.toml": TOML parse error at line 5, column 10
        |
      5 | [account.auth]
        |          ^^^^
      unknown field `auth`, expected one of `jid`, `password_command`, `resource`,
     `nick`, `network`, `mam`, `openpgp`
```

### 9.1. Как проверялись журнал и уровень логирования (2026-12-09)

Append. Три запуска одним конфигом в один и тот же `$XDG_STATE_HOME`; до правки
второй и третий затирали предыдущие:

```
$ RUST_LOG=xmpp=debug xmpp-tui --config full2.toml   # сессия 1
$ xmpp-tui --config full2.toml                        # сессия 2
$ RUST_LOG='xmpp=nosuchlevel' xmpp-tui --config full2.toml --log-level warn   # сессия 3
# xmpp-tui.log — в файле 21 строка, все сессии на месте:
2026-12-09T09:11:43.938161Z  INFO === xmpp-tui 0.1.0 pid 143829 ===
2026-12-09T09:11:43.939331Z  INFO Loaded 1 account(s)
…
2026-12-09T09:11:44.169200Z  INFO === xmpp-tui 0.1.0 pid 143869 ===
```

Третья сессия дала только `WARN`/`ERROR`: переданный `--log-level warn` перебил
`RUST_LOG` — ровно тот приоритет, который заявлен в §1.

Уровень из окружения:

| Запуск | Строк в журнале |
|---|---|
| `RUST_LOG=error` | 1 (только `ERROR Failed to connect`) |
| `RUST_LOG=debug` | 51, из них 22 `DEBUG` |
| без ничего | 9 (`INFO` + `WARN`) |

Невалидное значение не роняет клиент и не молчит:

```
$ RUST_LOG='xmpp=[bad' xmpp-tui --config full2.toml
2026-12-09T09:12:01.741230Z  WARN invalid RUST_LOG="xmpp=[bad": error parsing level filter…
2026-12-09T09:12:01.741280Z  INFO === xmpp-tui 0.1.0 pid 144088 ===
```

---

## 10. Чинить или терпеть

Итог переписи 2026-12-09: **30** листов опции в схеме (`AccountConfig`+`UiConfig`+ …
без 4 секционных полей корня) — и **все 30 читаются**. Игнорируемых ключей не
осталось: двоих последних (`ui.mouse.url_open_cmd`, `ui.spelling.custom_dict`)
починили в тот же день. Листов стал на единицу больше за счёт
`account.mam.overlap_minutes` — его добавил дедуп истории (CLIENT.md §3.3), и он
читается с первого дня.

Пустой список игнора — не повод закрыть раздел: ещё вчера он был в пять раз
длиннее, 9 ключей из 32. Судьба каждого:

| Ключ | Что сделано |
|---|---|
| `account.network.server`, `account.network.port` | ✅ **реализованы** — `dns_config()`: `DnsConfig::NoSrv` при заданном хосте, `UseSrv` с собственным `fallback_port` при одном порте, иначе `srv_default_client()` |
| `account.network.tls` | ✅ **реализован** — `build_client()`: `Client::new_starttls` / `Client::new_plaintext` (отсюда фича `insecure-tcp` в `Cargo.toml`). `disabled` и `opportunistic` объявляют себя строкой в статус-буфере |
| `account.network.tls_pins` | ✅ **реализован** — `PinnedStartTlsConnector` / `PinnedCertVerifier` (`tls_pin.rs`). Если `tls_pins` непуст и `tls != disabled`, клиент использует кастомный `ServerConnector` с проверкой отпечатков после штатной цепочки доверия |
| `account.network.tls_tofu` | ✅ **реализован** — `TofuStartTlsConnector` / `TofuCertVerifier` (`tls_pin.rs`). Если `tls_tofu = true` и `tls_pins` пуст, клиент запоминает отпечаток в SQLite (`tls_pins`-таблица истории) при первом подключении и проверяет при последующих |
| `account.mam.log_muc` | ✅ **реализован** — `stores_in_history()` на обеих точках, где вообще проходит комнатный трафик (живой MUC и MAM-выгрузка); остальное пишется всегда, так что флаг решит ровно то, что обещает. На показ не влияет (с 2026-12-09 показ решает дедуп, `StoreOutcome`) |
| `account.auth.sasl_mechanisms` | ❌ **удалён из схемы** — клиентский фильтр механизмов невозможен без форка `tokio-xmpp` (§7) |
| `account.sm.enabled`, `account.sm.max_resume_time` | ❌ **удалены из схемы** — SM торгуется внутри `tokio-xmpp`, `max_resume_time` приходит от сервера |
| `ui.mouse.url_open_cmd` | ✅ **реализован** — отговорка «нужно протащить `App.ui` в свободную функцию» оказалась невменяемой: оба вызова `open_url` и так держат `app`. Функция теперь принимает argv (`url_open_args` — чистый разбор, покрыт тестами) и возвращает `Result`: ошибка запуска видна в чате, а не исчезает в `let _ =`. Пустое значение сохраняет прежнее поведение (`xdg-open`/`open`), так что дефолт не поменялся |
| `ui.spelling.custom_dict` | ✅ **реализован** — `SpellChecker::new` вместо туманного `Option<PathBuf>` (где `None` значило «путь по умолчанию», а не «выключено») принимает `CustomDict` из трёх вариантов: `Default` (XDG-файл), `Path` (явный путь, для тестов), `Off` — и `false` в конфиге наконец означает «файл не читается и не пишется», как и было обещано |

Удалённые секции — не «документатор струсил». Смысл `deny_unknown_fields` в том,
чтобы конфиг врал как можно раньше: просить `sasl_mechanisms = ["plain"]` теперь
нельзя, и вместо тишины пользователь получает `unknown field \`auth\`` на старте.

Статус **не читается** в этой таблице больше не встречается ни у одного ключа —
но придуман он был не для красоты: сердитый пользователь уже мог выставить
`tls = "disabled"`, получить шифрование и написать issue. Два выхода, оба честные:

1. **Реализовать** — что и сделано с шестью ключами из девяти.
2. **Удалить из схемы** — тогда unknown key ловится на старте, а не тишиной.
   Применяем, когда реализовать нельзя, а не когда лень.

Худший вариант — оставить как есть и помалкивать. Он и был худшим: `network.tls`
единственный из списка обещал **безопасность**, и конфиг с `tls = "disabled"`
проходил strict-валидацию, молча шифруя трафик как раньше.
