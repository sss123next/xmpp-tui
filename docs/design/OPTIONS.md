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
| Уровень журнала | `--log-level <LEVEL>`, по умолчанию `info` (`trace`/`debug`/`info`/`warn`/`error`) |
| Файл журнала | `$XDG_STATE_HOME/xmpp-tui/xmpp-tui.log`, иначе `$HOME/.local/state/xmpp-tui/xmpp-tui.log` |
| База истории | `$XDG_CONFIG_HOME/xmpp-tui/history.db` (`history::History::open`) — **note: в конфиг-директории, не в data/state** |
| Builtin-секреты | `$XDG_DATA_HOME/xmpp-tui/secrets.enc`, иначе `$HOME/.local/share/xmpp-tui/secrets.enc` |
| Управляющий сокет | `$XDG_DATA_HOME/xmpp-tui/socket` (`control::default_socket_path`) |
| Пользовательский словарь | `$XDG_DATA_HOME/xmpp-tui/dictionary.aff` (`spell::SpellChecker::new`) |

Если конфиг не найден — клиент печатает подсказку и выходит с кодом 1, не паникует.

---

## 2. Strict-валидация

Все 10 структур конфига помечены `#[serde(deny_unknown_fields)]`. Неизвестный
ключ — **фатальная ошибка старта**, не предупреждение:

```
0: Config parse error in "/tmp/doc4.toml": TOML parse error at line 2, column 1
     |
   2 | id               = "priv"
     | ^^
     unknown field `id`, expected one of `jid`, `password_command`, `resource`,
     `nick`, `network`, `auth`, `mam`, `sm`, `openpgp`
```

Подсказок по Левенштейну **нет** — serde перечисляет допустимые поля как есть.
Утверждение о «Levenshtein-подсказке» из раннего дизайна реализовано не было.

---

## 3. Корень

```toml
[ui]       # необязателен
[control]  # необязателен
[secrets]  # необязателен
[[account]] # массив; минимум один, иначе паника на account[0]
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
| `mouse.enabled` | `bool` | `true` | читается (`terminal.rs`: включение мыши crossterm) |
| `mouse.scroll_lines` | `u16` | `3` | читается; `max(1)` при применении |
| `mouse.right_click_menu` | `bool` | `true` | читается; контекстное меню по правому клику |
| `mouse.url_open_cmd` | `Vec<String>` | `[]` | **не читается** — «Open in Browser» из контекстного меню хардкодит `xdg-open` (Linux/прочее) или `open` (macOS): `open_url` в `src/tui.rs`. Настроить браузер нельзя |
| `spelling.enabled` | `bool` | `false` | читается |
| `spelling.lang` | `String` | `"en_US"` | читается; при отсутствии словаря — warn и проверка молча выключается |
| `spelling.check_commands` | `bool` | `false` | читается |
| `spelling.custom_dict` | `bool` | `true` | **не читается** — `main.rs` передаёт в `SpellChecker::new` путь `None`, а spell.rs сам подставляет путь по умолчанию. Пользовательский словарь подключается независимо от значения флага |

Секции `[ui.tab_bar]`, `[ui.mouse]`, `[ui.spelling]` — вложенные таблицы, не
префиксные ключи вида `mouse = true`.

## 5. `[control]`

| Ключ | Тип | По умолчанию | Статус |
|---|---|---|---|
| `enabled` | `bool` | `false` | читается |
| `socket_path` | `String?` | `null` → `$XDG_DATA_HOME/xmpp-tui/socket` | читается |

Протокол сокета — текстовые slash-команды: `/say`, `/msg`, `/join`, `/leave`,
`/search`, `/quit` (`/q`, `/exit`). См. `src/control.rs`.

## 6. `[secrets]`

| Ключ | Тип | По умолчанию | Статус |
|---|---|---|---|
| `store` | `String` | `"auto"` | читается: `auto` \| `dbus` \| `builtin` \| прочее = «ни один бэкенд» |
| `builtin_master_command` | `Vec<String>` | `[]` | читается, только для `builtin`/`auto` без D-Bus |

Поведение при `store = "auto"` без D-Bus и при `builtin_master_command = []`
описано в [`CLIENT.md`](CLIENT.md) §4а — там же задокументирован ловушка с
первым запуском.

## 7. `[[account]]`

Обязательные поля: `jid`, `password_command`. **Полей `id`, `priority`,
`priority_away`, `password`, `pgp_passphrase` в схеме нет.**

| Ключ | Тип | По умолчанию | Статус |
|---|---|---|---|
| `jid` | `String` | — (обязателен) | читается |
| `password_command` | `Vec<String>` | — (обязателен) | читается; один элемент с `@` → `SecretRef`, иначе argv-команда |
| `resource` | `String?` | `null` | читается |
| `nick` | `String?` | `null` | читается (MUC nick) |
| `network.server` | `String?` | `null` | **не читается** — адрес берётся из XMPP-SRV по домену JID |
| `network.port` | `u16?` | `null` | **не читается** |
| `network.tls` | `"required"`\|`"opportunistic"`\|`"disabled"` | `"required"` | **не читается** — `TlsPolicy` десериализуется и больше не нужен: за пределами `config.rs` поле `account.network` не обращается ни разу. Режим TLS задаётся фичами `tokio-xmpp` в `Cargo.toml` (`direct-tls`, `starttls`), поэтому `tls = "disabled"` соединения не отключит |
| `auth.sasl_mechanisms` | `Vec<String>` | `["scram-sha-256","scram-sha-1","plain"]` | **не читается** — механизм выбирает tokio-xmpp по объявленным сервером |
| `mam.enabled` | `bool` | `true` | читается |
| `mam.max_stanzas` | `u32` | `1000` | читается; `0` = без RSM-пагинации |
| `mam.since` | `String?` | `null` | читается (ISO-8601, начало окна backfill) |
| `mam.log_muc` | `bool` | `false` | **не читается** — упоминается только в doc-комментарии `xmpp.rs` |
| `sm.enabled` | `bool` | `true` | **не читается** — SM включает tokio-xmpp, если поддерживает сервер |
| `sm.max_resume_time` | `u32?` | `null` | **не читается** |
| `openpgp.enabled` | `bool` | `false` | читается (`XEP-0373`) |
| `openpgp.auto_publish` | `bool` | `false` | читается — публикация ключа через PEP при коннекте |

Вложенные секции аккаунта называются **без имени аккаунта**: `[account.network]`,
`[account.auth]`, `[account.mam]`, `[account.sm]`, `[account.openpgp]`. Вариант
`[account.priv.auth]` из раннего дизайна — ошибка в схеме (`id` ведь тоже нет).
Несколько аккаунтов в конфиге парсятся, но клиент работает с **первым**.

---

## 8. Полный валидный пример

```toml
[ui]
theme = "edge"
send_mood = false

[ui.tab_bar]
enabled = true

[ui.mouse]
enabled = true
scroll_lines = 3
right_click_menu = true
url_open_cmd = ["xdg-open", "{url}"]   # принято, но не используется

[ui.spelling]
enabled = false
lang = "en_US"
custom_dict = true                     # принято, но не используется
check_commands = false

[control]
enabled = false

[secrets]
store = "auto"
builtin_master_command = ["secret-tool", "lookup", "xmpp-tui", "master"]

[[account]]
jid = "user@example.org"
password_command = ["secret-tool", "lookup", "xmpp", "user@example.org"]
resource = "laptop"
nick = "sss"

[account.network]
tls = "required"                       # принято, не используется

[account.auth]
sasl_mechanisms = ["scram-sha-256", "scram-sha-1", "plain"]   # принято, не используется

[account.mam]
enabled = true
max_stanzas = 1000
since = "2020-01-01"
log_muc = false                        # принято, не используется

[account.sm]
enabled = true                         # принято, не используется
max_resume_time = 600                  # принято, не используется

[account.openpgp]
enabled = false
auto_publish = false
```

Минимум, достаточный для запуска:

```toml
[[account]]
jid = "user@example.org"
password_command = ["secret-tool", "lookup", "xmpp", "user"]
```

---

## 9. Проверка примера

Пример выше прогнан реальным бинарём (`--config`, конфиг валиден, дальше он
падает на отсутствующем tty — это ожидаемо):

```
$ timeout 20 env -u DBUS_SESSION_BUS_ADDRESS HOME=/tmp/xtui-dochk \
    XDG_STATE_HOME=/tmp/xtui-dochk/state \
    /tmp/xmpp-tui-target/debug/xmpp-tui --config /tmp/xtui-dochk/full.toml
# $XDG_STATE_HOME/xmpp-tui/xmpp-tui.log:
2026-12-09T07:32:07.265315Z  INFO Loaded 1 account(s)
2026-12-09T07:32:07.267536Z  INFO History store opened
2026-12-09T07:32:07.267579Z  WARN No secret store available — passwords from password_command only
2026-12-09T07:32:07.269886Z  INFO Connecting as user@example.org
```

---

## 10. Чинить или терпеть

Итог переписи: **32** листа опции в схеме (`AccountConfig`+`UiConfig`+ … без
4 секционных полей корня), из них **23 читаются** и **9 игнорируются**:

`ui.mouse.url_open_cmd` · `ui.spelling.custom_dict` ·
`account.network.server` · `account.network.port` · `account.network.tls` ·
`account.auth.sasl_mechanisms` · `account.mam.log_muc` · `account.sm.enabled` ·
`account.sm.max_resume_time`

`ui.roster_width` из списка выбыл 2026-12-09 — применяется.

Хуже всех `network.tls`: он единственный из списка обещает **безопасность**.
Конфиг с `tls = "disabled"` пройдёт strict-валидацию и будет молча шифровать
как раньше — человек, который отключил TLS осознанно (отладка через локальный
прокси), получит не то, что заказал, а человек, который поверил, что политика
работает, проверит это слишком поздно.

Ключи со статусом **не читается** — не выдумки документатора, а живой конфиг-API:
сердитый пользователь уже может выставить `sasl_mechanisms = ["plain"]`,
получить ноль эффекта и написать issue. Два варианта, оба честные:

1. **Реализовать** — `network.server/port`, `auth.sasl_mechanisms` дают
   измеримую пользу; `url_open_cmd` и `custom_dict` дёшевы.
2. **Удалить из схемы** — тогда unknown key ловится на старте, а не тишиной.

Худший вариант — оставить как есть и помалкивать.
