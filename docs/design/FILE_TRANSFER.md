> Язык:**русский** | [简体中文](FILE_TRANSFER.zh-CN.md)

# File Transfer — план реализации

> **Статус 2026-12-28.** План ниже описывает два механизма и полностью
> выполнен обоими. Третий транспорт, SOCKS5 Bytestreams (XEP-0065), появился
> позже и в этот документ не вписан: его план и ход интеграции — в
> [S5B_BYTESTREAMS.md](S5B_BYTESTREAMS.md). Выбор транспорта —
> `/ft upload` / `/ft s5b` / `/ft ibb`
> ([USAGE.md](../USAGE.md)).

## Обзор

Два механизма:

1. **HTTP Upload (XEP-0363, v1.2.0, 2025-06-17, Stable)** — основной,
   современный, через внешний HTTP-сервер. Загружаем файл на компонент →
   получаем GET-ссылку → отправляем в чат или вне.

2. **In-Band Bytestreams (XEP-0047, v2.0.0, Draft)** — P2P-резерв, когда
   upload-компонента нет. Передача чанками Base64 внутри IQ-станз, с
   подтверждением каждого.

Дополнительно рассматриваем, но в первую реализацию **не включаем**:
- Jingle File Transfer (XEP-0234) — сложный, требует S5B/ICE.
- Jingle IBB Transport (XEP-0261) — IBB как транспорт джингла (без джингла
  не нужен).

Обновлено (XEP-0065 подключено): **SOCKS5 Bytestreams (XEP-0065)** реализованы
как `/ft s5b` — прокси это серверный компонент (`mod_proxy65`/`mod_s5b_proxy`),
а не «внешний» (прежняя формулировка про XEP-0260 была неточной: 0260 — это
Jingle-транспорт S5B, он по-прежнему не делаем). Детали: `S5B_BYTESTREAMS.md`.

---

## 1. HTTP Upload (XEP-0363)

### 1.1. Протокол

```
[Client]                    [Upload Service]           [HTTP Server]
    │                              │                        │
    │── IQ-get (slot request) ────→│                        │
    │   <request filename size    │                        │
    │          content-type/>      │                        │
    │                              │── (аллоцирует URL) ──→│
    │← IQ-result (slot) ──────────│                        │
    │   <slot>                                              │
    │     <put url='…'/>                                    │
    │     <get url='…'/>                                    │
    │   </slot>                                             │
    │                              │                        │
    │── HTTP PUT (file body) ──────────────────────────────→│
    │   Content-Type: <mime>                                │
    │   (плюс <header>-ы из slot)                           │
    │← HTTP 200/201 ───────────────────────────────────────│
    │                              │                        │
    │── <message> body=get URL ──→│ (собеседнику)
```

### 1.2. Service Discovery

При подключении (или по первому `/upload`) ищем HTTP Upload-сервис. Норматив —
XEP-0363 §3: сервис заявляет поддержку ТОЛЬКО фичей `urn:xmpp:http:upload:0` в
`disco#info`; в `disco#items` сервера его может не быть вовсе (сервер «SHOULD
include any known entities», не MUST).

Обнаружение (машина `upload_route`):
1. Если `[account.upload].service` задан явно — зондируем его `disco#info`
   (рука пользователя не гарантирует, что по указанному JID'е живёт upload).
2. Иначе делаем `disco#items` домену сервера — не bare JID'у аккаунта, там
   сервер отдаёт пользовательские items — и ранжируем кандидатов: объявленный
   `store`/`file` → имя содержит `upload` → типовые `upload.<server>` и
   `file.upload.<server>` → остальные.
3. Зондируем `disco#info` каждого (не больше `MAX_UPLOAD_PROBES` — XEP-0030
   §6.2 против шторма запросов). Сервисом считается тот, кто ответил фичей
   `urn:xmpp:http:upload:0`; оттуда же берём `max-file-size` из extended data
   (XEP-0128) — для клиентской валидации до запроса слота.
4. Отказ одного кандидата поиск не завершает; неудача объявляется, когда
   спрашивать больше некого, и называется последняя причина.
5. Любая завершённая неудача снимает `discovery_in_flight` — иначе следующий
   `/upload` считал бы поиск всё ещё идущим и молча не делал бы ничего.

Ответ и отказ приходят с одним и тем же id (RFC 6120 §8.3.1), поэтому маршрут
считает `iq_route`, а не префикс `iq_id`: последний читается только у
`Iq::Result`, и `<iq type='error' id='disco-items-3'>` не попадал бы ни в одну
ветку — поиск навсегда оставался бы «в полёте».

### 1.3. Slot Request — IQ-станца

Прежде чем просить слот, файл взвешивают — по `metadata()`, не по содержимому
(`upload_size_verdict`). Действует более тесный из двух пределов: объявленный
компонентом `max_file_size` (его клиент запоминает из discovery, §1.2) и наш
локальный `[account.upload] max_size` (50 MiB по умолчанию, 0 — локальной границы
нет). Файл больше — отказ, и ни один байт не прочитан, слот не запрошен. Раньше
порядок был обратный: читали целиком, а про 50 MiB предупрежали постфактум —
предупреждение заставало память уже занятой, запрос слота уже ушедшим, и
останавливало оно ровно ничего. Отказ обязан назвать оба числа и указать, чей
предел наступил: границу компонента из конфига не поднять, и совет «поднимите
max_size» при наступившем чужом лимите — просто обман.

Строим как XML-строку (паттерн, уже используемый для MAM, roster):

```rust
let slot_xml = format!(
    r#"<request xmlns='urn:xmpp:http:upload:0'
        filename='{}' size='{}' content-type='{}'/>"#,
    percent_encode(&filename), file_size, mime_type,
);
let slot_iq = Iq::assemble(
    IqHeader { from: None, to: Some(upload_service.clone()), id: format!("upload-{n}") },
    IqPayload::Get(slot_xml.parse::<minidom::Element>()?),
);
client.send_stanza(slot_iq.into()).await?;
```

### 1.4. Slot Response — парсинг

В `handle_event` (ветка `Iq::Result`):

```rust
if el.is("slot", ns::HTTP_UPLOAD) {
    let put_url = el.children()
        .find(|c| c.is("put", ns::HTTP_UPLOAD))
        .and_then(|p| p.attr("url"));
    let get_url = el.children()
        .find(|c| c.is("get", ns::HTTP_UPLOAD))
        .and_then(|g| g.attr("url"));
    let headers: Vec<(String, String)> = el.children()
        .find(|c| c.is("put", ns::HTTP_UPLOAD))
        .map(|p| p.children()
            .filter(|h| h.is("header", ns::HTTP_UPLOAD))
            .filter_map(|h| Some((h.attr("name")?.to_string(), h.text())))
            .collect())
        .unwrap_or_default();
    // → XmppEvent::UploadSlot { put_url, get_url, headers }
}
```

### 1.5. HTTP PUT — загрузка файла

`reqwest` — но не «PUT на любой адрес из ответа»:

```rust
let target = xep_0363::slot_target(&slot.put_url)?;  // адрес проверен до отправки
let client = reqwest::Client::builder()
    .redirect(reqwest::redirect::Policy::none())     // 307 сохраняет метод и тело
    .build()?;
let mut req = client.put(target).body(data).header(CONTENT_TYPE, mime_type);
for (name, value) in put_headers(&slot.headers) {    // только Authorization/Cookie/Expires
    req = req.header(name, value);
}
```

**Адрес слота — граница доверия** (`slot_target`). Компонент, у которого мы взяли
слот, — не тот, кому мы готовы отдать файл: `put` URL приходит от сервера и может
указывать куда угодно, а PUT в отличие от ссылки ещё и везёт тело. Правила:
`https` — любой хост; `http` — только loopback (стенд, локальный компонент, имена
`.localhost`, которые не уезжают с машины); прочие схемы (`file:`, `ftp:` …) —
отказ; зарезервированные адреса — `169.254.0.0/16` (агент метаданных облака),
`0.0.0.0/8`, `fe80::/10` — отказ и под `https`, потому что PUT с телом файла на
`169.254.169.254` — это не загрузка, а способ выудить токен роли.

Редиректов нет (`Policy::none()`) по той же причине: 307 и 308 сохраняют метод и
тело, поэтому слот, отвечающий редиректом, переправил бы файл — вместе с
заголовками слота (`Authorization`, `Cookie`) — на адрес, который мы не проверяли
и не выбирали. Отказ от 3xx пользователю объясняется словом, а не пустой строкой:
у редиректа тела нет, и «HTTP 307: » было бы всей диагностикой.

Отдельная ловушка — пустой авторитет: `Url::parse("https:///put/a.png")` не
отказывается, а разворачивает адрес в `https://put/a.png`, хостом становится
первый сегмент пути. Значит `<put url="https:///…"/>` — это не «PUT в никуда», а
«PUT в случайно выбранный домен», и проверку приходится делать по исходной
строке, до разбора. Вторая мелочь: IPv6 парсер отдаёт в скобках (`[::1]`), а
`IpAddr::from_str` их не принимает — без снятия скобок линк-локальный адрес
проходил бы как «не адрес» и проверялся только по схеме.

Остаётся незакрытым **DNS rebinding**: `https://upload.example.org/…` проходит
проверку схемы и адреса, а резолвится уже после неё, и второй ответ DNS может
указать на `169.254.169.254`. Лечится это привязкой резолва (пины по образцу
`tls_pins` в TLS), а не этой функцией, и остаётся известной дырой, а не «закрыто».

### 1.6. Отправка ссылки в чат

После успешной загрузки — отправляем `<message>` с PUT URL (в body) или
используем Out-of-Band Data (XEP-0066) — `<x xmlns='jabber:x:oob'><url>…</url></x>`.
Также можно просто вставить URL в тело сообщения.

### 1.7. Обработка ошибок

Причина берётся из разобранного `StanzaError` (`slot_error_from_stanza`):
`Iq::Error.payload` с провода — эхо нашего запроса либо ничего (RFC 6120 §8.3.1:
сервер «MAY include», получатель «MUST NOT rely on this»), так что сырого
`<error/>` у транспорта нет и разбор по элементу был кодом, который не
срабатывает никогда.

- `file-too-large` (XEP-0363 §6): `<not-acceptable/>` с `<file-too-large
  xmlns='urn:xmpp:http:upload:0'/>` + `<max-file-size>` — прикладное условие
  парсер кладёт в `StanzaError::other`. Показываем пользователю макс. размер.
- `retry` (quota): `<resource-constraint/>` с `<retry stamp='…'/>`.
  Показываем «попробуйте после <время>».
- `not-allowed` / `forbidden`: «нет прав на загрузку».
- отказ disco#items (сервер без XEP-0363 отвечает `service-unavailable`) либо
  отказ всех кандидатов → `UploadServiceDiscoveryFailed` с последней причиной.
- отказ на запрос слота → `UploadSlotFailed`; ждущий слот снимается всегда,
  иначе он навсегда остался бы в `pending_slots`.
- HTTP PUT: причина берётся из всей цепочки `source()` (Display у reqwest —
  «error sending request», виновник глубже), режется до 200 символов и
  подписывается именем файла: `id=upload-0` человеку ни о чём не говорит.
- TLS: upload-клиент доверяет тем же корням, что и XMPP-соединение
  (`rustls-tls-native-roots`) — иначе сервер на собственном CA отказывает
  непостижимой ошибкой отправки запроса.

---

## 2. In-Band Bytestreams (XEP-0047)

### 2.1. Протокол

```
[Initiator]                    [Responder]
    │                              │
    │── IQ-set <open sid='…'      │
    │         block-size='4096'    │
    │         stanza='iq'/> ─────→│
    │← IQ-result ─────────────────│
    │                              │
    │── IQ-set <data seq=0 ──────→│
    │         sid='…'>base64</>    │
    │← IQ-result ─────────────────│
    │   ... (seq 1..N)             │
    │                              │
    │── IQ-set <close sid='…'/> ─→│
    │← IQ-result ─────────────────│
```

### 2.2. Состояние IBB-сессии

```rust
struct IbbSession {
    sid: String,
    peer: Jid,
    block_size: u16,
    seq: u16,            // следующий номер для отправки
    expected_seq: u16,   // следующий номер для приёма
    buffer: Vec<u8>,     // накопленные данные (на принимающей стороне)
    state: IbbState,
}

enum IbbState {
    Open,
    Data,
    Closed,
}
```

### 2.3. Парсинг IQ-станз

`xmpp-parsers` уже содержит типы:
- `xmpp_parsers::ibb::Open` (block_size, sid, stanza)
- `xmpp_parsers::ibb::Data` (seq, sid, data: Vec<u8>)
- `xmpp_parsers::ibb::Close` (sid)
- `xmpp_parsers::ibb::StreamId` (newtype String)
- `xmpp_parsers::ibb::Stanza` (Iq=default, Message)

Все они реализуют `IqSetPayload`. В `handle_event` разбираем:

```rust
use xmpp_parsers::ibb::{Open, Data, Close};

// В Stanza::Iq → Iq::Set:
if let Ok(open) = Open::try_from(payload.clone()) {
    // Новый IBB-запрос от собеседника
    // Отвечаем IQ-result, создаём IbbSession
}
if let Ok(data) = Data::try_from(payload.clone()) {
    // Данные: проверяем sid и seq, накапливаем
    // Отвечаем IQ-result
}
if let Ok(close) = Close::try_from(payload.clone()) {
    // Закрытие сессии
    // Отвечаем IQ-result, собираем file_data
}
```

### 2.4. Поток управления в xmpp.rs

Храним `HashMap<String, IbbSession>` (sid → сессия) для входящих сессий.
Для исходящих — отдельный трекер (peered HashMap или тот же, с полем
`direction: Direction`).

При получении всех чанков (IBB-сессия закрыта) — собираем `Vec<u8>` и,
если это был входящий файл, сохраняем его либо показываем ссылку.

**Важно**: seq — u16, обёртка через 65535 → 0 не означает конец сессии.
Закрытие определяется только по `<close/>`.

### 2.5. Блок-сайз

Берётся из `[account.upload].ibb_block_size` — решает `xep_0363::ibb_start`,
которая пускает передачу вообще (`ibb_enabled`) и сверяет файл с
`ibb_max_size`. Слой команд про размер не спрашивается: `FtCommand::IbbSend`
размера не несёт, и UI не может разойтись с конфигом.

По умолчанию 4096 байт до Base64 (XEP-0047 §5). После Base64: ~5461 символов
на чанк (4096 * 4/3 ≈ 5461). Максимум 65535 байт raw-данных на чанк
(XEP-0047 §2.1); в конфиге это `u16`, поэтому верхняя граница держится типом.
Ноль блок-сайзом не считается — `chunks(0)` в Rust паникует, поэтому 0
означает рекомендованные 4096.

---

## 3. Архитектура — новый модуль `src/ft.rs`

Создаём `src/ft.rs` с:

```rust
//! File Transfer — HTTP Upload (XEP-0363) & In-Band Bytestreams (XEP-0047).

mod http_upload;   // пулы: slot request, HTTP PUT, disco
mod ibb;           // пулы: open/data/close, seq, буферы
mod types;         // общие типы (UploadSlot, IbbSession, FileTransferEvent)

pub use types::*;
```

Или проще — один `src/ft.rs` на первые реализации, разбивка потом.

### 3.1. Публичные типы

```rust
/// Результат слота HTTP Upload.
#[derive(Debug, Clone)]
pub struct UploadSlot {
    pub put_url: String,
    pub get_url: String,
    pub headers: Vec<(String, String)>,
}

/// События файлообмена для XmppEvent.
#[derive(Debug)]
pub enum FtEvent {
    UploadSlotReady { id: String, slot: UploadSlot },
    UploadFailed { id: String, error: String },
    IbbSessionOpened { sid: String, from: Jid },
    IbbData { sid: String, seq: u16, data: Vec<u8> },
    IbbSessionClosed { sid: String, data: Vec<u8> },
    IbbSessionFailed { sid: String, error: String },
}

/// Команды файлообмена для XmppCommand.
#[derive(Debug)]
pub enum FtCommand {
    RequestSlot { filename: String, file_size: u64, mime_type: String },
    UploadFile { slot_id: String, data: Vec<u8>, get_url: String, peer: Jid },
    IbbSend { peer: Jid, data: Vec<u8>, filename: String },
}
```

### 3.2. Интеграция с xmpp.rs

Новый enum в XmppCommand:
```rust
pub enum XmppCommand {
    // ... существующие
    FileTransfer(FtCommand),
}
```

Новый enum в XmppEvent:
```rust
pub enum XmppEvent {
    // ... существующие
    FileTransfer(FtEvent),
}
```

В `handle_event` добавляем ветку:
```rust
// После обработки MAM/ростера/букмарков — перед пробросом в TUI:
if let Some(ft_event) = handle_ft_iq(&other, &mut ft_state).await {
    let _ = event_tx.send(XmppEvent::FileTransfer(ft_event));
    return true; // не пробрасываем как Iq-событие
}
```

В цикле команд:
```rust
Some(XmppCommand::FileTransfer(cmd)) => {
    handle_ft_command(cmd, &mut client, &mut ft_state, event_tx).await;
}
```

### 3.3. Состояние FT

```rust
pub struct FtState {
    /// HTTP Upload: pending slot requests (id → FileTransferCommand)
    pending_slots: HashMap<String, PendingUpload>,
    /// IBB: активные сессии (sid → IbbSession)
    ibb_sessions: HashMap<String, IbbSession>,
    /// IBB: запросы, ожидающие ответа
    pending_ibb_opens: HashMap<String, PendingIbbOpen>,
}

pub struct PendingUpload {
    pub filename: String,
    pub file_size: u64,
    pub mime_type: String,
    pub data: Vec<u8>,
    pub peer: Option<Jid>, // None = просто получить ссылку
}

pub struct PendingIbbOpen {
    pub peer: Jid,
    pub data: Vec<u8>,
    pub filename: String,
}
```

---

## 4. Конфигурация

Добавить секцию `[account.upload]`:

```toml
[account.upload]
# HTTP Upload service JID. Если не задан — ищем через disco#items.
# service = "upload.montague.tld"
# In-Band Bytestreams (XEP-0047) — включены по умолчанию: /ibb работает без
# всякого конфига, поэтому и ключ по умолчанию true.
ibb_enabled = true
# Block-size для IBB (1-65535, по умолчанию 4096; 0 вернёт 4096).
# ibb_block_size = 4096
# Максимальный размер файла для IBB (байт, по умолчанию 10 MiB; 0 — без лимита).
# ibb_max_size = 10485760  # 10 MiB
# Кап /upload (байт, по умолчанию 50 MiB; 0 — локальной границы нет). Проверяется
# по metadata() до чтения файла; если компонент объявил max_file_size меньше,
# действует он (§1.3).
# max_size = 52428800  # 50 MiB
```

В `AccountConfig`:
```rust
#[serde(default)]
pub upload: UploadConfig,
```

---

## 5. UI — команды и интеграция

### 5.1. Команды

| Команда | Аргументы | Действие |
|---------|-----------|----------|
| `/upload` | `<file> [-m MIME] [-t JID]` | Загрузить файл через HTTP Upload. Полученную GET-ссылку отправить в текущий / указанный чат. |
| `/ibb` | `<file> [--jid JID]` | Отправить файл через IBB (P2P). Адресат — открытый разговор, если не назван. |
| `/ft-status` | — | Показать статус активных передач. |

### 5.2. Хендлер команд (tui.rs)

Добавить ветки в `handle_command`:

```rust
"/upload" if !args.is_empty() => {
    // Парсим аргументы: путь + опции
    // Читаем файл, определяем MIME
    // Шлём FtCommand::RequestSlot
    // Показываем "→ Requesting upload slot..."
}
"/ibb" if !args.is_empty() => {
    // Парсим: <jid> <file>
    // Читаем файл, шлём FtCommand::IbbSend
    // Показываем "→ Starting IBB transfer..."
}
```

### 5.3. Tab-completion

Добавить в `COMMANDS` (completion.rs): `"upload"`, `"ibb"`, `"ft-status"`.

Как вышло: отдельного `COMMANDS` больше нет — Tab дополняет список из
`COMMAND_HELP` вместе с алиасами, так что команда без страницы справки в Tab
просто не появится. Имя файла набирать руками не надо: над аргументом-путём то
же окно дополнения показывает содержимое каталога (`src/filepick.rs`, см.
«Выбрать файл: Tab над путём» в `docs/USAGE.md`).

### 5.4. Отображение прогресса

События `XmppEvent::FileTransfer` обрабатываются в `run_loop` (основной
event-loop в tui.rs) или через буфер статуса:

- `FileTransfer(FtEvent::UploadSlotReady { id, slot })` → читаем файл,
  делаем HTTP PUT, показываем статус.
- `FileTransfer(FtEvent::UploadFailed { error })` → "⚠ Upload failed: {error}".
- `FileTransfer(FtEvent::IbbSessionOpened { sid, from, block_size })` →
  "📁 IBB: сессия {sid} с {from} открыта". Событие исходящее и эмитится только
  по IQ-result на наш `<open/>` (XEP-0047 §5): отправленный `<open/>` — ещё не
  открытая сессия, собеседник вправе ответить `<error/>`, и тогда приходит
  `IbbSessionFailed` с текстом отказа.
- `FileTransfer(FtEvent::IbbSessionClosed { sid, data })` → "📁 IBB: сессия
  {sid} завершена, {len(data)} байт получено".
- `FileTransfer(FtEvent::IbbData { sid, seq, .. })` → только в debug-логе.

Для прогресса используем простые сообщения в статус-буфере:
"📤 Uploading {filename}… (42%)" — обновляем при каждом чанке.

Прогресс-бар опционален, в первой реализации — просто сообщения.

### 5.5. Приём IBB-файлов

О приёме сообщает не `IbbSessionOpened` (он принадлежит исходящей стороне):
входящий `<open/>` виден по первому `IbbData`, а завершенная передача — по
`IbbSessionClosed` с накопленными данными. Показываем пользователю уведомление в
статус-буфере: "📁 Входящий файл от {from} (sid={sid})".
После `IbbSessionClosed` — предлагаем сохранить. Сохраняем в
`$XDG_DOWNLOADS/xmpp-tui/{filename}`, без диалога (первая версия).

---

## 6. Зависимости (Cargo.toml)

```toml
# HTTP клиент для HTTP Upload (XEP-0363)
reqwest = { version = "0.12", default-features = false, features = ["rustls-tls"] }

# Определение MIME-типа по расширению
mime_guess = "2"

# Или через мультипарт, если reqwest не справится напрямую с PUT body
# tokio-util = "0.7"  # для streaming, если файлы большие
```

Примечание: `xmpp-parsers` уже содержит IBB-типы, дополнительный парсер
не нужен.

---

## 7. План реализации — фазы

### Фаза 1: HTTP Upload — базовый (discovery + slot + PUT + отправка ссылки)

1. **Cargo.toml**: добавить `reqwest`, `mime_guess`.
2. **src/ft.rs**: модуль с `FtState`, `UploadSlot`, типами, интеграцией.
3. **config.rs**: `UploadConfig` (service jid, enabled).
4. **xmpp.rs**:
   - При `Event::Online` → disco#info сервера для поиска upload-компонента
     (если не задан явно).
   - Новый `XmppCommand::FileTransfer(FtCommand::RequestSlot)`.
   - Обработка IQ-result с `<slot>`.
   - Новый `XmppEvent::FileTransfer(FtEvent::UploadSlotReady)`.
5. **tui.rs**:
   - `/upload` команда.
   - Обработка `UploadSlotReady`: `reqwest::Client::put().body().send()`.
   - Отправка GET-URL в чат после успешного PUT.
6. **completion.rs**: добавить `"upload"` в COMMANDS.

### Фаза 2: In-Band Bytestreams (XEP-0047) — исходящие

1. **ft.rs**: IbbSession, работа с seq, чанкование.
2. **xmpp.rs**:
   - `XmppCommand::FileTransfer(FtCommand::IbbSend)`.
   - Построение `IBB Open` → парсинг ответа → чанки Data → Close.
   - Обработка `Iq::Get` для поддержки входящих IBB (параллельно).
3. **tui.rs**: `/ibb` команда.
4. **completion.rs**: `"ibb"`.

### Фаза 3: IBB — входящие + сохранение

1. **xmpp.rs**: Обработка входящих `Ibb::Open`, `Ibb::Data`, `Ibb::Close`.
2. **ft.rs**: Накопление данных из чанков, валидация seq.
3. **tui.rs**: Уведомления о входящих, автосохранение.
4. Отправка ошибок при out-of-order seq.

### Фаза 4: Улучшения

- Прогресс-бар / статус активных передач (`/ft-status`, индикаторы).
- Отмена передачи.
- Передача файлов через `Out-of-Band Data` (XEP-0066) как альтернатива
  простому URL в body.
- Автоматический выбор HTTP Upload / IBB в зависимости от размера файла
  и доступности сервисов.
- Resume IBB-сессий при reconnect (через Stream Management).
- Кеширование upload-компонента между переподключениями.
- Приём больших файлов потоковым накоплением (вместо `Vec<u8>` в памяти).

---

## 8. Важные технические детали

### 8.1. ID для slot-запросов

Используем тот же счётчик PING_COUNTER (AtomicU64), что и в xmpp.rs:
```rust
let id = format!("upload-{}", PING_COUNTER.fetch_add(1, Ordering::Relaxed));
```
Вешаем callback по `id` в `FtState.pending_slots`.

### 8.2. Значения заголовков PUT

Заголовки из `<header>` ответа сервера — обязательные для PUT-запроса.
`reqwest::RequestBuilder::header()` принимает `HeaderValue`, который
валидирует ASCII-совместимость. Пустые или битые значения не проходят —
возвращаем ошибку, не делаем PUT.

### 8.3. Content-Type и PUT

HTTP Upload сервер требует Content-Type при PUT, который может отличаться
от переданного в slot-запросе. Сервер возвращает `Content-Type` в GET URL,
обычно тот же, что в запросе.

### 8.4. Big files

Файлы > 10 MiB лучше не читать в память целиком. Используем
`reqwest::Body::wrap(reader)` для streaming. В первой реализации — простой
`Vec<u8>`.

**Реальность.** Стриминга нет: файл читается в `Vec<u8>` целиком. Граница
отсечена до чтения — см. §1.3: размер берётся из `metadata()`, файл поверх
более тесного из двух пределов (наш кап и `max_file_size` компонента) не
читается вовсе. Предупреждение «прочитали, но предупреждаем» из кода убрано:
оно ничего не останавливало.

### 8.5. IBB seq wrapping

seq — u16, обёртка через 65535 → 0. Это не конец сессии. Единственный
способ закрыть — `<close/>`. Проверка `seq != expected_seq` → закрываем
с ошибкой.

### 8.6. Идентификаторы сессий IBB

Создаём UUID v4 или используем `PING_COUNTER`:
```rust
let sid = format!("ibb-{}", PING_COUNTER.fetch_add(1, Ordering::Relaxed));
```

### 8.7. IBB Timeout

Если после открытия сессии данные не приходят > 30 секунд — закрываем
сессию по таймауту.

---

## 9. Файлы для изменения

| Файл | Что делаем |
|------|-----------|
| `Cargo.toml` | Добавить `reqwest`, `mime_guess` |
| `src/lib.rs` | `pub mod ft;` |
| `src/ft.rs` | Новый модуль (весь FT-логик) |
| `src/config.rs` | `UploadConfig` + поле в `AccountConfig` |
| `src/xmpp.rs` | `XmppCommand::FileTransfer`, `XmppEvent::FileTransfer`, `FtState` в цикле, обработка IQ |
| `src/tui.rs` | `/upload`, `/ibb`, `/ft-status` команды, обработка FtEvent |
| `src/completion.rs` | `"upload"`, `"ibb"`, `"ft-status"` в COMMANDS |
| `xmpp-tui.example.toml` | Секция `[account.upload]` |
| `README.md` | Упоминание файлообмена (опционально) |

---

## 10. Тестирование

- **Unit-тесты** в `ft.rs`: чанкование по block-size, seq wrapping,
  парсинг slot-ответа.
- **Интеграционные**: проверка, что HTTP Upload slot IQ строится
  корректно (тесты построения XML в xmpp.rs).
- **Серверные моки**: с `wiremock` для проверки PUT-запроса и disco.
- **IBB sequence**: тест на корректную обработку seq-обёртки, on out-of-order.

Полевые тесты: на ejabberd/Prosody с модулем `mod_http_upload`.
