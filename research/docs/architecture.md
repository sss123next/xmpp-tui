# sim-im: проект архитектуры мессенджера

> **Роль документа:** архитектурный обзор и синтез — мост между исследованиями и спецификациями.
> Детальные протокольные описания вынесены в SIM-* specs (`sim-im-spec/`).
> Этот документ содержит принятые решения, обоснования и cross-cutting анализ,
> которые не вошли в spec.
>
> **Навигация по секциям:**
> - §2 (модель данных) → **SIM-0006** (Event Log), **SIM-0001** (Wire)
> - §3 (транспорт) → **SIM-0003** (Transport), **SIM-0001** (Wire)
> - §4 (E2E) → **SIM-0005** (Encryption), **SIM-0002** (Identity)
> - §14 (ошибки) → **SIM-0001** §4 (ErrorFrame)
> - §15 (DataStream) → **SIM-0001** §3.1
> - §16 (конференции) → **SIM-0006** §5 (Membership)
> - §7, §18 (планы) → **PLAN.md**
> - §11 (research sweep) — полный анализ в `research/archive/research-sweep.md`

Документ-синтез. Основан на первичных источниках (RFC 1459/2810–2813, RFC 6120/6121 + XEP-0198/0280/0357/0363/0384, matrix-spec content + state resolution v2, docs c-toxcore, Bitmessage whitepaper) и аудитах/фидбэке (Nebuchadnezzar-megolm 2022, Soatok 2024, HN-обсуждения, PyBitmessage RCE 2018, Bitmessage post-mortem 2024). Расширенная версия таблицы — с Bitmessage. Детали — в KB: `research/im-architectures::*`, принципы — `requirements/sim-im::design-principles`.

**Важно:** данный документ описывает ядро архитектуры. Ключевые cross-cutting constraints — отсутствие DNS-блокировки, отказ от TLS CA, everyone-is-server mode, offline в serverless — разобраны в отдельном документе `research/constraints-analysis.md`. Ниже в разделах 3 и 4 приведены итоговые решения; полный анализ альтернатив — в constraints-analysis.md.

## 0. Приоритеты и технологический стек

### Приоритеты
1. Надёжность/стабильность
2. Простота
3. Масштабируемость (виртуально бесконечная)
4. Безопасность
5. E2E — просто и надёжно

Правило конфликта: **надёжность не торгуется**; далее простота важнее масштаба, масштаб важнее функционального богатства; безопасность и e2e реализуются так, чтобы не ломать 1–3.

### Технологический стек (определён 2026-11, уточнён 2026-11)
Rust MSRV 1.91+ / tokio 1 / **iroh 1.4.1** (QUIC + Mainline DHT + hole-punching + relay) / rustls 0.23.46+ (Raw PK RFC 7250) / **russh 0.65+** (SSH client + server library, pure Rust) / redb 4.5 (embedded storage) / libsodium-rs 0.3 (tested 0.3.1) + blake3 1.8 + dalek-3 / serde 1 + **pack-io 2.0** (wire, schema evolution + zero-copy, `#![forbid(unsafe_code)]`, взамен bincode — UNMAINTAINED RUSTSEC-2025-0141) / HTTP-fallback (h2/WS/LP) / SSH fallback (russh). Double Ratchet — на BLAKE3 XOF ratchet (без внешнего crate). Планируется на M4+: opaque-ke (key registration). Полная таблица — §10.

## 1. Уроки, из которых выведена архитектура

| Система | Что берём | Что отвергаем (с доказательством провала) |
|---|---|---|
| IRC | минимализм wire-формата; capability negotiation (IRCv3 CAP/cap-notify) | глобальная репликация состояния «все серверы знают всех» → O(N²), net split при обрыве любого линка, каскады конгестии (RFC 2810 §6.1–6.4); security = «believed to be irrelevant» (§7) |
| XMPP | per-domain authority + DNS-роутинг; семантика SM (0198)/MAM (0363)/Carbons (0280); OMEMO AES-SIV key wrap для групповых ключей | e2e как опция → экосистема заморожена на OMEMO draft 0.3; надёжность доставки вынесена в XEP-латку; push (0357) = Deferred; plaintext-путь существует ⇒ деградация экосистемой |
| Matrix | детерминированный резолв состояния из DAG без внешнего консенсуса; soft-fail vs reject; sliding sync для больших аккаунтов | цена: spec content 1.4 МБ, e2e-модуль 2137 строк, алгоритм state resolution v2 (auth difference + reverse topological power ordering + mainline), room versions 1–12 = вечные миграции; control plane не аутентифицирован ⇒ атака «homeserver добавляет своего участника в e2e-комнату» |
| Tox | cookie-exchange handshake (DoS-resistance без amplification); lossless layer с NAK-retransmit; UDP↔TCP-relay миграция без разрыва; relay = недоверенный транзит; «real node behavior» verification (Hardening.txt) | отсутствие нормативной спеки («реализация = спецификация»); нет store-and-forward ⇒ офлайн-получатель = потеря сообщения, нет push/истории; group ratchet прошёл circles→minpgc→GC v2 (три несовместимых поколения) |
| Bitmessage | all-to-all broadcast = min метаданных; анти-spam PoW; ECIES+AES-256-CBC (знакомая crypto-stack) | O(N²) трафика = не масштабируется совсем; PoW 4 мин/сообщение убивает real-time; 2-day TTL + exponential backoff = poor offline delivery; AES-256-CBC без AEAD (CBC padding oracle surface); проект мёртв (RCE zero-day 2018, заброшен после 2018) |

Каталог провалов (детали в `::comparison`): глобальный state; неаутентифицированный control plane; опциональный e2e; самописная криптография и парсеры (libolm CVE-2024-45191/45192/45193: AES S-box cache-timing, base64 timing, Ed25519 malleability без проверки `S < n`); ключевые церемонии (cross-signing + SSSS + recovery key + dehydrated devices + olm unwedging = десятки MSC); отсутствие store-and-forward; «надёжность как расширение».

### 1.1 Дополнительные системы

**Prosody** (XMPP, Lua): модульная архитектура поверх libevent, легковесный сервер малых/средних деплоев. Добавлен в KB: `research/im-architectures::prosody`.
**Bitmessage** (см. таблицу выше): PyBitmessage 45k LOC, проект мёртв с 2018 (RCE zero-day, wiki frozen 2020). KB: `::bitmessage`, `::feedback-bitmessage`.

### 1.2 UX-эталоны GUI-клиента (Telegram / Element / FluffyChat)

Уроки §1 — про протоколы. По GUI-клиенту (§17) точка отсчёта ожиданий задаётся тремя живыми
приложениями, а не абстрактным «обычным мессенджером». Полная панель, метод и открытые вопросы —
[`research/gui-ux-benchmarks.md`](gui-ux-benchmarks.md); здесь — нормативная часть.

| Эталон | Класс ожиданий | Что берём | Что не берём | Статус |
|---|---|---|---|---|
| **Telegram** | Массовый пользователь desktop+mobile; скорость и история как данность | **Поиск** (подтверждённый сигнал: людям нравится) — мгновенный, глобальный, с прыжком к сообщению в контексте и фильтрами | Модель доверия: облачный поиск возможен лишь потому, что чаты не E2EE по умолчанию | ✅ Полный анализ: multi-device, conversation list, composition, media, notifications, group/contact |
| **Element** (Web/Desktop/X) | Тот же класс задач, что у нас: комнаты, E2EE, мультисерверность, N устройств | Где E2EE-UX дорожает и как это показывают пользователю (наш будущий случай «дыр индекса») | Ceremonial overload (verification/SSSS/cross-signing) — уже отклонено в §1 Matrix | ✅ Полный анализ: multi-device, Spaces, WYSIWYG, media, push rules, power levels |
| **FluffyChat** | Не-технический пользователь, mobile-first | Дешёвые мобильные паттерны навигации и онбординга; «как выглядеть обычным приложением» | Упрощения, которые врут о модели безопасности | ✅ Полный анализ: TOFU, markdown, blurhash, UnifiedPush, chat creation |

**Правило:** расхождение с эталоном в модели доверия догматично и приветствуется (E2E несъёмный, §4);
расхождение в отзывчивости, навигации и поиске — дефект sim-im. Первичники клиентов (код
Telegram/Element/FluffyChat) **скачаны** (`research/sources/`, shallow-клоны; карта — `gui-ux-benchmarks.md`
§11), что позволяет перейти от наблюдения поведения к чтению реализации.

**Негативный фидбэк пользователей эталонов** — 22 проблемы, собранные из GitHub issues, Reddit и
кодовой базы. Полный анализ: [`research/analysis/benchmark-negative-feedback.md`](analysis/benchmark-negative-feedback.md).
Сводка с привязкой к решениям sim-im: `research/analysis/gui-research-synthesis.md` §12.
**Вывод:** 13 проблем исключены архитектурно (E2E несъёмный, Rust, Iced, relay, encrypted metadata),
6 адресованы дизайном, 3 — shared risks с митигациями. Ни одна проблема эталонов не повторяется
в sim-im как есть.

### 1.3 TUI-референсные клиенты (Poezzio / mcabber / WeeChat) — не эталоны

Для общего понимания TUI-архитектур скачаны (shallow-клоны, `research/sources/tui/`) три известных
консольных мессенджера. Они **не являются UX-эталонами** (в отличие от §1.2) и служат только как
референс реализации: структура кода, модель ввода-вывода, организация экранов.

| Клиент | Протокол | Язык | Репозиторий | Что внутри |
|---|---|---|---|---|
| **Poezzio** | XMPP | Python | [`github.com/poezio/poezio`](https://github.com/poezio/poezio) | `poezio/` — модули: контакты, MUC, строка ввода, XMLConsole |
| **mcabber** | XMPP | C | [`github.com/McKael/mcabber`](https://github.com/McKael/mcabber) | `mcabber/` — screen, history, hbuf, commands, roster |
| **WeeChat** | IRC | C | [`github.com/weechat/weechat`](https://github.com/weechat/weechat) | `src/` — core, gui (curses), plugins (irc, relay, …) |

Подробнее: [`research/clients/tui-reference-clients.md`](clients/tui-reference-clients.md).

### 1.4 Глубокий анализ поиска в эталонах

Детальный разбор того, что из search-архитектуры Telegram / Element / FluffyChat ложится на
sim-im, что нет, и как решать проблемные места — в отдельном документе:
[`research/analysis/search-architecture-analysis.md`](analysis/search-architecture-analysis.md).
Выводы оттуда нормативно зафиксированы в §17.8.

### 1.5 E2EE UX в эталонах

Анализ того, как Element / FluffyChat / Telegram показывают шифрование, верификацию устройств
и ошибки расшифровки — [`research/analysis/e2ee-ux-analysis.md`](analysis/e2ee-ux-analysis.md).
Заметки о том, что именно не так с верификацией в Matrix и как мы не повторяем эти ошибки —
[`research/analysis/matrix-verification-ux-pitfalls.md`](analysis/matrix-verification-ux-pitfalls.md).
Свод негативной обратной связи по всем эталонам (Telegram, Element, FluffyChat, Matrix) с
анализом «касается ли нас» — [`research/analysis/benchmark-negative-feedback.md`](analysis/benchmark-negative-feedback.md).
Анализ multi-device sync UX (device linking, onboarding, device list, read state, key management) —
[`research/analysis/multi-device-sync-ux.md`](analysis/multi-device-sync-ux.md).
Анализ conversation list UX (сортировка, поиск, pinned, unread, группировка) —
[`research/analysis/conversation-list-ux.md`](analysis/conversation-list-ux.md).
Анализ message composition UX (поле ввода, форматирование, emoji, attachments, reply/edit) —
[`research/analysis/message-composition-ux.md`](analysis/message-composition-ux.md).
Анализ media handling UX (изображения, видео, файлы, превью, галерея) —
[`research/analysis/media-handling-ux.md`](analysis/media-handling-ux.md).
Анализ notification UX (desktop/push уведомления, mute, DND, sound, badge) —
[`research/analysis/notification-ux.md`](analysis/notification-ux.md).
Анализ group & contact management UX (профиль, группы, member list, права, invite) —
[`research/analysis/group-contact-ux.md`](analysis/group-contact-ux.md).
Анализ error & recovery UX (ошибки сети, reconnect, send failure, decryption failure) —
[`research/analysis/error-recovery-ux.md`](analysis/error-recovery-ux.md).
Анализ voice/video calls UI (звонки, controls, PiP, screen share, device selection) —
[`research/analysis/calls-ux.md`](analysis/calls-ux.md).
Анализ onboarding & FTUE UX (первый запуск, регистрация, seed phrase, первое сообщение) —
[`research/analysis/onboarding-ftue-ux.md`](analysis/onboarding-ftue-ux.md).
Нормативная фиксация — в §4.7.

# I. Core Architecture

## 2. Ядро: модель данных и доставки

> **Детальная спецификация:** SIM-0006 (Event Log), SIM-0001 (Wire Format).

### 2.1 Conversation log — единственный примитив
- Разговор (conversation) = **append-only лог** событий с монотонно возрастающим `seq` (uint64), назначаемым **владельцем разговора** (owner-server). Событие: `{conv_id, seq, author_device, kind, body, sig}`.
- `event_id = BLAKE3(conv_id || le-seq)` — идемпотентный ключ дедупликации.
  **M0: plain hash**, не keyed_hash. Причина: conv_id уже является уникальным BLAKE3-идентификатором,
  непредсказуемым для не-участника. Keyed_hash потребовал бы `conv_key` на уровне sim-core, что
  создало бы круговую зависимость (conv_key выводится в sim-crypto, а EventId нужен в sim-core
  для дедупликации до шифрования). Атакующий, не знающий conv_id, не может предвычислить event_id;
  атакующий, знающий conv_id — уже участник разговора. Idempotency гарантирована: одинаковые
  (conv_id, seq) всегда дают одинаковый event_id.
  **M1+ (domain-separated):** когда conv_key доступен (на уровне E2E), используется
  `EventId = BLAKE3(conv_key || "event_id" || conv_id || le-seq)`, предотвращающая
  предвычисление EventId релеем, знающим только conv_id.
  Повторная доставка того же `event_id` = no-op
  (серверы и клиенты обязаны быть идемпотентными; урок Synapse: «idempotent transactions» как слой).
- История = лог; «прочитано», «доставлено», реакции, правки, redaction = **отдельные типы событий в том же логе** (redaction удаляет содержимое, оставляя envelope и подпись — antipattern Matrix-redactions с их сложными правилами). Protocol-level redaction осуществляется через `MembershipOp::Redact` (0x06) в membership chain (SIM-0006 §7); client-side redaction mark — через `Reaction{kind: "delete"}`.
- Никакого глобального состояния сети. Есть только: реестр conversation у каждого узла,
  реестр node_id → current IP (DHT, не DNS). DNS и TLSA — только опциональный bridge-режим
  для доменных имён (см. §2.4).

### 2.2 Доставка = ack-курсоры
- Клиент хранит `cursor` на разговор; доставка = «шлёт события с seq > cursor» + long-poll/стрим-соединение. Обрыв → resume по курсору: **нет** «stream management» как отдельной XEP-надстройки, resume — семантика ядра (урок XEP-0198, ставим в базу).
- Доставка at-least-once; дедупликация по `event_id`; порядок внутри разговора задаёт owner по `seq` → все участники видят один и тот же порядок без консенсуса.
- Push = отдельный «push subscription» ресурс: сервер хранит зашифрованный payload, отправляет в push-транспорт токен + nonce; содержимое не раскрывается (урок XEP-0357 Deferred — делаем обязательной частью ядра, а не отложенным расширением).

  **Протокол push-уведомлений:**

  1. **Регистрация:** устройство (thin node) отправляет своему full node **PushRegister** (кадр `0x16`, см. SIM-0001 §3.1): `{device_id, push_type, push_token, refreshed_at_ms, signature: Ed25519_sign(device_sk, canonical(...))}`. Full node проверяет подпись по device-list и сохраняет привязку device_id ↔ push_token.
  2. **Ротация токенов:** при смене push-токена (переустановка приложения, смена платформы) устройство шлёт новый `PushRegister`. Старый токен удаляется. Full node может принудительно запросить ре-регистрацию (TTL 30 дней).
  3. **Формат push-payload:** full node создаёт **PushMessage** (кадр `0x17`, см. SIM-0001 §3.1) и передаёт его внутреннему push-шлюзу, который форвардит на APNs/FCM:
     ```
     PushPayload {
       conv_id: BLAKE3(conv_key),          // 32 bytes, для идентификации разговора
       event_seq: u64,                     // seq нового события
       sender_node_id: [u8; 32],          // NodeId отправителя (32 bytes)
       encrypted_preview: Vec<u8>,         // XChaCha20-Poly1305(conv_key, "push" || event_type || preview_text)
       nonce: [u8; 24],
       has_payload: bool,                  // true = preview есть; false = pull-нотификация
     }
     ```
     **Лимит 4 KB (APNs/FCM).** Распределение: mandatory поля ~50 B + encrypted_preview до 4000 B.
     Если `encrypted_preview` превышает лимит (key-package, membership update) — `has_payload = false`,
     `encrypted_preview = []`; клиент при получении поднимает полное соединение и забирает событие по курсору.
  4. **Шифрование preview:** отдельный ключ `push_key` = BLAKE3 XOF(conv_key, "sim-im v1 push preview"), чтобы даже при компрометации push-канала не раскрывался conv_key. Preview содержит минимум: имя отправителя (зашифрованное) и тип события.
  5. **Доставка:** full node → PushMessage (0x17) → push-шлюз → APNs/FCM gateway → device. Device расшифровывает preview и показывает уведомление. При тапе — поднимает QUIC-соединение для sync.
  6. **Резерв:** если push-доставка не удалась (токен умер, gateway вернул ошибку) — full node переходит на pull (офлайн-сообщение будет доставлено при reconnect). Push-ошибка (InvalidToken, Unregistered) удаляет токен и помечает устройство как push-недоступное.
- Rate/reconnect: экспоненциальный backoff с jitter и **obey server retry-after**; серверы при реконнекте делают incremental sync по курсору, а не полный снапшот (анти-IRC §6.3 каскады).

### 2.3 Large rooms
- **Fan-out модель** (исправлено с учётом ограничений DHT): Kademlia DHT не предназначен для
  push-доставки (pull-based, lookup/store). Для fan-out событий N участникам используются
  два механизма:
  1. **Прямые соединения** (через DHT lookup + PEX + NAT traversal):
     owner (или replica) поддерживает QUIC/TCP-соединение с каждым full node участника;
     соединения устанавливаются при join и переустанавливаются при reconnect.
     Для 10⁴ участников: 10⁴ соединений — возможно для full node, неприемлемо для thin node.
  2. **Relay mesh** (альтернатива): на базе gossipsub-подобного flooding (по образцу libp2p
     gossipsub, RFC для sim-im). Owner публикует событие в relay mesh; relay-узлы (full nodes)
     формируют mesh и пересылают события подписанным участникам. Thin/edge nodes получают
     от одного ближайшего relay (fan-in из mesh).
- Выбор режима fan-out (прямые vs mesh) настраивается per-conversation: для малых групп
  (< 50 участников) — прямые соединения; для крупных — relay mesh.
- События с seq > cursor доставляются окнами («sliding window», урок MSC4186),
  members/профили — lazy по запросу страницами.
- Владелец разговора может быть **replicated** (owner + replicas) для ёмкости:
  реплики обслуживают read-path и fan-out, write-path идёт через owner ⇒ порядок `seq`
  остаётся единым источником истины, state resolution не нужен вовсе.

### 2.4 Федерация (и её отсутствие — DHT-режим)
- Идентификатор: `user@domain` (bridge-режим, опционально) или `user@node_id_base32` (native, без DNS).
  Native-режим НЕ использует DNS вообще. Bridge-режим (user@domain) конвертирует domain → node_id
  через DHT-запрос (не через DNS SRV — DNS только если DHT недоступен, что означает
  деградацию до централизованного lookup).
- **Маршрутизация: DHT + PEX + mDNS + QR** (не DNS; DNS — только опциональный bridge-ускоритель).
  node_id = BLAKE3 keyed_hash(BLAKE3("sim-im v1 nodeid"), Ed25519_pubkey). DHT (Kademlia) отображает node_id → current адрес.
  Bootstrap через seed-ноды. PEX для ускорения и LAN. mDNS для локальной подсети zero-conf.
  QR для out-of-band.
- **Аутентификация: по node_id через TLS 1.3 + Raw Public Key (RFC 7250).**
  Никакого Noise в транспорте, никаких X.509 CA, никаких TLS цепочек.
  TLS handshake передаёт Ed25519 pubkey как SubjectPublicKeyInfo; клиент сверяет
  BLAKE3 keyed_hash(BLAKE3("sim-im v1 nodeid"), pubkey) с ожидаемым node_id (из DHT/QR/PEX). Детали — в §3.
- DNS и TLSA (DANE) — только опциональный bridge-режим для доменных имён. TLSA требует DNSSEC
  (RFC 4033-4035), а DNSSEC — работающего DNS. В core protocol TLSA не используется.
- Сервер участника подписывает «join/leave intent», **владелец разговора не может** добавить участника незаметно: события состава подписаны автором устройства и включаются в хеш-цепочку (`prev_hash`), клиент проверяет всю цепочку при первом подключении к разговору (урок атаки #1 Nebuchadnezzar).
- **Invite-протокол** (member events): приглашение в разговор = событие типа `member` в conversation log. Процедура:
  1. Owner создаёт member event с `membership: "invite"` для целевого устройства.
  2. Если получатель офлайн — owner помещает encrypted invite в mailbox получателя (через mailbox-протокол, §3.5.2). Mailbox payload: `{type: "invite", conv_id, encrypted_conv_key, member_event_hash, owner_device}`.
  3. Получатель при reconnect проверяет mailbox → расшифровывает conv_key. Если pairwise DR с отправителем существует — шифруется на DR-ключе. Если нет (первый контакт) — через TLS Exporter (RFC 5705): `XChaCha20-Poly1305(TLS-Exporter("EXPORTER:sim-im v1 invite", sender_id\|recipient_id, 32), conv_key\|conv_id)`. Этот же ключ инициализирует pairwise DR (§4.2), повторный key exchange не нужен.
  4. Accept: получатель создаёт `member {target: self, membership: "join"}`, подписывает и публикует в conversation log.
  5. Decline: не публикует join. Owner видит TTL timeout → удаляет pending invite.
  6. Kick/ban: owner создаёт event с `membership: "kick"` или `"ban"`.
- Разговор между узлами = peering через DHT; нет «все знают всех». Состояние реплицируется только участникам.

### 2.5 Модель угроз (Threat Model)

**Активы под защитой:**
1. **Содержимое сообщений** — конфиденциальность и целостность E2E-зашифрованных payload'ов.
2. **Ключи разговоров** — secrecy групповых и pairwise ключей; компрометация компрометирует разговор.
3. **Метаданные графа общения** — кто с кем, когда, как часто. Mailbox-ноды видят факт sender→receiver.
4. **Идентичность (node_id)** — защита от подмены: атакующий не может выдать себя за другой node_id.
5. **Device-list и membership chain** — целостность: атакующий не может добавить/удалить устройство или участника без подписи владельца.

**Модель противника (Dolev-Yao + сетевой):**
- Противник контролирует сеть: может перехватывать, модифицировать, задерживать, переупорядочивать, уничтожать пакеты на любом канале (включая QUIC, TCP, HTTP).
- Противник может быть **владельцем full node**, через который проходит трафик (relay, mailbox).
- Противник может быть **соучаствующим full node** (коллаборация с другим full node'ом для подмены данных).
- Противник **не может** взломать криптографические примитивы (BLAKE3, XChaCha20-Poly1305, Ed25519, X25519) при правильной реализации.
- Противник **не может** подделать подпись Ed25519 без доступа к private key (предполагается safe implementation, strict `S < n`).
- Противник может попытаться **store-now-decrypt-later** (PQ-угроза). Выходит за рамки M0–M3.

**Trust boundaries:**
```
[Отправитель device] ← TLS 1.3 + Raw PK → [Relay/Mailbox node] ← TLS 1.3 + Raw PK → [Получатель device]
         ↓ E2E (DR / sender-keys)                              ↓ E2E (DR / sender-keys)
    [E2E payload, conv_key]                              [E2E payload, conv_key]
```
- TLS защищает канал от сетевого противника (MITM, перехват).
- E2E защищает содержимое от узлов транзита (relay, mailbox, full node).
- Relay/mailbox видит: факт sender→receiver, размеры пакетов, timing. Не видит содержимого.
- Full node (owner разговора): видит membership (кто в разговоре), метаданные событий, но не содержимое (если не участник разговора).
- Owner разговора (если участник): видит всё, что и любой участник + seq ordering. Не может подделать подпись события от чужого device.

**NOT in scope (M0–M3, deferred):**
- Traffic analysis resistant routing (onion routing, timing obfuscation) — deferred to M4+.
- PQ-cryptography — deferred to M5+.
- Anti-Sybil for DHT — deferred to M4+.
- Formal verification (Tamarin) — deferred to M5.

### 2.6 NAT Traversal

sim-im работает в гетерогенной сети: часть узлов за NAT (CGNAT, симметричный NAT, корпоративный NAT),
часть — с публичным IP (full node, relay node). Стратегия NAT traversal:

| Уровень | Механизм | Когда срабатывает |
|---|---|---|
| **QUIC connection migration** | RFC 9000 §9: смена адреса без разрыва соединения; клиент шлёт PATH_CHALLENGE/RESPONSE новому адресу | NAT rebinding, смена сети (WiFi→LTE). Не помогает при первичном соединении за NAT |
| **UDP hole-punching** (для QUIC) | DHT lookup даёт внешний адрес пира; обе стороны шлют пробные UDP-пакеты; при симметричном NAT — порт предсказуем (тайминг) | Первичное соединение двух узлов за NAT |
| **TCP hole-punching** | Аналогично UDP, но через TCP simultaneous open (RFC 9293 §3.5). Меньший процент успеха | Когда UDP заблокирован, а TCP hole-punching возможен |
| **Relay (TURN-like)** | Relay-нода перенаправляет зашифрованные кадры (как Tox TCP relay). Не видит E2E-ключи | Когда hole-punching не удался (симметричный NAT, корпоративный прокси) |
| **HTTP fallback (WS/h2/LP)** | TLS через порт 443, WebSocket Upgrade или long-poll | QUIC/TCP заблокированы полностью (см. §3.1) |

**Конфигурация relay-нод:**
- Каждый узел может иметь список доверенных relay-нод (хардкод/конфиг/DHT-announce).
- Relay-нода аутентифицирует peer по node_id (TLS + Raw PK). Слой авторизации (кто и на каких условиях может использовать relay) — см. §3.4 Relay & Storage Access Control.
- Для thin node: relay назначается при bootstrap через DHT lookup типа `_relay._sim-im` или статическим конфигом.
- Для full node: relay не нужен (публичный адрес / статический порт).

**ICE-like но без ICE:**
sim-im НЕ использует ICE (Interactive Connectivity Establishment, RFC 8445) по двум причинам:
1. ICE требует STUN-сервера (RTCP-адрес) — это внешняя инфраструктура, противоречит «нет блокирующей зависимости».
2. ICE оптимизирован для RTP/RTCP (media), не для IM-push.
Вместо ICE — многоуровневый пробой: QUIC hole-punch → TCP hole-punch → relay → HTTP fallback.
Выбор уровня фиксируется в caps-negotiation при handshake.

### 2.7 Network Discovery Modes (режимы обнаружения)

Клиент может работать в одном из трёх режимов обнаружения peers и relay.

- **`auto`** — полный автопоиск (DHT + mDNS + PEX + OOB). Bootstrap chain: oob → mDNS → DHT → PEX → hardcoded seed.
- **`manual`** — только статический конфиг. DHT/mDNS/PEX отключены. Для изолированных/high-security сетей.
- **`hybrid`** — комбинация: relay discovery (auto|manual) независимо от peer discovery (auto|manual). Типовые варианты: relay-manual (свои relay, пиры где угодно), peers-manual (закрытая группа), air-gap.

**Совместимость:** режим — свойство клиента, не протокола. Клиенты с разными режимами взаимодействуют, если есть хотя бы один общий канал (общий relay, или peer в `known`).

**Безопасность:** `auto` — низкая metadata privacy (DHT leak), высокая надёжность; `manual` — полная privacy, низкая надёжность (только конфиг); `hybrid` — средняя.

```rust
pub enum DiscoveryMode { Auto, Manual, Hybrid { relay_sub: DiscoverySubMode, peers_sub: DiscoverySubMode } }
pub enum DiscoverySubMode { Auto, Manual }
```

TOML config:
```toml
[network]
mode = "auto" | "manual" | "hybrid"
relay_mode = "auto" | "manual"
relay_servers = ["host:port", ...]
peer_mode = "auto" | "manual"
peer_known = [{ node_id = "...", addrs = [...] }]
```

#### 2.7.1 Network State Persistence (SIM-0009)

Для ускорения переподключения после рестарта адреса пиров и известные relay-ноды
сохраняются в локальное redb-хранилище (`~/.local/share/sim-im/network-state.db`):

- **Peer addresses:** до `max_addrs_per_peer` (по умолчанию 128) последних адресов
  на пир, сгруппированных по `EndpointId`, с дедупликацией и сортировкой.
- **Known relays:** список публичных relay-нод с приоритетом, восстанавливаемый
  при старте.
- **Lifecycle:** загрузка при старте → мерж в `PeerTable` → batch-сохранение
  в runtime → flush при graceful shutdown.

Конфигурация — отдельная секция `[network_state]` в TOML (см. SIM-0009).

#### 2.7.2 Address Synchronisation + Path Selection (M3)

После установки защищённого соединения между двумя взаимно авторизованными
нодами (§3.4) происходит обмен адресами для оптимизации дальнейшей маршрутизации.

**Контекст:** существующий PEX (Peer Exchange, §2.7) обменивается *третьими*
сторонами — «вот каких пиров я знаю». Address Sync — это обмен *собственными*
адресами отправителя: «вот как можно достучаться **до меня**». Это два
разных механизма.

**Протокол AddressAnnounce:**

```
Node A → Node B  (поверх защищённого DataStream, §15.1):
  AddressAnnounce {
    node_id:        [u8; 32],        // Ed25519 public key отправителя
    seq:            u64,             // монотонный счётчик (для свежести)
    transport_addrs: Vec<TransportAddr>,
    relay_url:      Option<String>,  // relay для NAT traversal (если есть)
    relay_policy:   RelayPolicy,     // что этот relay разрешает ($3.4)
    mode_pref:      ConnectionModePref,
    timestamp_ms:   u64,
    signature:      [u8; 64],        // Ed25519(node_id || seq || addrs || timestamp)
  }

  TransportAddr {
    transport: TransportType,  // Quic | Tcp | Ws
    addr:      SocketAddr,
  }

  ConnectionModePref {
    prefer_direct: bool,   // false = relay-only
    allow_relay:   bool,
  }
```

**Обязательные условия:**
1. AddressAnnounce передаётся **только** поверх уже авторизованного,
   зашифрованного соединения (DataStream, iroh QUIC с проверенным peer_id).
2. Получатель проверяет подпись по `node_id` отправителя.
3. AddressAnnounce НЕ передаётся неподписанным / неавторизованным пирам.
4. SeqNum монотонно растёт; старые объявления отбрасываются.

**Path Selection (выбор наилучшего пути):**

После получения AddressAnnounce (или при инициации соединения через
известные адреса из DHT/PEX/конфига) нода запускает `PathSelector`:

```
1. Собрать все известные адреса для peer_id:
   - AddressAnnounce (если уже соединены)
   - DHT lookup (iroh Mainline)
   - PEX
   - mDNS
   - Статический конфиг (known_peers)

2. Отсортировать по приоритету:
   a) Direct QUIC         (предпочтительно)
   b) Direct TCP/TLS      (если QUIC заблокирован)
   c) Relay QUIC          (NAT traversal)
   d) Relay WS            (крайний случай)

3. Если `mode_pref.prefer_direct == false` (relay-only) —
   пропустить шаги a–b, начать с c.

4. Перебирать по порядку до первого успешного соединения.

5. Закешировать успешный путь для данного peer_id
   (Network State Persistence, §2.7.1).
```

**Реализация:**

| Компонент | Назначение | Статус |
|-----------|------------|--------|
| `AddressAnnounce` wire-формат | sim-transport::address_sync | ✅ реализован (Stages 70–71) |
| AddressSync lifecycle hook | sim-transport: после accept/connect → send AddressAnnounce | ✅ реализован (Stage 71) |
| `PathSelector` | sim-transport: ранжирование+перебор адресов | ✅ реализован (Stage 72) |
| User policy (relay-only) | Config → ConnectionMode::Relay | ✅ есть в конфиге |

**Безопасность:**
- AddressAnnounce подписан Ed25519 — подделать адреса нельзя.
- Получатель принимает адреса только от авторизованного пира (уже
  прошедшего RelayAuthorizer, §3.4).
- relay_url не используется для авторизации — только для маршрутизации.
- PathSelector не раскрывает информацию о недоступных адресах третьим лицам.

**Статус:** M3 — реализовано (Stages 70–72).

### 2.8 Целевые показатели производительности

Ключевые метрики для оценки соответствия приоритету «виртуально бесконечная масштабируемость»:

| Метрика | M0 (single-node) | M1–M2 (P2P) | M4+ (DHT, кластер) |
|---|---|---|---|
| **Пропускная способность** (events/с, один full node) | ≥ 10³/с | ≥ 5×10³/с | ≥ 5×10⁴/с |
| **Задержка delivery p99** (sender → recipient, межсетевой) | ≤ 200 ms (QUIC) | ≤ 500 ms | ≤ 2 s (включая DHT lookup) |
| **Задержка delivery p50** (локальный) | ≤ 50 ms | ≤ 100 ms | ≤ 200 ms |
| **Memory на соединение** (QUIC) | ≤ 128 KiB | ≤ 128 KiB | ≤ 128 KiB |
| **Memory на conversation** (1K событий) | ≤ 4 MiB | ≤ 4 MiB | ≤ 4 MiB |
| **CPU на event** (включение E2E) | — | ≤ 50 µs | ≤ 50 µs |
| **DHT lookup latency** (p95, первый раз) | N/A | N/A | ≤ 10 s |
| **Reconnect после kill -9** (восстановление стейта) | ≤ 100 ms | ≤ 500 ms | ≤ 2 s |
| **Push-доставка** (от full node до device) | N/A | ≤ 10 s (APNs/FCM) | ≤ 10 s |
| **Синхронизация нового устройства** (100 conversations) | N/A | ≤ 30 s | ≤ 30 s |

**Инструменты верификации:**
- M0: `cargo bench` + `criterion.rs` для microbenchmarks (serialization, crypto, framing).
- M1+: chaos-тест (ранее определённый в §2.9) — 10⁴ reconnect/с, 0 потерь.
- M4+: нагрузочный профиль с 10⁶ users / 10³ msg/s на кластере (см. §7 M5).
- Регулярные `perf`/`flamegraph` прогоны для выявления регрессий.

### 2.9 Reliability guarantees

| Свойство | Механизм | Проверка (критерий приёмки) |
|---|---|---|
| Ни потеря, ни дубль в окне курсора | append-only log + cursor resume + идемпотентный `event_id`; window-based dedup (последние 1000 seq) + Bloom filter для старых событий | chaos-тест: 10^4 reconnect/сек на 100 клиентов, 0 потерь, 0 дублей в окне; ≤1% false positive для старых событий |
| Нет split-brain порядка | единственный writer (`seq`) у owner; replicas read-only | partition test: два участника на разных репликах пишут → оба получают один порядок по `seq` |
| Деградация вместо каскада | backoff+jitter, retry-after, incremental sync при реконнекте, fan-out окнами | stress: обрыв owner-link 10^3 раз/сек; трафик реконнектов ≤ O(clients·log) (анти-IRC §6.3) |
| Доставка офлайн (server-based) | store-and-forward у сервера участника + push subscription с encrypted payload | offline 7 дней → полный delivery при reconnect, push без раскрытия содержимого |
| Доставка офлайн (serverless) | friend-mailbox layer: получатель назначает mailbox-узлы (full node'ы друзей), они хранят зашифрованные blob'ы до 30 дней; отправитель retry при обнаружении получателя онлайн через DHT | offline 30 дней → delivery; без mailbox — sender-side queuing + retry при reconnect; 0 раскрытия содержимого (mailbox не знает ключей) |
| Проверяемость состава/ключей | membership chain в хеш-цепочке + подписи устройств; клиент отклоняет key-packages вне цепочки | red-team: colluding server добавляет устройство/участника → клиент показывает тревогу и не расшифровывает (анти-Megolm #1/#2) |
| Целостность шифртекста | Ed25519 подпись по каноническому envelope, strict parser, `S < n` | fuzz + test vectors; 0 malleable подписей |

### 2.10 Simplicity budget

- Спецификация ядра ≤ ~2 000 строк: wire (≈30 кадров), semantics доставки/курсор, membership chain, crypto handshake. Реализация-эталон сервера ≈ 15–25 k LOC (сравнение: Synapse — сотни тысяч; c-toxcore сопоставим по духу «реализация = спека», поэтому у нас спека первична и conformance-тесты генерируются из неё).
- Один язык сервера (Rust, tokio 1 + iroh 1.4 + rustls 0.23), один storage движок (redb — pure Rust, ACID kv-store) — без Redis/Postgres/worker-army как условия существования. RocksDB — опционально M4+ для высоконагруженных full node.
- **Коррекция LOC**: реалистичная оценка эталонного сервера core — **60–90k LOC** (15–25k из первоначального документа занижена в 3–5×, см. §8.1 п.6). Это минимальная оценка для полного стека: transport, storage, delivery, federation, e2e, push, caps. Меньше — только при выносе crypto в отдельную библиотеку и отказе от федерации в первой реализации.
- Расширения: только через caps с conformance-профилем и версией; «WIP» не может быть единственной формой фичи 5 лет (анти-chathistory/read-marker статус в IRCv3).

### 2.11 Metadata Primitives — generic key-value аннотации

Метаданные (профиль пользователя, имя/тема комнаты, иерархия пространств) — **не**
часть ядра. Ядро предоставляет три generic-примитива, на которых клиенты строят
любые схемы без изменения протокола.

#### 2.11.1 `EventPayload` — три variants в core

```rust
pub enum EventPayload {
    /// Обычное текстовое сообщение.
    Text(String),
    /// Произвольные метаданные с domain-неймспейсом.
    /// Core не интерпретирует данные — только хранит и пересылает.
    Metadata {
        /// Domain namespace (e.g. "profile", "room", "space", "bridge:irc").
        /// Лимит: 64 байта printable ASCII.
        namespace: String,
        /// Opaque blob — клиент определяет схему. Storage-level лимит: 64 KB.
        data: Vec<u8>,
    },
    /// Ссылка на другой Event (реакция, редактирование, client-side redaction).
    Reaction {
        /// EventId целевого события.
        target: EventId,
        /// Тип: "👍" для emoji, "edit" для замены, "delete" для redaction.
        kind: String,
        /// Опциональный payload (emoji shortcode, replacement text).
        data: Option<Vec<u8>>,
    },
}
```

#### 2.11.2 Security controls (inline)

| Угроза | Контрмера |
|--------|-----------|
| Oversized namespace (DoS) | Core rejection: `namespace.len() > 64` или non-printable ASCII |
| Oversized data (DoS storage) | Storage-level лимит 64 KB; relay reject > 256 KB |
| Metadata как malware vector | Клиенты НЕ auto-process `data`; binary поля (avatar) — через отдельный `data` sub-key |
| Namespace phishing (`"pr0file"` вместо `"profile"`) | Клиенты exact-match namespace; не fuzzy |
| Reaction.target не существует | Клиент проверяет `contains(event_id)` перед отображением |
| LWW race на metadata | Последний по seq побеждает; клиент пересобирает view при каждом sync |
| Redaction не очищает metadata | Metadata event redactируется как любой другой; `MembershipOp::Redact` (0x06) в membership chain (SIM-0006 §7.1) |
| Replay старых metadata | Idempotency по `event_id`; старый seq игнорируется |

#### 2.11.3 Domain namespaces (конвенция, не core)

| Namespace | Контекст | Где живёт | Ключи |
|-----------|----------|-----------|-------|
| `sim.profile` | Пользователь | Account conversation | `display_name`, `avatar` (binary → GUI), `status` |
| `sim.room` | Комната | Сама комната | `name`, `topic`, `avatar`, `pinned` |
| `sim.space` | Пространство | Комната-пространство | `child_conv_id` (32 bytes), `ordering`, `parent` |
| `sim.bridge` | Bridge-нода | Любая комната | `foreign_id`, `foreign_url` |

Полный реестр зарезервированных namespace'ов с определением payload-типов —
**SIM-0006 Appendix A: Metadata Namespace Registry**.

**Profile:** setDisplayName('Alice') → `Metadata { namespace: "sim.profile", data: ProfilePayload { display_name: "Alice", … } }` в account conversation.
**Room name:** аналогично в conversation log самой комнаты.

#### 2.11.4 Space hierarchy (Matrix-подобное дерево)

Пространство = обычная комната. Клиенты интерпретируют `Metadata { namespace: "space", data: child_conv_id }` как дочернюю.

```
Space "Проект" (conv_id = S)
  ├── child: conv_id(Chat)
  ├── child: conv_id(Design)
  │     └── child: conv_id(Mockups)
  └── child: conv_id(Backend)
```

Клиент сканирует события пространства S → собирает `child_conv_id` → строит дерево.
Авторизация: `can_write` добавляет/удаляет детей (через redact).

#### 2.11.5 Binary metadata (GUI: avatar)

`Metadata { namespace: "room", data: {"avatar": <JPEG/WebP bytes>} }`.
Лимит avatar: 256 KB. TUI игнорирует или показывает иконку по умолчанию.

---

# II. Transport & Network

## 3. Транспорт и сессия

> **Детальная спецификация:** SIM-0003 (Transport Layer), SIM-0001 (Wire Format).

- **Транспорт по умолчанию: QUIC + TLS 1.3 (RFC 8446) + Raw Public Key (RFC 7250).**
  QUIC устанавливает защищённый канал через TLS 1.3 handshake. Вместо X.509-сертификата
  используется Raw Public Key: Ed25519 публичный ключ в SubjectPublicKeyInfo (DER/OID
  1.3.101.112 для Ed25519). Аутентификация — по node_id = BLAKE3 keyed_hash(BLAKE3("sim-im v1 nodeid"), Ed25519_pubkey).
  Клиент сверяет полученный в handshake pubkey с ожидаемым node_id (из DHT/QR/PEX).
  Никаких X.509, никаких CA-цепочек. 0-RTT работает штатно (TLS session tickets).
  Fallback: TCP + TLS 1.3 + Raw PK поверх (стандартная TLS over TCP).

  **Реализация (Rust):** `iroh 1.4` (QUIC, TLS 1.3, Raw PK через встроенный rustls) + отдельный `rustls 0.23+` для HTTP-fallback.
  TCP fallback: `tokio-rustls 0.26` + `tokio 1.54` (асинхронный TLS поверх TCP).

  **Transport trait** (абстракция для единообразной работы QUIC и TCP):
  ```rust
  /// Единый интерфейс транспорта — QUIC и TCP реализуют один trait.
  /// `Connection` — конкретный struct (не associated type) с методами send_frame/recv_frame.
  /// `PeerAddr` — агрегат: peer_id (NodeId) + список SocketAddr + relay_url.
  trait Transport: Send + Sync {
      type Listener: Send;
      async fn connect(&self, addr: &PeerAddr) -> Result<Connection, TransportError>;
      async fn bind(&self, addr: SocketAddr) -> Result<Self::Listener, TransportError>;
      async fn accept(listener: &mut Self::Listener) -> Result<AcceptedConnection, TransportError>;
  }
  ```
  QUIC использует iroh для установки соединения и встроенный rustls с Raw PK для аутентификации.
  TCP использует tokio::net::TcpStream + tokio-rustls с тем же rustls/Raw PK.
  Выбор транспорта происходит по caps-negotiation: QUIC primary, TCP при неудаче QUIC.
- **Noise Protocol Framework НЕ ИСПОЛЬЗУЕТСЯ для транспорта.** Noise остаётся опциональным
  протоколом для специализированных сценариев (relay ноды, onion-routing, embedded devices
  без TLS-стека), но является независимым от core transport.
- **HTTP(S) как обязательный fallback-транспорт для ограниченных сетей.** *Подробно: раздел 3.1.*

### 3.1 HTTP(S) transport layer

**Мотивация:** единственный IM-протокол, работающий за 99% файрволов — Matrix (HTTPS+JSON). Tox/IRC/XMPP с нестандартными портами блокируются корпоративными сетями.

**Три режима** (выбор по caps при handshake):
- **WebSocket (WS):** HTTP Upgrade → ws, overhead ~2%, primary fallback.
- **HTTP/2 streams (h2):** мультиплексированные стримы, ~2%, когда WS заблокирован.
- **Long-poll (LP):** POST/PUT с timeout, ~30%, крайнее средство.

Во всех режимах — та же TLS 1.3 + Raw PK сессия. Единый endpoint `POST /sim-im/v1/handshake` (WS upgrade / h2 stream / LP body). Аутентификация по node_id, не по кукам. TLS на 443 обязателен (прокси не пропускают plain HTTP); self-signed cert допустим (TOFU).

**Приоритет подключения:** QUIC → TCP → WS → SSH → h2 → LP → unreachable.

**Риски:**
1. LP — высокая задержка. *Решение:* thin node поднимает WS.
2. WS ломается корпоративными proxy. *Решение:* h2 или LP.
3. h2 stream timeout (~30 с). *Решение:* keepalive на уровне приложения.
4. Двойное шифрование (TLS + E2E). *Принято:* плата за совместимость.
5. **Raw PK может блокироваться MITM-прокси** (Squid, DPI — проверяют CA-подпись).
   *Решение:* TOFU-first + предупреждение пользователю; альтернатива — fake self-signed X.509
   (тот же Ed25519 pubkey в самоподписанном сертификате) для прохождения прокси, аутентификация
   всё равно по BLAKE3 keyed_hash(BLAKE3("sim-im v1 nodeid"), pubkey).

**Reverse proxy mode (BehindProxy):** sim-im нода может работать за внешним HTTP reverse proxy
(nginx, HAProxy, Caddy). Прокси терминирует TLS (с любым CA — Let's Encrypt, корпоративный),
передаёт plain WebSocket/HTTP на sim-relay по localhost. Реальный клиентский IP извлекается из
заголовков `Forwarded` (RFC 7239), `X-Forwarded-For`, `X-Real-IP` с обязательной CIDR-верификацией
отправителя. Режим рекомендуется для корпоративных деплоев и публичных relay-нод, где
TLS-сертификаты управляются существующей инфраструктурой. Поддерживается двумя
`HttpListenerMode`: `DirectTls` (собственное termination rustls) и `BehindProxy`
(приём plain HTTP только от доверенных прокси, CIDR-список `trusted_proxies`).
Заголовки от IP вне белого списка игнорируются — клиентский IP приравнивается к адресу
TCP-соединения (mitigates IP spoofing).

### 3.2 Единый framing-слой для всех транспортов

Независимо от транспорта (QUIC, TCP, WS, h2, LP), пакетный слой одинаков:

- Кадр: `u32 big-endian len || u8 type || frame_data`. Endianness — network byte order
  (big-endian, RFC 791 §2.1). Максимальная длина кадра: 2²⁴-1 (≈16 MB, практическое ограничение
  протокола). frame_data содержит payload + 16-byte AEAD tag.
- Типы кадров (u8):
  `0x01` handshake, `0x02` event, `0x03` ack, `0x04` caps,
  `0x05` ping/keepalive, `0x06` mailbox,
  `0x07` RelayRequest, `0x08` RelayResponse,
  `0x09` StoreRequest, `0x0A` StoreResponse,
  `0x0B` pong (keepalive response),
  `0x0C` RelayMigrationOffer, `0x0D` RelayMigrationResponse, `0x0E` RelayFanOut,
  `0x0F` RealtimeSignal (typing/presence),
  `0x10` RelayMigrationComplete,
  `0x11` PexContainer (PEX peer exchange),
  `0x12` SyncRequest, `0x13` SyncResponse,
  `0x14` PeerDiscoveryRequest, `0x15` PeerDiscoveryResponse,
  `0x16` Nack (negative acknowledgement, §14.2.4),
  `0x17` AddressAnnounce (signed address announcement, §3.2 Address Sync),
  `0x1C` PushRegister (push notification token registration, §2.2),
  `0x1D` PushMessage (push notification payload, internal, §2.2),
  `0x1E` VerificationRequest (device verification initiation, SIM-0010),
  `0x1F` VerificationChallenge (verification nonce challenge, SIM-0010),
  `0x20` VerificationConfirm (SAS confirmation, SIM-0010),
  `0x21` VerificationAbort (abort verification session, SIM-0010),
  `0x22` DhtBootstrapRequest (request DHT bootstrap nodes from peer, §7.8),
  `0x23` DhtBootstrapResponse (response with DHT bootstrap node addresses, §7.8),
  `0xFF` error.
  Тип — расширяемый (до 254), reject-not-repair для неизвестных типов.
- **Error frame (0xFF):** универсальный кадр ошибки. Определение структуры — §14.2.2.
  Содержит поле `action: ErrorAction { Continue, DropFrame, ResetConnection }`,
  указывающее получателю, завершать ли соединение. Pre-handshake (unsigned)
  и post-handshake (signed) используют один и тот же кадр;
  до установки control channel подпись заполняется нулями.
  Код ошибки `ChainIntegrity (0x10)` сигнализирует о битой hash chain.
  Опциональное поле `error_context` (≤256 байт) — human-readable диагностика.
  Ошибка 0xFF может быть отправлена в ответ на любой кадр (например, `0x04 caps`
  с неподдерживаемой версией → ответ 0xFF с `ErrorCode::ProtocolVersionMismatch`).
- **Nack frame (0x16):** negative acknowledgement без завершения сессии.
  Отличается от ErrorFrame тем, что Nack — контролируемый ответ приложения
  на конкретный seq/event (Duplicate, InvalidSeq, UnknownSender, ChainIntegrity),
  после которого сессия продолжается. Позволяет отправителю решить: retry или abandon.
- Каждый узел имеет **единую identity**: node_id = BLAKE3 keyed_hash(BLAKE3("sim-im v1 nodeid"), Ed25519_pubkey). Клиент, сервер, релей — один и тот же тип узла, разные роли (см. `research/constraints-analysis.md` раздел 3).
- Маршрутизация: **iroh** (QUIC + Mainline DHT node_id → address lookup + hole-punching + relay) + PEX + mDNS + out-of-band. DNS — только опциональный bridge. Bootstrap через seed-ноды (хардкод/конфиг) либо через Mainline DHT (50M+ узлов BitTorrent-сети от iroh).
- Роли узлов: **full node** (always-on, хранит лог, store-and-forward), **edge node** (десктоп, хранит только свои разговоры), **thin node** (мобила, только кэш), **relay node** (NAT helper). Owner'ом разговора может быть узел любой роли.
- Owner failover: создатель разговора может делегировать ownership другому full node через `owner.update` событие. Если owner умирает без делегации — разговор read-only (fork в новый conv_id воскрешает).
- Релей-режим для NAT-ограниченных клиентов: релей = недоверенный транзит, видит только метаданные соединения и зашифрованный payload (урок Tox TCP relay).
- Capability negotiation в рукопожатии: `caps` битмап + string-list с версией профиля (`sim-im/1`, профиль conformance), динамический cap-notify. Расширение, не имеющее conformance-профиля, не считается существующим (анти-XEP-зоопарк).

### 3.3 Модель конкурентности

**Runtime:** tokio (multi-threaded scheduler, `worker_threads = num_cpus`).
Все I/O-операции — async (QUIC, TCP, WS, h2, LP, DHT, storage).

**Concurrency model по слоям:**

| Слой | Механизм | Обоснование |
|---|---|---|
| **Transport** (соединения) | tokio tasks: 1 task per connection, `tokio::select!` для мультиплексирования кадров | QUIC уже мультиплексирован внутри (streams), TCP требует мультиплексации на уровне приложения |
| **Session/dispatch** | `tokio::sync::mpsc` каналы: каждый узел → inbox per conversation, fan-out через broadcast | mpsc гарантирует порядок обработки на стороне получателя |
| **Conversation state** | `tokio::sync::RwLock` для append-only log (один writer — owner, множественные reader). Write lock — только при добавлении события | Большинство операций — read (sync, cursor read). Owner пишет редко (1 write per событие). `RwLock` оптимальнее `Mutex` при read-heavy |
| **Crypto state** (DR, keys) | `tokio::sync::Mutex` (пишется каждый ratchet шаг, читается не чаще write) | DR state меняется на каждый шаг — read/write паритет; `Mutex` дешевле `RwLock` |
| **Fan-out (large room)** | Actor pattern: per-room actor via `tokio::sync::mpsc` + `tokio::task::spawn`. Сообщения обрабатываются последовательно в одном task, fan-out к replicas через собственные mpsc каналы | Actor избегает contention на `RwLock` при 10⁴ участников: не надо ждать блокировки для отправки каждому |
| **DHT / address discovery** | Встроено в iroh (`iroh-mainline-address-lookup`, Mainline DHT) | iroh инкапсулирует DHT-логику; actor не нужен — lookup через iroh API |
| **Storage (redb)** | `redb` — pure Rust ACID kv-store, single writer, MVCC read. Все storage операции — через `tokio::task::spawn_blocking`, так как redb не async-native. **RocksDB** — опционально M4+ для high-throughput кластеров (через `crossbeam` channel) | redb обеспечивает достаточную производительность для M0–M1 (sequential writes, random reads). RocksDB — только при write throughput > redb's single-writer лимита |

### 3.4 Relay & Storage Access Control

**Принцип:** любая нода может выступать relay (прокси трафика) и временным хранилищем (store-and-forward, mailbox).
Код этих возможностей встроен в библиотеку (`sim-transport`, `sim-delivery`). Решение о *предоставлении*
услуги — runtime-конфиг каждой ноды: thin node (`relay: disabled`, storage: 0), desktop
(`relay: conversation_members`, storage: 100 MB), full node (`relay: public`, storage: 1 GB).

#### 3.4.1 Policy model

```rust
/// Кто может использовать данную ноду как relay/storage.
enum RelayPolicy {
    /// Услуга отключена (thin node по умолчанию)
    Disabled,
    /// Только участники моих conversation (desktop по умолчанию)
    ConversationMembers,
    /// Только взаимные conversation (friends)
    FriendsOnly,
    /// Явный белый список
    Whitelist(HashSet<NodeId>),
    /// Любой peer (full node по умолчанию)
    Public,
}

/// Лимиты ресурсов на один peer-сессию.
struct ResourceLimits {
    /// Максимальная пропускная способность (bytes/s, default 1 MB/s)
    max_bandwidth_per_peer: u64,
    /// Максимальное количество одновременных потоков (default 10)
    max_concurrent_streams: u32,
    /// Максимальный объём хранилища для peer (0 = не хранить)
    max_storage_per_peer: u64,
    /// Максимальный TTL хранимых blob'ов в секундах (default 7 days = 604800)
    max_storage_ttl_sec: u32,
}
```

#### 3.4.2 Relay authorization flow

Любое использование relay начинается с явного запроса-ответа:

```
Peer A                          Relay B
  │── Frame 0x07 ──────────────►│
  │   { peer_id: A              │
  │     purpose: nat_traversal  │
  │     requested_bandwidth     │
  │   }                         │
  │                             │  // B проверяет RelayPolicy + лимиты
  │◄── Frame 0x08 ──────────────│
  │   { allowed: true           │
  │     session_id: u64,        │
  │     limits: ResourceLimits  │
  │   }                         │
  │══════ data traffic ════════►│
```

Если `allowed: false` (например, `{ reason: "policy_denied", retry_after_sec: 300 }`),
отправитель выбирает другой relay или fallback на direct соединение.

**Frame 0x07 — RelayRequest:**
```
relay_request {
    peer_id: NodeId,
    purpose: RelayPurpose,   // NatTraversal(0x01), ProxyStream(0x02)
    requested_bw: u32,       // запрашиваемая пропускная способность (bytes/s)
    nonce: u64,              // анти-replay
    signature: [u8; 64],     // Ed25519 подпись (M0: zero allowed, M1: обязательна)
}
```

**Frame 0x08 — RelayResponse:**
```
relay_response {
    session_id: u64,      // 0 = denied
    allowed: bool,
    limits: Option<ResourceLimits>,
    reason: Option<u8>,   // 0x01 = policy_denied, 0x02 = resource_exhausted,
                          // 0x03 = temporarily_unavailable, 0x04 = replay_detected
    retry_after_sec: u32,
    nonce: u64,           // эхо nonce из RelayRequest
    signature: [u8; 64],  // Ed25519 подпись relay (M0: zero allowed, M1: обязательна)
}
```

Оба фрейма подписываются Ed25519 (control plane, §14.3).

#### 3.4.3 Mailbox/Storage authorization flow (StoreRequest/StoreResponse)

```
Peer A                          Store B
  │── Frame 0x09 ──────────────►│
  │   { peer_id: A              │
  │     recipient: NodeId,      │ // кому предназначен blob
  │     blob_hash: [u8; 32],    // BLAKE3(encrypted_payload)
  │     size: u32,              // размер в байтах
  │     ttl_sec: u32,           // запрашиваемый TTL
  │   }                         │
  │                             │  // B проверяет StoragePolicy + квоту
  │◄── Frame 0x0A ──────────────│
  │   { allowed: true           │
  │     receipt: StoreReceipt,  │ // для извлечения получателем
  │     expires_at: u64,        │ // unix ts
  │   }                         │
```

Если `allowed: true`, отправитель передаёт encrypted_payload отдельным event-фреймом (0x02).
Если `allowed: false` — выбирает другой storage-узел.

**Frame 0x09 — StoreRequest:**
```
store_request {
    peer_id: NodeId,
    recipient: NodeId,
    blob_hash: [u8; 32],       // BLAKE3(encrypted_payload)
    size: u32,
    ttl_sec: u32,
}
```

**Frame 0x0A — StoreResponse:**
```
store_response {
    receipt: StoreReceipt,     // blob_hash + store_node_id + timestamp
    allowed: bool,
    expires_at: u64,
    reason: Option<u8>,        // те же коды, что в RelayResponse
}
```

**StoreReceipt:**
```
store_receipt {
    blob_hash: [u8; 32],
    store_node: NodeId,
    stored_at: u64,
    signature: [u8; 64],       // подпись store_node
}
```

Извлечение: получатель предъявляет `StoreReceipt` + доказывает владение `NodeId` (подписанный
запрос `0x02 event` с типом `mailbox_retrieve`). Storage-нода сверяет подпись и отдаёт blob.

#### 3.4.4 Default config по ролям

| Роль узла | RelayPolicy | Storage quota | Типичный use-case |
|---|---|---|---|
| **Thin node** (мобила) | `Disabled` | 0 | Только P2P, relay не предоставляет |
| **Desktop** | `ConversationMembers` | 100 MB | Relay для друзей, небольшой mailbox |
| **Full node** (always-on) | `Public` | 1 GB | Публичный relay, store-and-forward |
| **Выделенный relay/storage** | `Public` | 10–100 GB | Инфраструктурная нода |

Конфигурация per-node, не caps (см. §13.3 — mandatory features не имеют caps-битов).

### 3.5 Store-and-Forward, Mailbox Protocol & Delivery Receipts

Любая нода может временно хранить сообщения для offline-получателей.
Механизм встроен в библиотеку, активация — config (§3.4).

#### 3.5.1 Store-and-Forward (offline delivery)

Когда получатель недоступен (не отвечает на handshake ни по одному транспорту):

1. Отправитель находит storage-ноды получателя (из DeviceList, или публичные relay,
   или DHT announce `_mailbox._sim-im`).
2. Шлёт `StoreRequest` (0x09) → получает `StoreResponse` + `StoreReceipt`.
3. Передаёт encrypted_payload через `0x02 event`.
4. При reconnect получатель синхронизируется со storage-нод (§3.5.3).
5. Storage-нода удаляет blob по TTL или после подтверждения получения.

#### 3.5.2 Mailbox protocol

Mailbox — специализированное временное хранилище для *приглашений* (invite) и служебных
сообщений, адресованных конкретному NodeId. От store-and-forward отличается:

- **TTL:** 30 дней (против 7 для обычного store-and-forward).
- **Доступ:** только получатель может извлечь (verify по NodeId).
- **Назначение:** invite, push-trigger, delivery receipt.

Каждый узел рекламирует mailbox-услугу через DeviceList: `mailbox_endpoints: Vec<NodeId>`
(relay/storage-ноды, которые согласились быть mailbox для данного узла). Если список пуст —
используются публичные relay.

#### 3.5.3 Дедупликация (blob_id + sync cursor)

Множественные storage-ноды могут хранить копии одного blob'а. Получатель при reconnect
собирает респонсы от всех storage-нод и пропускает дубли:

```
Peer A (recipient)                    Store B, Store C
  │── SyncRequest ──────────────────►│ (каждой storage-ноде)
  │   { peer_id: A                   │
  │     my_tip_seq: N,               // последний полученный seq событий
  │   }                              │
  │◄── SyncResponse ─────────────────│
  │   {  blobs: [                    │
  │      { blob_hash, seq: N+1,      │
  │        size: 1024 },             │
  │      { blob_hash, seq: N+2,      │
  │        size: 512 },              │
  │    ]                             │
  │   }                              │
```

A собирает `SyncResponse` от каждой storage-ноды, дедуплицирует по `blob_hash`
(`HashMap<[u8;32], BlobMeta>`), затем запрашивает только уникальные blobs.

На уровне EventLog (§2.1) — встроенный dedup по `EventId` (BLAKE3 of event content,
Stage 15). Если blob уже расшифрован и добавлен в EventLog — повторное добавление
даёт `EVENT_EXISTS` и игнорируется.

Storage-нода может сократить ответ: если `my_tip_seq >= blob.seq` для всех blob'ов,
вернуть `SyncResponse { blobs: [], has_more: false }` (получатель уже всё получил).

#### 3.5.4 Delivery Receipts

Получатель генерирует подписанный DeliveryReceipt (Ed25519) для каждого доставленного
события (если отправитель запросил receipt: `request_receipt: bool` в event-фрейме).

```rust
struct DeliveryReceipt {
    orig_event_id: EventId,     // какое событие подтверждается
    sender: NodeId,             // кому предназначен
    status: DeliveryStatus,     // Delivered | Read | Deleted
    via_relay: Option<NodeId>,  // через какой relay получено сообщение
    timestamp_ms: u64,
    signature: [u8; 64],       // Ed25519 получателя
}
```

**Маршрутизация receipt'ов:**

Receipt — подписанное control-plane сообщение. Маршрутизируется через тот же
relay/storage слой, что и обычные сообщения. Никакого special path.

```
1. Прямая доставка (A и B онлайн):
   A ──msg[request_receipt]──► B
   A ◄─receipt──────────────── B (по тому же соединению)

2. Через тот же relay:
   A ──msg──► Relay ──msg──► B
   A ◄─receipt── Relay ◄─receipt── B (relay форвардит)

3. Через другой relay:
   A ──msg──► R1 ──► store (B offline)
   B reconnect на R2, получает msg
   B ──receipt──► R2 → R2 не видит A → store в mailbox A
   A reconnect на R2 → забирает receipt

4. Receipt через store-and-forward (оба offline):
   A ──msg──► Store → B забирает при reconnect
   B ──receipt──► Store → A забирает при reconnect
```

**Дедупликация receipt:** на стороне отправителя — по `(orig_event_id, status)`.
Повторные receipt'и с тем же `orig_event_id + status` игнорируются.

**Idempotency:** получатель может сгенерировать receipt несколько раз (если не уверен,
что первый дошёл). Отправитель игнорирует дубли. Storage-нода хранит только последний
receipt per `(orig_event_id, sender)`.

**Флаг `request_receipt`:** отправитель указывает в event-фрейме. Для 1:1 — `true` по
умолчанию. Для group/fan-out — `false` (receipt от каждого участника не масштабируется).

### 3.6 Data Filter Pipeline

Опциональный конвейер фильтров между E2E-шифрованием и транспортным framing. Фильтры оперируют opaque ciphertext'ом, не имеют доступа к key material/метаданным. Применяются **после** E2E (CRIME-защита), поэтому практически полезны только padding и obfuscation — сжатие ciphertext'а неэффективно.

**Интерфейс:**
```rust
pub trait DataFilter: Send + Sync {
    fn filter_id(&self) -> u16;
    fn transform(&self, data: &[u8]) -> Result<Vec<u8>, FilterError>;
    fn restore(&self, data: &[u8]) -> Result<Vec<u8>, FilterError>;
}
```

**Negotiation:** часть caps exchange (§13.2). Каждая сторона предлагает упорядоченный список filter_id; intersection сохраняется, порядок по инициатору. Пустой pipeline = identity (pass-through), всегда валиден. Фиксируется на время сессии.

**Реестр (M0–M2: только Identity):**

| ID | Имя | Назначение | Статус |
|---|---|---|---|
| `0x0000` | Identity | Pass-through | Mandatory |
| `0x0001` | ZstdCompress | Сжатие zstd | Опционально |
| `0x0002` | LZ4Compress | Быстрое сжатие | Опционально |
| `0x0003` | TLSRecordPadding | Padding для traffic analysis | Опционально |
| `0x0004`–`0x00FF` | *Reserved* | Будущие стандартные | — |
| `0x0100`–`0xFFFF` | *Vendor-specific* | Экспериментальные | Произвольно |

Полный trait, pipeline (encode/decode), FilterRegistry, DataFilter impl example и пример конфигурации — в отдельном spec (`research/data-filter-pipeline.md`).

### 3.7 Relay Migration Protocol

Реле может предложить пиру миграцию на другое реле (кандидат). Инициация — **только** от текущего реле (R1) в рамках существующей аутентифицированной relay-сессии. Пир обязан ответить (accept/reject).

**Три новых wire-фрейма** (коды `0x0C`, `0x0D`, `0x10`):

| Код | Имя | Направление | Назначение |
|-----|------|-----------|-----------|
| `0x0C` | RelayMigrationOffer | R1 → P | Предложение мигрировать на R2 |
| `0x0D` | RelayMigrationResponse | P → R1 | Принять/отклонить |
| `0x10` | RelayMigrationComplete | P → R1 | Подтверждение успешной миграции |

**Токен авторизации** (опционально): если R2 требует авторизации, R1 выдаёт самодостаточный подписанный токен `RelayAuthToken`. R2 верифицирует: `BLAKE3(issuer_pubkey) == issuer` + Ed25519 signature + `peer_id == TLS identity`. Токен не требует прямого канала R1↔R2. Одноразовый (R2 кеширует `token_id` до `expires_at`).

**Security properties:**
- Все фреймы подписываются Ed25519.
- Токен привязан к NodeId пира (R2 сверяет с TLS).
- Rate limiting: ≤1 offer/60s per peer.
- Timeout миграции: 30s. Если Complete не получен — сессия продолжается.
- Топология: один кандидат за раз, адреса только для связи с кандидатом.

**Полная спецификация:** SIM-0004 §11 (Relay Migration Protocol), SIM-0001 §3.1 (wire formats).

# III. E2E Security

## 4. E2E: минимальный достаточный дизайн

> **Детальная спецификация:** SIM-0005 (E2E Encryption), SIM-0002 (Identity and Keys).

Принципы: несъёмность; каноничность; domain separation; минимум долгоживущих секретов и церемоний; libsodium-preferred (libsodium-rs 0.3) + pure-Rust fallback (dalek-3, blake3) + test vectors. Все примитивы AEAD, DH, хеширования покрыты libsodium, но ed25519-dalek, x25519-dalek и blake3 как native Rust приравниваются к libsodium по уроводу доверия (аудит кода, открытая разработка).

### 4.1 Идентичности (иерархия ключей)

Каждый узел sim-im имеет два ключевых keypair:

| Ключ | Назначение | Производный идентификатор | Rust crate |
|---|---|---|---|
| **Ed25519** | node_id, подпись событий, подпись device-list | `node_id = BLAKE3 keyed_hash(BLAKE3("sim-im v1 nodeid"), Ed25519_pubkey)` | `ed25519-dalek 3` (или `libsodium-rs 0.3`) |
| **X25519** | Identity DH для инициализации Double Ratchet, X3DH | Нет прямого идентификатора; подписан Ed25519 в device-list | `x25519-dalek 3` |

- **node_id = BLAKE3 keyed_hash(BLAKE3("sim-im v1 nodeid"), Ed25519_pubkey).** Все соединения аутентифицируются по node_id через TLS 1.3
  с Raw Public Key (RFC 7250). Никаких X.509 CA. Noise не используется для транспорта.
  **Формат представления:** wire — raw 32 bytes (pack-io); display — RFC 4648 base32
  (lowercase, без padding, 52 символа).
- **Устройство (device) = узел (node).** User = множество устройств, каждое со своим
  Ed25519 + X25519 keypair.

**Master key (MSK):** отдельный Ed25519 keypair, принадлежащий аккаунту (user), а не устройству.
MSK подписывает device-list. MSK не хранится на устройствах в явном виде — backup:
passphrase-encrypted (`XChaCha20-Poly1305(passphrase_kdf, MSK)`).

**Device-list** — подписанная структура, перечисляющая все устройства аккаунта:
```json
{
  "seq": 42,
  "prev_hash": "BLAKE3(device_list_seq_41)",
  "devices": [
    {
      "device_id": "BLAKE3(ed25519_pubkey)[:16]",
      "ed25519_pubkey": "<32 bytes base64>",
      "x25519_pubkey": "<32 bytes base64>",
      "label": "phone"
    }
  ]
}
sig = Ed25519_MSK_sign(BLAKE3(canonical_json(device_list)))
```
- Device-list публикуется через DHT/PEX (не через DNS). Каждый участник хранит
  копию device-list'ов собеседников для верификации подписей.
- При добавлении нового устройства: текущее устройство подписывает новый device-list
  MSK'ом (MSK расшифровывается из passphrase-backup при первом добавлении). Если MSK
  утерян — устройства могут совместно подписать новый MSK (cross-signing большинством).
- Domain separation: контекстные префиксы (`b"sim-im/device"` vs `b"sim-im/key"`),
  device_id ≠ key_id ≠ event_id.

### 4.2 Pairwise E2E (1:1)
- **Double Ratchet** (Signal spec rev.4). Реализация на BLAKE3 XOF: каждый ratchet-шаг продвигает
   цепочку через `K_{i+1} = BLAKE3 keyed_hash(ratchet_key, "sim-im v1 dr ratchet" || K_i)`.
   AEAD — XChaCha20-Poly1305. Начальное состояние ratchet инициализируется через
  **TLS Exporter** (RFC 5705), а не через X3DH:
  ```
  dr_root_key = TLS-Exporter("EXPORTER:sim-im v1 pairwise init", device_A_id || device_B_id || conv_id, 32)
  ```
  TLS 1.3 handshake уже выполнил взаимную аутентификацию и (EC)DHE. Дополнительный X3DH
  не нужен — это дублирование key exchange.
  **TLS Exporter используется ТОЛЬКО для первой инициализации DR между парой устройств.**
  После инициализации DR state живёт независимо от TLS-транспорта. При reconnect (QUIC
  connection migration, NAT rebinding, обрыв) — DR state не сбрасывается, ratchet продолжается
  с того же места.
  **Crate:** `rustls 0.23.18+` предоставляет метод `ExportKeyingMaterial` (RFC 5705).
  Сам DR — на BLAKE3 XOF (keyed_hash) без внешнего crate: `root_key` из Exporter → инициализация
  `RK = BLAKE3 XOF(root_key, "sim-im v1 dr root")`. Все ratchet-шаги — на BLAKE3 keyed_hash.
- **DR state persistence:** DR state (`RK`, `CKs`, `CKr`, `DHs`, `DHr`, `Ns`, `Nr`, `PN`)
  сохраняется в persistent storage на каждом устройстве (redb key-value:
  `device_pair_key → serialized_dr_state`). После каждого ratchet-шага state обновляется.
  Сериализация — `pack-io 2.0` (binary) + `serde 1` для JSON.
- **DR checkpointing:** после каждых 100 ratchet-шагов DR state шифруется `conv_key`
  и сохраняется в conversation log как `EventPayload::Metadata` с namespace `"sim-core/dr-checkpoint"`.
  Формат тела (pack-io encoded, помещается в `data` поле `EventPayload::Metadata`):
  ```
  DrCheckpoint {
    conv_id: BLAKE3(conv_key),
    seq: u64,
    author_device: [u8; 16],
    encrypted_state: Vec<u8>,  // XChaCha20-Poly1305(conv_key, serialized_dr_state)
  }
  ```
- **DR recovery:** если DR state утерян на одном устройстве (app restart, переустановка) —
  устройство:
  1. Пытается найти последний `dr_checkpoint` в conversation log
  2. Расшифровывает conv_key из группового ключа (или pairwise канала)
  3. Восстанавливает DR state из checkpoint
  4. Если checkpoint отсутствует — переинициализирует DR через TLS Exporter
     (новая DR сессия; старая считается оконченной)
- **Identity DH как fallback** (опционально): при переинициализации DR можно добавить
  детерминированный DH между X25519 identity ключами устройств (см. §4.1) для привязки
  DR root к идентичностям, а не только к TLS-сессии:
  ```
  identity_dh = X25519_DH(x25519_sk_local, x25519_pk_remote)
  dr_root_key = HKDF(identity_dh || TLS-Exporter(...), info="sim-im v1 pairwise dr")
  ```
  Это гарантирует, что даже при потере DR state на обоих устройствах одновременно
  повторная инициализация даст согласованный root_key (X3DH-style без сервера prekeys).
  Рекомендуется для M2+ как enhancement, не обязателен для M0.
- AEAD: `XChaCha20-Poly1305`. HKDF-SHA-256 для ratchet-шагов.
- Полная forward secrecy (от TLS ECDHE + ratchet).

### 4.3 Группы
- **Sender keys + per-sender chain**: каждое устройство имеет исходящую цепочку симметричных
  ключей на разговор. Ratchet-механизм — BLAKE3 keyed_hash для продвижения ключа
  (`K_{i+1} = BLAKE3 keyed_hash(sender_ratchet_key, domain_tag || K_i)`), а не AES-based
  ratchet как в Megolm. Отличие от Megolm: BLAKE3 ratchet однопоточный (один 256-bit hash),
  Megolm использует 4 параллельных 256-bit цепочки для ratchet + AES-256 для шифрования.
  Формальная security model sim-im ratchet — предмет отдельной работы (M3/M5).
  Распространяет стартовое состояние новым участникам через зашифрованный key-package;
  ротация при изменении состава (вступление = новый пакет, выход = ретракт + новые пакеты
  от каждого отправителя).
- Почему не MLS TreeInit/TreeAdd сразу: MLS решает ту же задачу с большей формальной
  строгостью, но требует path-key композита и усложняет сервер; для приоритета «простота»
  sender-keys выбраны как дизайн для M0–M2 (спецификация), реализация — в M3 (§7). Переход к ratchet-tree —
  задокументированная эволюционная дорожка, смена = событие-миграция `group_key_alg`
  в том же логе (урок Matrix room versions: версии предвидим заранее).
- Групповые ключи на сервере хранятся **только** как зашифрованные key-packages, адресованные конкретным device keys; сервер не может прочитать содержимое и не может выдать пакет устройству, не входящему в верифицированную membership chain (клиент отклоняет пакеты вне цепочки — анти-«no verification on who to accept key shares from»).
- Подпись каждого зашифрованного события автором (`Ed25519` по шифртексту) ⇒ сервер не подставит событие; canonical encoding + строгая проверка `S < n`, reject malleability (анти-libolm CVE-2024-45193).

### 4.4 Recovery и новые устройства (в т.ч. serverless)

**Onboarding второго устройства (step-by-step):**

```
1. Новое устройство B генерирует Ed25519+X25519 keypair → QR: `{device_id, ed25519_pubkey, x25519_pubkey, label}`.
2. Пользователь сканирует QR устройством A (уже в сети). A проверяет device_id == BLAKE3(pubkey)[:16],
   расшифровывает MSK из passphrase-encrypted backup и подписывает новый device-list (seq+1, prev_hash, +B).
3. A → B: pairwise TLS 1.3 + Raw PK (через QR-адрес или DHT). TLS Exporter (RFC 5705) инициализирует DR (§4.2).
4. A передаёт B: подписанный device-list, key-packages для всех conversation (зашифрованы на x25519_pubkey_B)
   и DR checkpoint'ы для pairwise каналов.
5. B сохраняет device-list, расшифровывает key-packages, становится полноценным участником.
6. A публикует обновлённый device-list в DHT/PEX и шлёт `DeviceListUpdate` (member_event 0x21, см. §4.5.3) во все активные conversation аккаунта. Участники conversation верифицируют MSK подпись и инициируют pairwise DR с новым устройством B.
```

**Если все устройства потеряны (serverless без backup):**
- **Seed phrase recovery** — основное средство восстановления. 12-словная BLAKE3 seed
  фраза (128-bit entropy + 4-bit checksum, wordlist из 2048 слов). Формат, derivation
  и display rules — **SIM-0002 §7 (Seed Phrase Recovery)**. Фраза восстанавливает
  Ed25519 seed → все ключи. Старые сообщения, для которых не сохранились key-packages
  на mailbox, становятся недоступны — честно. Никакого server-backdoor.
- Если пользователь назначил mailbox (см. §3.5.2; гарантии — §2.9) — mailbox может хранить
  зашифрованные key-packages для recovery.
- Доступ к mailbox — через **OPAQUE** (draft-irtf-cfrg-opaque-18). OPAQUE — клиент-серверный PAKE;
  в serverless-режиме один peer (mailbox) выступает OPAQUE-сервером для другого.
  **Важно:** OPAQUE требует регистрации (mailbox хранит salted envelope), это нарушает принцип
  libsodium-preferred (OPAQUE не входит в libsodium, Rust-реализация — `opaque-ke`).
  Осознанная trade-off: безопасность recovery важнее purity принципа.
- **Дополнительно:** `libsodium-rs 0.3.1` (автор: jedisct1, мейнтейнер libsodium) заменил
  `sodiumoxide 0.2.7` (архивирован 2022). Миграция: `crypto_aead_xchacha20poly1305_ietf_*`
  и `crypto_kdf_hkdf_sha256_*` — основной путь.
- Никаких «история доступна только если повезло с backup»: **узел full node (или friend mailbox) хранит лог зашифрованным**, а доступность содержимого определяется ключами разговора, которые новый девайс получает от других участников по membership chain. Для прошлых событий — key-history пакет от устройств-участников; отсутствие = честно «ключи утрачены».

### 4.5 Multi-Device Synchronization

Мulti-device sync: пользователь владеет N устройствами, каждое — полноценный узел (§4.1). Задачи: (1) общий список conversation, (2) sync пропущенных событий, (3) согласование read-курсоров, (4) пережить потерю/компрометацию MSK. Целевая задержка: ≤30s reconnect, ≤5min passive sync.

MembershipOp wire indices для multi-device (см. также SIM-0006 §3.1):

| Индекс | Операция | Назначение |
|--------|----------|------------|
| `0x21` | `DeviceListUpdate` | Уведомление об изменении device-list аккаунта (§4.5.3) |
| `0x22` | `ConversationListUpdate` | Манифест списка conversation (§4.5.1) |
| `0x23` | `ReadStateUpdate` | Синхронизация read-курсоров (§4.5.2) |
| `0x24` | `MskRotation` | Ротация MSK (request/approval) (§4.5.4) |

**§4.5.1 ConversationList Manifest.** Новое устройство не знает свои conversation. Решение: `ConversationListManifest` — подписанный MSK event, перечисляющий все conversation аккаунта с зашифрованными label'ами. Публикуется в account conversation (conv_id = BLAKE3(MSK_pub)) при каждом изменении + heartbeat 24h.

Payload:
```
ConversationListManifest {
    entries: Vec<ConversationListEntry>,   // { conv_id, encrypted_label }
    version: u64,                           // монотонный счётчик изменений
    signature: [u8; 64],                    // Ed25519 MSK sign(BLAKE3(entries_hash || version))
}
```

Label encryption: `account_key = BLAKE3 XOF("sim-im v1 account manifest", MSK_seed, 32)` — XChaCha20-Poly1305 с этим ключом. `ConversationListEntry.encrypted_label` = AEAD encrypt(label, account_key, nonce).

Новое устройство:
1. Шлёт SyncRequest к account conversation (cursor = 0)
2. Получает последний `ConversationListManifest`
3. Верифицирует MSK подпись по entries_hash + version
4. Расшифровывает label'ы: AEAD decrypt(encrypted_label, account_key, nonce)
5. Для каждого conversation проверяет membership chain (своё членство)
6. При необходимости выполняет SyncRequest с seq=1 для загрузки истории

**§4.5.2 ReadState Sync.** Per-device cursor. Решение: `ReadStateMarker` (member_event 0x23): `{ device_id, conversation_states: Vec<{ conv_id, last_read_seq }>, timestamp_ms }`. Rate-limit 1/30s per device. Reconciliation: `effective_last_read = max(all_devices.last_read_seq[conv_id])`. Incognito flag в device profile отключает публикацию и исключает курсор из reconciliation.

**§4.5.3 Device-List Conflict Resolution.** Linked list с prev_hash (§4.1). Concurrent fork (два устройства добавляют разных peers на одном seq) → union merge: `union(devices_a, devices_b)`, seq=prev+1, prev_hash = hash(seq_a || seq_b). LWW tie-break: меньший device_id инициатора. Offline publisher: early proof (signed device-list при pairing) + lazy propagation (device_list_proof на первом сообщении). Grace period: 7 дней, дольше — только прямая публикация.

**DeviceListUpdate (member_event 0x21).** При каждом изменении device-list (добавление/удаление устройства) активное устройство публикует `DeviceListUpdate` как member_event во все активные conversation аккаунта. Назначение: уведомить участников conversation о том, что device-list изменился, чтобы они могли забрать новую версию из DHT/PEX и при необходимости инициировать pairwise DR с новыми устройствами.

Payload:
```
DeviceListUpdate {
    account: NodeId,             // BLAKE3(MSK_pub) — идентификатор аккаунта
    device_list_seq: u64,        // seq обновлённого DeviceList (из §4.1)
    change: DeviceListChange,    // enum: Added(Vec<DeviceListEntry>) | Removed(Vec<DeviceListEntry>)
    signature: [u8; 64],        // Ed25519 MSK signature over BLAKE3(account || device_list_seq || change)
}
```

Получатель верифицирует MSK подпись, обновляет локальный кеш device-list'ов, для `Added` — инициирует pairwise DR с новым устройством (если есть общие conversation). Для `Removed` — очищает DR сессии с удалённым устройством.

DeviceListUpdate НЕ заменяет публикацию device-list в DHT/PEX — это push-уведомление для conversation; полный device-list забирается через DHT/PEX (pull).

**§4.5.4 Cross-Signing Protocol (MSK Recovery).** N устройств совместно подписывают новый MSK. 4 фазы: (1) Initiation — инициатор I публикует msk_rotation_request (0x24) с new_msk_hash, expires_at (1h); (2) Approval — каждое устройство J подписывает approval и шлёт через pairwise DR; (3) Assembly — I собирает ≥⌈2N/3⌉ approvals, формирует msk_rotation с double signature (старый + новый MSK); (4) Publication — проверка подписей и chain, замена MSK. Periodic rotation: каждые 100 device-list обновлений или 90 дней. Threshold недостижим → account lost, новый MSK.

**§4.5.5 Full Sync Flow (lifecycle A от pairing до steady-state).**

A: **Pairing** — QR/TLS: device-list, key-packages, DR checkpoints (§4.4).
B: **Conversation Discovery** — SyncRequest → account conversation → `ConversationListManifest` → decrypt labels (§4.5.1).
C: **Event Log Sync** — SyncRequest per conversation, dedup by EventId, decrypt via key-packages.
D: **E2E Establishment** — DR from TLS Exporter or checkpoint.
E: **Steady State** — 30s poll, `ReadStateUpdate` (0x23) reconcile, `DeviceListUpdate` (0x21) listener: при появлении новых устройств — инициировать pairwise DR; при удалении — очистить DR сессии.
F: **Device-List Changes** — устройство публикует `DeviceListUpdate` (0x21) в активные conversation, участники verify MSK sig + membership, initiate DR с новыми устройствами.

Latency budget: Pairing 2–5s, Discovery 1–2s, Event sync ~1s + 100ev/s, E2E est. 50ms×N, Steady sync 30s, Device-list 1–5s.

**§4.5.6 Open Issues (all deferred):** (1) Key transparency M4+, (2) Read state privacy M4+, (3) Manifest metadata privacy (onion-routing mailbox) M4+, (4) Device-list GC (snapshot every 1000 updates) M3+, (5) Cross-signing threshold recovery (social recovery, HSM) M4+.

**§4.5.7 UX-выводы из анализа эталонов.** Полный анализ multi-device sync UX
в Telegram, Element и FluffyChat — [`research/analysis/multi-device-sync-ux.md`](analysis/multi-device-sync-ux.md).
Ключевые решения, вытекающие из сравнения:

1. **Device pairing:** QR/TLS (§4.5.5-A) — 5s, против 2–5min SSSS-церемонии Element.
   На новом устройстве — hex fingerprint (4 байта), не 7 emoji SAS.
   Межпользовательская верификация — **SIM-0010 (Device Verification Protocol)**: SAS
   из 4 hex digits, 4 уровня доверия (Idle→Waiting→Confirmed→Verified), подтверждение
   через side channel.
2. **Device list — плоская таблица.** Без IP-адресов, сессионных токенов, времени активности.
   DeviceId = pubkey Ed25519 (первые 8 байт base32). Три колонки: имя, иконка типа, статус
   (verified/unverified). Кнопка «Revoke» удаляет DeviceId из MSK participant list.
3. **TOFU по умолчанию.** Первое устройство — доверенное без церемоний (FluffyChat pattern).
   Верификация — только из меню устройства, без тостов и модалок.
4. **Seed recovery — однократно.** 12 слов BLAKE3 seed (128-bit entropy + 4-bit checksum),
   показать один раз (FluffyChat `store_recovery_key_view` pattern). Формат и wordlist —
   **SIM-0002 §7 (Seed Phrase Recovery)**. Без passphrase, без SSSS.
5. **Read state privacy.** Per-device cursor (§4.5.2) приватнее Matrix read receipts:
   incognito flag скрывает курсор от других участников conversation.
6. **Selective sync, не dump.** Новое устройство не тянет /sync всех событий — только
   ConversationList Manifest + последние seq per conversation (Element: гигабайты трафика
   при первом sync).

**§4.5.6 Device Management Privacy Policy.** sim-im сознательно минимизирует метаданные
устройств, видимые другим устройствам и relay:

| Поле | Логируется relay | Логируется device-list | Причина |
|------|-----------------|----------------------|---------|
| DeviceId (Ed25519 pubkey, первые 8 байт base32) | Нет (не передаётся) | Да | Идентификация |
| Device name (пользовательское, editable) | Нет | Да | UX |
| Device type icon (desktop/mobile/relay из caps) | Нет | Да | UX |
| IP-адрес | Только для active connection (не хранится) | **Никогда** | Элемент логирует — мы нет |
| Время последней активности | Не хранится | **Никогда** | Элемент логирует — мы нет |
| User-agent / OS version | **Никогда** | **Никогда** | Элемент логирует — мы нет |
| Verification status | Нет | Да (Verified/Unverified) | UX |
| Когда добавлено устройство | Не хранится | **Никогда** | Намеренно не храним |

**Правило:** device-list содержит ровно столько, сколько нужно для идентификации и
верификации. Всё остальное — ноль. Это прямое следствие урока Element: его Session Manager
логирует IP, время, user-agent, что создаёт поверхность для утечки метаданных.
Пользователь может верифицировать устройство, не раскрывая, где и когда он его использует.

### 4.6 Account Store — Arbitrary Metadata Sync

Account-level key-value store for client-defined metadata, synchronised between all
devices of the same account.  Design constraints: (a) zero new protocol types,
(b) reuse existing [`EventPayload::Metadata`] inside the account conversation,
(c) last-writer-wins (LWW) conflict resolution, (d) opaque value — protocol never interprets.

**§4.6.1 Data Model.** Each metadata item is a triple `(namespace, key, value)`:

| Field | Type | Description |
|-------|------|-------------|
| `namespace` | UTF‑8 string, ≤64 bytes, printable ASCII | Domain to avoid collisions (e.g. `"contact-groups"`, `"client-prefs"`) |
| `key` | UTF‑8 string, ≤256 bytes | Key within namespace (e.g. `"groups:v2"`, `"theme"`) |
| `value` | Opaque bytes, ≤64 KB | Client-defined payload |

Items are batched into an `AccountStoreBatch` and published as a single
`EventPayload::Metadata` event:

```rust
EventPayload::Metadata {
    namespace: "sim-account-store",
    data: pack_io::encode(AccountStoreBatch { entries: [...] })
}
```

**§4.6.2 Publication.** Any device publishes a batch to the **account conversation**
(`conv_id = BLAKE3(MSK_pub)`, §4.5.1) whenever
its local state changes.  A batch contains **all** key-value pairs the device currently
knows — full replace, not delta.  Rate limit: 1 batch per 5s per device (cooldown).

**§4.6.3 Sync Flow (LWW).** A new or reconnecting device:
1. Sends `SyncRequest` to the account conversation (cursor = last known seq).
2. Receives `SyncResponse` with all `Metadata` events whose namespace == `"sim-account-store"`.
3. Decodes each `AccountStoreBatch`, applies LWW merge:
   - For each `(namespace, key)`, keep the entry with the **largest** `timestamp_ms`.
   - If timestamps are equal, the larger `device_id` wins (deterministic tie-break).
4. Builds the merged key-value view and stores it locally.

Conflict example:
```
Device A: (contact-groups, groups:v2) @ ts=1000
Device B: (contact-groups, groups:v2) @ ts=1001   ← B wins (newer)
```

**§4.6.4 Reserved Namespaces.** Core protocol components reserve these namespaces:

| Namespace | Key | Value schema | Owner |
|---|---|---|---|
| `"contact-groups"` | `"groups:v2"` | `pack_io::HashMap<String, Vec<String>>` (nickname → tags) | sim-tui-client |
| `"client-prefs"` | *free-form* | Client-defined | Any client |

New namespaces should be registered here as the protocol evolves.
Unknown namespaces are stored and relayed verbatim — forward compatibility.

**§4.6.5 Open Issues (M3+):** (1) Delta batches instead of full replace for large stores
(>256 entries), (2) Conflict-free data types (CRDT) for concurrent merge, (3) Per-entry
encryption with different keys, (4) Garbage collection of stale keys via tombstone entries.

### 4.7 Anti-regression
- Crypto conformance: публичные test vectors на каждый handshake/ratchet шаг, каноничность encoding'ов, fuzzing парсеров в CI; стек примитивов — libsodium-rs 0.3 (XChaCha20-Poly1305) + blake3 1.8 (XOF, keyed_hash) + dalek-3 (Ed25519, X25519). Double Ratchet — на BLAKE3 XOF ratchet (keyed_hash). Никаких самописных AES/GCM/base64-декодеров (три CVE libolm как аргумент). ed25519-dalek и x25519-dalek имеют сопоставимый уровень аудита с libsodium.
- Версионирование протокола: `wire_version` в handshake + обязательный «min supported version» на сервере; e2e параметры подписаны и не negotiable вниз без явного события миграции.

**UX E2EE:** детальный разбор того, как Element / FluffyChat / Telegram показывают шифрование,
верификацию устройств и ошибки расшифровки — [`research/analysis/e2ee-ux-analysis.md`](analysis/e2ee-ux-analysis.md).
Выводы оттуда нормативно фиксируют дизайн E2EIcon, DecryptionFailure, VerificationSAS и DeviceManager
для sim-gui-client и sim-tui-client.

# V. Appendices

## 7. План итераций

> **Детальный план с M0–M5:** [`PLAN.md`](../PLAN.md).
> Ниже — краткая сводка этапов и их статус.

| Этап | Фокус | Статус |
|------|-------|--------|
| M0 | Wire, event log, cursors, TLS 1.3 + Raw PK, HTTP-fallback, redb | ✅ Реализован |
| M1 | Store-and-forward, mailbox, push, delivery receipts, redaction | ✅ Реализован |
| M2 | Pairwise E2E (Double Ratchet), device-list self-signing, crypto layer | ✅ Реализован |
| M3 | Groups (sender keys, membership chain, owner transfer) | ✅ Реализован |
| M4 | Mainline DHT, PEX, mDNS, S2S relay mesh, large rooms | ⬜ Deferred |
| M5 | Sharding, formal verification, DNS/TLS bridge, PQ migration | ⬜ Deferred |

## 8. Архитектурные риски и открытые вопросы

### 8.1 Неразрешённые архитектурные риски
*Подробнее — `research/im-protocol-problems.md`.*

1. ~~**Owner-server SPOF**~~ → **РЕШЕНО** (§16.5): failover из 5 фаз (health check, successor/quorum, ≥2/3 Admin confirm, re-key, seq recovery). 2 участника + мёртвый Owner → read-only.
2. **Multi-domain fan-out** (§2.4, §16.4): owner платит bandwidth × N. Митигация: relay mesh O(M) где M ≪ N. Owner-replica deferred to M4.
3. **Sender-keys O(N²)** (§4.3, §16.3): порог перехода на TreeKEM — >50 участников И kick >1/мин (M3+).
4. **Redaction не удаляет данные** (§2.1, §16.2.4): payload остаётся на диске. Альтернативы: re-encrypt + delete blob, или stub. Требуется spec-level решение до M1.
5. **Seen-event dedup** (§2.2): window 1000 seq + Bloom filter 128 KiB. **Решено для M0.**
6. **LOC budget** (§2.10): 15–25k → реальные **60–90k LOC**.
7. **Push лимит 4 KB** (APNs/FCM): fallback = pull-нотификация. Deferred to M1+.
8. **OPAQUE vs libsodium** (§4.4): только `opaque-ke`. Deferred to M4+.
9. **Device revocation ≠ key rotation** (§4.1–§4.3, §16.2.3): mandatory re-key при kick; per-device ratchet требует отдельной работы.
10. **Data Filter Pipeline overhead** (§3.6): accepted (framework only, без imp-фильтров до M1+).
11. **DHT Sybil/Eclipse + anti-mapping** (§2.4, §12.10): DHT только для address discovery (relay_only). Sybil-защиты (S/Kademlia, /24 limit, TOFU) — TODO. Anti-mapping: DHT не содержит IP-адресов по умолчанию, relay не раскрывает IP клиентов через discovery API. Подробнее — `research/architecture.md §12.10`, `research/research-sweep.md#113-iroh-141`.
12. **Device-list chain growth** (§4.5.3): snapshot каждые 1000 обновлений. Deferred to M3+.
13. **Cross-signing threshold** (§4.5.4): ≥⌈N/3⌉+1 утерянных устройств блокируют аккаунт. Passphrase-encrypted MSK backup как митигация; social recovery — M4+.

### 8.2 Решённые открытые вопросы
1. ~~MLS vs sender-keys для групп~~ → sender-keys accepted до M3, MLS — дорожка миграции (решено, риск O(N²) осознан, см. §8.1 п.3, §16.3.4).
2. ~~Recovery без master key~~ → recovery passphrase + OPAQUE-like (решено, риск libsodium-preferred нарушен, см. §8.1 п.8). Master key определён в §4.1: Ed25519 MSK + offline backup.
3. ~~Push-провайдеры~~ → минимизация payload в push (решено частично, риск 4 KB лимита не адресован, см. §8.1 п.7).
4. ~~Модерация при e2e~~ → report-based content moderation (§16.9.2). Участник отправляет member event `Op::ReportAbuse` с evidence. ≥2 Admin'ов подтверждают → kick + re-key + redaction. Статус: resolved for M2.
5. ~~Anti-spam на входе~~ → manual contact exchange + rate-limits + relay blocklist (§16.9.3). PoW не планируется. Статус: resolved for M2.
6. ~~Seen-event set pruning~~ → window-based dedup + Bloom filter (решено, см. §8.1 п.5, §2.9).
7. ~~Master key не определён~~ → иерархия ключей с MSK Ed25519 (решено, см. §4.1).
8. ~~Invite-протокол~~ → member events + mailbox delivery (решено, см. §2.4, §16.2.2).
9. ~~Owner failover~~ → 5-фазный протокол (§16.5): health check, successor/quorum выбор, конфирмация с ≥2/3 подписей Admin, re-key, seq recovery. Ограничение: failover невозможен при 2 участниках (read-only). Статус: resolved for M2.
10. ~~Presence и typing indicators~~ → отдельный не-durable канал RealtimeSignal (§16.8). Rate-limit: typing 1/5s, presence 1/min, read receipt batch. Статус: resolved for M2.

### 8.3 Открытые вопросы (требуют решения)
11. **Redaction в append-only логе** (§16.2.4): как удалить содержимое события постфактум, не ломая дедупликацию по event_id и подписи. Принятый подход: payload заменяется на BLAKE3(original), сам payload может быть удалён из blob storage (если хранится отдельно). Вопрос: достаточно ли этого для GDPR Article 17, или нужна полная эвикция ключа и re-encrypt всего conversation? Решение: M1.
12. **Федерация за NAT**: S2S-роутинг, когда owner-node за NAT/Tor/VPN. Релей для S2S (как Tox relay) — расширение S2S-слоя. Решение: не позже M4.
13. **Anti-spam без PoW**: альтернативы PoW для экономии CPU. Принято: manual contact exchange + rate-limits + relay blocklist (§16.9.3). Открытый вопрос: relay-based блоклисты могут быть централизованы (владелец relay решает). Решение: M2 (anti-flood внутри разговора) + M4 (anti-spam на входе).
14. **Mailbox trust модель**: friend-mailbox видит факт «sender→receiver», но не содержимое. Вопрос: достаточно ли этого для threat model, или mailbox metadata leak критичен? Если да — onion-routing (как Tox onion) для mailbox. Решение: M1.
15. **DHT bootstrap устойчивость**: seed-ноды — централизованная точка (как Tox boot.tox.chat). Как обновлять seed-лист без централизации? PEX + DHT-announce новых seed'ов. Решение: M4, но протокольные контракты — в M0 (поле `is_seed` в caps).
16. **Key transparency в P2P** (§4.1, §16.2, §4.5.4): DeviceList подписан MSK, но компрометация MSK позволяет атакующему добавить сколько угодно device'ов. CONIKS требует центрального log. Частичное решение: cross-signing протокол (§4.5.4) с периодической ротацией MSK (каждые 100 device-list обновлений) + порог ⌈2N/3⌉ для смены MSK. Это не устраняет проблему полностью — атакующий с MSK + одним устройством (N=1 → ⌈2/3⌉ = 1) всё ещё может добавить устройство. Полное решение: gossip-based consistency + CONIKS-like log — deferred to M4+.
17. **Causal ordering vs total order для очень больших групп** (§22.3 im-protocol-problems): single owner — SPOF на write-path при N > 1000. Даже с failover, latency «A→B→C через owner» растёт. Варианты: (a) остаться на total order (owner с relay mesh); (b) hybrid: causal ordering внутри группы, total order между группами через owner. Решение: M4+.
18. **Post-quantum migration** (§23 im-protocol-problems): ML-KEM-768 + X25519 hybrid KEM, Level 3 (PQ ratchet). Требует: (a) выбора Rust PQC библиотеки (libcrux?); (b) formal verification до deployment; (c) domain separation между PQ- и classic-ключами. Решение: M3+ spec, M4 impl.
19. **Multi-device sync metadata privacy** (§4.5): три связанные проблемы: (a) `ConversationListManifest` — storage-нода видит conv_id и факт членства пользователя в conversation, label зашифрован, но факт переписки — нет; (b) `ReadStateMarker` публикуется открыто — все участники conversation видят read-курсоры всех устройств; (c) device-list содержит pubkey всех устройств — metadata leak «сколько устройств у пользователя». Частичные решения: account_key для label (§4.5.1), incognito_read флаг (§4.5.2). Для полной защиты: onion-routing mailbox (#14), encrypted read state с group key. Решение: M3+ spec, M4+ impl.

## 9. Структура проекта и workspace

Проект организован как **Cargo workspace** (решение по итогам аудита структуры кода, 2026-11).
Workspace включает следующие крейты:

| Крейт | Назначение | Зависимости | Этап |
|---|---|---|---|
| `sim-core` | Ядро: framing-слой (§3.2), append-only log, cursor, идемпотентность, event model, membership chain | `bytes`, `serde`, `pack-io`, `blake3`, `thiserror` | M0+ |
| `sim-transport` | Transport trait + реализации (QUIC/iroh, TCP/tokio-rustls, WS/tokio-tungstenite, h2/hyper) | `sim-core`, `iroh`, `rustls`, `tokio-rustls`, `tokio-tungstenite`, `hyper`, `h2` | M0+ |
| `sim-storage` | Storage: redb (pure Rust ACID kv-store). Event log, identity keys, mailboxes, push registrations | `sim-core`, `redb` | M0+ |
| `sim-crypto` | Криптографический слой: Ed25519 identity, XChaCha20-Poly1305 AEAD, X25519 KEX, BLAKE3 KDF/ratchet (M0+); OPAQUE, group E2E — M2+ | `libsodium-rs`, `ed25519-dalek`, `x25519-dalek`, `blake3` | M0+ (core), M2+ (advanced) |
| `sim-delivery` | Доставка: store-and-forward, mailbox, push, курсоры, fan-out, relay mesh | `sim-core`, `sim-transport`, `sim-storage` | M1+ (stub) |
| `sim-discovery` | Address discovery (Mainline DHT через iroh), PEX, mDNS, bootstrap | `sim-core`, `iroh`, `iroh-mainline-address-lookup` | M4+ (stub) |
| `sim-server-lib` | Серверный SDK: сборка всех крейтов, CLI (clap), конфиг, daemon lifecycle | все выше + `clap`, `tracing`, `toml`, `serde_json` | M0+ |

Каждый крейт имеет собственную версию (семантика semver) и свой набор тестов.
Интеркрейтовые зависимости — только через публичные API; внутренняя архитектура каждого крейта — на усмотрение его мейнтейнера.

**Мотивация:** разделение на крейты позволяет:
- Компилировать и тестировать изолированно (ускорение CI на 40–60%)
- Заменять реализации транспорта/стораджа без затрагивания ядра
- Публиковать sim-core/sim-crypto как самостоятельные библиотеки
- Использовать feature flags для отключения тяжёлых зависимостей (RocksDB, DHT) на thin node

### Сборка клиентов

Клиенты (`sim-tui-client`, `sim-relay`, `sim-gui-client`) собираются как отдельные бинарные крейты
**вне** workspace, чтобы не замедлять сборку библиотек. Полные спецификации:
- **sim-tui-client** (TUI-клиент) → [`research/clients/terminal-client.md`](research/clients/terminal-client.md)
- **sim-relay** (relay daemon) → [`research/clients/relay-daemon.md`](research/clients/relay-daemon.md)
- **sim-gui-client** (desktop GUI) → [`research/clients/gui-client.md`](research/clients/gui-client.md)

**Что дальше (следующий шаг сессии):**
Прототип M0: спецификация `spec/wire.md` + `spec/core.md`, крейт `sim-core` (frames, log+cursor, idempotency),
conformance harness с test vectors в JSON; chaos-тест доставки. Криптографический слой подключается на M2
как отдельная прослойка поверх канонического envelope — так проверка целостности и шифрование
не перепутаются местами (что и погубило Megolm-стек: transport trust + crypto = design flaws).

## 10. Полная таблица зависимостей (Rust crates)

| Компонент | Crate | Min версия | Назначение | Этап |
|---|---|---|---|---|
| Async runtime | `tokio` | 1.54 | Асинхронный I/O, таймеры, задачи | M0+ |
| QUIC + P2P stack | `iroh` | 1.4.1 | QUIC-транспорт, hole-punching, relay, Mainline DHT address discovery (замена quinn + DIY kademlia + собственный hole-punching). MSRV 1.91, noq QUIC impl, custom transports | M0+ |
| Mainline DHT lookup | `iroh-mainline-address-lookup` | latest | Address discovery через Mainline DHT (BitTorrent-сеть, 50M+ узлов) вместо DNS/Pkarr по умолчанию | M4+ |
| TLS 1.3 + Raw PK | `rustls` | 0.23.46 | TLS 1.3, Raw Public Key (RFC 7250), ML-KEM (X25519MLKEM768) встроен | M0+ |
| TCP TLS | `tokio-rustls` | 0.26 | TLS поверх TCP (fallback) | M0+ |
| WebSocket | `tokio-tungstenite` | 0.30 | HTTP-fallback WS-транспорт | M0+ |
| HTTP server | `hyper` | 1.12 | HTTP-fallback: h2, LP endpoint | M0+ |
| HTTP/2 | `h2` | 0.4 | HTTP/2 streams | M0+ |
| SSH | `russh` | 0.65 | SSH-транспорт: клиент (ExistingServer) + встроенный сервер (BuiltInServer). Pure Rust, tokio-native, ~1.9k ⭐, используется в VS Code Remote (Microsoft). RFC 4251–4254, Ed25519 key auth | M1+ |
| BLAKE3 | `blake3` | 1.8 | keyed_hash для event_id, хеши | M0+ |
| Serialization | `serde` | 1.0 | Сериализация структур + derive | M0+ |
| Binary ser (wire) | **`pack-io`** (взамен `bincode`) | 2.0 | Compact binary wire format. `#![forbid(unsafe_code)]`, deterministic, no_std. Speed ✓ + Schema evolution ✓ + Zero-copy decode ✓ + Wire-format spec ✓. **bincode 3.0 — UNMAINTAINED** (RUSTSEC-2025-0141). pack-io быстрее bincode/postcard/rkyv на encode, быстрее postcard на decode — единственный crate с полным набором | M0+ |
| Binary ser (serde-compat) | `postcard` | 1.2 | Serde-native binary serialization для внутреннего storage (SQLite key-value). Embedded-friendly (no_std) | M0 opt |
| JSON | `serde_json` | 1.0 | Конфиг, логи, отладка | M0+ |
| Storage (embedded) | `redb` | 4.4 | Pure Rust ACID kv-store, B-tree, MVCC read, single writer. Достаточно для M0-M1 storage. RocksDB — опционально M4+ при high write load | M0+ |
| Bytes | `bytes` | 1.10 | Байтовые буферы | M0+ |
| CLI | `clap` | 4.5 | Парсинг аргументов | M0+ |
| Logging | `tracing` | 0.1 | Структурированное логирование | M0+ |
| Error derive | `thiserror` | 2.0 | Error типы через derive macro | M0+ |
| Error propagation | `anyhow` | 1.0 | Error propagation верхнего уровня | M0+ |
| XChaCha20-Poly1305 | `libsodium-rs` | 0.3 | AEAD (замена `sodiumoxide` — архив. 2022) | M2+ |
| libsodium FFI | `libsodium-sys-stable` | 1.24.5 | FFI к libsodium | M2+ |
| Ed25519 | `ed25519-dalek` | 3.0 | Подписи, node_id, MSK | M2+ |
| X25519 | `x25519-dalek` | 3.0 | Identity DH | M2+ |
| Double Ratchet | BLAKE3 XOF (keyed_hash) | built-in | BLAKE3 keyed_hash ratchet + XChaCha20-Poly1305 AEAD. No external crate. | M0+ (spec), M2+ (impl) |
| OPAQUE | `opaque-ke` | latest | PAKE для recovery passphrase | M4+ |
| RocksDB | `rocksdb` | latest | Альтернативный storage (опционально) — C++ FFI, тяжелая сборка, нужен C++17+cmake+clang | M4+ |
| RocksDB alt | `redb` | 4.4 | Pure Rust ACID kv-store. Stable and maintained. Быстрее RocksDB на seq. write (+2.6×) и random read (+3×). Нет C++ toolchain. Альтернатива для сборок без C++ | M4+ opt |
| UUID | `uuid` | 1.15 | UUID генерация | M1 opt |
| mDNS discovery | `mdns-sd` | 0.21 | Zero-config LAN discovery (`_sim-im._tcp.local`) | M4+ (deferred) |
| XOR filter | `xorf` | 0.11 | Фильтр Блума для дедупликации seen-event (альтернатива битовым векторам) | M0 opt |
| Push (APNs) | `a2` | 0.10 | Apple Push Notification service клиент (HTTP/2) | M1 opt |
| Push (FCM) | `reqwest` | 0.12 | HTTP-клиент для Firebase Cloud Messaging | M1 opt |
| Fuzzing | `libfuzzer-sys` | 0.5 | Fuzz-тестирование парсеров (CI) | M2+ |
| Property testing | `proptest` | 1.6 | Property-based тесты для state machine (DR, membership chain) | M2+ |
| QR code | `qrcode` | 0.14 | Генерация QR для out-of-band device transfer — будет использоваться в GUI-клиенте. Пока не добавлен в workspace Cargo.toml (deferred до M3+/Phase 8 — Клиенты) | GUI phase |
| TOML config | `toml` | 0.8 | Парсинг конфигурационных файлов (сервер) | M0 opt |

**Примечание: libsodium system dependency.** Крейт `libsodium-rs` 0.3.1 требует установленной
в системе `libsodium` ≥ 1.0.18 (shared library `.so.23` на Linux, `.dylib` на macOS). Для CI и
контейнеров — `apt install libsodium-dev` / `brew install libsodium`. Альтернатива: статическая
сборка через `cargo build` с feature `libsodium-sys-stable/vendored` (собирает libsodium из исходников).

**Сборка RocksDB:** Крейт `rocksdb` (C++ через FFI) требует toolchain C++17 и cmake ≥ 3.5. Для
сборки через bindgen — `libclang-dev` (clang ≥ 3.9) и `llvm-dev`. Для
первой итерации (thin node) RocksDB опционален — достаточно SQLite или `redb` (pure Rust, без FFI).
Для full node — `apt install libclang-dev llvm-dev` (связывание через bindgen). В CI —
`cargo build --features rocksdb`. **Альтернатива без C++ toolchain:** `redb` 4.5.

**Cross-platform сборка:**
| Цель | Статус | Примечание |
|---|---|---|
| `x86_64-unknown-linux-gnu` | ✅ primary target | CI, контейнеры, деплой |
| `aarch64-unknown-linux-gnu` | ✅ поддерживается | ARM-серверы, Raspberry Pi 4+ |
| `x86_64-apple-darwin` | ✅ поддерживается | macOS Intel |
| `aarch64-apple-darwin` | ✅ поддерживается | Apple Silicon (M1–M4) |
| `x86_64-pc-windows-msvc` | ⚠️ требуется crt-static | Windows; MinGW не тестировался |
| `aarch64-linux-android` | ⚠️ API 26+ | Мобильный клиент (M1+) |
| `wasm32-unknown-unknown` | ❌ не планируется | WASM не имеет raw socket/threading для core |

Проверка каждой цели через `cross` (cross-rs) или nix-сборку.

---

## §11 Research sweep (2026-11) — ecosystem re-verification

*Полный анализ перенесён в `research/archive/research-sweep.md`. Здесь — итоговые решения.*

**Цель:** финальная верификация стека перед заморозкой M0-спецификации.

**Ключевые находки:**
- **bincode 3.0.0** — UNMAINTAINED (RUSTSEC-2025-0141), suicide-релиз. Заменён на `postcard` 1.2, затем на `pack-io 2.0` (primary wire M0+, schema evolution + zero-copy).
- **iroh 1.4.1** подтверждён: GA, n0-maintained, MSRV 1.91, noq (собственный QUIC-форк), Mainline DHT, hole-punching built-in. Рекомендован дизайн-ревью до M0 (замена quinn+kademlia+hole-punching+relay).
- **rustls 0.23.46** — ML-KEM (X25519MLKEM768) built-in, Raw PK confirmed. Store-now-decrypt-later без доп. зависимостей.
- **OpenMLS 0.9.2** — MLS для M5+ (аудит SRLabs ✅). Альтернатива: mls-rs 0.57 (AWS, без аудита).
- **redb 4.4** — primary storage (read-heavy). fjall — альтернатива для write-heavy.
- **pack-io 2.0** — primary wire format (forbid(unsafe_code), Speed + Schema evolution + Zero-copy + Wire spec). postcard — M0 opt для serde-совместимых внутренних нужд.
- **pqcrypto (rustpq)** — UNMAINTAINED (RUSTSEC-2026-0162). Мигрировать на RustCrypto/ml-kem.

**Итоговая таблица решений:** см. `research/research-sweep.md#1112-Итоговая-таблица-решений-deep-research`.

---

# II. Transport & Network (cont.)

## 12. Censorship circumvention (DPI-обход)

*Исследовано: GoodbyeDPI (ValdikSS), zapret (bol-van), AmneziaVPN, DPI-техники РФ (ТСПУ).*

### 12.1 Проблема

В средах с DPI (РФ, Китай, Иран, корпоративные сети) блокируется:
- **QUIC (UDP 443)** — DPI анализирует QUIC Initial и блокирует по SNI/pattern
- **TLS SNI** — даже через TCP, DPI читает ClientHello и извлекает домен
- **Нестандартные порты** — DPI разрешает только 80/443
- **Не-HTTP-like трафик** — DPI блокирует протоколы, не похожие на HTTPS

### 12.2 Стратегия sim-im: HTPS-маскировка на TCP-режиме

При активации **DPI evasion mode** TCP-транспорт эмулирует HTTPS-сессию:

```
Клиент (sim-im)          Прокси/DPI              Сервер (sim-im)
    │                        │                        │
    │── TCP SYN ──────────── │ ──────────────────────►│
    │◄── TCP SYN-ACK ─────── │ ◄──────────────────────│
    │── TCP ACK ──────────── │ ──────────────────────►│
    │                                                       
    │◄── TLS ServerHello ─── │ ◄── (как обычный HTTPS)──│
    │── TLS ClientHello ──── │ ──────────────────────►│
    │   (fragmented / padded │                        │
    │    + CDN-like SNI)     │                        │
    │                                                       
    │ [DPI видит "обычный HTTPS на CDN" → пропускает]
    │                                                       
    │── HTTP GET /resource──►│ ──────────────────────►│
    │◄── HTTP 200 OK ─────── │ ◄──────────────────────│
    │   (WebSocket Upgrade)  │                        │
    │─────────────────────────────────────────────────│
    │   Далее: WS/h2/LP с Raw PK внутри              │
```

### 12.3 Техники обхода (заимствованы из GoodbyeDPI + zapret)

| Техника | Механизм | Эффективность | Риски |
|---|---|---|---|
| **TCP fragmentation** (разбивка ClientHello) | Отправка 1 байта → пауза → остаток в следующем сегменте. DPI не реассемблирует (ограничение буфера) | Высокая (работает против 80% DPI РФ) | Некоторые серверы не принимают фрагментированный ClientHello (старые OpenSSL) |
| **TLS record splitting** | ClientHello разбивается на 2+ TLS record на границе SNI | Высокая | Ломает серверы с мидлбоксами (CDN) |
| **Fake TLS ClientHello** | Перед реальным ClientHello отправляется фейковый (с TTL=1 или bad seq, который не доходит до сервера) | Высокая | Требует ручной настройки TTL |
| **Host header manipulation** | Host: → host:, hOsT:, пробел удалён | Средняя (только HTTP fallback) | Некоторые HTTP-серверы ругаются |
| **Padding extension** | ClientHello добивается паддинг-экстеншеном до 512+ байт (DPI с маленьким буфером захлёбывается) | Средняя | Увеличивает размер пакета |
| **CDN-masquerading SNI** | Замена SNI на известный CDN-домен (`cloudflare.com`, `google.com`). Реальный node_id передаётся после установки TLS в зашифрованном кадре | Высокая | Требует двуступенчатого handshake |
| **HTTP-tunneling** | Весь трафик внутри POST-запросов вида `POST /api/v1/data` с Content-Type: application/octet-stream | Средняя | Оверхед ~5% |
| **Fake Request с badseq** | Отправка фейкового HTTP-запроса с wrong sequence number, DPI видит «легальный» трафик | Высокая (zapret) | Зависит от DPI |

### 12.4 Иерархия DPI-обхода (настраивается per-node)

```yaml
dpi_evasion:
  enabled: false  # по умолчанию выключено (лишний оверхед)
  
  # Уровень 1 — пассивные техники (нет ложных пакетов)
  passive:
    - tls_record_split: true       # разбить ClientHello на 2 TLS record
    - tls_padding: 512             # добить паддингом до N байт
    - http_host_spoof: true        # Host: → host: (при HTTP fallback)
  
  # Уровень 2 — активные техники (фейковые пакеты перед реальным запросом)
  active:
    - fake_tls_client_hello:       # фейковый TLS ClientHello
        sni: "www.cloudflare.com"  # с каким SNI
        ttl_delta: 2               # TTL на 2 меньше реального (чтобы не дошёл до сервера)
    - tcp_fragmentation:           # разбить на 2 сегмента
        first_segment: 1           # первый сегмент = 1 байт
  
  # Уровень 3 — полная маскировка под HTTPS
  full_masquerade:
    enabled: false                 # включить только при полной блокировке
    cdn_domain: "cdn.cloudflare.com"
    http_path: "/api/v1/push"
    http_method: "POST"
```

### 12.5 Протокол двуступенчатого handshake для CDN-masquerade

```
1. Клиент соединяется с сервером по TCP:443
2. TLS handshake с SNI = "cdn.cloudflare.com" (легальный CDN)
3. Сервер отвечает стандартным TLS ServerHello (самоподписанный сертификат на *.cloudflare.com)
4. После установки TLS — клиент шлёт зашифрованный frame типа 0x01 (handshake):
     { node_id: <реальный>, caps: ..., ephemeral_key: ... }
5. Сервер верифицирует node_id по подписи внутри frame
6. Если верификация успешна — переключаемся на sim-im framing поверх этого TLS
7. Если нет — сервер закрывает TLS (выглядит как обычный HTTPS-отказ)
```

**Преимущества:** DPI видит «обычное HTTPS-соединение с CDN» и пропускает.
**Недостатки:** +1 roundtrip перед data; нужен самоподписанный wildcard-сертификат на CDN-домен.

### 12.6 Реализация TCP DPI-прокси

Модуль `sim-transport::dpi` предоставляет:

```rust
/// Настройки DPI-обхода для TCP-транспорта
pub struct DpiEvasionConfig {
    /// Фейковый TLS ClientHello перед реальным
    pub fake_tls_client_hello: Option<FakeTlsConfig>,
    /// Размер паддинга для TLS ClientHello (0 = отключено)
    pub tls_padding: usize,
    /// Фрагментация TLS record (true = 2 records)
    pub tls_record_split: bool,
    /// TCP-фрагментация: размер первого сегмента (0 = отключено)
    pub tcp_first_segment: usize,
    /// CDN-masquerade: домен для SNI
    pub masquerade_sni: Option<String>,
}

/// Результат применения DPI-техник к TLS-соединению
pub enum DpiTransport {
    /// Прямой TLS (без обхода)
    Direct(tokio_rustls::TlsStream<TcpStream>),
    /// TLS с применёнными DPI-техниками
    Evaded(tokio_rustls::TlsStream<TcpStream>),
    /// Маскированный TLS (через CDN SNI)
    Masqueraded(MasqueradeSession),
}
```

**Зависимости:** `pcap`/`net2` для отправки raw-пакетов с TTL=1 (fake ClientHello) — опционально, только на full node. Для thin/edge node — только пассивные техники (padding, split), не требующие raw-сокетов.

### 12.7 Уроки Shadowsocks (референс: net4people/BBS#22, IMC 2020)

Shadowsocks — самый популярный обходной инструмент в Китае до 2019. С мая 2019 GFW начал массовую блокировку. Механизм обнаружения — ценный урок для sim-im.

#### 12.7.1 Двухшаговое обнаружение GFW

```
[Клиент] ── TCP SYN ──► [GFW] ── пассивный мониторинг ──► [Сервер SS]
    │                       │
    │◄─ TLS/SS handshake ──►│
    │      (размер пакетов)  │
    │                       │  1. Пассивный: размеры пакетов
    │                       │     → подозрение на Shadowsocks
    │                       │
    │          [GFW] ── active probe ──► [Сервер SS]
    │          replay/random              │
    │          пакеты                     │◄── ответ сервера
    │                                     │  2. Active: ответ сервера
    │                                     │     → подтверждение
    │          [GFW] ── блокировка порта/IP ──► [Сервер SS]
    │                                     │  3. Блокировка
```

**Ключевой факт:** GFW не детектит содержимое (оно зашифровано). Он детектит **размеры пакетов** и **последовательность** handshake-сообщений. Shadowsocks имеет фиксированный размер соли (32 байта) + фиксированную структуру `[salt][encrypted_len][tag][payload][tag]`.

#### 12.7.2 Уязвимости протокола (все зафиксированы у Shadowsocks)

| Уязвимость | Описание | Контрмера в sim-im |
|---|---|---|
| **Фиксированный размер 1-го пакета** | Клиент шлёт salt 32B + length 2B + tag 16B = константа | TLS 1.3 сам варьирует размер (расширения, ключи) |
| **Salt в plaintext** | Salt передаётся открыто перед шифрованными данными | TLS 1.3 handshake шифрован (никакого salt) |
| **Replay attack без состояния** | GFW записывает реальный salt+пакет и реплаит его позже. Сервер без replay-filter принимает | **TLS 1.3 предохраняет от replay** (session ticket + неце) |
| **AEAD nonce с нуля** | Nonce стартует с 0 на каждый salt — детектится при реплае | TLS 1.3 использует random nonce |
| **Длина пакетов 7–50 байт (random probes)** | GFW шлёт короткие пакеты, SS-сервер пытается дешифровать | sim-im: короткие пакеты = Error frame или игнор |
| **Длина пакета 221 байт** | Второй тип random probe | sim-im: неизвестный frame type = Error frame |

#### 12.7.3 Метрики обнаружения (измерения 2019)

- **Порог:** ≥13 параллельных соединений → запуск active probing
- **Задержка replay:** 90% реплаев в пределах 1 часа от оригинального соединения (min 0.4с, max ~400ч)
- **Источник:** 10,547 уникальных IP из AS 4837 (China169) и AS 4134 (Chinanet)
- **Координация:** TCP timestamps показывают ≤9 физических систем, управляющих всеми пробами

#### 12.7.4 Что работает (проверено)

1. **Изменение размеров пакетов** — `brdgrd` (манипуляция TCP window size → фрагментация). После включения — probing падает до нуля за несколько часов. При выключении — probing возобновляется.
2. **Слияние salt+данных** — Outline VPN (Jigsaw): coalescing salt и первого data-пакета в один TCP segment переменной длины. GFW теряет фиксированный паттерн.
3. **Replay filter** — shadowsocks-libev имеет replay filter (Bloom filter по salt). Блокирует только exact replay, не модифицированный.

#### 12.7.5 Что НЕ работает

1. **AEAD cipher vs Stream cipher** — GFW детектит оба одинаково (детекция по размеру, не по криптоанализу)
2. **Смена порта** — если IP заблокирован, новый порт не помогает (блокировка по IP)
3. **ShadowsocksR** — больше обфускации, но всё равно детектится (fork мёртв с 2018)
4. **Смена протокола в плагинах** — SIP003 (v2ray-plugin) помогает на время, но GFW адаптируется

#### 12.7.6 Применимость к sim-im

sim-im **по дизайну неуязвим** к двухшаговой атаке Shadowsocks:

| Shadowsocks | sim-im | Почему |
|---|---|---|
| Salt в открытую | **TLS 1.3** handshake — зашифрован целиком | Нет plaintext-паттернов |
| Фиксированный размер salt 32B | **TLS 1.3** — размер ClientHello варьируется (расширения, ALPN, key share) | Нет фиксированного размера |
| AEAD nonce с 0 | **TLS 1.3** — случайный nonce из session key | Нет детектируемой последовательности |
| Нет per-connection state | **TLS 1.3** — session ID + ticket + PSK | Replay защищён |
| Один протокол (SOCKS+AEAD) | **Множество транспортов** (QUIC, TCP, WS, h2, LP) + caps | Переключение транспорта при блокировке |

**Вывод:** Shadowsocks — пример того, как НЕ надо строить обход. Его главная уязвимость — **прозрачная структура пакетов** и **отсутствие per-connection аутентификации**. sim-im с TLS 1.3 Raw PK и множественными транспортами решает обе проблемы на уровне архитектуры.

### 12.8 SSH-транспорт (v2026 — обновлено)

SSH — интересный инструмент обхода: он почти никогда не блокируется целиком (иначе сломается администрирование половины серверов в мире). Начиная с v2026, sim-im поддерживает **полноценный SSH-транспорт** (не мимикрию), использующий библиотеку `russh` (pure Rust, tokio-native, ~1.9k ⭐, используется Microsoft в VS Code Remote).

SSH-транспорт работает в двух режимах и документирован в `research/ssh-transport.md` (архитектурная проработка) и `SIM-0003 §6` (спецификация).

#### 12.8.1 ExistingServer — клиент к существующему SSH-серверу

Подключение к OpenSSH-бастиону с авторизацией по ключу (Ed25519) и порт-форвардингом к sim-im пиру. Внутренний механизм: `russh::client` → channel `direct-tcpip` → `IoStream`.

```
sim-im client ──SSH (russh)──► bastion:22 ──port-forward──► relay.sim-im:8443
     │                                                          │
     │◄══════════ SSH encrypted channel ═══════════════════════►│
     │  sim-im framing (4-byte length prefix)                   │
```

**Ограничения:**
| Аспект | SSH-транспорт | Комментарий |
|---|---|---|
| **HOL blocking** | SSH — один TCP flow | QUIC multiplexing предпочтительнее; SSH — fallback |
| **Version string** | `SSH-2.0-...` в plaintext | Это **настоящий** SSH, а не мимикрия — DPI видит реальный handshake. Для BuiltInServer — баннер конфигурируем |
| **Stream mux** | Один SSH-канал на сессию | DataStream API может использовать множественные SSH-каналы (`russh` поддерживает) |
| **Latency** | +1 RTT порт-форвардинга | Для BuiltInServer нет порт-форвардинга |
| **Host key** | Always trust по умолчанию (E2E верифицирует identity) | `SshHostKeyPolicy::PinFingerprint` для параноиков |

#### 12.8.2 BuiltInServer — встроенный SSH-сервер

sim-im узел запускает настоящий SSH-сервер (через `russh::server`), представляющийся OpenSSH. После аутентификации — sim-im фрейминг напрямую, без порт-форвардинга.

```
peer A ──SSH──► sim-im node (BuiltInServer, порт 2222)
          │
    host key = Ed25519(sim-im identity)
    banner  = "SSH-2.0-OpenSSH_9.8"
    auth    = publickey → NodeId = BLAKE3(pubkey)
    channel → IoStream → sim-im framing (без TLS, без port-forward)
```

**Преимущества перед мимикрией (§12.8.2, предыдущая версия):**
- Настоящий SSH handshake (библиотека `russh`, RFC 4251–4253)
- DPI не отличает от OpenSSH (баннер + KEX + алгоритмы — всё реальное)
- Два слоя шифрования: SSH channel + E2E Double Ratchet (как TLS + E2E)
- Post-quantum KEX через `mlkem768x25519` (ML-KEM)

**Ограничения:**
- Не рекомендуется порт 22 (конфликт с системным sshd)
- SSH handshake дороже TCP/TLS (ECDH), требуется rate limiting
- Серверная часть `russh` менее протестирована, чем клиентская

#### 12.8.3 Вердикт (v2026)

| Подход | Статус | Когда использовать |
|---|---|---|
| **BuiltInServer** | ✅ Реализован (M1) | Маскировка под SSH, обход DPI, корпоративные сети |
| **ExistingServer** | ✅ Реализован (M1) | Через существующий SSH-бастион, когда только порт 22 открыт |
| **Внешний `ssh -L`** | Fallback | Если `russh` client недоступен (C-зависимости) |
| ~~SSH-мимикрия~~ | ❌ Заменён BuiltInServer | Больше не актуально. BuiltInServer предоставляет **настоящий** SSH |

**Место в цепочке приоритетов (SIM-0003 §10.6):** SSH — приоритет 5 (после WS, перед h2/LP).

### 12.9 Advanced DPI Evasion & Transport Architecture (v2026)

> Результаты глубокого исследования (Nov 2026): веб-поиск, USENIX Security '25,
> arXiv, IETF RFC, анализ кодовой базы sim-im, тестирование 27 инструментов обхода.

#### 12.9.1 Контекст: изменения в DPI-ландшафте 2025–2026

| Событие | Влияние на sim-im |
|---------|-------------------|
| **GFW начал nation-wide QUIC-инспекцию** (USENIX Security '25) | Vanilla QUIC (iroh) больше не безопасен. GFW дешифрует QUIC Initial (ключ выводим), извлекает SNI, блокирует residual dropping |
| **ML-based DPI: 99% F1 детекция VPN vs non-VPN** (arXiv:2502.13804) | Простая обфускация (random noise, obfs4) не работает. Нужна полная интеграция с легитимным трафиком |
| **GFW active probing: инициация соединения от себя** | Сервер без fallback-ответа на probing немедленно блокируется |
| **TLS-in-TLS detection: статистический анализ двойного шифрования** | DPI детектирует корреляцию record boundaries между outer/inner TLS |
| **JA4 fingerprinting (2024+)** → детекция не-браузерных TLS стеков | rustls/golang crypto/tls имеют уникальные JA4 fingerprints |
| **ECH (Encrypted ClientHello)** — стандартизирован IETF | Частичная защита SNI, но не от traffic analysis |
| **MASQUE (RFC 9298, RFC 9484)** — UDP/IP прокси через HTTP/3 | Потенциально неотличим от обычного HTTP/3 |

#### 12.9.2 Таксономия техник обхода DPI

```
DPI Evasion Techniques
├── Protocol Masquerade (мимикрия)
│   ├── TLS fingerprint mimicry     ← uTLS, Reality (эмуляция браузера)
│   ├── CDN SNI masquerade          ← MasqueradeVerifier (✅ уже в sim-im)
│   ├── HTTP/3 disguise             ← Hysteria-style (ALPN = h3)
│   ├── WebRTC disguise             ← Snowflake-style (DTLS/SCTP)
│   └── Domain fronting             ← мёртв (CDN закрыли)
├── Traffic Obfuscation (обфускация)
│   ├── TLS record splitting        ← (✅ уже в sim-im)
│   ├── TLS padding                 ← (✅ уже в sim-im)
│   ├── TCP fragmentation           ← GoodbyeDPI (✅ уже в sim-im)
│   ├── Fake TLS ClientHello        ← TTL-based (✅ уже в sim-im)
│   ├── Random padding              ← DataFilter pipeline (✅ уже в sim-im)
│   └── Timing obfuscation          ← ❌ нет
├── Protocol-Level Evasion
│   ├── QUIC Initial evasion        ← dummy datagram (✅ реализован), fragmentation (❌ не реализован)
│   ├── Connection migration        ← смена 4-кортежа после 1-RTT (❌ нет)
│   ├── ECH (Encrypted ClientHello) ← шифрование SNI (❌ нет)
│   ├── Version negotiation         ← неизвестная версия QUIC (❌ нет)
│   └── Fallback server             ← Reality-style HTTP response (✅ реализован)
├── Active Probing Defenses
│   ├── Fallback HTTP server        ← не-proxy запросы → реальный контент (❌ нет)
│   ├── Proof-of-work handshake     ← DDoS защита (✅ уже в sim-im)
│   └── Session ticket pinning      ← предотвращение replay (❌ нет)
└── Adaptive Transport Selection
    ├── Auto-эскалация DPI evasion  ← (✅ уже в sim-im: Disabled→Passive→Full)
    ├── Protocol switching           ← QUIC→TCP→HTTP/3→WS→WebRTC (❌ нет)
    └── Multi-path transport         ← разделение трафика (❌ нет)
```

#### 12.9.3 Критические пробелы sim-im (P0)

**P0.1: TLS fingerprint mimicry**

Текущий sim-im использует стандартный rustls ClientHello. DPI идентифицирует его как
«rustls/aws-lc-rs v0.XX» — редкий fingerprint, легко блокируется. Решение: эмуляция
ClientHello реального браузера (Chrome, Firefox) через модификацию rustls Config.

*Паттерн атаки DPI:* JA4 собирает `{tls_version, cipher_suites, extensions, curves, signature_algorithms, alpn}`.
rustls: cipher suites в порядке `[TLS_AES_128_GCM_SHA256, TLS_AES_256_GCM_SHA384, TLS_CHACHA20_POLY1305_SHA256]`,
extensions `[0x00 (SNI), 0x0b (supported_groups), 0x2b (supported_versions), 0x0d (signature_algorithms),
0x3374 (key_share), 0x0010 (ALPN)]`. Chrome: cipher suites и extensions в другом порядке, с GREASE.

*Решение:* кастомный `rustls::ClientConfig::builder()` с ручным порядком cipher suites,
extensions, curves, signature_algorithms, ALPN — идентичным Chrome 122+.

**P0.2: QUIC DPI evasion**

GFW инспектирует первый UDP-пакет QUIC flow (sport > dport). Решение:
- Dummy UDP datagram перед QUIC Initial (2-й пакет не проверяется)
- QUIC CRYPTO-фрейм fragmentation (SNI во втором фрейме)
- Connection migration после 1-RTT (смена 4-кортежа)

**P0.3: Fallback server (Reality-style)**

При active probing GFW инициирует TCP-соединение и отправляет sim-im-подобные данные.
Сервер без fallback-ответа подтверждает блокировку. Решение: если после TLS handshake
в течение timeout (N секунд) не пришёл корректный sim-im frame — возвращать HTTP 200 OK
с реальным веб-контентом.

#### 12.9.4 Транспортная иерархия v2

```
SessionManager::connect(peer)
│
├── 1. QUIC (iroh) — первичный транспорт
│   ├── QUIC evasion (dummy + fragmentation + ECH)
│   ├── ALPN: sim-im/1 → h3 (если HTTP/3 masquerade)
│   └── Connection migration через N секунд
│
├── 2. TCP/TLS (rustls) — fallback
│   ├── TLS fingerprint mimicry (Chrome/Firefox)
│   ├── CDN SNI masquerade (MasqueradeVerifier)
│   └── DPI evasion escalation chain
│
├── 3. HTTP/3 masquerade (H3Transport, ALPN = h3)
│   ├── QUIC + QPACK + HTTP/3 framing
│   ├── sim-im frames как HTTP/3 datagrams
│   └── Неотличим от обычного HTTP/3 трафика
│
├── 4. WebSocket (существующий HTTP fallback)
│   ├── CDN masquerade через SNI
│   └── Proxy-mode (BehindProxy)
│
├── 5. HTTP/2 long-poll (существующий)
│   └── Последний TCP-based fallback
│
└── 6. WebRTC data channel (future)
    ├── DTLS/SCTP поверх UDP
    ├── Неотличим от видеоконференции
    └── Высокий порог блокировки
```

#### 12.9.5 Рекомендованные протоколы и транспорты

| Транспорт | DPI-R | Скорость | Приоритет для sim-im | Статус |
|-----------|-------|----------|---------------------|--------|
| QUIC + evasion | 8/10 | 10/10 | P0 | ✅ |
| TCP + fingerprint mimicry | 9/10 | 7/10 | P0 | ✅ |
| TCP + CDN masquerade | 7/10 | 7/10 | ✅ | Есть |
| TCP + fallback server | 9/10 | 7/10 | P0 | ✅ |
| HTTP/3 masquerade | 8/10 | 9/10 | P1 | ❌ |
| WebTransport | 8/10 | 9/10 | P2 | ❌ |
| MASQUE (RFC 9298) | 7/10 | 9/10 | P2 | ❌ |
| WebRTC data channel | 9/10 | 5/10 | P2 | ❌ |
| Noise-based (vanilla) | 3/10 | 10/10 | Не рекомендуется | — |

#### 12.9.6 Future-proof техники (2026+)

**UPGen (Unidentified Protocol Generation)** — USENIX Security '25. Автоматическая генерация
уникальных протоколов шифрованной связи. Каждый экземпляр выглядит как «неизвестный
бинарный протокол» — signature-based DPI бесполезен. *Статус:* research, не ready for
production. *Применимость к sim-im:* потенциально — генерация per-session кастомного
транспортного протокола на базе Noise Protocol Framework.

**MASQUE CONNECT-IP (RFC 9484)** — IETF стандарт для IP-уровневого прокси через HTTP/3.
Cloudflare WARP использует MASQUE. *Применимость к sim-im:* relay-ноды могут работать
как MASQUE-совместимые прокси, получая «бесплатный» HTTP/3 transport.

**Oblivious HTTP (OHTTP / RFC 9458)** — трёхсторонняя архитектура (client → relay → gateway).
Реле не видит содержимое, гейтвей не видит клиента. *Применимость к sim-im:* архитектура
для store-and-forward relay, где relay-нода не знает, кому адресовано сообщение.

**Encrypted ClientHello (ECH / draft-ietf-tls-esni-18)** — шифрование SNI через TLS.
Требует DNS SVCB/HTTPS записей. *Применимость к sim-im:* дополнительная защита SNI
в QUIC и TCP/TLS транспортах.

**ML-resistant обфускация:** padding + timing obfuscation + session-length shaping.
Против ML-based DPI (detecting VPN vs non-VPN с 99% F1) — единственный надёжный метод:
полная неотличимость от массового трафика (Chrome→Cloudflare→Microsoft), а не
«зашифрованный случайный шум».

#### 12.9.7 Что НЕ рекомендуется

| Техника | Причина |
|---------|---------|
| SSH-мимикрия | Версионная строка в plaintext, сложность handshake, GFW active probing детектит |
| WireGuard без обфускации | Фиксированные message types (1,2,3,4), известные размеры пакетов (92/88/32/48 байт) |
| Domain fronting | Закрыт всеми крупными CDN (Cloudflare 2018, AWS 2019, Fastly 2020) |
| Shadowsocks AEAD | Устаревает, РКН блокирует plain-реализации |
| Pure random obfuscation (obfs4-style) | Детектится ML-based DPI по statistical patterns |

#### 12.9.8 References

- USENIX Security '25: *Exposing and Circumventing SNI-based QUIC Censorship* — GFW.report
- arXiv:2502.13804 — *Binary VPN Traffic Detection Using Wavelet Features and ML* (99% F1)
- arXiv:2503.02018 — *Advancing Obfuscation Strategies to Counter China's Great Firewall*
- IETF RFC 9298 — *Proxying UDP in HTTP* (MASQUE CONNECT-UDP)
- IETF RFC 9484 — *Proxying IP in HTTP* (MASQUE CONNECT-IP)
- IETF draft-ietf-tls-esni-18 — *Encrypted ClientHello*
- IETF RFC 9458 — *Oblivious HTTP*
- GitHub: refraction-networking/utls — TLS fingerprint mimicry library
- GitHub: apernet/hysteria — QUIC/HTTP-3 masquerade proxy
- GitHub: XTLS/Xray-core — REALITY protocol implementation
- GitHub: Diniboy1123/usque — Open-source MASQUE implementation (Cloudflare WARP)

### 12.10 Anti‑network‑mapping (защита от составления карты сети)

#### 12.10.1 Проблема

В классических P2P-сетях (BitTorrent Mainline DHT, Tox DHT, IPFS DHT) любой
участник может получить IP-адреса других нод, просто участвуя в DHT. Это
позволяет:

- Составить полную карту IP-адресов сети
- Селективно блокировать ноды по IP
- Определить топологию и размер сети
- Выявить relay-ноды и их клиентов

#### 12.10.2 Архитектурное решение

sim-im разделяет *идентификацию* и *адресацию*:

- **DHT (Mainline через iroh) содержит relay_url только публичных relay'ев.**
  Прямые IP-адреса не публикуются в DHT по умолчанию (`AddrFilter::relay_only`).
  DHT отвечает на вопрос «какой relay использует нода X?», а не «какой IP у ноды X?».
  **Непубличные relay'ы (whitelist, conversation) не публикуют свой URL в DHT**
  вовсе — DHT publishing разрешён только при `RelayPolicy::Public`.
- **Relay знает IP подключённых клиентов,** но не раскрывает их через
  публичное API (`PeerDiscoveryResponse` очищает `addrs`, SIM-0009 §1.1).
- **Прямые адреса распространяются только через авторизованный PEX**
  между уже установленными соединениями (после handshake).
- **Seed-ноды — это relay URL, не IP.** Bootstrap использует DHT seed-ноды
  (которые имеют известные адреса) или хардкоженные relay URL.

#### 12.10.3 Защитные слои

| Слой | Механизм | Что защищает |
|------|----------|-------------|
| DHT | `AddrFilter::relay_only` + `is_public_relay` guard | Публикация только relay URL, и только для public relay'ев |
| Discovery API | `PeerDiscoveryResponse` очищает `addrs` | Relay не раскрывает адреса клиентов |
| PEX | Авторизованный канал (post-handshake) | Адреса только между соединёнными пирами |
| mDNS | Локальный broadcast | Адреса не выходят за LAN |
| Bootstrap | Seed-ноды как DHT nodes, не IP пиров | Нет публичного списка адресов |

#### 12.10.4 Bootstrap без адресов

Нода, не знающая ни одного адреса, использует fallback chain:

1. **Out-of-band seed nodes** — хардкоженные DHT bootstrap ноды BitTorrent
   (router.bittorrent.com:6881 и др.) для входа в Mainline DHT.
2. **mDNS** — LAN, zero-conf.
3. **Relay URL из конфига** — если настроен хотя бы один relay.
4. **DNS discovery** — опционально, `_sim-im._tcp.domain`.
5. **Социальный bootstrap** — `/connect node_id@relay_url`, QR-код.

Без relay и без seed-адресов bootstrap невозможен — это фундаментальное
ограничение P2P-архитектуры (см. PLAN-DISCOVERY.md §Anti‑mapping design).

#### 12.10.5 Отличие от Tox onion

Tox использует 3-hop onion-маршрутизацию для скрытия отправителя, но
DHT Tox содержит IP-адреса всех нод, что позволяет составить карту сети.
sim-im решает проблему на уровне discovery: DHT не содержит IP, relay
не раскрывает IP клиентов, PEX авторизован. Onion-маршрутизация (для
скрытия отправителя) — deferred до M3+/M4+.

#### 12.10.6 Реализация

- `DhtLookupBuilder::addr_filter()` — default `relay_only` ✅
- `PeerDiscoveryDb::build_response()` — очищает `addrs` ✅
- `RelayEngine` — использует `AddrFilter::relay_only` (фикс 2026-11) ✅
- `RelayEngine` — DHT publishing только при `policy == Public` ✅
- PEX: `PexPeerInfo.direct_addresses` — только для соединённых пиров ✅

### 13.1 Проблема

sim-im — evolving протокол. Разные версии клиентов (M0, M1, M2...) должны:
- Уметь соединяться друг с другом
- Определять общий набор поддерживаемого функционала (feature set)
- Не ломаться при появлении неизвестных frame types / caps

### 13.2 Механизм: Capability Negotiation (CAPS)

При handshake каждая сторона шлёт битмап возможностей. TLS ALPN — первичный индикатор:
ALPN протокол `sim-im/1` (для iroh, rustls). Если ALPN не совпал — соединение отклоняется
до обмена caps, экономя раундтрип.

```
caps_frame {
  type: 0x04,
  protocol_version: u16,            // major.minor (например 1.0 = 0x0100)
  wire_format_version: u8,          // версия pack-io схемы (0 = v1, 1 = v2, …)
  feature_bitmap: [u8; 16],         // 128 бит возможностей
  extensions: [Extension; ..N],     // именованные флаги для будущего
}
```

**Принцип: отрицание известно, согласие вычисляется.**
После обмена caps:
- Каждая сторона знает `peer_caps & self_caps` = общий feature set
- Сессия работает с **пересечением возможностей** (intersection semantics)
- `wire_format_version` согласуется как `min(our, their)`. При расхождении —
  старшая версия downgrad-ит wire-формат до младшей (backward compat для wire схемы).
  Если расхождение > 1 major — ошибка (требуется bridging).
- Неизвестные биты игнорируются (backward compatible)
- Неподдерживаемый функционал отключается на время сессии

### 13.3 Feature bitmap (128 бит)

| Бит | Фича | M0 | M1 | M2 | M3 | M4 | M5 |
|---|---|---|---|---|---|---|---|
| 0 | DPI evasion mode |  | ✅ | ✅ | ✅ | ✅ | ✅ |
| 1 | *(reserved)* |  |  |  |  |  |  |
| 2 | Conferencing (mesh) |  |  | ✅ | ✅ | ✅ | ✅ |
| 3 | MLS group E2E |  |  |  |  |  | ✅ |
| 4 | *(reserved)* |  |  |  |  |  |  |
| 5 | CDN-masquerade |  | ✅ | ✅ | ✅ | ✅ | ✅ |
| 6 | Sender keys (group E2E, pre-MLS) |  |  |  | ✅ | ✅ |  |
| 7 | DataStream / streaming API |  |  | ✅ | ✅ | ✅ | ✅ |
| 8 | SFU (Selective Forwarding Unit) |  |  |  |  | ✅ | ✅ |
| 9 | Mainline DHT address discovery |  |  |  |  | ✅ | ✅ |
| 10 | mDNS zero-config LAN |  |  |  |  | ✅ | ✅ |
| 11 | *(reserved)* |  |  |  |  |  |  |
| 12 | *(reserved)* |  |  |  |  |  |  |
| 13 | Push notifications (APNs/FCM) |  | ✅ | ✅ | ✅ | ✅ | ✅ |
| 14 | Data filter pipeline (Identity) | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| 15 | Data filter: ZstdCompress | — | — | Опц. | Опц. | Опц. | Опц. |
| 16 | Data filter: LZ4Compress | — | — | Опц. | Опц. | Опц. | Опц. |
| 17 | Data filter: Padding (TLS/random) | — | — | Опц. | Опц. | Опц. | Опц. |
| 18 | Data filter: Obfuscated padding | — | — | — | Опц. | Опц. | Опц. |
| 19..127 | Reserved (будущие расширения) |  |  |  |  |  |  |

Примечание: все транспорты (QUIC, TCP/TLS, WS, h2, LP), Raw PK аутентификация,
весь криптостек (BLAKE3, XChaCha20-Poly1305, Ed25519, X25519, **Double Ratchet**),
relay proxy (DataStream-level fan-out, §3.4), store-and-forward (offline delivery,
§3.5), mailbox protocol (§3.5), framing, conversation log, membership chain,
подписи control plane — **mandatory**, не имеют caps-битов. См. §14.1.

Feature bitmap **строго монотонен**: биты добавляются, никогда не переиспользуются.

### 13.4 Protocol versioning

```
v1.0 (M0):      QUIC + TCP + WS + h2 + LP, Raw PK auth, Double Ratchet pairwise E2E,
                relay proxy, store-and-forward, mailbox protocol, basic caps, ALPN sim-im/1
v1.1 (M1):      + DPI evasion, CDN-masquerade, push notifications
v1.2 (M2):      + Conferencing, DataStream API
v1.3 (M3):      + Sender keys (group E2E, pre-MLS)
v1.4 (M4):      + Mainline DHT, mDNS, PEX, SFU
v1.5 (M5):      + MLS group E2E (replaces Sender keys)
```

- **Major version** — при breaking change (ломка wire format, крипто-алгоритмов, удаление
  обязательной фичи). Клиенты разных major не соединяются. Для миграции — bridging-период
  (сервер поддерживает обе major версии одновременно, N-период).
- **Minor version** — additive only. Клиенты соединяются, используют `min(our, their)` минор.
- **wire_format_version** — эволюционирует независимо от protocol_version. Обычно bump при
  несовместимом изменении pack-io схемы кадра. Старая и новая схема сосуществуют через
  caps-negotiated выбор.

### 13.5 Reject-not-repair для неизвестного

Любой неизвестный тип кадра (frame type > 0x06, не совпадающий с caps) → Error frame (0xFF)
с:

```
error_frame {
  type: 0xFF,
  error_code: u8 = 0x07,           // framing error
  rejected_frame_type: u8,          // какой тип кадра был отвергнут
  rejected_caps_bit: u16,           // если тип соответствует биту caps — какой бит
  reason: [u8; ..255],              // human-readable, для логирования
  can_retry: bool,                  // true = reconnect возможен
}
```

Отправитель, получив Error 0xFF:
1. Если `rejected_caps_bit != 0` — удаляет этот бит из своего предложения
2. Повторяет отправку без отвергнутого типа
3. Если повтор снова Error — закрывает сессию (permanent incompatibility)

Важно: Error 0xFF не подписывается (он может быть отправлен до завершения
crypto handshake). Для аутентифицированных сессий Error 0xFF подписывается
как обычный frame.

### 13.6 Старение (feature deprecation)

Цикл: **N = 2 major версии** (константа протокола).

1. **Phase-out (vX.0):** бит сбрасывается (удаляется из impl), но wire compat через
   caps не даёт новым клиентам соединяться со старыми по этой фиче.
2. **Deprecation window (vX.0 … vX+N.0):** старые клиенты ещё могут предлагать фичу,
   новые игнорируют. Начинается миграция.
3. **Removal (vX+N.0+):** бит удаляется из определения, код и тесты убираются.
   Попытка соединения с клиентом, предлагающим старый бит, отклоняется (unknown bit =
   ignore), сессия работает без фичи.

Пример: Sender keys (bit 12) устаревают при вводе MLS (bit 8) в v1.5.
- v1.5: оба бита активны, новые клиенты предпочитают MLS
- v1.6: bit 12 сброшен, старые клиенты sender-keys ещё соединяются (но MLS-only)
- v1.7: bit 12 удалён, sender-keys код убран

---

# III. E2E Security (cont.)

## 14. Обработка ошибок и безопасность управления (Error Handling & Control Plane)

> **Детальная спецификация:** SIM-0001 §4 (ErrorFrame, NackFrame, ErrorAction).

### 14.1 Принципы

1. **Mandatory set не negotiable:** весь базовый функционал — все транспорты (QUIC, TCP/TLS, WS,
   h2, LP), Raw PK (RFC 7250), криптостек (BLAKE3, XChaCha20-Poly1305, Ed25519, X25519,
   **Double Ratchet с BLAKE3 XOF ratchet для pairwise forward secrecy**), framing
   (pack-io), conversation log, cursor/seq, membership chain, device-list, invite protocol,
   **relay proxy (DataStream-level fan-out, §3.4)**, **store-and-forward (offline delivery, §3.5)**,
   **mailbox protocol (§3.5)**, подписи control plane — обязателен. Он не имеет caps-битов.
   Error на mandatory функционал = protocol violation → disconnect + ban.

   Double Ratchet обязателен к реализации, но не обязан использоваться для всего трафика:
   pairwise сообщения используют DR; файловые передачи могут использовать одноразовый AEAD-ключ
   (single-use key, без ratchet); групповые сообщения — sender keys (отдельный механизм).

2. **Caps только для опционального:** биты возможностей (§13.3) описывают только будущие или
   опциональные расширения (DPI evasion, DHT, SFU, push, MLS).
   Отказ от опционального бита — легитимен, не является protocol violation.
3. **Контрольные сообщения подписываются:** все сообщения верхнего (control) слоя несут Ed25519
   подпись автора. Relay-нода, mailbox, или MITM-прокси не могут подделать control plane —
   не имеют Ed25519 secret key автора. Подпись верифицируется получателем по Ed25519 pubkey из
   device-list или NodeId.
4. **Ошибка не эскалирует:** Error frame не порождает Error frame в ответ. Error на Error =
   protocol violation. Цепные реакции запрещены.
5. **Pre-filter перед криптографией:** минимальная валидация (длина, magic, тип) выполняется
   до любой AEAD-верификации и dispatch'а в приложение. Защита от CPU-exhaustion через
   мусорные frame.

### 14.2 Два уровня ошибок

#### 14.2.1 Transport-level Error (unsigned)

Используется до установки control plane (pre-handshake) и для фатальных транспортных сбоев.
Передаётся как frame type 0xFF. **Не подписывается.**

**Допустимые сценарии:**
- Protocol version mismatch (клиент и сервер на разных major)
- Auth failed (NodeId mismatch после TLS Raw PK)
- Bad frame (malformed, pack-io decode error)
- Rate limited (превышение лимита запросов)
- Resource exhausted (storage full, memory)

**Ограничения:**
- После отправки transport-level Error соединение закрывается
- Ответ не больше запроса (anti-amplification)
- Error на Error = protocol violation (disconnect)

#### 14.2.2 Control-plane Error (signed)

Используется после установки control channel (post-handshake), когда доступны ключи подписи.
Передаётся как `FramePayload::Error`. **Подписывается Ed25519 автора.**

Дополнение 2024-11: добавлено поле `action: ErrorAction`, указывающее получателю,
что делать с соединением, и `error_context` для диагностики. Код `ChainIntegrity`
сигнализирует о битой hash chain.

```rust
pub enum ErrorAction {
    Continue,         // логировать и продолжить (single-frame error, сессия жива)
    DropFrame,        // дропнуть фрейм, соединение оставить
    ResetConnection,  // закрыть соединение (peer может переподключиться)
}

pub struct ErrorFrame {
    pub error_code: ErrorCode,
    pub action: ErrorAction,                  // что делать получателю (§14.2.3)
    pub rejected_frame_type: Option<u8>,     // какой frame type вызвал ошибку
    pub rejected_caps_bit: Option<u16>,      // какой caps бит отвергнут
    pub retry_allowed: bool,                 // можно ли reconnect
    pub ban_seconds: u32,                    // рекомендуемый ban (0 = не указан)
    pub error_context: Option<String>,       // human-readable диагностика (≤256 байт)
    pub signature: [u8; 64],                 // Ed25519 подпись автора
}

pub enum ErrorCode {
    // Transport-level → ResetConnection
    ProtocolVersionMismatch = 0x01,
    AuthenticationFailed = 0x02,
    BadFrame = 0x04,
    InternalError = 0x06,
    Fatal = 0xFF,
    // Control-plane
    CapsViolation = 0x03,
    RateLimited = 0x05,
    ResourceExhausted = 0x07,
    UnknownConversation = 0x08,
    InvalidSeq = 0x09,
    UnknownDevice = 0x0A,
    DuplicateEvent = 0x0B,
    PayloadTooLarge = 0x0C,
    FilterOrderRejected = 0x0D,
    FilterUnavailable = 0x0E,
    FilterError = 0x0F,
    ChainIntegrity = 0x10,         // hash chain prev_hash mismatch
}
```

**Верификация получателем:**
1. Проверить `signature` по Ed25519 pubkey автора (из `Frame.header.sender` или device-list)
2. Проверить timestamp сообщения (±5 мин от local time, защита от replay)
3. Если `rejected_caps_bit` указан — проверить статус:
   - Бит НЕ объявлен в handshake → легитимный отказ от опциональной фичи
   - Бит объявлен в handshake + caps + Error → protocol violation (disconnect)
   - `None` (mandatory feature) → protocol violation (disconnect)
4. Если подпись неверна — Error игнорируется, логируется как подозрительное поведение

### 14.3 Подписи на control plane

Все критически важные сообщения верхнего слоя несут Ed25519 подпись, независимую от TLS-канала:

```rust
pub struct SignedMessage {
    pub msg_type: u8,              // тип сообщения
    pub payload: Vec<u8>,          // сериализованное содержимое
    pub signer: NodeId,            // NodeId автора
    pub signature: [u8; 64],       // Ed25519(payload || msg_type || signer || timestamp_ms)
    pub timestamp_ms: u64,         // для replay-защиты (окно ±5 мин)
}
```

**Какие сообщения подписываются:**

| Сообщение | M0 | Кем подписано | Защита от |
|---|---|---|---|
| MemberEvent (join/leave/kick) | ✅ | Устройством-участником | Relay не добавит участника |
| DeviceList | ✅ | MSK (master key) | Relay не подменит ключи устройства |
| KeyPackage (sender keys) | M3+ | Устройством-отправителем | Relay не выдаст ключи не-участнику |
| InvitePayload | ✅ | Приглашающим + E2E шифрование | Mailbox не прочитает/подменит |
| CapsFrame (post-handshake) | ✅ | NodeId автора | Relay не навяжет downgrade |
| ErrorFrame (post-handshake) | ✅ | NodeId автора | Relay не подделает ошибку |
| PushRegistration | M1+ | Устройством | Full node не зарегистрирует чужой токен |

**Проверка на клиенте:**
- Подпись верифицируется по Ed25519 pubkey из device-list (или NodeId → BLAKE3^{-1}(pubkey) mapping)
- Timestamp сверяется с local time (tolerance ±5 мин для clock skew)
- Replay: SignedMessage с одинаковыми (signer, msg_type, timestamp_ms, payload) в пределах окна игнорируются

### 14.4 DoS-защита

#### 14.4.1 Pre-filter для входящих frame

До dispatch'а в приложение:

```
1. Длина ≥ min_frame_size, ≤ MAX_FRAME_SIZE (16 MiB)
2. Frame type — известный (0x01..0x06, 0xFF) или допустимый по caps
3. FrameHeader.version == WIRE_VERSION
4. NodeId известен (входит в список peers текущей сессии)
5. [E2E установлен] → AEAD verify
6. Dispatch в handler
```

Шаги 1–4 — O(1), без криптографии. Мусорный трафик отсекается до AEAD-верификации,
предотвращая CPU-exhaustion.

#### 14.4.2 Rate limiting

| Событие | Лимит | Действие |
|---|---|---|
| Frame/s (любые) | 1000/с на соединение | Error(RateLimited), затем disconnect |
| Ошибок подряд | 10/мин | Error(RateLimited), ban 60 с |
| Reconnect (один peer) | 5/10с | Silent drop |
| Event payload | ≤ 16 MiB | Error(PayloadTooLarge) |

#### 14.4.3 Circuit breaker

Каждое соединение держит `ErrorStats`:

```rust
pub struct ErrorStats {
    pub protocol_violations: u32,
    pub application_errors: u32,
    pub consecutive_errors: u32,           // подряд без успешного frame
    pub last_error_at: Instant,
    pub banned_until: Option<Instant>,
}
```

При превышении лимитов:
1. Отправляется `ErrorFrame(RateLimited, ban_seconds=60)`
2. Соединение переводится в состояние `Banned` (send/recv возвращают `TransportError::Banned`)
3. После ban timer — соединение может быть переустановлено

### 14.5 Error handling: изменения в коде

```rust
// sim-core/src/frame/mod.rs — добавить Error variant в FramePayload
// (приведены только variants, relevant к error handling; полный список — sim-core/src/frame/mod.rs)
pub enum FramePayload {
    Handshake(HandshakeFrame),      // 0x01
    Event { body, request_receipt }, // 0x02
    Ack(SeqNum),                    // 0x03
    Caps(CapsFrame),                // 0x04
    Ping(u64),                      // 0x05
    Mailbox(MailboxFrame),          // 0x06
    RelayRequest(RelayRequestFrame),// 0x07
    RelayResponse(RelayResponseFrame),// 0x08
    StoreRequest(StoreRequestFrame),// 0x09
    StoreResponse(StoreResponseFrame),// 0x0A
    Pong(u64),                      // 0x0B
    RelayMigrationOffer(RelayMigrationOffer),           // 0x0C
    RelayMigrationResponse(RelayMigrationResponse),     // 0x0D
    RelayFanOut(RelayFanOutMessage),                    // 0x0E
    RealtimeSignal(RealtimeSignal),                     // 0x0F
    RelayMigrationComplete(RelayMigrationComplete),     // 0x10
    PexContainer(Vec<u8>),                              // 0x11
    SyncRequest(SyncRequestFrame),                      // 0x12
    SyncResponse(SyncResponseFrame),                    // 0x13
    PeerDiscoveryRequest(PeerDiscoveryRequestFrame),    // 0x14
    PeerDiscoveryResponse(PeerDiscoveryResponseFrame),  // 0x15
    Nack(NackFrame),                                    // 0x16  ← added 2024-11
    Error(ErrorFrame),                                  // 0xFF
}

// sim-transport/src/transport.rs — расширить TransportError
pub enum TransportError {
    ConnectionRefused(String),
    Timeout,
    Io(#[from] std::io::Error),
    Tls(String),
    Protocol(String),
    Closed,
    Banned(u32),                // ban seconds remaining
    RemoteError(ErrorFrame),    // error received from peer
}

// sim-core/src/types/mod.rs — добавить SignedMessage
pub struct SignedMessage {
    pub msg_type: u8,
    pub payload: Vec<u8>,
    pub signer: NodeId,
    pub signature: [u8; 64],
    pub timestamp_ms: u64,
}

// sim-core/src/types/mod.rs — добавить ErrorFrame, ErrorCode, ErrorStats
pub struct ErrorFrame {
    pub error_code: ErrorCode,
    pub rejected_frame_type: Option<u8>,
    pub rejected_caps_bit: Option<u16>,
    pub retry_allowed: bool,
    pub ban_seconds: u32,
    pub signature: [u8; 64],
}

pub enum ErrorCode { /* как в §14.2.2 */ }

pub struct ErrorStats {
    pub protocol_violations: u32,
    pub application_errors: u32,
    pub consecutive_errors: u32,
    pub last_error_at: Instant,
    pub banned_until: Option<Instant>,
}
```

### 14.6 Защита от атак внутри протокола (adversarial node)

Данный раздел описывает контрмеры против **легитимных, но вредоносных узлов** — когда злоумышленник использует корректную реализацию протокола (валидные подписи, правильные фреймы),
но с целью атаки: resource exhaustion, metadata leak, traffic analysis, amplification.

Уровни защиты применяются каскадно: каждый слой фильтрует свой класс атак до того,
как запрос дойдёт до приложения.

##### 14.5.1 Модель противника (adversarial node)

```
[Атакующий]                  [Цель]
    │                            │
    │── корректный TLS 1.3 ─────►│
    │── валидный CapsFrame ─────►│  ← криптографически честно
    │── RelayRequest (1M req/s)─►│  ← но поведенчески вредоносно
    │── StoreRequest (10⁵ blobs)►│
    │───────────────────────────►│
```

**Возможности противника:**
- Открывает произвольное число соединений (в пределах лимитов ниже)
- Шлёт любые frame types в любом порядке
- Шлёт ровно то, что разрешает протокол (никаких malformed-фреймов)
- Не нарушает TLS, Raw PK, Ed25519 подписи
- Может иметь несколько NodeId (multi-identity)
- Может координировать атаку с множества IP (распределённая)

**Ограничения противника:**
- Не может подделать подпись чужого NodeId (Ed25519)
- Не может расшифровать E2E-контент без conv_key
- Не может засинкаться за чужой peer_id (SyncRequest авторизован по соединению)

##### 14.5.2 Контрмеры по слоям

**L1: Transport — pre-handshake защита**

До установления control plane никакой аутентификации нет (кроме TLS). Защита — только
структурная, O(1), без криптографии.

| Атака | Контрмера | Реализация |
|---|---|---|
| **SYN flood** (TCP) | Только QUIC (iroh управляет accept, connection migration). TCP fallback с синхронизированным cookie | IrohTransport |
| **Amplification (pre-handshake)** | `len(response) ≤ len(request) × 2` до установки сессии. После handshake — лимиты из caps | `send_frame()` с pre-filter |
| **Connection flood** | Per-IP rate-limit: 5 conn/s, ban 60s. Circuit breaker при N violations | `SessionListener::accept()` |
| **Replay handshake** | TLS 1.3 невосприимчив (session ticket + nonce). Урок Shadowsocks §12.7 | rustls built-in |

До обмена caps ни один байт не диспатчится в вышележащие слои.

**L2: Caps — признание ограничений**

Intersection semantics означает, что peer может *притвориться* древним клиентом
(feature_bitmap = 0). Это легитимно и не считается атакой. Единственная защита:

- **Mandatory features** (TLS 1.3, Raw PK, framing, relay, store-and-forward, all transports) —
  не имеют caps-битов (§14.1). Если peer их не поддерживает на уровне wire — разрыв соединения.
- После handshake CapsFrame подписывается Ed25519 (§14.3): peer не может менять caps
  посередине сессии.

**L3: Relay — авторизация и лимиты**

| Атака | Контрмера | Порог |
|---|---|---|
| **Session-flood** (10³ `RelayRequest/с`) | Глобальный лимит активных relay-сессий + per-peer лимит | 200 глобально, 10 per peer |
| **Bandwidth exhaustion** | `max_bandwidth_per_peer` из ResourceLimits + sliding window за последние 60s | По классу узла (Thin=0, Desktop=1MB/s, Full=10MB/s) |
| **Storage fill** | `max_storage_per_peer` + глобальная квота `max_total_bytes` + **min blob size** (≥ 64 байт) | По классу узла |
| **RelayRequest replay** | `nonce` + **anti-replay Bloom filter** (хранить nonce 60s, сброс по эпохе) | 2²⁰ entries, 0.1% FP |
| **Mailbox poisoning** | StoreRequest подписывается Ed25519 peer_id. Storage-нода проверяет подпись перед приёмкой | §14.3 |

```rust
// L3: структура защиты релея (расширение RelayAuthorizer)
pub struct RelayDefense {
    /// Активные сессии (глобальный счётчик)
    active_sessions: AtomicU32,
    /// Per-peer nonce filter (Bloom)
    nonce_filter: BloomFilter<u64>,
    /// Per-peer byte counter с sliding window (60s)
    bandwidth_tracker: SlidingWindowCounter,
    /// Активные сессии per-peer
    peer_sessions: HashMap<NodeId, u32>,
}
```

**L4: Storage & Sync — защита от утечки и исчерпания**

| Атака | Контрмера |
|---|---|
| **Sync oracle (metadata leak)** | `SyncRequest.peer_id` должен совпадать с аутентифицированным NodeId соединения. Storage-нода НЕ отвечает на sync за чужой peer_id. Даже `has_more` не утекает |
| **Sync amplification** | SyncResponse ограничен 100 blob'ами за раз. Поле `has_more: bool` для пагинации |
| **Blob enumeration** | Невозможно: blob_hash = BLAKE3(encrypted_payload). Атакующий не может предвычислить blob_hash без payload |
| **Storage pollution (мелкие blob'ы)** | Минимальный размер хранимого blob'а: 64 байта. `max_blobs_per_peer` (10000) |
| **Bulk retrieval** | Retrieve per second: макс 50 blob'ов / 10s на peer |
| **Expired storage reclamation DoS** | `remove_expired()` не сканирует всю таблицу — использует TTL-индекс (B-tree по `expires_at`) |

**L5: Conversation & Events — защита от спама и pollution**

| Атака | Контрмера | Порог |
|---|---|---|
| **Event flood** | Rate-limit per-member: 10 event/с. Owner может задать per-conversation лимит | 10/с, ban 60с |
| **Member pollution** | Device-list подписан MSK (§4.1). Join без подписи MSK → reject | N/A (криптографический) |
| **Fake receipt loop** | Receipt не порождает receipt. Идемпотентность по `(orig_event_id, status)` | Protocol invariant |
| **Event replay** | Идемпотентность по `event_id` = BLAKE3(conv_id, seq), window-based dedup (§2.9) | Protocol invariant |
| **Oversized payload** | Max event payload: 16 MiB (§14.4.2) | Error(PayloadTooLarge) |

**L6: Traffic analysis — mitigation на уровне протокола**

Релей/mailbox видит факт sender→receiver, размеры пакетов, timing.
Полное устранение — onion-routing (M4+). M0–M1 mitigations:

| Техника | Эффект | Оверхед |
|---|---|---|
| **Ping obfuscation** — random padding (32–512 байт) + jitter (100–3000 ms) | DPI не детектит fingerprint | +1–5% bandwidth |
| **Cover traffic** — периодические фиктивные сообщения (пустые Ping) | Противник не отличает активность от idle | +10% baseline |
| **Constant-time mailbox poll** — регулярные sync-запросы (каждые 30s) | Нет correlation offline→sync burst | +1 запрос/30s |
| **Batch delivery** — storage-нода отдаёт blob'ы пачками (не по одному) | Нет утечки "важное сообщение→немедленное извлечение" | +latency до 5s |

##### 14.5.3 Circuit breaker (общий для всех слоёв)

Каждое соединение и каждый узел имеют автомат состояний:

```
Normal ──(N violations за T)──► Degraded ──(ещё N)──► Banned
   │                               │                     │
   └──(таймаут без violations)─────┘                     │
                    └──(ban_seconds истекли)─────────────┘
```

```rust
/// Состояние защиты для одного соединения.
pub struct ConnectionGuard {
    /// Счётчик последовательных ошибок/нарушений.
    consecutive_errors: u32,
    /// Метка времени последней ошибки.
    last_error_at: Instant,
    /// До скольки секунд забанено.
    banned_until: Option<Instant>,
    /// Per-frame-type rate counters.
    frame_counters: HashMap<u8, SlidingWindowCounter>,
}

impl ConnectionGuard {
    /// Проверить, можно ли принять frame данного типа.
    pub fn check_frame(&mut self, frame_type: u8) -> Result<(), TransportError> {
        // 1. Проверить ban
        if let Some(until) = self.banned_until {
            if Instant::now() < until {
                return Err(TransportError::Banned(
                    until.duration_since(Instant::now()).as_secs() as u32
                ));
            }
            self.banned_until = None;
            self.consecutive_errors = 0;
        }

        // 2. Per-frame-type rate limit
        let counter = self.frame_counters.entry(frame_type).or_default();
        if counter.rate_exceeded() {
            self.consecutive_errors += 1;
            if self.consecutive_errors >= MAX_ERRORS_BEFORE_BAN {
                self.banned_until = Some(Instant::now() + Duration::from_secs(60));
            }
            return Err(TransportError::Protocol("rate limit exceeded".into()));
        }

        counter.record();
        Ok(())
    }
}
```

##### 14.5.4 Per-frame session permissions

После установления сессии каждая сторона знает, какие frame types peer имеет право
использовать. Атакующий, открывший соединение как Alice, не может слать
`RelayRequest` от имени Alice, если сессия не авторизована на relay.

```rust
/// Карта разрешённых frame types для данной сессии.
/// Формируется после caps exchange + relay auth.
pub struct SessionPermissions {
    /// Frame types, разрешённые без дополнительной авторизации.
    pub always_allowed: Vec<u8>,          // Event, Ack, Ping, Pong, Caps
    /// Frame types, требующие авторизованного relay.
    pub relay_only: Vec<u8>,              // RelayRequest, RelayResponse
    /// Frame types, требующие авторизованного storage.
    pub storage_only: Vec<u8>,            // StoreRequest, SyncRequest
    /// Можно ли делать sync за чужой peer_id.
    pub cross_peer_sync: bool,            // false всегда
}
```

`SessionPermissions` проверяется перед dispatch'ом каждого входящего frame:

```rust
// В session.rs dispatch
pub async fn dispatch_frame(&mut self, conn: &Connection, frame: &Frame) {
    let frame_type = match &frame.payload {
        FramePayload::Event(_) => 0x02,
        FramePayload::RelayRequest(_) => 0x07,
        // ...
    };

    if !self.permissions.is_allowed(conn, frame_type) {
        send_error(conn, ErrorCode::CapsViolation, "frame type not permitted for this session");
        return;
    }

    self.handle_frame(conn, frame).await;
}
```

##### 14.5.5 Rate-limit таблица (сводная)

| Событие | Per-connection | Per-peer | Per-NodeId | Действие при превышении |
|---|---|---|---|---|
| Любой frame | 1000/с | 5000/с | — | Error(RateLimited), затем disconnect |
| RelayRequest | 10/с | 50/с | 200/с | Error(ResourceExhausted) |
| StoreRequest | 100/с | 500/с | — | Error(ResourceExhausted) |
| SyncRequest | 50/с | 200/с | — | Error(RateLimited) |
| Ошибок подряд | 10/мин | — | — | Ban 60s |
| Reconnect | — | 5/10с | 20/мин | Silent drop |
| Event payload | ≤ 16 MiB | — | — | Error(PayloadTooLarge) |
| Event count | 10/с | — | 50/с | Ban 60s |

Все лимиты конфигурируются per-node. Default — консервативный (desktop profile).

##### 14.5.6 Изменения в структурах данных (M1+)

```rust
// Добавить в SessionManager:
pub session_permissions: SessionPermissions,
pub connection_guard: ConnectionGuard,

// Добавить в RelayAuthorizer:
pub relay_defense: RelayDefense,

// Добавить в StorageManager:
pub min_blob_size: u32,              // 64
pub max_blobs_per_peer: u32,         // 10_000
pub max_sync_blobs_per_response: u32,// 100
pub ttl_index: BTreeMap<u64, Vec<BlobHash>>,  // expires_at → blob_hashes

// Добавить в IoStream/Connection:
pub guard: ConnectionGuard,
```

---

# IV. Groups & Conferencing

## 15. Потоковые данные (DataStream)

> **Детальная спецификация:** SIM-0001 §3.1 (FramePayload::DataStream).

*Ключевой примитив транспорта. Не привязан к медиа — используется для VoIP, screen share, file streaming, relay, SFU.*

VoIP/медиа-кодеки — надстройка в GUI-клиенте. Транспорт предоставляет универсальный механизм: открыть поток, передавать данные, закрыть. Безопасность, маршрутизация, мультиплексирование — встроены.

### 15.1 Примитив: DataStream

```rust
/// Дескриптор потока данных, создаваемый через Transport API.
pub struct DataStream {
    pub stream_id: u64,                // уникальный ID в рамках сессии
    pub conv_id: ConversationId,       // какой разговор/комната
    pub kind: StreamKind,              // тип: audio, video, file, screen, custom
    pub mode: StreamMode,              // direct | proxy | mesh_sub
    pub peers: Vec<NodeId>,            // получатели (для proxy — один получатель — relay)
    pub direction: StreamDirection,    // uni | bi
    pub encryption: StreamEncryption,  // tls_only | e2e | both
}
```

### 15.2 Режимы потоковой передачи

| Режим | Топология | Кол-во соединений | Задержка | Use-case |
|---|---|---|---|---|
| **P2P Direct** | A ⟷ B (QUIC unidirectional stream) | 1 на peer | min | 1:1 звонок, file xfer |
| **Relay Proxy** | A → Relay → B,C,D | 1 up + (N-1) down | +1 hop | N>2, asym upstream |
| **Mesh** | A↔B, A↔C, B↔C | N×(N-1)/2 | min | N≤4, real-time |
| **Gossip** (iroh-gossip) | Plumtree mesh, flood | log(N) per node | +~200ms | Screen share, non-realtime |

**Алгоритм выбора (автоматический, per-stream):**
```
if peers.len() == 1:
    mode = P2P Direct           # 1:1 — всегда direct
elif peers.len() <= 4:
    mode = Mesh                 # малая группа — mesh (min задержка)
elif any(peer.caps.has_proxy):
    mode = Proxy Relay          # есть прокси-нода — relay
else:
    mode = P2P Direct           # fallback — direct к каждому (N-1 соединений)
    if peers.len() > 8:
        WARN: "mesh limit exceeded, performance may degrade"
```

Режим может быть переопределён принудительно через caps (например, администратор форсирует relay для скрытия IP).

### 15.3 Схема P2P Direct

```
[Алиса]                              [Боб]
   │── conv_event:stream_open─────────►│
   │   { kind: audio, direction: bi }  │
   │◄── conv_event:stream_accept───────│
   │                                   │
   │════ open QUIC bidirectional stream════►│
   │   DataStream[encrypted frames]     │
   │◄═══════════════════════════════════│
   │                                   │
   │── conv_event:stream_close────────►│
```

Каждый поток — отдельный QUIC stream (noq::SendStream/RecvStream). Мультиплексирование встроено в QUIC.

### 15.4 Схема Relay Proxy

```
[Алиса]       [Relay Node]        [Боб]      [Чарли]
   │               │                  │          │
   │─conv_event:──►│                  │          │
   │ stream_open   │                  │          │
   │ (peers: B,C)  │                  │          │
   │               │─conv_event:─────►│          │
   │               │ stream.subscribe │          │
   │               │────────────────────────────►│
   │               │  stream.subscribe           │
   │══════════════►│                  │          │
   │ DataStream[E] │═════════════════►│          │
   │               │════════════════════════════►│
   │               │  fan-out (selective fwd)    │
```

**Выбор relay-ноды:**
1. Участники голосуют (`caps.relay_capable: true`)
2. Выбирается узел с минимальной `median(latency to all participants)`
3. Если ни у кого нет возможности быть relay — mesh fallback

Relay-нода видит только зашифрованный payload (не может расшифровать). FEC (Forward Error Correction) — опционально, на уровне DataStream, не relay.

### 15.5 Схема Mesh

```
    A────B
    │\  /│
    │ ✗  │
    │/  \│
    C────D
    4 участника, 6 stream'ов (N×(N-1)/2)
```

Каждый участник открывает (N-1) unidirectional QUIC streams к остальным. При N=4: 6 stream'ов. При N=8: 28 stream'ов. Практический предел mesh — 8 участников (ограничение QUIC connection per node).

### 15.6 Gossip-потоки (iroh-gossip / Plumtree)

Для не-real-time потоков (screen share, file streaming, large file broadcast):

- **iroh-gossip** уже встроен в iroh 1.4 (Plumtree protocol)
- Каждое сообщение рассылается через gossip mesh
- Задержка: +100–500 ms (зависит от размера mesh)
- Масштабирование: до 10⁴ узлов
- Безопасность: шифрование на уровне сообщения (не канала), E2E для участников разговора

**Выбор канала для потока:**
```
if stream.kind.is_realtime():
    if peers.len() <= 4:
        mode = Mesh
    elif relay_available:
        mode = Proxy Relay
    else:
        mode = P2P Direct  # fallback (N-1 соединений)
else:
    mode = Gossip  # screen share, file cast
```

### 15.7 Безопасность потоков

| Уровень | Шифрование | Ключ | Против кого |
|---|---|---|---|
| **L1: Transport** (TLS 1.3) | QUIC stream → AEAD (built-in rustls) | per-connection session key | Сетевой противник (MITM, перехват) |
| **L2: E2E** (опционально) | XChaCha20-Poly1305 | `stream_key = BLAKE3 XOF(conv_key, "stream" || stream_id)` | Relay-нода, DHT-наблюдатель |
| **L3: Per-packet** | Frame-level AEAD | ratchet per N packets | Forward secrecy для потоков |

- **L1** включён всегда (TLS 1.3 — обязателен)
- **L2** включён по умолчанию для 1:1; для relay и mesh — обязателен (relay не должен видеть содержимое)
- **L3** опционален (активируется для sensitive-потоков с FS-требованиями)

### 15.8 API в sim-transport

```rust
// sim-transport/src/datastream.rs

pub enum StreamMode {
    P2PDirect,
    ProxyRelay { relay_id: NodeId },
    Mesh,
    Gossip,
}

pub enum StreamEncryption {
    /// Только TLS 1.3 (QUIC stream)
    TransportOnly,
    /// TLS + E2E XChaCha20-Poly1305
    EndToEnd,
    /// TLS + E2E + per-packet ratchet
    MaxSecurity,
}

pub struct DataStreamConfig {
    pub conv_id: ConversationId,
    pub kind: StreamKind,
    pub mode: StreamMode,
    pub peers: Vec<NodeId>,
    pub encryption: StreamEncryption,
}

/// Открыть поток (канал данных) к одному или нескольким пирам.
/// Сериализованное conv_event:stream_open автоматически шлётся через EventLog.
pub fn open_stream(
    transport: &impl Transport,
    config: DataStreamConfig,
) -> Result<DataStreamHandle, TransportError>;

/// Подписаться на поток (получатель).
pub fn subscribe_stream(
    transport: &impl Transport,
    stream_id: u64,
) -> Result<DataStreamHandle, TransportError>;

pub struct DataStreamHandle {
    pub stream_id: u64,
    pub config: DataStreamConfig,
    pub tx: mpsc::Sender<Bytes>,
    pub rx: mpsc::Receiver<Bytes>,
}
```

---

## 16. Многопользовательские конференции (Multi-User Conferencing)

> **Детальная спецификация:** SIM-0006 §5 (Membership Chain), SIM-0005 (Group E2E).

### 16.1 Типы conversation

| Тип | Участников | Шифрование | Seq authority | Топология | M |
|-----|-----------|-----------|--------------|-----------|---|
| 1:1 | 2 | Double Ratchet | Owner | P2P Direct | M0 |
| Small Group | 3–50 | Sender-keys | Owner (creator) | Direct QUIC | M2 |
| Large Group | 51–1000 | Sender-keys→TreeKEM | Owner→failover | Relay mesh | M3 |
| Broadcast | ∞ (ro) | Sender-keys (admin→) | Admin roster | Relay fan-out | M3 |

Small Group — основная модель конференций (Owner = creator). Large Group требует MLS TreeKEM (O(N²) sender-keys).

### 16.2 Membership lifecycle

**Роли:** `Owner` (полный контроль, не kickable), `Admin` (управление участниками, модерация), `Member` (чтение/запись), `Observer` (только чтение). Permissions маппятся на роли (Owner=всё, Admin=кроме Owner действий, Member=write+datastream, Observer=ничего).

**Invite:** member event от Admin/Owner. Получатель верифицирует подпись, расшифровывает conv_key через pairwise DR (или TLS Exporter если DR нет). Offline — InvitePayload в mailbox с encrypted conv_key. TTL 7 дней.

**Leave/Kick/Ban:** Leave→self-remove. Kick→member event `Op::Remove(target)` + обязательная ротация sender-keys (re-key O(N²) pairwise msgs → митигация: batched re-key). Ban→NodeId в ban list, unban через new event. 

**Redaction (GDPR):** `{redacted: true, redacted_by, timestamp_ms}`, payload→BLAKE3(original). Решение §8 #10.

### 16.3 Sender-keys (M2)

Каждый участник имеет свой sender-key ratchet (BLAKE3 XOF-based: chain_key→msg_key→XChaCha20-Poly1305). При join новый участник получает sender-keys всех через pairwise DR (O(N)). Periodic refresh каждые 1000 msgs/sender. Post-kick → полный re-key. Offline → через mailbox.

Переход на MLS TreeKEM (M3+): при >50 участников ИЛИ частоте kick >1/мин.

### 16.4 Fan-out архитектура

3 уровня: **(1)** Direct (N≤50, owner→QUIC к каждому full node, BW×O(N)). **(2)** Relay mesh (50<N≤1000, owner→M relays→участникам, BW×O(M), M<<N). Owner подписывает `RelayFanOutMessage{conv_id, encrypted_frame, sender, seq, signature}`; relay проверяет подпись+seq, рассылает opaque ciphertext. Выбор relay: жадное XOR-distance распределение с балансировкой. **(3)** Gossip (M4+, деградация, flood через PEX + Bloom dedup).

BW economics: Direct N=50 1KB/ev → 50KB; Mesh N=50 M=5 → 5KB owner / 10KB relay; Mesh N=1000 M=50 10ev/s → 500KB/s owner / 200KB/s relay.

### 16.5 Owner failover (M2)

**Детекция:** 3× Ping timeout (5s) или seq stall >30s при pending. **Фазы:** (1) health check→owner мёртв; (2) выбор: successor list (creator-defined) > quorum (⌈2N/3⌉ admins, argmin BLAKE3); (3) конфирмация≥⌈2N/3⌉ подписей; (4) re-key; (5) seq recovery (max_seen_seq+1, пропуски skip). Ограничения: без кворума→read-only; 2 участника+mертвый Owner→read-only; последнее средство→fork conversation.

### 16.6 Transcript consistency (M2+)

`ConversationRoot{conv_id, last_seq, merkle_root, owner_signature, member_signatures}` публикуется каждые 100 seq. Участник сверяет Merkle root с локальным log; совпало→подписывает, не совпало→InconsistencyAlert. Owner собирает ≥2/3 подписей→ratified root. При relay mesh (Level 2) owner шлёт один ciphertext на relay→все получают одинаковый (защита от equivocation).

### 16.7 DataStream API

Потоки Audio/Video/ScreenShare/FileTransfer, управляемые StreamControlEvent (Open/Close/Subscribe/Unsubscribe). Топология: P2P Direct (1:1, file), Mesh (2–4), Gossip (screen share), RelayProxy (5+). Stream key: `BLAKE3 XOF(conv_key, "sim-im v1 datastream" || stream_id || epoch)`, без ratchet (XChaCha20-Poly1305, unique nonce). DoS: 1 open/10s, 3 concurrent, 2 MB/s, 24h max.

### 16.8 Presence/typing

Отдельный не-durable канал `RealtimeSignal::{Typing, Presence, ReadReceipt}`. Rate: typing 1/5s, presence 1/min, read batch. Privacy: typing indicator per-conversation toggle.

### 16.9 Anti-abuse

**Entry control:** relay authorizer (M0), invite-only (M0), rate-limit join (M2), ban list (M2). **Content moderation:** report-based — `Op::ReportAbuse` с evidence, ≥2 Admin'ов подтверждают→Kick+re-key+redaction. **Spam:** manual contact exchange, relay blocklist, rate-limits, Bloom anti-replay.

### 16.10 Roadmap

| Компонент | M0 | M2 | M3+ |
|-----------|----|----|-----|
| 1:1 | ✅ | ✅ | ✅ |
| Small Group (3–50) | — | ✅ | ✅ |
| Large Group (51–1000) | — | — | ✅ |
| Sender-keys→MLS | — | ✅ | ✅ |
| Owner failover | — | ✅ | ✅ |
| Transcript consistency | — | ✅ | ✅ |
| Relay mesh fan-out | — | ✅ | ✅ |
| DataStream API | — | — | core+proxy |
| Presence/typing | — | ✅ | ✅ |
| Content moderation | — | ✅ | ✅ |

---

# VI. Клиенты

> Базовая поставка sim-im включает три клиента под разные сценарии.
> Полные спецификации и планы реализации — в отдельных документах.

| Клиент | Назначение | Документ |
|---|---|---|
| **sim-tui-client** | Интерактивный TUI-клиент (ratatui) для ежедневного использования | `research/clients/terminal-client.md` |
| **sim-relay** | Headless relay daemon для инфраструктурных node | `research/clients/relay-daemon.md` |
| **sim-gui-client** | Desktop GUI (GTK4/Iced) с медиа-звонками | `research/clients/gui-client.md` |

Все три клиента используют общие библиотечные крейты (`sim-core`, `sim-crypto`,
`sim-storage`, `sim-transport`, `sim-delivery`, `sim-discovery`) и различаются только
UI-слоем и набором подключаемых фич.

Ожидания пользователя по GUI задаёт не «обычный мессенджер», а три эталона (Telegram / Element /
FluffyChat) — панель, метод исследования и статус: [`research/gui-ux-benchmarks.md`](gui-ux-benchmarks.md),
нормативная часть — §1.2 и §17.8.

---

# VII. Appendices (cont.)

## 17. Архитектура GUI-клиента

*GUI — отдельное приложение. Весь транспорт, криптография, storage и DataStream — в библиотечных крейтах. GUI использует их через публичный API.*

### 17.1 Иерархия компонентов

```
┌────────────────────────────────────────────────┐
│                   GUI App                       │
│  ┌──────────┐ ┌──────────┐ ┌────────────────┐  │
│  │ Contacts  │ │ Chats    │ │  Settings      │  │
│  │ UI        │ │ UI       │ │  UI            │  │
│  └────┬─────┘ └────┬─────┘ └───────┬────────┘  │
│       │            │                │            │
│  ┌────┴────────────┴────────────────┴────────┐  │
│  │          Media Pipeline                    │  │
│  │  ┌────────┐ ┌──────────┐ ┌─────────────┐  │  │
│  │  │ Opus   │ │ Jitter   │ │ AV1 decoder │  │  │
│  │  │ codec  │ │ buffer   │ │ (M3+)       │  │  │
│  │  └───┬────┘ └────┬─────┘ └──────┬──────┘  │  │
│  │      └───────────┼──────────────┘          │  │
│  └──────────────────┼─────────────────────────┘  │
│                     │                            │
│  ┌──────────────────┴─────────────────────────┐  │
│  │      DataStream API (sim-transport)         │  │
│  ❘  open_stream / subscribe_stream / Handle    │  │
│  └──────────────────┬─────────────────────────┘  │
│                     │                            │
│  ┌──────────────────┴─────────────────────────┐  │
│  │      Core Library (sim-core, -crypto,       │  │
│  │      -storage, -transport, -delivery)        │  │
│  └─────────────────────────────────────────────┘  │
└────────────────────────────────────────────────────┘
```

**Принцип:** GUI не знает о транспорте. Media pipeline не знает о UI. Всё через DataStream API.

**Архитектурная проверка (2026-11):** DataStream API является достаточным транспортом
для медиа — отдельный `sim-media` crate не требуется. Недостающие компоненты (Opus codec,
jitter buffer, CPAL audio I/O) реализуются как клиент-локальный слой внутри
`sim-gui-client/src/media/` (см. architecture-client-requirements-audit.md gap #3).

### 17.2 Media Pipeline (VoIP Audio)

VoIP — целиком в GUI. sim-transport ничего не знает об Opus, jitter buffer или аудиоустройствах.

```rust
// GUI-клиент, НЕ sim-transport
pub struct AudioPipeline {
    codec: OpusCodec,
    jitter: JitterBuffer,
    stream: DataStreamHandle,  // из sim-transport, kind=StreamKind::Audio
}

impl AudioPipeline {
    /// Захват с микрофона → Opus encode → DataStream send
    pub async fn capture_and_send(mic: MicDevice) -> Result<()> {
        let frames = mic.read_frames(20_000).await?;  // 20ms
        let encoded = self.codec.encode(frames);
        self.stream.tx.send(encoded.into()).await?;
        Ok(())
    }

    /// DataStream recv → jitter buffer → Opus decode → speaker
    pub async fn recv_and_play(speaker: SpeakerDevice) -> Result<()> {
        while let Some(packet) = self.stream.rx.recv().await {
            let frame = self.jitter.push(packet);
            if let Some(decoded) = self.codec.decode(frame) {
                speaker.play(decoded).await?;
            }
        }
        Ok(())
    }
}
```

**Компоненты медиа-пайплайна (M3+, deferred):**

| Компонент | Функция | Crate | Зависимость |
|---|---|---|---|
| **Opus codec** | Encode/decode 20ms frames, 6–510 kbps | `opus` | libopus (C), sys crate |
| **Jitter buffer** | 60ms (VoIP) / 200ms (conf), packet loss concealment | собственный | Opus PLC |
| **AV1 decoder** | Screen share video (M3+) | `dav1d` / `libaom` | sys crate |
| **AGC/Noise** | Automatic gain, noise suppression | `webrtc-audio-processing` | sys crate (M3+) |
| **SFU** | Selective Forwarding Unit — relay нода для N>4 | собственный | DataStream API |
| **Echo cancellation** | Acoustic echo canceller | `speexdsp` или `webrtc` | sys crate |

### 17.3 Screen Share

Screen share — отдельный DataStream с `kind=StreamKind::Screen`. Transport — **Gossip mode** (Plumtree через iroh-gossip) для не-realtime рассылки.

```
[Ведущий screen share]
   │
   ├── DataStream[Screen] (Gossip mode)
   │   ├──► Peer A (plumtree mesh hop)
   │   ├──► Peer B (plumtree mesh hop)
   │   └──► Peer C, D, E...
   │
   └── conv_event:stream_open { kind: screen, mode: gossip }
```

**AV1 key-frame** раз в 2 секунды, intermediate frames — diff-only. Адаптивный битрейт по обратной связи (потерь пакетов).

### 17.4 SFU (Selective Forwarding Unit)

SFU — опциональный relay для аудио/видео в группах >4 участников.

```
[Peer A] ── upstream (1 DataStream) ──► [SFU] ── downstream ──► [Peer B]
[Peer B] ── upstream (1 DataStream) ──►       ── downstream ──► [Peer C]
[Peer C] ── upstream (1 DataStream) ──►       ── downstream ──► [Peer A]
```

- SFU **не транскодирует** (Selective Forwarding, не MCU)
- SFU **не расшифровывает** (L2 E2E шифрование, stream_key не выдаётся)
- Выбор SFU через caps (`sfu_capable: true`)
- Если SFU недоступен — fallback на DataStream Mesh (N≤4)

### 17.5 Безопасность медиа

| Уровень | Защита | Механизм |
|---|---|---|
| Transport | MITM, перехват | TLS 1.3 (QUIC stream) |
| E2E audio | Relay/SFU не слышит | `stream_key = BLAKE3 XOF(conv_key, "media" || stream_id)` |
| Per-packet ratchet | Forward secrecy | Опционально, настраивается per-stream |
| Opus frame | Целостность | AEAD на уровне DataStream (L2) |

**stream_key** — 256-бит, уникален per stream session. При kick участника — stream_key меняется.

### 17.6 Технологический стек GUI

| Компонент | Вариант M0 | Вариант M2+ |
|---|---|---|
| UI framework | CLI (clap + dialoguer) | TUI (`ratatui`) или GTK4 (`gtk4-rs`) |
| Media backend | — (нет аудио) | **CPAL** (cross-platform audio) + **Opus** |
| Screen capture | — (нет видео) | `xcap` (Linux/Wayland) или CoreGraphics (macOS) |
| Push notifications | Firebase/APNs через sim-delivery | Firebase/APNs |
| Platform | Linux (primary), macOS (M2), Windows (M3) | multi |

### 17.7 Стадии реализации GUI

| # | Стадия | Статус |
|---|---|---|
| R1–R5 | **UX-исследование эталонов** (Telegram / Element / FluffyChat) | ✅ **Завершено.** Синтез: `research/analysis/gui-research-synthesis.md` |
| | **Выводы R1–R5:** | |
| | - Поиск: только локальный, redb prefix index (не tantivy, не SQLite FTS5) | |
| | - SearchWarning при неполном индексе (из Element) | |
| | - Два раздельных query-API (metadata + content) | |
| | - Онбординг: seed phrase (FluffyChat pattern), без SSSS/cross-signing | |
| | - UX-паттерны: 27 компонентов один-в-один, 17 с адаптацией, 22 не применимы | |
| | Полная матрица применимости: `clients/gui-client.md` §9, план: `plans/sim-gui-client-plan.md` | |
| — | **CLI scaffold** — базовый REPL, connect/create conversation, send/receive text | M0 |
| — | **TUI** — ratatui: список контактов, окно чата, ввод | M1 |
| — | **Search** — локальный индекс в `sim-storage` (redb prefix) + query-API + UI | M1, R5 ✅ |
| — | **Audio pipeline** — Opus + CPAL + DataStream, P2P звонок | M3 |
| — | **Screen share** — захват экрана + AV1 + Gossip DataStream | M3 |
| — | **SFU** — серверная нода для групповых звонков | M3 |

### 17.8 Поиск в GUI (бенчмарк Telegram) — ✅ R1–R5 выполнены

Подтверждённый пользовательский сигнал: в Telegram людям нравится поиск (§1.2). Для sim-im это не
полировка, а отсутствующая возможность: сегодня весь поиск в проекте — `search_messages` в TUI
(`crates/sim-tui-client/src/main.rs`), линейный подстрочный скан window'а из 500 событий **активной**
conversation, только по `EventPayload::Text`. В `sim-storage` (redb) индексов и query-API нет; в
спецификации GUI требований поиска нет (§6 `research/gui-ux-benchmarks.md`).

**Почему это архитектура, а не UI.** Поиск Telegram серверный потому, что его облачные чаты не E2EE по
умолчанию. У нас E2E несъёмный (§4), следственно:

| Ограничение | Требование |
|---|---|
| Индекс только локальный | Запрос, токены и частотный профиль не покидают устройство; relay/SFU/mailbox не участвуют (проверка: packet capture при запросе — тишина) |
| Индекс на пути decrypt | Индексация привязана к приёму/синхронизации событий (токенизировать можно только после расшифровки), батчем и асинхронно: delivery p50 ≤ 50 ms (§2.8) не должен деградировать |
| Индекс не синхронизируется | Между устройствами синхронизируются события и metadata (§4.5/§4.6), а не индекс; каждое устройство строит свой |
| Дыры индекса легальны | События, недоступные данному устройству (участие, MSK rotation, §4.4), физически не индексируются; UI обязан объявлять границу видимости, а не выдавать «не найдено» |
| Бюджет простоты | Один storage-движок (§2.10): индекс — поверх redb; SQLite FTS5 отвергнут (C-зависимость + второй движок), tantivy — отклонён (второй storage, рассинхронизация с redb) |

**Решение R5** (см. `research/analysis/gui-research-synthesis.md` §1, `plans/sim-gui-client-plan.md` S-стадии):
- Движок: **redb prefix index** `(conv_id, token_prefix, seq) → position`, prefix N=4
- Токенизация: `unicode-segmentation` (M1: латиница/кириллица; CJK bigram deferred to M2)
- Индексация: в той же `WriteTransaction`, что и append event log — атомарно
- 3 состояния видимости: Decrypted+Indexed / Decrypted+Pending / NotDecrypted (+ SearchWarning UI)

**Query-API** (общий для GUI и TUI):
- `SearchQuery::set_query(q, filters)` → prefix scan → post-filter → k-way merge by seq
- `SearchQuery::next_page(cursor) → Page` — lazy streaming, PAGE_SIZE=100
- Фильтры: отправитель, seq range (≈дата), тип payload
- Отдельный `MetadataSearch` для имён конв/контактов (без decrypt)

Целевые метрики и разбор вариантов индекса — §7 `research/gui-ux-benchmarks.md` (p50 глобального поиска
≤ 150 ms на 10⁵ событий, ≤ 300 ms на 10⁶; лаг индексации ≤ 1 s; 0 исходящих пакетов при запросе).

**Полная карта применимости:** 27 UX-паттернов взяты один-в-один, 17 адаптированы, 22 не применимы
(матрица: `clients/gui-client.md` §9). Исходники эталонов скачаны (`research/sources/`, shallow-клоны);
детальный анализ — `research/analysis/search-architecture-analysis.md`.

---

## 18. План имплементации (обновлённый)

> **Детальный план:** [`PLAN.md`](../PLAN.md).
> Ниже — сводка, актуальная на 2026-11.

| Фаза | Компонент | Статус |
|---|---|---|
| 0 | sim-core (identity, wire, event, membership) | ✅ |
| 1 | sim-crypto (AEAD, keys, KDF) | ✅ |
| 2 | sim-storage (redb persistence) | ✅ |
| 2b | Multi-Device Sync | ✅ |
| 3 | sim-transport (QUIC + TCP/TLS fallback) | ✅ |
| 4 | sim-transport HTTP fallback (WS/h2/LP) | ✅ |
| 5 | sim-transport Capability negotiation | ✅ |
| 6 | sim-transport DPI evasion mode | ✅ |
| 7 | **DataStream + Conferencing** (M2+, deferred) | ✅ |
| 8 | **GUI-клиент** (CLI scaffold → TUI → Audio → Screen → SFU) | ❐ 0/26 |
| 9 | sim-discovery (Mainline + PEX + mDNS) | ✅ |
| 9a | **Address Sync + Path Selection** | ✅ |
| 10 | sim-delivery (store-and-forward, mailbox) | ✅ |
| 11 | sim-server-lib (CLI, daemon, assembly) | ✅ |
| 12 | sim-relay daemon | ✅ |
| 13 | sim-tui-client | ✅ |
| 14 | sim-corp-server | ❐ 0/24 |

---

## 18. Storage Resilience & Data Integrity

> Добавлено 2026-11-21. Реализация: `sim-storage` (backup, repair, diagnostics модули).

### 18.1 Принципы

1. **Схема версионируется** — каждое открытие БД проверяет schema version и применяет
   миграции forward-only.
2. **Критические блоки бекапятся отдельно** — identity seeds, device keys, MSK rotation
   state экспортируются в portable bundle (`CriticalBlockBundle`) и могут быть сохранены
   в отдельный файл или переданы на другое устройство.
3. **Интегритет проверяется на двух уровнях** — redb-level (`check_integrity()`) и
   прикладной (десериализация каждой записи, валидация hash chain событий).
4. **Graceful degradation** — если таблица повреждена, diagnostics сообщает об этом,
   repair пытается восстановить (через backup), приложение решает что делать.
5. **Миграции идемпотентны** — каждая миграция завершается записью новой версии схемы;
   повторный запуск пропускает уже выполненные шаги.

### 18.2 Механизмы

| Компонент | Файл | Описание |
|-----------|------|----------|
| `schema::SCHEMA_VERSION` | `schema.rs` | Таблица `sim.schema_version`, key=`"schema_version"`, value=u32 |
| `schema::CURRENT_SCHEMA_VERSION` | `schema.rs` | Версия, ожидаемая текущим кодом (v1) |
| `StorageDb::run_migrations()` | `lib.rs` | Запуск pending миграций при открытии БД |
| `backup::export_critical_blocks()` | `backup.rs` | Экспорт identity + device keys + MSK + push в portable bundle |
| `backup::import_critical_blocks()` | `backup.rs` | Импорт критических блоков в свежую БД |
| `backup::BackupManager` | `backup.rs` | Файловый бекап с ротацией (N копий), `backup_to()` / `restore_from()` |
| `repair::integrity_check()` | `repair.rs` | Полная проверка: redb readability + per-table deserialisation + event hash chain |
| `repair::IntegrityReport` | `repair.rs` | JSON-сериализуемый отчёт: passed/failed, per-table детали |
| `diagnostics::storage_report()` | `diagnostics.rs` | Health report: record counts per table, cache stats, warnings |
| `diagnostics::version_info()` | `diagnostics.rs` | Информация о версии схемы, необходимости миграции |
| `StorageDb::compact()` | `lib.rs` | Обёртка над `redb::compact()`, reclaim неиспользуемого space |
| `StorageDb::set_check_integrity_on_open` | `lib.rs` | Включено по умолчанию в `open()` |
| `repair::clone_healthy()` | `repair.rs` | Перестроение БД: читает source read-only, пишет все читаемые записи в fresh target |
| `repair::CloneReport` | `repair.rs` | JSON-сериализуемый отчёт: tables/records total, healthy, corrupt |
| `run_migrations()` snapshot | `lib.rs` | Автоматический backup `<path>.pre-migration-v{N}.redb` перед миграцией |

### 18.3 Критические блоки

Полный список данных, которые backup'ятся в `CriticalBlockBundle`:

| Блок | Таблица | Размер | Потеря без backup |
|------|---------|--------|-------------------|
| Identity seed (Ed25519) | `identities` | 32+32+N байт | Полная потеря доступа к аккаунту |
| Device keys | `device_keys` | 32+24+N байт/ключ | Невозможность расшифровать старые сообщения |
| MSK rotation state | `msk_rotations` | 100+ байт | Прерванная ротация требует переинициации |
| Push registrations | `push_regs` | 50+ байт/регистрация | Необходимость перерегистрации push-токенов |

Для полного disaster recovery также необходим backup redb-файла целиком (через
`BackupManager::backup_to()`), содержащий event log, mailbox, read states, receipts
— все данные, не восстанавливаемые из `CriticalBlockBundle`.

### 18.4 Рекомендации по использованию

1. **Desktop node**: `BackupManager` с интервалом 1h, ротация 24 файла (сутки),
   критические блоки — каждый час в отдельный шифрованный файл.
2. **Full node**: файловый backup каждые 10min, критические блоки — каждые 5min,
   `integrity_check(fix=true)` при старте и каждые 6h в runtime.
3. **Thin node**: только критическиe блоки при изменении identity/device keys.
4. **Corp server**: файловый backup + WAL-shipping + репликация на второй сервер.
   `integrity_check` при старте и ежечасно.

### 18.5 Миграция схем

Процесс добавления новой миграции:

1. Увеличить `CURRENT_SCHEMA_VERSION` в `schema.rs`.
2. Добавить описание в `SCHEMA_HISTORY`.
3. Добавить `match (from, to)` arm в `StorageDb::run_single_migration()`.
4. Если новая таблица — добавить `txn.open_table()` в `create_tables()` и
   `TableDefinition` в `schema.rs`.
5. Тест: `migration_from_v{N-1}_to_v{N}` в `lib.rs::tests`.
6. Если миграция разрушительная (удаление/переименование таблицы) — требуется
   bump major версии протокола.

### 18.6 Статус реализации

| Фича | Статус |
|------|--------|
| Схема версионирования | ✅ v1 |
| Миграция v0→v1 | ✅ |
| Backup критических блоков | ✅ |
| BackupManager (файловый) | ✅
| Integrity check (redb + per-table + hash chain) | ✅ |
| Diagnostics report (storage_report) | ✅ |
| Repair — clone_healthy (blind rebuild) | ✅ |
| Auto-backup перед миграцией | ✅ |
| Compact (reclaim space) | ✅ |
| Integrity-on-open | ✅ (включено по умолчанию) |
| Bounded dedup set (1000 entries + Bloom filter) | ✅ |
| Bloom filter module (BLAKE3, без внешних зависимостей) | ✅ |
| Secondary index tables легализованы (push_regs_by_owner, conv_latest) | ✅ |
| CLI интерфейс для backup/restore | ⬜ M1 |
| Автоматический periodic backup | ⬜ M1 |
| Шифрование backup'ов | ⬜ M2 (E2E ключи) |
| Remote backup (репликация) | ⬜ M3 |
