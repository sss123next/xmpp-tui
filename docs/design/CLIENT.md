# Клиент: архитектурная записка (v2 — коррекция по данным исследований)

Дата: 2026-12-02. Статус: **проект**, код не написан.
Рабочий документ.

> **Синхронизация с кодом — 2026-12-10.** Код написан и работает: 18 067 строк
> в 15 модулях, 516 тестов. Документ ниже остаётся проектным — он описывает
> *замысел*, и местами расходится с реализацией. Отклонения вынесены в блоки
> **«Реальность»**; исчерпывающий конфиг-API — в
> [`OPTIONS.md`](OPTIONS.md). Если блок «Реальность» противоречит тексту выше,
> верьте блоку и коду, не тексту выше.
>
> Честно о том, чего нет: OMEMO (XEP-0384) — ключевая инфраструктура в
> `src/omemo.rs` есть, вызовов из клиента нет; TUI-prompt мастер-пароля,
> `/secrets change-master-pass`, `/config`, vi-режим,
> `[history]`/`[keys]`/`[events]` — не реализованы. `/rawxml` из этого списка
> ушёл 2026-12-20: журнал входящих станций есть, вкладка `⚙`. `Ctrl+F` ушёл в
> тот же день — поиск по открытому буферу живёт с 2026-12-14 (`TUI_IMPROVEMENTS.md` §6),
> а список «чего нет» просто не успели перечитать. Мёртвых ключей конфига не
> осталось: последние два (`ui.mouse.url_open_cmd`, `ui.spelling.custom_dict`)
> научились читать 2026-12-09;
> мёртвые секции `auth`/`sm` из схемы вычеркнуты — просить их теперь ошибка
> старта (полная карта — в `OPTIONS.md`).

Версия 2 — переработана после загрузки:
- БЗ mcabber (18 сущностей: архитектура, сборка, команды, крипто, ростер, XEP…)
- Исследование IM-архитектур (IRC/XMPP/Matrix/Tox/Bitmessage)
- Негативный фидбэк сообщества по mcabber (8 категорий, sim-im KB)
- Негативный фидбэк по Poezio (12+ категорий)
- Архитектура WeeChat (hook-система, буферы, GUI)
- Код референсных TUI-клиентов: mcabber, weechat, irssi, poezio

---

## 1. Рамки

### Цели

1. **Конфиг** — декларативный, TOML, со схемой и строгой валидацией. Без бинарных
   плагинов и без exec-формата, как у mcabberrc.
2. **История** — SQLite с FTS5. MAM-backfill как штатный режим, не довесок.
3. **TUI** — удобный и простой, в духе mcabber (ростер слева, лог справа, `/say`),
   но без его архитектурных болезней (вывод из I/O-колбэков, stderr поверх
   альтернативного экрана, самописный редактор ввода).
4. **Миграция** — вынесенная подсистема, первый адаптер mcabber.
5. **Stream Management (XEP-0198)** — не опция, а базовая гарантия доставки.
6. **MAM (XEP-0313)** — обязательный протокол загрузки истории, без него клиент
   не рабочий (см. §5).
7. **SASL** — все распространённые механизмы (см. §3.2).
8. **Secret Storage** — двухуровневая система: D-Bus Secret Service (org.freedesktop.secrets)
   как приоритет, встроенный encrypted store с мастер-паролем как fallback.
   Никаких plaintext-паролей в конфиге (см. §4а).

### Сознательно отбрасывается

| Отказ | Экономия | Замена |
|---|---|---|
| Бинарные модули (C ABI `modules.c`, 445 строк) | ~1 PM | Управляющий сокет + встроенные хуки событий |
| Посимвольная совместимость `mcabberrc` | ~3–4 PM | Миграция конфигов таблицей + строгая схема |
| Формат `histo/` как хранение | ~1 PM | SQLite + экспорт |
| Формат `mcabber.state` | ~0.5 PM | Состояние в той же SQLite-базе |
| OTR (FFI) | ~0.5 PM | OMEMO → OpenPGP — OTR приоритетом не выше |
| Python (как в poezio) | — | Rust. GC-джиттер в рендере недопустим |
| Самописный редактор ввода (mcabber/irssi) | — | `tui-textarea` + vi-mode |

### Неизменные гауты

- Терминальный клиент, один процесс, один поток событий, RSS 15–25 МБ.
- XMPP — единственный транспорт.
- Ростер, MUC, carbons, chat states, receipts — без этого клиент нерабочий.

---

## 1а. Стек технологий

Подтверждён исследованиями экосистемы (декабрь 2026): Rust × Go × Python × C.

| Слой | Выбор | Почему |
|---|---|---|
| **UI** | `ratatui` v0.30 + `crossterm` v0.29 | Буферный дифф-рендер, `TestBackend` для золотых тестов. 16k★, 2100+ dependents (Netflix bpftop, OpenAI, Vercel). На 30–40% меньше памяти и на 15% меньше CPU, чем BubbleTea (Go). **Cursive** (4.7k★, retained-mode) отвергнут — его Elm-подход сложнее совместить с асинхронным XMPP-циклом. crossterm 0.29: NO_COLOR, pixel window_size, bracketed paste, synchronized updates, kitty keyboard protocol |
| **Runtime** | `tokio` multi-thread | Асинхронщина без GC-джиттера в рендере. В Go GC-паузы дают jitter в момент отрисовки. **Реальность — multi-thread, не current-thread:** цикл TUI крутит блокирующие `crossterm::event::poll/read` внутри async-цикла, и на одном потоке это останавливает весь XMPP I/O вместе с таймерами SM/ping (`src/main.rs`, flavor multi_thread) |
| **XMPP** | `tokio-xmpp` v6.0.0 + `xmpp-parsers` v0.23.0 | **Самая полная XMPP-библиотека в любом языке.** 60+ XEP-парсеров из коробки (MAM, SM, Carbons, OMEMO, PubSub, RSM…). Активный мейнтейнинг: 6.0.0 — июнь 2026, последний коммит 1 нед. назад (jid 0.12.4). Реальный клиент: **crabber** (v0.9.7, tokio-xmpp 6.0.0) — референсная имплементация. **libxmpp** (v0.3.1) рассмотрен и отвергнут: нет MAM, нет DIGEST-MD5/EXTERNAL/ANONYMOUS, одиночный мейнтейнер |
| **SASL** | `sasl` (транзитивно от tokio-xmpp) v0.5.2 | SCRAM-SHA-1, SCRAM-SHA-256, PLAIN, DIGEST-MD5, EXTERNAL, ANONYMOUS. Выбор механизма — автоматический по intersection (возможности сервера ∩ возможности клиента). **Реальность:** механизм выбирает tokio-xmpp, и клиент тут не при чём — список в `client/login.rs` зашит (SCRAM-SHA-256 → SCRAM-SHA-1 → PLAIN → ANONYMOUS), а «разрешённый набор» ему передаётся **от сервера** (`features.sasl_mechanisms`), так что фильтровать его нечем. Ключа `auth.sasl_mechanisms` в схеме конфига больше нет (§4, [`OPTIONS.md`](OPTIONS.md) §7) |
| **XML** | `minidom` v0.19.0 (из xmpp-rs) | DOM-модель, используемая xmpp-parsers. Замена на `xso` (derive-макросы FromXml/IntoXml) — в перспективе |
| **TLS** | `rustls` (**ring**) | Без FFI на OpenSSL, предсказуемая сборка. **Реальность — `ring`, не `aws_lc_rs`:** `aws-lc-sys` не собирается в нашем окружении (GCC 16.2 + `_FORTIFY_SOURCE` при `-O0`), фича `ring` включена в `Cargo.toml`, провайдер ставится в `main.rs`. Из фич транспорта там же `starttls`, `direct-tls` и `insecure-tcp` — последняя нужна ровно для `account.network.tls = "disabled"` (`Client::new_plaintext`), см. §4. ktls не используется |
| **Хранилище** | `rusqlite` (bundled) v0.34 + FTS5 | См. §5 |
| **Дата/время** | `time` v0.3 (`formatting`, `macros`, `parsing`) | Один профиль на запись и на чтение: границу MAM-докачки пишет и штамп XEP-0082 читает `Rfc3339` (`mam_start` → `parse_xep0082_stamp`). Фича `parsing` добавлена 2026-12-09 — до неё разбор был самодельный и признавал только пояс «Z», а законное `+03:00` терялось (§5). В БД лежат голые unix-`i64`, пояса в зависимостях нет (`chrono` не нужен) |
| **Крипто** | `pgp` v0.21 + `xmpp-parsers::openpgp` (XEP-0373) | **Реальность:** OpenPGP делает крейт `pgp` (`src/openpgp.rs`): генерация ключа, подпись исходящих (`OxManager::sign`) и проверка подписи входящих (`OxManager::verify`). **Шифрования и расшифровки нет**: XEP-0373 реализован ровно как «подпись тела сообщения», E2EE из него не следует. `xmpp-parsers::openpgp` занят в одной точке — публикации ключа (`publish_ox_key`, узел PEP `openpgp:0:public-keys:{fpr}`); входящие ключи и подписи разбираются `minidom` (`extract_pep_public_key`, `extract_ox_payload`). Чужой ключ клиент **не запрашивает** — берёт только из PEP-уведомления и кладёт в `ox_key_cache`; значит подпись входящего проверяется лишь тогда, когда собеседник успел ключ вывесить, иначе в журнал уходит `key not cached`, а в чате не меняется ничего. `legacy_omemo` не задействован: в `Cargo.toml` лежат `ed25519-dalek`/`curve25519-dalek`, в `src/omemo.rs` — 395 строк ключевой инфраструктуры **без единого вызова из клиента** (XEP-0384 фактически не работает) |
| **Ввод** | `tui-textarea-2` v0.14 + crossterm | **Реальность:** импорт `tui_textarea::TextArea` (lib-name форка), vi-режим **не включён** — ни одного вызова `set_vi_mode` |
| **Спелл-чекер** | `zspell` v0.5 (pure Rust, Hunspell-словари) | Альтернативы: `spellbook` (тоже pure Rust), `spellkit` (платформенный). Выбран `zspell` — активно мейнтейнится, без C-зависимостей, совместим с hunspell-en-us |
| **Журнал** | `tracing` → файл | В терминал писать запрещено (§7). **Реальность:** `tracing_subscriber::fmt` + `Mutex<File>`; `tracing-appender` из зависимостей удалён 2026-12-09 — он не использовался ни в одном модуле. Ротации по-прежнему нет |
| **Secret Service** | `zbus` v6 (D-Bus) + `aes-gcm` v0.10 + `argon2` v0.5 | См. §4а |

Фактические версии зафиксированы в `Cargo.lock`: ratatui 0.30.2, crossterm 0.29.0,
tokio 1.54.1, tokio-xmpp 6.0.0, xmpp-parsers 0.23.0, tui-textarea-2 0.14.0,
zbus 6.6.0, rusqlite 0.34.0, zspell 0.5.5, pgp 0.21.1, clap 4.6.10.

**Почему не Go + BubbleTea:**
- XMPP-библиотека Go (`mellium.im/xmpp`) уступает xmpp-rs по покрытию XEP (50+ против 60+). CVE-2024-46957 в mellium.
- BubbleTea — Elm-архитектура (всего 3 точки: Model/Update/View). Для XMPP-клиента с десятками типов событий это жёсткое ограничение.
- GC-паузы Go (1–5 мс при куче ~50 МБ) дают jitter в кадре 60 FPS. Rust держит стабильные 16 мс.

**Почему не Python:** Poezio доказывает: slixmpp баги, Python overhead на слабых машинах, OMEMO — альфа-плагин с багами, нет нормального асинхронного TUI.

**Почему не C:** mcabber (26k LOC) показывает: UAF, самописный ncurses, нет тестов. Rust даёт memory safety без GC.

---

## 2. Уроки из сообщества: что НЕ повторять

### mcabber — 8 категорий негативного фидбэка

| Проблема | Причина (по коду) | Решение |
|---|---|---|
| **Нет поиска по истории** | `histo/` — каталог файлов, SQLite отсутствует | FTS5 в `store.sqlite` — §5 |
| **Segfault на повреждённом логе** | `histolog.c` не проверяет формат и не восстанавливается | WAL + `busy_timeout` + единственный писатель |
| **Сложный текстовый конфиг** | `commands.c` исполняет rc как команды; silent-ошибки | TOML + strict-схема — §4. `config check` как подкоманды **нет**: `Cli` знает только `--config` и `--log-level`, роль проверки выполняет сам отказ старта |
| **Unicode-баги** | `utf8.c` (98 строк), курсор в эмодзи/CJK | `unicode-segmentation` + `unicode-width` — в `Cargo.lock` есть, но **как транзитивные** (ratatui/tui-textarea); напрямую в `src/` не используются, за корректность курсора отвечает `tui-textarea-2` |
| **Нет MAM / Stream Management** | Не реализованы | Обязательны — §3.1 |
| **Нет файлового трансфера / push / PEP** | Отсутствуют | Частично в roadmap, PEP для OMEMO — обязательно |
| **Одиночный мейнтейнер** | Нет тестов, нет CI | Тесты с золотыми кадрами + property-тесты |
| **CVE-2017-5589 и др.** | UAF в loudmouth, баги TLS, IPv6 | rustls + tokio + тестируемый стек |

### Poezio — ключевые уроки

| Проблема | Решение для нас |
|---|---|
| Python-overhead + slixmpp event-loop баги | Rust + tokio current-thread |
| OMEMO — отдельный альфа-плагин с багами | OMEMO в ядре, с нуля, без отдельного плагина |
| MUC: потеря соединения, silent fail | Stream Management + explicit reconnect + лог |
| Reconnect: gaps в истории | MAM-backfill при каждом подключении |
| UX: автоконнект без спроса | По умолчанию — авто, но отключаемо |

### WeeChat — что брать

| Компонент | Берём? | Адаптация |
|---|---|---|
| Hook-система (19 типов событий) | Да, но легче (5–8 типов: msg, iq, presence, timer, signal) | Через каналы tokio, не через linked-list |
| Буферы (t_gui_buffer) | Концептуально да, но не 57 полей | conversations + unread + scroll |
| Hotlist (unread per buffer) | Да | Прямая поддержка в модели |
| Плагины через .so | Нет | Управляющий сокет |
| Relay protocol | Позже | Если будет востребован |

---

## 3. Протокольное ядро

### 3.1 Обязательные XEP и RFC

| Протокол | Зачем | Статус в mcabber |
|---|---|---|
| **RFC 6120** (XMPP Core) | SASL, TLS, stanza, stream | Есть |
| **RFC 6121** (XMPP IM) | Ростер, присутствие, 1-на-1 | Есть |
| **XEP-0198** (Stream Management) | Гарантия доставки, ack, resume | **Нет — обязателен** |
| **XEP-0313** (MAM) | Серверная история, backfill | **Нет — обязателен** |
| **XEP-0280** (Carbons) | Сообщения со всех ресурсов | Есть (базово) |
| **XEP-0085** (Chat States) | Печатает / пауза | Есть |
| **XEP-0184** (Message Receipts) | Доставка | Есть (1-на-1) |
| **XEP-0359** (Stanza IDs) | Идентификация для MAM | Нет |
| **XEP-0384** (OMEMO) | E2EE | Нет |
| **XEP-0027** (OpenPGP) | Legacy E2EE | Есть |

**Порядок реализации:** Stream Management + MAM входят в M1 (см. §9), а не
откладываются. Без них `dedup`-ограничение схемы (§5) работает вхолостую,
а carbons дублируют сообщения.

> **Нумерация ссылок на MUC (2026-12-20).** Ссылки ведут в разделы актуальной
> редакции: тип исходящей комнатной станции и обязательное эхо автору — §7.4
> (Sending a Message to All Occupants), личное сообщение участнику — §7.5
> (Sending a Private Message), нагрузка `muc#user` с `role`/`affiliation` в
> presence — §7.2.2 (Presence Broadcast), конфликт ника — §7.2.8 (Nickname
> Conflict), смена темы — §8.1 (Modifying the Room Subject из Moderator Use
> Cases), право сервиса отбросить чат-состояние — §17.2 (Business Rules →
> Message, подпунктов у него нет). Номера, которыми репозиторий ссылался
> раньше, вели не туда: по первому из них в актуальной редакции лежит смена
> темы модератором, по третьему — выдача голоса, по пятому — бан участника.
> Проверяет нумерацию `test_the_muc_citations_point_at_real_sections`
> (`src/hygiene_tests.rs`): номер обязан быть в белом списке, где рядом лежит
> заголовок раздела, а список устаревших номеров подсказывает, где на самом
> деле напечатано процитированное утверждение; вторая ступень того же теста
> требует, чтобы вокруг ссылки стояло хотя бы одно слово темы раздела — номер,
> который существует, но стоит не там, где нужно, глазами выглядит правильно.
> Слепое место — голый номер: `§8.3` без имени спецификации проверка не видит
> (в одном файле их намешано несколько, и §8.3.2 здесь же — это RFC 6120),
> поэтому ссылка обязана называть XEP целиком.

> **Реальность (2026-12-09, `src/xmpp.rs`).** Подтверждения доставки (XEP-0184)
> отвечались автоматически, но станцию `<received/>` собирали `format!`-строкой
> с `@id` входящей станции и разбирали её же с `.expect()`. `@id` — данные
> собеседника, а не наши: `&` в идентификаторе (на проводе это `&amp;`, а у нас
> уже разэкранированная `&`) делал XML битым, и `expect` ронял XMPP-задачу —
> вместе с подтверждением умирал весь сеанс, включая таймеры SM и пинга.
> Кавычка обрывала атрибут: значение id портилось молча, а текст за ней имел
> шанс стать разметкой в станции, отправленной от нашего имени. Теперь элемент
> строит `receipt_element` через `minidom::Element::builder`: экранирует
> minidom, разбора нет вообще (`test_receipt_element_survives_an_ampersand_id`,
> `test_receipt_element_survives_a_hostile_id`). Правило на весь файл: исходящая
> станция, в которую попали чужие байты, собирается конструктором, а не
> интерполяцией строки.

> **Реальность (2026-12-09, `src/xmpp.rs`).** В комнате подтверждения
> доставки работали против себя. Исходящая станция просила `<request/>` и в
> `type='groupchat'`, а XEP-0184 §5.3 не рекомендует этого: ack приходит по
> одному от каждого участника, и реплика в комнате на N человек стоит N
> лишних станций. Автоответ был хуже — он не смотрел на тип станции и слал
> `<received/>` автору, то есть `room@conf/nick`, а станция на полный JID
> участника есть личное сообщение этому участнику (XEP-0045 §7.5). Чтение
> комнаты заводило приватную переписку со всеми, кто просит подтверждения, и
> отдельно со мной самим: комната возвращает мою же станцию с моим же
> `<request/>`. Даже «правильный» ответ на комнатный запрос выглядел бы
> иначе — XEP-0184 §7 требует слать его на голый JID комнаты, а не
> участнику. Теперь запрос живёт только в 1-на-1 (`body_message`), а решение
> об автоответе собрано в `should_answer_receipt`: прежняя проверка
> `has_receipt_request` жила внутри `async`-ветки, недоступной тестам
> (`test_a_room_stanza_does_not_ask_for_a_receipt`,
> `test_a_personal_stanza_still_asks_for_a_receipt`,
> `test_a_receipt_request_from_the_room_goes_unanswered`).

> **Реальность (2026-12-09, `src/tui.rs`).** Присутствие контакта — агрегат по
> его живым ресурсам, а не эхо последнего стэнза. Presence приходит с ресурсом
> (`contact@example.org/телефон`), строка ростера — одна на голый JID, и
> раньше она перерисовывалась состоянием приехавшей станции. Стоило телефону
> сказать `unavailable`, как контакт гас до `Offline`, хотя десктоп был в сети,
> и вспыхивал обратно только к следующему входящему стэнзу. Зеркальный дефект
> был приятнее на вид и противнее по сути: `show` умершего ресурса оставался на
> строке навсегда — «не беспокоить» с телефона, уехавшего в отпуск, висел на
> человеке, который печатает прямо сейчас. Теперь живые ресурсы контакта живут
> в `App::contact_resources`, `App::presence_of` снимает ушедший (голый
> `unavailable` снимает все — RFC 6121 §4.4 говорит «недоступен весь
> контакт»), а строку рисует самое настойчивое из оставшихся состояний. Порядок
> вариантов `RosterPresence` — `Offline < Online < Xa < Away < Dnd`: это
> «насколько надо беспокоиться», а не «насколько слабее статус», — живой `Dnd`
> обязан перетягивать `Online` другого девайса. Строка в Status-буфере при этом
> по-прежнему полный JID: ресурс там как раз интересен. Тесты
> `test_a_resource_going_offline_keeps_the_contact_online`,
> `test_the_busy_resource_owns_the_line_until_it_leaves`,
> `test_bare_unavailable_clears_every_resource`.

> **Реальность (2026-12-09, `src/tui.rs`).** Не всякий `presence` — это
> присутствие. Ветка «онлайн» разбирала станцию по `show`, не глядя на
> `@type`, и потому одинаково рада была и `available`, и отказу. `<presence
> from='room@conf' type='error'>` — отказ конфликта ника (XEP-0045 §7.2.8) —
> добавлял в ростер живую комнату `● meeting`, которая никуда не
> подключалась и уже не исчезала; `subscribe` возвращал из мёртвых
> контакт, ушедший час назад; а журнал заверял обоих «is available». Теперь
> доступность меняют только `available`, `unavailable` и отписка по подписке:
> про `error` в RFC 6121 есть только определение (§4.7.1: «an error has occurred
> regarding processing of a previously sent presence stanza») — это ответ на
> нашу станцию, а не сообщение о доступности контакту, менять по нему нечего.
> Ссылка на §4.4.2, жившая здесь с 2026-12-09, была неверной: §4.4.2 — «Server
> Processing of Subsequent **Outbound** Presence», правило про ошибки у RFC 3921,
> и в 6121 его прямо убрали (Interop Note к тому же §4.4.2). Отказ печатается в Status своим именем условия (`conflict:
> Nickname not allowed`): `presence_error_text` берёт его из `payloads`,
> поля для ошибки у `Presence` нет, а `StanzaError::try_from` падает на
> станции, где сервер добавил что-то не то, — ронять из-за этого приём
> событий нельзя. `probe`, `subscribe` и `subscribed` называются в той же
> строке своими именами (`presence_type_name`). Ответ на `subscribe` клиент
> не шлёт: управлением подписками он не занимается, и журнал — всё, что
> запрос обещает. Тесты
> `test_a_presence_error_does_not_make_the_room_a_contact`,
> `test_a_subscribe_request_does_not_claim_the_contact_is_online`.

### 3.5 Уточнения API tokio-xmpp 6.0.0 (по результатам реверс-инжиниринга echo_bot.rs и docs.rs)

**Client::new — не Result, конструктор без await:**
```rust
let mut client = Client::new(bare_jid, password);
// НЕТ `?`, НЕТ `.await`
```

**Event enum (ключевые поля):**
```rust
pub enum Event {
    Online {
        bound_jid: Jid,       // !!! поле называется bound_jid, не jid
        features: StreamFeatures,
        resumed: bool,
    },
    Disconnected(Error),
    Stanza(Stanza),           // Stanza — из xmpp-parsers, пока не deprecated
}
// Вспомогательные методы:
// event.is_online() → bool
// event.get_jid() → Option<&Jid>
// event.into_stanza() → Option<Stanza>  // потребляет event!
// event.as_stanza() → Option<&Stanza>   // по ссылке
```

**Stanza — без Clone, потребляется:**
```rust
// Правильно (потребляет Stanza):
if let Ok(msg) = Message::try_from(event.into_stanza().unwrap()) { ... }
// Или по ссылке:
if let Some(stanza) = event.as_stanza() {
    if let Ok(msg) = Message::try_from(stanza.clone()) { ... }  // clone есть!
}
```

**Message::bodies — HashMap<Lang, String>:**
```rust
// Ключ — Lang::default() или пустая строка
msg.bodies.get("")
msg.bodies.get(&Lang::default())
```

**ClientSender/ClientReceiver (две половины Client):**
```rust
// Client реализует Stream через StreamExt::next()
// send_stanza — единственный способ отправки (через Client)
// Отделить send от recv можно через Client.into_split()
let (sender, mut receiver) = client.into_split();
// sender: ClientSender — Clone, Send
// receiver: ClientReceiver — реализует Stream + recv()
```

**ServerConnector (для кастомного host:port):**
```rust
pub trait ServerConnector {
    type Conn: AsyncRead + AsyncWrite + Unpin + Send;
    type Error: Into<Box<dyn Error + Send + Sync>>;
    async fn connect(&self, jid: &BareJid, hostname: &str) -> Result<Self::Conn, Self::Error>;
}
// В M0 не используется — Client::new сам делает DNS/happy eyeballs/TLS
```

### 3.2 SASL — все распространённые механизмы

> **Реальность (2026-12-09).** Ни «реализуются через `tokio-sasl`», ни
> самописного слоя нет: аутентификацию целиком делает `tokio_xmpp::client::login::auth`
> поверх транзитивного `sasl` 0.5.2. Клиент список механизмов **не выбирает и
> не передаёт** — ключа `auth.sasl_mechanisms` в схеме конфига больше нет: он
> физически нечем не фильтруется, а делать вид перестали вместе с секцией
> (`unknown field \`auth\`` на старте, §4 и OPTIONS.md §7). Порядок зашит в
> `tokio-xmpp` 6.0.0 (`login.rs:35–41`) и
> выглядит так: `SCRAM-SHA-256` → `SCRAM-SHA-1` → `PLAIN` → `ANONYMOUS`,
> берётся первый, имя которого объявлено сервером. Отсюда:
>
> | Механизм из таблицы | Факт |
> |---|---|
> | `PLAIN`, `SCRAM-SHA-1`, `SCRAM-SHA-256` | ✅ доступны, приоритет выше |
> | `ANONYMOUS` | ✅ доступен — и это не «низкий приоритет для анонимных серверов», а **встроенный последний фолбэк**: сервер, который объявил только `ANONYMOUS`, будет успешно пройден анонимно вместо явной ошибки отказа. Отключить конфигом нельзя |
> | `DIGEST-MD5` | ❌ нет ни в `sasl` 0.5.2 (в крейте живут только PLAIN/ANONYMOUS/SCRAM), ни в `tokio-xmpp` |
> | `EXTERNAL` (client-cert SASL EXTERNAL) | ❌ нет: `ChannelBinding` в `tokio-xmpp` поминается, механизма такого не регистрируется. TLS client certs не поддерживаются |
> | Channel binding (`SCRAM-*-PLUS`) | ❌ не используется |
>
> Пункт «Negotiation flow» 2–4 (выбор наилучшего, fallback, диагноз) — это
> описание поведения `tokio-xmpp`, а не клиентского кода. Диагноз приходит как
> `Error::Auth(AuthError::Fail(condition))`, всплывает наружу через
> `XmppEvent::Error` (`src/xmpp.rs`) и печатается одной строкой
> `⚠ XMPP task failed: …` в статус-буфере (текст собирает `src/xmpp.rs`,
> в буфер кладёт `App::handle_xmpp_event`): причина не
> разбирается, `not-authorized` от `mechanisms-mismatch` пользователь
> различит только чтением текста, повторных попыток с другим механизмом нет.

Реализуются через `tokio-sasl` или самописный слой поверх `quick-xml`:

| Механизм | Приоритет | Статус |
|---|---|---|
| `PLAIN` | Высокий | Обязателен, самый распространённый |
| `SCRAM-SHA-1` | Высокий | Обязателен, безопаснее PLAIN |
| `SCRAM-SHA-256` | Средний | Предпочтителен где поддерживается сервером |
| `DIGEST-MD5` | Низкий | Легаси, но некоторые серверы только его |
| `EXTERNAL` | Средний | Для TLS-сертификатов (client-cert) |
| `ANONYMOUS` | Низкий | Для анонимных серверов |

**Negotiation flow:**
1. Получить список от сервера (`<mechanisms>` в `<stream:features>`)
2. Выбрать наилучший из пересечения (возможность+безопасность)
3. Попробовать; при неудаче — fallback к следующему
4. Если ни один не подошёл — ошибка с диагнозом

mcabber использует только PLAIN и DIGEST-MD5 (через loudmouth: `lm-sasl-api.c`,
без SCRAM). Наш клиент обязан поддерживать SCRAM — это современный стандарт.

### 3.3 MAM (XEP-0313) — детали реализации

**Когда запрашивать:** При каждом подключении, после Stream Resume (если
не удался) или при первой авторизации. Запрос `mam:query` с `start` = timestamp
последнего известного сообщения в БД.

```rust
// Структура MAM-запроса
struct MamQuery {
    node: Option<String>,        // для MUC
    start: Option<OffsetDateTime>, // с этой точки
    end: Option<OffsetDateTime>,
    limit: Option<u32>,
    after_id: Option<String>,    // XEP-0359 stanza-id для пагинации
}
```

**Архив — не менее 2 недель на сервере.** Это конфигурируется сервером,
клиент должен корректно обрабатывать неполный архив. Требовать `mam:prefs`
с `default="always"` или `"roster"`.

**MUC MAM (XEP-0313 §3.1.3):** В MUC-комнатах архив загружается через `muc#user`
с `start` при входе. Отдельный флаг `log_muc` в конфиге.

> **Реальность (2026-12-09, `src/xmpp.rs`):** запрос уходит при `Event::Online`
> и только если resume **не** случился (`!resumed`) — после resume неподтверждённое
> довыкладывает сам сервер, а повторный `get` удвоил бы выдачу. `start` считает
> `mam_start` (`src/xmpp.rs`): не голый `MAX(timestamp)` из БД, а с запасом
> на окно доставки — `MAX(timestamp) − mam.overlap_minutes` (по умолчанию 30
> минут). Раньше граница была «последние 24 часа»: всё, что пришло за более
> долгий offline, терялось молча, а станции, сохранённые в последнюю секунду
> перед обрывом, пропадали прямо на границе. Пустая база → окно
> `MAM_FIRST_RUN_WINDOW_SECS` (сутки): выгружать весь архив аккаунта при первом
> запуске не за чем. Граница зажимается в `[2010-01-01, now]` — `start` в
> будущем сервер читает как «ничего не надо», а выборок раньше 2010-го не
> бывает. Пол и потолок при этом не имеют права меняться местами: `clamp` на
> `min > max` окно пустым не считает, он panic'ится, а `now` — часы машины, и
> они вполне могут смотреть раньше 2010-го (сбитый RTC, контейнер без часов,
> VM, восстановленная из снапшота; `now_unix` на времени до эпохи отдаёт 0).
> Паника доставалась не вводу, а задаче соединения — ровно на `Event::Online`,
> где граница и считается. Теперь пол — `min(2010-01-01, now)`: на мёртвых
> часах окно отсчитывается от «сейчас» (отсчитывать больше не от чего),
> выборку ограничивает `mam.max_stanzas`, а повторы — дедупликация в
> `insert_with_ids` (`test_a_clock_behind_the_floor_still_gets_a_boundary`,
> `test_a_clock_stepped_backwards_still_bounds_the_window_by_now`).
> `mam.since` перебивает расчёт (неразобранная дата — warning и
> расчёт, а не отключённый MAM); значение уходит на провод как есть, а
> разбор — тот же `Rfc3339`, что и у расчётной границы: пояс обязателен, но
> годится и «Z», и `+03:00` (§5). Пагинация на проводе умела обоим курсорам
> (`XEP-0059`): `request_mam_for_jid` собирает и `<before>`, и `<after>`, а
> `MamEngine` по страницам ходит — назад по `<first>` (`SyncAll`) и вперёд по
> `<after>` внутри time-range сегментов (`Expand`/`FillGaps`,
> `test_mam_full_rsm_cycle_backward`). Не хватало ровно одного: продолжение
> просил только движок, а `<fin/>` без `complete='true'` на выгрузке, которую
> он не ведёт, давал пустой `MamResult`. Начальная выгрузка комнат при
> `Event::Online` идёт мимо движка — она и обрывалась на первой странице
> молча, так что короткий архив был неотличим от «столько и есть». С
> 2026-12-20 обрыв называется в Status
> (`test_a_truncated_archive_without_a_session_says_so`), а живой сессии
> движка он не дублирует
> (`test_a_paginating_session_reports_the_truncation_itself`). Не сделано:
> докачка начальной страницы сама по себе — на коннекте это риск вытащить
> весь архив комнаты, человек должен сказать это явно (`/mam history --all`).
> С 2026-12-09 само `<fin/>` (XEP-0313 §4) хотя бы находится: оно приезжает внутри
> `<iq type='result'/>`, а не сообщением — прежняя охота за ним в payloads
> входящих сообщений не срабатывала никогда. И `complete='true'` теперь
> единственный признак того, что страницы кончились: неполную выгрузку сервер
> вправе пометить и просто отсутствием атрибута, так что «атрибута нет»
> читается как «не закончено» (`mam_fin_status`,
> `test_mam_fin_without_the_complete_attribute_is_not_complete`). MUC MAM:
> комната получает архив общим запросом по bare-JID при `Event::Online`
> (`request_mam_for_jid` с `groupchat = true`), и `mam.log_muc` на сам запрос
> не влияет — он решает, писать ли ответы в историю (`stores_in_history`,
> `src/xep_0313.rs`); прежнее «и то если `mam.log_muc = true`» приписывало
> флагу чужое. ❌ Отдельного запроса архива комнаты при входе нет, `mam.prefs`
> (`default="always"`) не проверяется.
>
> **Что XEP-0313 осталось за бортом (сверка 2026-12-21).** Тесты на несделанное
> не пишутся — красный тест на отсутствующую фичу только притворяется багом,
> поэтому список закрыт словами, а грепом по `src/` он подтверждается целиком:
>
> - §3.6 **отмена запроса** — пунктом спецификации не оказывается, он был
>   выдуман этой же сверкой. В `research/xeps/xep-0313.xml` нет раздела о
>   прекращении уже запущенного запроса: ни `abort`, ни `cancel` в тексте не
>   встречается вовсе, а `<query xmlns='urn:xmpp:mam:2' queryid='f28'/>` —
>   обычный запрос без фильтров к pubsub-архиву (§3, пример перед
>   «Filtering results»), а не отмена. В XEP-0136 (предшественник) того же
>   нет; в исходниках Prosody `mod_mam.lua`/`mod_mam_muc.lua` `cancel` —
>   только тип ошибки (`st.error_reply(stanza, "cancel", …)`). Заполнять
>   нечего: станции отмены, которой поверил бы сервер, не существует. Остаток
>   проблемы честен и остаётся как есть — снятие сессии локальное, сервер
>   досылает страницу, которую клиент уже не ждёт; лечится это тем, что
>   досланное всё равно уходит в дедупликацию, а не в дубли ленты.
> - §3.2 **`queryid`** ставится в `<query/>` (им же `id` самого IQ, `mam-N`) и
>   читается из `fin@queryid`; не совпал — warning, но fin всё равно верим:
>   адресат ответа — `id` IQ (RFC 6120 §8.2.3), а §4 появления queryid в
>   `<fin/>` не требует (MUST только у `<result/>`, §5).
> - §4 **`<stable id/>`** игнорируется: идемпотентность выкладки держит на
>   `<stanza-id/>`, а не на идентификаторе самой выкладки.
> - §3.3 **extended-поля формы** (`before-id`, `after-id`, `ids`) не
>   формируются: пагинация ходит только RSM-курсором.
> - XEP-0059 **`flip-page`** не используется — направление задаётся вручную
>   (`before` у backward, `after` у forward).
> - **XEP-0441 preferences** (`<prefs/>`, `default='always'/'roster'/'never'`)
>   не читаются и не выставляются: `/mam` не скажет, архивируется ли этот
>   разговор, а `default='never'` не спасёт от пустой выгрузки без объяснения.
> - **XEP-0334 hints**: `<no-store xmlns='urn:xmpp:hints'/>` на входе теперь
>   читается (`crate::xep_0334`) и снимает запись в локальную историю на всех
>   четырёх путях — живое личное, живое комнатное, carbon-копия, выкладка
>   архива (подсказка доезжает внутри `<forwarded/>`, поэтому `Archived`
>   несёт `no_store`, а не надеется на внешний `<result/>`). На живых путях
>   станция показывается как показывалась — просьба была о хранении, не о
>   показе; на архивной — не показывается: без записи не остаётся ключа
>   дедупликации, а выкладка повторяется при каждом заходе. Четыре подсказки
>   не сливаются: `<no-permanent-store/>` — «можно, но не вечно». На выходе
>   `<no-store/>` не ставится: у клиента нет команды «это сообщение не
>   сохранять», а молча помечать им всё подряд — значит лишить себя истории.
>
> Покрыто же — проверяемо: байты запроса (§3.5, скрытый `FORM_TYPE` по XEP-0004,
> порядок `<max/>` и пустой `<before/>` по XEP-0059 §2.2–2.3), разбор `<fin/>`
> (§4), отказ сервера (§7, все 22 условия RFC 6120 §8.3.3 — и то, что
> `Iq::Error.payload` по RFC 6120 §8.3.1 есть приложенный запрос, а не
> `<error/>`), чем движок отвечает каждой странице (`src/mam_protocol_tests.rs`),
> как разбирается выкладка (`t_archived_*` в `src/xmpp/mod.rs`) и что с отказом
> делает приложение (`t_mam_error_*` в `src/mam_tests.rs`).

### 3.4 Stream Management (XEP-0198)

**Unacknowledged queue:** Буфер неотправленных/неподтверждённых станз (IQ,
Message, Presence). При обрыве — reconnect + resume SM; при успешном resume —
flush очереди; при неудаче — MAM-backfill.

**Состояние SM (на диск):** Сериализованный `<sm:a/>` с `h` (last handled) и
`previd` сохраняется в SQLite при закрытии/обрыве. После restart — попытка
resume, если `previd` валиден.

> **Реальность (2026-12-09):** SM держит `tokio-xmpp` — рукопожатие `<enable/>`
> и счётчики `h` живут в рамках сессии, для клиента виден только итог:
> `Event::Online { resumed: bool }`. **Resume через рестарт недостижим**:
> `SmState` и `resume_info()` объявлены `pub(super)` в
> `tokio-xmpp-6.0.0/src/stanzastream/stream_management.rs`, `previd` наружу не
> отдаётся физически. Поэтому пункт «`previd` сохраняется в SQLite» не
> реализован и в обозримом будущем нереализуем штатными средствами: `stream_state`
> пуста, `save_sm_state`/`load_sm_state`/`delete_sm_state` не вызываются (API и
> таблица оставлены как задел, покрыты тестами, отмечены doc-комментарием у
> `history::SmState`). **Оффлайн-окно закрывается MAM-докачкой** от последнего
> сохранённого сообщения (§3.3) — это осознанная замена, а не забытый долг.
> Что может вернуть resume: форк/PR в `tokio-xmpp` (отдать `ResumeInfo` наружу)
> либо собственный SM-слой поверх `xmpp-sasl` + `xmpp-core`. **Буфера
> неотправленных станз нет**: исходящие уходят `send_stanza` и забываются,
> `StanzaToken` из ответа игнорируется, `<failed/>` и `resend` клиент не видит
> вовсе (это внутренность `tokio-xmpp`), так что всё, что не было подтверждено
> на момент обрыва, теряется — ровно то, ради чего в этом разделе обещана
> очередь.

---

## 4. Конфиг

Принципы v1 валидны и реализованы: декларативный TOML, `deny_unknown_fields`
на всех секциях, пароль только ссылкой. Отпечаток схемы оказался другим — ниже
реальный, проверенный запуском бинаря. Полная карта ключей, значений по
умолчанию и признак «читается/игнорируется» — [`OPTIONS.md`](OPTIONS.md).

**Реальность против этого раздела:** полей `id`, `priority`, `priority_away`,
`password`, `pgp_passphrase` в схеме нет; вложенные секции аккаунта не
префиксуются именем аккаунта (`[account.auth]`, не `[account.priv.auth]`);
секций `[history]`, `[keys]`, `[events]` не существует — они роняют старт как
unknown field; `network.ping_interval` отсутствует (ping — XEP-0199, интервал
захардкожен); `ping_interval`/`roster_on_right`/`timestamps`/`status_in_buffer`/
`smart_scrolling`/`vi_mode`/`history_search`/`drag_roster`/`url_cmd`/`right_click`
— не опции конфига. Подсказок по Левенштейну нет: serde перечисляет допустимые
поля как есть.

```toml
# Рабочий минимум (проверен бинарём):
[[account]]
jid              = "user@example.org"
password_command = ["secret-tool", "lookup", "xmpp", "user@example.org"]
```

```toml
[[account]]
jid              = "user@example.org"
password_command = ["secret-tool", "lookup", "xmpp", "user@example.org"]
nick             = "sss"
resource         = "laptop"        # уходит в <bind/> вместе с JID соединения

[account.network]
server = null                      # null → SRV `_xmpp-client._tcp` домена JID; строка → DnsConfig::NoSrv
port   = null                      # с server — порт соединения; без — fallback при неудачном SRV; по умолчанию 5222
tls    = "required"                # required|opportunistic → new_starttls; disabled → new_plaintext (фича insecure-tcp)

[account.mam]
enabled = true                     # по умолчанию true
max_stanzas = 1000                 # RSM <set><max> на один backfill; 0 = без <set/>
since = "2020-01-01T00:00:00Z"     # переопределить расчётную границу; XEP-0082 date-time
                                   # с обязательным поясом — "Z" или "+03:00". Голая дата
                                   # "2020-01-01" не разбирается: warning и расчёт
overlap_minutes = 30               # докачать с (последнее сохранённое − 30 мин)
log_muc = false                    # писать ли комнатные сообщения в историю (показ не трогает)

[account.openpgp]                  # XEP-0373; в v1 этого раздела не было
enabled = false
auto_publish = false               # публиковать ключ через PEP при коннекте

[secrets]
store = "auto"                     # auto|dbus|builtin — см. §4а
builtin_master_command = ["secret-tool", "lookup", "xmpp-tui", "master"]

[control]
enabled = false                    # управляющий сокет, §8
socket_path = null                 # null → $XDG_DATA_HOME/xmpp-tui/socket
```

```toml
[ui]
theme        = "edge"              # edge|dark|light
roster_width = 26                  # применяется, зажимается в 10..=60
send_mood    = false               # XEP-0107 в исходящих

[ui.tab_bar]
enabled = true                     # показывается только при >1 буфера

[ui.mouse]
enabled          = true            # master switch
scroll_lines     = 3               # строк за одно событие колеса
right_click_menu = true            # контекстное меню
url_open_cmd     = []            # пусто → xdg-open/open; {url} — куда вставить адрес

[ui.spelling]
enabled        = false
lang           = "en_US"
custom_dict    = true              # false → словарь только в памяти (§7.7)
check_commands = false
```

Из mcabber-совместимого здесь сознательно нет `priority`/`priority_away`:
приоритеты presence клиент не выставляет (реализован дефолтный tokio-xmpp).

Полная карта со статусом каждого ключа — [`OPTIONS.md`](OPTIONS.md). Цифры
переписи на 2026-12-09: **30** листов опции (сверено со схемой: 40 полей в 11
структурах `src/config.rs` минус 10 секционных) — и **все 30 читаются**.
Игнорируемых не осталось: `ui.spelling.custom_dict` и `ui.mouse.url_open_cmd`
были последними, их починили 2026-12-09. Прежняя цифра «29 листов» к тому же
оказалась на лист меньше самой схемы.
Секций `[account.auth]` и `[account.sm]` в схеме больше нет: их невозможно
соблюсти средствами `tokio-xmpp`, а врать о них перестали — запрос такой секции
роняет старт как unknown field. Раньше перепись читала **32** ключа, из них 9–10
были декоративными, и один из них — `account.network.tls` — обещал безопасность.

---

## 4а. Хранение секретов (Secret Storage)

### Два уровня

mcabber хранит пароль в plaintext (`set password = ...`) или через shell eval
(`password_eval`). Ни того, ни другого здесь не будет.

| Уровень | Когда используется | Реализация |
|---|---|---|
| **D-Bus Secret Service** | Сеанс с работающим D-Bus (GNOME Keyring, KDE Wallet, KeePassXC на десктопе) | Через `zbus` — асинхронный вызов org.freedesktop.secrets |
| **Встроенный encrypted store** | Headless-сервер, WSL, tmux без D-Bus, или пользователь сознательно не хочет D-Bus | AES-256-GCM + Argon2id (master password) |

Выбор по умолчанию — `auto`: пробуем D-Bus, при неудаче fallback на builtin.
Принудительно — `store = "dbus"` или `store = "builtin"`.

### API

Замысел v1:

```rust
#[derive(Deserialize)]
enum SecretRef {
    /// `@dbus:<label>[:<account_id>]` — метка в D-Bus Secret Service
    Dbus { label: String, account: Option<String> },
    /// `@builtin:<key>` — ключ во встроенном encrypted store
    Builtin { key: String },
    /// Внешняя команда (argv) — legacy-путь для совместимости со скриптами
    Command(Vec<String>),
}

struct Secrets {
    dbus: Option<DbusSession>,          // пул к D-Bus (инициализируется при старте)
    builtin: Option<BuiltinStore>,      // расшифрован в памяти на сессию
}

impl Secrets {
    /// Достать секрет по ссылке
    async fn resolve(&self, secret_ref: &SecretRef) -> Result<Zeroizing<String>>;

    /// Сохранить секрет в builtin-хранилище (D-Bus управляется keychain'ом)
    async fn builtin_set(&mut self, key: &str, value: &str) -> Result<()>;

    /// Сменить мастер-пароль builtin-хранилища
    async fn change_master_pass(&mut self, old_pass: &str, new_pass: &str) -> Result<()>;
}
```

**Реальность (`src/secret.rs`, 807 строк).** `SecretRef` — не `Deserialize`, а
ручной `SecretRef::parse(&str)` (`@dbus:label[:account]`, `@builtin:key`, иначе
argv). Неизвестный `@`-префикс — ошибка; «похоже на `@dbus`» не подсказывается.
Фасад называется так же, но типы другие:

```rust
/// Исход открытия builtin-хранилища (с 2026-12-09).
pub enum BuiltinOpen { Ready(BuiltinStore), Uninitialized }

pub struct Secrets { dbus: Option<DbusStore>, builtin: Option<BuiltinStore> }

impl Secrets {
    pub async fn open(store_kind: &str, master_cmd: &[String]) -> Result<Self, Box<dyn Error>>;
    pub async fn open_at(store_kind: &str, master_cmd: &[String],
                         base_dir: Option<&Path>) -> Result<Self, Box<dyn Error>>;  // для тестов
    pub async fn resolve(&self, r: &SecretRef) -> Result<Option<SecretString>, Box<dyn Error>>;
    pub fn builtin_set(&mut self, key: &str, value: &str) -> Result<(), Box<dyn Error>>;
    pub fn is_any_available(&self) -> bool;
}
```

Отличия от замысла, каждая — факт, а не стиль:

| Замысел | Код |
|---|---|
| `Zeroizing<String>` | `SecretString` — собственный `struct SecretString(String)` с `Drop` → `zeroize()` и `Display = "***"` (`zeroize`-крейт используется как механизм, не как тип) |
| `resolve() -> Result<Zeroizing<String>>` | `Result<Option<SecretString>, _>`: `None` = секрет не найден, а не ошибка |
| `async fn builtin_set` | синхронный `builtin_set` (файловое хранилище, блокирующих вызовов нет) |
| `async fn change_master_pass` | **не реализовано**: ни метода, ни команды `/secrets change-master-pass`, ни TUI-prompt |
| `DbusSession` (пул) | `DbusStore { connection: zbus::Connection }` — одно сессионное соединение, `OpenSession` на каждый `retrieve` |

`open`/`resolve` стали `async` осознанно: раньше мост sync→async держался на
`tokio::task::block_in_place`, который паникует на current-thread runtime
(реальный краш на старте, `Location: src/secret.rs:208`). `block_in_place` из
кода удалён целиком; инвариант закреплён регрессионным
`#[tokio::test(flavor = "current_thread")] test_dbus_store_works_on_current_thread_runtime`.

### Конфигурация в TOML

Замысел v1 предполагал две секретные опции аккаунта (`password`,
`pgp_passphrase`) и `id` аккаунта. **Реализована одна обязательная —
`password_command`.** Плейсхолдер `@`-ссылкой работает, но поле называется иначе
и `pgp_passphrase` нет:

```toml
[secrets]
store = "auto"                     # auto | dbus | builtin
# Для builtin: команда, возвращающая мастер-пароль (argv, не shell).
# В ЗАМЫСЛЕ: если не задана — мастер-пароль запрашивается через TUI при старте.
# В КОДЕ: TUI-prompt не реализован, см. таблицу «Мастер-пароль» ниже. Без
# команды builtin-хранилище просто не создаётся (с 2026-12-09), а не шифруется
# забытым случайным паролем.
builtin_master_command = ["secret-tool", "lookup", "xmpp-tui", "master"]

[[account]]
jid = "user@example.org"
nick = "sss"

# Секреты — никогда plaintext. Синтаксис (одно поле, argv ИЛИ одна @-ссылка):
#   "@dbus:<label>[:<account>]" — D-Bus Secret Service
#   "@builtin:<key>"            — встроенное хранилище
#   ["secret-tool", ...]        — внешняя команда (argv)
password_command = ["@dbus:xmpp/priv@example.org"]
# pgp_passphrase = "@builtin:priv/pgp"   # ТАКОЙ ОПЦИИ НЕТ: OX-ключ в коде берётся
                                         # без пароля (src/openpgp.rs), passphrase
                                         # негде взять
```

**Валидация на старте (фактически):**
- `password_command` обязателен на уровне serde (`Vec<String>`, без default) —
  без него конфиг не парсится
- Один элемент, начинающийся с `@` → `SecretRef::parse`; неизвестный `@`-префикс
  → `Unknown secret reference prefix: @dubs`. **Подсказки по Левенштейну нет**
- Всё остальное → внешняя команда; пустой массив → `Password resolved to empty value`
  уже при разборе, не при валидации конфига
- Plaintext-пароль в конфиге невозможен структурно: поля `password` в схеме нет

### D-Bus Secret Service

Используется крейт `zbus` v6 (pure Rust, async, без libdbus). API
org.freedesktop.secrets — **фактическая последовательность** (`DbusStore::retrieve`):

1. **SearchItems** — по атрибутам `{"application": "xmpp-tui", "label": "<label>"}`,
   плюс `"account": "<account>"`, если он задан в ссылке. Возвращает
   `(unlocked[], locked[])` — берутся оба списка, пустой результат → `Ok(None)`
2. **OpenSession** — **только `algorithm = "plain"`**, входной аргумент `Variant("")`.
   `dh-ietf` не запрашивается и не резервируется: секреты идут по сессии открытым
   текстом, что для локального D-Bus допустимо, но от «шифрованного канала» из
   замысла это отличается
3. **GetSecret** (именно множественного числа — `GetSecrets`, на объект сессии) —
   раскрыть значение; байты декодируются в `String::from_utf8`
4. **CreateItem** — **не вызывается никогда** (в `src/secret.rs` ноль упоминаний).
   Клиент только читает: секрет нужно заранее положить через `secret-tool` или
   GUI keychain. Обещания «сохранить при первом запуске» в коде нет

Порядок «поиск до сессии» — не косметика: SearchItems не требует сессии, поэтому
отсутствие поддержки `plain` (теоретически) не мешает отличить «секрета нет» от
«секрет есть, но не открыть».

**Плюсы:**
- Секреты доступны через `secret-tool` и GUI keychain
- Пользователь управляет ими штатно (GNOME Control Center, KDE Wallet Manager)
- Резервное копирование — вместе с keychain'ом пользователя

**Обработка отсутствия D-Bus (фактически):**
- `$DBUS_SESSION_BUS_ADDRESS` не задан / сокет не отвечает → ошибка
  `zbus::Connection::session()`
- При `store = "auto"` — `tracing::warn!("D-Bus unavailable, fallback to builtin: {e}")`
  и переход на builtin
- При `store = "dbus"` — `Error: D-Bus store required but unavailable: {e}`.
  Диагностики в тексте ошибки нет — пользовательского «установите secrets.store =
  "builtin"» код не печатает, текст ниже был замыслом:
  ~~«D-Bus недоступен. Установите `secrets.store = "builtin"` или настройте
  D-Bus-сессию»~~

### Встроенный encrypted store (builtin)

**Файл:** `$XDG_DATA_HOME/xmpp-tui/secrets.enc`, иначе
`$HOME/.local/share/xmpp-tui/secrets.enc` (`secret::data_dir`). Файл появляется
**только при первой записи** (`builtin_set` → `flush`); один `open` файла не
создаёт.

Единственный вызов `builtin_set` вне тестов — подкоманда `xmpp-tui secret set
<ключ>` (`main.rs`, значение из stdin, хранилище из `[secrets]`). До 2026-12-10
её не существовало: `secrets.enc` было нечем создать, и вся связка
`store = "builtin"` + `@builtin:…` читалась, но не заполнялась.

**Пустой вывод — не секрет** (с 2026-12-10). `resolve_password_command`
возвращает `Ok(None)` и на пустом argv, и на нулевом коде возврата с пустым
stdout: «значения нет» — это одно состояние, а не два. До этого `secret-tool
lookup` на пустой записи отдавал клиенту пароль из ничего (старт проходил,
SASL видел пустую строку), а `builtin_master_command` с нулевым кодом и без
вывода шифровал `secrets.enc` ключом из пустой строки — файл выглядел
защищённым, и ровно то же самое делал `secret set`. Оба потребителя —
`Secrets::resolve` и `BuiltinStore::open_at` — получают теперь одно и то же
«значения нет» и отказывает каждый своим текстом: «Password resolved to empty
value» и «master_command returned empty password».

Формат — не `#[repr(C)]`, а последовательность байтов (`secret::open_at`/`flush`):

```
[8 bytes]  magic  b"XMPPTUI1"
[32 bytes] salt   (Argon2id)
[12 bytes] nonce  (AES-256-GCM)
[N bytes]  ciphertext = AES-256-GCM(serde_json(HashMap<String, String>))
```

**Ключ шифрования — фактические параметры** (`derive_key`, вызов
`Argon2::default()` без явных `Params`):

```
Argon2id(
    password = master_password,
    salt = store.salt,
    mem = 19 MiB,        # Params::DEFAULT_M_COST = 19 * 1024 KiB
    time = 2,            # Params::DEFAULT_T_COST
    parallelism = 1,     # Params::DEFAULT_P_COST
) → 32 bytes AES-256
```

Замысел v1 требовал `mem = 64 MiB, time = 3, parallelism = 4` (RFC 9106 /
OWASP). **В коде они не заданы** — подставлены дефолты крейта `argon2` 0.5.3:
это в ~3.4 раза дешевле по памяти и в 1.5 раза по итерациям. Алгоритм при этом
именно Argon2id (`Algorithm` в argon2 0.5.3 помечен `#[default]` на варианте
`Argon2id`), версия 0x13. Поднять параметры — правка на три строки, от неё
отказывается только то, что уже зашифрованные файлы останутся на старых
параметрах (salt/nonce при `flush` перегенерируются, а `Params` не хранятся).

**Поток (фактически):** `serde_json`-сериализация `HashMap<String, String>` →
encrypt AES-256-GCM → запись. **Не TOML**, как утверждал этот раздел: внутри
шифротекста JSON, и `key=value\n` тоже нет.

**Мастер-пароль — реальное поведение** (`BuiltinStore::open_at`):

| Сценарий | Замысел v1 | Что делает код |
|---|---|---|
| `builtin_master_command` задан | argv, stdout = пароль | ✅ так и есть: команда запускается, stdout тримится |
| Первый запуск, файла нет, команды нет | TUI-prompt + подтверждение | **TUI-prompt не реализован**, но и файл больше не создаётся: `BuiltinStore::open_at` возвращает `BuiltinOpen::Uninitialized`, `secrets.enc` на диске нет (с 2026-12-09) |
| Повторный запуск, файл есть, команды нет | TUI-prompt | Ошибка старта с подсказкой: `no master password for existing <путь>: set [secrets].builtin_master_command (argv, prints the password to stdout) or delete the file to start over` |
| Неверный мастер-пароль | диалог Retry / Reset | нет диалога: `Decryption failed (wrong master password?)` из AEAD-tag |

**Потеря данных первого запуска — закрыта 2026-12-09.** Прежний код на ветке
«файла нет, команды нет» генерировал 32 случайных байта, шифровал ими пустое
хранилище и тут же ронял `SecretString` в `Drop`: со второго запуска
`secrets.enc` не открывался уже никогда, а всё, что успело лечь в `@builtin:`
до настройки `builtin_master_command`, было безвозвратно. Из двух вариантов,
которые предлагал этот абзац, выбран первый — **генерацию случайного пароля
убрали**: `open_at` отдаёт `BuiltinOpen::{Ready, Uninitialized}`, на пустом
месте файла не появляется, а первый запуск честно требует
`builtin_master_command` (или D-Bus). Промпт из замысла не реализован —
он остаётся планом, и владение фактом «без команды builtin-хранилища нет» теперь
единственная защита пользователя. Закрыто тестами
`test_builtin_first_run_without_password_is_uninitialized` (в том числе
утверждением «файла нет»),
`test_builtin_existing_file_without_password_is_actionable` (текст ошибки не
обещает несуществующий промпт), `test_secrets_explicit_builtin_without_store_fails`
и `test_secrets_auto_never_leaves_orphan_store`.

**Явный `store = "builtin"` больше не подменяется ничем** (тот же день): отказать
в открытии builtin-хранилища при явно запрошенном `builtin` — фатальная ошибка
старта, ровно как это уже делалось для `store = "dbus"`. Раньше обе ветки
(`Uninitialized` и настоящая ошибка) глодали в `tracing::warn!` и клиент
продолжал работу с «password_command only», то есть конфигурация «обязательно
builtin» тихо не выполнялась. При `auto` поведение прежнее: сообщение в журнал и
внешние команды.

**Кэш:** мастер-пароль живёт в `SecretString` внутри `BuiltinStore` и затирается
в `Drop`. **Явного zeroize при `/disconnect` нет — команды `/disconnect` в
клиенте тоже нет** (`/quit` завершает процесс, и `Drop` делает своё дело).

**Содержимое (plaintext внутри ciphertext)** — JSON, ключи произвольные:

```json
{"xmpp/password": "hunter2", "priv/pgp": "correct horse battery staple"}
```

Тестовый пример из кода — `xmpp/password` (`src/main.rs`
`test_resolve_password_builtin_ref`), схемы `<account>/...` из замысла ничем не
закреплены: `@builtin:<key>` — произвольная строка.

**Ротация мастер-пароля:** `/secrets change-master-pass` — **не реализовано**
(ни команды, ни `Secrets::change_master_pass`). Пункт остаётся планом.

**Безопасность (фактическое состояние):**
- `zeroize` на все копии паролей в памяти — да, механизмом `zeroize` внутри
  `SecretString` (`master_password`, значения `SecretString`)
- `Drop` гарантирует затирание и при панике — да
- **Файл `secrets.enc` защищён правами `0600` (с 2026-12-09):** запись идёт
  через `write_private` (`src/secret.rs`) — `OpenOptions::mode(0o600)` при
  создании **плюс** `set_permissions` (fchmod по уже открытому дескриптору)
  следом. Второе не лишнее: `mode()` действует только при создании файла, а
  файл, созданный более ранней сборкой через `std::fs::write`
  (`0666 & ~umask` = `0644` при типичной `umask 0022`), иначе остался бы
  world-readable навечно. Поведение закреплено тестами
  `test_builtin_store_file_is_private` и
  `test_builtin_store_fixes_loose_permissions`. До этой правки утверждению
  «права `600`» не соответствовал ни один `set_permissions` в `src/` (grep по
  всему дереву давал 0 вхождений), и файл действительно читался всеми.
  Оговорка остаётся: на диске лежат только шифртекст с Argon2id-солью, но голый
  мастер-пароль из `builtin_master_command` обычно живёт рядом в keychain —
  тонкий файл всё равно стоит того, чтобы быть приватным
- **Нет** RAM-forensic resistance (это не HSM; для xmpp-клиента достаточно)

**Соседний факт (OX-ключ, §4а рядом по смыслу):** секретный ключ OpenPGP лежит
в `$XDG_CONFIG_HOME/xmpp-tui/openpgp/secret.key` **без пароля** — подпись идёт
`Password::empty()` (`OxManager::sign`), генерация тоже без passphrase.
`pgp_passphrase` из замысла прикладывает руку некуда, а «ключ под паролем» в
документации было бы враньём.

- **Права `0600` и здесь (с 2026-12-09).** Именно потому, что ключ не
  зашифрован, он не имел права быть world-readable: `generate_key` писал его
  обычным `std::fs::write` — `0666 & ~umask`, то есть `0644` при типичной
  `umask 0022` — и любой локальный пользователь читал идентичность владельца:
  подписывать от его имени и расшифровывать адресованное ему. Теперь запись
  идёт через тот же `secret::write_private`, а `load_keys` при открытии зовёт
  `secret::tighten_private` — ключ, созданный прежней сборкой, чинится при
  первом же старте, поскольку перезаписи больше не будет (`generate_key`
  вызывается ровно однажды). Тесты `test_the_secret_key_is_owner_only`,
  `test_an_old_loose_secret_key_is_tightened_on_open`. `public.key` намеренно
  не трогали: он открыт по определению.

### Миграция секретов из mcabber

Пароль из `mcabberrc`:
- Если `set password = "..."` — предупреждение, перенос в `@builtin:mcabber/<jid>/password`
- Если `password_eval` — разово выполнить (если безопасно), сохранить в builtin,
  иначе скопировать команду в `password_command` неприкосновенно

Это часть подсистемы миграции (§6).

---

## 5. Хранилище истории

Схема из v1 **остаётся без изменений** — она проверялась на корпусе mcabber
(34 МБ, 398k строк) и учитывает carbons/MAM. Единственное уточнение:

> Уточнение к этому абзацу (2026-12-09): «проверялась на корпусе» — снова про
> план, а не про факт. Корпус в `research/docs/` лежит, но ни один байт его
> через схему истории не проходил: миграции нет (§6), тестов на реальном
> `histo/` тоже нет. Ниже — проектная схема; что из неё живёт в `history.rs`,
> описано в блоке «Реальность» в конце раздела.

```sql
-- Поле для SM state
CREATE TABLE stream_state(
  account    TEXT PRIMARY KEY,
  previd     TEXT NOT NULL,
  h          INTEGER NOT NULL,
  acked_to   INTEGER NOT NULL DEFAULT 0,
  resumed    INTEGER NOT NULL DEFAULT 0,  -- bool
  updated_at INTEGER NOT NULL
);
```

`dedup` теперь работает не вхолостую — MAM-backfill и carbons сливаются в
одну запись. FTS5 — `/search` по всей истории.

**Реальность (`src/history.rs`, 1041 строка):**

```sql
-- реально создаётся в History::open_at (везде IF NOT EXISTS, схема идемпотентна)
PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;

CREATE TABLE messages(
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  jid_local TEXT NOT NULL, jid_remote TEXT NOT NULL,
  body TEXT NOT NULL,
  direction TEXT NOT NULL CHECK(direction IN ('in','out')),
  timestamp INTEGER NOT NULL,
  stanza_id TEXT, mam_id TEXT            -- заполняются; дедуп не по ним (см. ниже)
);
CREATE INDEX idx_messages_jid_remote ON messages(jid_remote, timestamp);

-- Ключ дедупликации: один message -> несколько идентификаторов.
CREATE TABLE message_ids(
  sid TEXT PRIMARY KEY,
  kind TEXT NOT NULL CHECK(kind IN ('origin','stanza','result')),
  message_id INTEGER NOT NULL);
CREATE INDEX idx_message_ids_message ON message_ids(message_id);

CREATE VIRTUAL TABLE messages_fts USING fts5(body, content=messages, content_rowid=id);
-- + триггеры messages_ai / messages_ad / messages_au

CREATE TABLE stream_state(               -- DDL совпадает с текстом выше
  account TEXT PRIMARY KEY, previd TEXT NOT NULL, h INTEGER NOT NULL,
  acked_to INTEGER NOT NULL DEFAULT 0, resumed INTEGER NOT NULL DEFAULT 0,
  updated_at INTEGER NOT NULL);          -- и по-прежнему пуста, §3.4
```

При первом открытии базы, написанной до дедупликации, прогоняется
`migrate_dedup`: схлопывает уже накопившиеся точные дубликаты (`jid_local` +
`jid_remote` + `direction` + `body` + `timestamp`, остаётся `MIN(id)`) и
переносит старые `stanza_id`/`mam_id` из колонок в `message_ids`. Правка
**разовая** — на это работает отметка версии схемы в `PRAGMA user_version`. Без
порога та же правка гонялась на каждом запуске и по базам, написанным уже после
дедупликации, где повторная выкладка отсекается ещё на входе в
`insert_with_ids`; единственный достижимый исход такой гонки — молча удалённый
законный повтор одного и того же текста в одну секунду (у строк без
идентификаторов ключа дедупликации нет, а «ок», отправленное дважды, это
нормальный диалог). Закрыто тестами `test_identical_repeats_survive_a_restart`
и `test_legacy_migration_runs_once_and_never_again`.

В `messages_fts MATCH` попадает не сырой текст из `/search`, а выражение,
собираемое `fts5_expression`: каждое слово — отдельная фраза в кавычках
(кавычка внутри удваивается), фразы объединяются И. Без этого FTS5 разбирал
пользовательский запрос как собственный синтаксис: `/search
https://example.org/a?b=1` падало с `no such column: https`, а `NOT`, висячее
`AND`, `example OR`, `-привет` или одиночная `"` — с `fts5: syntax error`;
пользователь видел в чате `⚠ Search error: …`. Запрос без слов (пустая строка,
одни пробелы) — пустой результат, а не ошибка и не «вся база». Закрыто
тестами `test_search_survives_fts5_syntax_characters` и
`test_search_empty_query_returns_nothing`.

Отказ замка отказывает только запросу, а не клиенту. История живёт в общем
`Arc<Mutex<History>>`: тем же замком пишутся входящие сообщения, им же
читается `last_timestamp` перед MAM-докачкой. Отравление мьютекса необратимо
и локально не предотвратимо, а ветка `Search` была единственным из четырёх
обращений к этому замку, кто звал `unwrap()`: любая паника, заставшая замок
занятым, делала каждое последующее `/search` паникой самой задачи XMPP, а с
задачей умирал и единственный держатель канала событий — TUI получал `None`
от `recv()` и выходил, приняв обрыв за штатный разрыв (`xmpp_task_gone`).
Сессия обрывалась посреди набора и без единой строки в буфере. Теперь ответ
`/search` целиком собирается в `search_history_lines`, и на отравленном замке
она отвечает в тот же search-буфер строкой
`⚠ Search error: history is unavailable (poisoned lock)` — той же формой, что
и при сорванном запросе, а клиент остаётся онлайн; остальные три обращения к
замку (`last_timestamp`, `room_message_is_new`, `store_message`) и раньше
разваливались тихо. Закрыто тестом
`test_a_poisoned_history_lock_answers_instead_of_killing_the_client`.

Дата строки приходит из станции, а не из часов клиента. `parse_xep0082_stamp`
разбирает XEP-0082 §3.2.1 как RFC 3339: пояс **обязателен** и допускается в
обеих формах стандарта — «Z» и числовом смещении (`+03:00`), дробные секунды —
любой длины. Тем же профилем граница backfill и пишется (`mam_start`), так что
формат на запись и на чтение теперь один. Прежний самодельный разбор признавал
только «Z» и отвечал `None` на `2020-01-01T03:00:00+03:00` — законную дату
`<delay/>` (XEP-0203) от транспорта с локальным поясом. А `timestamp = None`
означает «сообщение происходит сейчас» (`store_message`), поэтому такая станция
садилась в ленту и в `messages.timestamp` с часами клиента; то же касалось даты
архивной записи в `<forwarded>` (её берёт `extract_mam_forwarded`), а
`mam.since` с `+03:00` не перебивал расчётную границу, а уходил в warning.
RFC 3339 §5.6 разрешает любой один символ-разделитель между датой и временем,
так что `2020-01-01 00:00:00Z` принимается — зафиксировано тестом, чтобы
снисходительность не съехала молча. Штампа без пояса (`2020-01-01T00:00:00`) и
несуществующего пояса (`+99:00`) разбор по-прежнему не видит. Закрыто тестами
`test_a_stamp_with_a_numeric_zone_offset_is_a_stamp_too`,
`test_a_stamp_without_a_usable_zone_is_refused`,
`test_a_delayed_stanza_stamped_with_an_offset_keeps_its_time`.

Что из абзаца выше — правда, а что нет:

| Утверждение | Факт |
|---|---|
| FTS5-поиск по истории | ✅ `messages_fts` (external content) + триггеры, `History::search` |
| WAL, писатель не блокирует читателей | ✅ WAL + `synchronous=NORMAL` |
| Схема «без изменений против v1» | ⚠️ колонок `account`/`room`/`nick` нет: MUC и несколько аккаунтов в одной таблице неразличимы. Добавлено сверх v1 — таблица `message_ids` (см. схему выше). `mam.log_muc` читается и режет комнатные сообщения до вставки (`stores_in_history`), но фильтрует по типу станзы, а не по колонке: «сообщения этой комнаты» история всё ещё не умеет |
| «dedup сливает MAM-backfill и carbons в одну запись» | ✅ **с 2026-12-09.** Ключ — не колонка, а таблица `message_ids(sid, kind, message_id)`: станза приносит до трёх id (`@id`/`origin-id` = `origin`, `stanza-id` живой доставки = `stanza`, `result-id` обёртки `<result>` = `result`), `insert_with_ids` в одной транзакции ищет любой из них и при попадании не вставляет ничего (`Ok(None)`). `store_message` — единственная точка записи из `xmpp.rs`, она же решает, показывать ли строку в TUI (`StoreOutcome::Duplicate` → не показывать). Уже накопленные дубликаты убирает `migrate_dedup` — однажды, при первом открытии базы, написанной до дедупликации (отметка версии схемы в `PRAGMA user_version`). Разговоры ключуются голым JID (`bare_key`), так что `/search` и `recent` больше не размываются по ресурсам. Собственные `@id` выдаёт `next_message_id` в форме `xtui-<pid>-<n>`: счётчик стартует с нуля на каждый процесс, поэтому без pid два клиента на одном аккаунте выдавали бы один id и занимали один ключ — carbon-копия сообщения, ушедшего со второго устройства, исчезала бы как дубликат и из ленты, и из базы; pid и есть тот «один создатель id», которого требует XEP-0359 §5 |
| Хранилищный API истории целиком востребован клиентом | ⚠️ почти: `knows_id` с 2026-12-09 нужен живой комнатной ветке — `room_message_is_new` опознаёт по нему собственную реплику, возвращённую сервисом (XEP-0045 §7.4). `get_by_id`, `set_stanza_id`, `set_mam_id` не вызываются из `xmpp.rs`/`tui.rs` ни разу — они покрыты тестами модуля как хранилище, но клиент пишет идентификаторы в момент вставки (`store_message` → `insert_with_ids`) и больше о них не спрашивает: дописать id уже сохранённой строке физически нечем, второй копии той же станции с новым id не бывает (`insert_with_ids` её отбраковывает как дубликат). `count` — только тесты и отладка. Оставлены как API хранилища, вырезать раньше времени незачем |
| SM-state в БД | ⚠️ таблица и API (`save_sm_state`/`load_sm_state`/`delete_sm_state`/`stream_state`) есть и покрыты тестами, **вызовов из `xmpp.rs` по-прежнему ноль** — и быть не может: `tokio-xmpp 6` держит `SmState` и `resume_info()` как `pub(super)`, наружу отдаётся только `Event::Online { resumed }`, то есть `previd` физически недоступен клиенту. Оффлайн-окно закрывается не resume'ом, а MAM-докачкой от последнего сохранённого сообщения (`mam_start`, §3.3). Альтернативы на будущее — форк/PR в `tokio-xmpp` либо свой SM-слой поверх `xmpp-sasl` — не выбраны; API оставлен как задел и отмечен doc-комментарием у `SmState` |
| Путь к БД | `$XDG_CONFIG_HOME/xmpp-tui/history.db` — в **конфиг**-директории (`history::config_dir`), а не в data/state, как следовало бы из XDG |

---

## 6. Миграция — вынесенная подсистема

Без изменений против v1. Адаптер mcabber проверен на 34 МБ корпуса. Добавлена
оговорка: при импорте `password` из mcabberrc — предупреждение и удаление
из результата (копия не сохраняется).

> **Реальность (2026-12-09):** подсистемы миграции **нет ни в каком виде**.
> В `src/` 14 модулей и ни одного из них про миграции: `migrate`/`migration`/
> `mcabber`/`profanity` — 0 вхождений. Ни CLI-сабкоманды (`xmpp-tui migrate`
> отсутствует, `Cli` знает только `--config` и `--log-level`), ни библиотечного
> API. Формулировка «адаптер проверен на 34 МБ корпуса» описывает план
> прогона, а не факт: проверять было нечем. Корпус 34 МБ при этом существует
> как исследование (`research/docs/`), но в тесты не включён — пункт «Судьба
> 34 МБ корпуса» из §10 тоже не закрыт.

---

## 7. TUI: практики и архитектура

### 7.1 Модель: синтез mcabber + weechat + irssi

**Основной экран** — как в mcabber (и ирссии, и wee):

```
┌─────────────┬──────────────────────────────────┐
│  roster     │  chat log / conversation          │
│  ────────   │  ─────────────────────             │
│  ~ buddy1   │  [10:30] <friend> привет!         │
│  ○ buddy2   │  [10:31] <you> как дела?          │
│  ▣ room@    │  [10:32] *** friend вышел         │
│  ○ buddy3   │  → /                              │
│             │  ─────────────────────             │
│  [status]   │  input line                        │
└─────────────┴──────────────────────────────────┘
```

**Но** со следующими улучшениями против mcabber:

| Аспект | mcabber | Мы |
|---|---|---|
| **Ввод** | Самописный, однострочный | `tui-textarea` + vi-mode + мультилайн |
| **Completion** | `compl.c` (Tab, ограниченный) | fish-style + fuzzy (через `skim`) |
| **Unicode** | `utf8.c` — курсор ломается об эмодзи | `unicode-segmentation` + `unicode-width` |
| **Скролл** | Постраничный PgUp/PgDn | Плавный + мышь + smart-scroll |
| **Поиск** | Нет | `/search` + инкрементальный (как weechat `/history`) |
| **Уведомления** | `beep_on_message`, hotlist | Hotlist на ростере + OSC 777 + notify-rust |
| **Мышь** | `set use_mouse = 1` — только скролл, без click линков, roster, context menu | **Полная поддержка:** скролл, клик по JID/URL, клик по ростера для фокуса, правый клик / context menu, drag resize, колесо по буферам (см. §7.6) |
| **Горячая перезагрузка** | Нет | config watch + панель ошибок внутри UI |
| **log/status win** | Отдельное окошко внизу | Встроено в лог: `***`-строки |
| **Tab-бары** | Нет | Верхняя строка: список буферов с unread (как weechat) |

### 7.2 Система буферов (conversations)

Вдохновлено weechat, но без 57 полей в структуре:

```rust
struct Buffer {
    id: BufferId,
    kind: BufferKind,        // Chat, Muc, Groupchat, Roster, Status, Debug
    account: AccountId,
    jid: Jid,
    title: String,
    // Состояние
    unread: usize,
    hotlist_level: Hotlist,  // None, Highlight, Message, Low
    scroll_pos: ScrollPos,
    input: InputState,
    // История (LRU cache, 500 сообщений в памяти)
    messages: RingBuffer<Message>,
}
```

**Типы буферов:**
- **Chat** — 1-на-1 с контактом
- **Muc** — комната
- **Special**: Roster (список контактов / Root), Debug (`/rawxml`), Status (лог событий)

**Навигация:** `Alt+N / Alt+P` — следующий/предыдущий с unread (как mcabber
`ctrl-n/ctrl-p`, но по всем буферам, не только текущему).

**Реальность (`src/buffer.rs`, 553 строки):**

```rust
pub struct Buffer {
    pub id: usize,                 // не BufferId
    pub kind: BufferKind,          // Chat | Muc | Hotlist | Status | Debug | Search | Bookmarks
    pub jid: Option<String>,       // не Jid; account'а нет
    pub title: String,
    pub messages: Vec<String>,     // не RingBuffer<Message>: предотформатированные строки, но с потолком `MAX_BUFFER_LINES`
    pub unread: usize,
    pub scroll: usize,             // не ScrollPos; 0 = низ
}
```

- Полей `account` и `hotlist_level` нет; вместо hotlist — `unread: usize`
  (растёт, только когда пользователь отскролл от низа, сбрасывается при фокусе).
  С 2026-12-20 на этом счётчике держится и сам hotlist — вкладка
  `BufferKind::Hotlist`; отдельного уровня важности у неё нет: она показывает всё
  непрочитанное подряд, отсортировав по количеству.
  `input` в буфере нет — поле ввода одно на всё приложение (`App::input`).
- `messages` конечен с 2026-12-09: `Buffer::push` держит не больше
  `MAX_BUFFER_LINES` (2000) строк, режет голову и подтягивает `scroll` назад в
  границы. До этого `Vec` рос всё время жизни процесса: оживлённая комната или
  MAM-докачка за неделю утаскивали клиента в своп и дальше в OOM. Отрезанное от
  головы не пропало — строки лежат в SQLite-истории и достаются `/search`
  (результаты приходят в отдельный search-буфер). Обратно в свой буфер их не
  вернуть: `/history` с 2026-12-10 реализован (запрос MAM для текущего буфера),
  `History::recent` не зовёт никто — см. список нереализованных команд ниже. Тест
  `test_buffer_history_is_capped_and_scroll_stays_valid`.
- Счётчик непрочитанных считается **по окну**, а не по признаку «буфер не
  активен»: `Buffer::push` добавляет unread, когда `scroll > 0` (пришедшее
  снизу в окне не видно). Раньше это правило жило в `Buffer::push`, а всё
  приложение писало через `BufferManager::push_message`, который миную его
  делал `messages.push` — то есть «новых сообщений, пока листаешь историю»
  клиент не показывал никогда. Теперь `push_message` зовёт `push`, а
  `total_unread` не учитывает активный буфер (то, что перед глазами, в общий
  счётчик не идёт — это видно на самой вкладке). Тесты
  `test_push_message_marks_unread_while_scrolled_back`,
  `test_total_unread_excludes_the_active_buffer`.
- Окно, вернувшееся к новому концу, гасит unread. Счётчик определяется
  положением окна, и вторая половина правила — `scroll == 0` не имеет права
  носить непрочитанное — жила в одном месте: `focus` (активация гасит счётчик,
  потому что человек переключился посмотреть). Про прокрутку никто не помнил, и
  получалось обратное: человек отскролливает вниз к репликам, которые пришли,
  пока он листал историю, а вкладка всё ещё кричит «(5)» и зовёт через `Alt+N`
  в буфер, где он стоит и читает. Теперь окно за пределами самого `Buffer`
  ставит только `Buffer::set_scroll` — он и обнуляет счётчик на нулевом
  смещении; промежуточное положение ничего не гасит, снизу ещё остались
  невидимые строки. Тесты
  `test_scrolling_back_to_the_new_end_clears_the_unread_count`,
  `test_reaching_the_new_end_consumes_the_unread_lines`.
- Единица unread принадлежит **строке**, а не владельцу счётчика. У счётчика
  было два хозяина, и для комнаты, которую отскроллили и не вернули, срабатывали
  оба: `Buffer::push` считал строку как пришедшую ниже окна, а `push_message`
  добавлял ещё единицу как в неактивный буфер — вкладка показывала «2 новых» на
  одну реплику, а `total_unread` в строке состояния удваивал весь такой трафик.
  Теперь `push_message` прибавляет единицу только когда `push` не прибавил
  (`test_a_background_line_bumps_unread_exactly_once`).
- `/clear` с 2026-12-09 обнуляет и `unread`. Счётчик считается по строкам
  буфера, а сбрасывается только при фокусе — активный же буфер фокуса не теряет.
  Отскроллив историю и дождавшись реплики снизу, человек получал непрочитанные;
  `/clear` те строки убирал, а счётчик оставлял: вкладка звала в реплики, которых
  больше нет, и число продолжало расти (`test_slash_clear_resets_the_unread_counter_too`).
- Три поля — `messages`, `scroll`, `unread` — уходят вместе методом
  `Buffer::clear_lines` и только им. Пока каждую дверь подчищали отдельно,
  `/clear` сбрасывал всё, `/search` — строки с окном, а сокет — вообще ничего;
  `scroll` к тому же отмерен от конца, которого вот-вот не станет, и окно
  уезжало в пустоту. Тесты `test_second_search_result_replaces_the_previous_one`,
  `test_new_search_results_reset_the_scroll`.
- Окно видимых строк считается одной функцией `Buffer::visible_window` — ею
  пользуются и рендер `ui()`, и хит-тест мыши `message_at_point`. Две копии арифметики `len - scroll` означали бы клик не в
  то сообщение (`test_visible_window_agrees_with_lines_and_clamps`).
- `BufferKind::Debug` с 2026-12-20 — вкладка **журнала станций** (`⚙`).
  Заводится вместе с `BufferManager::new` и, как Status с Hotlist, не
  отдаётся на `/close`: «создать по команде» дало бы вкладку, которую нельзя
  закрыть, а `/close` её всё равно не отдаёт. `/rawxml [on|off]` включает
  перехват: воркер соединения сериализует каждую **входящую** станцию обратно
  в XML (`xso::PrintRawXml` — `tokio-xmpp` отдаёт уже разобранный `Stanza`,
  байт-в-байт с сокета здесь не бывает: транспорт снимает `xmlns` до парсера)
  и шлёт `XmppEvent::StanzaLogged`; TUI кладёт её одной строкой с `←` в
  `push_notice`, а не `push_message` — иначе поток станций забил бы счётчик
  непрочитанного и hotlist (`test_a_stanza_line_neither_counts_as_unread_nor_reaches_the_hotlist`).
  Исходящие станции не перехватываются: они уходят из двенадцати мест
  отправки, и обвязка досталась бы каждому. До этого дня тип был мёртвым:
  иконка `⚙` висела в таблице иконок и в skip-фильтре, а буфер не заводил
  никто. `BufferKind::Muc` с 2026-12-09 создаётся: `/join`,
  `RoomMessage` и `RoomPresence` идут через `BufferManager::get_or_create_muc`
  (`src/buffer.rs`), который заодно повышает уже существующий чат-буфер до
  `Muc` и намеренно не понижает обратно (`get_or_create`).
  Иконка `#` в tab bar наконец достижима (`tab_label`).
- `BufferKind::Hotlist` (до 2026-12-20 — `Roster`) — вкладка **списка
  непрочитанного**. Её строки не принадлежат буферу: их целиком пересобирает
  `BufferManager::refresh_hotlist` из `unread` остальных буферов — `unread > 0`,
  по убыванию счётчика, при равных в порядке таб-бара, чтобы список не
  переставлялся без причины. Собственного непрочитанного у неё нет никогда:
  список, который считает себя самого, позвал бы читать самого себя. Строки
  лежат в том же буфере, а не рисуются поверх, — иначе `wrap`, `scroll` и
  хит-тест мыши работали бы для неё отдельно от остальных (`tab_label`,
  `message_at_point`). Параллельно держится `hotlist_targets` — те же строки,
  но как `Buffer::id`: индекс вкладки живёт ровно до ближайшего `/close`,
  который сдвигает все правые (`test_hotlist_targets_survive_removing_a_tab_to_the_left`).
  Enter и левый клик по строке открывают названный разговор
  (`App::hotlist_target_at`); по строке-заглушке «непрочитанного нет» — никуда.
  Список пересобирается и перед каждым рендером (страховка: `set_scroll` и
  `clear_lines` меняют `unread` мимо менеджера), поэтому `refresh_hotlist`
  обязан быть идемпотентным — при совпадении головы он не трогает ни `scroll`
  списка, ни дописанные поверх строки вывода команд
  (`test_hotlist_refresh_keeps_the_scroll_of_an_unchanged_list`). Боковая
  панель контактов к этой вкладке отношения не имеет: её рисует `App::roster`.
- Состояние поиска Ctrl+F привязано к разговору, а живёт в `App` (четыре поля:
  `search_active`/`search_query`/`search_matches`/`search_match_pos`) — поэтому
  закрытие вкладки проходит через воронку `App::close_buffer`
  (`src/app/mod.rs`), а не через `BufferManager::remove` напрямую. `remove`
  передвигает `active` сам: закрыли видимый разговор — индекс указывает на
  соседа, закрыли последний — сжимается на него с конца. Без воронки `/close`,
  `/remove` и входящий `RosterRemove` (собеседник исчез из ростера) оставляли
  экран соседа с чужими индексами строк: подсветка на чужих сообщениях, счётчик
  «N/M» из несуществующих совпадений, `Enter` уводит к строке, которой в этом
  разговоре нет. Воронка гасит поиск **только** когда видимый разговор сменился,
  сравнивая `Buffer::id` до и после — индекс для сверки не годен: удаление
  вкладки слева сдвигает индексы, не трогая сам разговор (тот же мотив, что у
  `hotlist_targets` выше). Соседние вкладки гасить нельзя — человек ищет в
  открытом разговоре, а чужую вкладку могли закрыть ростер-пушем.
  Смена вкладки гасила поиск и раньше (`activate_buffer` зовёт `exit_search`);
  воронка закрыла ровно дыру в путях удаления. Тесты
  `test_closing_the_searched_buffer_ends_the_search`,
  `test_closing_another_buffer_keeps_the_search_alive`,
  `test_closing_a_tab_to_the_left_of_the_open_one_keeps_the_search`,
  `test_a_roster_push_closing_the_open_contact_ends_the_search`
  (`src/app_tests.rs`): второй и третий — контр-тесты, они обязаны оставаться
  зелёными, иначе фикс лечит симптом ценой сломанного UX.
- Тип `Search` используется: `/search` заводит/переиспользует search-буфер через
  `App::search_buffer_for`. Адрес буфера — псевдо-JID
  `search:<query>`, и он же ключ доставки: `XmppEvent::SearchResult` несёт
  `query` и попадает в буфер своего запроса. Там же живёт и правило «в буфере
  только последний ответ»: `search_buffer_for` зовёт `Buffer::clear_lines`,
  который уносит строки, `scroll` и `unread` одним вызовом — по одному `scroll`
  и `unread` без строк смысла нет, а чистить их в ветке `/search` означало
  терять правило для запросов из управляющего сокета.
- `Alt+N`/`Alt+P` вызывают `buffers.next(false)` / `prev(false)`, то есть
  цикл по **всем** буферам. Режим «только с unread» в API есть
  (`skip_read: bool`), клавишами не используется.
- Таб-бар **оконный** (с 2026-12-09): если строка из всех вкладок не влезает в
  терминал, `tab_window` показывает непрерывный отрезок `[first, last)`, в который
  активная вкладка входит всегда, свободные колонки добираются сначала вправо, затем
  влево, а обрезанные края помечаются `…`. Раньше вкладки просто обрезались по
  правому краю, и на узком терминале активный буфер не было видно (и кликнуть в него
  было нельзя). Заодно `tab_max_title` больше не сжимает заголовок в ноль: снизу он
  держит `TAB_MIN_TITLE` колонок, а остальное режет окно.

### 7.3 Render pipeline

```
Event → state update → mark dirty → tick (30-60 Гц) → render dirty only
```

I/O-колбэки кладут событие в mpsc-канал. Renderer — единственный читатель
состояния. Никаких «быстро напечатать строчку» из обработчика. Это главное
правило, нарушенное в mcabber (`hooks.c` → `scr_WriteInWindow` из любого места).

> **Реальность (2026-12-09, `src/tui.rs`).** Строкой в буфере становится не
> любая пришедшая станция: у входящего `<message/>` спрашивают, есть ли у него
> `<body/>`. Прежний `msg.bodies.get("").unwrap_or("")` читал **отсутствие**
> тела как **пустое** тело, и станция без текста рисовала реплику
> `[21:03] <alice@example.org> ` — время, автор, ни одного символа текста, — а
> `get_or_create_chat` попутно заводил вкладку разговора, в котором собеседник
> ничего не сказал. Чаще всего так приходит отказ на отправленное сообщение:
> `type='error'` означает «ошибка в обработке ранее посланной станции»
> (RFC 6121 §5.2.2), а отказ — станция того же рода с `<error/>` внутри, где
> исходного ребёнка возвращать не обязаны (RFC 6120 §8.3.2: «OPTIONAL to
> include sender XML here»), поэтому `<body/>` в нём и не бывает. Ссылка на
> «RFC 6120 §8.6», жившая здесь с 2026-12-09 (`fbd9ad5`), была выдуманной: в
> RFC 6120 раздел 8 кончается на §8.4 «Extended Content», а §8 в RFC 6121 —
> «Server Rules for Processing XML Stanzas», глубже §8.5.3.2.2 ничего нет.
> (причину клиент до 2026-12-20 не разбирал: поля для ошибки у `Message` нет,
> `<error/>` лежит в `payloads`, а читали его только у presence —
> `presence_error_text`. С 2026-12-20 читается и у сообщения:
> `message_error_text` выведен из того же `stanza_error_text`, что и
> presence-версия (форма `<error/>` одна на все виды станций, RFC 6120
> §8.3.2), отказ печатается в Status —
> `⚠ alice@example.com refused our message — service-unavailable: User has
> left` — и вкладку разговора не заводит (тест
> `test_a_message_error_is_named_and_starts_no_chat`). Тип проверять именно до
> тела: сервер вправе вернуть исходный `<body/>`, и наш собственный текст
> доехал бы до чата как чужое высказывание). Граница проведена по стандарту,
> а не по вкусу: `<body></body>` — законное пустое сообщение по XML, но с
> 2026-12-10 оно глотается тем же ранним выходом, что и станция без `<body/>`:
> три ветки (входящая, carbon, roommessage) проверяют длину тела. `store_message`
> это не касалось — он и до правки возвращал `Unknown` на пустое тело. Тесты
> `test_a_stanza_without_a_body_says_nothing` и `test_handle_message_empty_body`
> (последний теперь проверяет, что буфер не заводится). Тест
> `test_an_empty_body_is_still_a_message` удалён.
>
> ⚠ Проверка доступна ровно на этом месте: `XmppEvent::RoomMessage` и
> MAM-обёртка несут уже извлечённую строку и не различают «тела нет» и «тело
> пустое». На groupchat это почти ни на что не влияет — `chatstate` без тела
> гасится в `src/xmpp.rs` ещё до групповой ветки; а вот архивная станция без
> `<body/>` (смена темы комнаты, например — `<subject/>` внутри `<forwarded>`
> не разбирается нигде) и groupchat-отказ пустую строку в буфер комнаты всё ещё
> приносят. Чинится на уровне разбора станции, а не показа.

### 7.4 Команды — сохранение mcabber-стиля

38 команд mcabber → редуцированный, но совместимый набор. **Что остаётся:**

| Категория | Команды | Примечание |
|---|---|---|
| Ввод сообщения | `/say`, `/msay`, `/say_to` | Как в mcabber — это любят |
| Операции ростер/закладки | `/add`, `/del`, `/move`, `/rename`, `/group` | Пишут в БД, не в rc |
| MUC | `/room`, `/join`, `/part`, `/topic`, `/invite` | Полная мера |
| Конфиг | `/config set`, `/config get`, `/config explain`, `/config check` | Round-trip через `toml_edit` |
| Отладка | `/rawxml`, `/version`, `/info` | `/rawxml` — с 2026-12-20 и только входящие; `/version`, `/info` — нет |
| Остальное | `/quit`, `/disconnect`, `/connect`, `/clear`, `/help`, `/source` | `/source` → include-файл |

**Что удалено:** `/module`, `/bind` (→ файл keys.toml), `/source` в старом смысле,
`/set` (→ `/config set`), `/fifo` (→ управляющий сокет).

**Что добавлено:** `/search` (FTS5), `/history` (MAM-backfill), `/theme` (переключение),
`/toggle` (быстрое: `/toggle muc_log`).

**Реальность: 13 команд и 3 алиаса, не 38** (`src/tui.rs`, dispatch в
`handle_command`; алиасы `/q`, `/who`, `/h` разбираются теми же ветками, но в
справочник не носим; текст `/help` печатается из `COMMAND_HELP` — того же списка,
что подсказывает вызов без аргументов, и в нём самом `/help` нет: человек уже читает
его вывод; Tab-дополнение живёт своим списком `COMMANDS` в `src/completion.rs`, и их
сводит тест `test_every_documented_command_is_completable`):

| Команда | Статус |
|---|---|
| `/say <text>` | ✅ в текущий target; пустой ввод без слэша — то же самое. С 2026-12-09 в вкладке комнаты тело уезжает `type='groupchat'` (XEP-0045 §7.4, `conversation_is_a_room`) — до этого комната его не видела: станция была `type='chat'`, а писателем `groupchat` оставался один `/topic` |
| `/msg <jid> <text>` | ✅ станция уходит адресу как набрана (с ресурсом включительно), а `current_target` сохраняется каноническим голым JID: на цель смотрят и подсветка ростера (`RosterEntry::jid`), и `activate_buffer` (цель = ключ буфера) — под напечатанной строкой не совпадало ни то ни другое (`test_msg_targets_the_contact_and_sends_to_the_device`) |
| `/target <jid>` | ✅ буфер и цель — канонический голой JID (`canonical_bare_jid`): `/target Alice@Example.org` заводил вкладку, в которую не приезжало ни входящее (`from.to_bare()`), ни собственное эхо (`send_to_target`) — открытый чат выглядел мёртвым, а переписка шла во второй вкладке (`test_target_buffers_the_contact_under_its_canonical_jid`) |
| `/join <room> [nick]` | ✅ вход в MUC, буфер — `Muc` (`get_or_create_muc`). Ник разрешается цепочкой `resolve_muc_nick`: названный здесь → `[account] nick` (пустой = не задан) → `xmpp-tui`. Без аргумента-ника TUI шлёт `None`: `[account] nick` ему не виден, и ник придумывает соединение (`test_join_without_a_nick_defers_to_the_account`, `test_the_join_nick_prefers_the_command_then_the_config`). Строка отчёта зависит от ника честно: «→ Joining room» без ника и «→ Joining room as bob» с ним. Комната называется по парсеру, а не по строке человека: `Jid` приводит адрес к нижнему регистру, а события комнаты `xmpp.rs` выдаёт уже нормализованными (`from.to_bare()`), — `/join Room@Conf.Test` рисовал вкладку под чужим ключом, и первое же событие комнаты заводило вторую вкладку той же (`canonical_bare_jid`, `test_join_buffers_the_room_under_its_canonical_jid`) |
| `/leave <room>` | ✅; с 2026-12-09 чистит и `room_occupants` (`handle_command`) — раньше список участников переживал выход и всплывал при следующем входе; с 2026-12-09 ключ списка приведён к каноническому JID (`canonical_bare_jid`): `/leave ROOM@conf.test` чистит тот же список, что собрал `/join Room@Conf.Test` — по напечатанной строке запись не находилась, и список прошлой сессии комнаты снова выдавался за актуальный (`test_leave_clears_the_room_typed_in_another_case`) |
| `/topic <text>` | ✅ с 2026-12-09: уходит станция XEP-0045 §8.1 — `<message to='room' type='groupchat'><subject/></message>` (`room_topic_message`, `send_room_topic`). До этого команда не слала ничего: тема писалась в `Buffer::title` с префиксом ` 📋`, комната о ней не узнавала, а чужие смены темы терялись и в обратную сторону — `<subject/>` не разбирался нигде. Теперь `<subject/>` комнаты → `XmppEvent::RoomTopic` → строка `*** nick changed the topic to: …` в буфере комнаты; в заголовок тема не лезет, его режет `tab_max_title`. Вне комнаты — «Not a MUC room», без аргумента — usage (`test_cmd_topic_reaches_the_connection`, `test_cmd_topic_outside_a_room_refuses`, `test_cmd_topic_without_args_shows_usage`, `test_room_topic_event_lands_in_the_room_buffer`) |
| `/occupants`, `/who` | ✅ список комнаты с `@affiliation`, `role`, доступностью (`show`, XEP-0045 §7.7 — печатается словом протокола с 2026-12-20) и JID участника (`Occupant`, `src/app/mod.rs`); в 1-на-1 чате — «Not a MUC room», в комнате без presence — «No occupant info available» (обе ветки в `handle_command`; первая закрыта `test_cmd_occupants_in_private_chat_says_not_a_room` и `test_cmd_who_is_alias_of_occupants`) |
| `/search <query>` | ✅ FTS5 → search-буфер самого запроса (`search:<query>`); без аргумента — подсказка по использованию; кавычки, `NOT`, `OR`, дефис и URL в тексте запроса не ломают поиск (`fts5_expression`). Ответ целиком собирается в `search_history_lines`, и отказ (сорванный запрос, отравленный замок истории) — та же строка с `⚠` в том же буфере, а не паника задачи XMPP (`test_a_poisoned_history_lock_answers_instead_of_killing_the_client`) |
| `/history [jid]` | ✅ с 2026-12-10: MAM-запрос архива для адресата (текущий буфер, если JID не задан). Работает для комнаты (MUC MAM, IQ на комнату), 1-на-1 и привата участника (IQ на сервер с `<field var='with'>`, XEP-0313 §3.1.2). RSM-лимит — 50 станз; повторный запрос без JID использует `end` = `oldest_stamp` буфера (пагинация «ещё раньше»). При старте сессии запросы летят и на каждую уже присоединённую комнату. `end` форматируется как RFC 3339, а не Unix-секунды; `start` опускается при пагинации — иначе граница `now-24h` блокирует старые сообщения |
| `/theme <name>` | ✅ edge/dark/light, переключение на лету |
| `/mood [name] [text]` | ✅ XEP-0107 (отправка — только при `ui.send_mood = true`). Приём: `🎭{mood}` в строке ростера контакта плюс строка в Status-буфере при смене настроения. С 2026-12-09 `App::contact_moods` ключуется по голому JID — как и сам ростер: `mood` приходит с ресурсом, а под полным JID ростер не находил отметку никогда, и `🎭` в интерфейсе не появлялся ни при каком настроении собеседника (строка в Status-буфере при этом писалась честно, поэтому дефект был невидим). Тесты `test_contacts_mood_is_keyed_the_way_the_roster_looks_it_up`, `test_mood_shows_up_next_to_the_contact`. Там же, 2026-12-09, настроение и отпускает: `mood` приезжает внутри presence, а `unavailable` закрывает доступность — значит, и всё, что в ней висело. `contact_moods` пополнялся и никогда не пустел, поэтому `🎭happy` досиживало в ростере рядом с серым значком ушедшего контакта до следующего настроения, которого могло не случиться. Гаснет по агрегату доступности: живой девайс держит настроение, даже если телефон, приславший его, уже отвалился. Тесты `test_a_contact_going_offline_takes_its_mood_with_it`, `test_a_mood_outlives_the_device_that_announced_it` |
| `—` | **Ростер: группы (RFC 6121).** С 2026-12-10: на коннекте уходит IQ-get `jabber:iq:roster`, ответ и push-обновления парсятся и шлются как `XmppEvent::Roster { items }`. TUI дополняет `RosterEntry::groups` контакта; в строке ростера после ника печатается `[группа]`. Без группы — без тэга. Presence-построенные записи остаются, группы добавляются к ним при приходе IQ-ответа (обычно позже). Roster push с 2026-12-20 разбирается целиком: обычные записи идут тем же `XmppEvent::Roster`, а `subscription='remove'` (§2.1.6, §2.5.2) — отдельным `XmppEvent::RosterItemRemoved`, которое убирает контакт из ростера, не трогая буфер и SQLite-историю; раньше удаление с другого устройства превращалось в безымянную запись и контакт воскресал при следующем запуске (тесты `test_a_roster_push_reports_subscription_remove_as_a_removal`, `test_a_remote_roster_removal_forgets_the_contact_but_keeps_the_chat`). Там же, 2026-12-20, закрыты оба долга §2.1.6: `from` пуша сверяется с bare JID аккаунта и чужой пуш отклоняется без применения данных (`roster_push_authorized`), а принятый подтверждается пустым `<iq type='result'/>` с `id` пуша (`roster_push_ack`, тест `test_a_roster_push_is_answered_with_an_empty_result`) — раньше входящий `Iq::Set` из ростера гасился молча, что сервер читает как недоставленную станцию. Тем же днём закрыта и общая дыра того же рода: входящий `iq type='set'`, который мы разобрать не можем (заявка IBB, SI, что угодно), получает `cancel`/`service-unavailable` (`iq_service_unavailable`, тест `test_an_unhandled_iq_set_is_refused_not_ignored`) вместо тишины, которую отправитель читает как оборванное соединение; RFC 6120 §8.2.3 п. 3 обязывает отвечать на каждый `get`/`set`, §8.3.1 п. 1 делает это MUST именно для IQ, а §8.3.3.19 даёт условие и тип `cancel`. Тот же отказ уезжает и на чужой roster push — §2.1.6 разрешает промолчать, но два разных поведения для «не приняли» только запутывает. Не сделано: roster versioning (§2.6 / XEP-0237) |
| `/clear`, `/help` (`/h`), `/quit` (`/q`) | ✅ |

> **Реальность (2026-12-09, `src/tui.rs`, `src/xmpp.rs`).** Адрес проверяется
> там, где клиент **обещает** действие, а не там, где он его отправляет. Три
> команды обещали раньше, чем проверяли:
>
> - `/target https://example.org/docs` создавал буфер, молча делал ссылку
>   адресатом и печатал `→ Target set to …`. Проверка жила только в
>   `send_to_target`, то есть отказывало следующее сообщение — уже с мусорным
>   `current_target`. Тот же класс, что закрыт для меню мыши (§6), но по
>   клавиатуре он оставался открыт.
> - `/join @conf.example` (потерянный nodepart) печатал `→ Joining …` и
>   открывал вкладку комнаты, к которой никогда не подключались: `xmpp.rs`
>   собирал `room/nick`, не мог его разобрать и **молча** не делал ничего.
> - `/leave room@conf@other` — то же: `→ Leaving` при несделанном выходе.
>
> Теперь `jid_rejection` (та же проверка, что `is_addressable`, но с причиной от
> парсера) стоит в `handle_command` перед любым обещанием, отказ печатается с
> текстом причины, а `xmpp.rs` больше не глотает `JoinRoom`/`LeaveRoom` — шлёт
> `XmppEvent::Error`, который попадает в статус-буфер (важно и для управляющего
> сокета: `control.rs` адрес не валидирует вовсе). Заодно членство в комнате
> пишется в `joined_rooms` только после успешной отправки presence: вставленное
> до отправки, оно переживало неудачу и маршрутизатор ждал groupchat-трафик в
> комнату, куда не вошёл. Тесты `test_cmd_target_refuses_a_non_jid`,
> `test_cmd_join_refuses_a_room_that_is_not_a_jid`,
> `test_cmd_leave_refuses_a_non_jid_room`.
>
> С 2026-12-09 проверка и ключ — одна функция: `canonical_bare_jid` отдаёт и
> причину отказа, и адрес, которым обязана называться вкладка. `Jid` приводит
> узел и домен к нижнему регистру, а события `xmpp.rs` выдаёт уже
> `from.to_bare()`, — `/target Alice@Example.org` рисовал вкладку, которая
> выглядела мёртвой: ни входящие, ни собственное эхо в неё не приезжали,
> переписка жила во второй. Граница остаётся у мыши: клик и «Reply» берут
> адрес из-под курсора, а это `from` станции — вместе с ресурсом;
> `send_to_target`, `on_typed` и `check_composing_timer` разбирают цель сами,
> так что на доставку это не влияет, а буфер не переключается — кроме клика по
> ростеру: там сам контакт и есть намерение открыть переписку, и он идёт дорогой
> `/target` (`get_or_create_chat` + `activate_buffer`, §7.6).
>
> Что парсер JID (`jid` 0.12) действительно отвергает, а что нет — полезно
> знать: `resourceprep` пропускает пробел и `/` внутри ресурса (`nick with
> spaces` разбирается), зато падают пустой nodepart (`@conf.example`), второй
> `@`, домен с пробелом и URL целиком (`https://…` не проходит idna).
> Проверять на глаз «похоже ли на JID» нельзя — только `Jid::from_str`.
>
> Команды жили тремя списками, которые ничего не проверяли друг друга: ветки
> `handle_command`, литералы внутри `/help` и `COMMANDS` для Tab. Следствие
> видно было в терминале: `/say`, `/target`, `/join`, `/leave` и `/theme` стоят
> с guard'ом `!args.is_empty()`, и вызов без аргумента проваливался в ветку `_`,
> которая печатала «Unknown: /theme. Try /help» о команде, которую диспетчер
> знает. Подсказка «Usage:» при этом существовала — но только у `/search` и
> `/topic`, то есть ровно там, где автор отдельной ветки о ней вспомнил. Теперь
> справка и подсказка читают `COMMAND_HELP`: `/help` печатает её строки, а `_`
> отличает неполный вызов известной команды от неизвестной. Тесты
> `test_bare_command_shows_usage_not_unknown`,
> `test_documented_commands_are_dispatched` (описанная команда не обязана
> отвечать «Unknown») и `test_every_documented_command_is_completable`
> (справочник и Tab-дополнение не расходятся, как уже расходились из-за
> `/occupants`).
>
> Пустое тело — не сообщение. Enter, `/say` и `/msg` сходятся в
> `send_to_target`, и guard'а там не было: несколько пробелов уезжали в сеть
> настоящим `<body>`, в буфере рисовался пустой `<me>` — клиент подтверждал
> отправку, которой собеседник не увидел, — а `/msg alice@example.org   `
> с пустым телом ещё и переключал `current_target`: следующая строка уходила
> уже не тому контакту. Пустая строка проходила и в историю ввода, а
> `push_history` при переполнении снимает голову 50-элементного окна, —
> несколько Enter'ов подряд вытесняли настоящие записи. Теперь отказ
> печатается там же, где и обещание (`⚠ Not sent to '…': empty message`), а
> `submit_input` не кладёт пустой ввод ни в историю, ни в диспетчер: Enter по
> пустой вводной зоне просто очищает её — предупреждать о каждом случайном
> Enter было бы шумом. Тесты
> `test_a_body_of_only_spaces_never_leaves_the_client`,
> `test_a_blank_body_does_not_move_the_target`,
> `test_blank_input_is_not_a_history_entry`.

> **Реальность (2026-12-09, `src/tui.rs`, `src/xmpp.rs`).** Разговор в комнате
> не доходил до комнаты. `send_message` собирала станцию через `Message::new`,
> а это `type='chat'` — тогда как XEP-0045 §7.4 требует
> `<message to='room@conf' type='groupchat'>`. Тело с `type='chat'`,
> приехавшее на голый JID комнаты, — личное сообщение самой комнате: участника
> с пустым ресурсом там нет, и сервис отвечает `service-unavailable` либо молча
> станцию теряет. Человек при этом свою реплику видел: локальное эхо
> `send_to_target` пишет строку в буфер до отправки, и запись в логе выглядела
> как доставленная. Писателем `groupchat` в крейте до этой правки оставался
> только `/topic` (`room_topic_message`).
>
> Тип станции следует за разговором: `conversation_is_a_room` — это буфер
> адресата вида `BufferKind::Muc` **и** голый адрес; у `room@conf/nick` тип
> остаётся `chat`, потому что это личное слово участнику (XEP-0045 §7.5), а не реплика в
> комнату. Решение живёт в TUI, поскольку это факт про вкладку человека:
> `joined_rooms` соединения знает лишь то, куда нас пустили, а управляющий
> сокет буферов не видит вовсе и потому говорит исключительно личное
> (`parse_command` — `groupchat: false`). Сборка станции вынесена в чистую
> `body_message` — по образцу `room_topic_message`, чтобы тип, адрес и
> `<body/>` проверялись без соединения. Тесты
> `test_a_body_typed_in_a_room_tab_leaves_as_groupchat`,
> `test_a_private_word_to_an_occupant_stays_a_chat_stanza`,
> `test_a_body_stanza_for_a_room_is_a_groupchat_stanza`,
> `test_a_body_stanza_for_a_contact_is_a_chat_stanza`.
>
> Цена правки — собственное эхо: groupchat возвращается сервисом с ником
> автора, `RoomMessage` несёт `nick`, но не несёт `@id` станции, а локальная
> копия помечена `<me>`, — своя реплика была бы видна дважды. До правки второе
> сообщение было единственное — недоставленное. **Закрыто следующим же
> пакетом — и держится на pid из `@id` (`next_message_id`):** живая комнатная
> ветка спрашивает вердикт дедупа до записи в историю (`room_message_is_new`
> → `history.knows_id`), и станция с id, выданным при отправке, — это моя же реплика, её уже нарисовало локальное эхо
> (XEP-0045 §7.4 требует возвращать станцию отправителю). Порядок «сначала
> вердикт, потом запись» принципиален: запись сама регистрирует id станции.
> Работает и при `log_muc = false` — исходящее сообщение пишется всегда, флаг
> режет только чужие комнатные строки. Чужая реплика ни при чём: её id в нашей
> базе не бывает, а станция без id ни с чем не сопоставима. Тесты
> `test_the_rooms_own_replica_is_not_shown_twice`,
> `test_a_foreign_room_message_is_still_shown`,
> `test_the_show_verdict_precedes_the_history_write`.
>
> **Личное слово участнику — своя вкладка (2026-12-10, `src/tui.rs`, по
> решению пользователя).** Выше XEP-0045 §7.5 разобран со стороны отправки; на
> приёме он был слеп. Станция `chat`, приехавшая с `room@conf/nick`,
> ключевалась голым адресом и ложилась в общий transcript комнаты — её видел
> всякий, кто открыл
> эту вкладку, хотя по сети она шла одному человеку. Обратная дорога была хуже:
> вкладка оставалась комнатной, `conversation_is_a_room` отвечал `groupchat`, и
> ответ на личное сообщение публиковался всей комнате.
>
> Ключ разговора собран в `conversation_key`: ресурс сохраняется только тогда,
> когда голый адрес уже известен как буфер `Muc`. Ресурс обычного контакта —
> чужое устройство, и `alice/телефон` с `alice/ноутбуком` обязаны оставаться
> одной вкладкой, иначе история того же разговора легла бы под второй ключ.
> Одна функция обслуживает три дороги — приём (`XmppEvent::Message`),
> собственную копию (`XmppEvent::OwnMessage`: carbon `<sent/>` и MAM-выгрузка,
> у привата `peer` там `to`, то есть адрес с ником) и локальное эхо
> `send_to_target`; иначе эхо ответа рисовалось бы в комнате, а сам ответ — в
> привате. История от расщепления не разъехалась: `store_message` нормализует
> ключ через `bare_key` сам, поэтому `/search` находит приват среди записей
> комнаты. Заголовок вкладки — полный JID, и это единственный ключ вкладки, где
> у JID есть ресурс: `/target` по-прежнему канонизирует адрес, так что nick
> вручную не назвать, а `/msg room@conf/nick` не переключает вкладку:
> `current_target` остаётся голой комнатой — тип станции при этом правильный
> (`chat`), поскольку `conversation_is_a_room` видит ресурс. Тесты
> `test_a_private_message_from_an_occupant_gets_its_own_buffer`,
> `test_the_echo_of_a_private_reply_stays_out_of_the_room`,
> `test_a_carbon_of_a_private_reply_lands_in_the_private_buffer` и
> `test_a_contacts_resource_still_shares_one_conversation` — последний страхует
> от обратного: ресурс контакта не должен плодить вкладки.

Из таблицы замысла **не реализовано ничего** из остального: `/msay`, `/say_to`,
`/add`, `/del`, `/move`, `/rename`, `/group`, `/room`, `/part`, `/invite`,
`/connect`, `/source`, `/toggle`. Конфиг правится только редактированием TOML + перезапуск.
`/gibberish` в исходнике встречается — это строка из тестов, не команда.

### 7.6 Полная поддержка мыши

В mcabber мышь включается `set use_mouse = 1` и даёт только скролл лога. Это
недостаточно: терминалы (Kitty, iTerm2, WezTerm, GNOME Terminal, tmux) уже
десятилетие как умеют гораздо больше через escape-последовательности SGR,
а crossterm всё это пробрасывает в `MouseEvent`.

**Режимы захвата мыши (crossterm):**

| Режим | События | Когда включён |
|---|---|---|
| `MouseMoved` | drag + move | При зажатой кнопке (для выделения текста) |
| `MouseButtonLeft` | клик | Всегда |
| `MouseButtonRight` | клик | Всегда |
| `MouseButtonMiddle` | колёсико / клик | Всегда |
| `MouseWheelUp` | скролл вверх | Всегда |
| `MouseWheelDown` | скролл вниз | Всегда |
| `MouseWheelLeft` / `Right` | горизонтальный скролл | Если терминал поддерживает (Kitty, WezTerm) |

**Поведение по зонам экрана:**

```
┌─ roster ────────┬─ chat log / buffer ─────────────────
│                  │
│  Left click:     │  Left click:
│   • на JID       │   • на JID/URL → открыть в браузере
│     → фокус      │   • на `@ник` → /say ник:
│   • на группу    │   • на `#канал` → /join #канал
│     → свернуть   │   • на сообщении → выделить
│   • на unread    │     (для copy-paste / reply)
│     → перейти    │  Right click (на сообщении):
│  Right click:    │    → context menu:
│   → context menu:│      Copy, Reply, Quote, Edit,
│     Chat, MUC    │      Delete (if own), Retract
│     Info, Remove │  Wheel up/down:
│  Wheel up/down:  │    → scroll 3 строки
│    → switch      │  Shift+Wheel: горизонтальный скролл
│      buffer      │  Ctrl+Click: открыть JID в новом буфере
│                  │
├─ tab bar ────────┤
│  Left click на буфере → фокус
│  Middle click → закрыть (MUC)
│  Wheel на tab-line → switch buffer
│
├─ input line ─────┤
│  Left click → установить курсор (если мультилайн / vi-mode)
│  Right click → paste (OSC 52 или выделение)
│  Drag → выделить текст
│
└──────────────────┘
```

**Double-click / Triple-click:**

| Действие | В логе | В ростере | В input |
|---|---|---|---|
| **Double-click** | Выделить слово под курсором | Открыть контакт | Выделить слово |
| **Triple-click** | Выделить строку | — | Выделить строку |
| **Ctrl+Click** | Открыть JID/URL, не снимая выделения | Открыть в новой вкладке | — |

**Context menu (правый клик):**

Реализация: кастомный popup-виджет поверх ratatui (тень, рамка, список
действий). Появляется по координатам клика.

```
┌───────────────────┐
│ Copy               │
│ Reply              │
│ Quote              │
│ ───────────────── │
│ Edit (своё)        │
│ Retract (своё)     │
│ ───────────────── │
│ Open in Browser    │
│ Chat with JID      │
└───────────────────┘
```

Навигация в меню — стрелками или мышью; Esc / клик вне — закрыть.

**Roster drag & drop:**

- **Drag JID** из ростера в input → вставляет `/say jid `
- **Drag JID** из ростера в лог → переключает буфер
- **Drag group** из ростера на другую группу → переместить контакт (аналог `/move`)
- **Drag tab** (буфер) для переупорядочивания (спорно; включается опцией)

**Конфигурация:**

```toml
[ui.mouse]
enable   = true           # master switch
scroll_lines = 3          # строк за одно событие колеса
right_click_menu = true   # контекстное меню
drag_drop_roster = true   # drag JID/group в ростере
url_open_cmd = ["xdg-open", "{url}"]  # чем открывать ссылки
```

**Отключение ввода при зажатой мыши:** Если пользователь начал drag/выделение —
клавиатурный ввод не срабатывает до отпускания кнопки. Это решает конфликт
между выделением текста и активацией команд по клавишам.

**Тестирование:** клики эмулируются `crossterm::event::MouseEvent` напрямую — с
2026-12-09 `handle_mouse` получает размер экрана параметром (`area: Rect`) и живой
`Terminal` ей не нужен, поэтому разбор клика проверяется тестом на обычном `App`
(`test_mouse_wheel_pans_the_roster_and_stops_at_the_last_page`,
`test_clicking_a_roster_contact_opens_its_conversation`). До этого функция держала
`&Terminal<CrosstermBackend<Stdout>>` ради одного `terminal.size()`, и ни одна её
ветка не была проверяема — чем и пользовалась ветка клика по ростеру. Goldentests
на состояния контекстного меню.

**Реальность (обработка в `handle_mouse`, `src/tui.rs`):**

| Обещано | Факт |
|---|---|
| Скролл лога и ростера | ✅ колесо в чате и ростере, `max(1)` из `mouse.scroll_lines`. Направление чата выверено по ростеру: `chat_scroll_delta` разворачивает знак, потому что `scroll` чата — смещение **от нового конца**, а `roster_offset` — от начала. Раньше колесо вниз уходило в историю, одновременно поднимая ростер: один жест в двух панелях одного экрана двигал содержимое в разные стороны (`test_chat_wheel_direction_matches_the_roster`) |
| `PageUp`/`PageDown` | ✅ с 2026-12-09 — тот же `scroll_chat`, что и у колеса, с ограничителями по обоим концам: ниже нового конца и выше первого сообщения хода нет. До этого клавиатурная ветка делала `scroll += 10` без потолка: несколько нажатий уводили окно за начало, `chat_end` обнулялся и чат рисовался пустым экраном — клиент выглядел зависшим (`test_scroll_chat_is_clamped_at_both_ends`) |
| Правый клик → контекстное меню | ✅ `ContextMenu` (рамка, стрелки/Enter/Esc), стрелки/Enter/Esc. Геометрия — одна на рендер и хит-тест: `menu_rect` считает прямоугольник по `MENU_WIDTH` и прижимает его к правому/нижнему краю **экрана** (`x.min(screen.width - MENU_WIDTH)`, `y.min(screen.height - высота)`). Раньше рендер рисовал меню шириной 22, хит-тест принимал 20, а кламп `x.min(58)` был рассогласован с рендером: клик по последним двум колонкам пункта меню закрывал его, ничего не выбрав |
| `q` — выход на пустом вводе (README) | ✅ с 2026-12-09. До этого ветка была **мертва**: guard `app.input.lines().is_empty()` не срабатывал никогда — у `TextArea` из `tui-textarea-2` пустой ввод это **одна пустая строка**, а не пустой список (`TextArea::new` дописывает её сам, а после каждого `input()` стоит `debug_assert!(!self.lines.is_empty())`). То есть `q` печатал букву, и выходить оставалось только `/quit`'ом или сигналом. Проверка вынесена в `is_quit_key` (в `run_loop` её нечем пощупать) и смотрит на содержимое строк: `q` с `Alt`/`Shift` — не выход (с `Alt` приезжает ровно `Char('q')`), а пробельный ввод — снова пусто: тот же `send_to_target` считает его не-вводом. Тесты `test_q_on_an_empty_input_zone_quits_the_client`, `test_q_over_a_whitespace_only_input_quits_too`, `test_q_is_a_quit_only_over_blank_input_and_without_modifiers` |
| Клик по пункту меню, находящемуся на его рамке | ✅ с 2026-12-09 — клик внутрь `rect.inner(Margin::new(1,1))`. Раньше индекс пункта считался как `row - y - 1` на `u16`: клик по верхней рамке давал арифметическое переполнение (panic в debug-сборке, мусорный пункт в release) |
| Пункты Copy/Reply/Quote/Edit/Delete/Retract | ⚠️ **пять безусловных**: `Copy text` и `Copy raw` (OSC 52 через `crossterm::clipboard::CopyToClipboard`, tmux/ssh-совместимо; копирование раздвоено — форматированный текст и сырой), `Reply`, `Quote`, `Open in Browser`. С 2026-12-20 к ним добавляются два **условных** словарных пункта: `Suggest fixes` и `Add to dictionary` — оба над словом, которого словарь не знает, и только когда варианты есть (`Suggest fixes`) (см. две строки ниже). Edit/Delete/Retract нет — XEP-0424 retract в клиенте отсутствует |
| Клик по JID в ростере → открыть разговор | ✅ `Down(Left)` внутри `roster_inner` (внутренность блока за рамкой). Строка берётся как `row - roster_inner.top()` с учётом `roster_offset`; раньше рамка блока не учитывалась, и клик на строку ниже заголовка выбирал буфер на один вверх. С 2026-12-09 клик ещё и **переключает** разговор — `get_or_create_chat` + `activate_buffer`, одна дорога с `/target`. До этого строка «фокус буфера» была обещанием: ветка только перенацеливала `current_target` и печатала ту же фразу «→ Target set to X», что и `/target`, — адресат новый, открытая переписка старая. Худшее — эхо: `send_to_target` пишет `<me>` в буфер адресата, поэтому Enter прятал собственное сообщение сразу после отправки |
| Клик по JID/URL в строке лога | ✅ с 2026-12-09 колонка клика сравнивается с **шириной в ячейках** (`words_in_cells` через `Span::width()`), а не с байтовым смещением. Раньше любое кириллическое (или иное многобайтное) слово перед ссылкой сдвигало байтовые индексы вперёд на 1 на байт: клик по самой ссылке промахивался, а «попадание» приходилось на её префикс. Тесты `test_find_url_in_line_multibyte_prefix`, `test_find_url_in_line_wide_chars`, `test_find_jid_in_line_multibyte_prefix` |
| Клик по строке чата → индекс сообщения | ✅ `message_at_point` берёт то же окно, что рисует `ui()` — обе стороны зовут `Buffer::visible_window` (`[end - chat_inner.height .. end)`, `end = len - scroll`). Раньше окно пересчитывалось как «200 строк от таб-бара» и сдвигалось на строку рамки — клик открывал не то сообщение, а в верхней рамке `row - 1` давал u16-переполнение |
| Общая геометрия экрана | ✅ с 2026-12-09 `screen_layout()` (структура `Screen`: `tab`/`roster`/`roster_inner`/`chat`/`chat_inner`/`input`/`status`) считается один раз и используется и `ui()`, и `handle_mouse`. Лимит прокрутки чата — из `chat_inner.height`, ростера — из `roster_inner.height`; раньше — из `main_height - 2`, что расходилось с рендером на ~3 строки и зависело от видимости таб-бара. Мёртвое поле `App::last_click` (заявлено под двойной клик, не читалось нигде) удалено |
| Клик по вкладке таб-бара → фокус буфера | ✅ `Down(Left)` на нулевой строке → `tab_buffer_at`. С 2026-12-09 координаты считаются по **тому же окну вкладок**, которое нарисовано (`tab_visible_range`), а не по строке, всегда начинающейся с нулевой колонки: раньше прокрученный таб-бар кликал не туда (а в активную вкладку, уехавшую за правый край, попасть было нельзя вовсе) |
| Двойной/тройной клик, Ctrl+Click, средний клик, горизонтальное колесо | ❌ **нет**: обрабатываются ровно три `MouseEventKind` — `Down`, `ScrollDown`, `ScrollUp`. `MouseMoved`, `Drag`, `DoubleClick`, `TripleClick` не читаются вовсе |
| Drag & drop (JID в input, перестановка буферов/групп) | ❌ нет |
| Клик в input → установка курсора | ❌ нет — и не по той причине, что была подписана под мёртвой веткой `Down(Left)` («tui-textarea не поддерживает установку позиции по клику»; ветка удалена 2026-12-09). Позицию виджет ставит: `CursorMove::Jump`, им пользуется `place_cursor_after`. Не хватает обратного преобразования — «клетка экрана → символ»: наружу отдаётся только `rendered_cursor_position` (символы → клетки), а из мерок заворота и горизонтальной прокрутки — только `measure` с числом строк. Ставить каретку по колонке клика наугад значит ставить её не туда, куда смотрел человек; границу фиксирует `test_a_left_click_in_the_input_zone_moves_the_caret_nowhere` |
| Клик по URL в логе → открыть браузер | ✅ **работает с 2026-12-09**: левый клик по ссылке в чате открывает её сразу (`handle_chat_click`), плюс «Open in Browser» в контекстном меню — но там по-прежнему только `http://`/`https://`. Программа берётся из `ui.mouse.url_open_cmd` (разбор в `url_open_args`), пусто → `xdg-open` (Linux/прочее) / `open` (macOS); ошибка запуска не глотается — `⚠ Cannot open …` в активный чат |
| Таргет контекстного меню между открытиями | ✅ с 2026-12-09 `show_context_menu` пересчитывает `target` под каждой новой позицией (раньше URL, найденный при первом открытии, доезжал и до следующего меню, открытого по пустой строке: «Open in Browser» вёл на прошлую ссылку) |
| Пункты меню над обычным сообщением (не над JID/URL) | ✅ **с 2026-12-09**: меню помнит кликнутую строку — `ContextMenu::line` заполняет `show_context_menu`, текст берёт `line_text` (снимает метку `[чч:мм] `). До этого все четыре пункта читали только `target` — JID или ссылку под курсором, а на тексте без них он `None`: «Quote» не вставлял в поле ввода ничего, «Copy» не копировал ничего. Теперь Quote цитирует строку, Copy при отсутствии JID/URL копирует её же, а отказ по «Quote» и «Open in Browser» печатается в лог, а не теряется (`test_menu_quote_quotes_the_clicked_line`, `test_menu_open_url_without_a_link_refuses`) |
| «Reply» делает адресатом то, что под курсором | ✅ с 2026-12-09 адресатом становится только JID (`is_addressable` — значение парсится `Jid`); ссылка получает отказ вслух («Not a JID under the cursor — recipient unchanged»), адресат остаётся прежним. Прежний код писал в `current_target` любой `target`: клик по ссылке делал получателем `https://example.org/…`, и следующее сообщение отваливалось на парсинге JID. Отдельно: в префиксе строки адрес напечатан в угловых скобках, и `find_jid_in_line` теперь снимает `<…>` и соседнюю пунктуацию — иначе адресатом становилось невалидное `<friend@host>` (`test_menu_reply_does_not_make_a_url_the_recipient`, `test_menu_reply_targets_the_jid_under_the_cursor`, `test_find_jid_in_line_strips_the_angle_brackets`) |
| Слово под курсором → добавить в словарь | ✅ **с 2026-12-20**: шестой пункт `Add to dictionary` появляется только над словом, которого словарь не знает, а `execute_menu_action` зовёт `SpellChecker::add_word` — до этого тот был вызван из интерфейса ровно 0 раз, и написание правилась только рукопашной правкой `dictionary.aff`. Слово ищется `misspelled_word_in_line` над `words_in_cells` — **колонками дисплея**, а не байтовыми смещениями `check_line`: на строке с иероглифами или кириллицей до слова байтовая арифметика тыкнулась бы в чужое слово. Снимается обрамление (`<>,.:;!?()[]{}"'`), иначе клик по «helo,» добавил бы в словарь «helo,» и слово осталось бы подчёркнутым; слово без единой буквы (метка `[чч:мм]`, голое число) не предлагается — словарь зовёт его ошибкой, а предложения человеку нет. Без словаря (`ui.spelling.enabled = false`, словарь не найден) пункт не появляется вовсе — обещать то, чего клиент не умеет, он не вправе. Отказ вслух, если слова под курсором нет («ℹ No misspelled word under the cursor — dictionary untouched»), ошибка записи на диск — `⚠ …`, успех — `→ Added "helo" to the dictionary`. Тесты: `test_the_context_menu_offers_an_unknown_word_to_the_dictionary`, `test_the_context_menu_keeps_quiet_about_a_word_the_dictionary_knows`, `test_the_dictionary_offers_the_word_without_its_punctuation`, `test_the_dictionary_word_is_located_by_display_columns`, `test_the_dictionary_item_needs_a_dictionary`, `test_the_dictionary_item_follows_the_cursor_not_the_line`, `test_the_dictionary_refuses_when_no_word_was_captured` |
| Слово под курсором → предложения исправления | ✅ **с 2026-12-20**: седьмой пункт `Suggest fixes` — тот же курсор, то же слово, но появляется он **только когда словарь действительно что-то знает**: неизвестное слово часто лежит дальше редакционного расстояния до любого варианта, и безусловный пункт обещал бы список, которого нет (`fixes.is_empty()` в `show_context_menu`). Выбор пункта зовёт `SpellChecker::suggestions` — до этого самый дорогой ход словаря (поиск по редакционным расстояниям, а не проверка наличия) не вызывался из интерфейса **ни разу**, хотя был публичным и протестированным с самого появления. Варианты пересчитываются в момент выбора, а не помнятся с открытия меню: держать их в `ContextMenu` значило бы держать удвоенное состояние ровно пока меню висит; помнится только слово (`spell_word`) — переизвлекать его по колонке нельзя, лог мог успеть сдвинуться между кликами. Ответ — одна строка в лог: `→ "helo" could be: hello`; если словарь передумал (слово успели добавить, словарь выключили) — `ℹ "q7zx" — the dictionary has no corrections to offer`, а без слова — `ℹ No misspelled word under the cursor — nothing to correct`. Заменяет написание клиент **не** сам: правка отправленного сообщения — XEP-0334/XEP-0424, их в клиенте нет, так что пункт называет варианты, а решает человек. Пункт словаря (`Add to dictionary`) из меню не исчезает — услуги разные: одна принимает написание как норму, другая предлагает выбор. Тесты: `test_the_context_menu_offers_corrections_for_an_unknown_word`, `test_corrections_and_the_dictionary_offer_coexist`, `test_the_context_menu_keeps_quiet_about_corrections_it_does_not_have`, `test_the_context_menu_offers_no_corrections_for_a_known_word`, `test_the_corrections_item_follows_the_cursor_not_the_line`, `test_the_corrections_refuse_when_no_word_was_captured`, `test_the_corrections_say_so_when_the_dictionary_changed_its_mind` (последний — про `ℹ`, а не про `→`) |
| Shift+Wheel — горизонтальный скролл | ❌ нет |
| Опции `enable` / `drag_drop_roster` / `url_open_cmd` (здесь) vs `right_click` / `drag_roster` / `url_cmd` (§4 выше) | Реальные имена: `mouse.enabled`, `mouse.scroll_lines`, `mouse.right_click_menu`, `mouse.url_open_cmd`. `drag_drop_roster`/`drag_roster` — никогда не существовал; два разных набора имён в одном документе — оба неверны |
| Захват мыши включается только при `mouse.enabled = true` | ✅ с 2026-12-09: `run_tui` переносит `ui.mouse.enabled` в `TerminalCapabilities::mouse_capture`, `enable_all`/`disable_all` шлют `?1000h…?1006h` только с ним (`test_mouse_capture_follows_the_config`). До этого захват включался безусловно: при `mouse.enabled = false` терминал терял колесо скролла и выделение, а `handle_mouse` игнорировал каждое событие |
| Пути каталога — `$XDG_*`, фолбэк на `~/.…` | ✅ с 2026-12-09: все пути строит `xdg_dir` (`src/lib.rs`). Пустая переменная = отсутствующая (XDG Base Directory), а когда не задано и `$HOME`, путь не строится вовсе: старт отказывает внятно, управляющий сокет не поднимается, словарь живёт в памяти. До этого `env::var(..).is_ok()` считал `XDG_CONFIG_HOME=` заданным, `PathBuf::from("")` давал относительный путь — и `history.db`, `secrets.enc`, `openpgp/`, сокет, `dictionary.aff` и журнал создавались в директории запуска (история и секреты «исчезали» при запуске из другого каталога, ключи OX генерировались заново). Исключение — `omemo_dir`: модуль не вызывается ниоткуда и в правку не брался |

### 7.7 Спелл-чекер

**Библиотека:** `zspell` (pure Rust, Hunspell-совместимые словари .aff/.dic).

**Когда проверять:** В реальном времени при вводе текста (после паузы ~300 мс
для предотвращения дёрганий). Не проверять: команды (начинающиеся с `/`),
JID, URL, имена собственные.

**Визуализация:** Красное подчёркивание ошибочных слов в `tui-textarea`
(через `Spans` с `Style::fg(Color::Red).add_modifier(Modifier::UNDERLINED)`).
Список исправлений — через контекстное меню (правая кнопка мыши на
подчёркнутом слове) или `Ctrl-S` на слове.

**Словари:**
- Системные (`/usr/share/hunspell/*`, `/usr/share/myspell/*`)
- Пользовательский `~/.local/share/xmpp-tui/dictionary.{aff,dic}` (личные
  добавления и исключения)
- Поддержка `SPELLLANG` env var для принудительного языка

**Конфигурация:**
```toml
[ui.spelling]
enabled = true
lang = "en_US"               # или "ru_RU", "de_DE"…
custom_dict = true           # вести пользовательский словарь
check_commands = false       # не проверять /команды
```

> **Реальность (2026-12-09).** Подсветка работает, остальное — часть проек-
> та, часть пожелания.
>
> | Проект | Код |
> |---|---|
> | Пауза ~300 мс | нет: `App::update_spell_highlights` вызывается из каждого витка цикла событий (`run_loop` в `src/tui.rs`), дебаунса нет; с 2026-12-09 пересчёт словаря делается только когда изменились строка ввода или тема (`App::spell_highlights_for`), так что лишний виток цикла словарь больше не трогает |
> | Красное подчёркивание | ✅ `check_line` → `custom_highlight` с `theme.error_style()` в тексте ввода (никаких `Spans`); раньше его перекрывал дефолт `TextArea` — см. блок ниже |
> | Не проверять `/команды` | ✅ управляется `ui.spelling.check_commands` |
> | Список исправлений по правому клику на слове | ✅ **с 2026-12-20**: правый клик над словом, которого словарь не знает, даёт два пункта — `Suggest fixes` (`SpellChecker::suggestions`, только если варианты непусты) и `Add to dictionary` (`SpellChecker::add_word`). `suggestions` вызывается в момент выбора пункта, а не при наведении и не при подсветке ввода — это дорогой ход словаря. Заменяет написание клиент по-прежнему **не** сам: подстановка варианта в отправленное сообщение требует XEP-0334/XEP-0424, которых в клиенте нет, так что пункт называет варианты, а правку печатает человек |
> | `Ctrl-S` | ❌ не привязан: исправления приходят из контекстного меню, отдельной клавиши нет. `SpellChecker::suggestions` (`zspell` с фичей `unstable-suggestions`) вызывается только по явному запросу — пунктом меню, а не на каждое слово: на строке с подсветкой ввода его звать нельзя по цене редакционного расстояния до каждого слова |
> | Системные словари | ✅ `/usr/share/hunspell`, `/usr/share/myspell`, `/usr/share/myspell/dicts` + пути из `HUNSPELL_DICTIONARIES` (Nix) |
> | `SPELLLANG` | ❌ такой переменной в `src/` нет (0 вхождений). Язык берётся только из `ui.spelling.lang` |
> | Пользовательский словарь | не пара `.aff`/`.dic`, а один файл `$XDG_DATA_HOME/xmpp-tui/dictionary.aff` в формате «одно слово в строке», `#` — комментарий. С 2026-12-09 его судьба зависит от `ui.spelling.custom_dict`: `true` → этот файл (`CustomDict::Default`), `false` → `CustomDict::Off`, то есть ни чтения, ни записи; `CustomDict::Path` — явный путь, он нужен тестам |
> | «Личные добавления» | ✅ **с 2026-12-20**: пункт контекстного меню `Add to dictionary` над словом, которого словарь не знает, вызывает `SpellChecker::add_word` (до этого — 0 вызовов из интерфейса, написание правилась только рукопашной правкой `dictionary.aff`). При `ui.spelling.custom_dict = false` слово живёт до конца процесса — ровно как обещано этим флагом; на диск теперь пишут и пункт меню, и тесты. Команды добавления слова (`/word add` и подобного) по-прежнему нет |
> | Нет словаря | `tracing::warn!` и проверка молча выключается (`SpellChecker::disabled()`), старт не падает |
>
> Отдельно: `ui.spelling.lang` не проверяется на существование словаря до
> запуска — опечатка в коде языка (`"en-Us"`, `"ru"`) даёт ровно то же
> «молча выключено», что и отсутствующий пакет словарей.
>
> **Реальность (2026-12-09, `src/spell.rs`, `src/tui.rs`).** Подсветка опечаток
> жила на трёх избыточных работах сразу — и все три приходились на путь каждого
> нажатия клавиши.
>
> 1. **Словарь перебирался на каждый виток цикла.** `update_spell_highlights`
>    — первый оператор `loop` в `run_loop`, то есть срабатывает на каждое
>    событие XMPP, каждый тик таймера и каждый сигнал, а ответ её зависит ровно
>    от двух вещей: текста поля ввода и темы. Теперь пара `(строки ввода,
>    `error_style`) запоминается в `spell_highlights_for`, и при совпадении
>    пересчёта нет (`test_spell_highlights_are_not_recomputed_for_unchanged_text`).
>    В ключе стиль, а не «номер темы»: `/theme` меняет цвет подсветки, и сброса
>    только по тексту хватило бы, чтобы прежний цвет висел до следующей клавиши
>    (`test_spell_highlights_follow_the_theme_too`).
> 2. **Кандидаты на опечатку подбирались и выбрасывались.** `check` звал
>    `entry(word).suggest()` для каждого неизвестного слова — самую дорогую
>    операцию словаря, — тогда как единственный читатель результата смотрел
>    только «ошибка ли это», и список шёл в мусор. `SpellCheckResult::Misspelled`
>    стал единицей, предложения вынесены в `SpellChecker::suggestions` и
>    запрашиваются тем, кто их собирается показать
>    (`test_suggestions_are_opt_in`).
> 3. **Подчёркивание ошибки не было видно.** `TextArea::default()` ставит
>    `cursor_line_style` с `Modifier::UNDERLINED`, а `set_cursor_line_style` в
>    клиенте не вызывался никогда: подчёркиванием была залита вся строка ввода,
>    на фоне которой `error_style` (в трёх темах это тоже подчёркивание)
>    терялся. В `App::new` стиль строки курсора обнулён явно
>    (`test_spell_underlines_only_the_typo`).
>
> Проверять это пришлось рендером (`TestBackend` + `Widget` для `&TextArea`):
> первые две правки наружу не видны, видна только раскраска ячеек. Тесты не
> считают обращения к словарю — вместо этого они стирают подсветку руками
> (`clear_custom_highlight`) и ждут, что на неизменном тексте кэш не поставит её
> заново.

> **Реальность (2026-12-09, `src/spell.rs`).** Строка «Не проверять: команды…,
> JID, URL» не работала именно там, где у неё единственные руки, — в подсветке
> ввода. `check` пропускает JID по `@` и ссылку по `://`, но `check_line` резала
> строку по посимвольному списку разделителей, где `@` и `:` стояли в одном ряду
> с запятой: в `check` уже прилетали `user` / `example` / `org`, и защита не
> срабатывала никогда. `https://example.org/xmpp-tui/notes` распадалось на
> `https`, `//example` (его случайно спасал признак команды — начинается с `/`)
> и `org/xmpp-tui/notes`; последнее — одно «ошибочное слово», которое
> `update_spell_highlights` чертило красным посередине ссылки, которую
> пользователь напечатал правильно. Теперь `check_line` сначала режет строку на
> куски по пробелам — единственный разделитель, которого не бывает внутри адреса,
> — кусок с `@` или `://` отдаётся целиком как `Skipped`, а критерий вынесен в
> `is_address_like` и общий у `check` с `check_line`. `@` из списка разделителей
> убран: после этого он был достижим только из собственного теста, а висеть там
> значило приглашать ровно ту ошибку, которая здесь и случилась
> (`test_check_line_keeps_a_jid_whole`, `test_check_line_keeps_a_url_whole`,
> `test_check_line_still_splits_ordinary_words_around_an_address`).
>
> Остаётся за бортом: ссылка без схемы (`example.com/path`) адресом не считается
> — ни `@`, ни `://` в ней нет — и режется по точкам как раньше. Отличить домен
> от сокращения можно только эвристикой, а неверная эвристика молча перестала бы
> проверять обычные слова. Хвостовая пунктуация (`user@host.`) едет вместе с
> адресом: единственный потребитель `check_line` — подсветка, а обрезать хвост
> значило бы снова резать адрес.

### 7.8 Terminal Integration

Современные терминалы (Kitty, WezTerm, Alacritty, Foot, iTerm2, Windows
Terminal, Ghostty) поддерживают расширенные протоколы, которые выходят далеко
за рамки базового VT100/XTerm. crossterm пробрасывает большинство из них.
Задача — включить их и корректно деградировать на слабых терминалах.

**Принцип:** opt-in progressive enhancement. При старте TUI запрашиваем
возможности терминала через DA (Device Attributes) и XTDA (extensions);
включаем только то, что терминал подтвердил. Никакого guess-логирования
через `$TERM`.

#### 7.8.1 Kitty Keyboard Protocol

Решает фундаментальную проблему: приложение не может отличить одиночное
нажатие Esc от начала escape-последовательности. crossterm предоставляет
`PushKeyboardEnhancementFlags` (с версии 0.25.0):

```rust
use crossterm::event::{
    KeyboardEnhancementFlags,
    PushKeyboardEnhancementFlags,
    PopKeyboardEnhancementFlags,
};

// При входе в alternate screen:
execute!(stdout, PushKeyboardEnhancementFlags(
    KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
    | KeyboardEnhancementFlags::REPORT_ALL_KEYS_AS_ESCAPE_CODES
))?;

// При выходе из alternate screen:
execute!(stdout, PopKeyboardEnhancementFlags)?;
```

**Что даёт:**
- Escape и модифицированные клавиши — однозначные CSI-u последовательности
- Repeat/release события для всех клавиш (не только текстовых)
- Модификаторы SUPER, HYPER, META
- Медиа-клавиши
- Различие Left/Right Shift, Control, Alt

**Поддержка:** kitty, alacritty, foot, ghostty, iTerm2, WezTerm, Windows
Terminal, Rio, Warp, xterm.js. crossterm проверяет доступность через
`supports_keyboard_enhancement()`.

**Fallback:** если протокол недоступен — используем традиционный парсинг
с таймаутом на Esc (легаси-режим).

#### 7.8.2 Synchronized Updates (DEC-SU/DEC-RST 2026)

Устраняет tearing при частой перерисовке: терминал не обновляет экран
между `BeginSynchronizedUpdate` и `EndSynchronizedUpdate`.

```rust
use crossterm::terminal::{BeginSynchronizedUpdate, EndSynchronizedUpdate};

// Оборачиваем каждый render frame:
execute!(stdout, BeginSynchronizedUpdate)?;
terminal.draw(|f| ui(f, app))?;
execute!(stdout, EndSynchronizedUpdate)?;
```

crossterm также предоставляет trait `SynchronizedUpdate::sync_update()`,
который делает это атомарно.

**Поддержка:** kitty, WezTerm, iTerm2, foot, Windows Terminal 1.22+,
Alacritty (с версии 0.13). tmux 3.4+ пропускает.

**Fallback:** если терминал не поддерживает — последовательности игнорируются,
рендер работает без синхронизации (как сейчас).

#### 7.8.3 Bracketed Paste

Без bracketed paste вставка многострочного текста интерпретируется как
последовательность нажатий Enter — каждая строка становится отдельной
командой. С включённым режимом терминал обрамляет вставку
`\e[200~...\e[201~`.

```rust
use crossterm::event::{EnableBracketedPaste, DisableBracketedPaste};

execute!(stdout, EnableBracketedPaste)?;
// ... main loop ...
execute!(stdout, DisableBracketedPaste)?;
```

crossterm преобразует это в `Event::Paste(String)` — приложение само
решает, вставлять текст в input или интерпретировать как команды.

**Fallback:** режим игнорируется терминалами без поддержки; вставка
работает посимвольно (с потерей многострочности).

#### 7.8.4 Focus Events

`Event::FocusGained` / `Event::FocusLost` — полезно для:
- Приостановки ротации логов когда терминал не на фокусе
- Переотправки presence после возвращения фокуса (XEP-0198 resume)
- Отключения уведомлений когда пользователь активен

```rust
crossterm::event::EnableFocusChange;
crossterm::event::DisableFocusChange;
```

#### 7.8.5 Pixel Dimensions

`crossterm::terminal::window_size()` возвращает размер окна в пикселях
(доступно с crossterm 0.27). Используется для:
- Расчёта DPI-независимых отступов
- Определения, поддерживает ли терминал smooth scrolling
- Выбора размера emoji (точечные vs текстовые)

#### 7.8.6 Цветовая лестница (degradation ladder)

```rust
fn resolve_color_capability() -> ColorCapability {
    // 1. NO_COLOR env var (no-color.org)
    // 2. COLORTERM=truecolor → 24-bit
    // 3. TERM содержит "256" или "direct" → 256-color
    // 4. TERM содержит "color" → 16-color / ANSI
    // 5. Иначе → 8-color / NO_COLOR fallback
}
```

Каждый цвет в ratatui `Style` резолвится в ближайший доступный.
Палитры — из `docs/design/THEMES.md` (будет создан позже).

#### 7.8.7 OSC Sequences

| OSC | Назначение | Библиотека |
|-----|-----------|------------|
| **OSC 8** | Гиперссылки (кликабельные URL в терминале) | crossterm не имеет прямого API; пишем `\e]8;uri\e\\` вручную или через ratatui `Hyperlink` (v0.30+) |
| **OSC 52** | Буфер обмена (`clipboard` feature) | crossterm `osc52` feature — `SetClipboard` |
| **OSC 777** | Notifications (notify-osd) | Самописный `\e]777;notify;title;text\e\\`, аргументы фильтруются (`osc_arg`) |

**OSC 8 гиперссылки** — критичны для чата: ссылки, JID, XMPP-URI
кликабельны без external tools.

**OSC 52** — для копирования через right-click меню даже в tmux/ssh.

**OSC 777** — для десктоп-уведомлений о новых сообщениях, когда
терминал не в фокусе (альтернатива `notify-rust`).

#### 7.8.8 Мультиплексоры (tmux, screen)

tmux 3.4+ и screen 5.0+ пропускают большинство современных escape-
последовательностей, включая:
- SGR mouse mode (включено через crossterm)
- Synchronized updates (DEC-2026)
- Bracketed paste
- Kitty keyboard protocol (tmux 3.5+ с `set -g allow-kitty-keyboard-protocol on`)
- OSC 8 hyperlinks (tmux 3.3+)
- OSC 52 clipboard (tmux 3.3+ с `set -g set-clipboard on`)

**Детекция мультиплексора:** `$TERM` содержит `screen` или `tmux`,
плюс проверка `$TMUX` для tmux. При обнаружении:
- Mouse mode: `DECSET 1006` (SGR) всегда работает
- Alternate screen: включается/выключается штатно
- Pixel dimensions: недоступны — используем символьные (`terminal::size`)
- TrueColor: определяется по `$COLORTERM` (tmux 2.2+)

**Ограничения:** tmux не передаёт focus events, не поддерживает
`window_size()` в пикселях, может «съедать» некоторые CSI-последовательности.

#### 7.8.9 Capability Detection Flow

```
TUI startup
  │
  ├─ Enable raw mode + alternate screen
  ├─ DA1 → CSI c        (запрос Device Attributes)
  ├─ DA2 → CSI > c      (запрос Secondary DA)
  ├─ XTDA → CSI = c     (запрос расширенных атрибутов)
  │
  ├─ Kitty keyboard: probe через supports_keyboard_enhancement()
  ├─ TrueColor: $COLORTERM == truecolor || DA2 содержит "RGB"
  ├─ Synchronized update: probe через пробу ESC [ ? 2026 h
  ├─ Pixel size: window_size() — если не ошибка
  │
  ├─ PushKeyboardEnhancementFlags (если kitty доступен)
  ├─ EnableBracketedPaste
  ├─ EnableFocusChange
  ├─ EnableMouseCapture (SGR 1006)
  │
  └─ Результаты сохраняются в Capabilities для деградации
```

Все probe-запросы делаются один раз при старте. Результаты кэшируются
в структуре `TerminalCapabilities`, доступной рендер-циклу и обработчикам
событий.

#### 7.8.10 Capabilities Structure

```rust
#[derive(Debug, Clone)]
pub struct TerminalCapabilities {
    /// Протоколы ввода
    pub kitty_keyboard: bool,
    pub bracketed_paste: bool,
    pub focus_events: bool,
    /// Графика
    pub true_color: bool,
    pub color_depth: ColorDepth,  // TrueColor |256 | 16 | 8
    pub pixel_dimensions: Option<(u16, u16)>,
    /// Синхронизация
    pub synchronized_updates: bool,
    /// Мультиплексор
    pub multiplexer: Option<Multiplexer>,  // Tmux, Screen, None
}
```

Используется для:
- Выбора цвета (truecolor fallback chain)
- Включения/отключения kitty keyboard protocol
- Выбора scroll strategy (pixel lines vs character lines)
- Решения, отправлять ли OSC 777 уведомления

> **Реальность (2026-12-09, `src/terminal.rs`).** Структура живёт, но до
> экрана доживает не всё: `color_depth`, `multiplexer` и `pixel_dimensions`
> детектируются и **не читаются никем** — деградации палитры нет, темы всегда
> отдают RGB, «pixel lines vs character lines» не реализовано. Kitty-флаги
> включаются по `supports_keyboard_enhancement()`, bracketed paste и focus
> events — всегда.
>
> Два расхождения с планом закрыты 2026-12-09:
>
> - **Synchronized update больше не пробывается записью.** Плановый «probe
>   через пробу `ESC [ ? 2026 h`» всегда возвращал успех (запись в терминал
>   не падает никогда) и оставлял на экране `?2026h` без парного `l`: паника
>   между детектом и первым кадром оставляла терминал в режиме синхронного
>   обновления, и после выхода клиента он молчал. Теперь режим включается по
>   белому списку `TERM_PROGRAM` (`detect_synchronized_updates`), а
>   `disable_all` снимает его всегда — даже если кадр оборвался на середине
>   (`test_synchronized_updates_are_opt_in_and_always_closed`).
> - **Захват мыши следует `ui.mouse.enabled`.** В плане он описан как
>   «EnableMouseCapture (SGR 1006)» без условия, и код включал его безусловно:
>   при `mouse.enabled = false` терминал лишался колеса скролла и выделения
>   текста, а `handle_mouse` игнорировал каждое событие. Флаг доезжает до
>   `TerminalCapabilities::mouse_capture` из `run_tui`, а `enable_all` /
>   `disable_all` пишут в переданный приёмник (`io::stdout()` в бою, буфер в
>   тесте) — иначе решение «что именно включаем» было бы непроверяемым
>   (`test_mouse_capture_follows_the_config`).

#### 7.8.11 Итоговая матрица

| Терминал | Kitty kbd | Sync update | Brack paste | TrueColor | Focus | Pixel size | OSC 8 |
|----------|-----------|-------------|-------------|-----------|-------|------------|-------|
| **Kitty** | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| **Alacritty** | ✅ | ✅ (≥0.13) | ✅ | ✅ | ✅ | ✅ | ✅ |
| **WezTerm** | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| **Foot** | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| **iTerm2** | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| **Ghostty** | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| **Win Terminal** | ✅ | ✅ (≥1.22) | ✅ | ✅ | ✅ | ✅ | ✅ |
| **GNOME Terminal** | ❌ | ❌ | ✅ | ❌ (vte) | ✅ | ❌ | ✅ |
| **Konsole** | ❌ | ❌ | ✅ | ✅ | ❌ | ❌ | ✅ |
| **tmux 3.5+** | ✅ (cfg) | ✅ | ✅ | ✅ | ❌ | ❌ | ✅ |
| **screen** | ❌ | ❌ | ❌ | ❌ | ❌ | ❌ | ❌ |

> **Реальность (2026-12-09).** Из всех подразделов §7.8 не реализовано ровно
> три вещи: DA-пробы, OSC 8 и «продвинутое» использование возможностей.
>
> | Подраздел | Код |
> |---|---|
> | 7.8.1 Kitty keyboard | ✅ `src/terminal.rs` пробит через `supports_keyboard_enhancement()`, флаги ровно как в скетче (`DISAMBIGUATE_ESCAPE_CODES \| REPORT_ALL_KEYS_AS_ESCAPE_CODES`), push/pop в `enable_all`/`disable_all` (`src/terminal.rs`) |
> | 7.8.2 Synchronized updates | ✅ `render_with_sync` оборачивает **каждый** кадр (вызов в цикле — `src/tui.rs`, сам хелпер — в `src/terminal.rs`); вручную `Begin`/`End`, трейт `SynchronizedUpdate::sync_update()` не используется |
> | 7.8.3 Bracketed paste | ✅ включён, `Event::Paste` → `input.insert_str` одной вставкой (`src/tui.rs`), многострочный paste не разлетается на команды |
> | 7.8.4 Focus events | ✅ включены. FocusLost → chatState `paused`; `app.focused` гейтит OSC 777 (`App::handle_xmpp_event`, оба места — `DM` и `RoomMessage`). Переотправки presence на FocusGained **нет** — там до сих пор комментарий «Возможно переотправить presence» (ветка `Event::FocusGained` в `run_loop`). Ротации логов в клиенте нет вообще (журнал дописывается, но не перекатывается — см. §7.5) |
> | Чат-состояния (XEP-0085) | ✅ `composing` — в `on_typed`, `paused` — по таймеру (`check_composing_timer`, 2 с) и на FocusLost. Все три дороги смотрят в `current_target` — в тот же адрес, куда `send_chat` отправит тело станзы. С 2026-12-09: раньше `composing` брал адрес из `active_jid()`, и после `/msg` (или клика по JID, который тоже меняет только `current_target`) «печатает» уезжало собеседнику из открытого буфера, а `paused` — настоящему адресату; у первого индикатор «печатает…» оставался навсегда, у второго не появлялся вовсе. Хелпер `active_jid()` после правки не использовался нигде и удалён. Тест `test_composing_follows_current_target`. Приём — с 2026-12-09: `composing` из сети больше не строка в буфере. Отметку держит `App::set_typing` по адресу собеседника — голому JID в 1-на-1 и нику `room@conf/nick` в комнате (она принадлежит разговору, а не устройству, с которого пришла), читает `App::is_typing`, а рисует `✎` заголовок открытого чата (`chat_title`) — то место, куда человек и смотрит. Раньше приём писал `✎ … is typing...` в Status-буфер, где индикатор не ждал никто: собеседник печатает в том чате, который открыт. Гасится любым другим состоянием (`paused`, `active`, `inactive`, `gone`) и само по сроку (`TYPING_TIMEOUT`) — `paused` может не прийти никогда, если у собеседника убили процесс, а раньше `active`/`inactive`/`gone` вообще проходили мимо и «печатает…» оставалось в скроллбэке навсегда. Тесты `test_incoming_composing_lights_the_sender_chat`, `test_any_other_chat_state_extinguishes_the_indicator`, `test_typing_indicator_expires`, `test_chat_title_marks_a_typing_contact`, `test_typing_mark_reaches_the_frame` — последний рисует кадр и видит `✎` уже в нём, потому что четыре предыдущих проверяют `chat_title` отдельно от `ui`. Отправка — с 2026-12-10: станция уходит с `type='chat'` в 1-на-1 и `type='groupchat'` в комнате, как требует XEP-0085 §5.4 п.3. Атрибута не было вовсе — значит `type='normal'`, а §5.4 п.2 не рекомендует протокол любым другим типам. Для комнаты это решающе: XEP-0045 §17.2 разрешает сервису «ignore messages that are improperly typed, or reject them with a bad-request error», то есть `composing` и `paused` из комнаты уезжали в пустоту либо в ошибку, адресованную мне самому. Тип ставит `chat_state_message`, а решение о типе беседы приезжает флагом `groupchat` из `conversation_is_a_room` — той же дорогой, что у `SendMessage`. Тесты `test_a_one_to_one_chat_state_leaves_as_a_chat_stanza`, `test_a_room_chat_state_leaves_as_a_groupchat_stanza`, `test_a_room_chat_state_is_queued_as_groupchat`, `test_a_personal_chat_state_is_queued_without_the_room_flag`. Приём в комнате — с 2026-12-10: ключ отметки выбирается по типу беседы тем же `conversation_is_a_room`, что и `type` уходящей станции. До этого адрес резался до голого JID безразмерно к типу беседы: в 1-на-1 ресурс — чужое устройство, и срез правильный, а в комнате ресурсом сидит ник участника, то есть весь состав съезжался в одно лицо. Следствия два: `paused` одного участника гасил индикатор, заработанный другим, и нарушался XEP-0085 §5.5 п.3 — приехавший от другого участника комнаты `<gone/>` клиент игнорирует, а он ещё и гасил чужую печать (в комнате `gone` значит «покинул комнату», не «закрыл чат со мной», и станций таких ровно столько, сколько в ней уходят). Теперь в 1-на-1 отметка держится за голый JID контакта, как держалась и раньше — устройство не человек, — а в комнате за ником `room@conf/nick`; `App::is_typing` сопоставляет её с открытым буфером через `same_conversation` (сравнение голых JID на `canonical_bare_jid`), поэтому комната светится, пока печать свежа у любого участника, и гаснет вместе с последней свежей отметкой, а не с первым чужим `paused`. Тесты `test_one_occupant_paused_keeps_another_typing`, `test_a_room_occupant_gone_is_ignored`, `test_a_personal_gone_still_extinguishes_the_indicator` (комнатное правило не имеет права перетечь в 1-на-1), `test_room_typing_mark_reaches_the_frame` |
> | 7.8.5 Pixel dimensions | наполовину: `window_size()` вызывается (`src/terminal.rs`), но `caps.pixel_dimensions` **не читает ни один модуль**, кроме `terminal.rs` |
> | 7.8.6 Цветовая лестница | ✅ `resolve_color_depth` (`src/terminal.rs`): `NO_COLOR` → `COLORTERM` → `TERM`. Имя функции не `resolve_color_capability`, тип — `ColorDepth`. **`caps.color_depth`/`true_color` нигде не применяются**: цвета резолвит сам ratatui/termion-слой, а не клиент. Лестница протестирована (`test_env_var_dependent` в `src/terminal.rs`) и ни на что не влияет |
> | 7.8.7 OSC 8 | ❌ 0 вхождений в `src/` — кликабельных ссылок нет; URL только подсвечивается (`chat_url_modifier`) и открывается через «Open in Browser» |
> | 7.8.7 OSC 52 | ✅ `crossterm::clipboard::CopyToClipboard` (`src/tui.rs`, фича `osc52` в `Cargo.toml`). API называется не `SetClipboard` |
> | 7.8.7 OSC 777 | ✅ `notify_osc777` + `osc777_sequence` (`src/terminal.rs`). Аргументы фильтруются `osc_arg`: управляющие символы → пробел, длина ≤80/≤400 символов. До 2026-12-09 `title` и `body` вставлялись как есть — а это ник и текст из сети, и `BEL`/`ESC \` в чужом сообщении закрывали OSC раньше времени, после чего терминал читал остаток как собственную команду (заголовок окна, буфер обмена по OSC 52, стирание экрана). Тесты `test_osc777_cannot_be_hijacked_by_remote_text`, `test_osc777_bounds_the_write` |
> | 7.8.8 Мультиплексоры | ✅ `detect_multiplexer` (`src/terminal.rs`): `$TMUX`, `$TERM ~ screen`. Поле `caps.multiplexer` **не читается** — никакой особой деградации под tmux нет |
> | 7.8.9 DA1/DA2/XTDA | ❌ ни одного запроса `CSI c` / `CSI > c` / `CSI = c` в коде. Всё определение возможностей — env-переменные плюс два вызова crossterm |
>
> Отдельно и по существу: обещание «**никакого** guess-логирования через
> `$TERM`» (§7.8, принцип opt-in enhancement) нарушено в том же коде, что
> его реализует, — `detect_multiplexer` матчит подстроки в `$TERM`, а
> `resolve_color_depth` выводит 256/16/8 из `$TERM`. Не трагедия, но
> декларация и реализация расходятся; честнее переформулировать принцип как
> «DA-пробы не делаем, деградируем по окружению».

### 7.5 Архитектурные практики — дополнение к v1

| Практика | Детали |
|---|---|
| **Рендер 30–60 Гц** | Троттлинг + коалесинг событий; не дёргать терминал на каждый пакет |
| **RAII + panic hook** | Терминал возвращается всегда: `SIGTERM`, `SIGHUP`, `SIGTSTP`, паника |
| **Terminal capabilities** | Probe один раз при старте (§7.8.9), кэш на всю сессию |
| **truecolor → 256 → 16 → NO_COLOR** | Лестница деградации |
| **OSC 8 / OSC 52 / OSC 777** | Ссылки, буфер обмена, уведомления |
| **tracing → файл, stderr → файл** | Никогда в терминал |
| **SIGWINCH → Resize** | Со штатной crossterm |
| **TestBackend + golden frames** | Тестируемость с первого дня |
| **Property-тесты стейт-машины ввода** | vi-mode без багов |

> **Реальность (2026-12-09).**
>
> | Практика | Код |
> |---|---|
> | Рендер 30–60 Гц, троттлинг + коалесинг | ❌ наоборот: `run_loop` перерисовывает **безусловно на каждом витке** (`src/tui.rs`), а виток случается на каждое XMPP-событие, на каждый тик (50 мс) и на каждое нажатие (`event::poll(5 мс)`, `src/tui.rs`). Итог: ~20 Гц на пустом клиенте и **полный redraw на каждый входящий пакет** в шуме MAM-backfill. Коалесинга нет |
> | RAII | ✅ `TerminalGuard` (`restore()` и `Drop` — `src/tui.rs`) возвращает raw mode и alternate screen; работает при unwind. С 2026-12-09 guard создаётся **сразу** после `EnterAlternateScreen`, а возможности терминала добираются позже через `arm()`: раньше `enable_raw_mode`/`caps.detect` падали уже после входа в alternate screen и терминал оставался захваченным. `restore()` идемпотентна — явный вызов в конце и `Drop` на панике не конфликтуют. Тем же днём закрыта дыра `/quit`: команда вместо `process::exit(0)` ставит `App::quit_requested`, и цикл выходит через `guard.restore()` (`test_slash_quit_disconnects_and_asks_to_exit`). Прежний `exit` миновал и `restore`, и `Drop` — шелл после клиента оставался в raw mode и alternate screen, без эха; тесты на таком коде молча обрезались до `running 1 test` с кодом выхода 0 |
> | panic hook | наполовину: `color_eyre::install()` (`src/main.rs`) даёт внятный репорт, отдельного хука «сначала терминал» нет — спасает именно Drop |
> | `SIGTERM`/`SIGHUP`/`SIGTSTP` | 🟡 с 2026-12-09: `SIGTERM`, `SIGHUP` и `SIGINT` обработаны — третий arm в `tokio::select!` (`src/tui.rs`, обёртка `Signals` на `tokio::signal::unix::SignalKind`) ведёт себя как `q`: шлёт `XmppCommand::Disconnect`, выходит из цикла и роняет терминал через `guard.restore()`. Проверено под настоящим pty: `INFO SIGTERM received, exiting`, код выхода 0. **`SIGTSTP`/`SIGCONT` — по-прежнему ❌**: suspend не сохраняет курсорные состояния, `kill -STOP` оставит терминал в alternate screen. `Ctrl+C` с клавиатуры — и раньше, и теперь обычная клавиша: в raw mode терминал не генерирует `SIGINT`, так что в поле ввода это символ, а не сигнал (внешний `kill -INT` — уже сигнал, он обрабатывается) |
> | Terminal capabilities | ✅ пробятся один раз, живут в `TerminalCapabilities` |
> | Лестница цвета | ✅ посчитана, ❌ не применена (см. §7.8.6) |
> | OSC 8 / 52 / 777 | 52 ✅, 777 ✅, 8 ❌ (см. §7.8.7) |
> | tracing → файл | ✅ `with_writer(Mutex<File>)` (`src/main.rs`), в терминал не пишет ничего. С 2026-12-09 файл открывается на **append** (`OpenOptions::append(true)`) и журнал переживает рестарт; раньше был `File::create` — вчерашний лог стерся бы при первом же запуске. Каждую сессию отделяет строка `=== xmpp-tui <версия> pid <pid> ===`. Ротации нет: `tracing-appender` 2026-12-09 удалён из `Cargo.toml` как неиспользуемый (он тянул в дерево лишний крейт, так и не будучи вызванным), размер растёт только вверх и чистить журнал надо руками |
> | Фильтр журнала | С 2026-12-09 приоритет такой: `--log-level` → `RUST_LOG` → `info` (`log_filter` в `src/main.rs`). То есть забытый в shell-профиле `export RUST_LOG=trace` больше не глушит `--log-level error`, а без флага `RUST_LOG` наконец работает: `RUST_LOG=error` дал 1 строку в журнале, `RUST_LOG=debug` — 51 (из них 22 `DEBUG`), пустое окружение — 9. Невалидное значение (`RUST_LOG='xmpp=[bad'`) не роняет клиент: в журнал пишется `WARN invalid RUST_LOG="xmpp=[bad": error parsing level filter…` и применяется `info`. Раньше было `EnvFilter::new(&cli.log_level)` с `default_value = "info"` — переменная `RUST_LOG` игнорировалась |
> | SIGWINCH → Resize | ✅ штатно через crossterm (`src/tui.rs`), ratatui resize при draw |
> | TestBackend + golden frames | TestBackend ✅ — `TestBackend::new` в 26 местах тестового кода `src/tui.rs` (счётчик снят с HEAD 2026-12-09; до этого в таблице стояло 17, и расходилось оно не в первый раз: число ручное и устаревает с каждым добавлением теста). Из этих 26 двух — не тесты, а вспомогательные `error_cells` и `underlined_cells`, так что проверяется не счётчик, а то, что рисующие тесты смотрят в настоящий экран: `test_chat_body_reaches_the_screen_colored`, `test_tab_bar_renders_utf8_title`, `test_typing_mark_reaches_the_frame`. Golden frames/snapshots — ❌, ни `insta`, ни `.snap`-файлов |
> | Property-тесты стейт-машины ввода | ❌ ни `proptest`, ни `quickcheck` в `Cargo.toml`. Плюс сам объект теста нет: vi-mode не реализован (`tui-textarea-2` подключён без `set_vi_mode`) |

---

## 8. Управляющий сокет (замена FIFO)

POSIX-сокет `~/.local/share/<app>/socket`:

- Принимает те же команды, что и TUI (`/say`, `/rawxml` и т.д.)
- Удобен для `events_command`-скриптов: посылают команды без fork/exec
- Не требует poll-цикла FIFO (который был в mcabber: `fifo_internal.c`)
- Формат: JSON-lines или plain text (как FIFO)

```sh
echo '/say buddy Привет из скрипта!' | socat - ~/.local/share/xmpp-tui/socket
```

> **Реальность (2026-12-09).** Сокет работает, но он **односторонний**.
>
> - Путь: `$XDG_DATA_HOME/xmpp-tui/socket` (по умолчанию
>   `~/.local/share/xmpp-tui/socket`), включается `[control] enabled = true`,
>   переопределяется `socket_path`. Висевший сокет с прошлого запуска
>   удаляется перед `bind` (`ControlServer::listen`), а при выходе файл
>   остаётся на диске — убрать его некому, следующий старт уберёт.
> - **Файл убирается только после пробы** (`socket_is_live`, 2026-12-09). До
>   этого `if path.exists() { remove_file }` не различал два совершенно разных
>   случая: мусор после убитого процесса и сокет **работающего** клиента —
>   на диске они выглядят одинаково. Второй запуск (вторая копия в worktree,
>   рестарт без убивания первого) молча отбирал управляющий канал: скрипты
>   уходили ко второму процессу, первый продолжал работать уже без сокета — и
>   ни одна сторона о потере не сообщала. Теперь сперва `connect`: отказ
>   (`ECONNREFUSED`) — файл висящий, убираем и встаём сами (обычный рестарт
>   работает как раньше); соединение принято — сокет занят, `listen` отказывает
>   ошибкой с «занят», а в журнале её печатает `main.rs` уровнем `ERROR`.
>   Проба с таймаутом 250 мс, и таймаут трактуется как «занято»: живой
>   слушатель с переполненным backlog пробу не примет, а проиграть гонку за
>   чужой файл дороже. Тесты:
>   `test_a_live_socket_is_not_stolen_from_a_running_client` (после отказа файл
>   остаётся на месте, и проба дошла до backlog первого слушателя),
>   `test_a_stale_socket_of_a_dead_client_is_replaced`.
> - Формат: **только plain text**, по одной slash-команде в строке; `#` и
>   пустые строки пропускаются. JSON-lines не реализован.
> - Команды: `/say` и `/msg` (синонимы), `/join <room> [nick]`,
>   `/leave <room>`, `/search <query>`, `/quit` (`/q`, `/exit`) →
>   `XmppCommand::Disconnect`. `/rawxml` в TUI есть с 2026-12-20, сокетом не
>   принимается: журнал пишет в буферы, а у сокета буферов нет. Тело отсюда
>   всегда личное (`type='chat'`): у сокета нет буферов — только строка, — и
>   потому нет ответа на «комната ли адресат»; в комнате говорят из TUI
>   (`groupchat: false` в `parse_command`).
> - `/quit` из сокета завершает **клиент целиком**, а не только соединение.
>   После `Disconnect` XMPP-задача возвращает `Ok(())` навсегда, её канал
>   событий закрывается, и цикл TUI по закрытому каналу выходит так же, как по
>   сигналу (`xmpp_task_gone`, `test_a_closed_event_channel_ends_the_tui`).
>   До 2026-12-09 TUI об этом не узнавал: ветка `Some(event) = recv()` при
>   закрытом канале просто отключалась, и оставалась живая мёртвая оболочка с
>   бегающим курсором, где весь ввод молча уходил в закрытый канал команд.
>   По `XmppEvent::Disconnected` цикл не выходит — его шлёт и обычный обрыв
>   потока перед переподключением (`test_a_transient_disconnect_does_not_end_the_tui`).
> - **Ответ не возвращается**: в `src/control.rs` нет ни одного `write` в
>   пользовательский стрим (единственные `write_all` — в тесте). Ошибку
>   парсинга видно только в журнале, а не в сокете, то есть «двусторонним»
>   сокет не является. Отдельной авторизации нет, но доступ к файлу сужен до
>   владельца: сразу после `bind` режим ставится в `0600`
>   (`test_socket_is_owner_only`). До 2026-12-09 файл создавался как
>   `0777 & ~umask`, и при umask `002` этого хватало всей группе процесса,
>   чтобы отправлять сообщения от имени пользователя.
> - `socat`-пример из блока выше коррективен ровно в части «ушло и
>   промолчало».

---

## 9. Оценка и вехи (пересмотр)

MAM + Stream Management переведены из «открытых решений» в обязательные.
SASL-механизмы расширены.

| Работа | PM | Изменение |
|---|---|---|---|
| XMPP-ядро: SASL (все 6 мех.), TLS, станзы, SM, reconnect, деградация | 4–5 | +0.5 (SASL: SCRAM, EXTERNAL, ANONYMOUS + SM) |
| Ростер/присутствие/MUC/caps/carbons/receipts/chat states | 2–2.5 | — |
| **MAM (XEP-0313)** | **1–1.5** | **Новое: обязательное** |
| **Secret Storage: D-Bus + builtin** | **0.5–0.8** | **Новое** |
| Конфиг: схема, strict-валидация, round-trip, theme/keymap | 1.5–2 | — |
| История: схема, FTS, экспорт, retention | 1.5–2 | — |
| Миграция: фреймворк + адаптер mcabber (включая секреты) | 1–1.5 | — |
| TUI-ядро: рендер-планировщик, vi-ввод, мышь, темы, hotlist | 3.5–4.5 | +0.5 (hotlist, tab-bar, search UI) |
| Крипто: OpenPGP XEP-0027 + OMEMO | 2–3 | — (OTR исключён) |
| Interop-матрица, юнит-тесты, обкатка | 3–3.5 | +0.5 (тесты SM + MAM + SASL + secret store) |
| **Итого** | **20–26.3** | **+3–4.3 PM** |

### Вехи

| Веха | PM | Что даёт |
|---|---|---|
| **M0** | 2.5 | Соединение, TLS, SASL (PLAIN+SCRAM-SHA-1), 1-на-1, ростер, примитивный TUI (лог + ввод) |
| **M1** | 5 | SQLite-история + MAM-backfill + Stream Management + конфиг со схемой. Проект **лучше mcabber** |
| **M2** | 10 | MUC, carbons, receipts, OpenPGP, управляющий сокет, темы, hotlist, tab-bar, `/search` |
| **M3** | 19.5–25.5 | OMEMO, адаптеры миграции (Profanity, Gajim…), межкомнатные ссылки, обкатка |

**M1 — точка архитектурного превосходства над mcabber.** Включает:
- Работающий MAM-backfill (в mcabber нет)
- Stream Management с resume (в mcabber нет)
- FTS5-поиск по истории (в mcabber нет)
- TOML-конфиг с валидацией (в mcabber silent errors)
- Мигрированные 11 лет переписки

> **Фактический статус вех (2026-12-09, HEAD ветки `feat/tab-bar`).** Оценки в PM
> оставлены как исторический артефакт планирования; ниже — что из заявленного
> действительно в коде (детали и доказательства — в разделах на них).
>
> | Веха | Статус | Что не доехало |
> |---|---|---|
> | **M0** | ✅ | — (соединение, TLS на `ring`, SASL через tokio-xmpp, 1-на-1, ростер, TUI) |
> | **M1** | 🟡 ~90 % | дедупликация истории ✅ с 2026-12-09 (`message_ids` + `insert_with_ids`, §5, включая миграцию уже накопленных дублей), resume SM через рестарт ❌ и недостижим штатными средствами (`stream_state` пуста, `previd` наружу не отдаётся, §3.4) — окно офлайна закрыто MAM-докачкой от последнего сохранённого (§3.3), «мигрированные 11 лет» ❌ (§6). `mam.log_muc` доехал 2026-12-09 — комнатные сообщения пишутся в историю только по нему (`stores_in_history`) |
> | **M2** | 🟡 ~75 % | hotlist ✅ с 2026-12-20 (`BufferKind::Hotlist` — вкладка списка непрочитанного, строка на буфер, `Enter`/клик открывают разговор; уровня важности нет — только счётчик), XEP-0249 invite/OGTags в MUC ❌ (0 вхождений); `affiliation`/`role` с 2026-12-09 доезжают до `Occupant` (`src/tui.rs`) и печатаются в `/occupants`, но это атрибуты входящего `<item>`, а не дисковая карта комнаты и не админ-команды, OpenPGP сделано как XEP-0373, а не XEP-0027 (§4а), причём подпись входящих начала **проверяться** только с 2026-12-09: `ox_key_cache` не заполнял никто, `OxManager::verify` не вызывался ни разу, а строки «🔑 … signed» / «⚠ … INVALID» в статус-буфере были недостижимы (ключ теперь берётся из PEP-уведомления — `extract_pep_public_key`, `cache_pep_key`), сокет односторонний (§8) |
> | **M3** | 🔴 ~5 % | OMEMO — 395 строк `src/omemo.rs` без единого вызова, адаптеры миграции ❌, межкомнатные ссылки ❌ (OSC 8 нет) |
>
> То есть «точка архитектурного превосходства над mcabber» достигнута
> почти целиком: MAM-backfill, дедупликация истории, FTS5 и strict-конфиг — да.
> Не хватает одного из четырёх заявленных в M1 пунктов — resume SM через
> рестарт, и он упирается не в лень, а в `pub(super)` у `tokio-xmpp` (§3.4).
> Исходная аргументация §10 («без MAM/SM `dedup` бесполезен») теперь замкнута в
> той части, которая зависела от клиента: MAM есть, дедуп есть, и именно дедуп
> делает повторяющуюся MAM-докачку безопасной.

---

## 10. Открытые решения (ЗАКРЫТЫ)

Решения, бывшие открытыми в v1, теперь закрыты на основе исследований:

| Вопрос | Решение | Обоснование |
|---|---|---|
| **MAM (XEP-0313)** + **SM (XEP-0198)** | **Обязательны, входят в M1** | Без них `dedup` бесполезен, carbons дублируют, reconnect теряет историю. Пользователь явно потребовал MAM |
| **OTR vs OMEMO** | OMEMO приоритет; OTR — только если FFI-затраты оправданы | OTR морально мёртв, no rust-реализации, FFI. OMEMO — современный E2EE |
| **Управляющий сокет** | **Да, POSIX-сокет** | FIFO mcabber работает, но сокет удобнее: двусторонний, авторизация, не требует poll |
| **MUC** | **Полной мерой** (occupants, affiliations, XEP-0249 invite, OGTags) | Без этого «нормальный клиент» не получается |
| **Судьба 34 МБ корпуса** | Обезличить и включить в тесты | Иначе миграция не тестируется на реальных данных |

> **Что из «закрытого» закрыто кодом (2026-12-09).** Решения как решения
> действительно не открыты — они реализованы либо явно отменены, кроме трёх
> строк: **MUC «полной мерой»** — сделано меньше половины: список участников с
> `affiliation`/`role`/jid и тип буфера `Muc` есть с 2026-12-09, но ни
> invites (XEP-0249), ни OGTags, ни админ-действий (`/ban`, `/voice`), ни
> presence-статуса участника; **34 МБ корпуса** — в тесты не включены, потому что
> нечего тестировать (§6); **OMEMO как приоритет** — приоритет остался на
> бумаге, в рантайме OMEMO нет (§1а, M3). Строка про MAM/SM и «`dedup`
> бесполезен» описывает мотивацию, а не текущее состояние: дедуп сделан
> 2026-12-09 (§5), а resume SM — нет (§3.4).

---

## Приложение А. Карта опций (пересмотр)

Основа — 112 опций mcabber, перегруппированы в секции конфига.
Ключевые изменения:

- **Удалены:** `modules_dir`, `otr`-опции, `password` (plaintext), `fifo_*`,
  `ssl`/`tls` (заменены на `tls = "required|opportunistic|disabled"`),
  `password_eval` (→ `password_command`).
- **Добавлены:** `sasl_mechanisms`, `sm.*`, `mam.*`, `search.*`,
  `socket_path`, `history_search`, `tab_bar.enabled`.
- **Добавлены `[secrets]`:** `store` (auto/dbus/builtin), `builtin_master_command`.
  Пароли в конфиге — только `@dbus:...`, `@builtin:...`, или `password_command`.
- **Добавлены `[ui.mouse]`:** `enable`, `scroll_lines`, `right_click`, `drag_roster`,
  `url_cmd`.
- **Переименованы:** `beep_on_message` → `events.sound`,
  `clear_unread_on_carbon` → `history.deduplicate_carbons`.

Полная карта — в отдельном файле `docs/design/OPTIONS.md` (создаётся при
имплементации §4).

> **Реальность (2026-12-09).** `docs/design/OPTIONS.md` **создан** — и
> именно в нём теперь истина в последней инстанции; этот список оставлен как
> план, ниже — чем он разошёлся со схемой.
>
> | Пункт плана | В схеме |
> |---|---|
> | Удалены `password` (plaintext) | ✅ поля `password` нет, пароль только через `password_command` (`@dbus:` / `@builtin:` / argv) |
> | Удалены `fifo_*` | ✅ вместо них `[control] enabled` + `socket_path` |
> | `ssl`/`tls` → `tls = "required\|opportunistic\|disabled"` | ✅ ровно так, лежит в `[account.network]` — и с 2026-12-09 читается: `required`/`opportunistic` → `Client::new_starttls`, `disabled` → `Client::new_plaintext` |
> | Добавлены `sasl_mechanisms`, `sm.*`, `mam.*`, `socket_path`, `tab_bar.enabled` | 🟡 `mam.*` (включая `log_muc`), `socket_path`, `tab_bar.enabled` — присутствуют и читаются. `sasl_mechanisms` и `sm.*` из схемы **удалены** 2026-12-09: соблюдения от `tokio-xmpp` не выпросить, а врать дальше было хуже, чем молчать; `[account.auth]`/`[account.sm]` теперь — `unknown field` на старте |
> | Добавлены `search.*`, `history_search` | ❌ таких секций/ключей нет; `/search` есть как команда, настроек поиска — нет |
> | `[ui.mouse]: enable`, `right_click`, `drag_roster`, `url_cmd` | реальные имена — `enabled`, `right_click_menu`, `url_open_cmd`. `drag_roster` **нет** ни в схеме, ни в коде; `url_open_cmd` игнорируется (§7.6) |
> | `beep_on_message` → `events.sound` | ❌ секции `[events]` не существует, `[history]` тоже. Звука в клиенте нет вообще: `beep`/BEL — 0 вхождений; уведомления только OSC 777 (§7.8.7) |
> | `clear_unread_on_carbon` → `history.deduplicate_carbons` | 🟡 ключа нет и не предвидится; сам dedup carbons сделан 2026-12-09, но не ключом, а дедупом по `message_ids` (§5): carbon-копия, несущая тот же `@id`, в базу не попадает. Сбрасывать `unread` при carbon'е (`clear_unread_on_carbon` в чистом виде) по-прежнему нечем — см. `src/buffer.rs` (`push_message` гасит счётчик только на `activate`) |
>
> Итого из 112 опций mcabber до живой схемы дожило **32** ключа (полный
> перечень — OPTIONS.md §4–§7). К 2026-12-09 трое из них вычеркнуты как
> невыполнимые (`auth.sasl_mechanisms`, `sm.enabled`, `sm.max_resume_time`) —
> осталось **29**, и вхолостую парсятся только **2**. «Горький пункт» прошлой
> ревизии — `tls`, который читался «ровно как `sasl_mechanisms`, то есть никак», —
> прочитан: политика транспорта применяется в `build_client`, а `opportunistic`
> вдобавок объявляет себя в статус-буфере, потому что физически им не является.

---

## Приложение Б. Источники фактов v2

| Факт | Как получен |
|---|---|
| Негативный фидбэк mcabber (8 категорий) | sim-im KB `research/mcabber-negative-feedback` — анализ issues/reddit/HN |
| Негативный фидбэк Poezio (12 категорий) | sim-im KB `research/poezio-negative-feedback` — issues + community |
| Архитектура WeeChat: hook-система, буферы | sim-im KB `research/weechat-architecture` — код + take/don't take |
| SASL-механизмы (6 шт.) | RFC 6120 §6 + обзор серверов (ejabberd, prosody, openfire) |
| MAM + SM обязательность | XEP-0313, XEP-0198; пользовательское требование |
| LOC mcabber, 38 команд, 112 опций | Git HEAD 58c5d13, см. v1 Приложение Б |
| Формат histo/, корпус 34 МБ | `histolog.c:152` + awk-сканирование 2 265 файлов |
| Secret Service D-Bus API | freedesktop.org Secret Storage spec + `zbus` docs |
| Argon2id параметры | RFC 9106 + рекомендации OWASP (mem=64MB, time=3, par=4) |
| Mouse support design | crossterm `MouseEvent` docs + ratatui event handling patterns + terminal behaviour (Kitty, WezTerm, iTerm2) |

> Поправка к строке про Argon2id: это **источник нормы**, а не описание
> кода. Фактически применяются дефолты крейта (19 MiB / 2 / 1) — см. §4а.

### Источники фактов блока «Реальность» (2026-12-09)

Все утверждения выше получены одним из четырёх способов; ни одно не взято «на
глазок».

| Способ | Что им установлено |
|---|---|
| `grep` по `src/` (счётчик вхождений символа/поля) | «парсится, но игнорируется» для ключей из переписи; `SPELLLANG`, OSC 8 (`Hyperlink`/`osc8`) = **0** вхождений; `set_permissions` = **6** (три рабочих вызова: сокет в `control.rs`, `write_private` и
`tighten_private` в `src/secret.rs`; по одному в тестах `secret.rs` и
`openpgp.rs`, ещё один — в doc-комментарии) — раньше было 0; сигналы: `SignalKind` = **4** (`src/tui.rs`, SIGHUP/SIGINT/SIGTERM) — раньше тоже 0; `affiliation` = **21** строка в `src/xmpp.rs` + `src/tui.rs` (до 2026-12-09 — 0: роли участников теперь доезжают до `/occupants`); `hotlist` = **98** вхождений в `src/` (57 — `buffer.rs`, 10 — `app/mod.rs`, по 3 — `app/commands.rs` и `ui/mod.rs`, ещё 25 — тесты): с 2026-12-20 это реализация вкладки `BufferKind::Hotlist`, а не только doc-комментарий; `add_word` с 2026-12-20 вызывается из TUI — пунктом контекстного меню `Add to dictionary` (`execute_menu_action` в `src/ui/mod.rs`), помимо тестов; `suggestions` с того же дня вызывается из TUI тем же меню — пунктом `Suggest fixes` (до этого — 0 вызовов из интерфейса при живых тестах); `store_incoming`/`store_outgoing` = **2** и это имена двух тестов, самих функций с 2026-12-09 нет — вся запись идёт через единственную `store_message` (**19** вхождений в `src/xmpp.rs`); `set_stanza_id`/`set_mam_id` из `xmpp.rs` по-прежнему не зовутся (их роль с 2026-12-09 исполняет `insert_with_ids` → `register_id`), в `src/` от них 3 вхождения: два определения и один тест истории; ни `proptest`, ни `insta` в `Cargo.toml` (три совпадения `insta` в `src/` — подстроки слова `install`) |
| Чтение кода (`src/*.rs`) | порядок D-Bus-вызовов, побайтовый layout `secrets.enc`, схема SQLite, набор slash-команд, обработчики мыши (`handle_mouse`, `src/tui.rs`), `TerminalCapabilities` |
| Источники крейтов (registry-sources crates.io) | дефолты `argon2` 0.5.3 (`Params::DEFAULT_M_COST = 19456` KiB, `T_COST = 2`, `P_COST = 1`, `Algorithm::Argon2id` по `#[default]`), пути поиска словарей `zspell` + env `HUNSPELL_DICTIONARIES`, публичность `Signal::poll_recv` в `tokio` 1.54.1 (`signal/unix.rs:482`) — на ней держится `Signals::recv` без лезания в приватные `unix_future` |
| Прогон бинаря | валидность примера конфига из §4 и `OPTIONS.md` §8 (`--config`, `HOME`/`XDG_STATE_HOME` в песочнице), текст serde-ошибки на неизвестном ключе, отсутствие файла `secrets.enc` до первой записи; append-журнал (три запуска → 21 строка и три разделителя сессий), таблица «строк в журнале» для `RUST_LOG=error/debug/пусто`, `WARN invalid RUST_LOG=…` на мусорном фильтре, и **`SIGTERM` под настоящим pty** (`socat pty` → `kill -TERM`): `INFO SIGTERM received, exiting`, код выхода 0, последовательности `ESC[?1049h`/`ESC[?1049l` сбалансированы. Замерялось `target/debug/xmpp-tui` после `cargo build` — `cargo test` бинарь не обновляет, первый замер дал устаревший файл |

Версии зависимостей взяты из `Cargo.lock` (`ratatui 0.30.2`, `crossterm
0.29.0`, `tokio 1.54.1`, `tokio-xmpp 6.0.0`, `zbus 6.6.0`, `rusqlite 0.34.0`,
`zspell 0.5.5`, `pgp 0.21.1`, `argon2 0.5.3`); объёмы кода — `wc -l src/*.rs`
на текущем HEAD ветки `feat/tab-bar` (18 067 строк, 516 тестов: 504 в lib +
12 в `main.rs`). Номера строк в цитатах расходятся с каждым пакетом правок —
при расхождении ориентируйтесь на имя функции, а не на номер.
