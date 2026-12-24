//! Secret storage: D-Bus Secret Service + builtin encrypted fallback.
//!
//! ## Архитектура
//! - `SecretRef` — ссылка на секрет: `@dbus:label`, `@builtin:key`, или внешняя команда
//! - `Secrets` — фасад с методом `resolve()`, выбирающий бэкенд
//! - D-Bus Secret Service (org.freedesktop.secrets) — приоритет
//! - Builtin encrypted store — fallback с AES-256-GCM + Argon2id
//!
//! ## Формат builtin-файла
//! `~/.local/share/xmpp-tui/secrets.enc`:
//!   [8 bytes magic "XMPPTUI1"]
//!   [32 bytes salt (Argon2id)]
//!   [12 bytes nonce (AES-256-GCM)]
//!   [ciphertext: serde_json of HashMap<String, String>]

use std::collections::HashMap;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use zeroize::Zeroize;

// ---------------------------------------------------------------------------
// Zeroizing wrapper
// ---------------------------------------------------------------------------

/// Пароль/секрет, затираемый при Drop.
#[derive(Debug, Clone)]
pub struct SecretString(String);

impl SecretString {
    pub fn new(s: String) -> Self {
        Self(s)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Drop for SecretString {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl std::fmt::Display for SecretString {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Не раскрываем значение в Debug/Display
        write!(f, "***")
    }
}

// ---------------------------------------------------------------------------
// SecretRef — ссылка на секрет
// ---------------------------------------------------------------------------

/// Ссылка на секрет.
///
/// Парсится из строки конфига:
/// - `@dbus:<label>[:<account_id>]` — D-Bus Secret Service
/// - `@builtin:<key>` — встроенное хранилище
/// - `<команда аргументы...>` — внешняя команда (legacy)
#[derive(Debug, Clone)]
pub enum SecretRef {
    Dbus {
        label: String,
        account: Option<String>,
    },
    Builtin {
        key: String,
    },
    Command(Vec<String>),
}

impl SecretRef {
    /// Распарсить строку конфига в SecretRef.
    ///
    /// `@dbus:label`, `@dbus:label:account`, `@builtin:key`, или команда.
    pub fn parse(s: &str) -> Result<Self, String> {
        if let Some(rest) = s.strip_prefix("@dbus:") {
            let parts: Vec<&str> = rest.splitn(2, ':').collect();
            let label = parts[0].to_string();
            let account = parts.get(1).map(|&s| s.to_string());
            return Ok(SecretRef::Dbus { label, account });
        }
        if let Some(key) = s.strip_prefix("@builtin:") {
            return Ok(SecretRef::Builtin {
                key: key.to_string(),
            });
        }
        // Неизвестный @-префикс — ошибка (опечатка @dbus вместо @dubs)
        if s.starts_with('@') {
            return Err(format!("Unknown secret reference prefix: {s}"));
        }
        // Не "@"-префикс — считаем внешней командой (legacy)
        let args: Vec<String> = s.split_whitespace().map(String::from).collect();
        if args.is_empty() {
            return Err("Empty secret reference".into());
        }
        Ok(SecretRef::Command(args))
    }
}

// ---------------------------------------------------------------------------
// Secrets — фасад
// ---------------------------------------------------------------------------

/// Хранилище секретов.
pub struct Secrets {
    dbus: Option<DbusStore>,
    builtin: Option<BuiltinStore>,
}

impl Secrets {
    /// Открыть хранилище согласно конфигу.
    pub async fn open(
        store_kind: &str,
        master_cmd: &[String],
    ) -> Result<Self, Box<dyn std::error::Error>> {
        Self::open_at(store_kind, master_cmd, None).await
    }

    /// Открыть хранилище с опциональным переопределением директории (для тестов).
    pub async fn open_at(
        store_kind: &str,
        master_cmd: &[String],
        base_dir: Option<&std::path::Path>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let dbus = match store_kind {
            "dbus" | "auto" => match DbusStore::try_open().await {
                Ok(s) => {
                    tracing::info!("Secret store: D-Bus Secret Service");
                    Some(s)
                }
                Err(e) => {
                    if store_kind == "dbus" {
                        return Err(format!("D-Bus store required but unavailable: {e}").into());
                    }
                    tracing::warn!("D-Bus unavailable, fallback to builtin: {e}");
                    None
                }
            },
            _ => None,
        };

        let builtin = match store_kind {
            "builtin" | "auto" if dbus.is_none() => {
                let store_result = match base_dir {
                    Some(dir) => BuiltinStore::open_at(dir, master_cmd),
                    None => BuiltinStore::open(master_cmd),
                };
                match store_result {
                    Ok(BuiltinOpen::Ready(s)) => {
                        tracing::info!("Secret store: builtin encrypted file");
                        Some(s)
                    }
                    Ok(BuiltinOpen::Uninitialized) => {
                        let msg = "builtin store not initialized: no secrets.enc and no \
                                   [secrets].builtin_master_command";
                        if store_kind == "builtin" {
                            return Err(msg.into());
                        }
                        tracing::info!("{msg} — nothing to encrypt with, skipping builtin");
                        None
                    }
                    Err(e) => {
                        if store_kind == "builtin" {
                            return Err(
                                format!("Builtin store required but unavailable: {e}").into()
                            );
                        }
                        tracing::warn!("Builtin store unavailable: {e}");
                        None
                    }
                }
            }
            _ => None,
        };

        if dbus.is_none() && builtin.is_none() {
            tracing::warn!("No secret store available — passwords from password_command only");
        }

        Ok(Self { dbus, builtin })
    }

    /// Разрешить секрет по ссылке.
    pub async fn resolve(
        &self,
        secret_ref: &SecretRef,
    ) -> Result<Option<SecretString>, Box<dyn std::error::Error>> {
        match secret_ref {
            SecretRef::Dbus { label, account } => match &self.dbus {
                Some(s) => s.retrieve(label, account.as_deref()).await,
                None => Err("D-Bus store not available".into()),
            },
            SecretRef::Builtin { key } => match &self.builtin {
                Some(s) => s.retrieve(key),
                None => Err("Builtin store not available".into()),
            },
            SecretRef::Command(args) => resolve_password_command(args),
        }
    }

    /// Сохранить секрет в builtin-хранилище.
    pub fn builtin_set(
        &mut self,
        key: &str,
        value: &str,
    ) -> Result<(), Box<dyn std::error::Error>> {
        match &mut self.builtin {
            Some(s) => s.store(key, value),
            None => Err("Builtin store not available".into()),
        }
    }

    pub fn is_any_available(&self) -> bool {
        self.dbus.is_some() || self.builtin.is_some()
    }
}

// ---------------------------------------------------------------------------
// D-Bus backend
// ---------------------------------------------------------------------------

/// D-Bus Secret Service backend (через zbus).
#[derive(Debug)]
pub struct DbusStore {
    connection: zbus::Connection,
}

impl DbusStore {
    async fn try_open() -> Result<Self, Box<dyn std::error::Error>> {
        let conn = zbus::Connection::session().await?;
        Ok(Self { connection: conn })
    }

    /// Найти секрет по label и опциональному account.
    ///
    /// Атрибуты для поиска:
    /// - `"label"` → label
    /// - `"account"` → account (если указан)
    /// - `"application"` → "xmpp-tui"
    async fn retrieve(
        &self,
        label: &str,
        account: Option<&str>,
    ) -> Result<Option<SecretString>, Box<dyn std::error::Error>> {
        let label = label.to_string();
        let account = account.map(|s| s.to_string());
        let conn = self.connection.clone();

        let result = async move {
            // 1. Подключаемся к Secret Service
            let proxy = zbus::Proxy::new(
                &conn,
                "org.freedesktop.secrets",
                "/org/freedesktop/secrets",
                "org.freedesktop.Secret.Service",
            )
            .await
            .map_err(|e| format!("Secret Service proxy: {e}"))?;

            // 2. Поиск по атрибутам
            let mut attrs: std::collections::HashMap<String, String> = [
                ("application".into(), "xmpp-tui".into()),
                ("label".into(), label),
            ]
            .into();
            if let Some(acct) = account {
                attrs.insert("account".into(), acct);
            }

            // SearchItems возвращает (unlocked[], locked[])
            let result: (Vec<zbus::OwnedObjectPath>, Vec<zbus::OwnedObjectPath>) = proxy
                .call_method("SearchItems", &(attrs,))
                .await
                .map_err(|e| format!("SearchItems failed: {e}"))?
                .body()
                .deserialize()
                .map_err(|e| format!("SearchItems deserialize: {e}"))?;

            let all_items: Vec<zbus::OwnedObjectPath> =
                result.0.into_iter().chain(result.1).collect();
            if all_items.is_empty() {
                return Ok::<_, Box<dyn std::error::Error>>(None);
            }

            // 3. Открываем сессию (plain)
            let session_body = proxy
                .call_method("OpenSession", &("plain", zbus::Variant::new("")))
                .await
                .map_err(|e| format!("OpenSession failed: {e}"))?
                .body();
            let session_result: (zbus::OwnedObjectPath, zbus::Variant<'_>) = session_body
                .deserialize()
                .map_err(|e| format!("OpenSession deserialize: {e}"))?;
            let _session_path = session_result.0;

            // 4. Получаем секреты
            let item_paths = all_items;
            // GetSecrets возвращает a{oa{sv}} — HashMap<ObjectPath, Dict>
            // Secret Dict: {session: ObjectPath, parameters: byte[], value: byte[], content_type: string}
            // Используем 4-tuple: (ObjectPath, Vec<u8>, Vec<u8>, String)
            let secrets: std::collections::HashMap<
                zbus::OwnedObjectPath,
                (zbus::OwnedObjectPath, Vec<u8>, Vec<u8>, String),
            > = proxy
                .call_method("GetSecrets", &(item_paths,))
                .await
                .map_err(|e| format!("GetSecrets failed: {e}"))?
                .body()
                .deserialize()
                .map_err(|e| format!("GetSecrets deserialize: {e}"))?;

            // Берём первый найденный секрет (третий элемент кортежа — value)
            if let Some((_session, _params, value, _content_type)) = secrets.into_values().next() {
                let s =
                    String::from_utf8(value).map_err(|e| format!("Secret not valid UTF-8: {e}"))?;
                return Ok::<_, Box<dyn std::error::Error>>(Some(SecretString::new(s)));
            }
            Ok::<_, Box<dyn std::error::Error>>(None)
        }
        .await?;
        Ok(result)
    }
}

// ---------------------------------------------------------------------------
// Builtin backend (AES-256-GCM + Argon2id)
// ---------------------------------------------------------------------------

/// Формат файла secrets.enc.
const MAGIC: &[u8; 8] = b"XMPPTUI1";
const SALT_LEN: usize = 32;
const NONCE_LEN: usize = 12;
const KEY_LEN: usize = 32;
const HEADER_LEN: usize = MAGIC.len() + SALT_LEN + NONCE_LEN; // 8+32+12 = 52

/// Builtin encrypted store.
#[derive(Debug)]
pub struct BuiltinStore {
    path: PathBuf,
    /// Расшифрованный in-memory кэш
    secrets: HashMap<String, String>,
    /// Мастер-пароль в памяти (затирается при Drop)
    master_password: SecretString,
}

/// Исход попытки открыть builtin-хранилище.
#[derive(Debug)]
pub enum BuiltinOpen {
    /// Хранилище открыто — можно читать и писать.
    Ready(BuiltinStore),
    /// `secrets.enc` нет и `builtin_master_command` не задан: шифровать
    /// нечем и нечего читать.
    ///
    /// Хранилище здесь **не создаётся**. Прежняя реализация на этом пути
    /// генерировала случайные 32 байта, шифровала им пустой файл и забывала
    /// сам пароль: со второго запуска `secrets.enc` не открывался уже никогда,
    /// а `builtin_set` до этого момента успешно писал в хранилище-сироту.
    Uninitialized,
}

impl BuiltinStore {
    /// Открыть (или создать) builtin store в стандартной директории.
    pub fn open(master_cmd: &[String]) -> Result<BuiltinOpen, Box<dyn std::error::Error>> {
        let dir = data_dir()
            .ok_or("ни $XDG_DATA_HOME, ни $HOME не заданы — хранилищу секретов негде жить")?;
        Self::open_at(&dir, master_cmd)
    }

    /// Открыть builtin store в указанной директории.
    ///
    /// Файл создаётся при первом `store()`, и только когда мастер-пароль
    /// действительно есть — см. [`BuiltinOpen::Uninitialized`].
    pub fn open_at(
        dir: &Path,
        master_cmd: &[String],
    ) -> Result<BuiltinOpen, Box<dyn std::error::Error>> {
        if private_dir(dir)? {
            tracing::warn!(
                "каталог секретов {dir:?} был доступен шире 0700 — сузил; \
                 сам secrets.enc и так 0600, но по имени каталога видно, где жить \
                 мастер-паролям"
            );
        }
        let path = dir.join("secrets.enc");

        let master_password = if !master_cmd.is_empty() {
            resolve_password_command(master_cmd)?.ok_or("master_command returned empty password")?
        } else if path.exists() {
            return Err(format!(
                "no master password for existing {}: set [secrets].builtin_master_command \
                 (argv, prints the password to stdout) or delete the file to start over",
                path.display()
            )
            .into());
        } else {
            return Ok(BuiltinOpen::Uninitialized);
        };

        let mut store = Self {
            path,
            secrets: HashMap::new(),
            master_password,
        };
        store.load()?;
        Ok(BuiltinOpen::Ready(store))
    }

    /// Загрузить и расшифровать файл.
    fn load(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        if !self.path.exists() {
            return Ok(());
        }
        let data = std::fs::read(&self.path)?;
        if data.len() < HEADER_LEN {
            return Err("Truncated secrets file".into());
        }

        // Проверяем magic
        if &data[..MAGIC.len()] != MAGIC {
            return Err("Invalid magic in secrets file".into());
        }

        let salt = &data[MAGIC.len()..MAGIC.len() + SALT_LEN];
        let nonce = &data[MAGIC.len() + SALT_LEN..HEADER_LEN];
        let ciphertext = &data[HEADER_LEN..];

        // Derive key via Argon2id
        let key = derive_key(self.master_password.as_str().as_bytes(), salt)?;

        use aes_gcm::aead::Aead;
        use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
        let aes_key = aes_gcm::Key::<Aes256Gcm>::from_slice(&key);
        let cipher = Aes256Gcm::new(aes_key);
        let nonce = Nonce::from_slice(nonce);
        let plaintext = cipher
            .decrypt(nonce, ciphertext)
            .map_err(|e| format!("Decryption failed (wrong master password?): {e}"))?;

        self.secrets = serde_json::from_slice(&plaintext)?;
        Ok(())
    }

    /// Зашифровать и записать файл.
    fn flush(&self) -> Result<(), Box<dyn std::error::Error>> {
        use aes_gcm::aead::Aead;
        use aes_gcm::{Aes256Gcm, KeyInit, Nonce};

        let mut salt = [0u8; SALT_LEN];
        rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut salt);
        let mut nonce_bytes = [0u8; NONCE_LEN];
        rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut nonce_bytes);

        let key = derive_key(self.master_password.as_str().as_bytes(), &salt)?;

        let plaintext = serde_json::to_vec(&self.secrets)?;

        let aes_key = aes_gcm::Key::<Aes256Gcm>::from_slice(&key);
        let cipher = Aes256Gcm::new(aes_key);
        let nonce = Nonce::from_slice(&nonce_bytes);
        let ciphertext = cipher
            .encrypt(nonce, plaintext.as_slice())
            .map_err(|e| format!("Encryption failed: {e}"))?;

        let mut out = Vec::with_capacity(HEADER_LEN + ciphertext.len());
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&salt);
        out.extend_from_slice(&nonce_bytes);
        out.extend_from_slice(&ciphertext);
        write_private(&self.path, &out)?;
        Ok(())
    }

    pub fn store(&mut self, key: &str, value: &str) -> Result<(), Box<dyn std::error::Error>> {
        self.secrets.insert(key.to_owned(), value.to_owned());
        self.flush()
    }

    pub fn retrieve(&self, key: &str) -> Result<Option<SecretString>, Box<dyn std::error::Error>> {
        Ok(self.secrets.get(key).cloned().map(SecretString::new))
    }

    pub fn delete(&mut self, key: &str) -> Result<(), Box<dyn std::error::Error>> {
        self.secrets.remove(key);
        self.flush()
    }
}

/// Записать файл, выставив 0600 до того, как в нём появятся данные.
///
/// `OpenOptions::mode` действует только при создании, поэтому для уже
/// существующего файла права ставятся отдельным `set_permissions` (fchmod по
/// открытому дескриптору, без окна между «открыли» и «починили»). Иначе
/// `secrets.enc`, созданный под обычной umask 022, навсегда оставался бы
/// world-readable — с шифртекстом, salt и nonce внутри.
///
/// `pub(crate)`: приватный файл здесь не только `secrets.enc` — секретный ключ
/// OpenPGP пишется в другом модуле и защищён ровно так же (`openpgp`).
#[cfg(unix)]
pub(crate) fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    file.write_all(data)?;
    file.flush()
}

#[cfg(not(unix))]
pub(crate) fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    std::fs::write(path, data)
}

/// Сузить права уже существующего приватного файла до 0600.
///
/// Нужен там, где файл пишется один раз и больше не переписывается: ключ
/// OpenPGP генерируется однажды, и 0644 от прежней версии клиента прожил бы бы
/// вечно. Возвращает `true`, если права и впрямь были распоясаны — чтобы
/// вызывающий сообщил об этом владельцу, а не чинил молча.
#[cfg(unix)]
pub(crate) fn tighten_private(path: &Path) -> std::io::Result<bool> {
    use std::os::unix::fs::PermissionsExt;

    let mode = std::fs::metadata(path)?.permissions().mode() & 0o777;
    if mode == 0o600 {
        return Ok(false);
    }
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(true)
}

#[cfg(not(unix))]
pub(crate) fn tighten_private(_path: &Path) -> std::io::Result<bool> {
    Ok(false)
}

/// Создать каталог с приватными данными и сузить его права до 0700.
///
/// `create_dir_all` берёт режим из umask — при обычной 022 это 0755, и
/// каталог аккаунта (база истории, ключи OpenPGP и OMEMO) становился
/// обзорным для всех читателей машины: одни имена поддиректорий уже выдают
/// список собеседников, а законный 0644 внутри ещё и читается. Здесь режим
/// ставится явно: при создании через `DirBuilder::mode` (umask умеет только
/// вычитать биты, а групповых и сторонних мы не просим вовсе — 0700 и
/// останется), для уже существующего — `set_permissions`.
///
/// Возвращает `true`, если права пришлось менять: чинить распоясание молча
/// нельзя, вызывающий обязан сказать об этом владельцу.
///
/// Родительский `…/xmpp-tui` сузится вместе с листом: он создан тем же кодом,
/// а перечисляет все аккаунты пользователя — 0700 внутри него от этого не
/// спасает. Выше (в `$XDG_CONFIG_HOME`) клиент не ходит: тот каталог создавал
/// владелец, и трогать его права — чинить одну дыру ценой сломанного чужого
/// домашнего каталога.
///
/// `pub`: путь журнала живёт в бинаре (`main.rs`), а правило «приватный
/// файл/каталог» одно на весь клиент.
pub fn private_dir(path: &Path) -> std::io::Result<bool> {
    let was_loose = tighten_dir(path)?;
    #[cfg(unix)]
    if let Some(parent) = path.parent() {
        if parent.file_name().is_some_and(|name| name == APP_DIR_NAME) {
            tighten_dir(parent)?;
        }
    }
    Ok(was_loose)
}

/// Имя каталога приложения в `$XDG_*` — то же, из которого его собирает
/// [`crate::paths`]. Только unix: на Windows битов доступа, которые нужно
/// беречь, нет.
#[cfg(unix)]
const APP_DIR_NAME: &str = "xmpp-tui";

#[cfg(unix)]
fn tighten_dir(path: &Path) -> std::io::Result<bool> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    if path.exists() {
        let mode = std::fs::metadata(path)?.permissions().mode() & 0o777;
        if mode == 0o700 {
            return Ok(false);
        }
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
        Ok(true)
    } else {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(path)?;
        Ok(false)
    }
}

#[cfg(not(unix))]
fn tighten_dir(path: &Path) -> std::io::Result<bool> {
    std::fs::create_dir_all(path)?;
    Ok(false)
}

/// Все файлы, созданные после этой строки, доступны только владельцу.
///
/// Явные `set_permissions` чинят уже заведённые файлы, но не закрывают окно
/// между «файл создан под umask» и «права починены» — и не распространяются на
/// код, который появится завтра (WAL-спутники базы их уже не ловят: их создаёт
/// SQLite). `umask(0o077)` на старте закрывает класс целиком: 077 убирает
/// групповые и сторонние биты у любого нового файла, а свои права владельцу не
/// отнимает. Прежняя маска возвращается — вызывающему она не нужна, тесту
/// нужна, чтобы вернуть процессу прежнее состояние.
pub fn mask_private() -> u32 {
    #[cfg(unix)]
    {
        // SAFETY: umask(2) атомарен, указателей не имеет, значение 0o077 —
        // обычная маска прав; возвращаемое значение всегда корректная маска.
        let previous = unsafe { libc::umask(0o077) };
        (previous as u32) & 0o777
    }
    #[cfg(not(unix))]
    {
        0
    }
}

/// Вывести ключ AES-256 из мастер-пароля через Argon2id.
///
/// Параметры: mem=64MiB, time=3, par=4 (рекомендации OWASP).
fn derive_key(password: &[u8], salt: &[u8]) -> Result<[u8; KEY_LEN], Box<dyn std::error::Error>> {
    use argon2::Argon2;
    let mut key = [0u8; KEY_LEN];
    Argon2::default()
        .hash_password_into(password, salt, &mut key)
        .map_err(|e| format!("Argon2id key derivation failed: {e}"))?;
    Ok(key)
}

/// Выполнить внешнюю команду для получения пароля.
///
/// `Ok(None)` означает «значения нет»: пустой argv **и** нулевой код возврата с
/// пустым stdout. Пустой вывод не может быть секретом — иначе `secret-tool
/// lookup` на пустой записи отдаёт клиенту пароль из ничего, а
/// `builtin_master_command` без вывода шифрует `secrets.enc` ключом из пустой
/// строки: файл выглядит защищённым, а защиты в нём нет.
fn resolve_password_command(
    args: &[String],
) -> Result<Option<SecretString>, Box<dyn std::error::Error>> {
    if args.is_empty() {
        return Ok(None);
    }
    let out = std::process::Command::new(&args[0])
        .args(&args[1..])
        .output()?;
    if !out.status.success() {
        let detail = match (out.status.code(), out.status.signal()) {
            (Some(1), _) => {
                "exited with code 1 — probably cancelled by the user or secret not found".into()
            }
            (Some(code), _) => format!("exited with code {code}"),
            (None, Some(sig)) => format!("terminated by signal {sig}"),
            (None, None) => "exited abnormally".into(),
        };
        return Err(format!("password_command {detail}").into());
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() {
        return Ok(None);
    }
    Ok(Some(SecretString::new(s)))
}

// ---------------------------------------------------------------------------
// Пути
// ---------------------------------------------------------------------------

/// Директория данных xmpp-tui (~/.local/share/xmpp-tui).
///
/// `None` — нет ни `XDG_DATA_HOME` (пустая переменная = не задана), ни `HOME`.
/// Относительный путь сюда не годится: `secrets.enc` уехал бы в директорию
/// запуска, а настоящее хранилище выглядело бы пустым.
fn data_dir() -> Option<PathBuf> {
    crate::xdg_dir("XDG_DATA_HOME", ".local/share").map(|base| base.join("xmpp-tui"))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    /// Создать временную директорию для тестов секретов.
    fn test_dir(prefix: &str) -> TempDir {
        TempDir::with_prefix(format!("xmpp-tui-secrets-{prefix}-")).unwrap()
    }

    /// Открыть заведомо готовое хранилище (мастер-команда в тестах всегда есть).
    fn open_ready(dir: &Path, cmd: &[String]) -> BuiltinStore {
        match BuiltinStore::open_at(dir, cmd).expect("открытие builtin-хранилища")
        {
            BuiltinOpen::Ready(store) => store,
            BuiltinOpen::Uninitialized => {
                panic!("с мастер-командой хранилище обязано быть готовым")
            }
        }
    }

    #[test]
    fn test_secret_ref_parse_dbus() {
        let r = SecretRef::parse("@dbus:xmpp/priv@example.org").unwrap();
        match r {
            SecretRef::Dbus { label, account } => {
                assert_eq!(label, "xmpp/priv@example.org");
                assert!(account.is_none());
            }
            _ => panic!("expected Dbus"),
        }
    }

    #[test]
    fn test_secret_ref_parse_dbus_with_account() {
        let r = SecretRef::parse("@dbus:xmpp/priv:work").unwrap();
        match r {
            SecretRef::Dbus { label, account } => {
                assert_eq!(label, "xmpp/priv");
                assert_eq!(account.as_deref(), Some("work"));
            }
            _ => panic!("expected Dbus"),
        }
    }

    #[test]
    fn test_secret_ref_parse_builtin() {
        let r = SecretRef::parse("@builtin:priv/password").unwrap();
        match r {
            SecretRef::Builtin { key } => assert_eq!(key, "priv/password"),
            _ => panic!("expected Builtin"),
        }
    }

    #[test]
    fn test_secret_ref_parse_command() {
        let r = SecretRef::parse("secret-tool lookup xmpp user").unwrap();
        match r {
            SecretRef::Command(args) => {
                assert_eq!(args, vec!["secret-tool", "lookup", "xmpp", "user"]);
            }
            _ => panic!("expected Command"),
        }
    }

    #[test]
    fn test_secret_ref_parse_invalid_prefix() {
        let r = SecretRef::parse("@unknown:foo");
        assert!(r.is_err(), "unknown @-prefix should fail");
    }

    #[test]
    fn test_builtin_store_roundtrip() {
        let dir = test_dir("roundtrip");

        // Создаём с мастер-командой
        let mut store = open_ready(dir.path(), &["echo".into(), "master-password-123".into()]);
        store.store("test@example.org", "hunter2").unwrap();
        let val = store
            .retrieve("test@example.org")
            .unwrap()
            .expect("should exist");
        assert_eq!(val.as_str(), "hunter2");

        // Переоткрываем — читает зашифрованный файл
        let store2 = open_ready(dir.path(), &["echo".into(), "master-password-123".into()]);
        let val2 = store2
            .retrieve("test@example.org")
            .unwrap()
            .expect("should still exist");
        assert_eq!(val2.as_str(), "hunter2");

        // Удаляем
        let mut store3 = open_ready(dir.path(), &["echo".into(), "master-password-123".into()]);
        store3.delete("test@example.org").unwrap();
        assert!(store3.retrieve("test@example.org").unwrap().is_none());
    }

    #[test]
    fn test_builtin_store_wrong_password() {
        let dir = test_dir("wrongpwd");

        let mut store = open_ready(dir.path(), &["echo".into(), "correct-pw".into()]);
        store.store("key1", "value1").unwrap();

        // Неправильный пароль
        let err = BuiltinStore::open_at(dir.path(), &["echo".into(), "wrong-pw".into()]);
        assert!(err.is_err(), "wrong password should fail");
        let msg = format!("{}", err.unwrap_err());
        assert!(
            msg.contains("Decryption") || msg.contains("failed"),
            "msg: {msg}"
        );
    }

    #[test]
    fn test_builtin_store_empty() {
        let dir = test_dir("empty");
        let store = open_ready(dir.path(), &["echo".into(), "pw".into()]);
        assert!(store.retrieve("nonexistent").unwrap().is_none());
    }

    /// Первый запуск без мастер-пароля: хранилище не готово, и — главное —
    /// файл не создаётся. Прежняя реализация генерировала случайные 32 байта,
    /// шифровала им пустой `secrets.enc` и забывала пароль: со второго запуска
    /// файл не открывался уже никогда.
    #[test]
    fn test_builtin_first_run_without_password_is_uninitialized() {
        let dir = test_dir("uninit");
        match BuiltinStore::open_at(dir.path(), &[]).expect("это не ошибка") {
            BuiltinOpen::Uninitialized => {}
            BuiltinOpen::Ready(_) => panic!("без мастер-пароля хранилище не готово"),
        }
        assert!(
            !dir.path().join("secrets.enc").exists(),
            "хранилище-сироту с забытым паролем создавать нельзя"
        );
    }

    /// Файл есть, пароля нет — ошибка обязана говорить, что делать, и не
    /// обещать TUI-prompt, которого в клиенте нет.
    #[test]
    fn test_builtin_existing_file_without_password_is_actionable() {
        let dir = test_dir("nopwd");
        open_ready(dir.path(), &["echo".into(), "pw".into()])
            .store("k", "v")
            .unwrap();

        let err = format!("{}", BuiltinStore::open_at(dir.path(), &[]).unwrap_err());
        assert!(
            err.contains("builtin_master_command"),
            "подсказки нет: {err}"
        );
        assert!(
            !err.contains("via TUI"),
            "обещание несуществующего промпта: {err}"
        );
    }

    /// Явный `store = "builtin"` без хранилища — отказ, а не тихий перевод
    /// на «password_command only» (ср. с веткой `store = "dbus"`).
    #[tokio::test]
    async fn test_secrets_explicit_builtin_without_store_fails() {
        let dir = test_dir("explicit");
        let result = Secrets::open_at("builtin", &[], Some(dir.path())).await;
        let err = match result {
            Err(e) => e,
            Ok(_) => panic!("явно запрошенное builtin-хранилище нельзя подменять ничем"),
        };
        assert!(format!("{err}").contains("not initialized"), "текст: {err}");
        assert!(!dir.path().join("secrets.enc").exists());
    }

    #[tokio::test]
    async fn test_secrets_explicit_builtin_with_password_works() {
        let dir = test_dir("explicit-ok");
        let secrets = Secrets::open_at("builtin", &["echo".into(), "pw".into()], Some(dir.path()))
            .await
            .expect("с мастер-командой builtin обязан открыться");
        assert!(secrets.is_any_available());
    }

    /// `store = "auto"` без мастер-пароля не роняет клиент и не оставляет
    /// полу-созданного хранилища — независимо от наличия session bus.
    #[tokio::test]
    async fn test_secrets_auto_never_leaves_orphan_store() {
        let dir = test_dir("auto");
        let secrets = Secrets::open_at("auto", &[], Some(dir.path()))
            .await
            .expect("auto не должен ошибоваться из-за неинициализированного builtin");
        assert!(
            !dir.path().join("secrets.enc").exists(),
            "auto без мастер-пароля оставил secrets.enc"
        );
        let _ = secrets.is_any_available();
    }

    /// secrets.enc содержит шифртекст, salt и nonce — на файле обязан стоять 0600.
    #[cfg(unix)]
    #[test]
    fn test_builtin_store_file_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = test_dir("perms");
        let mut store = open_ready(dir.path(), &["echo".into(), "pw".into()]);
        store.store("test@example.org", "hunter2").unwrap();

        let path = dir.path().join("secrets.enc");
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "secrets.enc создан world-readable");
    }

    /// Файл, созданный прежней версией под umask 022, чинится при первом же
    /// сохранении — иначе 0644 переживает обновления клиента бесконечно.
    #[cfg(unix)]
    #[test]
    fn test_builtin_store_fixes_loose_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = test_dir("perms-fix");
        let path = dir.path().join("secrets.enc");

        let mut store = open_ready(dir.path(), &["echo".into(), "pw".into()]);
        store.store("test@example.org", "hunter2").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();

        store.store("other", "secret").unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "права не починены при перезаписи");
        // и содержимое по-прежнему читается
        assert_eq!(
            store
                .retrieve("test@example.org")
                .unwrap()
                .unwrap()
                .as_str(),
            "hunter2"
        );
    }

    /// Каталог приватных данных создаётся 0700, а не по umask: `create_dir_all`
    /// при обычной 022 дал бы 0755, и база истории с ключами стала бы обзорной.
    #[cfg(unix)]
    #[test]
    fn test_private_dir_is_created_as_0700() {
        use std::os::unix::fs::PermissionsExt;
        let dir = test_dir("privdir-new");
        let target = dir.path().join("_nested/deeper");

        let was_loose = private_dir(&target).unwrap();

        let mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700, "каталог создан по umask, а не 0700");
        assert!(!was_loose, "свежий каталог не был распоясан — жаловаться не на что");
    }

    /// Родительские уровни, созданные тем же вызовом, приватны так же: 0755 на
    /// промежуточном каталоге открывает путь к 0700-листу вложенных папок.
    #[cfg(unix)]
    #[test]
    fn test_private_dir_creates_parents_private_too() {
        use std::os::unix::fs::PermissionsExt;
        let dir = test_dir("privdir-parent");
        let target = dir.path().join("_outer/_inner");

        private_dir(&target).unwrap();

        let mode = std::fs::metadata(dir.path().join("_outer"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o700, "промежуточный каталог создан по umask");
    }

    /// Каталог, заведённый прежней версией как 0755, сузится при следующем
    /// открытии и сообщит об этом — иначе 0755 переживает обновления клиента.
    #[cfg(unix)]
    #[test]
    fn test_private_dir_tightens_a_world_readable_directory() {
        use std::os::unix::fs::PermissionsExt;
        let dir = test_dir("privdir-loose");
        let target = dir.path().join("_acct");
        std::fs::create_dir(&target).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)).unwrap();

        let was_loose = private_dir(&target).unwrap();

        let mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700, "права не сузились");
        assert!(was_loose, "распоясание починено молча — владелец не узнает");
    }

    /// Уже приватный каталог не получает ложного «я починил»: предупреждение
    /// при каждом запуске стёрло бы смысл из самого предупреждения.
    #[cfg(unix)]
    #[test]
    fn test_private_dir_leaves_a_private_directory_alone() {
        let dir = test_dir("privdir-strict");
        let target = dir.path().join("_acct");
        private_dir(&target).unwrap();

        let was_loose = private_dir(&target).unwrap();

        assert!(!was_loose, "повторный прогон выдумывает распоясание");
    }

    /// Родительский `…/xmpp-tui`, заведённый прежней версией как 0755,
    /// перечисляет все аккаунты владельца — 0700 внутри него от этого не
    /// спасает (2026-12-25, стенд `p11-perms`: `cfg/xmpp-tui` пережил фикс
    /// распоясанным, потому что сузить его было некому). Он создан нами,
    /// поэтому чинится вместе с листом.
    #[cfg(unix)]
    #[test]
    fn test_private_dir_tightens_the_app_directory() {
        use std::os::unix::fs::PermissionsExt;
        let dir = test_dir("privdir-app");
        let app = dir.path().join("xmpp-tui");
        let target = app.join("_acct");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::set_permissions(&app, std::fs::Permissions::from_mode(0o755)).unwrap();

        private_dir(&target).unwrap();

        let mode = std::fs::metadata(&app).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700, "каталог приложения оставил список аккаунтов на обзор");
    }

    /// `$XDG_CONFIG_HOME` создавал пользователь, а не клиент: трогать его права
    /// — значит чинить одну дыру ценой сломанного чужого домашнего каталога.
    #[cfg(unix)]
    #[test]
    fn test_private_dir_leaves_foreign_parents_alone() {
        use std::os::unix::fs::PermissionsExt;
        let dir = test_dir("privdir-xdg");
        let base = dir.path().join("_xdg");
        let target = base.join("_acct");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::set_permissions(&base, std::fs::Permissions::from_mode(0o755)).unwrap();

        private_dir(&target).unwrap();

        let mode = std::fs::metadata(&base).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o755, "клиент полез в каталог, который ему не принадлежит");
    }

    /// После `mask_private` новый файл принадлежит только владельцу. Единственный
    /// барьер, стоящий ДО создания файла: SQLite со своими WAL-спутниками и
    /// любой будущий код в `set_permissions` не заглядывают.
    #[cfg(unix)]
    #[test]
    fn test_mask_private_makes_new_files_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        // umask — общее на процесс состояние; тест сериализуется тем же
        // глобальным замком, что и env-тесты, и возвращает прежнюю маску.
        let _env = crate::EnvGuard::lock();
        let previous = mask_private();

        let dir = test_dir("umask");
        let file = dir.path().join("fresh");
        std::fs::write(&file, b"x").unwrap();
        let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;

        unsafe { libc::umask(previous) };
        assert_eq!(mode, 0o600, "новый файл доступен не только владельцу");
    }

    #[test]
    fn test_secret_string_zeroize() {
        let s = SecretString::new("hello".into());
        assert_eq!(s.as_str(), "hello");
        // При Drop должно затираться — проверяем что метод Display не раскрывает
        let display = format!("{s}");
        assert_eq!(display, "***");
    }

    #[tokio::test]
    async fn test_secrets_no_store() {
        let secrets = Secrets::open("none", &[]).await.unwrap();
        assert!(!secrets.is_any_available());
        assert!(secrets
            .resolve(&SecretRef::Builtin { key: "x".into() })
            .await
            .is_err());
    }

    /// Регрессия на `panicked: can call blocking only when running on the
    /// multi-threaded runtime` (secret.rs:208, до перевода Secrets в async).
    ///
    /// Путь D-Bus обязан работать на любом flavor рантайма: отсутствие
    /// session bus — штатная ситуация, возвращаем Err, а не паникуем.
    #[tokio::test(flavor = "current_thread")]
    async fn test_dbus_store_works_on_current_thread_runtime() {
        // Отсутствие session bus / Secret Service — штатная ситуация: open()
        // обязан вернуть Err, а не паниковать. Проверкой служит сам факт
        // возврата из await.
        if let Ok(secrets) = Secrets::open("dbus", &[]).await {
            assert!(secrets.is_any_available());
        }
    }

    #[test]
    fn test_derive_key_deterministic() {
        let k1 = derive_key(b"password", &[0u8; 32]).unwrap();
        let k2 = derive_key(b"password", &[0u8; 32]).unwrap();
        assert_eq!(k1, k2, "same password+salt should give same key");

        let k3 = derive_key(b"password", &[1u8; 32]).unwrap();
        assert_ne!(k1, k3, "different salt should give different key");
    }

    /// Пустой `XDG_DATA_HOME` = отсутствующий. Иначе `data_dir` возвращал
    /// `xmpp-tui`, и зашифрованное хранилище паролей уезжало в текущую
    /// директорию запуска — а настоящее выглядело пустым.
    #[test]
    fn test_data_dir_ignores_an_empty_xdg_data_home() {
        let _env = crate::EnvGuard::lock();
        let saved_data = std::env::var("XDG_DATA_HOME").ok();
        let saved_home = std::env::var("HOME").ok();
        std::env::set_var("XDG_DATA_HOME", "");
        std::env::set_var("HOME", "/home/tester");

        assert_eq!(
            data_dir().unwrap(),
            std::path::PathBuf::from("/home/tester/.local/share/xmpp-tui"),
            "пустой XDG_DATA_HOME не обязан делать путь относительным"
        );

        if let Some(v) = saved_data {
            std::env::set_var("XDG_DATA_HOME", v);
        } else {
            std::env::remove_var("XDG_DATA_HOME");
        }
        if let Some(v) = saved_home {
            std::env::set_var("HOME", v);
        } else {
            std::env::remove_var("HOME");
        }
    }

    /// `builtin_master_command` с нулевым кодом и пустым stdout — не мастер-пароль.
    /// Молча шифровать `secrets.enc` ключом из пустой строки значит выдать
    /// обещание шифрования, которого нет: файл выглядит защищённым, а пароль в
    /// нём — отсутствие пароля.
    #[tokio::test]
    async fn test_an_empty_master_password_is_refused() {
        let dir = test_dir("empty-master");
        let opened = Secrets::open_at("builtin", &["true".into()], Some(dir.path())).await;
        let err = match opened {
            Ok(_) => panic!("пустой вывод мастер-команды — отказ, а не ключ"),
            Err(e) => e,
        };
        assert!(err.to_string().contains("empty"), "текст ошибки: {err}");
        assert!(
            !dir.path().join("secrets.enc").exists(),
            "контейнер нечем создавать, значит его нет"
        );
    }

    /// Команда, которая ничего не напечатала, не считается секретом — иначе
    /// `secret-tool lookup …` без найденной записи отдаёт пустой пароль дальше.
    #[tokio::test]
    async fn test_a_silent_command_resolves_to_nothing() {
        let dir = test_dir("silent-command");
        let secrets = Secrets::open_at(
            "builtin",
            &["echo".into(), "master".into()],
            Some(dir.path()),
        )
        .await
        .expect("хранилище с мастер-командой открывается");
        let found = secrets
            .resolve(&SecretRef::Command(vec!["true".into()]))
            .await
            .expect("команда с нулевым кодом — не ошибка выполнения");
        assert!(
            found.is_none(),
            "пустой вывод обязан означать «секрета нет»"
        );
    }

    /// Ненулевой код возврата — ошибка с кодом в тексте, а не пустой секрет.
    #[tokio::test]
    async fn test_a_failing_command_reports_its_exit_status() {
        let dir = test_dir("failing-command");
        let secrets = Secrets::open_at(
            "builtin",
            &["echo".into(), "master".into()],
            Some(dir.path()),
        )
        .await
        .expect("хранилище с мастер-командой открывается");
        let err = secrets
            .resolve(&SecretRef::Command(vec!["false".into()]))
            .await
            .expect_err("код возврата 1 обязан быть ошибкой");
        assert!(
            err.to_string().contains("exited with"),
            "текст ошибки: {err}"
        );
    }

    // ── контейнер как файл: что видно снаружи ─────────────────────────────

    /// Права 0600 — это доступ. Здесь — содержание: ни значение, ни имя
    /// ключа не должны читаться в файле глазами.
    #[test]
    fn test_the_file_does_not_keep_the_secret_in_clear() {
        let dir = test_dir("cleartext");
        let master = ["echo".to_string(), "pw".to_string()];
        let mut store = open_ready(dir.path(), &master);
        store.store("xmpp/password", "hunter2").unwrap();

        let raw = std::fs::read(dir.path().join("secrets.enc")).unwrap();
        assert_eq!(&raw[..MAGIC.len()], MAGIC, "магическое число на месте");
        let needle = |hay: &[u8], n: &str| hay.windows(n.len()).any(|w| w == n.as_bytes());
        assert!(!needle(&raw, "hunter2"), "пароль лежит в файле открытым текстом");
        assert!(!needle(&raw, "xmpp/password"), "имя ключа — тоже секрет");
    }

    /// flush() перевыводит соль и всякий раз берёт новый nonce. Повтор nonce
    /// под одним ключом — не «менее безопасно», а сломанная схема GCM.
    #[test]
    fn test_each_rewrite_gets_its_own_salt_and_nonce() {
        let dir = test_dir("rotate");
        let master = ["echo".to_string(), "pw".to_string()];
        let mut store = open_ready(dir.path(), &master);
        store.store("a", "1").unwrap();
        let first = std::fs::read(dir.path().join("secrets.enc")).unwrap();
        store.store("a", "2").unwrap(); // та же длина карты — сравнимо побайтово
        let second = std::fs::read(dir.path().join("secrets.enc")).unwrap();

        assert_eq!(first.len(), second.len(), "одинаковая карта — одинаковый размер");
        assert_ne!(&first[MAGIC.len()..MAGIC.len() + SALT_LEN],
                   &second[MAGIC.len()..MAGIC.len() + SALT_LEN],
                   "соль не переродилась");
        let nonce_a = MAGIC.len() + SALT_LEN..HEADER_LEN;
        assert_ne!(&first[nonce_a.clone()], &second[nonce_a], "nonce повторился — GCM сломан");
        // И записи честные: после перезаписи читается новое значение.
        assert_eq!(
            open_ready(dir.path(), &master).retrieve("a").unwrap().unwrap().as_str(),
            "2"
        );
    }

    #[test]
    fn test_a_short_file_is_not_a_container() {
        let dir = test_dir("trunc");
        std::fs::write(dir.path().join("secrets.enc"), b"obrezano").unwrap();
        let err = BuiltinStore::open_at(dir.path(), &["echo".to_string(), "pw".to_string()])
            .expect_err("огрызок — не контейнер");
        assert!(err.to_string().contains("Truncated"), "{err}");
    }

    /// Чужой файл длиной с контейнер — отказ по магическому числу, а не
    /// паника на разборе байтов.
    #[test]
    fn test_a_foreign_file_is_not_our_container() {
        let dir = test_dir("magic");
        std::fs::write(dir.path().join("secrets.enc"), [0xA5u8; HEADER_LEN + 16]).unwrap();
        let err = BuiltinStore::open_at(dir.path(), &["echo".to_string(), "pw".to_string()])
            .expect_err("чужие байты — не наш формат");
        assert!(err.to_string().contains("Invalid magic"), "{err}");
    }

    /// GCM аутентифицирован: изменённый байт шифртекста — ошибка открытия,
    /// а не испорченный пароль.
    #[test]
    fn test_one_bitten_byte_is_refused_not_panicking() {
        let dir = test_dir("bite");
        let master = ["echo".to_string(), "pw".to_string()];
        let mut store = open_ready(dir.path(), &master);
        store.store("xmpp/password", "hunter2").unwrap();

        let path = dir.path().join("secrets.enc");
        let mut raw = std::fs::read(&path).unwrap();
        let last = raw.len() - 1;
        raw[last] ^= 0x01;
        std::fs::write(&path, &raw).unwrap();

        let err = BuiltinStore::open_at(dir.path(), &master[..])
            .expect_err("битый шифртекст обязан отвергаться");
        assert!(err.to_string().contains("Decryption failed"), "{err}");
    }

    // ── фасад: то, как хранилище видит клиент ─────────────────────────────

    /// Полный путь запуска: `secret set` (builtin_set) → выход из подкоманды
    /// → старт клиента → `password_command = ["@builtin:…"]` → resolve.
    #[tokio::test]
    async fn test_the_facade_resolves_a_builtin_secret() {
        let dir = test_dir("facade");
        let master = ["echo".to_string(), "pw".to_string()];

        let mut first = Secrets::open_at("builtin", &master, Some(dir.path()))
            .await
            .expect("первый запуск подкоманды");
        first.builtin_set("xmpp/password", "hunter2").unwrap();
        drop(first); // запись уходит с дропом, как при выходе из подкоманды

        let second = Secrets::open_at("builtin", &master, Some(dir.path()))
            .await
            .expect("перезапуск клиента");
        let href = SecretRef::parse("@builtin:xmpp/password").unwrap();
        assert_eq!(
            second.resolve(&href).await.unwrap().unwrap().as_str(),
            "hunter2"
        );
        // Ключа нет — None, а не ошибка: командный путь остаётся запасным.
        let absent = SecretRef::parse("@builtin:net/nope").unwrap();
        assert!(second.resolve(&absent).await.unwrap().is_none());
    }

    #[test]
    fn test_a_deleted_key_is_gone_forever() {
        let dir = test_dir("gone");
        let master = ["echo".to_string(), "pw".to_string()];
        let mut store = open_ready(dir.path(), &master);
        store.store("xmpp/password", "hunter2").unwrap();
        let mut store = open_ready(dir.path(), &master);
        store.delete("xmpp/password").unwrap();
        drop(store);
        assert!(
            open_ready(dir.path(), &master).retrieve("xmpp/password").unwrap().is_none(),
            "удаление не пережило перезапись файла"
        );
    }

    /// Кириллица и эмодзи в ключе и значении: serde JSON экранирует, GCM всё
    /// равно — но обрезок на границе юникода был бы виден именно здесь.
    #[test]
    fn test_unicode_survives_the_container() {
        let dir = test_dir("unicode");
        let master = ["echo".to_string(), "pw".to_string()];
        let mut store = open_ready(dir.path(), &master);
        store.store("ключ/🔑", "пароль 2026 ☃").unwrap();
        let back = open_ready(dir.path(), &master)
            .retrieve("ключ/🔑")
            .unwrap()
            .unwrap();
        assert_eq!(back.as_str(), "пароль 2026 ☃");
    }
}
