//! OpenPGP for XMPP (XEP-0373) — ключи, подпись и верификация.
//!
//! Использует rpgp (`pgp` крейт) как pure Rust OpenPGP-бэкенд.
//!
//! ## Компоненты
//! - Генерация ключей (Ed25519 signing + X25519 encryption subkey)
//! - Armor-сериализация/десериализация
//! - Создание и верификация detached-подписей для сообщений
//! - Signcrypt: шифрование тела на ключ собеседника (и на себя) с проверкой
//!   подписанта при дешифровке — XEP-0373 §3, случай `<signcrypt/>`
//! - Построение `<openpgp>` payload (XEP-0373)
//!
//! ## Хранение
//! `~/.config/xmpp-tui/<jid>/openpgp/` (каталог имени аккаунта, `paths::openpgp_dir`):
//! - `secret.key` — Transferable Secret Key (ASCII-armor), права 0600: ключ
//!   без пароля, а `secret::write_private`/`secret::tighten_private` не дают
//!   ему ни создаться 0644, ни пережить обновление клиента в таком виде
//! - `public.key` — Transferable Public Key (ASCII-armor)

use pgp::composed::{
    ArmorOptions, Deserializable, KeyType, SecretKeyParamsBuilder, SignedPublicKey,
    SignedSecretKey, SubkeyParamsBuilder,
};
use pgp::crypto::{ecc_curve::ECCCurve, hash::HashAlgorithm};
use pgp::ser::Serialize;
use pgp::types::{KeyDetails, Password};
use rand::rngs::OsRng;
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------------------
// Менеджер OpenPGP-ключей
// ---------------------------------------------------------------------------

/// Менеджер для OX (XEP-0373) — ключи и подпись.
#[derive(Debug)]
pub struct OxManager {
    dir: PathBuf,
    secret_key: Option<SignedSecretKey>,
    public_key: Option<SignedPublicKey>,
}

impl OxManager {
    /// Открыть (или создать) OX key store **этого аккаунта** —
    /// `<XDG_CONFIG_HOME>/xmpp-tui/<jid>/openpgp`.
    ///
    /// Общая папка на все аккаунты означала бы, что сообщения от имени
    /// второго подписывает профиль первого: идентичность OX привязана к
    /// аккаунту, а не к машине.
    pub fn open_for(jid: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let dir = crate::paths::openpgp_dir(jid)
            .ok_or("ни $XDG_CONFIG_HOME, ни $HOME не заданы — ключам OpenPGP негде жить")?;
        Self::open_at(&dir)
    }

    /// Открыть (или создать) OX key store в указанной директории.
    pub fn open_at(dir: &Path) -> Result<Self, Box<dyn std::error::Error>> {
        if crate::secret::private_dir(dir)? {
            tracing::warn!(
                "каталог ключей OpenPGP {dir:?} был доступен шире 0700 — сузил; \
                 секретный ключ и сам 0600, но перечень каталога выдаёт список \
                 собеседников"
            );
        }

        let (secret_key, public_key) = Self::load_keys(dir)?;

        Ok(Self {
            dir: dir.to_path_buf(),
            secret_key,
            public_key,
        })
    }

    /// Загрузить ключи с диска.
    fn load_keys(
        dir: &Path,
    ) -> Result<(Option<SignedSecretKey>, Option<SignedPublicKey>), Box<dyn std::error::Error>>
    {
        let sec_path = dir.join("secret.key");
        let pub_path = dir.join("public.key");

        let secret_key = if sec_path.exists() {
            // Файл мог достаться от прежней версии, писавшей его под umask 022,
            // а перезаписи здесь больше не будет: `generate_key` вызывается
            // ровно однажды. Чиним права при открытии.
            match crate::secret::tighten_private(&sec_path) {
                Ok(true) => tracing::warn!(
                    "Права на {sec_path:?} сужены до 0600 — секретный ключ OpenPGP читали все"
                ),
                Ok(false) => {}
                Err(e) => tracing::warn!("Не удалось сузить права на {sec_path:?}: {e}"),
            }
            let data = std::fs::read_to_string(&sec_path)?;
            match SignedSecretKey::from_string(&data) {
                Ok((key, _)) => Some(key),
                Err(e) => {
                    tracing::warn!("Failed to load OX secret key: {e}");
                    None
                }
            }
        } else {
            None
        };

        let public_key = if pub_path.exists() {
            let data = std::fs::read_to_string(&pub_path)?;
            match SignedPublicKey::from_string(&data) {
                Ok((key, _)) => Some(key),
                Err(e) => {
                    tracing::warn!("Failed to load OX public key: {e}");
                    None
                }
            }
        } else if let Some(ref secret) = secret_key {
            // Public можно вывести из secret
            let public = secret.to_public_key();
            // Сохраняем на будущее
            let armored = public.to_armored_string(ArmorOptions::default())?;
            std::fs::write(&pub_path, &armored)?;
            Some(public)
        } else {
            None
        };

        Ok((secret_key, public_key))
    }

    /// Сгенерировать новую пару ключей (Ed25519 + X25519 encryption subkey).
    pub fn generate_key(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        use pgp::composed::EncryptionCaps;
        use pgp::crypto::sym::SymmetricKeyAlgorithm;
        use smallvec::smallvec;

        let rng = OsRng;

        let mut key_params = SecretKeyParamsBuilder::default();
        key_params
            .key_type(KeyType::Ed25519Legacy)
            .can_certify(true)
            .can_sign(true)
            .primary_user_id(format!("xmpp-tui <{}>", whoami()?))
            .preferred_symmetric_algorithms(smallvec![SymmetricKeyAlgorithm::AES128])
            .preferred_hash_algorithms(smallvec![HashAlgorithm::Sha256])
            .preferred_compression_algorithms(smallvec![])
            .subkeys(vec![SubkeyParamsBuilder::default()
                .key_type(KeyType::ECDH(ECCCurve::Curve25519Legacy))
                .can_encrypt(EncryptionCaps::All)
                .build()
                .map_err(|e| format!("subkey params: {e}"))?]);

        let secret_key_params = key_params.build().map_err(|e| format!("key params: {e}"))?;

        let signed_secret_key: SignedSecretKey = secret_key_params
            .generate(rng)
            .map_err(|e| format!("key generation: {e}"))?;

        let signed_public_key: SignedPublicKey = signed_secret_key.to_public_key();

        // Сохраняем на диск
        let sec_armored = signed_secret_key.to_armored_string(ArmorOptions::default())?;
        let pub_armored = signed_public_key.to_armored_string(ArmorOptions::default())?;

        // Секретный ключ лежит без пароля (`sign` зовёт `Password::empty()`), а
        // обычный `fs::write` под umask 022 создаёт его 0644 — идентичность
        // читалась бы всеми локальными пользователями. Публичный, напротив,
        // открыт по определению.
        crate::secret::write_private(&self.dir.join("secret.key"), sec_armored.as_bytes())?;
        std::fs::write(self.dir.join("public.key"), &pub_armored)?;

        self.secret_key = Some(signed_secret_key);
        self.public_key = Some(signed_public_key);

        tracing::info!("OX key pair generated");

        Ok(())
    }

    /// Убедиться, что ключи есть (сгенерировать при первом вызове).
    pub fn ensure_key(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        if self.secret_key.is_none() {
            self.generate_key()?;
        }
        Ok(())
    }

    /// Получить public key (armored).
    pub fn public_key_armored(&self) -> Result<String, Box<dyn std::error::Error>> {
        let pub_key = self
            .public_key
            .as_ref()
            .ok_or("OX keys not generated yet")?;
        Ok(pub_key.to_armored_string(ArmorOptions::default())?)
    }

    /// OpenPGP v4 fingerprint публичного ключа (hex).
    pub fn fingerprint(&self) -> Result<String, Box<dyn std::error::Error>> {
        let pub_key = self
            .public_key
            .as_ref()
            .ok_or("OX keys not generated yet")?;
        Ok(fingerprint_hex(pub_key))
    }

    /// Armor собственного секретного ключа — для `/ox export --secret`.
    /// Файл на диске и есть этот armor, но экспорт обязан отвечать на
    /// вопрос «что у меня сейчас в памяти», а не «что когда-то легло».
    pub fn secret_key_armored(&self) -> Result<String, Box<dyn std::error::Error>> {
        let secret = self
            .secret_key
            .as_ref()
            .ok_or("секретного ключа OX пока нет")?;
        Ok(secret.to_armored_string(ArmorOptions::default())?)
    }

    /// Поставить чужой (или вынесенный ранее) секретный ключ как свой:
    /// `secret.key`/`public.key` переписываются, менеджер с этого момента
    /// подписывает и расшифровывает им. Принимается armor и бинарь — то, что
    /// умеет выносить gpg.
    ///
    /// Перезапись ДРУГОГО ключа разрушительна: со старой секреткой уедут и
    /// расшифровка истории, и доверенные к ней подписи собеседников. Поэтому
    /// без `force` отказываем, а при совпадении отпечатка операция — no-op.
    pub fn import_secret_key(
        &mut self,
        bytes: &[u8],
        force: bool,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let secret = parse_secret_key_bytes(bytes)?;
        if secret.primary_key.secret_params().is_encrypted() {
            tracing::warn!(
                "OX: импортирован ключевой материал с паролем — клиент подписывает \
                 пустым паролем, и такой ключ для подписи непригоден"
            );
        }
        let public = secret.to_public_key();
        let fpr = fingerprint_hex(&public);
        if let Some(existing) = self.secret_key.as_ref() {
            let current = fingerprint_hex(&existing.to_public_key());
            if current != fpr && !force {
                return Err(format!(
                    "на этом аккаунте уже есть секретный ключ …{:.16} — перезапись только с --force",
                    current
                )
                .into());
            }
            if current != fpr {
                tracing::warn!(
                    "OX: секретный ключ …{:.16} заменён на …{:.16} по --force",
                    current,
                    fpr
                );
            }
        }
        let sec_armor = secret.to_armored_string(ArmorOptions::default())?;
        crate::secret::write_private(&self.dir.join("secret.key"), sec_armor.as_bytes())?;
        let pub_armor = public.to_armored_string(ArmorOptions::default())?;
        // Публичный открыт по определению — обычная запись, как в generate_key.
        std::fs::write(self.dir.join("public.key"), pub_armor)?;
        self.secret_key = Some(secret);
        self.public_key = Some(public);
        Ok(fpr)
    }

    /// Подписать данные detached-подписью.
    ///
    /// Возвращает бинарную подпись (не armored).
    pub fn sign(&self, data: &[u8]) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        use pgp::composed::DetachedSignature;

        let secret = self
            .secret_key
            .as_ref()
            .ok_or("OX keys not generated yet")?;
        let rng = OsRng;

        let sig = DetachedSignature::sign_binary_data(
            rng,
            &secret.primary_key,
            &Password::empty(),
            HashAlgorithm::Sha256,
            data,
        )?;

        let bytes = sig.to_bytes()?;
        Ok(bytes)
    }

    /// Верифицировать detached-подпись.
    ///
    /// `public_key_armored` — ASCII-armor публичного ключа отправителя.
    /// `data` — оригинальные данные.
    /// `signature` — бинарная подпись.
    pub fn verify(
        public_key_armored: &str,
        data: &[u8],
        signature: &[u8],
    ) -> Result<bool, Box<dyn std::error::Error>> {
        use pgp::composed::DetachedSignature;

        let (pub_key, _) = SignedPublicKey::from_string(public_key_armored)?;

        let sig = DetachedSignature::from_bytes(signature)?;
        match sig.verify(&pub_key, data) {
            Ok(_) => Ok(true),
            Err(e) => {
                tracing::debug!("OX signature verification failed: {e}");
                Ok(false)
            }
        }
    }

    /// Получить ссылку на secret key (для encryption API).
    pub fn secret_key(&self) -> Option<&SignedSecretKey> {
        self.secret_key.as_ref()
    }

    /// Получить ссылку на public key.
    pub fn public_key(&self) -> Option<&SignedPublicKey> {
        self.public_key.as_ref()
    }

    /// Зашифровать тело сообщения — случай `<signcrypt/>` из XEP-0373 §3.
    ///
    /// Открытым текстом лежит сама строка тела, без XML-контейнера
    /// `<signcrypt><payload>`: подписываемые данные у нас уже сырые байты тела
    /// ([`OxManager::sign`]), а второй формат контейнера в одном клиенте
    /// породил бы лишь два несовместимых профиля. Отступления собраны в
    /// `docs/design/OX_ENCRYPTION_PLAN.md`.
    ///
    /// Шифрует на ключ получателя **и на свой** — спека требует второго (SHOULD),
    /// иначе собственные carbon-копии и история не читаются. Подпись — наша
    /// primary; проверять её будет получатель против кэша ключей (TOFU).
    pub fn encrypt(
        &self,
        recipient_armor: &str,
        text: &str,
    ) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        use pgp::composed::MessageBuilder;
        use pgp::crypto::sym::SymmetricKeyAlgorithm;

        let secret = self
            .secret_key
            .as_ref()
            .ok_or("OX keys not generated yet")?;
        let mine = self
            .public_key
            .as_ref()
            .ok_or("OX keys not generated yet")?;
        let (theirs, _) = SignedPublicKey::from_string(recipient_armor)?;

        // Подключ шифрования — последний в ключе: так его публикует и наш клиент
        // (один X25519-subkey), и GnuPG (шифрующий subkey идёт после подписывающего),
        // и переизданный ключ — тоже дописан последним.
        let their_enc = theirs
            .public_subkeys
            .last()
            .ok_or("в ключе собеседника нет подключа шифрования")?;
        let my_enc = mine
            .public_subkeys
            .last()
            .ok_or("в моём ключе нет подключа шифрования")?;

        // `Bytes` одалживает данные только со `'static`, так что тело уходит
        // копией: иначе `text: &str` из пути отправки не переживает сборку
        // станса.
        let mut builder = MessageBuilder::from_bytes("", text.as_bytes().to_vec())
            .seipd_v1(OsRng, SymmetricKeyAlgorithm::AES128);
        builder.encrypt_to_key(OsRng, their_enc)?;
        builder.encrypt_to_key(OsRng, my_enc)?;
        builder.sign(&secret.primary_key, Password::empty(), HashAlgorithm::Sha256);
        Ok(builder.to_vec(OsRng)?)
    }

    /// Расшифровать входящий `<openpgp>`-payload и сказать, кто его подписал.
    ///
    /// `sender_armor` — закэшированный ключ собеседника с `from`-адреса станции:
    /// именно против него сверяется подпись. Это та привязка адреса к ключу,
    /// которую спека делает атрибутами `from`/`to` content element. Без ключа
    /// текст читается, но `signature_ok` остаётся `false` — сверять нечем.
    pub fn decrypt(
        &self,
        blob: &[u8],
        sender_armor: Option<&str>,
    ) -> Result<OxDecrypted, Box<dyn std::error::Error>> {
        use pgp::composed::Message;

        let secret = self
            .secret_key
            .as_ref()
            .ok_or("OX keys not generated yet")?;
        let message = Message::from_bytes(blob)?;
        // `decompress` — не украшение: rPGP 0.21 оставляет пакет сжатия как есть,
        // распаковку вызывает читающий. GnuPG жмёт по умолчанию, поэтому без
        // этого ответа живого собеседника (прогон П.31) читались как мусор:
        // «stream did not contain valid UTF-8».
        let mut plain = message
            .decrypt(&Password::empty(), secret)?
            .decompress()?;
        let text = plain.as_data_string()?;

        let mut signer = None;
        let mut signature_ok = false;
        if let Some(armor) = sender_armor {
            let (key, _) = SignedPublicKey::from_string(armor)?;
            signer = Some(fingerprint_hex(&key));
            signature_ok = plain.verify(&key).is_ok();
        }

        Ok(OxDecrypted {
            text,
            signer,
            signature_ok,
        })
    }
}

/// Расшифрованное OX-сообщение: текст и то, что удалось сказать о подписанте.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OxDecrypted {
    /// Открытый текст тела.
    pub text: String,
    /// Отпечаток ключа, против которого проверялась подпись (`sender_armor`),
    /// либо `None` — сверять было нечем.
    pub signer: Option<String>,
    /// Подпись собрана именно этим ключом. `false` и когда подписант другой, и
    /// когда сообщение вообще не подписано: для ленты это один и тот же ⚠.
    pub signature_ok: bool,
}

/// OpenPGP v4 fingerprint уже разобранного ключа: 20 байт → 40 hex-символов.
fn fingerprint_hex(pub_key: &SignedPublicKey) -> String {
    hex::encode(pub_key.fingerprint().as_bytes())
}

/// Отпечаток ключа из ASCII-armor — любого, не только собственного.
///
/// `OxManager::fingerprint` знает ровно один ключ: наш. А показать человеку
/// надо отпечаток подписанта — сличать-то он будет чужой ключ.
pub fn fingerprint_of_armored(armored_key: &str) -> Result<String, Box<dyn std::error::Error>> {
    let (pub_key, _) = SignedPublicKey::from_string(armored_key)?;
    Ok(fingerprint_hex(&pub_key))
}

/// Публичный ключ из байтов: ASCII-armor или бинарный OpenPGP. gpg по
/// умолчанию выносит `--export` именно бинарём (armor — только с `--armor`),
/// и человек принесёт то, что дала его usual-команда.
pub fn parse_public_key_bytes(bytes: &[u8]) -> Result<SignedPublicKey, Box<dyn std::error::Error>> {
    if let Ok(text) = std::str::from_utf8(bytes) {
        if text.contains("-----BEGIN PGP") {
            let (key, _) = SignedPublicKey::from_string(text)?;
            return Ok(key);
        }
    }
    Ok(SignedPublicKey::from_bytes(bytes)?)
}

/// Секретный ключ из байтов — armor или бинарь, см. [`parse_public_key_bytes`].
pub fn parse_secret_key_bytes(bytes: &[u8]) -> Result<SignedSecretKey, Box<dyn std::error::Error>> {
    if let Ok(text) = std::str::from_utf8(bytes) {
        if text.contains("-----BEGIN PGP") {
            let (key, _) = SignedSecretKey::from_string(text)?;
            return Ok(key);
        }
    }
    Ok(SignedSecretKey::from_bytes(bytes)?)
}

/// Ключ контакта из байтов → armor, готовый к хранилищу. Храним всегда
/// бронёй: сверять ключ вне полосы надо текстом, а не дампом, и TOFU-индекс
/// (`fingerprint_of_armored`) говорит с armor.
///
/// Секретный ключ на этом пути — отказ: чужую секретку импортировать
/// некуда (шифровать на неё нельзя), а свою зовут иначе.
pub fn normalize_public_armor(bytes: &[u8]) -> Result<String, String> {
    match parse_public_key_bytes(bytes) {
        Ok(key) => key
            .to_armored_string(ArmorOptions::default())
            .map_err(|e| format!("не бронится: {e}")),
        Err(e) => {
            if parse_secret_key_bytes(bytes).is_ok() {
                Err("это секретный ключ — для своего /ox import --secret <файл>".to_string())
            } else {
                Err(format!("ключ не читается: {e}"))
            }
        }
    }
}

// ---------------------------------------------------------------------------
// OX Payload (XEP-0373)
// ---------------------------------------------------------------------------

/// Что кладём в `<body/>` зашифрованной станции вместо текста.
///
/// Открытым текст не течёт, а пустой пузырёк выглядел бы потерянным
/// сообщением; тот же приём у XEP-0384 («This message is OMEMO encrypted»).
/// Заодно это предсказуемый якорь для `wait-line:` в симуляции.
pub const ENCRYPTED_STUB_BODY: &str = "This message is OpenPGP-encrypted.";

/// Построить `<openpgp xmlns='urn:xmpp:openpgp:0'>` элемент с payload.
///
/// `payload_bytes` — бинарные OpenPGP данные (например detached-подпись).
pub fn build_ox_element(payload_bytes: &[u8]) -> minidom::Element {
    use base64::Engine;

    let b64 = base64::engine::general_purpose::STANDARD.encode(payload_bytes);
    let inner = format!("<payload xmlns='urn:xmpp:openpgp:0'>{b64}</payload>");
    let inner_elem: minidom::Element = inner.parse().expect("valid OX payload XML");

    let mut outer = minidom::Element::bare("openpgp", xmpp_parsers::ns::OX);
    outer.append_child(inner_elem);
    outer
}

/// Извлечь payload из `<openpgp>` элемента в сообщении.
///
/// Возвращает `Some(decoded_bytes)` если найден валидный `<openpgp>` с payload.
pub fn extract_ox_payload(msg: &xmpp_parsers::message::Message) -> Option<Vec<u8>> {
    for el in &msg.payloads {
        if let Some(blob) = ox_payload_from_element(el) {
            return Some(blob);
        }
    }
    None
}

/// То же для произвольного узла `<openpgp/>`.
///
/// Отдельная функция потому, что архивная реплика (XEP-0313) лежит не в
/// `msg.payloads`, а в дереве `<result/><forwarded/>` — до неё надо дотянуться
/// из извлекателя архива, иначе расшифровка опоздала бы и к показу, и к хранению.
pub fn ox_payload_from_element(el: &minidom::Element) -> Option<Vec<u8>> {
    use base64::Engine;

    if !el.is("openpgp", xmpp_parsers::ns::OX) {
        return None;
    }
    for child in el.children() {
        if child.is("payload", xmpp_parsers::ns::OX) {
            let b64 = child.text();
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(b64.trim())
                .ok()?;
            return Some(bytes);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Разбор `<openpgp>` входящего сообщения
// ---------------------------------------------------------------------------

/// Что лежит в `<openpgp>`: detached-подпись или шифротекст.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OxPayloadKind {
    /// Тег 2 — Signature Packet: подпись под открытым `<body/>`.
    Signature,
    /// Тег 1/3/17/18 — PKESK/SKESK/SEIPD/AEAD: внутри тело сообщения.
    Encrypted,
    /// Не OpenPGP-пакет вовсе (или блок обрезан): разбирать нечего.
    Unknown,
}

/// Классифицировать OpenPGP-блоб по тегу первого пакета (RFC 4880 §4.2).
///
/// «Попробовать декрипт и посмотреть, что выйдет» здесь нельзя: входящая
/// detached-подпись под этим `from` провалилась бы в дешифровку и вылезла
/// `⚠ signature INVALID`, а шифротекст ушёл бы в ленту base64-мусором.
/// Заголовок пакета: бит 7 = 1, бит 6 различает старый формат (тег в битах
/// 5-2) и новый (тег в битах 5-0).
pub fn ox_payload_kind(blob: &[u8]) -> OxPayloadKind {
    let Some(&first) = blob.first() else {
        return OxPayloadKind::Unknown;
    };
    if first & 0x80 == 0 {
        return OxPayloadKind::Unknown;
    }
    let tag = if first & 0x40 != 0 {
        first & 0x3f
    } else {
        (first >> 2) & 0x0f
    };
    match tag {
        2 => OxPayloadKind::Signature,
        1 | 3 | 17 | 18 => OxPayloadKind::Encrypted,
        _ => OxPayloadKind::Unknown,
    }
}

/// Что удалось сделать с `<openpgp>` входящего сообщения.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OxIncoming {
    /// Контейнера нет, или в нём подпись: тело показывают как есть.
    Untouched,
    /// Шифротекст прочитан: в ленту и в историю нести надо `text`, а не `<body/>`.
    Decrypted(OxDecrypted),
    /// Шифротекст не читается; `reason` — человеку в статус, а не в `debug!`.
    Undecryptable(String),
}

/// Расшифровать `<openpgp>` входящего сообщения, если там шифротекст.
///
/// `sender_armor` — ключ автора сообщения (для своей станции — наш собственный:
/// шифруем и подписываем себя сами). Подпись сверяется именно с ним: спека
/// привязывает адрес атрибутами content element, мы привязываем ключом.
///
/// Принимает уже вынутый блоб, а не станс: станции приходят тремя путями
/// (живой, carbon, архив), и у архивной реплики станса как такового нет.
pub fn ox_incoming(blob: &[u8], mgr: &OxManager, sender_armor: Option<&str>) -> OxIncoming {
    if ox_payload_kind(blob) != OxPayloadKind::Encrypted {
        return OxIncoming::Untouched;
    }
    match mgr.decrypt(blob, sender_armor) {
        Ok(plain) => OxIncoming::Decrypted(plain),
        Err(e) => {
            tracing::debug!("OX decrypt failed: {e}");
            OxIncoming::Undecryptable(e.to_string())
        }
    }
}

/// Из уведомления PEP о публичном ключе вынуть (отпечаток, ASCII-armor).
///
/// Станция выглядит так (XEP-0373 §3, узел `urn:xmpp:openpgp:0:public-keys:<fpr>`):
///
/// ```xml
/// <message from='alice@example.org'>
///   <event xmlns='http://jabber.org/protocol/pubsub#event'>
///     <items node='urn:xmpp:openpgp:0:public-keys:<fpr>'>
///       <item id='<fpr>'><openpgp xmlns='urn:xmpp:openpgp:0'>
///         <public-key>-----BEGIN PGP PUBLIC KEY BLOCK-----…</public-key>
///       </openpgp></item>
///     </items>
///   </event>
/// </message>
/// ```
///
/// Это единственный путь, которым ключ собеседника доходит до клиента без
/// запроса с нашей стороны: без него `OxManager::verify` нечего проверять.
///
/// Имя узла отправитель выбирает сам, поэтому возвращаем пару только когда
/// названный в узле отпечаток совпадает с отпечатком самого ключа — иначе в
/// кэш легла бы связка «jid → чужой ключ».
pub fn extract_pep_public_key(msg: &xmpp_parsers::message::Message) -> Option<(String, String)> {
    use xmpp_parsers::ns;

    let prefix = format!("{}:", ns::OX_PUBKEYS);
    for event in &msg.payloads {
        if !event.is("event", ns::PUBSUB_EVENT) {
            continue;
        }
        for items in event.children() {
            if !items.is("items", ns::PUBSUB_EVENT) {
                continue;
            }
            let Some(node) = items.attr("node") else {
                continue;
            };
            let Some(claimed) = node.strip_prefix(&prefix) else {
                continue;
            };
            for item in items.children() {
                if !item.is("item", ns::PUBSUB_EVENT) {
                    continue;
                }
                for key in item.children() {
                    if !key.is("openpgp", ns::OX) {
                        continue;
                    }
                    for pk in key.children() {
                        if !pk.is("public-key", ns::OX) {
                            continue;
                        }
                        let armored = pk.text().trim().to_string();
                        if armored.is_empty() {
                            continue;
                        }
                        match fingerprint_of_armored(&armored) {
                            Ok(actual) if actual.eq_ignore_ascii_case(claimed) => {
                                return Some((actual, armored));
                            }
                            Ok(actual) => tracing::warn!(
                                "OX: узел PEP называет {claimed}, ключ внутри — {actual}; уведомление отброшено"
                            ),
                            Err(e) => tracing::warn!("OX: ключ из уведомления PEP не разобран: {e}"),
                        }
                    }
                }
            }
        }
    }
    None
}

/// Имена узлов `urn:xmpp:openpgp:0:public-keys:<fpr>` из ответа `disco#items`
/// (XEP-0373 §4): так выглядит приглашение забрать ключи собеседника, когда
/// он их опубликовал. Чужие узлы (букмарки, mood, прочие) не интересуют.
pub fn ox_pep_nodes_from_disco_items(query: &minidom::Element) -> Vec<String> {
    if !query.is("query", crate::xep_0363::NS_DISCO_ITEMS) {
        return Vec::new();
    }
    let prefix = format!("{}:", xmpp_parsers::ns::OX_PUBKEYS);
    query
        .children()
        .filter(|item| item.is("item", crate::xep_0363::NS_DISCO_ITEMS))
        .filter_map(|item| item.attr("node"))
        .filter(|node| node.starts_with(&prefix))
        .map(|node| node.to_string())
        .collect()
}

/// Payload для `<iq type='get'>` со списком предметов узла (XEP-0060 §6.5):
/// на PEP адресатом станция идёт самому контакту, сервиса pubsub нет.
pub fn build_pubsub_items_request(node: &str) -> minidom::Element {
    use xmpp_parsers::ns;
    let mut items = minidom::Element::bare("items", ns::PUBSUB);
    items.set_attr(
        minidom::rxml::Namespace::NONE,
        minidom::rxml::xml_ncname!("node").to_owned(),
        node,
    );
    let mut pubsub = minidom::Element::bare("pubsub", ns::PUBSUB);
    pubsub.append_child(items);
    pubsub
}

/// Payload для `<iq type='set'>` публикации ключа (XEP-0373 §4, XEP-0060 §6.4):
///
/// ```xml
/// <pubsub xmlns='http://jabber.org/protocol/pubsub'>
///   <publish node='urn:xmpp:openpgp:0:public-keys:<fpr>'>
///     <item id='<fpr>'><pubkey xmlns='urn:xmpp:openpgp:0'>
///       <data>BASE64(брони ключа)</data></pubkey></item>
///   </publish>
/// </pubsub>
/// ```
///
/// Верхний элемент `<pubsub>` — не украшение: Prosody роутит PEP по ИМЕНИ
/// child-элемента (`module:hook("iq/bare/…pubsub:pubsub")`, mod_pep.lua:306),
/// и голый `<publish>`, который сериализует `Publish` из xmpp_parsers, до
/// обработчика не доходил вовсе — сервер отвечал `service-unavailable`
/// («Unhandled c2s stanza» в debug.log). Симуляция П.31 поймала это на
/// живом Prosody; ручные тесты крейтом `pgp` с обеих сторон — никогда.
///
/// Байты брони едут в `<data>` через base64 — их читает и наша форма
/// `extract_pubsub_public_keys` (ветка `pubkey`), и gpg-пир на той стороне.
pub fn build_pubsub_publish_request(node: &str, fpr: &str, armored: &str) -> minidom::Element {
    use xmpp_parsers::ns;
    use xmpp_parsers::openpgp::{PubKey, PubKeyData};

    let pubkey: minidom::Element = PubKey {
        date: None,
        data: PubKeyData {
            data: armored.as_bytes().to_vec(),
        },
    }
    .into();
    let mut item = minidom::Element::bare("item", ns::PUBSUB);
    item.set_attr(
        minidom::rxml::Namespace::NONE,
        minidom::rxml::xml_ncname!("id").to_owned(),
        fpr,
    );
    item.append_child(pubkey);
    let mut publish = minidom::Element::bare("publish", ns::PUBSUB);
    publish.set_attr(
        minidom::rxml::Namespace::NONE,
        minidom::rxml::xml_ncname!("node").to_owned(),
        node,
    );
    publish.append_child(item);
    let mut pubsub = minidom::Element::bare("pubsub", ns::PUBSUB);
    pubsub.append_child(publish);
    pubsub
}

/// Ключи из ответа на запрос `pubsub items` (XEP-0373 §4). Форматов payload
/// два, и читаем оба. Спековый (§4.1) — base64 в `<pubkey><data/>`:
///
/// ```xml
/// <item id='<fpr>'><pubkey xmlns='urn:xmpp:openpgp:0'>
///   <data>BASE64(байтов ключа)</data></pubkey></item>
/// ```
///
/// и легаси, ходивший до финализации спеки и публикуемый до сих пор (наш
/// же gpg-пир — именно он):
///
/// ```xml
/// <item id='<fpr>'><openpgp xmlns='urn:xmpp:openpgp:0'>
///   <public-key>-----BEGIN PGP PUBLIC KEY BLOCK-----…</public-key>
/// </openpgp></item>
/// ```
///
/// Не прочитай мы спековую форму — спековый собеседник (и собственный узел
/// после публикации, §4.1) оставался бы для нас «контактом без ключей».
/// сверка та же, что в [`extract_pep_public_key`]: названный в узле отпечаток
/// обязан совпасть с отпечатком ключа, иначе в хранилище легла бы связка
/// «jid → чужой ключ».
pub fn extract_pubsub_public_keys(payload: &minidom::Element) -> Vec<(String, String)> {
    use xmpp_parsers::ns;
    let mut found = Vec::new();
    if !payload.is("pubsub", ns::PUBSUB) {
        return found;
    }
    let prefix = format!("{}:", ns::OX_PUBKEYS);
    for items in payload.children() {
        if !items.is("items", ns::PUBSUB) {
            continue;
        }
        let Some(node) = items.attr("node") else {
            continue;
        };
        let Some(claimed) = node.strip_prefix(&prefix) else {
            continue;
        };
        for item in items.children() {
            if !item.is("item", ns::PUBSUB) {
                continue;
            }
            for key in item.children() {
                let armored = if key.is("pubkey", ns::OX) {
                    decode_pubkey_data(key)
                } else if key.is("openpgp", ns::OX) {
                    armor_public_key(key)
                } else {
                    continue;
                };
                let Some(armored) = armored else {
                    continue;
                };
                match fingerprint_of_armored(&armored) {
                    Ok(actual) if actual.eq_ignore_ascii_case(claimed) => {
                        found.push((actual, armored));
                    }
                    Ok(actual) => tracing::warn!(
                        "OX: ответ PEP называет узел {claimed}, ключ внутри — {actual}; ключ отброшен"
                    ),
                    Err(e) => {
                        tracing::warn!("OX: ключ из ответа PEP не разобран: {e}")
                    }
                }
            }
        }
    }
    found
}

/// Содержимое `<data/>` внутри `<pubkey xmlns='urn:xmpp:openpgp:0'>` (§4.1):
/// base64 ключа. Спецификация требует байты RFC 4880 без брони, но баз64 тут
/// кладут и бронированные байты (так публикуем сами) — rPGP и gpg разбирают
/// и то и то, поэтому после декода ключ отдаём как есть.
fn decode_pubkey_data(pubkey: &minidom::Element) -> Option<String> {
    use base64::Engine;
    let b64: String = pubkey
        .children()
        .find(|el| el.is("data", xmpp_parsers::ns::OX))?
        .text()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(&b64)
        .ok()?;
    let text = String::from_utf8(bytes).ok()?;
    let text = text.trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// Текст `<public-key/>` внутри `<openpgp xmlns='urn:xmpp:openpgp:0'>` —
/// armor без base64 (легаси-форма, XEP-0027-рисунка).
fn armor_public_key(openpgp: &minidom::Element) -> Option<String> {
    let text = openpgp
        .children()
        .find(|el| el.is("public-key", xmpp_parsers::ns::OX))?
        .text()
        .trim()
        .to_string();
    (!text.is_empty()).then_some(text)
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Попытаться получить имя пользователя для primary_user_id ключа.
fn whoami() -> Result<String, Box<dyn std::error::Error>> {
    let output = std::process::Command::new("whoami")
        .output()
        .ok()
        .and_then(|o| {
            if o.status.success() {
                String::from_utf8(o.stdout).ok()
            } else {
                None
            }
        })
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "xmpp-tui-user".into());

    let hostname = std::process::Command::new("hostname")
        .output()
        .ok()
        .and_then(|o| {
            if o.status.success() {
                String::from_utf8(o.stdout).ok()
            } else {
                None
            }
        })
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "localhost".into());

    Ok(format!("{output}@{hostname}"))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

/// Свежая пара «отпечаток + ASCII-armor» для тестов соседних модулей: станция
/// уведомления PEP обязана нести настоящий ключ — подставной не разберёт
/// `extract_pep_public_key`, а городить временный каталог и генерировать ключ
/// заново в каждом модуле незачем. Каталог живёт столько же, сколько кэш.
#[cfg(test)]
pub(crate) fn test_public_key() -> (String, String) {
    use std::sync::OnceLock;
    static CACHE: OnceLock<(String, String, tempfile::TempDir)> = OnceLock::new();
    let (fpr, armor, _dir) = CACHE.get_or_init(|| {
        let dir = tempfile::TempDir::with_prefix("xmpp-tui-ox-testpub-").expect("tempdir");
        let mut mgr = OxManager::open_at(dir.path()).expect("OX-менеджер");
        mgr.ensure_key().expect("ключ");
        (
            mgr.fingerprint().expect("отпечаток"),
            mgr.public_key_armored().expect("armor"),
            dir,
        )
    });
    (fpr.clone(), armor.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn open_test_manager(prefix: &str) -> (OxManager, TempDir) {
        let dir = TempDir::with_prefix(format!("xmpp-tui-ox-{prefix}-")).unwrap();
        let path = dir.path().to_path_buf();
        let mgr = OxManager::open_at(&path).expect("open OX manager");
        (mgr, dir)
    }

    #[test]
    fn test_generate_key() {
        let (mut mgr, _dir) = open_test_manager("gen");
        mgr.generate_key().expect("generate key");
        assert!(mgr.secret_key.is_some());
        assert!(mgr.public_key.is_some());
    }

    #[test]
    fn test_key_persistence() {
        let dir = TempDir::with_prefix("xmpp-tui-ox-persist-").unwrap();
        let path = dir.path().to_path_buf();

        let fpr_before;
        {
            let mut mgr = OxManager::open_at(&path).expect("open");
            mgr.generate_key().expect("gen");
            fpr_before = mgr.fingerprint().expect("fingerprint");
        }

        let mgr = OxManager::open_at(&path).expect("reopen");
        assert!(mgr.secret_key.is_some(), "secret key should persist");
        let fpr_after = mgr.fingerprint().expect("fingerprint");
        assert_eq!(fpr_before, fpr_after, "fingerprints should match");
    }

    #[test]
    fn test_public_key_armored() {
        let (mut mgr, _dir) = open_test_manager("armor");
        mgr.generate_key().expect("generate key");

        let armored = mgr.public_key_armored().expect("get armored");
        assert!(
            armored.starts_with("-----BEGIN PGP PUBLIC KEY BLOCK-----"),
            "should start with PGP header: {armored:.50}"
        );
        assert!(
            armored.contains("END PGP PUBLIC KEY BLOCK"),
            "should contain PGP footer"
        );
    }

    /// Экспорт секретки → импорт в свежее хранилище = переезд аккаунта:
    /// отпечаток тот же, диск 0600, и на новый ключ по-прежнему шифруют.
    #[test]
    fn test_import_secret_roundtrip() {
        let (mut mgr, _dir) = open_test_manager("secexp");
        mgr.generate_key().expect("generate key");
        let armor = mgr.secret_key_armored().expect("secret armor");
        assert!(
            armor.starts_with("-----BEGIN PGP PRIVATE KEY BLOCK"),
            "секретка выехала не секреткой: {armor:.50}"
        );

        let (mut other, dir2) = open_test_manager("secimp");
        let fpr = other
            .import_secret_key(armor.as_bytes(), false)
            .expect("импортarmor-секретки");
        assert_eq!(
            fpr,
            mgr.fingerprint().expect("fpr"),
            "отпечаток уехал при переезде"
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir2.path().join("secret.key"))
                .expect("secret.key на диске")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600, "секретка выписана с правами {mode:o}");
        }

        // Переезд полный: менеджер подписывает ввезённым ключом…
        let msg = "переезд".as_bytes();
        let sig = other.sign(msg).expect("подпись ввезённым");
        assert!(
            OxManager::verify(&mgr.public_key_armored().expect("armor"), msg, &sig)
                .expect("верификация"),
            "подпись новым менеджером не сходит со старой публичной"
        );
        // …и на его публичную ключ шифруют, а читает — ввезённая секретка.
        let blob = mgr
            .encrypt(&other.public_key_armored().expect("armor"), "переезд")
            .expect("шифрование");
        assert_eq!(
            other.decrypt(&blob, None).expect("дешифровка").text,
            "переезд"
        );

        // И на диске осело то, что в памяти.
        let reopened = OxManager::open_at(dir2.path()).expect("reopen");
        assert_eq!(reopened.fingerprint().expect("fpr"), fpr);
    }

    /// gpg без `--armor` выносит бинарный OpenPGP — его тоже принимаем.
    #[test]
    fn test_import_secret_accepts_binary() {
        let (mut src, _dir) = open_test_manager("binsec");
        src.generate_key().expect("generate key");
        let armor = src.secret_key_armored().expect("armor");
        use pgp::ser::Serialize as _;
        let (sk, _) = SignedSecretKey::from_string(&armor).expect("расбронировать");
        let bytes = sk.to_bytes().expect("сериализовать");

        let (mut dst, _dir2) = open_test_manager("binin");
        let fpr = dst.import_secret_key(&bytes, false).expect("бинарь принят");
        assert_eq!(fpr, src.fingerprint().expect("fpr"));
    }

    /// Перезапись ДРУГОГО ключа — только `--force`; отказ ничего не трогает,
    /// а свой же ключ — молчаливый no-op (повторный экспорт-импорт легален).
    #[test]
    fn test_import_secret_requires_force() {
        let (mut a, _da) = open_test_manager("fca");
        a.generate_key().expect("gen a");
        let (mut b, _db) = open_test_manager("fcb");
        b.generate_key().expect("gen b");
        let fpr_b = b.fingerprint().expect("fpr b");
        let armor_a = a.secret_key_armored().expect("armor a");

        let err = b
            .import_secret_key(armor_a.as_bytes(), false)
            .expect_err("чужая секретка без --force обязана отказывать");
        assert!(
            err.to_string().contains("--force"),
            "отказ не про перезапись: {err}"
        );
        assert_eq!(
            b.fingerprint().expect("fpr b"),
            fpr_b,
            "отказ обязан оставить прежний ключ"
        );

        assert_eq!(
            b.import_secret_key(armor_a.as_bytes(), true)
                .expect("с --force проходит"),
            a.fingerprint().expect("fpr a")
        );
        assert_eq!(
            b.fingerprint().expect("fpr b"),
            a.fingerprint().expect("fpr a"),
            "менеджер обязан переключиться на ввезённый ключ"
        );

        let armor_b = b.secret_key_armored().expect("armor b");
        assert_eq!(
            b.import_secret_key(armor_b.as_bytes(), false)
                .expect("тот же ключ — не перезапись"),
            b.fingerprint().expect("fpr b"),
            "повторный импорт своего ключа обязан быть тихим no-op"
        );
    }

    /// Чужой публичный ключ приходит откуда угодно и в любом виде; секретный
    /// на этом пути — отказ с подсказкой, мусор — честная ошибка чтения.
    #[test]
    fn test_normalize_public_armor() {
        let (mut mgr, _dir) = open_test_manager("norm");
        mgr.generate_key().expect("generate key");
        let armor = mgr.public_key_armored().expect("armor");
        let fpr = mgr.fingerprint().expect("fpr");

        assert_eq!(
            fingerprint_of_armored(&normalize_public_armor(armor.as_bytes()).expect("armor"))
                .expect("fpr брони"),
            fpr
        );

        use pgp::ser::Serialize as _;
        let (pk, _) = SignedPublicKey::from_string(&armor).expect("расбронировать");
        let bin = pk.to_bytes().expect("сериализовать");
        assert_eq!(
            fingerprint_of_armored(&normalize_public_armor(&bin).expect("бинарь")).expect("fpr"),
            fpr
        );

        let secret = mgr.secret_key_armored().expect("secret armor");
        let err = normalize_public_armor(secret.as_bytes()).expect_err("секретка — отказ");
        assert!(
            err.contains("секретный"),
            "отказ не объясняет подмену: {err}"
        );
        assert!(
            normalize_public_armor("не ключ вовсе".as_bytes()).is_err(),
            "мусор не обязан притворяться ключом"
        );
    }

    #[test]
    fn test_sign_and_verify() {
        let (mut mgr, _dir) = open_test_manager("sign");
        mgr.generate_key().expect("generate key");

        let data = b"Hello, XMPP!";
        let signature = mgr.sign(data).expect("sign");

        let pub_armored = mgr.public_key_armored().expect("get armored");
        let valid = OxManager::verify(&pub_armored, data, &signature).expect("verify");
        assert!(valid, "signature should verify");
    }

    #[test]
    fn test_verify_wrong_data() {
        let (mut mgr, _dir) = open_test_manager("wrong");
        mgr.generate_key().expect("generate key");

        let data = b"Hello, XMPP!";
        let signature = mgr.sign(data).expect("sign");

        let pub_armored = mgr.public_key_armored().expect("get armored");
        let valid = OxManager::verify(&pub_armored, b"Wrong data", &signature).expect("verify");
        assert!(!valid, "signature should NOT verify wrong data");
    }

    #[test]
    fn test_ox_build_and_extract() {
        let (mut mgr, _dir) = open_test_manager("ox_payload");
        mgr.generate_key().expect("generate key");

        let data = b"Signed body";
        let sig = mgr.sign(data).expect("sign");

        let elem = build_ox_element(&sig);

        // Создаём сообщение с этим элементом
        use std::str::FromStr;
        use xmpp_parsers::jid::Jid;
        use xmpp_parsers::message::Message;
        let to = Jid::from_str("friend@example.org").unwrap();
        let mut msg = Message::new(Some(to));
        msg.payloads.push(elem);

        let extracted = extract_ox_payload(&msg);
        assert!(extracted.is_some(), "should extract payload");
        assert_eq!(extracted.unwrap(), sig, "payload should match signature");
    }

    #[test]
    fn test_ox_extract_no_payload() {
        use std::str::FromStr;
        use xmpp_parsers::jid::Jid;
        use xmpp_parsers::message::Message;
        let to = Jid::from_str("friend@example.org").unwrap();
        let msg = Message::new(Some(to));
        assert!(
            extract_ox_payload(&msg).is_none(),
            "no OX should return None"
        );
    }

    #[test]
    fn test_ensure_key_generates() {
        let (mut mgr, _dir) = open_test_manager("ensure");
        mgr.ensure_key().expect("ensure key");
        assert!(mgr.secret_key.is_some(), "ensure should generate keys");
    }

    #[test]
    fn test_fingerprint_format() {
        let (mut mgr, _dir) = open_test_manager("fpr");
        mgr.generate_key().expect("generate key");
        let fpr = mgr.fingerprint().expect("fingerprint");
        // V4 fingerprint is 20 bytes = 40 hex chars
        assert_eq!(fpr.len(), 40, "fingerprint should be 40 hex chars");
        assert!(fpr.chars().all(|c| c.is_ascii_hexdigit()), "should be hex");
    }

    /// Пустой `XDG_CONFIG_HOME` = отсутствующий. Иначе ключи OpenPGP
    /// генерировались в `xmpp-tui/openpgp` внутри текущей директории:
    /// идентичность молча начиналась заново при каждом запуске из нового
    /// каталога.
    #[test]
    fn test_openpgp_dir_ignores_an_empty_xdg_config_home() {
        let _env = crate::EnvGuard::lock();
        let saved_xdg = std::env::var("XDG_CONFIG_HOME").ok();
        let saved_home = std::env::var("HOME").ok();
        std::env::set_var("XDG_CONFIG_HOME", "");
        std::env::set_var("HOME", "/home/tester");

        assert_eq!(
            crate::paths::openpgp_dir("sss@example.org").unwrap(),
            std::path::PathBuf::from("/home/tester/.config/xmpp-tui/sss@example.org/openpgp"),
            "пустой XDG_CONFIG_HOME не обязан делать путь относительным"
        );

        if let Some(v) = saved_xdg {
            std::env::set_var("XDG_CONFIG_HOME", v);
        } else {
            std::env::remove_var("XDG_CONFIG_HOME");
        }
        if let Some(v) = saved_home {
            std::env::set_var("HOME", v);
        } else {
            std::env::remove_var("HOME");
        }
    }

    /// Ключевые пары двух аккаунтов не имеют права лежать в одной папке:
    /// подпись сообщения чужим профилем — это не «общий keyring», а чужая
    /// идентичность, которую второй клиент выдал бы за свою.
    #[test]
    fn test_ключи_openpgp_двух_аккаунтов_лежат_раздельно() {
        let _env = crate::EnvGuard::lock();
        let base = TempDir::with_prefix("xmpp-tui-ox-accounts-").expect("tempdir");
        let saved_xdg = std::env::var_os("XDG_CONFIG_HOME");
        std::env::set_var("XDG_CONFIG_HOME", base.path());

        let first = OxManager::open_for("sss@example.org").expect("key store первого");
        let second = OxManager::open_for("boss@example.org").expect("key store второго");

        assert_eq!(
            first.dir,
            base.path()
                .join("xmpp-tui")
                .join("sss@example.org")
                .join("openpgp"),
            "папка ключей обязана зваться JID'ом аккаунта: {:?}",
            first.dir
        );
        assert_ne!(
            first.dir, second.dir,
            "папки ключей обязаны различаться: {:?} vs {:?}",
            first.dir, second.dir
        );

        match saved_xdg {
            Some(v) => std::env::set_var("XDG_CONFIG_HOME", v),
            None => std::env::remove_var("XDG_CONFIG_HOME"),
        }
    }

    /// Станция уведомления PEP о публичном ключе (XEP-0373 §3): именно так к
    /// нам приезжает ключ собеседника.
    fn pep_key_notification(fpr: &str, armored: &str) -> xmpp_parsers::message::Message {
        use std::str::FromStr;
        use xmpp_parsers::jid::Jid;
        use xmpp_parsers::message::Message;
        let xml = format!(
            "<event xmlns='{ev}'><items node='{node}:{fpr}'><item id='{fpr}'>\
             <openpgp xmlns='{ox}'><public-key>{armored}</public-key></openpgp>\
             </item></items></event>",
            ev = xmpp_parsers::ns::PUBSUB_EVENT,
            node = xmpp_parsers::ns::OX_PUBKEYS,
            ox = xmpp_parsers::ns::OX,
        );
        let mut msg = Message::new(Some(Jid::from_str("alice@example.org").unwrap()));
        msg.payloads
            .push(xml.parse::<minidom::Element>().expect("станция PEP"));
        msg
    }

    /// Ключа собеседника больше неоткуда взять, кроме этого уведомления. Его не
    /// разбирал никто: `ox_key_cache` пустел навсегда, `OxManager::verify` не
    /// звался ни разу, а строка «🔑 … signed» в статус-буфере была недостижима.
    #[test]
    fn test_pep_key_notification_is_parsed() {
        let (mut mgr, _dir) = open_test_manager("pep");
        mgr.ensure_key().expect("ключ");
        let armored = mgr.public_key_armored().expect("armored");
        let fpr = mgr.fingerprint().expect("fingerprint");

        let msg = pep_key_notification(&fpr, &armored);
        let (node_fpr, key) =
            extract_pep_public_key(&msg).expect("уведомление PEP о ключе обязано разбираться");
        assert_eq!(node_fpr, fpr, "отпечаток узла и есть ключ разговора");
        // Armor из `public_key_armored` заканчивается переводом строки, а
        // содержимое XML-узла тримается: сервер вправе обернуть его как хочет.
        assert_eq!(key, armored.trim(), "armor обязан дойти без изменений");
    }

    /// Имя узла PEP отправитель называет сам. Если обещанный отпечаток не
    /// совпадает с ключом внутри, связке «jid → ключ» доверять нельзя.
    #[test]
    fn test_pep_notification_naming_another_fingerprint_is_refused() {
        let (mut mgr, _dir) = open_test_manager("peplie");
        mgr.ensure_key().expect("ключ");
        let armored = mgr.public_key_armored().expect("armored");
        let msg = pep_key_notification("0000000000000000000000000000000000000000", &armored);
        assert!(
            extract_pep_public_key(&msg).is_none(),
            "узел обещает один отпечаток, а ключ несёт другой"
        );
    }

    /// disco#items собеседника (XEP-0373 §4) — указатель, откуда брать ключи.
    /// Узлы прочего PEP-добра (букмарки, mood) к ключам отношения не имеют.
    #[test]
    fn disco_items_отдаёт_узлы_ключей_и_только_их() {
        let query: minidom::Element = format!(
            "<query xmlns='{disco}'>\
             <item jid='alice@example.org' node='{node}:AAAA' name='Public Key'/>\
             <item jid='alice@example.org' node='org.xmpp.pep.bookmarks' name='Bookmarks'/>\
             <item jid='alice@example.org' node='{node}:BBBB'/>\
             <item jid='alice@example.org' name='без узла'/>\
             </query>",
            disco = crate::xep_0363::NS_DISCO_ITEMS,
            node = xmpp_parsers::ns::OX_PUBKEYS,
        )
        .parse()
        .expect("disco#items");
        assert_eq!(
            ox_pep_nodes_from_disco_items(&query),
            vec![
                format!("{}:AAAA", xmpp_parsers::ns::OX_PUBKEYS),
                format!("{}:BBBB", xmpp_parsers::ns::OX_PUBKEYS),
            ],
            "узел ключа обязан узнаваться по префиксу, порядок — сервера"
        );
    }

    #[test]
    fn disco_info_а_не_items_узлов_не_даёт() {
        let other: minidom::Element = "<query xmlns='http://jabber.org/protocol/disco#info'/>"
            .parse()
            .expect("disco#info");
        assert!(
            ox_pep_nodes_from_disco_items(&other).is_empty(),
            "ответ в чужом пространстве имён — не список узлов"
        );
    }

    #[test]
    fn запрос_items_строится_с_узлом() {
        let el = build_pubsub_items_request("urn:xmpp:openpgp:0:public-keys:AA");
        assert!(el.is("pubsub", xmpp_parsers::ns::PUBSUB));
        let items = el.children().next().expect("<items/>");
        assert!(items.is("items", xmpp_parsers::ns::PUBSUB));
        assert_eq!(items.attr("node"), Some("urn:xmpp:openpgp:0:public-keys:AA"));
    }

    /// Ответ на запрос items — те же `<item><openpgp><public-key>`, что и в
    /// уведомлении, только в пространстве имён `pubsub`, а не `pubsub#event`.
    fn items_result(node_fpr: &str, item_id: &str, armored: &str) -> minidom::Element {
        format!(
            "<pubsub xmlns='{ps}'><items node='{node}:{node_fpr}'>\
             <item id='{item_id}'><openpgp xmlns='{ox}'>\
             <public-key>{armored}</public-key></openpgp></item>\
             </items></pubsub>",
            ps = xmpp_parsers::ns::PUBSUB,
            node = xmpp_parsers::ns::OX_PUBKEYS,
            ox = xmpp_parsers::ns::OX,
        )
        .parse()
        .expect("ответ pubsub items")
    }

    /// Второй путь, которым ключ доходит до нас: не пуш-уведомление, а наш
    /// запрос (`/ox fetch`, шаг 5). Сверка отпечатка здесь обязана быть той же
    /// — имя узла выбирает отправитель.
    #[test]
    fn ответ_items_с_настоящим_ключом_принимается() {
        let (fpr, armored) = test_public_key();
        let keys = extract_pubsub_public_keys(&items_result(&fpr, &fpr, &armored));
        assert_eq!(keys.len(), 1, "ключ из своего узла принимается");
        assert_eq!(keys[0].0, fpr);
        assert_eq!(keys[0].1, armored.trim(), "armor обязан дойти без изменений");
    }

    #[test]
    fn ответ_items_с_чужим_отпечатком_в_узле_отвергается() {
        let (_fpr, armored) = test_public_key();
        let fake = "0".repeat(40);
        assert!(
            extract_pubsub_public_keys(&items_result(&fake, &fake, &armored)).is_empty(),
            "узел обещает один отпечаток, а ключ несёт другой — связке верить нельзя"
        );
    }

    #[test]
    fn ответ_items_без_открытого_ключа_пуст() {
        let empty: minidom::Element = format!(
            "<pubsub xmlns='{ps}'><items node='{node}:AAAA'/></pubsub>",
            ps = xmpp_parsers::ns::PUBSUB,
            node = xmpp_parsers::ns::OX_PUBKEYS,
        )
        .parse()
        .expect("пустые items");
        assert!(extract_pubsub_public_keys(&empty).is_empty());
    }

    /// Публикация (§4.1) обязана приходить в обёртке `<pubsub>`: Prosody
    /// роутит PEP по ИМЕНИ child-элемента, и голый `<publish>` из
    /// xmpp_parsers до mod_pep не доходил — сервер отвечал error, а клиент
    /// три прогона рапортовал «published». Плюс замкнутый круг: опубликованное
    /// обязаны читать мы сами (себя и любой спековый клиент).
    #[test]
    fn запрос_publish_оборачивается_в_pubsub_и_читается_нашим_экстрактором() {
        let (fpr, armored) = test_public_key();
        let node = format!("{}:{fpr}", xmpp_parsers::ns::OX_PUBKEYS);
        let el = build_pubsub_publish_request(&node, &fpr, &armored);
        assert!(
            el.is("pubsub", xmpp_parsers::ns::PUBSUB),
            "верхний элемент обязан быть <pubsub/> — по нему роутит Prosody"
        );
        let publish = el
            .children()
            .find(|c| c.is("publish", xmpp_parsers::ns::PUBSUB))
            .expect("<publish/> внутри <pubsub/>");
        assert_eq!(publish.attr("node"), Some(node.as_str()));
        let item = publish
            .children()
            .find(|c| c.is("item", xmpp_parsers::ns::PUBSUB))
            .expect("<item/> внутри <publish/>");
        assert_eq!(item.attr("id"), Some(fpr.as_str()));
        let pubkey = item
            .children()
            .find(|c| c.is("pubkey", xmpp_parsers::ns::OX))
            .expect("<pubkey/> (§4.1) внутри <item/>");
        let data = pubkey
            .children()
            .find(|c| c.is("data", xmpp_parsers::ns::OX))
            .expect("<data/> внутри <pubkey/>");
        // minidom не умеет сериализацию, так что ответ сервера собираем из
        // payload, который построил билдер: проверка честнее, чем свой же
        // захардкоженный XML — экстрактор читает то, что положил билдер.
        let wrapped: minidom::Element = format!(
            "<pubsub xmlns='{ps}'><items node='{node}'>\
             <item id='{fpr}'><pubkey xmlns='{ox}'><data>{}</data></pubkey></item>\
             </items></pubsub>",
            data.text().trim(),
            ps = xmpp_parsers::ns::PUBSUB,
            ox = xmpp_parsers::ns::OX,
        )
        .parse()
        .expect("ответ items с нашим publish-предметом");
        let keys = extract_pubsub_public_keys(&wrapped);
        assert_eq!(
            keys.len(),
            1,
            "что публикуем, то обязаны читать обратно — иначе узел мёртв для всех"
        );
        assert_eq!(keys[0].0, fpr);
        assert_eq!(keys[0].1, armored.trim());
    }

    /// Спековая форма §4.1 обязана читаться: иначе Gajim/Converse — «контакты
    /// без ключей», и даже собственный узел после публикации.
    #[test]
    fn ответ_items_в_форме_pubkey_data_принимается() {
        let (fpr, armored) = test_public_key();
        use base64::Engine;
        let b64 = base64::engine::general_purpose::STANDARD.encode(armored.as_bytes());
        let el: minidom::Element = format!(
            "<pubsub xmlns='{ps}'><items node='{node}:{fpr}'>\
             <item id='{fpr}'><pubkey xmlns='{ox}'><data>{b64}</data></pubkey></item>\
             </items></pubsub>",
            ps = xmpp_parsers::ns::PUBSUB,
            node = xmpp_parsers::ns::OX_PUBKEYS,
            ox = xmpp_parsers::ns::OX,
        )
        .parse()
        .expect("ответ items в форме §4.1");
        let keys = extract_pubsub_public_keys(&el);
        assert_eq!(keys.len(), 1, "форма §4.1 обязана читаться");
        assert_eq!(keys[0].0, fpr);
        assert_eq!(keys[0].1, armored.trim(), "armor обязан дойти без изменений");
    }

    /// Имя узла выбирает отправитель — сверка отпечатка обязана стоять и на
    /// спековой ветке, иначе связка «jid → чужой ключ» легализуется через
    /// `<pubkey>`.
    #[test]
    fn ответ_items_в_форме_pubkey_data_с_чужим_отпечатком_отвергается() {
        let (_fpr, armored) = test_public_key();
        use base64::Engine;
        let b64 = base64::engine::general_purpose::STANDARD.encode(armored.as_bytes());
        let fake = "0".repeat(40);
        let el: minidom::Element = format!(
            "<pubsub xmlns='{ps}'><items node='{node}:{fake}'>\
             <item id='{fake}'><pubkey xmlns='{ox}'><data>{b64}</data></pubkey></item>\
             </items></pubsub>",
            ps = xmpp_parsers::ns::PUBSUB,
            node = xmpp_parsers::ns::OX_PUBKEYS,
            ox = xmpp_parsers::ns::OX,
        )
        .parse()
        .expect("ответ items с подменённым узлом");
        assert!(
            extract_pubsub_public_keys(&el).is_empty(),
            "узел обещает один отпечаток, ключ несёт другой — доверять нельзя"
        );
    }

    /// Показать человеку надо отпечаток подписанта, а не свой собственный:
    /// сличать-то он будет чужой ключ. `OxManager::fingerprint` знает только
    /// свой, поэтому для чужого нужен отдельный вход.
    #[test]
    fn test_a_fingerprint_can_be_taken_from_any_key() {
        let (mut mine, _d1) = open_test_manager("ownfpr");
        let (mut theirs, _d2) = open_test_manager("theirs");
        mine.ensure_key().expect("мой");
        theirs.ensure_key().expect("чужой");
        let their_armor = theirs.public_key_armored().expect("armored");
        assert_eq!(
            fingerprint_of_armored(&their_armor).expect("их отпечаток"),
            theirs.fingerprint().expect("эталон"),
            "отпечаток обязан принадлежать ключу, а не наблюдателю"
        );
        assert_ne!(
            fingerprint_of_armored(&their_armor).unwrap(),
            mine.fingerprint().unwrap(),
            "свой отпечаток, приписанный чужой подписи — это подмена"
        );
    }

    // -----------------------------------------------------------------------
    // Права секретного ключа
    // -----------------------------------------------------------------------

    /// `secret.key` несёт Ed25519-материал без пароля: подпись идёт
    /// `Password::empty()`, генерация — без passphrase. Под обычной umask 022
    /// `fs::write` создаёт файл 0644, и прочесть ключ может любой, у кого есть
    /// аккаунт на этой машине: он подпишет сообщения от имени пользователя и
    /// расшифрует адресованные ему. `secrets.enc` от этого уже защищён, ключ — нет.
    #[cfg(unix)]
    #[test]
    fn test_the_secret_key_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let (mut mgr, _dir) = open_test_manager("perms");
        mgr.ensure_key().expect("ключ");

        let mode = std::fs::metadata(mgr.dir.join("secret.key"))
            .expect("secret.key")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "секретный ключ создан world-readable");
    }

    /// Ключ, созданный прежней версией, сам не чинится: `generate_key` больше не
    /// вызывается, а `load_keys` файла не переписывает. Без правки при открытии
    /// 0644 пережил бы обновление клиента бесконечно.
    #[cfg(unix)]
    #[test]
    fn test_an_old_loose_secret_key_is_tightened_on_open() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::with_prefix("xmpp-tui-ox-permsfix-").unwrap();
        let path = dir.path().to_path_buf();
        {
            let mut mgr = OxManager::open_at(&path).expect("open");
            mgr.ensure_key().expect("gen");
            std::fs::set_permissions(
                path.join("secret.key"),
                std::fs::Permissions::from_mode(0o644),
            )
            .unwrap();
        }

        let mgr = OxManager::open_at(&path).expect("reopen");
        let mode = std::fs::metadata(path.join("secret.key"))
            .expect("secret.key")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "права не починены при открытии хранилища");
        assert!(mgr.secret_key().is_some(), "ключ обязан остаться читаемым");
    }

    // -----------------------------------------------------------------------
    // Шифрование (XEP-0373 §3, `<signcrypt/>`)
    // -----------------------------------------------------------------------

    /// Менеджер с уже созданным ключом — шифрование без ключа тестится отдельно.
    fn keyed(prefix: &str) -> (OxManager, TempDir) {
        let (mut mgr, dir) = open_test_manager(prefix);
        mgr.ensure_key().expect("ключ");
        (mgr, dir)
    }

    #[test]
    fn test_encrypted_body_reaches_the_recipient_intact() {
        let (alice, _da) = keyed("enc-alice");
        let (bob, _db) = keyed("enc-bob");
        let alice_armor = alice.public_key_armored().expect("armor alice");
        let alice_fpr = alice.fingerprint().expect("fpr alice");

        let blob = alice
            .encrypt(&bob.public_key_armored().expect("armor bob"), "привет, Боб")
            .expect("шифрование");

        // «Шифрование», которое оставляет текст в стансе, — не шифрование.
        let needle = "привет, Боб".as_bytes();
        assert!(
            !blob.windows(needle.len()).any(|w| w == needle),
            "открытый текст угадывается в шифротексте"
        );

        let got = bob
            .decrypt(&blob, Some(&alice_armor))
            .expect("дешифровка адресатом");
        assert_eq!(got.text, "привет, Боб");
        assert!(
            got.signature_ok,
            "подпись обязана сходиться с ключом отправителя"
        );
        assert_eq!(
            got.signer.as_deref(),
            Some(alice_fpr.as_str()),
            "ленте показывают отпечаток подписанта, а не наблюдателя"
        );
    }

    /// XEP-0373 §3: signcrypt SHOULD быть зашифрован и себе. Без этого
    /// carbon-копия собственной станции и её же запись в истории достаются
    /// кому угодно, кроме меня.
    #[test]
    fn test_the_sender_can_read_its_own_ciphertext() {
        let (alice, _da) = keyed("enc-self");
        let (bob, _db) = keyed("enc-peer");
        let alice_armor = alice.public_key_armored().expect("armor");

        let blob = alice.encrypt(&bob.public_key_armored().expect("armor"), "эхо").unwrap();
        let got = alice
            .decrypt(&blob, Some(&alice_armor))
            .expect("отправитель обязан читать своё же сообщение");
        assert_eq!(got.text, "эхо");
        assert!(got.signature_ok);
    }

    #[test]
    fn test_a_stranger_cannot_read_it() {
        let (alice, _da) = keyed("enc-s-alice");
        let (bob, _db) = keyed("enc-s-bob");
        let (carol, _dc) = keyed("enc-s-carol");

        let blob = alice.encrypt(&bob.public_key_armored().unwrap(), "секрет").unwrap();
        assert!(
            carol.decrypt(&blob, None).is_err(),
            "посторонний ключ распаковал чужое сообщение"
        );
    }

    /// SEIPD несёт пакет целостности: битый шифротекст обязан быть отвергнут, а
    /// не выдать мусор, который лента покажет как «сообщение от собеседника».
    #[test]
    fn test_tampered_ciphertext_is_rejected() {
        let (alice, _da) = keyed("enc-tamper-alice");
        let (bob, _db) = keyed("enc-tamper-bob");
        let mut blob = alice
            .encrypt(&bob.public_key_armored().unwrap(), "не трогать")
            .unwrap();
        let mid = blob.len() / 2;
        blob[mid] ^= 0xff;
        assert!(
            bob.decrypt(&blob, None).is_err(),
            "изменённый шифротекст прошёл как настоящий"
        );
    }

    /// Тот же signcrypt, что ставит в эфир `encrypt`, но с ZIP-сжатием — ровно
    /// так пишет GnuPG по умолчанию. Прогон П.31: ответ живого gpg-пира читался
    /// как мусор («stream did not contain valid UTF-8»), потому что rPGP 0.21
    /// не распаковывает сам — распаковку обязан вызвать читающий.
    fn signcrypt_compressed(from: &OxManager, to_armor: &str, text: &str) -> Vec<u8> {
        use pgp::composed::MessageBuilder;
        use pgp::crypto::sym::SymmetricKeyAlgorithm;
        use pgp::types::CompressionAlgorithm;

        let secret = from.secret_key.as_ref().expect("секрет отправителя");
        let mine = from.public_key.as_ref().expect("публичный отправителя");
        let (theirs, _) = SignedPublicKey::from_string(to_armor).expect("ключ получателя");
        let mut builder = MessageBuilder::from_bytes("", text.as_bytes().to_vec())
            .seipd_v1(OsRng, SymmetricKeyAlgorithm::AES128);
        builder.compression(CompressionAlgorithm::ZIP);
        builder
            .encrypt_to_key(OsRng, theirs.public_subkeys.last().expect("подключ получателя"))
            .expect("шифрование получателю");
        builder
            .encrypt_to_key(OsRng, mine.public_subkeys.last().expect("мой подключ"))
            .expect("шифрование себе");
        builder.sign(&secret.primary_key, Password::empty(), HashAlgorithm::Sha256);
        builder.to_vec(OsRng).expect("сборка")
    }

    #[test]
    fn test_compressed_signcrypt_from_another_implementation_is_readable() {
        let (alice, _da) = keyed("enc-zip-alice");
        let (bob, _db) = keyed("enc-zip-bob");
        let alice_armor = alice.public_key_armored().expect("armor");

        let blob = signcrypt_compressed(
            &alice,
            &bob.public_key_armored().expect("armor"),
            "сжато, подписано — и всё равно читается",
        );
        let got = bob
            .decrypt(&blob, Some(&alice_armor))
            .expect("сжатый signcrypt не читается");
        assert_eq!(got.text, "сжато, подписано — и всё равно читается");
        assert!(got.signature_ok, "подпись сжатого сообщения не сошлась");
    }

    /// Ключ собеседника в кэше — единственный якорь «это написал он». Если
    /// подпись собрана другим ключом, текст всё равно прочитается (он адресован
    /// мне), но ⚠ обязано встать: без этого MITM, приславший зашифрованное от
    /// своего имени, выглядел бы как собеседник.
    #[test]
    fn test_a_signature_from_another_key_is_flagged() {
        let (mallory, _dm) = keyed("enc-wrong-mallory");
        let (bob, _db) = keyed("enc-wrong-bob");
        let (carol, _dc) = keyed("enc-wrong-carol");

        let blob = mallory
            .encrypt(&bob.public_key_armored().unwrap(), "я — не Малory")
            .unwrap();
        let got = bob
            .decrypt(&blob, Some(&carol.public_key_armored().unwrap()))
            .expect("текст адресован мне и читается");
        assert!(!got.signature_ok, "чужая подпись не должна сходиться");
    }

    #[test]
    fn test_empty_multiline_and_long_bodies_survive() {
        let (alice, _da) = keyed("enc-shape-alice");
        let (bob, _db) = keyed("enc-shape-bob");
        let armor = bob.public_key_armored().unwrap();

        for text in [
            "",
            "🔑 эмодзи и ⚠ предупреждения",
            "первая строка\nвторая строка\tи таб",
            &"длинное тело ".repeat(500),
        ] {
            let blob = alice.encrypt(&armor, text).expect("шифрование");
            let got = bob.decrypt(&blob, None).expect("дешифровка");
            assert_eq!(got.text, text, "тело исказилось при round-trip");
        }
    }

    /// Detached-подпись (её шлют все версии клиента и все входящие без
    /// шифрования) — не шифротекст. Если бы `decrypt` её «распаковывал»,
    /// входящая подпись ушла бы в ленту base64-мусором вместо текста.
    #[test]
    fn test_a_detached_signature_is_not_readable_as_ciphertext() {
        let (alice, _da) = keyed("enc-detached-alice");
        let (bob, _db) = keyed("enc-detached-bob");
        let sig = alice.sign("просто подпись".as_bytes()).expect("подпись");
        assert!(
            bob.decrypt(&sig, None).is_err(),
            "detached-подпись притворилась шифротекстом"
        );
    }

    /// ОX выключен или ключ не создан — `encrypt` обязан ответить ошибкой,
    /// а не паникой: вызов идёт из пути отправки сообщения.
    #[test]
    fn test_encrypting_without_own_or_their_key_fails_loudly() {
        let (bare, _d) = open_test_manager("enc-nokey");
        let (bob, _db) = keyed("enc-nokey-peer");
        let armor = bob.public_key_armored().unwrap();
        assert!(bare.encrypt(&armor, "текст").is_err(), "нет своего ключа");

        let (alice, _da) = keyed("enc-badarmor");
        assert!(
            alice.encrypt("не бронированный ключ", "текст").is_err(),
            "нераспарсившийся armor собеседника не должен проходить"
        );
    }

    // -----------------------------------------------------------------------
    // «Подпись или шифротекст?» и входящий путь
    // -----------------------------------------------------------------------

    /// Станс, как он приходит по сети: заглушка в `<body/>` + `<openpgp>`.
    fn ox_message(blob: &[u8]) -> xmpp_parsers::message::Message {
        use std::str::FromStr;
        use xmpp_parsers::jid::Jid;
        use xmpp_parsers::message::Message;
        let mut msg = Message::new(Some(Jid::from_str("peer@example.org").unwrap()));
        msg.bodies
            .insert(Default::default(), "This message is OpenPGP-encrypted.".into());
        msg.payloads.push(build_ox_element(blob));
        msg
    }

    /// Боевой путь целиком: вынуть блоб из станса и разобрать его — иначе
    /// тест проверял бы дешифровку в отрыве от извлекателя.
    fn open_in(
        msg: &xmpp_parsers::message::Message,
        mgr: &OxManager,
        armor: Option<&str>,
    ) -> OxIncoming {
        let blob = extract_ox_payload(msg).expect("в стансе есть <openpgp>");
        ox_incoming(&blob, mgr, armor)
    }

    #[test]
    fn test_a_signature_and_a_ciphertext_are_told_apart_by_their_packet_tag() {
        let (alice, _da) = keyed("kind-alice");
        let (bob, _db) = keyed("kind-bob");
        let sig = alice.sign("тело".as_bytes()).expect("подпись");
        let enc = alice.encrypt(&bob.public_key_armored().unwrap(), "тело").unwrap();

        assert_eq!(ox_payload_kind(&sig), OxPayloadKind::Signature);
        assert_eq!(ox_payload_kind(&enc), OxPayloadKind::Encrypted);
        let junk: Vec<&[u8]> = vec![&[], &[0x00], b"junk", "мусор".as_bytes()];
        for case in junk {
            assert_eq!(
                ox_payload_kind(case),
                OxPayloadKind::Unknown,
                "мусор не обязан притвораться OpenPGP"
            );
        }
    }

    #[test]
    fn test_incoming_ciphertext_arrives_as_plaintext() {
        let (alice, _da) = keyed("in-alice");
        let (bob, _db) = keyed("in-bob");
        let alice_armor = alice.public_key_armored().unwrap();
        let blob = alice
            .encrypt(&bob.public_key_armored().unwrap(), "тайное тело")
            .unwrap();

        match open_in(&ox_message(&blob), &bob, Some(&alice_armor)) {
            OxIncoming::Decrypted(d) => {
                assert_eq!(d.text, "тайное тело");
                assert!(d.signature_ok);
            }
            other => panic!("шифротекст не расшифровался: {other:?}"),
        }
    }

    /// Подписанные сообщения шлют все, кто поддерживает OX. Если бы классификатор
    /// принял подпись за шифротекст, каждое такое сообщение получило бы
    /// `⚠ signature INVALID` вместо 🔑 — ровно тот ложный флаг, из-за которого
    /// верификации перестают доверять.
    #[test]
    fn test_incoming_signature_is_left_to_the_signature_path() {
        let (alice, _da) = keyed("in-sig-alice");
        let (bob, _db) = keyed("in-sig-bob");
        let sig = alice.sign("подписанное тело".as_bytes()).unwrap();
        assert_eq!(
            open_in(&ox_message(&sig), &bob, None),
            OxIncoming::Untouched,
            "detached-подпись ушла в путь дешифровки"
        );
    }

    /// «Сообщение не читается» обязано быть сказано человеку: молча показать
    /// заглушку — значит дать собеседнику думать, что всё дошло.
    #[test]
    fn test_incoming_ciphertext_without_the_right_key_says_so() {
        let (alice, _da) = keyed("in-nokey-alice");
        let (carol, _dc) = keyed("in-nokey-carol");
        let bob_key = {
            let (bob, _db) = keyed("in-nokey-bob");
            bob.public_key_armored().unwrap()
        };
        let blob = alice.encrypt(&bob_key, "не для Кэрол").unwrap();

        match open_in(&ox_message(&blob), &carol, None) {
            OxIncoming::Undecryptable(reason) => assert!(!reason.is_empty()),
            other => panic!("нечитаемый шифротекст не назван: {other:?}"),
        }
    }
}
