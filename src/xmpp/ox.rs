//! OpenPGP for XMPP (XEP-0373): состояние, кэш и хранилище ключей.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use xmpp_parsers::jid::BareJid;

use crate::config::OxEncryptMode;
use crate::xep_0373::{fingerprint_of_armored, OxManager};

/// Кэш публичных ключей контактов (BareJid → ASCII-armored public key).
pub type OxKeyCache = HashMap<BareJid, String>;

/// Доверие к ключу контакта (TOFU — trust on first use).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OxTrust {
    /// Подтверждённый ключ: шифруем на него и сверяем подписи.
    Trusted,
    /// Отпечаток сменился: новый ключ ждёт ручного подтверждения
    /// (`/ox trust`), до него шифрование контакта остановлено.
    Pending,
}

/// Одна строка `contacts.json` — связь контакта с подтверждённым ключом.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OxContact {
    /// Bare JID контакта (в файле — строка).
    pub jid: String,
    /// Подтверждённый отпечаток: тот, на который шифруем сейчас.
    pub fingerprint: String,
    /// Новый отпечаток при подмене: ключ уже лежит на диске, но не
    /// используется, пока не подтвердят.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending: Option<String>,
    /// Unix-секунды первой встречи и последнего появления ключа.
    pub first_seen: u64,
    pub last_seen: u64,
    pub trust: OxTrust,
    /// Откуда ключ взялся: `"pep"`, `"import"` — для `/ox keys`.
    pub mode: String,
}

/// Результат записи ключа в хранилище.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OxKeyOutcome {
    /// Первый ключ контакта — доверяем при первой встрече, индекс привязан.
    Added { fingerprint: String },
    /// Тот же отпечаток, что уже подтверждён (или уже ждёт подтверждения).
    Same,
    /// Подмена: старый ключ **сохранён** и остаётся подтверждённым, новый
    /// лёг на диск и ждёт `/ox trust`.
    Changed { old: String, new: String },
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Хранилище чужих ключей: `openpgp/keys/<FPR>.asc` + `openpgp/contacts.json`.
///
/// Память (`key_cache`) — рабочий индекс, а правда о связке «jid → ключ» живёт
/// на диске: без этого каждый рестарт был бы новой первой встречей, а TOFU без
/// переживающей рестарт истории — игрушка. Оба файла — приватные (`0600`,
/// каталог `0700`): список контактов и их ключи виден всем на машине не должен.
#[derive(Debug)]
pub struct KeyStore {
    dir: PathBuf,
    contacts: HashMap<BareJid, OxContact>,
}

impl KeyStore {
    /// Открыть (создав) хранилище в каталоге ключей аккаунта.
    ///
    /// Отсутствие `contacts.json` — не ошибка, а пустое хранилище; битый —
    /// ошибка, которую вызывающий обязан озвучить: молча перезаписать
    /// единственный экземпляр связей между контактами и ключами нельзя.
    pub fn open(dir: &Path) -> Result<Self, String> {
        for d in [dir, &dir.join("keys")] {
            std::fs::create_dir_all(d).map_err(|e| format!("каталог {}: {e}", d.display()))?;
            crate::secret::private_dir(d)
                .map_err(|e| format!("права каталога {}: {e}", d.display()))?;
        }
        let mut store = KeyStore { dir: dir.to_path_buf(), contacts: HashMap::new() };
        store.load()?;
        Ok(store)
    }

    /// Только чтение: после рестарта подтверждённые ключи возвращаем в
    /// рабочий индекс, контакты с неподтверждённой подменой — в лист ожидания.
    ///
    /// Ключа на диске нет (его удалили руками) — контакт остаётся в индексе
    /// пустым, но не выпадает: молча потерять связку хуже, чем предупреждение.
    pub fn load_into(&self, cache: &mut OxKeyCache, pending: &mut HashSet<BareJid>) {
        for (bare, c) in &self.contacts {
            if c.pending.is_some() {
                pending.insert(bare.clone());
            }
            match self.read_key(&c.fingerprint) {
                Ok(armor) => {
                    cache.insert(bare.clone(), armor);
                }
                Err(e) => tracing::warn!("OX: ключ {bare} ({}) не читается: {e}", c.fingerprint),
            }
        }
    }

    fn load(&mut self) -> Result<(), String> {
        let path = self.dir.join("contacts.json");
        let bytes = match std::fs::read(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(format!("{}: {e}", path.display())),
            Ok(b) => b,
        };
        if bytes.is_empty() {
            return Ok(());
        }
        let list: Vec<OxContact> =
            serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        for c in list {
            if let Ok(bare) = c.jid.parse::<BareJid>() {
                self.contacts.insert(bare, c);
            } else {
                tracing::warn!("OX: контакт «{}» в contacts.json — не JID, строка пропущена", c.jid);
            }
        }
        Ok(())
    }

    fn save(&self) -> Result<(), String> {
        let mut list: Vec<&OxContact> = self.contacts.values().collect();
        list.sort_by(|a, b| a.jid.cmp(&b.jid));
        let json = serde_json::to_vec_pretty(&list).map_err(|e| e.to_string())?;
        // Не атомарно — теряемо: contacts.json переписывается целиком, и
        // полстроки после обрыва записи убьют все связи разом. Потому
        // tmp + rename.
        let tmp = self.dir.join("contacts.json.tmp");
        crate::secret::write_private(&tmp, &json).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, self.dir.join("contacts.json")).map_err(|e| e.to_string())
    }

    fn key_path(&self, fpr: &str) -> Result<PathBuf, String> {
        // Имя файла строится из отпечатка — пусть хотя бы оно не гуляет
        // по каталогам: отпечаток это hex, всё остальное не отпечаток.
        if fpr.is_empty() || !fpr.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("«{fpr}» не похоже на отпечаток"));
        }
        Ok(self.dir.join("keys").join(format!("{fpr}.asc")))
    }

    fn write_key(&self, fpr: &str, armor: &str) -> Result<(), String> {
        let path = self.key_path(fpr)?;
        crate::secret::write_private(&path, armor.as_bytes())
            .map_err(|e| format!("{}: {e}", path.display()))
    }

    fn read_key(&self, fpr: &str) -> Result<String, String> {
        let path = self.key_path(fpr)?;
        std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Записать ключ контакта. Броня уезжает на disk ДО индекса: осиротевший
    /// ключ видим, а индекс на несуществующий файл — ложь в contacts.json.
    ///
    /// Подмену НЕ гасим молча: `Changed` поднимает `OxKeyChanged`, старый
    /// ключ остаётся подтверждённым (и в индексе — старые сообщения и подписи
    /// обязаны читаться), новый ждёт подтверждения.
    pub fn record(
        &mut self,
        bare: &BareJid,
        armor: &str,
        mode: &str,
        cache: &mut OxKeyCache,
    ) -> Result<OxKeyOutcome, String> {
        let fpr = fingerprint_of_armored(armor).map_err(|e| format!("ключ не читается: {e}"))?;
        self.write_key(&fpr, armor)?;
        let now = now_secs();
        let outcome = match self.contacts.get_mut(bare) {
            None => {
                self.contacts.insert(
                    bare.clone(),
                    OxContact {
                        jid: bare.to_string(),
                        fingerprint: fpr.clone(),
                        pending: None,
                        first_seen: now,
                        last_seen: now,
                        trust: OxTrust::Trusted,
                        mode: mode.to_string(),
                    },
                );
                cache.insert(bare.clone(), armor.to_string());
                OxKeyOutcome::Added { fingerprint: fpr }
            }
            Some(c) if c.fingerprint == fpr || c.pending.as_deref() == Some(fpr.as_str()) => {
                c.last_seen = now;
                OxKeyOutcome::Same
            }
            Some(c) => {
                c.pending = Some(fpr.clone());
                c.trust = OxTrust::Pending;
                c.last_seen = now;
                OxKeyOutcome::Changed { old: c.fingerprint.clone(), new: fpr }
            }
        };
        self.save()?;
        Ok(outcome)
    }

    /// Подтвердить ожидающий ключ (`/ox trust`): кандидат становится
    /// подтверждённым, индекс привязывается к нему. Возвращает подтверждённый
    /// отпечаток, если ждать было чего.
    pub fn trust(&mut self, bare: &BareJid, cache: &mut OxKeyCache) -> Result<Option<String>, String> {
        let Some(c) = self.contacts.get_mut(bare) else { return Ok(None) };
        let Some(new_fpr) = c.pending.take() else {
            c.trust = OxTrust::Trusted;
            self.save()?;
            return Ok(None);
        };
        c.fingerprint = new_fpr.clone();
        c.trust = OxTrust::Trusted;
        self.save()?;
        let armor = self.read_key(&new_fpr)?;
        cache.insert(bare.clone(), armor);
        Ok(Some(new_fpr))
    }

    /// Забыть контакт целиком: и подтверждённый ключ, и кандидата («оба»),
    /// и строку индекса, и привязку в рабочем индексе.
    pub fn forget(&mut self, bare: &BareJid, cache: &mut OxKeyCache) -> Result<(), String> {
        if let Some(c) = self.contacts.remove(bare) {
            if let Ok(p) = self.key_path(&c.fingerprint) {
                let _ = std::fs::remove_file(p);
            }
            if let Some(pending) = c.pending {
                if let Ok(p) = self.key_path(&pending) {
                    let _ = std::fs::remove_file(p);
                }
            }
            self.save()?;
        }
        cache.remove(bare);
        Ok(())
    }

    /// Все контакты — для `/ox keys` (шаг 6).
    pub fn contacts(&self) -> impl Iterator<Item = (&BareJid, &OxContact)> {
        self.contacts.iter()
    }

    pub fn contact(&self, bare: &BareJid) -> Option<&OxContact> {
        self.contacts.get(bare)
    }
}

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
    /// Хранилище чужих ключей на диске. `None` — OX выключен или каталог
    /// не открылся (тогда связи живут только до рестарта, и это в журнал).
    pub keystore: Option<KeyStore>,
    /// TOFU: контакты, у которых отпечаток сменился и не подтверждён.
    /// Шифрование на них остановлено — и в `auto`, и в `always`: открытый
    /// текст при сменившемся ключе был бы ровно тем даунгрейдом, от которого
    /// TOFU и защищает.
    pub key_pending: HashSet<BareJid>,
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
        let mut state = OxState {
            enabled: ox_enabled,
            encrypt,
            manager,
            key_cache: OxKeyCache::new(),
            keystore: None,
            key_pending: HashSet::new(),
        };
        if ox_enabled {
            if let Some(dir) = crate::paths::openpgp_dir(jid) {
                match KeyStore::open(&dir) {
                    Ok(store) => {
                        store.load_into(&mut state.key_cache, &mut state.key_pending);
                        state.keystore = Some(store);
                    }
                    Err(e) => tracing::warn!(
                        "OX: хранилище ключей собеседников не открыто ({e}) — \
                         связи будут жить только до рестарта"
                    ),
                }
            }
        }
        state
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

    /// Подтвердить ожидающий ключ контакта (`/ox trust`): привязать индекс к
    /// кандидату и снять контакт с листа ожидания.
    pub fn trust_key(&mut self, bare: &BareJid) -> Result<Option<String>, String> {
        let Some(store) = self.keystore.as_mut() else {
            return Err("хранилище ключей недоступно".to_string());
        };
        let confirmed = store.trust(bare, &mut self.key_cache)?;
        if confirmed.is_some() {
            self.key_pending.remove(bare);
        }
        Ok(confirmed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;
    use tempfile::TempDir;

    fn bare(who: &str) -> BareJid {
        BareJid::from_str(who).unwrap()
    }

    /// Живой менеджер с ключом в tempdir: armored-ключи берём настоящие,
    /// чучела отпечатков тест на подмену и не отличили бы от живых.
    fn keyed(tag: &str) -> (OxManager, TempDir) {
        let dir = TempDir::with_prefix(format!("xmpp-tui-keystore-{tag}-")).unwrap();
        let mut mgr = OxManager::open_at(dir.path()).expect("каталог ключей");
        mgr.ensure_key().expect("ключ создан");
        (mgr, dir)
    }

    fn keystore(tag: &str) -> (KeyStore, TempDir) {
        let dir = TempDir::with_prefix(format!("xmpp-tui-ks-dir-{tag}-")).unwrap();
        let openpgp = dir.path().join("openpgp");
        (KeyStore::open(&openpgp).expect("хранилище открыто"), dir)
    }

    fn reopen(d: &TempDir, cache: &mut OxKeyCache, pending: &mut HashSet<BareJid>) {
        let store = KeyStore::open(&d.path().join("openpgp")).expect("повторное открытие");
        store.load_into(cache, pending);
    }

    /// Ключ, записанный в этом процессе, обязан дожить до следующего: без
    /// этого каждый рестарт — новая первая встреча, а TOFU без истории за
    /// рестарт — игрушка.
    #[test]
    fn записанный_ключ_переживает_рестарт() {
        let (mut store, d) = keystore("reload");
        let (alice, _da) = keyed("reload-alice");
        let armor = alice.public_key_armored().unwrap();
        let mut cache = OxKeyCache::new();
        let outcome = store
            .record(&bare("alice@example.org"), &armor, "pep", &mut cache)
            .expect("запись");
        assert_eq!(
            outcome,
            OxKeyOutcome::Added { fingerprint: armor_fpr(&armor) },
            "первый ключ — доверие при первой встрече"
        );
        assert_eq!(cache.get(&bare("alice@example.org")).map(String::as_str), Some(armor.as_str()));

        let mut cache2 = OxKeyCache::new();
        let mut pending2 = HashSet::new();
        reopen(&d, &mut cache2, &mut pending2);
        assert_eq!(
            cache2.get(&bare("alice@example.org")).map(String::as_str),
            Some(armor.as_str()),
            "после рестарта индекс обязан быть собран с диска"
        );
        assert!(pending2.is_empty());
    }

    /// Подмена ключа не съедает старый: старый остаётся подтверждённым (на
    /// нём держатся старые сообщения и подписи), новый — только кандидат.
    #[test]
    fn подмена_не_съедает_старый_ключ() {
        let (mut store, d) = keystore("swap");
        let (alice, _da) = keyed("swap-alice");
        let (mallory, _dm) = keyed("swap-mallory");
        let alice_armor = alice.public_key_armored().unwrap();
        let mallory_armor = mallory.public_key_armored().unwrap();
        let mut cache = OxKeyCache::new();

        store.record(&bare("alice@example.org"), &alice_armor, "pep", &mut cache).unwrap();
        let outcome = store
            .record(&bare("alice@example.org"), &mallory_armor, "pep", &mut cache)
            .expect("второй ключ");
        assert_eq!(
            outcome,
            OxKeyOutcome::Changed { old: armor_fpr(&alice_armor), new: armor_fpr(&mallory_armor) },
            "смена отпечатка обязана быть названа, а не проглочена"
        );
        assert_eq!(
            cache.get(&bare("alice@example.org")).map(String::as_str),
            Some(alice_armor.as_str()),
            "индекс обязан остаться на старом ключе"
        );

        // И после рестарта — тот же порядок: старый подтверждён, новый ждёт.
        let mut cache2 = OxKeyCache::new();
        let mut pending2 = HashSet::new();
        reopen(&d, &mut cache2, &mut pending2);
        assert_eq!(cache2.get(&bare("alice@example.org")).map(String::as_str), Some(alice_armor.as_str()));
        assert!(pending2.contains(&bare("alice@example.org")), "лист ожидания обязан пережить рестарт");
        let c = store.contact(&bare("alice@example.org")).expect("строка контакта");
        assert_eq!(c.trust, OxTrust::Pending);
        assert!(store.key_path(&armor_fpr(&mallory_armor)).unwrap().exists(), "новый ключ сохранён на диске");
    }

    /// `/ox trust` привязывает кандидата: он становится подтверждённым,
    /// индекс переселяется на него, лист ожидания пустеет — и всё это
    /// переживает следующий рестарт.
    #[test]
    fn подтверждение_привязывает_новый_ключ() {
        let (mut store, d) = keystore("trust");
        let (alice, _da) = keyed("trust-alice");
        let (mallory, _dm) = keyed("trust-mallory");
        let alice_armor = alice.public_key_armored().unwrap();
        let mallory_armor = mallory.public_key_armored().unwrap();
        let mut cache = OxKeyCache::new();
        let mut pending = HashSet::new();
        let who = bare("alice@example.org");

        store.record(&who, &alice_armor, "pep", &mut cache).unwrap();
        store.record(&who, &mallory_armor, "pep", &mut cache).unwrap();
        pending.insert(who.clone());

        let confirmed = store.trust(&who, &mut cache).expect("trust").expect("было что подтверждать");
        assert_eq!(confirmed, armor_fpr(&mallory_armor));
        assert_eq!(cache.get(&who).map(String::as_str), Some(mallory_armor.as_str()));
        assert!(store.contact(&who).unwrap().pending.is_none());

        pending.remove(&who);
        let mut cache2 = OxKeyCache::new();
        let mut pending2 = HashSet::new();
        reopen(&d, &mut cache2, &mut pending2);
        assert_eq!(cache2.get(&who).map(String::as_str), Some(mallory_armor.as_str()));
        assert!(pending2.is_empty(), "подтверждённое не возвращается в лист ожидания");
    }

    /// `/ox forget` убирает оба ключа — и подтверждённый, и кандидата:
    /// «забыть», оставив на диске скелет, — не forgetting.
    #[test]
    fn забвение_убирает_оба_ключа() {
        let (mut store, d) = keystore("forget");
        let (alice, _da) = keyed("forget-alice");
        let (mallory, _dm) = keyed("forget-mallory");
        let alice_armor = alice.public_key_armored().unwrap();
        let mallory_armor = mallory.public_key_armored().unwrap();
        let mut cache = OxKeyCache::new();
        let who = bare("alice@example.org");

        store.record(&who, &alice_armor, "pep", &mut cache).unwrap();
        store.record(&who, &mallory_armor, "pep", &mut cache).unwrap();
        store.forget(&who, &mut cache).expect("forget");

        assert!(cache.is_empty());
        assert!(!store.key_path(&armor_fpr(&alice_armor)).unwrap().exists());
        assert!(!store.key_path(&armor_fpr(&mallory_armor)).unwrap().exists());
        let mut cache2 = OxKeyCache::new();
        let mut pending2 = HashSet::new();
        reopen(&d, &mut cache2, &mut pending2);
        assert!(cache2.is_empty() && pending2.is_empty(), "contacts.json обязан тоже забыть");
    }

    /// Чужие ключи и список контактов — данные, которые не должен видеть
    /// каждый читатель машины: каталог 0700, файлы 0600.
    #[cfg(unix)]
    #[test]
    fn хранилище_закрыто_от_посторонних() {
        use std::os::unix::fs::PermissionsExt;
        let (mut store, d) = keystore("perms");
        let (alice, _da) = keyed("perms-alice");
        let alice_armor = alice.public_key_armored().unwrap();
        let mut cache = OxKeyCache::new();
        store.record(&bare("alice@example.org"), &alice_armor, "pep", &mut cache).unwrap();

        let openpgp = d.path().join("openpgp");
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&openpgp.join("keys")), 0o700, "каталог ключей");
        assert_eq!(mode(&openpgp.join("contacts.json")), 0o600, "индекс контактов");
        assert_eq!(mode(&store.key_path(&armor_fpr(&alice_armor)).unwrap()), 0o600, "файл ключа");
    }

    /// Битый `contacts.json` — ошибка вслух, а не тихая перезапись: в этом
    /// файле единственная копия связей «контакт → ключ».
    #[test]
    fn битый_индекс_не_затирается_молча() {
        let dir = TempDir::with_prefix("xmpp-tui-ks-broken-").unwrap();
        let openpgp = dir.path().join("openpgp");
        std::fs::create_dir_all(&openpgp).unwrap();
        std::fs::write(openpgp.join("contacts.json"), "{ не json").unwrap();
        assert!(KeyStore::open(&openpgp).is_err(), "битый индекс обязан быть озвучен");
        assert!(openpgp.join("contacts.json").exists(), "и не съеден открытием");
    }

    fn armor_fpr(armor: &str) -> String {
        fingerprint_of_armored(armor).unwrap()
    }
}
