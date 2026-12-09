//! Конфигурация приложения — TOML со strict-валидацией.

use std::path::PathBuf;
use serde::Deserialize;

/// Корневая конфигурация.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub ui: UiConfig,
    #[serde(default)]
    pub control: ControlConfig,
    #[serde(default)]
    pub secrets: SecretsConfig,
    #[serde(default)]
    pub account: Vec<AccountConfig>,
}

/// Настройки UI (M0 — минимум).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiConfig {
    #[serde(default = "default_roster_width")]
    pub roster_width: u16,
    #[serde(default)]
    pub tab_bar: TabBarConfig,
    #[serde(default)]
    pub mouse: MouseConfig,
    #[serde(default)]
    pub spelling: SpellingConfig,
    /// Имя цветовой темы (edge / dark / light).
    #[serde(default = "default_theme")]
    pub theme: String,
    /// Отправка настроения (XEP-0107). По умолчанию выключено — только приём.
    #[serde(default)]
    pub send_mood: bool,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            roster_width: default_roster_width(),
            tab_bar: TabBarConfig::default(),
            mouse: MouseConfig::default(),
            spelling: SpellingConfig::default(),
            theme: default_theme(),
            send_mood: false,
        }
    }
}

fn default_theme() -> String { "edge".into() }

/// Настройки мыши.
#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct MouseConfig {
    /// Включить обработку мыши.
    #[serde(default = "default_mouse_enabled")]
    pub enabled: bool,
    /// Строк за одно событие колеса.
    #[serde(default = "default_mouse_scroll_lines")]
    pub scroll_lines: u16,
    /// Включить контекстное меню по правому клику.
    #[serde(default = "default_mouse_right_click_menu")]
    pub right_click_menu: bool,
    /// Команда для открытия URL (с подстановкой {url}).
    #[serde(default)]
    pub url_open_cmd: Vec<String>,
}

impl Default for MouseConfig {
    fn default() -> Self {
        Self {
            enabled: default_mouse_enabled(),
            scroll_lines: default_mouse_scroll_lines(),
            right_click_menu: default_mouse_right_click_menu(),
            url_open_cmd: Vec::new(),
        }
    }
}

fn default_mouse_enabled() -> bool { true }
fn default_mouse_scroll_lines() -> u16 { 3 }
fn default_mouse_right_click_menu() -> bool { true }

/// Настройки tab bar.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TabBarConfig {
    /// Включить tab bar.
    #[serde(default = "default_tab_bar_enabled")]
    pub enabled: bool,
}

impl Default for TabBarConfig {
    fn default() -> Self {
        Self { enabled: default_tab_bar_enabled() }
    }
}

fn default_tab_bar_enabled() -> bool { true }

fn default_roster_width() -> u16 { 26 }

/// Настройки управляющего сокета.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlConfig {
    /// Включить управляющий сокет.
    #[serde(default = "default_control_enabled")]
    pub enabled: bool,
    /// Путь к Unix-сокету (POSIX). Если не задан — `$XDG_DATA_HOME/xmpp-tui/socket`.
    #[serde(default)]
    pub socket_path: Option<String>,
}

impl Default for ControlConfig {
    fn default() -> Self {
        Self {
            enabled: default_control_enabled(),
            socket_path: None,
        }
    }
}

fn default_control_enabled() -> bool { false }

/// Настройки спелл-чекера.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpellingConfig {
    #[serde(default = "default_spelling_enabled")]
    pub enabled: bool,
    #[serde(default = "default_spelling_lang")]
    pub lang: String,
    #[serde(default = "default_spelling_custom_dict")]
    pub custom_dict: bool,
    #[serde(default = "default_spelling_check_commands")]
    pub check_commands: bool,
}

impl Default for SpellingConfig {
    fn default() -> Self {
        Self {
            enabled: default_spelling_enabled(),
            lang: default_spelling_lang(),
            custom_dict: default_spelling_custom_dict(),
            check_commands: default_spelling_check_commands(),
        }
    }
}

fn default_spelling_enabled() -> bool { false }
fn default_spelling_lang() -> String { "en_US".into() }
fn default_spelling_custom_dict() -> bool { true }
fn default_spelling_check_commands() -> bool { false }

/// Аккаунт XMPP.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccountConfig {
    pub jid: String,
    pub password_command: Vec<String>,
    #[serde(default)]
    pub resource: Option<String>,
    #[serde(default)]
    pub nick: Option<String>,
    #[serde(default)]
    pub network: NetworkConfig,
    #[serde(default)]
    pub auth: AuthConfig,
    #[serde(default)]
    pub mam: MamConfig,
    #[serde(default)]
    pub sm: SmConfig,
    #[serde(default)]
    pub openpgp: OxConfig,
}

/// Параметры сети.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkConfig {
    #[serde(default)]
    pub server: Option<String>,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default = "default_tls")]
    pub tls: TlsPolicy,
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self { server: None, port: None, tls: default_tls() }
    }
}

#[derive(Debug, Deserialize)]
pub enum TlsPolicy {
    #[serde(rename = "required")]
    Required,
    #[serde(rename = "opportunistic")]
    Opportunistic,
    #[serde(rename = "disabled")]
    Disabled,
}

fn default_tls() -> TlsPolicy { TlsPolicy::Required }

fn default_sasl() -> Vec<String> {
    vec!["scram-sha-256".into(), "scram-sha-1".into(), "plain".into()]
}

/// Настройки SASL.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthConfig {
    #[serde(default = "default_sasl")]
    pub sasl_mechanisms: Vec<String>,
}

impl Default for AuthConfig {
    fn default() -> Self {
        Self { sasl_mechanisms: default_sasl() }
    }
}

/// Настройки MAM (XEP-0313).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MamConfig {
    #[serde(default = "default_mam_enabled")]
    pub enabled: bool,
    #[serde(default = "default_mam_max")]
    pub max_stanzas: u32,
    #[serde(default)]
    pub since: Option<String>,
    #[serde(default = "default_mam_log_muc")]
    pub log_muc: bool,
}

impl Default for MamConfig {
    fn default() -> Self {
        Self {
            enabled: default_mam_enabled(),
            max_stanzas: default_mam_max(),
            since: None,
            log_muc: default_mam_log_muc(),
        }
    }
}

fn default_mam_enabled() -> bool { true }
fn default_mam_max() -> u32 { 1000 }
fn default_mam_log_muc() -> bool { false }

/// Настройки Stream Management (XEP-0198).
///
/// tokio-xmpp включает SM автоматически если сервер поддерживает.
/// Эта секция — placeholder для будущей кросс-сессионной персистентности
/// (previd/h сохраняется в SQLite, resume после перезапуска клиента).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SmConfig {
    /// Включить SM (по умолчанию true). Пока не влияет — tokio-xmpp
    /// всегда пытается включить SM при поддержке сервера.
    #[serde(default = "default_sm_enabled")]
    pub enabled: bool,
    /// Максимальное время резюме в секундах (0 = бессрочно).
    /// Пока информационное.
    #[serde(default)]
    pub max_resume_time: Option<u32>,
}

impl Default for SmConfig {
    fn default() -> Self {
        Self {
            enabled: default_sm_enabled(),
            max_resume_time: None,
        }
    }
}

fn default_sm_enabled() -> bool { true }

/// Настройки OpenPGP (XEP-0373).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OxConfig {
    /// Включить OX: подписывать исходящие сообщения и проверять входящие.
    #[serde(default)]
    pub enabled: bool,
    /// Автоматически публиковать публичный ключ через PEP при подключении.
    #[serde(default)]
    pub auto_publish: bool,
}

impl Default for OxConfig {
    fn default() -> Self {
        Self { enabled: false, auto_publish: false }
    }
}

/// Настройки хранилища секретов.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecretsConfig {
    #[serde(default = "default_secrets_store")]
    pub store: String,
    #[serde(default)]
    pub builtin_master_command: Vec<String>,
}

impl Default for SecretsConfig {
    fn default() -> Self {
        Self {
            store: default_secrets_store(),
            builtin_master_command: Vec::new(),
        }
    }
}

fn default_secrets_store() -> String { "auto".into() }

impl Config {
    /// Загрузить конфиг из стандартного пути.
    ///
    /// Возвращает `Ok(None)`, если файл не найден — это не ошибка,
    /// а сигнал для вызывающей стороны вывести подсказку.
    /// Возвращает `Err(…)` при проблемах с чтением или парсингом.
    pub fn load() -> color_eyre::Result<Option<Self>> {
        let path = config_path()?;
        match std::fs::read_to_string(&path) {
            Ok(data) => {
                let cfg: Config = toml::from_str(&data)
                    .map_err(|e| color_eyre::eyre::eyre!("Config parse error in {path:?}: {e}"))?;
                Ok(Some(cfg))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(color_eyre::eyre::eyre!("Cannot read config {path:?}: {e}")),
        }
    }
}

pub fn config_path() -> color_eyre::Result<PathBuf> {
    config_path_inner(None)
}

/// Внутренняя версия с возможностью переопределить XDG_CONFIG_HOME (для тестов).
pub(crate) fn config_path_inner(override_xdg: Option<&std::path::Path>) -> color_eyre::Result<PathBuf> {
    if let Some(base) = override_xdg {
        return Ok(base.join("xmpp-tui").join("config.toml"));
    }
    if let Ok(dir) = std::env::var("XDG_CONFIG_HOME") {
        return Ok(PathBuf::from(dir).join("xmpp-tui").join("config.toml"));
    }
    let home = std::env::var("HOME")
        .map_err(|_| color_eyre::eyre::eyre!("$HOME not set"))?;
    Ok(PathBuf::from(home).join(".config").join("xmpp-tui").join("config.toml"))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // -----------------------------------------------------------------------
    // Config parsing
    // -----------------------------------------------------------------------

    #[test]
    fn test_minimal_config() {
        let toml_str = r#"
[[account]]
jid = "user@example.org"
password_command = ["secret-tool", "lookup", "xmpp", "user"]
"#;
        let cfg: Config = toml::from_str(toml_str).expect("valid minimal config");
        assert_eq!(cfg.account.len(), 1);
        assert_eq!(cfg.account[0].jid, "user@example.org");
        assert_eq!(cfg.account[0].password_command, vec!["secret-tool", "lookup", "xmpp", "user"]);
        // Default values
        assert_eq!(cfg.ui.roster_width, 26);
        assert!(cfg.account[0].resource.is_none());
        assert!(cfg.account[0].network.server.is_none());
        assert!(cfg.account[0].network.port.is_none());
        assert!(matches!(cfg.account[0].network.tls, TlsPolicy::Required));
    }

    #[test]
    fn test_full_config() {
        let toml_str = r#"
[ui]
roster_width = 30

[[account]]
jid = "work@xmpp.example"
password_command = ["cat", "/tmp/pwd"]
resource = "laptop"
nick = "John"

[account.network]
server = "xmpp.example.com"
port = 5223
tls = "opportunistic"

[account.auth]
sasl_mechanisms = ["scram-sha-256", "plain"]
"#;
        let cfg: Config = toml::from_str(toml_str).expect("valid full config");
        assert_eq!(cfg.ui.roster_width, 30);
        assert_eq!(cfg.account.len(), 1);
        let a = &cfg.account[0];
        assert_eq!(a.jid, "work@xmpp.example");
        assert_eq!(a.resource.as_deref(), Some("laptop"));
        assert_eq!(a.nick.as_deref(), Some("John"));
        assert_eq!(a.network.server.as_deref(), Some("xmpp.example.com"));
        assert_eq!(a.network.port, Some(5223));
        assert!(matches!(a.network.tls, TlsPolicy::Opportunistic));
        assert_eq!(a.auth.sasl_mechanisms, vec!["scram-sha-256", "plain"]);
    }

    #[test]
    fn test_multiple_accounts() {
        let toml_str = r#"
[[account]]
jid = "a@example.org"
password_command = ["cmd", "a"]

[[account]]
jid = "b@example.org"
password_command = ["cmd", "b"]
"#;
        let cfg: Config = toml::from_str(toml_str).expect("multi-account config");
        assert_eq!(cfg.account.len(), 2);
        assert_eq!(cfg.account[0].jid, "a@example.org");
        assert_eq!(cfg.account[1].jid, "b@example.org");
    }

    #[test]
    fn test_no_accounts_is_valid() {
        let toml_str = r#"[ui]
roster_width = 30
"#;
        let cfg: Config = toml::from_str(toml_str).expect("config without accounts is valid");
        assert!(cfg.account.is_empty());
        assert_eq!(cfg.ui.roster_width, 30);
    }

    #[test]
    fn test_invalid_jid_type() {
        let toml_str = r#"
[[account]]
jid = 42
password_command = ["cmd"]
"#;
        let result: Result<Config, toml::de::Error> = toml::from_str(toml_str);
        assert!(result.is_err());
    }

    #[test]
    fn test_missing_password_command() {
        let toml_str = r#"
[[account]]
jid = "u@example.org"
"#;
        let result: Result<Config, toml::de::Error> = toml::from_str(toml_str);
        // password_command has no default -> must be present
        assert!(result.is_err());
    }

    #[test]
    fn test_unknown_tls_policy() {
        let toml_str = r#"
[[account]]
jid = "u@example.org"
password_command = ["cmd"]

[account.network]
tls = "super-duper"
"#;
        let result: Result<Config, toml::de::Error> = toml::from_str(toml_str);
        assert!(result.is_err());
    }

    // -----------------------------------------------------------------------
    // Default values
    // -----------------------------------------------------------------------

    #[test]
    fn test_ui_defaults() {
        let ui = UiConfig::default();
        assert_eq!(ui.roster_width, 26);
        assert!(ui.tab_bar.enabled);
        assert!(!ui.spelling.enabled);
        assert_eq!(ui.spelling.lang, "en_US");
        assert!(ui.spelling.custom_dict);
        assert!(!ui.spelling.check_commands);
        assert!(!ui.send_mood, "send_mood should default to false");
    }

    #[test]
    fn test_tab_bar_config_enabled() {
        #[derive(Deserialize)]
        struct W { ui: UiConfig }
        let w: W = toml::from_str(r#"
        [ui]
        [ui.tab_bar]
        enabled = false
        "#).expect("tab_bar config");
        assert!(!w.ui.tab_bar.enabled);
    }

    #[test]
    fn test_tab_bar_config_default() {
        #[derive(Deserialize)]
        struct W { ui: UiConfig }
        let w: W = toml::from_str("[ui]").expect("ui defaults");
        assert!(w.ui.tab_bar.enabled);
    }

    #[test]
    fn test_spelling_config() {
        #[derive(Deserialize)]
        struct W { ui: UiConfig }
        let w: W = toml::from_str(r#"
        [ui]
        [ui.spelling]
        enabled = true
        lang = "ru_RU"
        custom_dict = false
        check_commands = true
        "#).expect("spelling config");
        assert!(w.ui.spelling.enabled);
        assert_eq!(w.ui.spelling.lang, "ru_RU");
        assert!(!w.ui.spelling.custom_dict);
        assert!(w.ui.spelling.check_commands);
    }

    #[test]
    fn test_spelling_config_defaults() {
        #[derive(Deserialize)]
        struct W { ui: UiConfig }
        let w: W = toml::from_str("[ui]").expect("empty ui");
        assert!(!w.ui.spelling.enabled);
        assert_eq!(w.ui.spelling.lang, "en_US");
        assert!(w.ui.spelling.custom_dict);
        assert!(!w.ui.spelling.check_commands);
    }

    #[test]
    fn test_network_defaults() {
        let net = NetworkConfig::default();
        assert!(net.server.is_none());
        assert!(net.port.is_none());
        assert!(matches!(net.tls, TlsPolicy::Required));
    }

    #[test]
    fn test_auth_defaults() {
        let auth = AuthConfig::default();
        assert_eq!(auth.sasl_mechanisms, vec!["scram-sha-256", "scram-sha-1", "plain"]);
    }

    #[test]
    fn test_sm_defaults() {
        let sm = SmConfig::default();
        assert!(sm.enabled, "SM should be enabled by default");
        assert!(sm.max_resume_time.is_none());
    }

    #[test]
    fn test_sm_config_toml() {
        #[derive(Deserialize)]
        struct W { account: Vec<AccountConfig> }
        let w: W = toml::from_str(r#"
        [[account]]
        jid = "u@h"
        password_command = ["cmd"]

        [account.sm]
        enabled = false
        max_resume_time = 600
        "#).expect("SM config");
        assert!(!w.account[0].sm.enabled);
        assert_eq!(w.account[0].sm.max_resume_time, Some(600));
    }

    #[test]
    fn test_sm_config_defaults_in_account() {
        #[derive(Deserialize)]
        struct W { account: Vec<AccountConfig> }
        let w: W = toml::from_str(r#"
        [[account]]
        jid = "u@h"
        password_command = ["cmd"]
        "#).expect("account without SM");
        assert!(w.account[0].sm.enabled);
        assert!(w.account[0].sm.max_resume_time.is_none());
    }

    #[test]
    fn test_tls_policy_deser_required() {
        // TOML требует структуру, не голое значение; тестируем в контексте поля
        #[derive(Deserialize)]
        struct Wrapper { tls: TlsPolicy }
        let w: Wrapper = toml::from_str("tls = \"required\"").expect("required");
        assert!(matches!(w.tls, TlsPolicy::Required));
    }

    #[test]
    fn test_tls_policy_deser_opportunistic() {
        #[derive(Deserialize)]
        struct Wrapper { tls: TlsPolicy }
        let w: Wrapper = toml::from_str("tls = \"opportunistic\"").expect("opportunistic");
        assert!(matches!(w.tls, TlsPolicy::Opportunistic));
    }

    #[test]
    fn test_tls_policy_deser_disabled() {
        #[derive(Deserialize)]
        struct Wrapper { tls: TlsPolicy }
        let w: Wrapper = toml::from_str("tls = \"disabled\"").expect("disabled");
        assert!(matches!(w.tls, TlsPolicy::Disabled));
    }

    // -----------------------------------------------------------------------
    // Config path resolution
    // -----------------------------------------------------------------------

    #[test]
    fn test_config_path_xdg_set() {
        let tmp = tempfile::tempdir().unwrap();
        let p = config_path_inner(Some(tmp.path())).expect("path with override");
        assert_eq!(p, tmp.path().join("xmpp-tui/config.toml"));
    }

    #[test]
    fn test_config_path_no_xdg_falls_to_home() {
        let _env = crate::EnvGuard::lock();
        // Без XDG_CONFIG_HOME читает HOME. Используем temp dir как HOME,
        // чтобы не полагаться на глобальное состояние.
        let home_dir = tempfile::tempdir().unwrap();
        let home = home_dir.path().to_str().unwrap().to_string();

        let saved_xdg = std::env::var("XDG_CONFIG_HOME").ok();
        let saved_home = std::env::var("HOME").ok();

        std::env::remove_var("XDG_CONFIG_HOME");
        std::env::set_var("HOME", &home);
        let p = config_path().expect("path with HOME");

        if let Some(v) = saved_xdg { std::env::set_var("XDG_CONFIG_HOME", v); }
        else { std::env::remove_var("XDG_CONFIG_HOME"); }
        if let Some(v) = saved_home { std::env::set_var("HOME", v); }
        else { std::env::remove_var("HOME"); }

        assert_eq!(p, std::path::PathBuf::from(format!("{home}/.config/xmpp-tui/config.toml")));
    }

    #[test]
    fn test_config_path_no_home() {
        let _env = crate::EnvGuard::lock();
        let saved_xdg = std::env::var("XDG_CONFIG_HOME").ok();
        let saved_home = std::env::var("HOME").ok();

        std::env::remove_var("XDG_CONFIG_HOME");
        std::env::remove_var("HOME");
        let r = config_path();

        if let Some(v) = saved_xdg { std::env::set_var("XDG_CONFIG_HOME", v); }
        else { std::env::remove_var("XDG_CONFIG_HOME"); }
        if let Some(v) = saved_home { std::env::set_var("HOME", v); }
        else { std::env::remove_var("HOME"); }

        assert!(r.is_err());
        assert!(r.unwrap_err().to_string().contains("HOME"), "error should mention $HOME");
    }

    // -----------------------------------------------------------------------
    // Load from file (integration-light)
    // -----------------------------------------------------------------------

    #[test]
    fn test_load_nonexistent() {
        let _env = crate::EnvGuard::lock();
        // Создаём пустую директорию без config.toml,
        // чтобы не зависеть от глобального XDG_CONFIG_HOME
        let tmp = tempfile::tempdir().unwrap();
        let saved = std::env::var("XDG_CONFIG_HOME").ok();
        std::env::set_var("XDG_CONFIG_HOME", tmp.path().to_str().unwrap());

        let result = Config::load();

        if let Some(v) = saved { std::env::set_var("XDG_CONFIG_HOME", v); }
        else { std::env::remove_var("XDG_CONFIG_HOME"); }

        assert!(result.is_ok(), "Config::load should return Ok(None) when no config exists");
        assert!(result.unwrap().is_none(), "should be None when no config file");
    }
}
