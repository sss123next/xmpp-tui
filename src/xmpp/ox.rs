//! OpenPGP for XMPP (XEP-0373): состояние и кэш ключей.

use std::collections::HashMap;
use xmpp_parsers::jid::BareJid;

use crate::config::OxEncryptMode;
use crate::xep_0373::OxManager;

/// Кэш публичных ключей контактов (BareJid → ASCII-armored public key).
pub type OxKeyCache = HashMap<BareJid, String>;

/// Состояние OX (XEP-0373): менеджер ключей, кэш чужих ключей, флаг включения.
#[derive(Debug)]
pub struct OxState {
    /// OX включён в конфиге аккаунта.
    pub enabled: bool,
    /// Режим шифрования исходящих (`account.openpgp.encrypt`).
    pub encrypt: OxEncryptMode,
    /// Менеджер ключей (генерация, подпись, верификация).
    pub manager: Option<OxManager>,
    /// Кэш публичных ключей контактов (BareJid → ASCII-armor).
    pub key_cache: OxKeyCache,
}

impl OxState {
    /// Открыть OX-состояние по конфигу аккаунта. `jid` — bare JID: ключи
    /// живут в каталоге аккаунта, иначе два аккаунта подписывались бы одним
    /// профилем.
    pub fn from_config(jid: &str, ox_enabled: bool, encrypt: OxEncryptMode) -> Self {
        let manager = if ox_enabled {
            match OxManager::open_for(jid) {
                Ok(mut mgr) => {
                    if let Err(e) = mgr.ensure_key() {
                        tracing::warn!("OX key setup failed: {e}");
                    }
                    Some(mgr)
                }
                Err(e) => {
                    tracing::warn!("OX init failed: {e}");
                    None
                }
            }
        } else {
            None
        };
        OxState {
            enabled: ox_enabled,
            encrypt,
            manager,
            key_cache: OxKeyCache::new(),
        }
    }

    /// Есть ли менеджер (OX полноценно работает).
    pub fn is_active(&self) -> bool {
        self.manager.is_some()
    }

    /// Ссылка на менеджер, если активен.
    pub fn manager_ref(&self) -> Option<&OxManager> {
        self.manager.as_ref()
    }

    /// Отпечаток собственного ключа, если доступен.
    pub fn fingerprint(&self) -> Option<String> {
        self.manager.as_ref().and_then(|m| m.fingerprint().ok())
    }

    /// Количество кэшированных ключей.
    pub fn cached_key_count(&self) -> usize {
        self.key_cache.len()
    }
}
