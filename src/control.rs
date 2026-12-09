//! Управляющий сокет — POSIX-сокет для внешних команд.
//!
//! Позволяет отправлять команды XMPP-клиенту из внешних скриптов:
//!
//! ```sh
//! echo '/say user@example.org Привет из скрипта!' | socat - ~/.local/share/xmpp-tui/socket
//! ```
//!
//! Формат: plain text, одна команда на строку.
//! Поддерживаются команды: `/say`, `/msg`, `/join`, `/leave`, `/search`, `/quit`.
//!
//! `/quit` завершает клиент целиком, а не только соединение: `Disconnect`
//! останавливает XMPP-задачу навсегда, а цикл TUI выходит по закрытому каналу
//! событий (`tui::xmpp_task_gone`), не оставляя мёртвой оболочки.

use std::path::{Path, PathBuf};
use std::str::FromStr;
use tokio::net::UnixListener;
use tokio::sync::mpsc;

use crate::xmpp::XmppCommand;

/// Управляющий сокет.
pub struct ControlServer;

impl ControlServer {
    /// Запустить слушатель Unix-сокета.
    ///
    /// Принимает входящие соединения, читает строки-команды и отправляет
    /// их в `cmd_tx`. Выполняется в фоновой tokio-задаче.
    ///
    /// `socket_path` — путь к сокету. Создаётся при старте с правами 0600;
    /// висящий файл от прошлого запуска удаляется перед `bind`, а при выходе
    /// сокет остаётся на диске — удалять его некому (задача живёт до конца
    /// процесса), следующий старт сам уберёт мусор.
    /// `cmd_tx` — канал для отправки команд в XMPP-цикл.
    ///
    /// Если `socket_path` — директория, вычисляется `$XDG_DATA_HOME/xmpp-tui/socket`.
    pub async fn listen<P: AsRef<Path>>(
        socket_path: P,
        cmd_tx: mpsc::UnboundedSender<XmppCommand>,
    ) -> color_eyre::Result<()> {
        let path = socket_path.as_ref();

        // Удаляем старый сокет, если висит
        if path.exists() {
            std::fs::remove_file(path)
                .map_err(|e| color_eyre::eyre::eyre!("Cannot remove stale socket {path:?}: {e}"))?;
        }

        // Убедимся, что родительская директория существует
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await
                .map_err(|e| color_eyre::eyre::eyre!("Cannot create socket directory {parent:?}: {e}"))?;
        }

        let listener = UnixListener::bind(path)
            .map_err(|e| color_eyre::eyre::eyre!("Cannot bind socket at {path:?}: {e}"))?;

        // Соединение с сокетом — это запись в файл, а `bind` создаёт его как
        // `0777 & ~umask`: при umask 002 достаточно состоять в группе процесса,
        // чтобы слать команды от имени пользователя. Права закрепляем явно.
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| color_eyre::eyre::eyre!("Cannot restrict socket {path:?}: {e}"))?;

        tracing::info!("Control socket listening at {}", path.display());

        loop {
            tokio::select! {
                result = listener.accept() => {
                    let (stream, addr) = match result {
                        Ok(v) => v,
                        Err(e) => {
                            tracing::warn!("Socket accept error: {e}");
                            continue;
                        }
                    };
                    let _ = addr; // Unix-сокет: адрес — путь в файловой системе

                    let cmd_tx = cmd_tx.clone();
                    tokio::spawn(async move {
                        handle_connection(stream, cmd_tx).await;
                    });
                }
            }
        }
    }
}

/// Обработать одно входящее соединение: читать строки, парсить команды.
async fn handle_connection(
    stream: tokio::net::UnixStream,
    cmd_tx: mpsc::UnboundedSender<XmppCommand>,
) {
    use tokio::io::{AsyncBufReadExt, BufReader};

    let mut reader = BufReader::new(stream).lines();
    loop {
        match reader.next_line().await {
            Ok(Some(line)) => {
                let trimmed = line.trim();
                if trimmed.is_empty() || trimmed.starts_with('#') {
                    continue; // пустые строки и комментарии
                }
                match parse_command(trimmed) {
                    Ok(Some(cmd)) => {
                        if cmd_tx.send(cmd).is_err() {
                            tracing::warn!("Control socket: XMPP task gone, closing connection");
                            break;
                        }
                    }
                    Ok(None) => {
                        // Команда распознана, но не требует отправки (например, только quit
                        // без Disconnect — но quit мы отправляем, так что сюда не попадёт)
                    }
                    Err(e) => {
                        tracing::warn!("Control socket: invalid command: {e}");
                    }
                }
            }
            Ok(None) => break, // EOF
            Err(e) => {
                tracing::warn!("Control socket read error: {e}");
                break;
            }
        }
    }
}

/// Распарсить строку в команду XMPP.
///
/// Возвращает:
/// - `Ok(Some(XmppCommand))` — команда отправлена
/// - `Ok(None)` — команда распознана, но не требует отправки (не используется)
/// - `Err(String)` — ошибка парсинга
fn parse_command(line: &str) -> Result<Option<XmppCommand>, String> {
    let parts: Vec<&str> = line.splitn(2, ' ').collect();
    let cmd = parts[0].to_lowercase();
    let args = parts.get(1).copied().unwrap_or("");

    match cmd.as_str() {
        // /msg <jid> <text> — отправить сообщение JID
        "/say" | "/msg" => {
            if args.is_empty() {
                return Err("Usage: /say|/msg <jid> <text>".into());
            }
            let sub: Vec<&str> = args.splitn(2, ' ').collect();
            if sub.len() < 2 || sub[0].is_empty() {
                return Err("Usage: /say|/msg <jid> <text>".into());
            }
            let jid_str = sub[0];
            let body = sub[1];
            let to = xmpp_parsers::jid::Jid::from_str(jid_str)
                .map_err(|e| format!("Invalid JID '{jid_str}': {e}"))?;
            Ok(Some(XmppCommand::SendMessage {
                to,
                body: body.to_string(),
                // У сокета нет буферов — только строка, — и потому нет ответа на
                // «комната ли адресат»: тело отсюда всегда личное
                // (`type='chat'`). В комнату говорят из TUI.
                groupchat: false,
            }))
        }
        // /join <room> [nick] — без ника идёт `None`: ник по умолчанию знает
        // только соединение (`[account] nick`), сокету он недоступен.
        "/join" => {
            if args.is_empty() {
                return Err("Usage: /join <room> [nick]".into());
            }
            let sub: Vec<&str> = args.splitn(2, ' ').collect();
            let room = sub[0];
            Ok(Some(XmppCommand::JoinRoom {
                room: room.to_string(),
                nick: sub.get(1).copied().map(str::to_string),
            }))
        }
        // /leave <room>
        "/leave" => {
            if args.is_empty() {
                return Err("Usage: /leave <room>".into());
            }
            Ok(Some(XmppCommand::LeaveRoom {
                room: args.to_string(),
            }))
        }
        // /search <query>
        "/search" => {
            if args.is_empty() {
                return Err("Usage: /search <query>".into());
            }
            Ok(Some(XmppCommand::Search {
                query: args.to_string(),
            }))
        }
        // /quit — отключиться
        "/quit" | "/q" | "/exit" => {
            Ok(Some(XmppCommand::Disconnect))
        }
        _ => Err(format!("Unknown command or missing arguments: '{line}'")),
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Вычислить путь к сокету по умолчанию (`XDG_DATA_HOME`, иначе `$HOME`).
///
/// `None` — когда не задано ни переменной (пустая = не задана, XDG Base
/// Directory), ни `HOME`. Строить `xmpp-tui/socket` относительно текущей
/// директории нельзя: сокет, которого «нет», лучше сокета, который возник там,
/// где его не ждали.
pub fn default_socket_path() -> Option<PathBuf> {
    crate::xdg_dir("XDG_DATA_HOME", ".local/share")
        .map(|base| base.join("xmpp-tui").join("socket"))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // -----------------------------------------------------------------------
    // parse_command
    // -----------------------------------------------------------------------

    #[test]
    fn test_parse_msg() {
        let cmd = parse_command("/msg user@example.org Hello!").unwrap().unwrap();
        match cmd {
            XmppCommand::SendMessage { to, body, groupchat } => {
                assert_eq!(to.to_string(), "user@example.org");
                assert_eq!(body, "Hello!");
                assert!(!groupchat, "сокет не видит буферов — комната ему неведома");
            }
            _ => panic!("expected SendMessage"),
        }
    }

    #[test]
    fn test_parse_say() {
        let cmd = parse_command("/say work@example.com Привет").unwrap().unwrap();
        match cmd {
            XmppCommand::SendMessage { to, body, groupchat: _ } => {
                assert_eq!(to.to_string(), "work@example.com");
                assert_eq!(body, "Привет");
            }
            _ => panic!("expected SendMessage"),
        }
    }

    #[test]
    fn test_parse_msg_missing_args() {
        let err = parse_command("/msg").unwrap_err();
        assert!(err.contains("Usage"));
    }

    #[test]
    fn test_parse_msg_missing_body() {
        let err = parse_command("/msg jid@example.org").unwrap_err();
        assert!(err.contains("Usage"));
    }

    #[test]
    fn test_parse_msg_invalid_jid() {
        let err = parse_command("/msg  Hello").unwrap_err();
        assert!(err.contains("Invalid JID") || err.contains("Usage"));
    }

    #[test]
    fn test_parse_join() {
        let cmd = parse_command("/join room@conference.example").unwrap().unwrap();
        match cmd {
            XmppCommand::JoinRoom { room, nick } => {
                assert_eq!(room, "room@conference.example");
                assert_eq!(
                    nick, None,
                    "ник по умолчанию — дело соединения (`[account] nick`), сокет его не знает"
                );
            }
            _ => panic!("expected JoinRoom"),
        }
    }

    #[test]
    fn test_parse_join_with_nick() {
        let cmd = parse_command("/join room@conf.example mynick").unwrap().unwrap();
        match cmd {
            XmppCommand::JoinRoom { room, nick } => {
                assert_eq!(room, "room@conf.example");
                assert_eq!(nick.as_deref(), Some("mynick"));
            }
            _ => panic!("expected JoinRoom"),
        }
    }

    #[test]
    fn test_parse_join_missing_room() {
        let err = parse_command("/join").unwrap_err();
        assert!(!err.is_empty());
    }

    #[test]
    fn test_parse_leave() {
        let cmd = parse_command("/leave room@conf.example").unwrap().unwrap();
        match cmd {
            XmppCommand::LeaveRoom { room } => {
                assert_eq!(room, "room@conf.example");
            }
            _ => panic!("expected LeaveRoom"),
        }
    }

    #[test]
    fn test_parse_leave_missing_room() {
        let err = parse_command("/leave").unwrap_err();
        assert!(!err.is_empty());
    }

    #[test]
    fn test_parse_search() {
        let cmd = parse_command("/search hello world").unwrap().unwrap();
        match cmd {
            XmppCommand::Search { query } => {
                assert_eq!(query, "hello world");
            }
            _ => panic!("expected Search"),
        }
    }

    #[test]
    fn test_parse_search_missing() {
        let err = parse_command("/search").unwrap_err();
        assert!(!err.is_empty());
    }

    #[test]
    fn test_parse_quit() {
        let cmd = parse_command("/quit").unwrap().unwrap();
        assert!(matches!(cmd, XmppCommand::Disconnect));
    }

    #[test]
    fn test_parse_q() {
        let cmd = parse_command("/q").unwrap().unwrap();
        assert!(matches!(cmd, XmppCommand::Disconnect));
    }

    #[test]
    fn test_parse_exit() {
        let cmd = parse_command("/exit").unwrap().unwrap();
        assert!(matches!(cmd, XmppCommand::Disconnect));
    }

    #[test]
    fn test_parse_unknown() {
        let err = parse_command("/unknown").unwrap_err();
        assert!(err.contains("Unknown command"));
    }

    #[test]
    fn test_parse_empty_line_comment() {
        // пустые строки и комментарии не доходят до parse_command
        // (фильтруются в handle_connection)
    }

    #[test]
    fn test_parse_empty_input() {
        let err = parse_command("").unwrap_err();
        assert!(!err.is_empty());
    }

    // -----------------------------------------------------------------------
    // default_socket_path
    // -----------------------------------------------------------------------

    #[test]
    fn test_default_socket_path_xdg_set() {
        let _env = crate::EnvGuard::lock();
        let saved = std::env::var("XDG_DATA_HOME").ok();
        std::env::set_var("XDG_DATA_HOME", "/tmp/xdg-data");

        let p = default_socket_path().expect("база есть — путь обязан построиться");
        assert_eq!(p, std::path::PathBuf::from("/tmp/xdg-data/xmpp-tui/socket"));

        if let Some(v) = saved { std::env::set_var("XDG_DATA_HOME", v); }
        else { std::env::remove_var("XDG_DATA_HOME"); }
    }

    #[test]
    fn test_default_socket_path_home_fallback() {
        let _env = crate::EnvGuard::lock();
        let saved_data = std::env::var("XDG_DATA_HOME").ok();
        let saved_home = std::env::var("HOME").ok();
        std::env::remove_var("XDG_DATA_HOME");
        std::env::set_var("HOME", "/home/testuser");

        let p = default_socket_path().expect("база есть — путь обязан построиться");
        assert_eq!(p, std::path::PathBuf::from("/home/testuser/.local/share/xmpp-tui/socket"));

        if let Some(v) = saved_data { std::env::set_var("XDG_DATA_HOME", v); }
        else { std::env::remove_var("XDG_DATA_HOME"); }
        if let Some(v) = saved_home { std::env::set_var("HOME", v); }
        else { std::env::remove_var("HOME"); }
    }

    /// Ни переменной, ни HOME — строить не из чего. Раньше возвращалось
    /// `xmpp-tui/socket`, то есть относительный путь, и тест это даже
    /// узаконивал («вернётся с пустым home, но не упадёт»). Сокет в текущей
    /// директории — не дефолт, а сюрприз: право на него у того, кто запустит
    /// клиент из world-writable каталога.
    #[test]
    fn test_default_socket_path_no_home() {
        let _env = crate::EnvGuard::lock();
        let saved_data = std::env::var("XDG_DATA_HOME").ok();
        let saved_home = std::env::var("HOME").ok();
        std::env::remove_var("XDG_DATA_HOME");
        std::env::remove_var("HOME");

        assert_eq!(default_socket_path(), None, "без базы путь обязан не строиться");

        if let Some(v) = saved_data { std::env::set_var("XDG_DATA_HOME", v); }
        else { std::env::remove_var("XDG_DATA_HOME"); }
        if let Some(v) = saved_home { std::env::set_var("HOME", v); }
        else { std::env::remove_var("HOME"); }
    }

    // -----------------------------------------------------------------------
    // Socket integration test (требует tokio)
    // -----------------------------------------------------------------------

    /// Сокет принимает команды от любого, у кого есть право на запись в файл,
    /// а `UnixListener::bind` выдаёт `0777 & ~umask`: при umask 002 этого
    /// хватает всей группе, чтобы отправить сообщения от имени пользователя.
    /// Режим должен быть 0600 независимо от umask.
    #[tokio::test]
    async fn test_socket_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let socket_path = tmp.path().join("perms.sock");
        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();

        let srv_path = socket_path.clone();
        let srv = tokio::spawn(async move {
            let _ = ControlServer::listen(&srv_path, cmd_tx).await;
        });

        let mut mode = 0;
        for _ in 0..100 {
            if let Ok(meta) = std::fs::metadata(&socket_path) {
                mode = meta.permissions().mode() & 0o777;
                if mode == 0o600 {
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        srv.abort();

        assert_eq!(
            mode, 0o600,
            "управляющий сокет обязан принадлежать только владельцу"
        );
    }

    #[tokio::test]
    async fn test_socket_send_and_receive() {
        use tokio::io::AsyncWriteExt;
        use tokio::time::{timeout, Duration};

        let tmp = tempfile::tempdir().unwrap();
        let socket_path = tmp.path().join("test.sock");

        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();

        // Запускаем сервер в фоне
        let srv_path = socket_path.clone();
        let srv = tokio::spawn(async move {
            let _ = ControlServer::listen(&srv_path, cmd_tx).await;
        });

        // Даём серверу время инициализироваться
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;

        // Подключаемся и шлём команду
        let client_path = socket_path.clone();
        tokio::spawn(async move {
            let mut stream = tokio::net::UnixStream::connect(&client_path).await.unwrap();
            stream.write_all(b"/say buddy@test.org Hello via socket!\n").await.unwrap();
            stream.shutdown().await.unwrap();
        });

        // Ждём команду
        let received = timeout(Duration::from_secs(5), cmd_rx.recv()).await;
        match received {
            Ok(Some(XmppCommand::SendMessage { to, body, groupchat: _ })) => {
                assert_eq!(to.to_string(), "buddy@test.org");
                assert_eq!(body, "Hello via socket!");
            }
            other => panic!("Expected SendMessage, got: {other:?}"),
        }

        // Чистим: сервер висит в loop, убиваем задачу
        srv.abort();
    }

    /// Пустой `XDG_DATA_HOME` обязан означать «не задан»: иначе путь
    /// становился `xmpp-tui/socket` и управляющий сокет создавался в той
    /// директории, откуда клиент запустили.
    #[test]
    fn test_default_socket_path_ignores_an_empty_xdg_data_home() {
        let _env = crate::EnvGuard::lock();
        let saved_data = std::env::var("XDG_DATA_HOME").ok();
        let saved_home = std::env::var("HOME").ok();
        std::env::set_var("XDG_DATA_HOME", "");
        std::env::set_var("HOME", "/home/tester");

        let p = default_socket_path().expect("база есть — путь обязан построиться");
        assert_eq!(
            p,
            std::path::PathBuf::from("/home/tester/.local/share/xmpp-tui/socket"),
            "пустой XDG_DATA_HOME обязан означать «используй HOME»"
        );

        if let Some(v) = saved_data { std::env::set_var("XDG_DATA_HOME", v); } else { std::env::remove_var("XDG_DATA_HOME"); }
        if let Some(v) = saved_home { std::env::set_var("HOME", v); } else { std::env::remove_var("HOME"); }
    }
}
