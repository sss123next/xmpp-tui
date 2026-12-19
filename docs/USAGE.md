# xmpp-tui: руководство пользователя

## Быстрый старт

```sh
# Запуск (после сборки — см. README.md)
nix develop --command cargo run --release
```

### Первый запуск

1. Создайте `~/.config/xmpp-tui/config.toml` — хотя бы один `[[account]]` с JID
   и `password_command`. Минимальный пример:

   ```toml
   [[account]]
   jid = "user@example.org"
   password_command = ["secret-tool", "lookup", "xmpp-tui password"]

   [ui]
   roster_width = 26
   theme = "edge"
   ```

2. Полный пример со всеми опциями:
   - Внутри клиента: `/config example`
   - Снаружи: [`xmpp-tui.example.toml`](../xmpp-tui.example.toml)

3. Если пароль через `secret-tool` не настроен — используйте builtin-хранилище:

   ```sh
   xmpp-tui secret set password
   # введите пароль в stdin
   ```

   А в конфиге: `password_command = ["@builtin:password"]`.

### Что вы видите

```
╭─────────────────────┬──────────────────────────────╮
│ ○ Roster            │  Chat ● ↑0 ↓0                │
│                     │                              │
│  contact@host       │  [10:30] me: привет!         │
│  room@conf          │  [10:31] friend: здорово      │
│   ├─ participant1   │                              │
│   └─ participant2   │                              │
│                     │                              │
│ [status]            │ > _                          │
╰─────────────────────┴──────────────────────────────╯
```

- **Левая панель** — ростер: контакты и комнаты.
- **Правая панель** — активный чат.
- **Нижняя строка** — поле ввода.
- **Верхняя строка** — таб-бар (если открыто несколько буферов).
- **Нижняя строка статуса** — сообщения клиента.

---

## Основные сценарии

### Написать сообщение

1. **Выбрать адресата** — кликните по контакту в ростере левой кнопкой,
   или `/target friend@host`.
2. **Напечатать текст** — просто набирайте в поле ввода.
3. **Отправить** — `Enter`.

### Присоединиться к комнате

```
/join room@conference.example.org
/join room@conference.example.org mynick
```

### Прочитать непрочитанное

Вкладка `☰ Hotlist` показывает, где ждать ответа: строка на каждый буфер с
непрочитанным — вида `#комната (3) · последняя реплика`. Первым стоит самый
шумный, при равных счётчиках порядок совпадает с таб-баром. `Enter` или левый
клик по строке открывает названный разговор; прочитанный буфер уходит из списка
сразу. Когда читать нечего, вкладка честно говорит «непрочитанного нет».

### Искать историю

```
/search ключевое слово
```

Поиск по SQLite FTS5 — все сообщения в локальной базе, мгновенно.

### Загрузить архив с сервера (MAM)

```
/history                 — архив всех личных чатов
/history friend@host     — архив конкретного контакта
```

В конфиге можно включить авто-загрузку MAM при подключении:

```toml
[account.mam]
enabled = true
max_stanzas = 1000
overlap_minutes = 30
```

### Поменять тему

```
/theme edge
/theme dark
/theme light
```

### Установить тему комнаты (только MUC)

```
/topic Обсуждаем планы на неделю
```

### Отправить сообщение без смены адресата

```
/msg friend@host Привет, как дела?
```

`/say` делает то же, что и `Enter`:

```
/say текст текущему адресату
```

### Покинуть комнату

```
/leave room@conference.example.org
```

---

## Все команды (внутри клиента: `/help`)

| Команда | Назначение |
|---|---|
| `/msg <jid> <text>` | Отправить сообщение JID |
| `/target <jid>` | Сменить текущего адресата |
| `/say <text>` | Отправить текущему адресату |
| `/search <query>` | Поиск по истории |
| `/join <room> [nick]` | Войти в комнату |
| `/leave <room>` | Покинуть комнату |
| `/topic <text>` | Установить тему комнаты |
| `/mood [name] [text]` | Показать/установить настроение (XEP-0107) |
| `/clear` | Очистить буфер |
| `/history [jid]` | Загрузить MAM-архив |
| `/occupants` | Показать участников комнаты |
| `/theme <name>` | Сменить тему оформления |
| `/rawxml [on\|off]` | Журнал входящих станций во вкладке `⚙` (без аргумента — переключить) |
| `/config [example]` | Работа с конфигом (без аргументов — показать текущий) |
| `/quit` | Выход |

---

## Горячие клавиши

| Клавиша | Действие |
|---|---|
| `Enter` | Отправить / выполнить команду |
| `Tab` / `Shift+Tab` | Автодополнение JID/команды: единственный кандидат подставляется сразу, окно выбора — только когда кандидатов несколько |
| `Esc` | Переключить фокус: ввод ↔ ростер |
| `Up` / `Down` (ввод) | История ввода |
| `Up` / `Down` (ростер) | Выбрать контакт |
| `Enter` (ростер) | Открыть чат с контактом |
| `Enter` / клик (вкладка `☰ Hotlist`) | Открыть разговор, названный в строке |
| `Home` / `End` (ростер) | Первый / последний контакт |
| `PageUp` / `PageDown` | Скролл чата (10 строк) |
| `Home` / `End` | В начало / конец буфера |
| `Ctrl+F` | Поиск по буферу (Esc — выход, Enter — след. совпадение) |
| `Alt+N` / `Alt+P` | Следующий / предыдущий буфер |
| `Menu` / `F10` | Контекстное меню на текущем сообщении |
| `q` (пустой ввод) | Выход |
| `Esc` | Закрыть контекстное меню |
| Колесо мыши | Скролл ростера / чата |
| Левый клик (контакт) | Открыть чат |
| Правый клик | Контекстное меню (Copy / Reply / Quote / Open URL) |

---

## Конфигурация: что важно знать

Полный пример всех секций — `/config example` внутри клиента, или файл
[`xmpp-tui.example.toml`](../xmpp-tui.example.toml). Основные секции:

### `[[account]]` — учётная запись

```toml
[[account]]
jid = "user@example.org"
password_command = ["secret-tool", "lookup", "xmpp-tui", "user@example.org"]
# nick = "mynick"              # ник для комнат (по умолчанию xmpp-tui)
# resource = "laptop"          # ресурс (сервер назначает сам, если опущен)

  [account.network]
  # server = "xmpp.example.org"   # принудительный сервер (без SRV)
  # port = 5222
  # tls = "required"              # required | opportunistic | disabled

  [account.mam]
  enabled = true
  max_stanzas = 1000
  overlap_minutes = 30

  [account.openpgp]
  enabled = false
  auto_publish = false
```

### `[ui]` — внешний вид

```toml
[ui]
roster_width = 26
theme = "edge"      # edge | dark | light

  [ui.tab_bar]
  enabled = true

  [ui.mouse]
  enabled = true
  scroll_lines = 3
  right_click_menu = true
  # url_open_cmd = ["firefox", "--private-window"]
```

### `[secrets]` — хранение паролей

```toml
[secrets]
store = "auto"       # auto | file | memory
# builtin_master_command = ["secret-tool", "lookup", "xmpp-tui master"]
```

---

## Диагностика

Логи пишутся в `~/.local/state/xmpp-tui/xmpp-tui.log`.
Уровень: `--log-level debug` или `RUST_LOG=debug`.

```sh
# Следить за логом в реальном времени
tail -f ~/.local/state/xmpp-tui/xmpp-tui.log

# Только MAM-трафик
tail -f ~/.local/state/xmpp-tui/xmpp-tui.log | grep -E 'mam-|MAM |extract_mam|RequestMam'
```

Если подозрение не в журнале, а в протоколе — `/rawxml on` пишет каждую
**входящую** станцию одной строкой во вкладку `⚙` (`/rawxml off` — выключить,
`/rawxml` без аргумента — переключить). Станция сериализуется обратно в XML уже
после разбора, так что это содержимое станции, а не байт-в-байт с сокета:
транспорт снимает `xmlns` до парсера, и обратно он не возвращается. Исходящие
станции журналом не проходят — их отправных точек несколько, и обвязка досталась
бы каждой.

Самые частые проблемы:

| Симптом | Что проверять |
|---|---|
| Нет соединения | Проверьте `password_command` и сетевой доступ |
| Не грузится история | `account.mam.enabled = true`; в логе `mam-*` — если `type='form'`, нужен `Iq::Set` (исправлено) |
| Тормозит UI | Старый баг tokio::select! — соберите release, не debug |
| Не видно групп в ростере | Группы пока выводятся `[group]` после ника; сворачивания нет |
| Сообщение не отправляется | Проверьте `/target` — адресат должен быть валидным JID |
| Клиент не завершается по `Ctrl+C` | Используйте `q` на пустой строке или `/quit` |

---

## Файлы

| Файл | Назначение |
|---|---|
| `~/.config/xmpp-tui/config.toml` | Конфигурация |
| `~/.config/xmpp-tui/history.db` | SQLite-история (FTS5, WAL) |
| `~/.local/state/xmpp-tui/xmpp-tui.log` | Лог-файл (дописывается) |
| `~/.local/state/xmpp-tui/socket` | Управляющий сокет (если включён) |

---

## См. также

- [README.md](../README.md) — обзор, архитектура, клавиши
- [xmpp-tui.example.toml](../xmpp-tui.example.toml) — конфиг со всеми опциями
- [docs/design/OPTIONS.md](../docs/design/OPTIONS.md) — детальный разбор каждого ключа
- [docs/design/CLIENT.md](../docs/design/CLIENT.md) — архитектурная записка
