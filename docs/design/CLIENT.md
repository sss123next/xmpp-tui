# Клиент: архитектурная записка (v2 — коррекция по данным исследований)

Дата: 2026-12-02. Статус: **проект**, код не написан.
Рабочий документ.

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
| **Runtime** | `tokio` current-thread | Асинхронщина без GC-джиттера в рендере. В Go GC-паузы дают jitter в момент отрисовки |
| **XMPP** | `tokio-xmpp` v6.0.0 + `xmpp-parsers` v0.23.0 | **Самая полная XMPP-библиотека в любом языке.** 60+ XEP-парсеров из коробки (MAM, SM, Carbons, OMEMO, PubSub, RSM…). Активный мейнтейнинг: 6.0.0 — июнь 2026, последний коммит 1 нед. назад (jid 0.12.4). Реальный клиент: **crabber** (v0.9.7, tokio-xmpp 6.0.0) — референсная имплементация. **libxmpp** (v0.3.1) рассмотрен и отвергнут: нет MAM, нет DIGEST-MD5/EXTERNAL/ANONYMOUS, одиночный мейнтейнер |
| **SASL** | `sasl` (из состава xmpp-rs) v0.5.3 | SCRAM-SHA-1, SCRAM-SHA-256, PLAIN, DIGEST-MD5, EXTERNAL, ANONYMOUS. Выбор механизма — автоматический по intersection (возможности сервера ∩ возможности клиента) |
| **XML** | `minidom` v0.19.0 (из xmpp-rs) | DOM-модель, используемая xmpp-parsers. Замена на `xso` (derive-макросы FromXml/IntoXml) — в перспективе |
| **TLS** | `rustls` (aws_lc_rs) | Без FFI на OpenSSL, предсказуемая сборка, ktls опционально |
| **Хранилище** | `rusqlite` (bundled) + FTS5 | См. §5 |
| **Крипто** | `xmpp-parsers::openpgp` (XEP-0373) + `legacy_omemo` | Парсеры готовы; реализация шифрования — gpgme FFI / xax / shakechat |
| **Ввод** | `tui-textarea` + crossterm | vi-режим не самописный |
| **Спелл-чекер** | `zspell` (pure Rust, Hunspell-словари) | Альтернативы: `spellbook` (тоже pure Rust), `spellkit` (платформенный). Выбран `zspell` — активно мейнтейнится, без C-зависимостей, совместим с hunspell-en-us |
| **Журнал** | `tracing` → файл | В терминал писать запрещено (§7) |
| **Secret Service** | `zbus` (D-Bus) + `aes-gcm` + `argon2` | См. §4а |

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
| **Segfault на повреждённом логе** | `histolog.c` не校验 и не восстанавливается | WAL + `busy_timeout` + единственный писатель |
| **Сложный текстовый конфиг** | `commands.c` исполняет rc как команды; silent-ошибки | TOML + strict-схема + `config check` — §4 |
| **Unicode-баги** | `utf8.c` (98 строк), курсор в эмодзи/CJK | `unicode-segmentation` + `unicode-width` |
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
| **XEP-0184** (Message Receipts) | Доставка | Есть |
| **XEP-0359** (Stanza IDs) | Идентификация для MAM | Нет |
| **XEP-0384** (OMEMO) | E2EE | Нет |
| **XEP-0027** (OpenPGP) | Legacy E2EE | Есть |

**Порядок реализации:** Stream Management + MAM входят в M1 (см. §9), а не
откладываются. Без них `dedup`-ограничение схемы (§5) работает вхолостую,
а carbons дублируют сообщения.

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

### 3.4 Stream Management (XEP-0198)

**Unacknowledged queue:** Буфер неотправленных/неподтверждённых станз (IQ,
Message, Presence). При обрыве — reconnect + resume SM; при успешном resume —
flush очереди; при неудаче — MAM-backfill.

**Состояние SM (на диск):** Сериализованный `<sm:a/>` с `h` (last handled) и
`previd` сохраняется в SQLite при закрытии/обрыве. После restart — попытка
resume, если `previd` валиден.

---

## 4. Конфиг

(Без изменений против v1 — принципы валидны. Добавлена поддержка `[account.auth]`
для выбора SASL-механизма:)

```toml
[[account]]
id               = "priv"
jid              = "user@example.org"
password_command = ["secret-tool", "lookup", "xmpp", "user@example.org"]
nick             = "sss"
resource         = "laptop"
priority         = 10
priority_away    = 0

[account.priv.auth]
sasl_mechanisms = ["scram-sha-256", "scram-sha-1", "plain"]  # порядок попытки

[account.priv.network]
server = null
port   = null
tls    = "required"                  # required|opportunistic|disabled
ping_interval = 60

[account.priv.mam]
enabled = true                       # по умолчанию true
max_stanzas = 1000                   # лимит на один backfill
since = "2020-01-01"                # не грузить старше
log_muc = true

[account.priv.sm]
enabled = true
max_resume_time = 600                # секунд, 0 = бессрочно
```

(Остальные секции — без изменений против v1: `[history]`, `[keys]`,
`[events]`, `[control]`. Новое — `[secrets]` в §4а, `[ui.mouse]` ниже.)

```toml
[ui]
theme                = "edge"
roster_width         = 26
roster_on_right      = false
timestamps           = "%H:%M"
status_in_buffer     = true
smart_scrolling      = true
vi_mode              = true
mouse                = true               # master switch
history_search       = true

[ui.mouse]
scroll_lines  = 3                         # строк за одно событие колеса
right_click   = true                      # контекстное меню
drag_roster   = true                      # drag JID/group в ростере
url_cmd       = ["xdg-open", "{url}"]     # чем открывать ссылки
```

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

`Zeroizing<T>` из одноимённого крейта — гарантирует затирание пароля в памяти
при Drop.

### Конфигурация в TOML

```toml
[secrets]
# auto | dbus | builtin
store = "auto"
# Для builtin: команда, возвращающая мастер-пароль (argv, не shell).
# Если не задана — мастер-пароль запрашивается через TUI при старте.
builtin_master_command = ["secret-tool", "lookup", "xmpp-tui", "master"]

[[account]]
id               = "priv"
jid              = "user@example.org"
nick             = "sss"

# Секреты — никогда plaintext. Синтаксис:
#   @dbus:<label>          — D-Bus Secret Service
#   @builtin:<key>         — встроенное хранилище
#   <путь к команде> ...   — внешняя команда (argv)
password = "@dbus:xmpp/priv@example.org"
pgp_passphrase = "@builtin:priv/pgp"

[account.priv.auth]
sasl_mechanisms = ["scram-sha-256", "scram-sha-1", "plain"]
```

**Валидация на старте:**
- `password` обязан быть задан и начинаться с `@` или быть `password_command`
- Если `password` — plaintext (не `@` и не command) — **ошибка**, а не предупреждение
- Неизвестный префикс `@` (опечатка `@dbus` как `@dubs`) — ошибка с Levenshtein-подсказкой

### D-Bus Secret Service

Используется крейт `zbus` (pure Rust, async, без libdbus). API
org.freedesktop.secrets:

1. **OpenSession** — `algorithm = "dh-ietf"` (или `"plain"`, если не поддерживается)
2. **SearchItems** — по атрибутам `{"app": "xmpp-tui", "account": "<id>"}`
3. **GetSecret** — раскрыть значение
4. **CreateItem** — сохранить (при первом запуске, если секрет не найден)

**Плюсы:**
- Секреты доступны через `secret-tool` и GUI keychain
- Пользователь управляет ими штатно (GNOME Control Center, KDE Wallet Manager)
- Резервное копирование — вместе с keychain'ом пользователя

**Обработка отсутствия D-Bus:**
- `$DBUS_SESSION_BUS_ADDRESS` не задан / сокет не отвечает → `ECONNREFUSED`
- При `store = "auto"` — тихий fallback на builtin + предупреждение в лог (`tracing`)
- При `store = "dbus"` — ошибка с диагностикой: «D-Bus недоступен. Установите
  `secrets.store = "builtin"` или настройте D-Bus-сессию»

### Встроенный encrypted store (builtin)

**Файл:** `~/.local/share/<app>/secrets.enc`

```rust
#[repr(C)]
struct BuiltinStore {
    magic: [u8; 8] = *b"XMPPTUI1",   // версия формата
    salt: [u8; 32],                    // для Argon2id
    nonce: [u8; 12],                   // для AES-256-GCM
    ciphertext: Vec<u8>,              // (key=value\n)*, зашифровано
}
```

**Ключ шифрования:**
```
Argon2id(
    password = master_password,
    salt = store.salt,
    mem = 64 MiB,
    time = 3,
    parallelism = 4,
) → 32 bytes AES-256
```

**Поток:** TOML-сериализация flat mapping → encrypt AES-256-GCM → запись на диск.

**Мастер-пароль:**
| Сценарий | Что происходит |
|---|---|
| Первый запуск (файла нет) | TUI-prompt: *«Set master password for secret store»* + подтверждение |
| Повторный запуск (файл есть) | TUI-prompt на ввод мастер-пароля |
| `builtin_master_command` задан | Команда выполняется (argv), stdout читается как пароль |
| Ошибка верификации | *«Wrong master password. [Retry] [Reset store (WILL LOSE SECRETS)]»* |

**Кэш:** Мастер-пароль хранится в `Zeroizing<String>` на время сессии.
`zeroize` при Drop и явно при `/disconnect` всех аккаунтов.

**Содержимое (plaintext внутри ciphertext):**
```toml
# ~/.local/share/<app>/secrets.enc (расшифрованный вид)
"priv/password" = "hunter2"
"priv/pgp" = "correct horse battery staple"
"work/password" = ""
```

**Ротация мастер-пароля:**
```
/secrets change-master-pass
```
1. Запрашивает старый пароль (верифицирует)
2. Запрашивает новый + подтверждение
3. Расшифровывает → перешифровывает → записывает

**Безопасность:**
- `zeroize` на все копии паролей в памяти (крейт `zeroize`)
- munmap / mlock не обязательны — мастер-пароль не чувствительнее ключа OMEMO
- Паника не раскрывает: `Drop` отрабатывает, zeroize гарантирован
- Файл `secrets.enc` — права `600`, владелец — пользователь
- **Нет** RAM-forensic resistance (это не HSM; для сценария xmpp-клиента достаточно)

### Миграция секретов из mcabber

Пароль из `mcabberrc`:
- Если `set password = "..."` — предупреждение, перенос в `@builtin:mcabber/<jid>/password`
- Если `password_eval` — разово выполнить (если безопасно), сохранить в builtin,
  иначе скопировать команду в `password_command` неприкосновенно

Это часть подсистемы миграции (§6).

---

## 5. Хранилище истории

Схема из v1 **остаётся без изменений** — она已验证а на корпусе mcabber (34 МБ,
398k строк) и учитывает carbons/MAM. Единственное уточнение:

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

---

## 6. Миграция — вынесенная подсистема

Без изменений против v1. Адаптер mcabber проверен на 34 МБ корпуса. Добавлена
оговорка: при импорте `password` из mcabberrc — предупреждение и удаление
из результата (копия не сохраняется).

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

### 7.3 Render pipeline

```
Event → state update → mark dirty → tick (30-60 Гц) → render dirty only
```

I/O-колбэки кладут событие в mpsc-канал. Renderer — единственный читатель
состояния. Никаких «быстро напечатать строчку» из обработчика. Это главное
правило, нарушенное в mcabber (`hooks.c` → `scr_WriteInWindow` из любого места).

### 7.4 Команды — сохранение mcabber-стиля

38 команд mcabber → редуцированный, но совместимый набор. **Что остаётся:**

| Категория | Команды | Примечание |
|---|---|---|
| Ввод сообщения | `/say`, `/msay`, `/say_to` | Как в mcabber — это любят |
| Операции ростер/закладки | `/add`, `/del`, `/move`, `/rename`, `/group` | Пишут в БД, не в rc |
| MUC | `/room`, `/join`, `/part`, `/topic`, `/invite` | Полная мера |
| Конфиг | `/config set`, `/config get`, `/config explain`, `/config check` | Round-trip через `toml_edit` |
| Отладка | `/rawxml`, `/version`, `/info` | |
| Остальное | `/quit`, `/disconnect`, `/connect`, `/clear`, `/help`, `/source` | `/source` → include-файл |

**Что удалено:** `/module`, `/bind` (→ файл keys.toml), `/source` в старом смысле,
`/set` (→ `/config set`), `/fifo` (→ управляющий сокет).

**Что добавлено:** `/search` (FTS5), `/history` (MAM-backfill), `/theme` (переключение),
`/toggle` (быстрое: `/toggle muc_log`).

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

**Тестирование:** Mouse-события в `TestBackend` — эмуляция кликов по координатам
через `crossterm::event::MouseEvent` напрямую. Goldentests на состояния контекстного
меню.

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
| **OSC 777** | Notifications (notify-osd) | Самописный `\e]777;notify;title;text\e\\` |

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
