//! Управляющий сокет — POSIX-сокет для внешних команд.
//!
//! Позволяет отправлять команды XMPP-клиенту из внешних скриптов:
//!
//! ```sh
//! echo '/say user@example.org Привет из скрипта!' | socat - ~/.local/share/xmpp-tui/user@example.org/socket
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
    /// процесса), следующий старт сам уберёт мусор. Файл, однако, убирается
    /// только после пробы ([`socket_is_live`]): сокет живого клиента не
    /// отбирается, вместо этого `listen` отказывает с «занят» — и это единственное,
    /// что замечает запуск второй копии поверх уже работающей.
    /// `cmd_tx` — канал для отправки команд в XMPP-цикл.
    ///
    /// Путь строит вызывающая сторона: [`default_socket_path_for`] даёт
    /// `$XDG_DATA_HOME/xmpp-tui/<jid>/socket`, явный `socket_path` из конфига
    /// важнее. Директория на входе специально не распознаётся — `bind` в неё
    /// ошибётся, и это честнее, чем молча дописать к ней `socket`.
    pub async fn listen<P: AsRef<Path>>(
        socket_path: P,
        cmd_tx: mpsc::UnboundedSender<XmppCommand>,
    ) -> color_eyre::Result<()> {
        let path = socket_path.as_ref();

        // Файл сокета на диске — ещё не признак мусора: точно так же выглядит
        // сокет работающего клиента, а `exists()` различий не видит вовсе.
        // Условный `remove_file` вслепую отбирал управляющий канал у первого
        // процесса: второй вставал на его место, а первый продолжал работать
        // уже без сокета — и молчал вместе со скриптами.
        if path.exists() {
            if socket_is_live(path).await {
                return Err(color_eyre::eyre::eyre!(
                    "Control socket at {path:?} занят другим запущенным клиентом — \
                     сначала остановите его"
                ));
            }
            std::fs::remove_file(path)
                .map_err(|e| color_eyre::eyre::eyre!("Cannot remove stale socket {path:?}: {e}"))?;
        }

        // Каталог под сокетом — 0700. Сам сокет ограничен ниже, но путь к нему
        // перечисляется родителем: `create_dir_all` берёт режим из umask, и при
        // штатной 022 `$XDG_DATA_HOME/xmpp-tui` становился списком аккаунтов
        // пользователя для любого локального процесса. Синхронный вызов
        // намеренный: это один mkdir на старте, и он обязан отработать до
        // `bind`, а не гонять задачу через блок-посредник.
        if let Some(parent) = path.parent() {
            let prepared = crate::secret::private_dir(parent).map_err(|e| {
                color_eyre::eyre::eyre!("Cannot create socket directory {parent:?}: {e}")
            })?;
            if prepared {
                tracing::warn!(
                    "Каталог сокета {} был доступен чужим — права сужены до 0700",
                    parent.display()
                );
            }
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

/// Поднят ли по этому пути живой слушатель, а не висящий файл с прошлого запуска.
///
/// По метаданным они неотличимы — только вопросом: `connect` к живому `bind`
/// проходит (соединение ложится в чужой backlog), к висящему файлу отвечает
/// `ECONNREFUSED`. Проба дешёвая и локальная: Unix-сокет — запись в файловую
/// систему, блокироваться на сети нечему. Оброшенное соединение для чужого
/// слушателя — пустая строка, его `handle_connection` закрывает молча.
async fn socket_is_live(path: &Path) -> bool {
    let probe = tokio::time::timeout(
        std::time::Duration::from_millis(250),
        tokio::net::UnixStream::connect(path),
    )
    .await;
    match probe {
        // Соединение принято чужим слушателем — файл нам не принадлежит.
        Ok(Ok(_stream)) => true,
        // `ECONNREFUSED` — файл без слушателя; `ENOENT` — его успели убрать.
        Ok(Err(_)) => false,
        // Живой слушатель с переполненным backlog пробу не примет: решать в
        // пользу «занято», а не в пользу гонки за чужой файл.
        Err(_elapsed) => true,
    }
}

/// Обработать одно входящее соединение: читать строки, парсить команды.
async fn handle_connection(
    stream: tokio::net::UnixStream,
    cmd_tx: mpsc::UnboundedSender<XmppCommand>,
) {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    // Обратная половина нужна, чтобы отказ не оставался в журнале процесса:
    // скрипт, написавший в сокет `/mam fillgaps` (команды сокет не знает),
    // получал пустой вывод и считал команду принятой — на этом заблуждении
    // построен провалившийся прогон `p5-mam-prosody-sock`.
    let (read_half, mut writer) = stream.into_split();
    let mut reader = BufReader::new(read_half).lines();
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
                        // Отправителю — ту же причину: без неё отказ неотличим
                        // от успешно принятой команды.
                        let reply = format!("ERROR: {e}\n");
                        if writer.write_all(reply.as_bytes()).await.is_err() {
                            break;
                        }
                        let _ = writer.flush().await;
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
                id: None,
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
        // /search — разбор запроса общий с TUI-командой (parse_search_query),
        // поэтому и синтаксис тут тот же, что печатает /help search.
        "/search" => {
            if args.is_empty() {
                return Err(
                    "Usage: /search <words> [jid] [myself] [from:<jid>] [after:<date>] [before:<date>]"
                        .into(),
                );
            }
            Ok(Some(XmppCommand::Search {
                query: args.to_string(),
            }))
        }
        // /quit — отключиться
        "/quit" | "/q" | "/exit" => Ok(Some(XmppCommand::Disconnect)),
        _ => Err(format!("Unknown command or missing arguments: '{line}'")),
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Вычислить путь к сокету **этого аккаунта** (`XDG_DATA_HOME`, иначе `$HOME`).
///
/// `None` — когда не задано ни переменной (пустая = не задана, XDG Base
/// Directory), ни `HOME`. Строить `xmpp-tui/socket` относительно текущей
/// директории нельзя: сокет, которого «нет», лучше сокета, который возник там,
/// где его не ждали.
///
/// Подкаталог по имени аккаунта — не косметика. С общим путём второй клиент
/// (с другим аккаунтом) находил живой сокет первого и отказывался поднять
/// свой: управляющий канал был доступен ровно одному процессу из двух, и оба
/// отказа выглядели как «занят другим запущенным клиентом».
pub fn default_socket_path_for(jid: &str) -> Option<PathBuf> {
    crate::paths::socket_path(jid)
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
        let cmd = parse_command("/msg user@example.org Hello!")
            .unwrap()
            .unwrap();
        match cmd {
            XmppCommand::SendMessage { to, body, groupchat, .. } => {
                assert_eq!(to.to_string(), "user@example.org");
                assert_eq!(body, "Hello!");
                assert!(!groupchat, "сокет не видит буферов — комната ему неведома");
            }
            _ => panic!("expected SendMessage"),
        }
    }

    #[test]
    fn test_parse_say() {
        let cmd = parse_command("/say work@example.com Привет")
            .unwrap()
            .unwrap();
        match cmd {
            XmppCommand::SendMessage { to, body, .. } => {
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
        let cmd = parse_command("/join room@conference.example")
            .unwrap()
            .unwrap();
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
        let cmd = parse_command("/join room@conf.example mynick")
            .unwrap()
            .unwrap();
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
    // default_socket_path_for
    // -----------------------------------------------------------------------

    #[test]
    fn test_default_socket_path_xdg_set() {
        let _env = crate::EnvGuard::lock();
        let saved = std::env::var("XDG_DATA_HOME").ok();
        std::env::set_var("XDG_DATA_HOME", "/tmp/xdg-data");

        let p = default_socket_path_for("sss@example.org")
            .expect("база есть — путь обязан построиться");
        assert_eq!(
            p,
            std::path::PathBuf::from("/tmp/xdg-data/xmpp-tui/sss@example.org/socket")
        );

        if let Some(v) = saved {
            std::env::set_var("XDG_DATA_HOME", v);
        } else {
            std::env::remove_var("XDG_DATA_HOME");
        }
    }

    #[test]
    fn test_default_socket_path_home_fallback() {
        let _env = crate::EnvGuard::lock();
        let saved_data = std::env::var("XDG_DATA_HOME").ok();
        let saved_home = std::env::var("HOME").ok();
        std::env::remove_var("XDG_DATA_HOME");
        std::env::set_var("HOME", "/home/testuser");

        let p = default_socket_path_for("sss@example.org")
            .expect("база есть — путь обязан построиться");
        assert_eq!(
            p,
            std::path::PathBuf::from("/home/testuser/.local/share/xmpp-tui/sss@example.org/socket")
        );

        if let Some(v) = saved_data {
            std::env::set_var("XDG_DATA_HOME", v);
        } else {
            std::env::remove_var("XDG_DATA_HOME");
        }
        if let Some(v) = saved_home {
            std::env::set_var("HOME", v);
        } else {
            std::env::remove_var("HOME");
        }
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

        assert_eq!(
            default_socket_path_for("sss@example.org"),
            None,
            "без базы путь обязан не строиться"
        );

        if let Some(v) = saved_data {
            std::env::set_var("XDG_DATA_HOME", v);
        } else {
            std::env::remove_var("XDG_DATA_HOME");
        }
        if let Some(v) = saved_home {
            std::env::set_var("HOME", v);
        } else {
            std::env::remove_var("HOME");
        }
    }

    /// Раньше сокет был один на все клиенты: второй (с другим аккаунтом)
    /// находил живой сокет первого и отказывался его поднимать — управляющий
    /// канал не работал ни у кого, кроме первого.
    #[test]
    fn test_сокеты_двух_аккаунтов_не_пересекаются() {
        let base = std::path::Path::new("/tmp/xdg-data");
        let first = crate::paths::socket_path_in(base, "sss@example.org").expect("база передана");
        let second = crate::paths::socket_path_in(base, "boss@example.org").expect("база передана");
        assert_ne!(first, second, "у каждого аккаунта свой сокет");
        assert!(
            !first.starts_with(&second),
            "путь одного сокета не имеет права быть каталогом другого"
        );
    }

    // -----------------------------------------------------------------------
    // Socket integration test (требует tokio)
    // -----------------------------------------------------------------------

    /// Команда, которой у сокета нет, раньше исчезала молча: `tracing::warn!`
    /// видел только журнал клиента, а отправитель — пустой вывод `socat`. По
    /// этому сценарий `p5-mam-prosody-sock` отправлял в сокет `/mam fillgaps`
    /// (команды сокета её не знают), считал её принятой и 60 с ждал вкладку,
    /// которую никто не открывал. Отказ обязан возвращаться той же строкой.
    #[tokio::test]
    async fn test_неизвестная_команда_возвращается_отправителю() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let tmp = tempfile::tempdir().unwrap();
        let socket_path = tmp.path().join("ctl.sock");
        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
        let srv_path = socket_path.clone();
        let srv = tokio::spawn(async move {
            let _ = ControlServer::listen(&srv_path, cmd_tx).await;
        });

        let stream = loop {
            match tokio::time::timeout(
                std::time::Duration::from_millis(50),
                tokio::net::UnixStream::connect(&socket_path),
            )
            .await
            {
                Ok(Ok(s)) => break s,
                _ => tokio::time::sleep(std::time::Duration::from_millis(20)).await,
            }
        };
        // Соединение по контракту держится открытым (можно писать несколько
        // строк), поэтому ждём не EOF, а ровно одну строку отказа.
        let (mut reader, mut writer) = stream.into_split();
        writer
            .write_all(b"/mam fillgaps\n")
            .await
            .expect("запись в сокет");
        writer.flush().await.ok();

        let mut answer = String::new();
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            BufReader::new(&mut reader).read_line(&mut answer),
        )
        .await
        .expect("отказ обязан прийти, а не раствориться в журнале клиента")
        .expect("чтение строки");
        assert!(
            answer.starts_with("ERROR:") && answer.contains("/mam fillgaps"),
            "отказ должен называть непонятную команду, получено: {answer:?}"
        );

        srv.abort();
    }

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

    /// 0600 на самом сокете бесполезны, пока путь к нему лежит в каталоге
    /// 0755: чужой пользователь не подключится, но перечислит все JID'ы
    /// владельца по `$XDG_DATA_HOME/xmpp-tui`. Каталог под сокетом создаём мы
    /// (`create_dir_all` = `0777 & ~umask`), значит 0700 обязаны ставить мы.
    #[cfg(unix)]
    #[tokio::test]
    async fn test_socket_directory_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("_socket-dir-perms");
        std::fs::create_dir_all(&dir).unwrap();
        // Заведомо шире, чем нужно: на существующий каталог umask не действует,
        // и `create_dir_all` его уже не изменит — тест краснеет там же, где
        // красен путь продакшна (2026-12-25, `p11-perms` на живом стенде).
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let socket_path = dir.join("socket");

        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
        let srv_path = socket_path.clone();
        let srv = tokio::spawn(async move {
            let _ = ControlServer::listen(&srv_path, cmd_tx).await;
        });

        let mut mode = 0;
        for _ in 0..100 {
            if std::fs::metadata(&socket_path).is_ok() {
                mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
                if mode == 0o700 {
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        srv.abort();

        assert_eq!(
            mode, 0o700,
            "каталог под сокетом перечисляется чужим — список аккаунтов утекает"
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
            stream
                .write_all(b"/say buddy@test.org Hello via socket!\n")
                .await
                .unwrap();
            stream.shutdown().await.unwrap();
        });

        // Ждём команду
        let received = timeout(Duration::from_secs(5), cmd_rx.recv()).await;
        match received {
            Ok(Some(XmppCommand::SendMessage { to, body, .. })) => {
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

        let p = default_socket_path_for("sss@example.org")
            .expect("база есть — путь обязан построиться");
        assert_eq!(
            p,
            std::path::PathBuf::from("/home/tester/.local/share/xmpp-tui/sss@example.org/socket"),
            "пустой XDG_DATA_HOME обязан означать «используй HOME»"
        );

        if let Some(v) = saved_data {
            std::env::set_var("XDG_DATA_HOME", v);
        } else {
            std::env::remove_var("XDG_DATA_HOME");
        }
        if let Some(v) = saved_home {
            std::env::set_var("HOME", v);
        } else {
            std::env::remove_var("HOME");
        }
    }

    // -----------------------------------------------------------------------
    // Живой сокет против висящего файла
    // -----------------------------------------------------------------------

    /// Висящий файл с прошлого запуска и сокет работающего клиента — разные
    /// вещи, а `remove_file` различает их только ценой вопроса. Без вопроса
    /// второй запуск (вторая копия в worktree, рестарт без убивания первого)
    /// стирал канал первого клиента, и скрипты уходили к новому процессу, пока
    /// первый продолжал работать без сокета — молча с обеих сторон.
    #[tokio::test]
    async fn test_a_live_socket_is_not_stolen_from_a_running_client() {
        use tokio::time::{timeout, Duration};

        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("taken.sock");
        // Первый клиент держит сокет и не принимает соединения сам.
        let first = UnixListener::bind(&path).unwrap();

        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
        let taken = timeout(Duration::from_secs(2), ControlServer::listen(&path, cmd_tx)).await;

        let err = match taken {
            Err(_elapsed) => {
                panic!("второй клиент не отказал, а встал в accept: сокет отобран у первого")
            }
            Ok(Err(e)) => e,
            Ok(Ok(())) => panic!("`listen` обязан вернуть ошибку, а не завершаться"),
        };
        assert!(
            err.to_string().contains("занят"),
            "отказ обязан называть причину: {err}"
        );
        assert!(path.exists(), "файл чужого сокета обязан остаться на месте");

        // Файл по-прежнему принадлежит первому слушателю: probe второго
        // клиента дошёл до его backlog.
        timeout(Duration::from_secs(2), first.accept())
            .await
            .expect("первый слушатель обязан остаться владельцем файла")
            .expect("проба обязана дойти до первого клиента");
    }

    /// Отказ не должен сломать обычный рестарт: файл после убитого процесса
    /// соединить нельзя — он и есть «висящий», его убирают.
    #[tokio::test]
    async fn test_a_stale_socket_of_a_dead_client_is_replaced() {
        use tokio::io::AsyncWriteExt;
        use tokio::time::{timeout, Duration};

        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("stale.sock");
        let dead = UnixListener::bind(&path).unwrap();
        drop(dead);
        assert!(path.exists(), "после `drop` файл сокета остаётся");

        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        let path2 = path.clone();
        let srv = tokio::spawn(async move { ControlServer::listen(&path2, cmd_tx).await });

        // `connect` на висящем файле отказывает немедленно, раньше, чем спавннутая
        // задача успевает поднять слушатель — поэтому ждём, а не требуем сразу.
        let mut risen = None;
        for _ in 0..100 {
            match tokio::net::UnixStream::connect(&path).await {
                Ok(stream) => {
                    risen = Some(stream);
                    break;
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(20)).await,
            }
        }
        let mut stream = risen.expect("новый клиент обязан поднять сокет поверх висящего файла");
        stream
            .write_all("/say buddy@test.org поверх висящего\n".as_bytes())
            .await
            .unwrap();
        stream.shutdown().await.unwrap();

        match timeout(Duration::from_secs(5), cmd_rx.recv()).await {
            Ok(Some(XmppCommand::SendMessage { to, body, .. })) => {
                assert_eq!(to.to_string(), "buddy@test.org");
                assert_eq!(body, "поверх висящего");
            }
            other => panic!("команда не дошла: {other:?}"),
        }
        srv.abort();
    }
}
