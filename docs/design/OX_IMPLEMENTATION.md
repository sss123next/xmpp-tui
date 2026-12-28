> Язык:**русский** | [简体中文](OX_IMPLEMENTATION.zh-CN.md)

# OX (OpenPGP for XMPP, XEP-0373) — план реализации

> Пункты 1-5 отсюда разобраны; имена файлов с тех пор переехали
> (`src/openpgp.rs` → `src/xep_0373.rs`, `src/tui.rs` → `src/ui/`,
> `src/xmpp.rs` → `src/xmpp/`). Шифрование тела и хранение чужих ключей
> расписаны в [`OX_ENCRYPTION_PLAN.md`](OX_ENCRYPTION_PLAN.md).
>
> **Статус (2026-12-28): файл — исторический план, `/ox` реализован целиком.**
> Подкоманды сейчас (`parse_ox_sub`, `src/app/commands.rs`): `status`,
> `publish`, `fingerprint`, `keys`, `help`, `fetch <jid>`, `key <jid>`,
> `import <файл> [jid]` и `import --secret [--force] <файл>`,
> `export [jid] <файл>` и `export --self|--secret <файл>`, `trust <jid>`,
> `forget <jid>`, `republish <jid>`, `encrypt off|auto|always [jid]` /
> `encrypt reset <jid>`. Экспорт/импорт ключей в форматах gpg — своих и
> чужих, секретов не стесняясь, — доехали коммитом `82f05f4`, прикрытие —
> сценарий `p36-ox-keyring`. Двусторонний signcrypt с TOFU — в
> `OX_ENCRYPTION_PLAN.md`. Строки «сейчас нет команды /ox» ниже — состояние
> на день написания плана.

## Текущее состояние

Уже реализовано:
- `src/openpgp.rs` — генерация ключей Ed25519+X25519, detached-подпись/верификация,
  парсинг PEP-уведомлений о публичных ключах, построение `<openpgp>` payload
- `src/xmpp.rs` — инициализация OX при коннекте (если `enabled=true`), автоматическая
  публикация ключа через PEP, подпись исходящих (`send_message` → `body_message`),
  верификация входящих (проверка OX payload), кэш ключей `HashMap<BareJid, String>`
- `src/tui.rs` — обработка событий `OxSignature` и `OxStatus`, отображение 🔑 в
  статус-баре, статусные строки «🔑 nick signed» / «⚠ OX signature INVALID»

Что нужно доработать:

### 1. TUI-команда `/ox`

Сейчас нет никакой команды для управления OX из TUI. Пользователь не может:
- Увидеть свой отпечаток (fingerprint)
- Опубликовать ключ принудительно
- Посмотреть, у кого из контактов есть кэшированный ключ
- Узнать статус OX (включён ли, сгенерирован ли ключ)

**Проект:**
```
/ox                        → краткий статус (on/off, fpr, N ключей в кэше)
/ox status                 → полный статус
/ox publish                → опубликовать ключ через PEP (XmppCommand::PublishOxKey)
/ox fingerprint            → показать свой отпечаток
/ox key [jid]              → показать кэшированный ключ контакта (или все ключи)
```

Реализация:
- Добавить ветку `"/ox"` в `handle_command` (tui.rs)
- Использовать `app.ox_active` и новый `app.ox_fingerprint: Option<String>`
- Для `publish` — отправить `XmppCommand::PublishOxKey`
- Для `key` — хранить кол-во ключей в `App`, получать из TUI через событие
  (новое `XmppEvent::OxKeyCacheSize(usize)`)
- Добавить в `COMMAND_HELP`

### 2. Визуальный индикатор подписи на сообщениях

Сейчас OX-статус сообщения выводится отдельной строкой в статус-буфер:
«🔑 alice signed (OX v4: A1B2…)». Само сообщение в чате никак не помечено.
Строка статуса и сообщение могут разъехаться при скролле.

**Проект:**
- Хранить `signed: Option<bool>` на `Line` или уровне `Message` буфера
- В `push_message` принимать опциональный признак подписи
- При отрисовке показывать `🔑 ` перед телом подписанного сообщения,
  `⚠ ` перед сообщением с невалидной подписью

**Изменения:**
- `Buffer::push_message` и `push_line` — расширить сигнатуру
- `XmppEvent::OwnMessage` и `XmppEvent::Message` — нести признак OX
- В `handle_event` tui.rs — пробрасывать OX-статус в сообщение

### 3. Просмотр кэша ключей из TUI

`ox_key_cache` сейчас — чёрный ящик. Пользователь не знает, у кого из
контактов уже есть ключ.

**Проект:**
- Новое событие `XmppEvent::OxKeyCached { jid: String, fingerprint: String }`
  при каждом пополнении кэша
- `App.ox_cached_keys: Vec<(String, String)>` для хранения
- `/ox keys` или `/ox key` без JID — показать все
- `/ox key <jid>` — показать конкретный

### 4. Тесты

**Уровень openpgp.rs** (уже есть ~12 тестов):
- ✅ генерация ключа
- ✅ персистентность
- ✅ sign + verify
- ✅ verify с неверными данными
- ✅ build_ox_element + extract_ox_payload
- ✅ fingerprint
- ✅ PEP notification parsing
- ✅ PEP notification с несовпадающим fpr

**Уровень xmpp.rs** (нужно добавить):
- ❌ `body_message` с `ox_sig` — проверить, что OX payload вложен
- ❌ `body_message` с `ox_sig` в groupchat — OX payload остаётся (подпись
   не зависит от типа)
- ❌ `send_message` (без сети) — проверить, что подпись создаётся и
   вкладывается (через моки/изоляцию)
- ❌ полный цикл: `sign → build_ox_element → extract_ox_payload → verify`
- ❌ PEP-уведомление → кэш → верификация (с реальной подписью)

**Уровень tui.rs** (нужно добавить):
- ❌ `/ox status` — проверка вывода
- ❌ `/ox publish` — проверка отправки `PublishOxKey`
- ❌ `/ox fingerprint` — проверка вывода

### 5. Архитектурный рефакторинг

- Выделить `OxState` структуру, объединяющую `ox_manager`, `ox_key_cache`,
  `ox_enabled`. Сейчас они передаются россыпью параметров в `handle_event`.
- Убрать дублирование: `ox_key_cache` размер проверяется в двух местах
- `OxKeyCacheSize` событие для TUI — добавить в поток событий при каждом
  изменении кэша

## Порядок реализации

1. **TUI `/ox` команда** — самый заметный UX-пробел
2. **Per-message OX индикатор** — интеграция подписи в ленту сообщений
3. **Кэш ключей из TUI** — просмотр и события
4. **Тесты** — покрытие всех уровней
5. **Архитектурный рефакторинг** — OxState, чистка параметров

Каждый шаг — отдельный коммит с тестами.
