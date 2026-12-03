//! Secret storage: D-Bus Secret Service + builtin encrypted fallback.
//!
//! ## Порядок попыток
//! 1. D-Bus Secret Service (org.freedesktop.secrets) через zbus
//! 2. Builtin encrypted store (`~/.config/xmpp-tui/secrets.enc`) — fallback
//!
//! Builtin store использует AES-256-GCM с автогенерированным машинным ключом.

use std::collections::HashMap;
use std::path::PathBuf;

// ---------------------------------------------------------------------------
// Типы
// ---------------------------------------------------------------------------

/// Режим хранилища секретов.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreKind {
    Dbus,
    Builtin,
}

/// Хранилище секретов.
#[derive(Debug)]
pub enum SecretStore {
    Dbus(DbusStore),
    Builtin(BuiltinStore),
    None,
}

impl SecretStore {
    /// Открыть хранилище.
    pub fn open(kind: Option<StoreKind>) -> Self {
        match kind {
            Some(StoreKind::Dbus) => match DbusStore::try_open() {
                Ok(s) => {
                    tracing::info!("Secret store: D-Bus Secret Service");
                    SecretStore::Dbus(s)
                }
                Err(e) => {
                    tracing::warn!("D-Bus secret store unavailable: {e}");
                    SecretStore::None
                }
            },
            Some(StoreKind::Builtin) => match BuiltinStore::open() {
                Ok(s) => {
                    tracing::info!("Secret store: builtin encrypted file");
                    SecretStore::Builtin(s)
                }
                Err(e) => {
                    tracing::warn!("Builtin secret store unavailable: {e}");
                    SecretStore::None
                }
            },
            None => {
                if let Ok(s) = DbusStore::try_open() {
                    tracing::info!("Secret store: D-Bus Secret Service");
                    return SecretStore::Dbus(s);
                }
                match BuiltinStore::open() {
                    Ok(s) => {
                        tracing::info!("Secret store: builtin encrypted file");
                        SecretStore::Builtin(s)
                    }
                    Err(e) => {
                        tracing::warn!("No secret store available: {e}");
                        SecretStore::None
                    }
                }
            }
        }
    }

    pub fn store(&self, jid: &str, password: &str) -> Result<(), Box<dyn std::error::Error>> {
        match self {
            Self::Dbus(s) => s.store(jid, password),
            Self::Builtin(s) => s.store(jid, password),
            Self::None => Err("No secret store available".into()),
        }
    }

    pub fn retrieve(&self, jid: &str) -> Result<Option<String>, Box<dyn std::error::Error>> {
        match self {
            Self::Dbus(s) => s.retrieve(jid),
            Self::Builtin(s) => s.retrieve(jid),
            Self::None => Ok(None),
        }
    }

    pub fn delete(&self, jid: &str) -> Result<(), Box<dyn std::error::Error>> {
        match self {
            Self::Dbus(s) => s.delete(jid),
            Self::Builtin(s) => s.delete(jid),
            Self::None => Ok(()),
        }
    }

    pub fn is_available(&self) -> bool {
        !matches!(self, Self::None)
    }
}

// ---------------------------------------------------------------------------
// D-Bus backend — проверка доступности сессионной шины
// ---------------------------------------------------------------------------

/// D-Bus Secret Service backend (заглушка до полной реализации).
#[derive(Debug)]
pub struct DbusStore {
    // Проверяем только соединение с session bus
    _connection: zbus::Connection,
}

impl DbusStore {
    /// Проверить, доступен ли D-Bus, и вернуть store (или ошибку).
    fn try_open() -> Result<Self, Box<dyn std::error::Error>> {
        let rt = tokio::runtime::Handle::current();
        let conn = tokio::task::block_in_place(|| {
            rt.block_on(async { zbus::Connection::session().await })
        })?;
        tracing::info!("D-Bus session bus available");
        Ok(Self { _connection: conn })
    }

    fn store(&self, _jid: &str, _password: &str) -> Result<(), Box<dyn std::error::Error>> {
        Err("D-Bus store: полноценная реализация будет в M2".into())
    }

    fn retrieve(&self, _jid: &str) -> Result<Option<String>, Box<dyn std::error::Error>> {
        Ok(None)
    }

    fn delete(&self, _jid: &str) -> Result<(), Box<dyn std::error::Error>> {
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Builtin backend (AES-256-GCM encrypted file)
// ---------------------------------------------------------------------------

/// Builtin encrypted store.
#[derive(Debug)]
pub struct BuiltinStore {
    path: PathBuf,
    key: [u8; 32],
}

impl BuiltinStore {
    /// Открыть builtin store. Если ключа нет — генерирует новый.
    pub fn open() -> Result<Self, Box<dyn std::error::Error>> {
        let dir = config_dir();
        std::fs::create_dir_all(&dir)?;
        let key_path = dir.join("keyring.key");
        let secrets_path = dir.join("secrets.enc");

        let key = if key_path.exists() {
            let data = std::fs::read(&key_path)?;
            if data.len() == 32 {
                let mut k = [0u8; 32];
                k.copy_from_slice(&data);
                k
            } else {
                return Err(format!("Invalid key file length: {}", data.len()).into());
            }
        } else {
            let mut k = [0u8; 32];
            use rand::RngCore;
            rand::rngs::OsRng.fill_bytes(&mut k);
            std::fs::write(&key_path, k)?;
            k
        };

        Ok(Self {
            path: secrets_path,
            key,
        })
    }

    pub fn store(&self, jid: &str, password: &str) -> Result<(), Box<dyn std::error::Error>> {
        let mut secrets = self.load_secrets()?;
        secrets.insert(jid.to_owned(), password.to_owned());
        self.save_secrets(&secrets)
    }

    pub fn retrieve(&self, jid: &str) -> Result<Option<String>, Box<dyn std::error::Error>> {
        let secrets = self.load_secrets()?;
        Ok(secrets.get(jid).cloned())
    }

    pub fn delete(&self, jid: &str) -> Result<(), Box<dyn std::error::Error>> {
        let mut secrets = self.load_secrets()?;
        secrets.remove(jid);
        self.save_secrets(&secrets)
    }

    /// Загрузить и расшифровать secrets.enc.
    fn load_secrets(&self) -> Result<HashMap<String, String>, Box<dyn std::error::Error>> {
        if !self.path.exists() {
            return Ok(HashMap::new());
        }
        let data = std::fs::read(&self.path)?;
        if data.is_empty() {
            return Ok(HashMap::new());
        }
        // Формат: nonce (12 bytes) + ciphertext
        if data.len() < 12 {
            return Err("Truncated secrets file".into());
        }
        let (nonce_bytes, ciphertext) = data.split_at(12);

        use aes_gcm::aead::Aead;
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
        let key = aes_gcm::Key::<Aes256Gcm>::from_slice(&self.key);
        let cipher = Aes256Gcm::new(key);
        let nonce = Nonce::from_slice(nonce_bytes);
        let plaintext = cipher
            .decrypt(nonce, ciphertext)
            .map_err(|e| format!("Decryption failed: {e}"))?;

        Ok(serde_json::from_slice(&plaintext)?)
    }

    /// Зашифровать и записать secrets.enc.
    fn save_secrets(&self, secrets: &HashMap<String, String>) -> Result<(), Box<dyn std::error::Error>> {
        let plaintext = serde_json::to_vec(secrets)?;

        use aes_gcm::aead::Aead;
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
        use rand::RngCore;

        let mut nonce_bytes = [0u8; 12];
        rand::rngs::OsRng.fill_bytes(&mut nonce_bytes);

        let key = aes_gcm::Key::<Aes256Gcm>::from_slice(&self.key);
        let cipher = Aes256Gcm::new(key);
        let nonce = Nonce::from_slice(&nonce_bytes);
        let ciphertext = cipher
            .encrypt(nonce, plaintext.as_slice())
            .map_err(|e| format!("Encryption failed: {e}"))?;

        let mut out = Vec::with_capacity(12 + ciphertext.len());
        out.extend_from_slice(&nonce_bytes);
        out.extend_from_slice(&ciphertext);
        std::fs::write(&self.path, out)?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Пути
// ---------------------------------------------------------------------------

/// Директория конфига xmpp-tui (~/.config/xmpp-tui).
fn config_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_CONFIG_HOME") {
        PathBuf::from(dir).join("xmpp-tui")
    } else if let Ok(home) = std::env::var("HOME") {
        PathBuf::from(home).join(".config/xmpp-tui")
    } else {
        PathBuf::from(".config/xmpp-tui")
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn test_builtin_store_roundtrip() {
        let dir = std::env::temp_dir().join(format!("xmpp-tui-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("XDG_CONFIG_HOME", dir.to_str().unwrap());

        let store = BuiltinStore::open().expect("open builtin store");
        store.store("test@example.org", "hunter2").unwrap();
        assert_eq!(
            store.retrieve("test@example.org").unwrap(),
            Some("hunter2".into())
        );

        // Переоткрытие — читает существующий ключ
        let store2 = BuiltinStore::open().expect("reopen");
        assert_eq!(
            store2.retrieve("test@example.org").unwrap(),
            Some("hunter2".into())
        );

        store2.delete("test@example.org").unwrap();
        assert_eq!(store2.retrieve("test@example.org").unwrap(), None);

        std::env::remove_var("XDG_CONFIG_HOME");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_builtin_store_empty() {
        let dir = std::env::temp_dir().join(format!("xmpp-tui-test-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("XDG_CONFIG_HOME", dir.to_str().unwrap());

        let store = BuiltinStore::open().expect("open");
        assert_eq!(store.retrieve("nonexistent@test").unwrap(), None);

        std::env::remove_var("XDG_CONFIG_HOME");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_builtin_store_multiple() {
        let dir = std::env::temp_dir().join(format!("xmpp-tui-test-multi-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("XDG_CONFIG_HOME", dir.to_str().unwrap());

        let store = BuiltinStore::open().expect("open");
        store.store("a@test", "aaa").unwrap();
        store.store("b@test", "bbb").unwrap();
        store.store("c@test", "ccc").unwrap();

        assert_eq!(store.retrieve("a@test").unwrap(), Some("aaa".into()));
        assert_eq!(store.retrieve("b@test").unwrap(), Some("bbb".into()));
        assert_eq!(store.retrieve("c@test").unwrap(), Some("ccc".into()));

        store.delete("b@test").unwrap();
        assert_eq!(store.retrieve("b@test").unwrap(), None);
        assert_eq!(store.retrieve("a@test").unwrap(), Some("aaa".into()));
        assert_eq!(store.retrieve("c@test").unwrap(), Some("ccc".into()));

        std::env::remove_var("XDG_CONFIG_HOME");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_secret_store_none() {
        let store = SecretStore::None;
        assert!(!store.is_available());
        assert!(store.retrieve("test@test").unwrap().is_none());
        assert!(store.store("test@test", "pw").is_err());
    }

    #[test]
    fn test_serde_json_roundtrip() {
        let mut m = HashMap::new();
        m.insert("user@host".into(), "secret123".into());
        m.insert("user2@host".into(), "secret456".into());

        let json = serde_json::to_vec(&m).unwrap();
        let m2: HashMap<String, String> = serde_json::from_slice(&json).unwrap();
        assert_eq!(m, m2);
    }
}
