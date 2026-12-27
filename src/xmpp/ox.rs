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

/// Счётчик id PEP-запросов. Префикс `ox-keys-` отличает их от `disco-` и
/// `upload-` в общем потоке IQ-ответов.
static FETCH_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Одна станция PEP-запроса на проводе: `node == None` — ждём disco#items,
/// `Some(узел)` — ждём pubsub items этого узла.
#[derive(Debug)]
pub(crate) struct OxFetch {
    bare: BareJid,
    node: Option<String>,
}

/// Решение машины [`OxState::fetch_step`]: что транспорту сделать с ответом.
#[derive(Debug, PartialEq)]
pub enum OxFetchStep {
    /// Отправить `<iq type='get'>` с этим payload на bare JID контакта.
    Ask {
        id: String,
        to: BareJid,
        payload: minidom::Element,
    },
    /// Ответ содержит ключи, чьи отпечатки совпали с именами узлов.
    Keys {
        bare: BareJid,
        keys: Vec<(String, String)>,
    },
    /// Запрос кончился без ключей: отказ сервера, пустой список узлов,
    /// чужой ключ в узле. `reason` — человеку, не в `debug!`.
    Failed { bare: BareJid, reason: String },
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

/// Путь к сохранённому ключу по отпечатку. Публично: `/ox export` пишет броню
/// на диск, не поднимая хранилища — у импортированного чужого ключа секретки
/// у нас нет и быть не может, а менеджер ради чтения файла не нужен вовсе.
///
/// Одно определение раскладки на всю программу: сдвинем `keys/` — за ним уедет
/// и экспорт, а не разъедется с ним.
pub fn contact_key_file(dir: &Path, fpr: &str) -> Result<PathBuf, String> {
    // Имя файла строится из отпечатка — пусть хотя бы оно не гуляет по
    // каталогам: отпечаток это hex, всё остальное не отпечаток.
    if fpr.is_empty() || !fpr.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("«{fpr}» не похоже на отпечаток"));
    }
    Ok(dir.join("keys").join(format!("{fpr}.asc")))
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
        contact_key_file(&self.dir, fpr)
    }

    fn write_key(&self, fpr: &str, armor: &str) -> Result<(), String> {
        let path = self.key_path(fpr)?;
        crate::secret::write_private(&path, armor.as_bytes())
            .map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Прочитать ключ по отпечатку. Публично: `/ox republish` публикует
    /// сохранённый ключ, не тревожа менеджера (у нас может и секретки-то его
    /// не быть — импортируем-то мы чужие публичные).
    pub fn read_key(&self, fpr: &str) -> Result<String, String> {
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
    /// PEP-запросы ключей в полёте: id станции → стадия. Один контакт держит
    /// не больше одного disco-запроса: без этого каждое неотправленное
    /// сообщение в `always` плодило бы новую пару IQ к одному и тому же
    /// адресату, а ответ пришёл бы ровно один.
    pub(crate) fetches: HashMap<String, OxFetch>,
    /// Режимы шифрования поверх аккаунтного, назначенные `/ox encrypt` по
    /// одному контакту. В памяти, не на диске: это жест человека на сессию,
    /// а не свойство ключа — пережить рестарт они не обещают.
    pub contact_modes: HashMap<BareJid, OxEncryptMode>,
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
            fetches: HashMap::new(),
            contact_modes: HashMap::new(),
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

    /// Начать PEP-запрос ключей контакта: disco#items на его bare JID
    /// (XEP-0373 §4). Возвращает id станции, по которому транспорт узнает
    /// ответ; `None` — OX выключен или запрос этому контакту уже в полёте
    /// (двойной IQ к одному адресату выдал бы один ответ на два вопроса).
    /// Своего ключа для запроса не нужно: связку «контакт → ключ» стоит
    /// сохранить и TOFU-историю завести даже пока наш ключ не готов.
    /// Саму станцию отправляет вызывающий — `OxState` провода не видит.
    pub fn begin_fetch(&mut self, contact: &BareJid) -> Option<String> {
        if !self.enabled {
            return None;
        }
        let already = self
            .fetches
            .values()
            .any(|f| &f.bare == contact && f.node.is_none());
        if already {
            return None;
        }
        let id = format!("ox-disco-{}", FETCH_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        self.fetches.insert(
            id.clone(),
            OxFetch { bare: contact.clone(), node: None },
        );
        Some(id)
    }

    /// Снять запрос с провода (станция не ушла) — иначе контакт навсегда
    /// останется «в полёте» и больше ключа не дождётся.
    pub fn cancel_fetch(&mut self, id: &str) {
        self.fetches.remove(id);
    }

    /// Ответ на IQ disco#items: превращаем узлы `public-keys:<fpr>` в
    /// запросы pubsub items. Возвращает шаги наружу (транспорту отправить);
    /// `None`, если id не наш. Пустой список узлов — [`OxFetchStep::Failed`],
    /// причину видит человек, а не журнал.
    pub fn fetch_disco_items(&mut self, id: &str, nodes: Vec<String>) -> Option<Vec<OxFetchStep>> {
        let fetch = self.fetches.remove(id)?;
        if nodes.is_empty() {
            return Some(vec![OxFetchStep::Failed {
                bare: fetch.bare,
                reason: "не публикует ключей OpenPGP".to_string(),
            }]);
        }
        let mut steps = Vec::new();
        for node in nodes {
            let item_id = format!(
                "ox-items-{}",
                FETCH_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            );
            let payload = crate::xep_0373::build_pubsub_items_request(&node);
            self.fetches.insert(
                item_id.clone(),
                OxFetch { bare: fetch.bare.clone(), node: Some(node) },
            );
            steps.push(OxFetchStep::Ask { id: item_id, to: fetch.bare.clone(), payload });
        }
        Some(steps)
    }

    /// Ответ на IQ pubsub items: сверяем ключ с именем узла (делает
    /// `extract_pubsub_public_keys`) и отдаём найденное наружу. `payload` —
    /// тело результата; пустой/чужой → Failed с причиной человеку.
    pub fn fetch_items_result(
        &mut self,
        id: &str,
        payload: Option<&minidom::Element>,
    ) -> Option<OxFetchStep> {
        let fetch = self.fetches.remove(id)?;
        let keys = match payload {
            Some(el) => crate::xep_0373::extract_pubsub_public_keys(el),
            None => Vec::new(),
        };
        if keys.is_empty() {
            let node = fetch.node.unwrap_or_default();
            return Some(OxFetchStep::Failed {
                bare: fetch.bare,
                reason: format!("узел {node} не содержит сверяющегося ключа"),
            });
        }
        Some(OxFetchStep::Keys { bare: fetch.bare, keys })
    }

    /// Отказ сервера на любой из наших PEP-запросов: снимаем станции с
    /// провода, отдаём причину наружу. `reason` — текст ошибки из IQ-error.
    pub fn fetch_failed(&mut self, id: &str, reason: &str) -> Option<OxFetchStep> {
        let fetch = self.fetches.remove(id)?;
        Some(OxFetchStep::Failed { bare: fetch.bare, reason: reason.to_string() })
    }

    /// Все id наших запросов в полёте — чтобы транспорт роутил ответы по
    /// префиксу, не угадывая назначение по содержимому.
    pub fn in_flight_fetch(&self, id: &str) -> bool {
        self.fetches.contains_key(id)
    }

    /// Режим шифрования для отправки этому контакту: персональное исключение
    /// `/ox encrypt` поверх аккаунтного правила.
    pub fn effective_encrypt(&self, bare: &BareJid) -> OxEncryptMode {
        self.contact_modes.get(bare).copied().unwrap_or(self.encrypt)
    }

    /// Назначить контакту режим (`Some`) или снять исключение (`None` —
    /// снова правит аккаунтное). Было ли что снимать — честно в возврате.
    pub fn set_contact_encrypt(&mut self, bare: &BareJid, mode: Option<OxEncryptMode>) -> bool {
        match mode {
            Some(mode) => {
                self.contact_modes.insert(bare.clone(), mode);
                true
            }
            None => self.contact_modes.remove(bare).is_some(),
        }
    }

    /// Сменить аккаунтный режим (`/ox encrypt <режим>`). Персональные
    /// исключения гасятся разом: после `off` исключение `always` означало бы
    /// «шифровать», когда человек только что сказал «не шифровать» — такое
    /// противоречие разрешает только явное назначение заново.
    pub fn set_encrypt(&mut self, mode: OxEncryptMode) {
        self.encrypt = mode;
        self.contact_modes.clear();
    }

    /// Забыть контакт (`/ox forget`): ключ с диска, кандидата, строку индекса
    /// и привязку из рабочего индекса. Плюс память-only запись, когда
    /// хранилища нет, — «забыть» не должно зависеть от того, открылся ли
    /// каталог. Возвращает, лежал ли ключ на диске.
    pub fn forget_key(&mut self, bare: &BareJid) -> Result<bool, String> {
        let had_store = match &mut self.keystore {
            Some(store) => {
                let had = store.contact(bare).is_some();
                store.forget(bare, &mut self.key_cache)?;
                had
            }
            None => {
                self.key_cache.remove(bare);
                false
            }
        };
        self.key_pending.remove(bare);
        self.contact_modes.remove(bare);
        Ok(had_store)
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

    // ---- PEP-запрос ключей контакта (шаг 5) ----

    /// Состояние с включённым OX: для ЗАПРОСА чужих ключей менеджер не нужен,
    /// решение только в флаге `enabled`.
    fn fetch_state() -> OxState {
        OxState {
            enabled: true,
            encrypt: OxEncryptMode::Off,
            manager: None,
            key_cache: OxKeyCache::new(),
            keystore: None,
            key_pending: HashSet::new(),
            fetches: HashMap::new(),
            contact_modes: HashMap::new(),
        }
    }

    /// Disco-узел, в котором сервер объявляет ключ с отпечатком `fpr`.
    fn pubkey_node(fpr: &str) -> String {
        format!("{}:{}", xmpp_parsers::ns::OX_PUBKEYS, fpr)
    }

    /// Прокрутить disco-ответ с одним узлом и вернуть id вислящего
    /// items-запроса — тестам про отказ нужен именно свежий запрос на каждый выстрел.
    fn start_items_fetch(st: &mut OxState, contact: &BareJid, node: &str) -> String {
        let disco_id = st.begin_fetch(contact).expect("disco стартует");
        let steps = st.fetch_disco_items(&disco_id, vec![node.to_string()]).unwrap();
        match &steps[0] {
            OxFetchStep::Ask { id, .. } => id.clone(),
            other => panic!("ожидался Ask, got {other:?}"),
        }
    }

    #[test]
    fn запрос_ключа_стартует_и_дедуплицируется_по_контакту() {
        let mut st = fetch_state();
        let alice = bare("alice@example.org");
        let id = st.begin_fetch(&alice).expect("первый запрос");
        assert!(id.starts_with("ox-disco-"), "id обязан узнаваться в потоке: {id}");
        assert!(st.in_flight_fetch(&id), "станция числится в полёте");
        assert_eq!(
            st.begin_fetch(&alice),
            None,
            "второй disco к тому же контакту выдал бы один ответ на два вопроса"
        );
        // Другому контакту отказывать не за что.
        let bob_id = st.begin_fetch(&bare("bob@example.org")).expect("соседний контакт");
        assert_ne!(bob_id, id);
        // Снял станцию с провода — контакт снова может запросить ключ.
        st.cancel_fetch(&id);
        assert!(!st.in_flight_fetch(&id));
        assert!(st.begin_fetch(&alice).is_some(), "после снятия запрос возобновим");
    }

    #[test]
    fn выключенный_oksid_запросы_не_начинает() {
        let mut st = fetch_state();
        st.enabled = false;
        assert_eq!(st.begin_fetch(&bare("alice@example.org")), None);
    }

    #[test]
    fn disco_ответ_превращается_в_запрос_узла_а_узел_в_ключи() {
        let (mgr, _d) = keyed("fetch-cycle");
        let armor = mgr.public_key_armored().unwrap();
        let fpr = armor_fpr(&armor);
        let mut st = fetch_state();
        let alice = bare("alice@example.org");
        let disco_id = st.begin_fetch(&alice).unwrap();

        let steps = st
            .fetch_disco_items(&disco_id, vec![pubkey_node(&fpr)])
            .expect("disco-ответ разобрать");
        assert_eq!(steps.len(), 1, "один узел — один items-запрос");
        let OxFetchStep::Ask { id: items_id, to, payload } = &steps[0] else {
            panic!("disco-ответ обязан породить ещё один запрос, не готовый итог");
        };
        assert_eq!(to, &alice, "items спрашиваем у того же контакта");
        assert!(items_id.starts_with("ox-items-"), "id: {items_id}");
        assert!(
            payload.is("pubsub", xmpp_parsers::ns::PUBSUB),
            "запрос узлов — pubsub-блок, а не что-то среднее: {payload:?}"
        );
        assert!(st.in_flight_fetch(items_id));

        // Хостинг XEP-0373 требует `<pubsub>` в ответе, не `pubsub#event`.
        let answer = format!(
            r#"<pubsub xmlns='{ns}'><items node='{node}'><item id='{fpr}'><openpgp xmlns='{ox}'><public-key>{armor}</public-key></openpgp></item></items></pubsub>"#,
            ns = xmpp_parsers::ns::PUBSUB,
            node = pubkey_node(&fpr),
            ox = xmpp_parsers::ns::OX,
        )
        .parse::<minidom::Element>()
        .unwrap();
        let step = st.fetch_items_result(items_id, Some(&answer)).expect("ответ узла");
        let OxFetchStep::Keys { bare, keys } = step else {
            panic!("сверяющийся ключ обязан вернуться ключами, не отказом");
        };
        assert_eq!(bare, alice);
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].0, fpr, "отпечаток из имени узла, а не из воздуха");
        assert_eq!(
            keys[0].1.trim(),
            armor.trim(),
            "в кэш обязан уехать тот же ключ, что лежал в узле"
        );
        assert!(
            !st.in_flight_fetch(items_id) && !st.in_flight_fetch(&disco_id),
            "запрос завершён — станции пора уйти с провода"
        );
    }

    #[test]
    fn пустой_disco_и_пустой_узел_отказ_с_причиной_человеку() {
        let mut st = fetch_state();
        let alice = bare("alice@example.org");
        let disco_id = st.begin_fetch(&alice).unwrap();
        let steps = st.fetch_disco_items(&disco_id, vec![]).unwrap();
        assert_eq!(
            steps,
            vec![OxFetchStep::Failed {
                bare: alice.clone(),
                reason: "не публикует ключей OpenPGP".to_string()
            }],
            "пустой список узлов — отказ вслух, а не молчаливое ожидание"
        );

        let node = pubkey_node("DEADBEEF");
        // Ни тела, ни сверяющегося ключа — в обоих случаях Failed, и каждый
        // выстрел по свежему запросу: ответ снимает станцию с провода.
        for answer in [None, Some(&minidom::Element::builder("empty", "urn:x").build())] {
            let items_id = start_items_fetch(&mut st, &alice, &node);
            let step = st.fetch_items_result(&items_id, answer).expect("узел запрошен");
            match step {
                OxFetchStep::Failed { bare, reason } => {
                    assert_eq!(bare, alice);
                    assert!(reason.contains(&node), "в причине виновен конкретный узел: {reason}");
                }
                other => panic!("пустой ответ узла — отказ, не ключи: {other:?}"),
            }
        }
    }

    #[test]
    fn чужой_ключ_в_узле_и_отказ_сервера_не_притворяются_ключами() {
        let (alice, _da) = keyed("fetch-mallory-alice");
        let (mallory, _db) = keyed("fetch-mallory");
        let alice_fpr = armor_fpr(&alice.public_key_armored().unwrap());
        let mallory_armor = mallory.public_key_armored().unwrap();
        let mut st = fetch_state();
        let bob = bare("bob@example.org");
        let items_id = start_items_fetch(&mut st, &bob, &pubkey_node(&alice_fpr));
        // В узле с отпечатком Элис лежит ключ Маллори — класс подмены.
        let answer = format!(
            r#"<pubsub xmlns='{ns}'><items node='{node}'><item id='{alice_fpr}'><openpgp xmlns='{ox}'><public-key>{mallory_armor}</public-key></openpgp></item></items></pubsub>"#,
            ns = xmpp_parsers::ns::PUBSUB,
            node = pubkey_node(&alice_fpr),
            ox = xmpp_parsers::ns::OX,
        )
        .parse::<minidom::Element>()
        .unwrap();
        match st.fetch_items_result(&items_id, Some(&answer)).unwrap() {
            OxFetchStep::Failed { reason, .. } => assert!(
                reason.contains("не содержит сверяющегося ключа"),
                "несовпадение обязано быть названо: {reason}"
            ),
            other => panic!("чужой ключ в чужом узле не принимает: {other:?}"),
        }
        // IQ-error на любой станции — отказ с текстом сервера и без хвостов.
        let err_id = st.begin_fetch(&bob).unwrap();
        let step = st.fetch_failed(&err_id, "recipient-service-unavailable").unwrap();
        assert_eq!(
            step,
            OxFetchStep::Failed {
                bare: bob.clone(),
                reason: "recipient-service-unavailable".to_string()
            }
        );
        assert!(!st.in_flight_fetch(&err_id));
        assert_eq!(st.fetch_failed(&err_id, "повторный отказ"), None, "чужой id — None");
    }

    // ---- операции человека над ключами (шаг 6) ----

    /// Состояние с живым хранилищем: ключевые операции без диска — это
    /// Half-state, а `/ox forget` обязан чистить именно хранилище.
    fn keyed_state() -> (OxState, TempDir) {
        let (store, dir) = keystore("ops");
        (
            OxState {
                enabled: true,
                encrypt: OxEncryptMode::Off,
                manager: None,
                key_cache: OxKeyCache::new(),
                keystore: Some(store),
                key_pending: HashSet::new(),
                fetches: HashMap::new(),
                contact_modes: HashMap::new(),
            },
            dir,
        )
    }

    /// Контакт в листе ожидания TOFU вместе с кандидатом на диске.
    fn pend_alice(st: &mut OxState) -> String {
        let (alice, _da) = keyed("ops-alice");
        let (mallory, _db) = keyed("ops-mallory");
        let alice_armor = alice.public_key_armored().unwrap();
        let store = st.keystore.as_mut().expect("хранилище");
        store
            .record(&bare("alice@example.org"), &alice_armor, "pep", &mut st.key_cache)
            .unwrap();
        store
            .record(
                &bare("alice@example.org"),
                &mallory.public_key_armored().unwrap(),
                "pep",
                &mut st.key_cache,
            )
            .unwrap();
        st.key_pending.insert(bare("alice@example.org"));
        armor_fpr(&alice_armor)
    }

    #[test]
    fn персональный_режим_назначается_и_снимается() {
        let mut st = fetch_state();
        let alice = bare("alice@example.org");
        assert_eq!(st.effective_encrypt(&alice), OxEncryptMode::Off, "без исключения правит аккаунт");
        assert!(st.set_contact_encrypt(&alice, Some(OxEncryptMode::Always)));
        assert_eq!(st.effective_encrypt(&alice), OxEncryptMode::Always);
        assert_eq!(
            st.effective_encrypt(&bare("bob@example.org")),
            OxEncryptMode::Off,
            "исключение одного контакта не касается остальных"
        );
        assert!(st.set_contact_encrypt(&alice, None), "снимать было чего");
        assert!(!st.set_contact_encrypt(&alice, None), "второе снятие — уже нечего");
        assert_eq!(st.effective_encrypt(&alice), OxEncryptMode::Off);
    }

    #[test]
    fn смена_аккаунтного_режима_гасит_исключения() {
        let mut st = fetch_state();
        let alice = bare("alice@example.org");
        st.set_contact_encrypt(&alice, Some(OxEncryptMode::Always));
        st.set_encrypt(OxEncryptMode::Off);
        assert_eq!(st.encrypt, OxEncryptMode::Off);
        assert!(st.contact_modes.is_empty());
        assert_eq!(
            st.effective_encrypt(&alice),
            OxEncryptMode::Off,
            "после общего off персональное always не должно притворяться шифрованием"
        );
    }

    #[test]
    fn forget_сносит_ключ_кандидата_и_все_следы() {
        let (mut st, dir) = keyed_state();
        let alice = bare("alice@example.org");
        let old_fpr = pend_alice(&mut st);
        st.contact_modes.insert(alice.clone(), OxEncryptMode::Always);
        let had = st.forget_key(&alice).expect("забыть");
        assert!(had, "на диске лежал подтверждённый ключ");
        let store = st.keystore.as_ref().unwrap();
        assert!(store.contact(&alice).is_none(), "строка индекса снесена");
        assert!(!st.key_cache.contains_key(&alice), "привязка снята с рабочего индекса");
        assert!(!st.key_pending.contains(&alice), "TOFU-ожидание снято");
        assert!(!st.contact_modes.contains_key(&alice), "исключение режима тоже");
        let key_file = dir.path().join("openpgp").join("keys").join(format!("{old_fpr}.asc"));
        assert!(!key_file.exists(), "файл подтверждённого ключа обязан уйти с диска");
        // Забытого можно встретить заново: повторный forget — не ошибка.
        st.forget_key(&alice).expect("повтор forget не ошибка");
    }

    #[test]
    fn forget_без_хранилища_чистит_память() {
        let mut st = fetch_state();
        let alice = bare("alice@example.org");
        st.key_cache.insert(alice.clone(), "броня".into());
        assert!(!st.forget_key(&alice).unwrap(), "на диске нечего было искать");
        assert!(!st.key_cache.contains_key(&alice));
    }
}
