//! OMEMO (XEP-0384) — key management infrastructure (v0).
//!
//! ## Компоненты
//! - IdentityKeyPair — ключ подписи (Ed25519)
//! - SignedPreKey — эфемерный ключ X25519 с подписью
//! - PreKeyPool — пул одноразовых пред-ключей X25519
//! - Bundle — публикуемый набор ключей
//!
//! ## Формат хранения
//! `~/.config/xmpp-tui/omemo/`:
//! - identity.key / identity.pub
//! - signed_prekey.key / signed_prekey.pub / signed_prekey.sig
//! - prekeys/{id}.key

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

// ---------------------------------------------------------------------------
// Типы
// ---------------------------------------------------------------------------

/// Пара идентификационного ключа (Ed25519).
#[derive(Debug, Clone)]
pub struct IdentityKeyPair {
    pub public: Vec<u8>,
    pub private: Vec<u8>,
}

/// Подписанный пред-ключ X25519.
#[derive(Debug, Clone)]
pub struct SignedPreKey {
    pub key_pair: KeyPair,
    pub signature: Vec<u8>,
}

/// Одноразовый пред-ключ X25519.
#[derive(Debug, Clone)]
pub struct PreKey {
    pub id: u32,
    pub key_pair: KeyPair,
}

/// Абстрактная пара ключей (raw bytes).
#[derive(Debug, Clone)]
pub struct KeyPair {
    pub public: Vec<u8>,
    pub private: Vec<u8>,
}

/// Bundle — публикуется в PEP.
#[derive(Debug, Clone)]
pub struct Bundle {
    pub identity_key: Vec<u8>,
    pub signed_prekey: SignedPreKey,
    pub prekeys: Vec<PreKey>,
}

/// Менеджер OMEMO ключей.
#[derive(Debug)]
pub struct OmemoManager {
    dir: PathBuf,
    identity: Option<IdentityKeyPair>,
    next_prekey_id: AtomicU32,
}

impl OmemoManager {
    /// Открыть (или создать) OMEMO key store.
    pub fn open() -> Result<Self, Box<dyn std::error::Error>> {
        let dir = omemo_dir();
        std::fs::create_dir_all(&dir)?;
        std::fs::create_dir_all(dir.join("prekeys"))?;

        let identity = Self::load_identity(&dir)?;
        let next_id = Self::scan_max_prekey_id(&dir);
        // Если есть ключи на диске, следующий ID будет max+1.
        // Если диска нет, начинаем с 0.
        let initial = if next_id > 0 || std::fs::read_dir(dir.join("prekeys")).is_ok_and(|mut d| d.next().is_some()) {
            next_id + 1
        } else {
            0
        };

        Ok(Self { dir, identity, next_prekey_id: AtomicU32::new(initial) })
    }

    /// Загрузить identity key, если существует.
    fn load_identity(dir: &std::path::Path) -> Result<Option<IdentityKeyPair>, Box<dyn std::error::Error>> {
        let pub_path = dir.join("identity.pub");
        let priv_path = dir.join("identity.key");

        if pub_path.exists() && priv_path.exists() {
            let public = std::fs::read(&pub_path)?;
            let private = std::fs::read(&priv_path)?;
            Ok(Some(IdentityKeyPair { public, private }))
        } else {
            Ok(None)
        }
    }

    /// Сгенерировать новый identity key (Ed25519).
    pub fn generate_identity(&mut self) -> Result<&IdentityKeyPair, Box<dyn std::error::Error>> {
        use ed25519_dalek::SigningKey;

        let mut csprng = rand::rngs::OsRng;
        let signing_key = SigningKey::generate(&mut csprng);
        let verifying_key = signing_key.verifying_key();

        let pair = IdentityKeyPair {
            public: verifying_key.to_bytes().to_vec(),
            private: signing_key.to_bytes().to_vec(),
        };

        std::fs::write(self.dir.join("identity.pub"), &pair.public)?;
        std::fs::write(self.dir.join("identity.key"), &pair.private)?;

        self.identity = Some(pair);
        Ok(self.identity.as_ref().unwrap())
    }

    /// Получить identity key (сгенерировать при первом вызове).
    pub fn identity(&mut self) -> Result<&IdentityKeyPair, Box<dyn std::error::Error>> {
        if self.identity.is_none() {
            self.generate_identity()?;
        }
        Ok(self.identity.as_ref().unwrap())
    }

    /// Сгенерировать X25519 ключ в виде raw bytes.
    fn generate_x25519_keypair() -> KeyPair {
        use rand::RngCore;
        use curve25519_dalek::{MontgomeryPoint, Scalar};

        // Приватный ключ: 32 случайных байта
        let mut private_bytes = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut private_bytes);

        // Приводим к скаляру и обнуляем 3 младших бита, устанавливаем 2 старших
        // (clamping по RFC 7748)
        private_bytes[0] &= 248;
        private_bytes[31] &= 127;
        private_bytes[31] |= 64;

        let scalar = Scalar::from_bytes_mod_order(private_bytes);
        let basepoint = curve25519_dalek::constants::X25519_BASEPOINT;
        let public_point: MontgomeryPoint = scalar * basepoint;
        let public_bytes = public_point.to_bytes();

        KeyPair {
            public: public_bytes.to_vec(),
            private: private_bytes.to_vec(),
        }
    }

    /// Сгенерировать и сохранить signed prekey.
    pub fn generate_signed_prekey(&self) -> Result<SignedPreKey, Box<dyn std::error::Error>> {
        use ed25519_dalek::{Signer, SigningKey};

        let identity = self.identity
            .as_ref()
            .ok_or("Identity key not generated yet")?;

        let key_pair = Self::generate_x25519_keypair();

        // Подписываем публичную часть identity-ключом
        let signing_key = SigningKey::from_bytes(
            &identity.private[..32].try_into()
                .map_err(|_| "invalid identity key length")?,
        );
        let signature = signing_key.sign(&key_pair.public);

        let signed = SignedPreKey {
            key_pair,
            signature: signature.to_bytes().to_vec(),
        };

        std::fs::write(self.dir.join("signed_prekey.pub"), &signed.key_pair.public)?;
        std::fs::write(self.dir.join("signed_prekey.key"), &signed.key_pair.private)?;
        std::fs::write(self.dir.join("signed_prekey.sig"), &signed.signature)?;

        Ok(signed)
    }

    /// Загрузить signed prekey.
    pub fn load_signed_prekey(&self) -> Result<Option<SignedPreKey>, Box<dyn std::error::Error>> {
        let pub_path = self.dir.join("signed_prekey.pub");
        let priv_path = self.dir.join("signed_prekey.key");
        let sig_path = self.dir.join("signed_prekey.sig");

        if pub_path.exists() && priv_path.exists() && sig_path.exists() {
            Ok(Some(SignedPreKey {
                key_pair: KeyPair {
                    public: std::fs::read(&pub_path)?,
                    private: std::fs::read(&priv_path)?,
                },
                signature: std::fs::read(&sig_path)?,
            }))
        } else {
            Ok(None)
        }
    }

    /// Сгенерировать пул одноразовых пред-ключей.
    pub fn generate_prekeys(&self, count: u32) -> Result<Vec<PreKey>, Box<dyn std::error::Error>> {
        let start_id = self.next_prekey_id.fetch_add(count, Ordering::Relaxed);
        let mut keys = Vec::with_capacity(count as usize);

        for i in 0..count {
            let id = start_id + i;
            let key_pair = Self::generate_x25519_keypair();

            let path = self.dir.join("prekeys").join(format!("{id}.key"));
            std::fs::write(&path, &key_pair.private)?;

            keys.push(PreKey { id, key_pair });
        }
        Ok(keys)
    }

    /// Следующий доступный ID для prekey (атомарный счётчик).
    pub fn next_prekey_id(&self) -> u32 {
        self.next_prekey_id.load(Ordering::Relaxed)
    }

    /// Просканировать файлы на диске и найти максимальный ID prekey.
    fn scan_max_prekey_id(dir: &Path) -> u32 {
        let prekey_dir = dir.join("prekeys");
        let mut max_id = 0u32;
        if let Ok(entries) = std::fs::read_dir(&prekey_dir) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                if let Some(name_str) = name.to_str() {
                    if let Some(stem) = name_str.strip_suffix(".key") {
                        if let Ok(id) = stem.parse::<u32>() {
                            if id > max_id { max_id = id; }
                        }
                    }
                }
            }
        }
        max_id
    }

    /// Собрать Bundle для публикации.
    pub fn build_bundle(&self) -> Result<Bundle, Box<dyn std::error::Error>> {
        let identity = self.identity
            .as_ref()
            .ok_or("Identity key not generated")?;

        let signed_prekey = self.load_signed_prekey()?
            .ok_or("Signed prekey not generated")?;

        let prekeys = self.load_prekeys(100)?;

        Ok(Bundle {
            identity_key: identity.public.clone(),
            signed_prekey,
            prekeys,
        })
    }

    /// Загрузить до N одноразовых пред-ключей.
    fn load_prekeys(&self, max: usize) -> Result<Vec<PreKey>, Box<dyn std::error::Error>> {
        let prekey_dir = self.dir.join("prekeys");
        let mut keys = Vec::new();

        if let Ok(entries) = std::fs::read_dir(&prekey_dir) {
            for entry in entries.flatten() {
                if keys.len() >= max { break; }
                let name = entry.file_name();
                if let Some(name_str) = name.to_str() {
                    if let Some(stem) = name_str.strip_suffix(".key") {
                        if let Ok(id) = stem.parse::<u32>() {
                            let private = std::fs::read(entry.path())?;
                            keys.push(PreKey {
                                id,
                                key_pair: KeyPair {
                                    public: private.clone(), // заглушка
                                    private,
                                },
                            });
                        }
                    }
                }
            }
        }
        Ok(keys)
    }
}

// ---------------------------------------------------------------------------
// Пути
// ---------------------------------------------------------------------------

fn omemo_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_CONFIG_HOME") {
        PathBuf::from(dir).join("xmpp-tui/omemo")
    } else if let Ok(home) = std::env::var("HOME") {
        PathBuf::from(home).join(".config/xmpp-tui/omemo")
    } else {
        PathBuf::from(".config/xmpp-tui/omemo")
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn setup_temp(name: &str) -> TempGuard {
        let dir = std::env::temp_dir()
            .join(format!("xmpp-tui-omemo-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let saved = std::env::var("XDG_CONFIG_HOME").ok();
        std::env::set_var("XDG_CONFIG_HOME", dir.to_str().unwrap());
        TempGuard { saved, dir }
    }

    /// Guard: восстанавливает XDG_CONFIG_HOME и чистит temp.
    struct TempGuard {
        saved: Option<String>,
        dir: std::path::PathBuf,
    }

    impl Drop for TempGuard {
        fn drop(&mut self) {
            if let Some(ref v) = self.saved {
                std::env::set_var("XDG_CONFIG_HOME", v);
            } else {
                std::env::remove_var("XDG_CONFIG_HOME");
            }
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn test_generate_identity() {
        let _guard = setup_temp("identity");
        let mut mgr = OmemoManager::open().unwrap();
        let identity = mgr.generate_identity().unwrap();
        assert_eq!(identity.public.len(), 32);
        assert_eq!(identity.private.len(), 32);
    }

    #[test]
    fn test_identity_persistence() {
        let _guard = setup_temp("persist");
        let pub_before;
        {
            let mut mgr = OmemoManager::open().unwrap();
            let id = mgr.generate_identity().unwrap();
            pub_before = id.public.clone();
        }
        let mut mgr = OmemoManager::open().unwrap();
        let id = mgr.identity().unwrap();
        assert_eq!(id.public, pub_before);
    }

    #[test]
    fn test_generate_signed_prekey() {
        let _guard = setup_temp("signed");
        let mut mgr = OmemoManager::open().unwrap();
        mgr.generate_identity().unwrap();

        let signed = mgr.generate_signed_prekey().unwrap();
        assert_eq!(signed.key_pair.public.len(), 32);
        assert_eq!(signed.key_pair.private.len(), 32);
        assert!(!signed.signature.is_empty());

        let loaded = mgr.load_signed_prekey().unwrap().unwrap();
        assert_eq!(loaded.key_pair.public, signed.key_pair.public);
    }

    #[test]
    fn test_generate_prekeys() {
        let _guard = setup_temp("prekeys");
        let mut mgr = OmemoManager::open().unwrap();
        mgr.generate_identity().unwrap();

        let prekeys = mgr.generate_prekeys(5).unwrap();
        assert_eq!(prekeys.len(), 5);

        let more = mgr.generate_prekeys(3).unwrap();
        assert_eq!(more[0].id, 5);
    }

    #[test]
    fn test_build_bundle() {
        let _guard = setup_temp("bundle");
        let mut mgr = OmemoManager::open().unwrap();
        mgr.generate_identity().unwrap();
        mgr.generate_signed_prekey().unwrap();
        mgr.generate_prekeys(10).unwrap();

        let bundle = mgr.build_bundle().unwrap();
        assert_eq!(bundle.identity_key.len(), 32);
        assert_eq!(bundle.signed_prekey.key_pair.public.len(), 32);
        assert!(!bundle.prekeys.is_empty());
    }

    #[test]
    fn test_next_prekey_id_empty() {
        let _guard = setup_temp("nextid");
        let mgr = OmemoManager::open().unwrap();
        assert_eq!(mgr.next_prekey_id(), 0);
    }
}
