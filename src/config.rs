//! Конфигурация приложения — TOML со strict-валидацией.

use std::path::PathBuf;
use serde::Deserialize;

/// Корневая конфигурация.
#[derive(Debug, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub ui: UiConfig,
    pub account: Vec<AccountConfig>,
}

/// Настройки UI (M0 — минимум).
#[derive(Debug, Deserialize)]
pub struct UiConfig {
    #[serde(default = "default_roster_width")]
    pub roster_width: u16,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self { roster_width: default_roster_width() }
    }
}

fn default_roster_width() -> u16 { 26 }

/// Аккаунт XMPP.
#[derive(Debug, Deserialize)]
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
}

/// Параметры сети.
#[derive(Debug, Deserialize)]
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
pub struct AuthConfig {
    #[serde(default = "default_sasl")]
    pub sasl_mechanisms: Vec<String>,
}

impl Default for AuthConfig {
    fn default() -> Self {
        Self { sasl_mechanisms: default_sasl() }
    }
}

impl Config {
    /// Загрузить конфиг из стандартного пути.
    pub fn load() -> color_eyre::Result<Self> {
        let path = config_path()?;
        let data = std::fs::read_to_string(&path)
            .map_err(|e| color_eyre::eyre::eyre!("Cannot read config {path:?}: {e}"))?;
        let cfg: Config = toml::from_str(&data)
            .map_err(|e| color_eyre::eyre::eyre!("Config parse error in {path:?}: {e}"))?;
        Ok(cfg)
    }
}

fn config_path() -> color_eyre::Result<PathBuf> {
    if let Ok(dir) = std::env::var("XDG_CONFIG_HOME") {
        return Ok(PathBuf::from(dir).join("xmpp-tui").join("config.toml"));
    }
    let home = std::env::var("HOME")
        .map_err(|_| color_eyre::eyre::eyre!("$HOME not set"))?;
    Ok(PathBuf::from(home).join(".config").join("xmpp-tui").join("config.toml"))
}
