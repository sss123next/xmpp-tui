//! xmpp-tui — терминальный XMPP-клиент на Rust.

use clap::Parser;
use std::sync::{Arc, Mutex};
use tracing_subscriber::EnvFilter;
use xmpp_tui::{config, history, secret, spell, tui, xmpp};

#[derive(Parser)]
#[command(name = "xmpp-tui", version, about = "Terminal XMPP client")]
struct Cli {
    #[arg(short, long)]
    config: Option<String>,
    /// Фильтр журнала (синтаксис env-filter). Без флага берётся RUST_LOG,
    /// иначе — "info".
    #[arg(long)]
    log_level: Option<String>,
}

/// Уровень журнала по умолчанию.
const DEFAULT_LOG_FILTER: &str = "info";

/// Собрать фильтр журнала.
///
/// Приоритет: явный `--log-level` > `RUST_LOG` > `info`. Флаг важнее переменной
/// окружения: `--log-level error` должен перебивать забытый в профиле
/// `export RUST_LOG=trace`. Неваличное значение не роняет клиент — берётся
/// дефолт, а о причине сообщается уже после установки подписчика.
///
/// `rust_log` передаётся аргументом, а не читается из окружения, чтобы функция
/// осталась тестируемой без гонки за процесс-глобальное состояние.
fn log_filter(
    explicit: Option<&str>,
    rust_log: Option<&str>,
) -> (EnvFilter, Option<String>) {
    let (source, raw) = match explicit {
        Some(level) => ("--log-level", level.to_string()),
        None => match rust_log {
            Some(raw) if !raw.trim().is_empty() => ("RUST_LOG", raw.to_string()),
            _ => ("default", DEFAULT_LOG_FILTER.to_string()),
        },
    };
    match EnvFilter::try_new(&raw) {
        Ok(filter) => (filter, None),
        Err(e) => (
            EnvFilter::new(DEFAULT_LOG_FILTER),
            Some(format!(
                "invalid {source}={raw:?}: {e}, falling back to {DEFAULT_LOG_FILTER:?}"
            )),
        ),
    }
}

/// Вывести подсказку по созданию конфига и завершиться.
fn print_config_help(path: &std::path::Path) -> ! {
    eprintln!(
        "\
xmpp-tui: config not found

  Expected at: {path}

  Create a minimal config with at least one account:

    [[account]]
    jid = \"user@example.org\"
    password_command = [\"secret-tool\", \"lookup\", \"xmpp\", \"user\"]

  Or use --config <PATH> to point to a custom location.\
    ",
        path = path.display(),
    );
    std::process::exit(1);
}

/// Разрешить пароль через Secret Store.
///
/// Если password_command — один элемент, начинающийся с `@`, парсится
/// как SecretRef (@dbus:, @builtin:). Иначе считается внешней командой.
async fn resolve_password(
    password_command: &[String],
    secrets: &secret::Secrets,
) -> color_eyre::Result<String> {
    let secret_ref = if password_command.len() == 1 && password_command[0].starts_with('@') {
        secret::SecretRef::parse(&password_command[0])
            .map_err(|e| color_eyre::eyre::eyre!("Invalid secret reference: {e}"))?
    } else {
        secret::SecretRef::Command(password_command.to_vec())
    };

    let secret = secrets.resolve(&secret_ref).await
        .map_err(|e| color_eyre::eyre::eyre!("Password resolution failed: {e}"))?
        .ok_or_else(|| color_eyre::eyre::eyre!("Password resolved to empty value"))?;

    Ok(secret.as_str().to_string())
}

// Multi-thread: цикл TUI крутит блокирующие crossterm::event::poll/read прямо
// внутри async-цикла (tui.rs), и на одиночном потоке это останавливает весь
// XMPP I/O вместе с таймерами SM/ping. Секреты multi-thread уже не требуют —
// Secrets нативно async, block_in_place из кода убран.
#[tokio::main(flavor = "multi_thread")]
async fn main() -> color_eyre::Result<()> {
    color_eyre::install()?;
    let cli = Cli::parse();

    // Tracing → файл, не в stderr (на альтернативном экране не виден)
    let log_dir = log_dir()?;
    std::fs::create_dir_all(&log_dir)?;
    // append, не truncate: обрыв соединения смотрят именно после рестарта, а
    // при `File::create` предыстория затиралась следующим запуском.
    let log_file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_dir.join("xmpp-tui.log"))?;
    let (filter, filter_notice) = log_filter(
        cli.log_level.as_deref(),
        std::env::var("RUST_LOG").ok().as_deref(),
    );
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .compact()
        .with_writer(std::sync::Mutex::new(log_file))
        .init();
    if let Some(notice) = filter_notice {
        tracing::warn!("{notice}");
    }
    // Разделитель сессий: журнал теперь общий для всех запусков.
    tracing::info!(
        "=== xmpp-tui {} pid {} ===",
        env!("CARGO_PKG_VERSION"),
        std::process::id()
    );

    // Устанавливаем rustls crypto provider (ring)
    tokio_xmpp::rustls::crypto::ring::default_provider()
        .install_default()
        .expect("failed to install rustls crypto provider");

    // Загрузка конфига
    let cfg: config::Config = if let Some(path_str) = &cli.config {
        let path = std::path::Path::new(path_str);
        match std::fs::read_to_string(path) {
            Ok(data) => toml::from_str(&data)
                .map_err(|e| color_eyre::eyre::eyre!("Config parse error in {path:?}: {e}"))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                print_config_help(path);
            }
            Err(e) => Err(color_eyre::eyre::eyre!("Cannot read config {path:?}: {e}"))?,
        }
    } else {
        match config::Config::load()? {
            Some(cfg) => cfg,
            None => {
                // Показываем где ищем, используя config_path() для пути
                let search_path = config::config_path()
                    .unwrap_or_else(|_| std::path::PathBuf::from("~/.config/xmpp-tui/config.toml"));
                print_config_help(&search_path);
            }
        }
    };

    tracing::info!("Loaded {} account(s)", cfg.account.len());

    let (account, ox_enabled) = select_account(cfg.account)?;

    let jid = account.jid.clone();

    // Инициализация хранилища истории (SQLite + FTS5)
    let history = Arc::new(Mutex::new(
        history::History::open()
            .map_err(|e| color_eyre::eyre::eyre!("Failed to open history store: {e}"))?
    ));
    tracing::info!("History store opened");

    // Инициализация Secret Store и разрешение пароля
    let secrets = secret::Secrets::open(&cfg.secrets.store, &cfg.secrets.builtin_master_command)
        .await
        .map_err(|e| color_eyre::eyre::eyre!("Failed to open secret store: {e}"))?;
    tracing::info!("Secret store opened (available={})", secrets.is_any_available());

    let password = resolve_password(&account.password_command, &secrets).await?;

    // Запуск XMPP-клиента (в отдельной задаче)
    let (xmpp_client, mut xmpp_event_rx) = xmpp::XmppClient::spawn(account, password, history);

    // Управляющий сокет (если включён в конфиге)
    if cfg.control.enabled {
        // `or_else`: явный путь из конфига, иначе XDG-путь. Последний может не
        // построиться (нет ни `$XDG_DATA_HOME`, ни `$HOME`) — сокет в текущей
        // директории создавать нельзя, поэтому в этом случае он просто не
        // поднимается.
        let socket_path = cfg
            .control
            .socket_path
            .as_deref()
            .map(std::path::PathBuf::from)
            .or_else(xmpp_tui::control::default_socket_path);
        match socket_path {
            Some(socket_path) => {
                tracing::info!("Control socket enabled at {}", socket_path.display());
                let cmd_tx = xmpp_client.cmd_tx.clone();
                tokio::spawn(async move {
                    if let Err(e) = xmpp_tui::control::ControlServer::listen(&socket_path, cmd_tx).await {
                        tracing::error!("Control socket error: {e}");
                    }
                });
            }
            None => tracing::warn!(
                "Control socket: ни $XDG_DATA_HOME, ни $HOME не заданы — сокет не поднимаю"
            ),
        }
    }

    // Спелл-чекер
    let spell_checker = if cfg.ui.spelling.enabled {
        let custom_dict = if cfg.ui.spelling.custom_dict {
            spell::CustomDict::Default
        } else {
            tracing::info!("Spell checker: custom dictionary disabled by config");
            spell::CustomDict::Off
        };
        Some(spell::SpellChecker::new(
            &cfg.ui.spelling.lang,
            cfg.ui.spelling.check_commands,
            custom_dict,
        ))
    } else {
        None
    };
    if spell_checker.is_some() {
        tracing::info!("Spell checker enabled lang={}", cfg.ui.spelling.lang);
    }

    // Инициализация темы из конфига
    let theme = xmpp_tui::theme::Theme::from_name(&cfg.ui.theme)
        .unwrap_or_else(|| {
            tracing::warn!("Unknown theme '{}', falling back to 'edge'", cfg.ui.theme);
            xmpp_tui::theme::Theme::edge()
        });

    // Запуск TUI (блокирует до выхода)
    let res = tui::run_tui(jid, &mut xmpp_event_rx, xmpp_client.cmd_tx, spell_checker, cfg.ui, theme, ox_enabled).await;

    // Даём XMPP-задаче время корректно закрыться
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    res
}

/// Каталог журнала: `$XDG_STATE_HOME/xmpp-tui`, иначе `~/.local/state/xmpp-tui`.
///
/// Значения передаются аргументами (как `log_filter(explicit, rust_log)`),
/// чтобы правило XDG проверялся тестом без `set_var` и без гонок с
/// параллельными тестами. `XDG_STATE_HOME=` в окружении раньше превращало путь
/// в `xmpp-tui/xmpp-tui.log`: журнал заводился в директории запуска.
fn log_dir_in(
    state_home: Option<&std::ffi::OsStr>,
    home: Option<&std::ffi::OsStr>,
) -> color_eyre::Result<std::path::PathBuf> {
    xmpp_tui::xdg_dir_from(state_home, home, ".local/state")
        .map(|base| base.join("xmpp-tui"))
        .ok_or_else(|| color_eyre::eyre::eyre!("Neither $XDG_STATE_HOME nor $HOME is set"))
}

fn log_dir() -> color_eyre::Result<std::path::PathBuf> {
    let state_home = std::env::var_os("XDG_STATE_HOME");
    let home = std::env::var_os("HOME");
    log_dir_in(state_home.as_deref(), home.as_deref())
}

/// Первый аккаунт и признак OpenPGP. Отдельно от `main`: конфиг с пустым
/// списком аккаунтов обязан давать внятную ошибку, а не `cfg.account[0]`
/// вне границ — `Config` молча допускает `account = []`. OX читается уже из
/// выбранного аккаунта, поэтому не зависит от порядка полей конфига.
fn select_account(
    accounts: Vec<config::AccountConfig>,
) -> color_eyre::Result<(config::AccountConfig, bool)> {
    let account = accounts
        .into_iter()
        .next()
        .ok_or_else(|| color_eyre::eyre::eyre!("No accounts in config"))?;
    let ox_enabled = account.openpgp.enabled;
    Ok((account, ox_enabled))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;
    use xmpp_tui::secret;

    async fn test_secrets() -> (secret::Secrets, TempDir) {
        let dir = TempDir::with_prefix("xmpp-tui-main-test-").unwrap();
        let secrets = secret::Secrets::open_at("builtin", &["echo".into(), "test-master".into()], Some(dir.path()))
            .await
            .expect("test secrets");
        (secrets, dir)
    }

    /// Конфиг без аккаунтов обязан заканчиваться внятной ошибкой, а не
    /// выходом за границы: `[[account]]` в файле может и не быть (`account`
    /// по умолчанию пуст), а `ox_enabled` читался из `cfg.account[0]` раньше
    /// проверки на пустоту.
    #[test]
    fn test_select_account_without_accounts_is_an_error() {
        let cfg: config::Config = toml::from_str("[ui]\n").expect("пустой конфиг парсится");
        assert!(cfg.account.is_empty(), "аккаунтов по умолчанию нет");
        let err = select_account(cfg.account).expect_err("без аккаунта работать нечем");
        assert!(err.to_string().contains("No accounts"), "текст ошибки: {err}");
    }

    /// Флаг OX относится к тому аккаунту, который реально пойдёт в клиент,
    /// а не к первому попавшемуся индексу.
    #[test]
    fn test_select_account_reports_the_chosen_account() {
        let cfg: config::Config = toml::from_str(
            "[[account]]\njid = \"first@example.org\"\npassword_command = [\"true\"]\n\n[[account]]\njid = \"second@example.org\"\npassword_command = [\"true\"]\n[account.openpgp]\nenabled = true\n",
        )
        .expect("два аккаунта парсятся");
        let (account, ox_enabled) = select_account(cfg.account).expect("аккаунт есть");
        assert_eq!(account.jid.as_str(), "first@example.org");
        assert!(!ox_enabled, "OX первого аккаунта выключен, второй — не при чём");
    }

    #[tokio::test]
    async fn test_resolve_password_command() {
        // Legacy command-style: secret-tool lookup xmpp user
        let (secrets, _dir) = test_secrets().await;
        let pwd = resolve_password(
            &["echo".into(), "mysecret".into()],
            &secrets,
        ).await.unwrap();
        assert_eq!(pwd, "mysecret");
    }

    #[tokio::test]
    async fn test_resolve_password_builtin_ref() {
        // @builtin reference — требуется builtin store
        let (mut secrets, _dir) = test_secrets().await;

        // Сохраняем пароль в builtin store
        secrets.builtin_set("xmpp/password", "secret123").unwrap();

        let pwd = resolve_password(
            &["@builtin:xmpp/password".into()],
            &secrets,
        ).await.unwrap();
        assert_eq!(pwd, "secret123");
    }

    #[tokio::test]
    async fn test_resolve_password_invalid_ref() {
        let (secrets, _dir) = test_secrets().await;
        let result = resolve_password(
            &["@unknown:foo".into()],
            &secrets,
        ).await;
        assert!(result.is_err());
        let msg = format!("{}", result.unwrap_err());
        assert!(msg.contains("secret"), "error should mention secret ref: {msg}");
    }

    #[tokio::test]
    async fn test_resolve_password_empty() {
        let (secrets, _dir) = test_secrets().await;
        let result = resolve_password(&[], &secrets).await;
        assert!(result.is_err());
    }

    #[test]
    fn test_log_filter_default_without_env() {
        let (filter, notice) = log_filter(None, None);
        assert!(notice.is_none(), "дефолт не должен предупреждать");
        assert_eq!(filter.to_string(), "info");
    }

    #[test]
    fn test_log_filter_honors_rust_log() {
        let (filter, notice) = log_filter(None, Some("xmpp=trace"));
        assert!(notice.is_none(), "notice: {notice:?}");
        assert_eq!(filter.to_string(), "xmpp=trace");
    }

    #[test]
    fn test_log_filter_empty_rust_log_ignored() {
        let (filter, _) = log_filter(None, Some("   "));
        assert_eq!(filter.to_string(), "info");
    }

    #[test]
    fn test_log_level_flag_beats_rust_log() {
        let (filter, notice) = log_filter(Some("error"), Some("trace"));
        assert!(notice.is_none(), "notice: {notice:?}");
        assert_eq!(filter.to_string(), "error");
    }

    #[test]
    fn test_log_filter_invalid_falls_back() {
        let (filter, notice) = log_filter(Some("xmpp=nosuchlevel"), None);
        assert_eq!(filter.to_string(), "info", "невалидное значение не должно остаться в фильтре");
        let notice = notice.expect("о невалидном значении надо сообщить");
        assert!(notice.contains("--log-level"), "notice: {notice}");
    }

    /// Правило XDG для журнала: пустой `XDG_STATE_HOME` — то же, что
    /// отсутствующий. Прежний код склеивал `""` с `xmpp-tui`, и журнал
    /// создавался в директории запуска вместо `~/.local/state`.
    #[test]
    fn test_log_dir_ignores_an_empty_state_home() {
        use std::ffi::OsStr;
        let home = OsStr::new("/home/tester");

        let dir = log_dir_in(Some(OsStr::new("")), Some(home)).expect("HOME задан");
        assert_eq!(
            dir,
            std::path::PathBuf::from("/home/tester/.local/state/xmpp-tui"),
            "пустой XDG_STATE_HOME обязан означать «используй HOME»"
        );

        let dir = log_dir_in(Some(OsStr::new("/srv/state")), Some(home)).expect("переменная задана");
        assert_eq!(dir, std::path::PathBuf::from("/srv/state/xmpp-tui"));

        let err = log_dir_in(None, None).unwrap_err().to_string();
        assert!(
            err.contains("XDG_STATE_HOME"),
            "обязан отказывать внятно, а не писать журнал в CWD: {err}"
        );
    }
}
