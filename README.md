> **Язык:** русский | [简体中文](README.zh-CN.md)

# xmpp-tui

**Терминальный XMPP-клиент на Rust.** Замена mcabber с архитектурой,
рассчитанной на современный XMPP.

Статус: **работающий клиент** (декабрь 2026).
100 912 строк Rust (55 755 — тесты), 1997 тестов, FTS5-поиск,
MAM, OpenPGP (XEP-0373).

## Установка

```sh
# Рекомендовано: установка из репозитория
nix profile install github:sss123next/xmpp-tui

# Локально после клонирования
cd xmpp-tui && nix profile install .

# Сборка без установки (dev-режим)
nix develop --command cargo build --release
```

## Быстрый старт

Конфиг — `$XDG_CONFIG_HOME/xmpp-tui/config.toml`:

```toml
[[account]]
jid              = "user@example.org"
password_command = ["secret-tool", "lookup", "xmpp", "user@example.org"]
resource         = "laptop"
nick             = "sss"
```

Запуск: `xmpp-tui`. Полный аннотированный конфиг (67 ключей) —
[`xmpp-tui.example.toml`](xmpp-tui.example.toml), он же `/config example` в клиенте
и `xmpp-tui config-example` снаружи.

Без secret-tool: `xmpp-tui secret set password` (значение из stdin),
`password_command = ["@builtin:password"]`.

## Возможности

**Соединение и надёжность**
- TLS (rustls) с TOFU и закреплением сертификатов, SRV-поиск, авто-реконнект
- Докачка офлайн-окна после обрыва через MAM
- Stream Management: SM-resume заблокирован `tokio-xmpp` — детали в [ARCHITECTURE.md](docs/ARCHITECTURE.md)

**История и поиск**
- SQLite (WAL) + FTS5: `/search` по сотням тысяч сообщений за миллисекунды
- Дедупликация копий (Carbons, MAM, XEP-0359)
- MAM (XEP-0313): `/mam history`, `/mam fillgaps [--force]`, автоподгрузка при скролле

**Шифрование 1-на-1** — OpenPGP (XEP-0373)
- Подпись всех исходящих; режимы `off` / `auto` / `always`
- TOFU для ключей собеседников, `/ox key` для проверки отпечатка
- `/ox export --self|--secret` (совместимо с `gpg`), `/ox import`
- Публикация и получение ключа через PEP (`/ox fetch`)
- Комнаты не шифруются; OMEMO не подключён

**Комнаты (MUC)**
- Участники (`/occupants`), тема, смена ника (XEP-0045), закладки (XEP-0402)
- Личные сообщения участникам — в отдельных вкладках
- `/whois` без станций на сервер; состав и тема — в заголовке буфера

**Файлы**
- HTTP Upload (XEP-0363), SOCKS5 Bytestreams (XEP-0065), IBB (XEP-0047)
- `/ft upload`, `/ft s5b`, `/ft ibb`, `/ft s5b-proxy`, `/ft status`
- Входящие S5B по умолчанию отклоняются (`FT_S5B_ACCEPT`)

**Интерфейс**
- Табы, хотлист, темы (`/theme`), сворачиваемые группы ростера
- Контекстное меню (правый клик / `Menu`), мышь, `Ctrl+F` по буферу
- Индикатор «печатает», тосты (комната — только на обращение)
- Spell-check с подсказками из меню
- Пароли: D-Bus Secret Service или builtin (AES-256-GCM + Argon2id)
- `/help` с 43 темами, включая понятия XMPP
- Язык интерфейса: `/lang ru|en|zh` (или `auto`); gettext вшит в бинарник

## Управление

Базовые клавиши. Полная таблица — [`docs/USAGE.md`](docs/USAGE.md) или `/help`.

| Клавиша | Действие |
|---|---|
| `Enter` | отправить / выполнить команду |
| `Esc` | поле ввода ↔ ростер |
| `Up` / `Down` | история ввода; в ростере — шаг по списку |
| `PageUp` / `PageDown` | скролл ленты (на границах — подгрузка архива) |
| `Ctrl+PageUp` / `Ctrl+PageDown` | предыдущий / следующий буфер |
| `Tab` / `Shift+Tab` | автодополнение (команды, ники, JID, пути) |
| `Ctrl+F` | поиск по буферу |
| `Menu` / `F10` | контекстное меню |
| `q` (пустой ввод) или `/quit` | выход |

> `Ctrl+C` не завершает клиент (raw mode). Штатный выход — `q` или `/quit`.

## Конфигурация

Строгий TOML: неизвестный ключ — ошибка старта. Полный разбор опций —
[`docs/design/OPTIONS.md`](docs/design/OPTIONS.md).

## Документация

| Раздел | О чём |
|---|---|
| [docs/USAGE.md](docs/USAGE.md) | Руководство пользователя: сценарии, команды, клавиши |
| [docs/SCREENSHOTS.md](docs/SCREENSHOTS.md) | Скриншоты интерфейса (запись с симуляционного стенда) |
| [xmpp-tui.example.toml](xmpp-tui.example.toml) | Полный аннотированный конфиг |
| [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | Внутреннее устройство, стек, вехи |
| [docs/design/CLIENT.md](docs/design/CLIENT.md) | Дизайн-документ: протокольное ядро, хранилище, секреты |
| [docs/design/THEMES.md](docs/design/THEMES.md) | Цвета и устройство тем |
| [docs/design/FILE_TRANSFER.md](docs/design/FILE_TRANSFER.md) | Архитектура файлообмена |
| [docs/design/OPTIONS.md](docs/design/OPTIONS.md) | Карта всех ключей конфигурации |
| [docs/testing.md](docs/testing.md) | Тесты, симуляционный стенд |
| [DEVELOPMENT.md](DEVELOPMENT.md) | TDD-цикл, линтер, коммиты |

## Тесты

```sh
CARGO_TARGET_DIR=/tmp/xmpp-tui-target nix develop --command cargo test
```

1997 тестов зелёные без сервера и сети (1974 lib + 23 binary;
4 `#[ignore]` — замеры времени). Живой протокол — симуляционный стенд:
ejabberd/Prosody, TLS на собственном УЦ, скриптованный пир
([docs/testing.md](docs/testing.md)).

## Исследовательские материалы

[`research/`](research/) — документы предпроектного исследования, симуляционный
стенд (67 сценариев), исходники mcabber/weechat/irssi/poezio для анализа (**не в VCS**).

## Благодарности

**смаке** и **трастпонт** — за предоставленные вычислительные мощности.

## Лицензия

GNU General Public License v3.0 — [`LICENSE`](LICENSE).
