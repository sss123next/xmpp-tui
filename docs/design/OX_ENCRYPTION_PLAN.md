> Язык:**русский** | [简体中文](OX_ENCRYPTION_PLAN.zh-CN.md)

# OX: шифрование (XEP-0373) и управление ключами — план

> Статус (2026-12-27): шаги 1-9 выполнены, sim-сценарии П.31/П.32 зелёные
> (`research/sim/artifacts/p31`, `.../p32`), итог — Ш31 в
> [`../../research/cve-xmpp/fix-plan.md`](../../research/cve-xmpp/fix-plan.md).
> Отклонения от плана: проверка рестарта вынесена из шага 8 в отдельный
> сценарий П.32 (одна проверка на прогон, а не две); симуляция гонялась на
> debug-бинаре — именно на нём rPGP и снашивал стек (aa22955), release
> собирается чисто, но стенд на нём не повторялся; сверх плана добавлены
> `/ox republish` и его кириллический алиас `/ox перетри`.

Старый план [`OX_IMPLEMENTATION.md`](OX_IMPLEMENTATION.md) описывал подписи,
`/ox` и индикацию — он закрыт и к шифрованию отношения не имеет. Здесь план
второй половины: end-to-end шифрование тела сообщения и то, без него оно
бесполезно, — хранение чужих ключей.

## Текущее состояние (проверено по коду, не по README)

Есть (`src/xep_0373.rs`, `src/xmpp/ox.rs`, `src/xmpp/mod.rs`):

- `OxManager`: генерация Ed25519 + X25519 subkey, `secret.key`/`public.key`
  в `<XDG_CONFIG_HOME>/xmpp-tui/<jid>/openpgp/` (0700/0600 через
  `secret::private_dir`/`tighten_private`), detached-подпись тела,
  `verify`, `fingerprint`, `fingerprint_of_armored`;
- `OxState`: `enabled` + менеджер + `key_cache: HashMap<BareJid, String>`;
- PEP: публикация своего ключа (`publish_ox_key`, узел
  `urn:xmpp:openpgp:0:public-keys:<fpr>`) и приём чужих **уведомлений**
  (`cache_pep_key`, `XmppEvent::OxKeyCached`);
- подпись исходящих (`send_message` → `body_message` → `build_ox_element`),
  верификация входящих (`check_ox_signature`), события `OxSignature`/`OxStatus`;
- `/ox status|publish|fingerprint|key [jid]`.

Нет:

1. **Шифрования.** README говорит об этом прямо (:11-13, :67-68) — врать не
   будем, но и делать вид, что так и задумано, не будем.
2. **Персистентности чужих ключей.** `key_cache` живёт в памяти соединения:
   после рестарта собеседник «без ключа», подписанные входящие молча
   не верифицируются (`"key not cached"` в debug), шифровать не на что.
3. **TOFU.** `cache_pep_key` делает `key_cache.insert(bare, armored)`:
   переиздание ключа в PEP **молча перезатирает** прежний — готовый
   сценарий MITM, переодевшийся в «ключ обновился».
4. **Запроса чужих ключей.** Мы умеем только ловить push-уведомление PEP,
   которое приходит подписчику; вручную достать ключ собеседника (`disco#items`
   + `items`) нельзя — а без этого первый контакт зашифровать нечем.
5. **Импорта/экспорта, отзывания, забывания ключа.**

## Формат: оговорки, зафиксированные до кода

Спека (`research/xeps/xep-0373.txt`, §3): `<openpgp xmlns='urn:xmpp:openpgp:0'>`
несёт **base64 бинарного OpenPGP-сообщения** (ASCII Armor запрещён), внутри
которого лежит OpenPGP content element — `<signcrypt/>` / `<crypt/>` /
`<sign/>` с `<payload/>`; `signcrypt` обязан быть подписан и зашифрован и
**SHOULD быть зашифрован и себе**.

Наш код уже отступил от спеки в подписи: `build_ox_element` кладёт base64
в `<payload>`-потомок (спека требует текстовое содержимое `<openpgp/>`), а
подписываемые данные — сырые байты тела, а не XML content element. Шифрование
делаем в **том же профиле**, чтобы один клиент не издавал два несовместимых
контейнера:

```
<message to='...' type='chat'>
  <body>This message is OpenPGP-encrypted.</body>          <!-- заглушка, не текст -->
  <openpgp xmlns='urn:xmpp:openpgp:0'><payload>BASE64</payload></openpgp>
</message>
```

где `BASE64` = base64(bинарное OpenPGP-сообщение `signcrypt(сырой UTF-8 текст)`),
зашифрованное на encryption subkey получателя **и на свой** (spec SHOULD),
подписанное нашим primary.

- **Привязка адресов.** Спека делает это атрибутами `from`/`to` content
  element. У нас ту же роль играет проверка отпечатка подписанта против
  закэшированного ключа с `from`-адреса станции (TOFU, шаг 4): подпись,
  не совпавшая с ключом собеседника, помечается ⚠.
- **Заглушка в `<body/>`** — как `<body>This message is OMEMO encrypted</body>`
  в XEP-0384: текст не течёт, MAM и клиенты без OX показывают внятную строку
  вместо пустого пузырька, и `wait-line:` в симуляции есть во что иглиться.
- **Различаем подпись и шифротекст по тегу первого OpenPGP-пакета**
  (RFC 4880 §4.2: 2 = Signature; 1/3/17/18 = PKESK/SKESK/SEIPD/AEAD), а не
  «попробуем декрипт и посмотрим на ошибку»: иначе зашифрованное тело,
  пришедшее от собеседника с ключом в кэше, получало бы ложное
  `⚠ OX signature INVALID` от `check_ox_signature`.
- **История.** В `history.db` кладём расшифрованный текст — как и сейчас весь
  локальный лог открытым. Это решение, а не недосмотр: диск не шифруется,
  «шифрование в БД» было бы ложной защитой; сказано в README (шаг 7).
- **Только 1-на-1.** OX для MUC (XEP-0373 §5.3, общий ключ комнаты) —
  отдельная работа; в комнату уходит подпись, как сейчас.

## Шаг 1. `encrypt` / `decrypt` в `OxManager`

**Тест** (`src/xep_0373.rs`, mod tests): `test_encrypt_decrypt_round_trip`
(два менеджера в tempdir: Alice шифрует на ключ Bob → Bob декриптит, текст
совпал, `signer_fingerprint` == отпечаток Alice, подпись OK),
`test_encrypt_to_self_is_readable` (Alice читает своё же), `test_decrypt_with_wrong_key_fails`,
`test_tampered_ciphertext_fails`, `test_utf8_emoji_and_empty_body`,
`test_signature_from_unknown_key_is_flagged`.

**Код**: `pgp::composed::MessageBuilder` (проверенный API 0.21:
`from_bytes` → `.sign(&**secret, Password::empty(), HashAlgorithm::Sha256)` →
`.seipd_v1(&mut rng, SymmetricKeyAlgorithm::AES128)` → `.encrypt_to_key(&mut rng,
&pub.public_subkeys[0])` → `.to_vec(&mut rng)`) и
`Message::from_bytes(&blob)?.decrypt(&Password::empty(), secret)?` →
`as_data_string()` → `.verify(&pub_key)?`.

```rust
pub struct OxDecrypted { pub text: String, pub signer: Option<String>, pub signature_ok: bool }
pub fn encrypt(&self, recipient_armor: &str, text: &str) -> Result<Vec<u8>, ...>
pub fn decrypt(&self, blob: &[u8], sender_armor: Option<&str>) -> Result<OxDecrypted, ...>
```

**Сборка**: `CARGO_TARGET_DIR=/tmp/xmpp-tui-target nix develop --command cargo test --lib xep_0373`.
**Коммит**: `feat(ox): signcrypt — шифрование тела и дешифровка с проверкой подписанта`.

## Шаг 2. Классификатор контейнера и входящий контур

**Тест**: `ox_payload_kind` на настоящих блобах из шага 1 (подпись vs
шифротект vs мусор vs пустота); юнит на `ox_incoming(...)` — чистый хелпер
`(<openpgp>-блоб, тело, кэш ключей, менеджер) → (показать, статус, метка)`,
вызываемый и из боевого пути, и из теста; отдельный тест — шифротекст **не**
рождает `OxSignature { valid: false }`.

**Код**: `fn ox_payload_kind(bytes: &[u8]) -> OxPayloadKind` (Signature /
Encrypted / Unknown — разбор заголовка пакета по RFC 4880 §4.2); расшифровка
— **до** публикации UI-события, там же, где извлекается `body` (`src/xmpp/mod.rs`,
район :2500-2570), а не в `check_ox_signature`: лента не должна успеть показать
base64. При успехе `body` = plaintext + пометка 🔑/🔒; при неудаче — заглушка
остаётся, в статус-буфер `⚠ OpenPGP: не расшифровано (нет нужного ключа)`.
`check_ox_signature` для `Encrypted` больше ничего не проверяет (подпись уже
проверена внутри `decrypt`). Carbon-`<forwarded/>` (XEP-0280) — тем же путём,
если внутренний станс проходит через тот же извлекатель.

**Проверка**: `cargo test --lib` целиком.
**Коммит**: `feat(ox): входящие <openpgp> разбираются на подпись и шифротекст`.

## Шаг 3. Исходящий контур и переключатель

**Тест**: `body_message` с шифрованным контейнером (base64 декодируется,
`<body/>` = заглушка, не текст); режим `Always` без ключа получателя **не
отправляет** (юнит на решение-хелпер `ox_encrypt_plan(...)`), `Auto` —
отправляет открытым и один раз на контакт предупреждает.

**Код**: `[account.openpgp] encrypt = "off" | "auto" | "always"` (`OxConfig`
под `deny_unknown_fields` — поле добавляется явно, дефолт `off`, чтобы
обновление клиента не включило шифрование само); `send_message` в 1-на-1 при
включённом режиме шифрует тело и кладёт заглушку; в `groupchat` — только
подпись. Отказ `Always` — событие `OxEncryptRefused { jid }` в статус-буфер,
не тихий plaintext.

**Коммит**: `feat(ox): шифрование исходящих 1-на-1 + encrypt = off/auto/always`.

## Шаг 4. Хранилище чужих ключей и TOFU

**Тест** (tempdir): сохранение/загрузка armor + `contacts.json`; рестарт
(новый `KeyStore` на том же каталоге) видит ключ; подмена ключа —
`KeyStore::record` возвращает `Changed`, старый ключ **сохранён**, новый не
заменил его; `trust` принимает новый; `forget` убирает оба; права — 0700/0600
(тест через `metadata().permissions()`, как в `src/secret.rs`).

**Код**: `src/xmpp/ox.rs` → `KeyStore` рядом с `OxState`:
`<config>/<jid>/openpgp/keys/<FPR>.asc` + `.../openpgp/contacts.json`
(`{jid, fingerprint, first_seen, last_seen, trust, mode}`); загрузка при
старте, запись при PEP-уведомлении и при импорте; `key_cache` остаётся
индексом `BareJid → fingerprint`. TOFU: новый отпечаток собеседника не
перезаписывает прежний, а поднимает `XmppEvent::OxKeyChanged { jid, old, new }`
и запрет на шифрование до `/ox trust <jid>`.

**Коммит**: `feat(ox): ключи собеседников на диске + TOFU вместо молчаливой подмены`.

## Шаг 5. PEP: достать ключ собеседника по запросу

**Тест**: разбор `disco#items` (узлы `urn:xmpp:openpgp:0:public-keys:<fpr>`) и
`pubsub#items` (item id = fpr, `<openpgp><public-key>` armor) из заготовленных
стансов; `extract_pep_public_key` уже проверяет отпечаток из имени узла —
тест, что несовпадение отвергается и здесь; построение исходящих IQ.

**Код**: `XmppCommand::FetchOxKeys(Jid)` — `disco#items` на bare JID → по узлам
`items` → `KeyStore::record`; вызывается из `/ox fetch <jid>` и автоматически
перед первым шифрованием, если ключа нет (`Auto`/`Always`). Причины отказа
(нет disco, пустые items, ошибка) — в статус-буфер, не в `debug!`.

**Коммит**: `feat(ox): PEP-запрос чужих ключей (disco#items + items)`.

## Шаг 6. Команды, статус, справка

`/ox` (`src/app/commands.rs`, `COMMAND_HELP`, инварианты `src/help.rs`):

```
/ox                          статус: режим, свой отпечаток, N ключей, 🔒/🔑 счётчик
/ox status                   то же развёрнуто
/ox fingerprint              свой отпечаток полностью
/ox publish                  опубликовать ключ в PEP
/ox fetch <jid>              достать ключи собеседника через PEP
/ox keys                     список: jid, …fpr, когда впервые увидены, доверие
/ox key <jid>                armor-ключ собеседника (для сверки вне полосы)
/ox import <файл> [jid]      импортировать публичный ключ (0600, валидация fpr)
/ox export [jid] <файл>      сохранить armor на диск
/ox trust <jid>              принять новый отпечаток вместо прежнего
/ox forget <jid>             удалить ключ собеседника из хранилища
/ox encrypt <режим> [jid]    режим шифрования: аккаунта или одного контакта
```

Плюс: 🔒 у зашифрованных сообщений в ленте, 🔑/⚠ у подписей (как сейчас),
строка режима в `/status`. Правки `docs/USAGE.md` (таблица команд + раздел про
OX) и `xmpp-tui.example.toml` (`encrypt = "off"` с комментарием).

**Тесты**: разбор подкоманд и сообщения об ошибках (юниты на чистые
хелперы), инварианты справки (`/help ox` печатает `Usage:` дословно как
`COMMAND_HELP` — тест `src/help.rs` это требует).
**Коммит**: `feat(ox): управление ключами из TUI (/ox fetch|import|export|trust|forget|encrypt)`.

## Шаг 7. README и честные оговорки

Снять «шифрования нет» (:11-13, :67-68), описать формат контейнера и
отступления от XEP-0373 (контейнер, заглушка, привязка адресов через TOFU),
сказать, чего по-прежнему нет (MUC-шифрование, OMEMO, пароль на секретный
ключ, кросс-подписи/паутина доверия), и что история на диске хранится
открытым текстом.
**Коммит**: `docs: README — шифрование XEP-0373 подключено, оговорки профиля`.

## Шаг 8. Симуляция E2E на Prosody (интероп с независимой реализацией)

Стенд `$S = /home/sss/git/.xmpp-srv` (Prosody 13, PEP из коробки), второй
аккаунт `peer@localhost`, `gpg` в системе есть. Пир — `research/sim/peer.py`
(slixmpp, `send_raw`) в новом режиме `--mode openpgp`:

1. генерирует ключ `peer@localhost` в отдельном `GNUPGHOME` (`gpg --batch
   --quick-generatekey`, без пароля), публикует armor в свой PEP
   (`pubsub` `create` + `publish` на `urn:xmpp:openpgp:0:public-keys:<fpr>`);
2. ждёт от клиента сообщение с `<openpgp>`, base64-декодирует, **расшифровывает
   `gpg`** и печатает plaintext в артефакт — это доказательство, что наш
   шифротект читает независимая реализация;
3. достаёт наш публичный ключ из нашего PEP (`disco#items` + `items`),
   `gpg --encrypt --sign` и шлёт нам зашифрованное — клиент обязан показать
   plaintext и правильную подпись.

Сценарий `research/sim/scenarios/p31-ox-encrypt.txt`: `/ox publish` →
`/ox fetch peer@localhost` → `/ox key peer@localhost` → `/encrypt always` (или
`/ox encrypt always`) → сообщение-маркер → `wait-line:` на расшифрованный
текст пира в панели → `check:`-проверки: (а) в артефакте пира есть plaintext,
(б) **в открытой части нашей станции plaintext нет** (grep по артефакту пира на
отсутствие маркера вне base64), (в) `⚠ OX signature INVALID` в логе нет,
(г) после рестарта клиента ключ собеседника остался (`/ox keys` из артефакта
панели) — это же проверка шага 4. Артефакты — `research/sim/artifacts/p31/`
(+ `README.md`, `verdict.txt`), скан секретов перед `git add`.
**Коммит**: `test(sim): p31 — E2E-шифрование OpenPGP против gpg-пира на Prosody`.

## Шаг 9. Финальная проверка

`CARGO_TARGET_DIR=/tmp/xmpp-tui-target nix develop --command cargo test --lib`
(зелёный целиком, включая инварианты справки), `cargo clippy` по правилам
проекта, релизная пересборка для стенда, перечитать вердикт симуляции по
строкам `check:`. Раздел Ш31 в `research/cve-xmpp/fix-plan.md`.
**Коммит**: `docs(plan): Ш31 — итог по шифрованию и управлению ключами`.

## Порядок

Шаги 1→9 строго последовательно; каждый — тест, код, сборка, (шаг 8 — ещё и
симуляция), коммит. Шаги 2 и 3 нельзя менять местами: без дешифровки
зашифрованные собственные сообщения не видны даже мне, и стенд «до» выглядел бы
сломанным не по той причине.
