//! xmpp-tui — терминальный XMPP-клиент на Rust.

use clap::{Parser, Subcommand};
use std::sync::{Arc, Mutex};
use tracing_subscriber::EnvFilter;
use xmpp_tui::{config, history, secret, spell, tui, xmpp};

#[derive(Parser)]
#[command(name = "xmpp-tui", version, about = "Terminal XMPP client")]
struct Cli {
    /// Путь к config.toml (без флага — поиск по XDG)
    ///
    /// `global`: подкоманды обязаны брать тот же конфиг, что и клиент, — иначе
    /// `secret set` писал бы в один `secrets.enc`, а читал бы из другого.
    #[arg(short, long, global = true)]
    config: Option<String>,
    /// Фильтр журнала (синтаксис env-filter). Без флага берётся RUST_LOG,
    /// иначе — "info".
    #[arg(long, global = true)]
    log_level: Option<String>,
    #[command(subcommand)]
    command: Option<Command>,
}

/// Разовое действие вместо запуска клиента.
#[derive(Subcommand)]
enum Command {
    /// Записать секрет, не поднимая клиента
    #[command(subcommand)]
    Secret(SecretAction),
    /// Напечатать полный пример конфига в stdout и завершиться
    ConfigExample,
}

#[derive(Subcommand)]
enum SecretAction {
    /// Прочитать значение из stdin и положить его в хранилище из конфига.
    /// Значение не принимается аргументом: argv виден всему `ps`.
    Set {
        /// Ключ — тем же синтаксисом, каким его ждёт
        /// `password_command = ["@builtin:<ключ>"]`.
        key: String,
    },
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
fn log_filter(explicit: Option<&str>, rust_log: Option<&str>) -> (EnvFilter, Option<String>) {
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

    let secret = secrets
        .resolve(&secret_ref)
        .await
        .map_err(|e| {
            let hint = match &secret_ref {
                secret::SecretRef::Command(args) if !args.is_empty() => {
                    format!("\n  Command: {}", args.join(" "))
                }
                _ => String::new(),
            };
            color_eyre::eyre::eyre!("Password resolution failed{hint}\n  Reason: {e}")
        })?
        .ok_or_else(|| color_eyre::eyre::eyre!("Password command produced no output"))?;

    Ok(secret.as_str().to_string())
}

/// Значение секрета из прочитанного stdin: снимается ровно один перевод строки.
///
/// `echo pw | …` обязан сохранить `pw`, а не `pw\n` — и при этом не съесть
/// завершающий пробельный символ самого пароля, как это сделал бы `trim_end()`.
fn secret_value(raw: &str) -> Result<&str, &'static str> {
    let value = raw
        .strip_suffix('\n')
        .map(|s| s.strip_suffix('\r').unwrap_or(s))
        .unwrap_or(raw);
    if value.is_empty() {
        return Err("nothing on stdin: pipe the secret in — it must not appear in argv");
    }
    Ok(value)
}

/// Положить секрет в то самое хранилище, из которого клиент станет читать.
///
/// Вид хранилища берётся из конфига, а не фиксируется на `builtin`: при
/// `store = "dbus"` builtin-слот пуст, и запись в файл, который при этом
/// конфиге не откроет никто, выглядела бы успехом. `Secrets::open` решает ровно
/// ту же задачу, что и на старте клиента, — политика одна, две копии разъехались
/// бы в первый же день.
///
/// `base_dir` — тот же тестовый зазор, что у [`secret::Secrets::open_at`];
/// настоящее обращение передаёт `None`.
async fn store_secret(
    cfg: &config::Config,
    base_dir: Option<&std::path::Path>,
    key: &str,
    value: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut secrets = secret::Secrets::open_at(
        &cfg.secrets.store,
        &cfg.secrets.builtin_master_command,
        base_dir,
    )
    .await?;
    secrets.builtin_set(key, value)
}

/// Подкоманда `xmpp-tui secret set <ключ>`.
async fn store_secret_from_stdin(cfg: &config::Config, key: &str) -> color_eyre::Result<()> {
    use std::io::Read;
    let mut raw = String::new();
    std::io::stdin().read_to_string(&mut raw)?;
    let value = secret_value(&raw).map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
    store_secret(cfg, None, key, value)
        .await
        .map_err(|e| color_eyre::eyre::eyre!("cannot store secret \"{key}\": {e}"))?;
    println!("secret stored under \"{key}\"");
    println!("point the config at it: password_command = [\"@builtin:{key}\"]");
    Ok(())
}

// Multi-thread: цикл TUI крутит блокирующие crossterm::event::poll/read прямо
// внутри async-цикла (tui.rs), и на одиночном потоке это останавливает весь
// XMPP I/O вместе с таймерами SM/ping. Секреты multi-thread уже не требуют —
// Secrets нативно async, block_in_place из кода убран.
//
// Стеки воркеров — 8 МБ. Раньше стояло 512 КБ («парсинг XML, отправка
// станций — tiny стек»), пока в воркерах не поселился OpenPGP: rPGP в debug
// профиле разворачивает на кадр разбора сообщения гирлянду итераторных
// адаптеров, и 383-байтовый signcrypt-блоб с двумя получателями снёс 512 КБ
// без разгона (симуляция П.31: `thread 'tokio-runtime-worker' has
// overflowed its stack`, SIGABRT, код 134 — а юнит-тесты того же кода зелены
// на 8-МБ потоках тестового харнеса). 8 МБ — та глубина, на которой rPGP
// проверен тестами; резерв виртуальный, резидентно платится только реально
// использованное.
fn main() -> color_eyre::Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_stack_size(8 * 1024 * 1024)
        .enable_all()
        .build()?;
    runtime.block_on(main_async())
}

async fn main_async() -> color_eyre::Result<()> {
    color_eyre::install()?;
    // Права на создаваемые файлы заводятся до первого же `create`: явные
    // `set_permissions` чинят уже заведённое, но не успевают за файлами,
    // которые создаёт не наш код (WAL-спутники базы — их).
    secret::mask_private();
    let cli = Cli::parse();

    // Подкоманда config-example: печатает конфиг и уходит — не нужно ничего
    // из того, что ниже (журнал, конфиг, хранилище, XMPP, TUI).
    if matches!(cli.command, Some(Command::ConfigExample)) {
        let example = include_str!("../xmpp-tui.example.toml");
        println!("{example}");
        return Ok(());
    }

    // Tracing → файл, не в stderr (на альтернативном экране не виден)
    let log_dir = log_dir()?;
    let dir_was_loose = secret::private_dir(&log_dir)?;
    // append, не truncate: обрыв соединения смотрят именно после рестарта, а
    // при `File::create` предыстория затиралась следующим запуском.
    let (log_file, log_was_loose) = open_log_file(&log_dir)?;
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
    // О распоясании — только когда журнал уже пишет: до `.init()` жалоба
    // ушла бы в stderr под альтернативным экраном и растворилась бы там.
    if dir_was_loose {
        tracing::warn!("каталог журнала {log_dir:?} был доступен шире 0700 — сузил");
    }
    if log_was_loose {
        tracing::warn!(
            "журнал был доступен шире 0600 — сузил; в нём адреса собеседников, \
             отпечатки сертификатов и тексты TLS-ошибок"
        );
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

    // Подкоманда обслуживает хранилище и уходит, не касаясь аккаунта, истории и
    // сокета: `secret set` обязан работать, даже когда ни один из этих путей
    // недоступен (нет history-директории, сокет занят другим клиентом, JID не
    // выбран). Отсюда и возврат отсюда же, а не fallthrough в TUI.
    if let Some(Command::Secret(SecretAction::Set { key })) = cli.command {
        return store_secret_from_stdin(&cfg, &key).await;
    }

    let (account, ox_enabled) = select_account(cfg.account)?;

    let jid = account.jid.clone();

    // Инициализация хранилища истории (SQLite + FTS5) — своя база на каждый
    // аккаунт (`<конфиг>/xmpp-tui/<jid>/history.db`): выборки фильтруются по
    // `jid_remote`, поэтому в общей базе второй клиент показал бы переписку
    // первого, включая его исходящие сообщения.
    let history = Arc::new(Mutex::new(
        history::History::open_for(&jid)
            .map_err(|e| color_eyre::eyre::eyre!("Failed to open history store: {e}"))?,
    ));
    tracing::info!("History store opened");

    // Инициализация Secret Store и разрешение пароля
    let secrets = secret::Secrets::open(&cfg.secrets.store, &cfg.secrets.builtin_master_command)
        .await
        .map_err(|e| color_eyre::eyre::eyre!("Failed to open secret store: {e}"))?;
    tracing::info!(
        "Secret store opened (available={})",
        secrets.is_any_available()
    );

    let password = match resolve_password(&account.password_command, &secrets).await {
        Ok(pwd) => pwd,
        Err(e) => {
            eprintln!("Password error for account {}:", account.jid);
            for (i, cause) in e.to_string().lines().enumerate() {
                let prefix = if i == 0 { "  " } else { "    " };
                eprintln!("{prefix}{cause}");
            }
            eprintln!("  ─────────────────────────────────────────────");
            eprintln!("  Check that your password_command is correct and the secret exists.");
            eprintln!(
                "  Tip: run `xmpp-tui secret set <key>` to store a password in the builtin store."
            );
            std::process::exit(1);
        }
    };

    // Загружаем сохранённое состояние (статус, настроение) для initial presence
    let initial_show: Option<String> = {
        let h = history.lock().unwrap();
        if cfg.ui.status.save_on_exit {
            h.load_app_state("status_show").ok().flatten()
                .or_else(|| {
                    if !cfg.ui.status.default_show.is_empty() {
                        Some(cfg.ui.status.default_show.clone())
                    } else {
                        None
                    }
                })
        } else if !cfg.ui.status.default_show.is_empty() {
            Some(cfg.ui.status.default_show.clone())
        } else {
            None
        }
    };
    let initial_status: Option<String> = {
        let h = history.lock().unwrap();
        if cfg.ui.status.save_on_exit {
            h.load_app_state("status_text").ok().flatten()
                .or_else(|| {
                    if !cfg.ui.status.default_status.is_empty() {
                        Some(cfg.ui.status.default_status.clone())
                    } else {
                        None
                    }
                })
        } else if !cfg.ui.status.default_status.is_empty() {
            Some(cfg.ui.status.default_status.clone())
        } else {
            None
        }
    };
    let initial_mood_name: Option<String> = {
        let h = history.lock().unwrap();
        if cfg.ui.mood.save_on_exit {
            h.load_app_state("mood").ok().flatten().map(|m| {
                m.split_once(" (").map(|(n, _)| n.to_string()).unwrap_or(m)
            }).or_else(|| {
                if !cfg.ui.mood.default_mood.is_empty() {
                    Some(cfg.ui.mood.default_mood.clone())
                } else {
                    None
                }
            })
        } else if !cfg.ui.mood.default_mood.is_empty() {
            Some(cfg.ui.mood.default_mood.clone())
        } else {
            None
        }
    };
    let initial_mood_text: Option<String> = {
        let h = history.lock().unwrap();
        if cfg.ui.mood.save_on_exit {
            h.load_app_state("mood").ok().flatten().and_then(|m| {
                m.split_once(" (").and_then(|(_, t)| t.strip_suffix(')').map(String::from))
            }).or_else(|| {
                if !cfg.ui.mood.default_mood_text.is_empty() {
                    Some(cfg.ui.mood.default_mood_text.clone())
                } else {
                    None
                }
            })
        } else if !cfg.ui.mood.default_mood_text.is_empty() {
            Some(cfg.ui.mood.default_mood_text.clone())
        } else {
            None
        }
    };

    let mam_max_stanzas = account.mam.max_stanzas;
    let mam_min_messages = account.mam.min_messages;
    // Кап `/upload` живёт в TUI, а не в XMPP-клиенте: файл надо отсеять до
    // `fs::read`, то есть до всякого запроса слота.
    let upload_cap = account.upload.max_size;

    // Запуск XMPP-клиента (в отдельной задаче)
    let (xmpp_client, mut xmpp_event_rx) = xmpp::XmppClient::spawn(
        account, password, history, initial_show, initial_status,
        initial_mood_name, initial_mood_text,
    );

    // Управляющий сокет (если включён в конфиге)
    if cfg.control.enabled {
        // `or_else`: явный путь из конфига, иначе XDG-путь каталога аккаунта.
        // Последний может не построиться (нет ни `$XDG_DATA_HOME`, ни `$HOME`)
        // — сокет в текущей директории создавать нельзя, поэтому в этом случае
        // он просто не поднимается.
        let socket_path = cfg
            .control
            .socket_path
            .as_deref()
            .map(std::path::PathBuf::from)
            .or_else(|| xmpp_tui::control::default_socket_path_for(&jid));
        match socket_path {
            Some(socket_path) => {
                tracing::info!("Control socket enabled at {}", socket_path.display());
                let cmd_tx = xmpp_client.cmd_tx.clone();
                tokio::spawn(async move {
                    if let Err(e) =
                        xmpp_tui::control::ControlServer::listen(&socket_path, cmd_tx).await
                    {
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
    let theme = xmpp_tui::theme::Theme::from_name(&cfg.ui.theme).unwrap_or_else(|| {
        tracing::warn!("Unknown theme '{}', falling back to 'edge'", cfg.ui.theme);
        xmpp_tui::theme::Theme::edge()
    });

    // Язык интерфейса. `[ui] language = "auto"` означает «загляни в окружение»,
    // поэтому применяется именно `configure`, а не голое `set`. Здесь, а не
    // позже: каталог, подменённый между кадрами, оставил бы половину интерфейса
    // на одном языке, а половину — на другом.
    let language = xmpp_tui::i18n::configure(&cfg.ui.language);
    tracing::info!("[ui] language = '{}' -> активен '{}'", cfg.ui.language, language);

    // Запуск TUI (блокирует до выхода)
    let history_for_tui = xmpp_client.history.clone();
    let res = tui::run_tui(
        jid,
        &mut xmpp_event_rx,
        xmpp_client.cmd_tx,
        spell_checker,
        cfg.ui,
        theme,
        ox_enabled,
        Some(history_for_tui),
        mam_max_stanzas,
        mam_min_messages,
        upload_cap,
    )
    .await;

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

/// Открыть журнал: новый файл — 0600, уже существующий сузится до 0600.
///
/// `mode` в `OpenOptions` действует только при создании, поэтому без
/// `set_permissions` журнал, заведённый прежней версией клиента под umask 022,
/// прожил бы world-readable вечно. Право ставится на уже открытом
/// дескрипторе (fchmod) — без окна между «открыли» и «починили».
///
/// Второй элемент — `true`, если права и впрямь были шире: журнал ещё не
/// открыт трейсером, поэтому сообщает вызывающий, а не этот код.
#[cfg(unix)]
fn open_log_file(dir: &std::path::Path) -> std::io::Result<(std::fs::File, bool)> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(dir.join("xmpp-tui.log"))?;
    let was_loose = file.metadata()?.permissions().mode() & 0o777 != 0o600;
    file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    Ok((file, was_loose))
}

#[cfg(not(unix))]
fn open_log_file(dir: &std::path::Path) -> std::io::Result<(std::fs::File, bool)> {
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("xmpp-tui.log"))?;
    Ok((file, false))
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
        let secrets = secret::Secrets::open_at(
            "builtin",
            &["echo".into(), "test-master".into()],
            Some(dir.path()),
        )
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
        assert!(
            err.to_string().contains("No accounts"),
            "текст ошибки: {err}"
        );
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
        assert!(
            !ox_enabled,
            "OX первого аккаунта выключен, второй — не при чём"
        );
    }

    #[tokio::test]
    async fn test_resolve_password_command() {
        // Legacy command-style: secret-tool lookup xmpp user
        let (secrets, _dir) = test_secrets().await;
        let pwd = resolve_password(&["echo".into(), "mysecret".into()], &secrets)
            .await
            .unwrap();
        assert_eq!(pwd, "mysecret");
    }

    #[tokio::test]
    async fn test_resolve_password_builtin_ref() {
        // @builtin reference — требуется builtin store
        let (mut secrets, _dir) = test_secrets().await;

        // Сохраняем пароль в builtin store
        secrets.builtin_set("xmpp/password", "secret123").unwrap();

        let pwd = resolve_password(&["@builtin:xmpp/password".into()], &secrets)
            .await
            .unwrap();
        assert_eq!(pwd, "secret123");
    }

    #[tokio::test]
    async fn test_resolve_password_invalid_ref() {
        let (secrets, _dir) = test_secrets().await;
        let result = resolve_password(&["@unknown:foo".into()], &secrets).await;
        assert!(result.is_err());
        let msg = format!("{}", result.unwrap_err());
        assert!(
            msg.contains("secret"),
            "error should mention secret ref: {msg}"
        );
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
        assert_eq!(
            filter.to_string(),
            "info",
            "невалидное значение не должно остаться в фильтре"
        );
        let notice = notice.expect("о невалидном значении надо сообщить");
        assert!(notice.contains("--log-level"), "notice: {notice}");
    }

    /// Журнал принадлежит клиенту, а не всем читателям машины: в нём адреса
    /// собеседников, отпечатки сертификатов и тексты TLS-ошибок. Новый файл
    /// обязан быть 0600 независимо от umask запуска.
    #[cfg(unix)]
    #[test]
    fn test_the_log_file_is_created_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::TempDir::with_prefix("xmpp-tui-log-new-").unwrap();

        let (_file, was_loose) = open_log_file(dir.path()).expect("открыть журнал");

        let mode = std::fs::metadata(dir.path().join("xmpp-tui.log"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "журнал создан под umask — читаем всеми");
        assert!(!was_loose, "свежий журнал не был распоясан — жаловаться не на что");
    }

    /// Файл, заведённый прежней версией под umask 022, сузится при следующем
    /// запуске — `mode` в `OpenOptions` на существующий файл не действует.
    #[cfg(unix)]
    #[test]
    fn test_an_existing_world_readable_log_is_tightened() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::TempDir::with_prefix("xmpp-tui-log-old-").unwrap();
        let path = dir.path().join("xmpp-tui.log");
        std::fs::write(&path, "прежняя запись\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();

        let (_file, was_loose) = open_log_file(dir.path()).expect("открыть журнал");

        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "права не починены при открытии");
        assert!(was_loose, "распоясание починено молча");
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

        let dir =
            log_dir_in(Some(OsStr::new("/srv/state")), Some(home)).expect("переменная задана");
        assert_eq!(dir, std::path::PathBuf::from("/srv/state/xmpp-tui"));

        let err = log_dir_in(None, None).unwrap_err().to_string();
        assert!(
            err.contains("XDG_STATE_HOME"),
            "обязан отказывать внятно, а не писать журнал в CWD: {err}"
        );
    }

    /// Единственный способ положить секрет в `secrets.enc` — подкоманда
    /// `xmpp-tui secret set <ключ>`. Без неё `secrets.store = "builtin"` и
    /// `password_command = ["@builtin:…"]` было чем читать и нечем создавать:
    /// `Secrets::builtin_set` не зовётся из клиента ниоткуда.
    #[test]
    fn test_secret_set_is_a_real_subcommand() {
        let cli = Cli::try_parse_from(["xmpp-tui", "secret", "set", "xmpp/password"])
            .expect("подкоманда secret set обязана разбираться");
        assert!(cli.config.is_none(), "без --config путь остаётся None");
    }

    /// Путь конфига обязан доходить и после подкоманды: `secrets.enc` выбирают
    /// вместе с конкретным конфигом, а не по `$XDG_CONFIG_HOME` вслепую.
    #[test]
    fn test_config_flag_reaches_a_subcommand() {
        let cli = Cli::try_parse_from([
            "xmpp-tui",
            "secret",
            "set",
            "xmpp/password",
            "--config",
            "/tmp/another.toml",
        ])
        .expect("--config обязан действовать и после подкоманды");
        assert_eq!(cli.config.as_deref(), Some("/tmp/another.toml"));
    }

    /// Конфиг, где хранилище смотрит в песочницу: `[secrets]` плюс один
    /// dummy-аккаунт — `store_secret` обязан читать ровно те поля, что читает
    /// клиент, а не свои.
    fn builtin_cfg() -> config::Config {
        toml::from_str(
            "[[account]]\njid = \"user@example.org\"\npassword_command = [\"true\"]\n\n[secrets]\nstore = \"builtin\"\nbuiltin_master_command = [\"echo\", \"test-master\"]\n",
        )
        .expect("секция secrets парсится")
    }

    /// Свежий дескриптор поверх того же каталога — так клиент открыл бы хранилище
    /// при следующем запуске.
    async fn open_builtin(dir: &std::path::Path) -> secret::Secrets {
        secret::Secrets::open_at("builtin", &["echo".into(), "test-master".into()], Some(dir))
            .await
            .expect("builtin-хранилище открывается")
    }

    /// Записанное обязано увидеть ДРУГОЕ открытие того же каталога, иначе
    /// «сохранено» означает «живёт в памяти до выхода процесса».
    #[tokio::test]
    async fn test_builtin_secret_survives_a_fresh_handle() {
        let (mut secrets, dir) = test_secrets().await;
        secrets
            .builtin_set("xmpp/password", "hunter2")
            .expect("запись в builtin-хранилище");
        let password = resolve_password(
            &["@builtin:xmpp/password".into()],
            &open_builtin(dir.path()).await,
        )
        .await
        .expect("@builtin обязан разрешиться в пароль");
        assert_eq!(password, "hunter2");
    }

    /// Вся логика подкоманды ниже уровня stdin: хранилище берётся из конфига, а
    /// не фиксируется на builtin вслепую. Молча написать файл, который при этом
    /// конфиге не откроет никто, — обещание, подкреплённое нулём прочтений.
    #[tokio::test]
    async fn test_store_secret_targets_the_configured_store() {
        let dir = TempDir::with_prefix("xmpp-tui-secret-set-").unwrap();
        let cfg = builtin_cfg();
        store_secret(&cfg, Some(dir.path()), "xmpp/password", "s3cret")
            .await
            .expect("запись в то хранилище, которое указывает конфиг");
        assert!(
            dir.path().join("secrets.enc").exists(),
            "контейнер создаётся по пути конфига"
        );
        let password = resolve_password(
            &["@builtin:xmpp/password".into()],
            &open_builtin(dir.path()).await,
        )
        .await
        .expect("свежий дескриптор видит запись");
        assert_eq!(password, "s3cret");
    }

    /// Из stdin снимается ровно один перевод строки: `echo pw | …` обязан
    /// сохранить `pw`, а `trim_end()` съел бы и значимый завершающий пробел.
    #[test]
    fn test_secret_value_strips_only_the_line_ending() {
        assert_eq!(secret_value("hunter2\n").unwrap(), "hunter2");
        assert_eq!(secret_value("hunter2\r\n").unwrap(), "hunter2");
        assert_eq!(secret_value("hunter2").unwrap(), "hunter2");
        assert_eq!(secret_value("hunter 2 \n").unwrap(), "hunter 2 ");
        assert_eq!(
            secret_value("   \n").unwrap(),
            "   ",
            "пробелы — это пароль, а не пустота"
        );
        let err = secret_value("\n").expect_err("пустой stdin — не пустой пароль");
        assert!(err.contains("nothing on stdin"), "текст ошибки: {err}");
        assert!(secret_value("").is_err(), "пустой stdin — не пустой пароль");
    }

    /// Команда с нулевым кодом и пустым stdout — не пароль: клиент обязан
    /// остановиться на старте, а не идти на SASL с пустой строкой. Раньше
    /// «пусто» ловилось только тогда, когда argv пуст.
    #[tokio::test]
    async fn test_a_silent_password_command_is_not_an_empty_password() {
        let (secrets, _dir) = test_secrets().await;
        let err = resolve_password(&["true".into()], &secrets)
            .await
            .expect_err("пустой вывод команды — это отказ, а не пароль");
        assert!(err.to_string().contains("no output"), "текст ошибки: {err}");
    }

    /// Пустой argv и пустой вывод обязаны звучать одинаково: пользователь
    /// читает текст ошибки, а не угадывает, какая из двух веток сработала.
    #[tokio::test]
    async fn test_an_empty_command_and_an_empty_output_agree() {
        let (secrets, _dir) = test_secrets().await;
        let argv_empty = resolve_password(&[], &secrets)
            .await
            .expect_err("пустого password_command не бывает");
        let out_empty = resolve_password(&["true".into()], &secrets)
            .await
            .expect_err("пустого вывода бывает, и он не пароль");
        assert_eq!(
            argv_empty.to_string(),
            out_empty.to_string(),
            "оба отказа обязаны одним и тем же сообщением"
        );
    }

    /// Ненулевой код возврата команды обязан дойти до старта сообщением
    /// с кодом и подсказкой — это ровно то, что делает `secret-tool lookup`
    /// при отмене или на пустой записи.
    #[tokio::test]
    async fn test_a_failing_password_command_reports_the_exit_status() {
        let (secrets, _dir) = test_secrets().await;
        let err = resolve_password(&["false".into()], &secrets)
            .await
            .expect_err("код возврата 1 — не пароль");
        let msg = err.to_string();
        assert!(
            msg.contains("exited with code 1"),
            "должен быть код 1: {msg}"
        );
        assert!(msg.contains("cancelled"), "должна быть подсказка: {msg}");
        assert!(msg.contains("Command: false"), "должна быть команда: {msg}");
    }

    /// Срезается только хвостовой перевод строки: многострочный вывод команды
    /// остаётся многострочным, внутренний перенос — часть значения.
    #[tokio::test]
    async fn test_the_inner_newline_of_a_command_output_is_kept() {
        let (secrets, _dir) = test_secrets().await;
        let pwd = resolve_password(
            &["echo".into(), "-e".into(), "pass1\\npass2".into()],
            &secrets,
        )
        .await
        .expect("многострочный вывод разбирается");
        assert_eq!(pwd, "pass1\npass2", "срезается только хвост");
    }
}
