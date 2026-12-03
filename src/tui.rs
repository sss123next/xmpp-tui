//! TUI-ядро: ratatui terminal, лэйаут, event loop, рендер.

use std::time::{Duration, Instant};
use ratatui::{
    layout::{Constraint, Direction, Layout},
    widgets::{Block, Borders, List, ListItem, Paragraph},
    Terminal,
};
use crossterm::event::{self, Event, KeyCode, KeyEventKind, MouseButton, MouseEventKind};
use tokio::sync::mpsc;
use tui_textarea::TextArea;
use xmpp_parsers::jid::Jid;
use crate::terminal::{render_with_sync, TerminalCapabilities};
use crate::xmpp::{XmppCommand, XmppEvent};

/// Ширина ростера в символах (хардкод до подключения конфига в TUI).
const ROSTER_WIDTH: u16 = 16;
/// Высота строки ввода (строк).
const INPUT_HEIGHT: u16 = 3;
/// Высота строки статуса.
const STATUS_HEIGHT: u16 = 1;

/// Запись в ростере: отображаемое имя + JID для отправки.
#[derive(Debug, Clone)]
pub struct RosterEntry {
    pub jid: String,
    pub display: String,
}

/// Приложение TUI.
pub struct App {
    pub chat_log: Vec<String>,
    pub roster: Vec<RosterEntry>,
    pub input: TextArea<'static>,
    pub connected: bool,
    pub jid: String,
    pub current_target: Option<String>,
    pub chat_log_offset: usize,
    pub roster_offset: usize,
    pub last_typed: Instant,
    pub composing_sent: bool,
}

impl App {
    pub fn new(jid: String) -> Self {
        let mut input = TextArea::default();
        input.set_placeholder_text("Type a message...");
        Self {
            chat_log: vec![
                format!("xmpp-tui v{}", env!("CARGO_PKG_VERSION")),
                format!("jid: {jid}"),
                String::new(),
            ],
            roster: Vec::new(),
            input,
            connected: false,
            jid,
            current_target: None,
            chat_log_offset: 0,
            roster_offset: 0,
            last_typed: Instant::now(),
            composing_sent: false,
        }
    }

    pub fn handle_xmpp_event(&mut self, event: XmppEvent) {
        let was_at_bottom = self.chat_log_offset == 0;
        match event {
            XmppEvent::Connected { jid } => {
                self.connected = true;
                self.chat_log.push(format!("✓ Connected as {jid}"));
            }
            XmppEvent::Disconnected(reason) => {
                self.connected = false;
                self.chat_log.push(format!("✗ {reason}"));
            }
            XmppEvent::Message(msg, from) => {
                let body = msg.bodies.get("")
                    .map(|s| s.as_str())
                    .unwrap_or("");
                let ts = now();
                self.chat_log.push(format!("[{ts}] <{from}> {body}"));
                // Авто-таргет на первого отправителя
                if self.current_target.is_none() {
                    self.current_target = Some(from.to_string());
                }
                // Авто-скролл к низу, если не было ручного скролла
                if was_at_bottom {
                    self.chat_log_offset = 0;
                }
            }
            XmppEvent::Presence(pres, from) => {
                let show = match pres.show {
                    Some(ref s) => format!("{s:?}"),
                    None => "available".into(),
                };
                let nick = from.node()
                    .map_or("?", |n| n.as_ref())
                    .to_string();
                let icon = match pres.show {
                    Some(xmpp_parsers::presence::Show::Away) => "○ ",
                    Some(xmpp_parsers::presence::Show::Dnd) => "⛔ ",
                    Some(xmpp_parsers::presence::Show::Xa) => "◐ ",
                    _ => "● ",
                };
                let entry = RosterEntry {
                    jid: from.to_string(),
                    display: format!("{icon}{nick} ({show})"),
                };
                if !self.roster.iter().any(|e| e.jid == entry.jid) {
                    self.roster.push(entry);
                }
                let ts = now();
                self.chat_log.push(format!("[{ts}] {from} is {show}"));
            }
            XmppEvent::Error(err) => {
                self.chat_log.push(format!("⚠ {err}"));
            }
            XmppEvent::Iq(_) => {
                // IQ обрабатывается в xmpp.rs (ping, error);
                // в TUI только логируем result/error для отладки
                tracing::debug!("IQ event received (handled by xmpp core)");
            }
            XmppEvent::RoomMessage { room, nick, body } => {
                let ts = now();
                self.chat_log.push(format!("[{ts}] [{room}] <{nick}> {body}"));
                if self.current_target.is_none() {
                    self.current_target = Some(room.clone());
                }
            }
            XmppEvent::RoomPresence { room, nick, available } => {
                let ts = now();
                let status = if available { "joined" } else { "left" };
                self.chat_log.push(format!("[{ts}] [{room}] {nick} {status}"));
            }
            XmppEvent::ChatState { from, state } => {
                let nick = from.node()
                    .map(|n| n.as_ref())
                    .unwrap_or("?");
                match state.as_str() {
                    "composing" => {
                        self.chat_log.push(format!("✎ {nick} is typing..."));
                    }
                    "paused" => {
                        self.chat_log.push(format!("… {nick} stopped typing"));
                    }
                    _ => {
                        tracing::debug!("chat state {state} from {from}");
                    }
                }
            }
            XmppEvent::MessageReceipt { id, from } => {
                let nick = from.node()
                    .map(|n| n.as_ref())
                    .unwrap_or("?");
                self.chat_log.push(format!("✓ {nick} received [{id}]"));
            }
            XmppEvent::SearchResult { results } => {
                for line in results {
                    self.chat_log.push(line);
                }
            }
        }
    }

    /// Вызывается при каждом нажатии клавиши в поле ввода.
    fn on_typed(&mut self, cmd_tx: &mpsc::UnboundedSender<XmppCommand>) {
        self.last_typed = Instant::now();
        if !self.composing_sent {
            self.composing_sent = true;
            if let Some(target) = &self.current_target {
                if let Ok(to) = target.parse::<Jid>() {
                    let _ = cmd_tx.send(XmppCommand::SendChatState {
                        to,
                        state: "composing".into(),
                    });
                }
            }
        }
    }

    /// Проверяет, не пора ли отправить paused.
    fn check_composing_timer(&mut self, cmd_tx: &mpsc::UnboundedSender<XmppCommand>) {
        if self.composing_sent && self.last_typed.elapsed() > Duration::from_secs(2) {
            self.composing_sent = false;
            if let Some(target) = &self.current_target {
                if let Ok(to) = target.parse::<Jid>() {
                    let _ = cmd_tx.send(XmppCommand::SendChatState {
                        to,
                        state: "paused".into(),
                    });
                }
            }
        }
    }
}

fn now() -> String {
    use time::OffsetDateTime;
    let local = OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc());
    format!("{:02}:{:02}", local.hour(), local.minute())
}

/// Запустить TUI.
pub async fn run_tui(
    jid: String,
    xmpp_event_rx: &mut mpsc::UnboundedReceiver<XmppEvent>,
    xmpp_cmd_tx: mpsc::UnboundedSender<XmppCommand>,
) -> color_eyre::Result<()> {
    // Инициализация ratatui
    crossterm::execute!(std::io::stdout(), crossterm::terminal::EnterAlternateScreen)?;
    crossterm::terminal::enable_raw_mode()?;

    // Terminal capabilities detection + enable advanced protocols
    let caps = TerminalCapabilities::detect()?;
    let _guard = TerminalGuard::new(&caps)?;

    let backend = ratatui::backend::CrosstermBackend::new(std::io::stdout());
    let mut terminal = Terminal::new(backend)?;

    let mut app = App::new(jid);
    let tick_rate = Duration::from_millis(50);
    run_loop(&caps, &mut terminal, &mut app, xmpp_event_rx, xmpp_cmd_tx, tick_rate).await?;

    // Восстановление
    crossterm::terminal::disable_raw_mode()?;
    crossterm::execute!(std::io::stdout(), crossterm::terminal::LeaveAlternateScreen)?;
    Ok(())
}

/// Guard: восстанавливает протоколы ввода и терминал при панике.
struct TerminalGuard {
    caps: TerminalCapabilities,
}

impl TerminalGuard {
    fn new(caps: &TerminalCapabilities) -> Result<Self, std::io::Error> {
        caps.enable_all()?;
        Ok(Self { caps: caps.clone() })
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = self.caps.disable_all();
        let _ = crossterm::terminal::disable_raw_mode();
        let _ = crossterm::execute!(std::io::stdout(), crossterm::terminal::LeaveAlternateScreen);
    }
}

async fn run_loop(
    caps: &TerminalCapabilities,
    terminal: &mut Terminal<ratatui::backend::CrosstermBackend<std::io::Stdout>>,
    app: &mut App,
    xmpp_event_rx: &mut mpsc::UnboundedReceiver<XmppEvent>,
    xmpp_cmd_tx: mpsc::UnboundedSender<XmppCommand>,
    tick_rate: Duration,
) -> color_eyre::Result<()> {
    let mut should_quit = false;

    loop {
        render_with_sync(caps, terminal, |f| ui(f, app))?;

        // XMPP events (async, non-blocking)
        tokio::select! {
            Some(event) = xmpp_event_rx.recv() => {
                app.handle_xmpp_event(event);
            }
            _ = tokio::time::sleep(tick_rate) => {
                app.check_composing_timer(&xmpp_cmd_tx);
            }
        }

        // Input events (non-blocking poll)
        if event::poll(Duration::from_millis(5))? {
            let crossterm_event = event::read()?;
            match crossterm_event {
                Event::Key(key) => {
                    if key.kind == KeyEventKind::Press {
                        match key.code {
                            // Quit (только когда поле ввода пусто)
                            KeyCode::Char('q') if app.input.lines().is_empty() => {
                                let _ = xmpp_cmd_tx.send(XmppCommand::Disconnect);
                                should_quit = true;
                            }
                            // Enter без модификаторов → отправить сообщение
                            KeyCode::Enter if key.modifiers.bits() == 0 => {
                                let text = app.input.lines().join("\n");
                                if !text.is_empty() {
                                    if text.starts_with('/') {
                                        handle_command(&text, app, &xmpp_cmd_tx);
                                    } else {
                                        send_chat(text, app, &xmpp_cmd_tx);
                                    }
                                }
                                app.input.clear();
                                // После отправки → active, сбрасываем composing
                                app.composing_sent = false;
                                app.last_typed = Instant::now();
                                if let Some(target) = &app.current_target {
                                    if let Ok(to) = target.parse::<Jid>() {
                                        let _ = xmpp_cmd_tx.send(XmppCommand::SendChatState {
                                            to,
                                            state: "active".into(),
                                        });
                                    }
                                }
                            }
                            // Скролл
                            KeyCode::PageUp => {
                                app.chat_log_offset = app.chat_log_offset.saturating_add(10);
                            }
                            KeyCode::PageDown => {
                                app.chat_log_offset = app.chat_log_offset.saturating_sub(10);
                            }
                            // Всё остальное → textarea
                            _ => {
                                app.input.input(key);
                                app.on_typed(&xmpp_cmd_tx);
                            }
                        }
                    }
                }
                Event::Paste(text) => {
                    app.input.insert_str(&text);
                    app.on_typed(&xmpp_cmd_tx);
                }
                Event::FocusGained => {
                    tracing::debug!("Focus gained");
                    // Возможно переотправить presence
                }
                Event::FocusLost => {
                    tracing::debug!("Focus lost");
                    // При потере фокуса → paused
                    if app.composing_sent {
                        app.composing_sent = false;
                        if let Some(target) = &app.current_target {
                            if let Ok(to) = target.parse::<Jid>() {
                                let _ = xmpp_cmd_tx.send(XmppCommand::SendChatState {
                                    to,
                                    state: "paused".into(),
                                });
                            }
                        }
                    }
                }
                Event::Resize(_, _) => {
                    // Обрабатывается crossterm автоматически; принудительный redraw не нужен
                }
                Event::Mouse(m) => {
                    handle_mouse(m, app, terminal);
                }
            }
        }

        if should_quit {
            break;
        }
    }
    Ok(())
}

/// Обработка событий мыши.
fn handle_mouse(
    m: crossterm::event::MouseEvent,
    app: &mut App,
    terminal: &Terminal<ratatui::backend::CrosstermBackend<std::io::Stdout>>,
) {
    let (_term_cols, term_rows) = match terminal.size() {
        Ok(s) => (s.width, s.height),
        Err(_) => return,
    };
    // Основная область: выше строки ввода и статуса
    let main_height = term_rows.saturating_sub(INPUT_HEIGHT + STATUS_HEIGHT);

    match m.kind {
        // Клик по ростеру → выбор таргета
        MouseEventKind::Down(MouseButton::Left) if m.column < ROSTER_WIDTH && m.row < main_height => {
            let idx = m.row as usize;
            if let Some(entry) = app.roster.get(idx.wrapping_add(app.roster_offset)) {
                app.current_target = Some(entry.jid.clone());
                app.chat_log.push(format!("→ Target set to {}", entry.jid));
            }
        }
        // Скролл в области чата
        MouseEventKind::ScrollDown
            if m.column >= ROSTER_WIDTH && m.row < main_height =>
        {
            let max_offset = app.chat_log.len().saturating_sub(main_height.saturating_sub(2) as usize);
            if app.chat_log_offset < max_offset {
                app.chat_log_offset += 1;
            }
        }
        MouseEventKind::ScrollUp
            if m.column >= ROSTER_WIDTH && m.row < main_height =>
        {
            app.chat_log_offset = app.chat_log_offset.saturating_sub(1);
        }
        // Скролл в ростере
        MouseEventKind::ScrollDown
            if m.column < ROSTER_WIDTH && m.row < main_height =>
        {
            let max_offset = app.roster.len().saturating_sub(main_height.saturating_sub(2) as usize);
            if app.roster_offset < max_offset {
                app.roster_offset += 1;
            }
        }
        MouseEventKind::ScrollUp
            if m.column < ROSTER_WIDTH && m.row < main_height =>
        {
            app.roster_offset = app.roster_offset.saturating_sub(1);
        }
        _ => {}
    }
}

fn send_chat(input: String, app: &App, cmd_tx: &mpsc::UnboundedSender<XmppCommand>) {
    if let Some(target) = &app.current_target {
        match target.parse::<xmpp_parsers::jid::Jid>() {
            Ok(to) => {
                let _ = cmd_tx.send(XmppCommand::SendMessage { to, body: input });
            }
            Err(e) => tracing::error!("Invalid target JID '{target}': {e}"),
        }
    } else {
        tracing::warn!("No target set — use /msg <jid> first");
    }
}

fn handle_command(input: &str, app: &mut App, cmd_tx: &mpsc::UnboundedSender<XmppCommand>) {
    let parts: Vec<&str> = input.splitn(2, ' ').collect();
    let cmd = parts[0].to_lowercase();
    let args = parts.get(1).copied().unwrap_or("");

    match cmd.as_str() {
        "/quit" | "/q" => {
            let _ = cmd_tx.send(XmppCommand::Disconnect);
            std::process::exit(0);
        }
        "/say" if !args.is_empty() => {
            if let Some(target) = &app.current_target.clone() {
                if let Ok(to) = target.parse::<xmpp_parsers::jid::Jid>() {
                    let _ = cmd_tx.send(XmppCommand::SendMessage {
                        to,
                        body: args.to_string(),
                    });
                }
            }
        }
        "/msg" => {
            let parts: Vec<&str> = args.splitn(2, ' ').collect();
            if parts.len() == 2 {
                let jid = parts[0].to_string();
                let body = parts[1].to_string();
                app.current_target = Some(jid.clone());
                if let Ok(to) = jid.parse::<xmpp_parsers::jid::Jid>() {
                    let _ = cmd_tx.send(XmppCommand::SendMessage { to, body });
                }
            } else {
                app.chat_log.push("Usage: /msg <jid> <text>".into());
            }
        }
        "/target" if !args.is_empty() => {
            app.current_target = Some(args.to_string());
            app.chat_log.push(format!("→ Target set to {args}"));
        }
        "/join" if !args.is_empty() => {
            // /join room@conference nick
            let parts: Vec<&str> = args.splitn(2, ' ').collect();
            let room = parts[0];
            let nick = parts.get(1).copied().unwrap_or("xmpp-tui");
            let _ = cmd_tx.send(XmppCommand::JoinRoom {
                room: room.to_string(),
                nick: nick.to_string(),
            });
            app.chat_log.push(format!("→ Joining {room} as {nick}"));
        }
        "/leave" if !args.is_empty() => {
            let _ = cmd_tx.send(XmppCommand::LeaveRoom {
                room: args.to_string(),
            });
            app.chat_log.push(format!("→ Leaving {args}"));
        }
        "/search" if !args.is_empty() => {
            let _ = cmd_tx.send(XmppCommand::Search {
                query: args.to_string(),
            });
            app.chat_log.push(format!("🔍 Searching for '{args}'..."));
        }
        "/help" | "/h" => {
            app.chat_log.push("Commands:".into());
            app.chat_log.push("  /msg <jid> <text>    — send to JID".into());
            app.chat_log.push("  /target <jid>        — set current target".into());
            app.chat_log.push("  /say <text>          — send to current target".into());
            app.chat_log.push("  /search <query>      — search message history".into());
            app.chat_log.push("  /join <room> [nick]  — join MUC".into());
            app.chat_log.push("  /leave <room>        — leave MUC".into());
            app.chat_log.push("  /quit                — exit".into());
            app.chat_log.push("  Just type to send to current target".into());
        }
        _ => {
            app.chat_log.push(format!("Unknown: {cmd}. Try /help"));
        }
    }
}

fn ui(frame: &mut ratatui::Frame, app: &App) {
    let area = frame.area();
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(1),
            Constraint::Length(INPUT_HEIGHT),
            Constraint::Length(STATUS_HEIGHT),
        ])
        .split(area);

    let main_chunks = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Length(ROSTER_WIDTH),
            Constraint::Min(1),
        ])
        .split(chunks[0]);

    // Visible line counts внутри блока (минус 2 на границы)
    let roster_height = main_chunks[0].height.saturating_sub(2) as usize;
    let chat_height = main_chunks[1].height.saturating_sub(2) as usize;

    // --- Ростер (offset = сдвиг от начала) ---
    let roster_total = app.roster.len();
    let roster_from = app.roster_offset.min(roster_total.saturating_sub(1));
    let roster_to = (roster_from + roster_height).min(roster_total);
    let roster_below = roster_total.saturating_sub(roster_to);

    let roster_items: Vec<ListItem> = app.roster[roster_from..roster_to]
        .iter()
        .map(|entry| ListItem::new(entry.display.as_str()))
        .collect();

    let roster_title = match (app.roster_offset, roster_below) {
        (0, 0) => " Roster ".into(),
        (u, 0) => format!(" Roster ↑{u} "),
        (0, d) => format!(" Roster ↓{d} "),
        (u, d) => format!(" Roster ↑{u} ↓{d} "),
    };
    let roster = List::new(roster_items)
        .block(Block::default().borders(Borders::ALL).title(roster_title));
    frame.render_widget(roster, main_chunks[0]);

    // --- Чат (offset = scrollback от нижнего края) ---
    let total = app.chat_log.len();
    let scrollback = app.chat_log_offset;
    let chat_end = total.saturating_sub(scrollback);
    let chat_start = chat_end.saturating_sub(chat_height);

    let mut visible_lines: Vec<String> = Vec::new();
    for line in &app.chat_log[chat_start..chat_end] {
        visible_lines.push(line.clone());
    }

    let connected_icon = if app.connected { "●" } else { "○" };
    let chat_above = chat_start; // older lines above the visible window
    let chat_title = match (chat_above, scrollback) {
        (0, 0) => format!(" Chat {connected_icon} "),
        (a, 0) => format!(" Chat {connected_icon} ↑{a} "),
        (0, s) => format!(" Chat {connected_icon} ↓{s} "),
        (a, s) => format!(" Chat {connected_icon} ↑{a} ↓{s} "),
    };

    let log_text = visible_lines.join("\n");
    let log = Paragraph::new(log_text)
        .block(Block::default().borders(Borders::ALL).title(chat_title));
    frame.render_widget(log, main_chunks[1]);

    // --- Строка ввода ---
    // --- Строка ввода (TextArea) ---
    let input_block_title = match &app.current_target {
        Some(t) => format!(" Input → {t} "),
        None => " Input ".into(),
    };
    let input_block = Block::default().borders(Borders::ALL).title(input_block_title);
    let input_area = input_block.inner(chunks[1]);
    frame.render_widget(input_block, chunks[1]);
    frame.render_widget(&app.input, input_area);

    // --- Строка статуса ---
    let status = format!(
        " {} {}  |  {}  {}",
        if app.connected { "●" } else { "○" },
        if app.connected { "Connected" } else { "Disconnected" },
        app.jid,
        app.current_target.as_ref().map(|t| format!("→ {t}")).unwrap_or_default(),
    );
    frame.render_widget(Paragraph::new(status), chunks[2]);
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use std::str::FromStr;
    use xmpp_parsers::jid::Jid;

    /// Создать App для тестов.
    fn make_app() -> App {
        App::new("test@example.org".into())
    }

    fn make_msg_event(body: &str, from: &str) -> XmppEvent {
        let jid = from.parse::<xmpp_parsers::jid::Jid>().unwrap_or_else(|_| {
            xmpp_parsers::jid::BareJid::from_str(from)
                .map(Jid::from)
                .expect("valid test JID")
        });
        let mut msg = xmpp_parsers::message::Message::new(Some(jid.clone()));
        msg.bodies.insert(xmpp_parsers::message::Lang::default(), body.to_string());
        XmppEvent::Message(msg, jid)
    }

    // -----------------------------------------------------------------------
    // App::new
    // -----------------------------------------------------------------------

    #[test]
    fn test_app_new_state() {
        let app = make_app();
        assert!(!app.connected);
        assert_eq!(app.jid, "test@example.org");
        assert!(app.current_target.is_none());
        assert!(app.input.is_empty());
        assert!(app.roster.is_empty());
        // chat_log: version line, jid line, empty line
        assert_eq!(app.chat_log.len(), 3);
        assert!(app.chat_log[0].starts_with("xmpp-tui v"));
        assert!(app.chat_log[1].contains("test@example.org"));
    }

    // -----------------------------------------------------------------------
    // App::handle_xmpp_event — Connected
    // -----------------------------------------------------------------------

    #[test]
    fn test_handle_connected() {
        let mut app = make_app();
        app.handle_xmpp_event(XmppEvent::Connected { jid: "full@example.org/res".into() });
        assert!(app.connected);
        let last = app.chat_log.last().unwrap();
        assert!(last.contains("Connected"));
        assert!(last.contains("full@example.org/res"));
    }

    // -----------------------------------------------------------------------
    // App::handle_xmpp_event — Disconnected
    // -----------------------------------------------------------------------

    #[test]
    fn test_handle_disconnected() {
        let mut app = make_app();
        app.handle_xmpp_event(XmppEvent::Connected { jid: "u@h".into() });
        assert!(app.connected);
        app.handle_xmpp_event(XmppEvent::Disconnected("Connection lost".into()));
        assert!(!app.connected);
        let last = app.chat_log.last().unwrap();
        assert!(last.contains("Connection lost"));
    }

    // -----------------------------------------------------------------------
    // App::handle_xmpp_event — Message
    // -----------------------------------------------------------------------

    #[test]
    fn test_handle_message() {
        let mut app = make_app();
        let ev = make_msg_event("hello world", "friend@example.org");
        app.handle_xmpp_event(ev);

        // Авто-таргет сработал
        assert_eq!(app.current_target.as_deref(), Some("friend@example.org"));

        let last = app.chat_log.last().unwrap();
        assert!(last.contains("friend@example.org"), "chat_log should contain from: {last}");
        assert!(last.contains("hello world"), "chat_log should contain body: {last}");
    }

    #[test]
    fn test_handle_message_empty_body() {
        let mut app = make_app();
        let from = xmpp_parsers::jid::BareJid::from_str("test@example.org")
            .map(Jid::from).unwrap();
        let msg = xmpp_parsers::message::Message::new(Some(from.clone()));
        app.handle_xmpp_event(XmppEvent::Message(msg, from));
        // Не должно упасть; тело пустое
        assert!(app.current_target.is_some());
    }

    #[test]
    fn test_handle_message_second_sender() {
        let mut app = make_app();
        // Первый отправитель задаёт таргет
        let ev1 = make_msg_event("first", "alice@example.org");
        app.handle_xmpp_event(ev1);
        assert_eq!(app.current_target.as_deref(), Some("alice@example.org"));

        // Второй — таргет не меняется (авто-таргет только при None)
        let ev2 = make_msg_event("second", "bob@example.org");
        app.handle_xmpp_event(ev2);
        assert_eq!(app.current_target.as_deref(), Some("alice@example.org"));
    }

    // -----------------------------------------------------------------------
    // App::handle_xmpp_event — Presence
    // -----------------------------------------------------------------------

    #[test]
    fn test_handle_presence_available() {
        let mut app = make_app();
        let from = xmpp_parsers::jid::BareJid::from_str("buddy@example.org")
            .map(Jid::from).unwrap();
        let pres = xmpp_parsers::presence::Presence::new(
            xmpp_parsers::presence::Type::None,
        );
        app.handle_xmpp_event(XmppEvent::Presence(pres, from));

        // Должен появиться в ростере
        assert!(!app.roster.is_empty(), "roster should have entry");
        assert!(app.roster[0].display.contains("buddy"), "roster should contain nick");
    }

    #[test]
    fn test_handle_presence_away() {
        let mut app = make_app();
        let from = xmpp_parsers::jid::BareJid::from_str("friend@example.org")
            .map(Jid::from).unwrap();
        let mut pres = xmpp_parsers::presence::Presence::new(
            xmpp_parsers::presence::Type::None,
        );
        pres.show = Some(xmpp_parsers::presence::Show::Away);
        app.handle_xmpp_event(XmppEvent::Presence(pres, from));
        assert!(!app.roster.is_empty());
    }

    #[test]
    fn test_handle_presence_duplicate_not_added() {
        let mut app = make_app();
        let from = xmpp_parsers::jid::BareJid::from_str("buddy@example.org")
            .map(Jid::from).unwrap();

        let pres1 = xmpp_parsers::presence::Presence::new(
            xmpp_parsers::presence::Type::None,
        );
        app.handle_xmpp_event(XmppEvent::Presence(pres1, from.clone()));
        assert_eq!(app.roster.len(), 1);

        let pres2 = xmpp_parsers::presence::Presence::new(
            xmpp_parsers::presence::Type::None,
        );
        app.handle_xmpp_event(XmppEvent::Presence(pres2, from));
        // Тот же nick — второй раз не добавляем
        assert_eq!(app.roster.len(), 1);
    }

    // -----------------------------------------------------------------------
    // App::handle_xmpp_event — Error
    // -----------------------------------------------------------------------

    #[test]
    fn test_handle_error() {
        let mut app = make_app();
        app.handle_xmpp_event(XmppEvent::Error("something went wrong".into()));
        let last = app.chat_log.last().unwrap();
        assert!(last.contains("something went wrong"));
    }

    // -----------------------------------------------------------------------
    // handle_command — /help
    // -----------------------------------------------------------------------

    #[test]
    fn test_cmd_help() {
        let mut app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        handle_command("/help", &mut app, &cmd_tx);
        // Должны появиться строки справки
        let log = app.chat_log.join("\n");
        assert!(log.contains("/msg"), "help should mention /msg");
        assert!(log.contains("/quit"), "help should mention /quit");
    }

    #[test]
    fn test_cmd_h() {
        let mut app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        handle_command("/h", &mut app, &cmd_tx);
        assert!(app.chat_log.iter().any(|l| l.contains("/msg")));
    }

    // -----------------------------------------------------------------------
    // handle_command — /target
    // -----------------------------------------------------------------------

    #[test]
    fn test_cmd_target() {
        let mut app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        handle_command("/target friend@example.org", &mut app, &cmd_tx);
        assert_eq!(app.current_target.as_deref(), Some("friend@example.org"));
        let last = app.chat_log.last().unwrap();
        assert!(last.contains("Target set"));
    }

    #[test]
    fn test_cmd_target_empty() {
        let mut app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        handle_command("/target", &mut app, &cmd_tx);
        assert!(app.current_target.is_none(), "target without args should not set");
    }

    // -----------------------------------------------------------------------
    // handle_command — /msg
    // -----------------------------------------------------------------------

    #[test]
    fn test_cmd_msg_valid() {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/msg friend@example.org hello there", &mut app, &cmd_tx);

        assert_eq!(app.current_target.as_deref(), Some("friend@example.org"));

        // Проверяем, что команда отправлена
        if let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                XmppCommand::SendMessage { to, body } => {
                    assert_eq!(body, "hello there");
                    assert!(to.to_string().contains("friend@example.org"));
                }
                _ => panic!("expected SendMessage"),
            }
        }
    }

    #[test]
    fn test_cmd_msg_no_args() {
        let mut app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        handle_command("/msg", &mut app, &cmd_tx);
        // Должна появиться подсказка
        let last = app.chat_log.last().unwrap();
        assert!(last.contains("Usage"));
    }

    #[test]
    fn test_cmd_msg_one_arg() {
        let mut app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        handle_command("/msg friend@example.org", &mut app, &cmd_tx);
        // Нужно 2 аргумента: jid + текст
        let last = app.chat_log.last().unwrap();
        assert!(last.contains("Usage"));
    }

    // -----------------------------------------------------------------------
    // handle_command — /say
    // -----------------------------------------------------------------------

    #[test]
    fn test_cmd_say_with_target() {
        let mut app = make_app();
        app.current_target = Some("friend@example.org".into());
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/say hello", &mut app, &cmd_tx);

        if let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                XmppCommand::SendMessage { to, body } => {
                    assert_eq!(body, "hello");
                    assert!(to.to_string().contains("friend@example.org"));
                }
                _ => panic!("expected SendMessage"),
            }
        }
    }

    #[test]
    fn test_cmd_say_no_target() {
        let mut app = make_app();
        // current_target is None
        let (cmd_tx, _) = mpsc::unbounded_channel();
        // Не должно упасть, просто ничего не отправляем
        handle_command("/say hello", &mut app, &cmd_tx);
        // Сообщений в логе быть не должно
    }

    #[test]
    fn test_cmd_say_empty_body() {
        let mut app = make_app();
        app.current_target = Some("friend@example.org".into());
        let (cmd_tx, _) = mpsc::unbounded_channel();
        // /say без аргументов — условие !args.is_empty() не сработает
        handle_command("/say", &mut app, &cmd_tx);
        // Ничего не отправлено
    }

    // -----------------------------------------------------------------------
    // handle_command — unknown
    // -----------------------------------------------------------------------

    #[test]
    fn test_cmd_unknown() {
        let mut app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        handle_command("/gibberish", &mut app, &cmd_tx);
        let last = app.chat_log.last().unwrap();
        assert!(last.contains("Unknown") || last.contains("Unknown"));
    }

    // -----------------------------------------------------------------------
    // send_chat
    // -----------------------------------------------------------------------

    #[test]
    fn test_send_chat_with_target() {
        let _app = make_app();
        // Сетапим таргет через мутабельное поле (обходим &mut App)
        // Создаём app с нужным таргетом через новую структуру
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        let app = App {
            current_target: Some("friend@example.org".into()),
            ..make_app()
        };

        send_chat("hello".into(), &app, &cmd_tx);
        if let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                XmppCommand::SendMessage { to: _, body } => {
                    assert_eq!(body, "hello");
                }
                _ => panic!("expected SendMessage"),
            }
        }
    }

    #[test]
    fn test_send_chat_no_target() {
        let app = make_app();
        let (cmd_tx, _) = mpsc::unbounded_channel();
        // Не должно упасть, просто warn в tracing
        send_chat("hello".into(), &app, &cmd_tx);
        // Ничего не отправлено
    }

    // -----------------------------------------------------------------------
    // now()
    // -----------------------------------------------------------------------

    #[test]
    fn test_now_format() {
        let s = now();
        // Формат: HH:MM
        assert_eq!(s.len(), 5, "now() format should be HH:MM, got '{s}'");
        let parts: Vec<&str> = s.split(':').collect();
        assert_eq!(parts.len(), 2);
        // Часы 00-23
        let h: u32 = parts[0].parse().expect("hours should be numeric");
        assert!(h < 24, "hours should be 0-23, got {h}");
        // Минуты 00-59
        let m: u32 = parts[1].parse().expect("minutes should be numeric");
        assert!(m < 60, "minutes should be 0-59, got {m}");
    }

    // -----------------------------------------------------------------------
    // UI rendering (TestBackend)
    // -----------------------------------------------------------------------

    #[test]
    fn test_ui_renders_basic_layout() {
        let app = make_app();
        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();

        terminal.draw(|f| ui(f, &app)).unwrap();
        let buffer = terminal.backend().buffer().clone();

        // Проверяем, что заголовок ростера есть
        let cell_text: String = buffer.content().iter().map(|c| c.symbol()).collect();
        assert!(cell_text.contains("Roster"), "screen should contain Roster title");
        assert!(cell_text.contains("Chat"), "screen should contain Chat title");
        assert!(cell_text.contains("Input"), "screen should contain Input title");
        assert!(cell_text.contains("xmpp-tui"), "screen should contain version");
        assert!(cell_text.contains("test@example.org"), "screen should contain JID");
    }

    #[test]
    fn test_ui_connected_indicator() {
        let mut app = make_app();
        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();

        // Не connected — кружок ○
        terminal.draw(|f| ui(f, &app)).unwrap();
        let buf1 = terminal.backend().buffer().clone();
        let text1: String = buf1.content().iter().map(|c| c.symbol()).collect();
        assert!(text1.contains("○"), "should show disconnected indicator: ○");

        // Connected — ●
        app.connected = true;
        terminal.draw(|f| ui(f, &app)).unwrap();
        let buf2 = terminal.backend().buffer().clone();
        let text2: String = buf2.content().iter().map(|c| c.symbol()).collect();
        assert!(text2.contains("●"), "should show connected indicator: ●");
    }

    #[test]
    fn test_ui_shows_current_target() {
        let app = App {
            current_target: Some("friend@example.org".into()),
            input: TextArea::from(vec!["hello"]),
            ..make_app()
        };
        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();

        terminal.draw(|f| ui(f, &app)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        let text: String = buffer.content().iter().map(|c| c.symbol()).collect();

        // В блоке ввода (TextArea) должен быть текст hello
        assert!(text.contains("hello"), "input should show text");
    }

    #[test]
    fn test_ui_roster_items() {
        let app = App {
            roster: vec![
                RosterEntry { jid: "buddy@example.org".into(), display: "● buddy (available)".into() },
                RosterEntry { jid: "friend@example.org".into(), display: "○ friend (away)".into() },
            ],
            ..make_app()
        };
        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();

        terminal.draw(|f| ui(f, &app)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        let text: String = buffer.content().iter().map(|c| c.symbol()).collect();

        assert!(text.contains("buddy"), "roster should show buddy");
        assert!(text.contains("friend"), "roster should show friend");
    }

    #[test]
    fn test_ui_chat_log_messages() {
        let mut app = make_app();
        app.chat_log.push("[10:30] <alice> hi there".into());
        app.chat_log.push("[10:31] <bob> hello".into());

        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();

        terminal.draw(|f| ui(f, &app)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        let text: String = buffer.content().iter().map(|c| c.symbol()).collect();

        assert!(text.contains("hi there"), "chat log should show hj there");
        assert!(text.contains("hello"), "chat log should show hello");
    }

    #[test]
    fn test_ui_empty_roster() {
        let app = make_app();
        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();

        // Не должно упасть с пустым ростором
        terminal.draw(|f| ui(f, &app)).unwrap();
    }

    // -----------------------------------------------------------------------
    // Status bar
    // -----------------------------------------------------------------------

    #[test]
    fn test_ui_status_bar_shows_connection() {
        let mut app = make_app();
        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();

        // Не подключён — Disconnected
        terminal.draw(|f| ui(f, &app)).unwrap();
        let text: String = terminal.backend().buffer().content()
            .iter().map(|c| c.symbol()).collect();
        assert!(text.contains("Disconnected"), "status should show Disconnected");

        // Подключаем
        app.connected = true;
        terminal.draw(|f| ui(f, &app)).unwrap();
        let text: String = terminal.backend().buffer().content()
            .iter().map(|c| c.symbol()).collect();
        assert!(text.contains("Connected"), "status should show Connected");
    }

    #[test]
    fn test_ui_status_bar_shows_target() {
        let app = App {
            current_target: Some("buddy@chat.org".into()),
            ..make_app()
        };
        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| ui(f, &app)).unwrap();
        let text: String = terminal.backend().buffer().content()
            .iter().map(|c| c.symbol()).collect();
        assert!(text.contains("buddy@chat.org"), "status bar should show target");
    }

    #[test]
    fn test_ui_status_bar_shows_jid() {
        let app = make_app();
        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| ui(f, &app)).unwrap();
        let text: String = terminal.backend().buffer().content()
            .iter().map(|c| c.symbol()).collect();
        assert!(text.contains("test@example.org"), "status bar should show JID");
    }

    // -----------------------------------------------------------------------
    // Scroll indicators — Roster
    // -----------------------------------------------------------------------

    #[test]
    fn test_ui_roster_scroll_down_indicator() {
        // Много записей в ростере — не все помещаются
        let roster: Vec<RosterEntry> = (0..30)
            .map(|i| RosterEntry {
                jid: format!("user{i}@host"),
                display: format!("● user{i}"),
            })
            .collect();
        let app = App { roster, roster_offset: 0, ..make_app() };
        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| ui(f, &app)).unwrap();
        let text: String = terminal.backend().buffer().content()
            .iter().map(|c| c.symbol()).collect();
        assert!(text.contains("↓"), "roster should show down-indicator when items overflow");
    }

    #[test]
    fn test_ui_roster_scroll_up_indicator() {
        let roster: Vec<RosterEntry> = (0..30)
            .map(|i| RosterEntry {
                jid: format!("user{i}@host"),
                display: format!("● user{i}"),
            })
            .collect();
        let app = App { roster, roster_offset: 10, ..make_app() };
        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| ui(f, &app)).unwrap();
        let text: String = terminal.backend().buffer().content()
            .iter().map(|c| c.symbol()).collect();
        assert!(text.contains("↑"), "roster should show up-indicator when scrolled");
    }

    // -----------------------------------------------------------------------
    // Scroll indicators — Chat
    // -----------------------------------------------------------------------

    #[test]
    fn test_ui_chat_scroll_up_indicator() {
        // Больше строк чата, чем помещается — с offset=0 показываем конец
        let mut app = make_app();
        let n = 50;
        for i in 0..n {
            app.chat_log.push(format!("Message #{i} body text"));
        }
        // offset=0 — внизу, должны быть строки выше
        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| ui(f, &app)).unwrap();
        let text: String = terminal.backend().buffer().content()
            .iter().map(|c| c.symbol()).collect();
        // Должен быть индикатор ↑ в заголовке чата
        assert!(text.contains("↑"), "chat title should show up-indicator when chat overflows");
    }

    #[test]
    fn test_ui_chat_scroll_down_indicator() {
        let mut app = make_app();
        for i in 0..50 {
            app.chat_log.push(format!("Message #{i} body text"));
        }
        // Скроллим вверх на 10 строк
        app.chat_log_offset = 10;
        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| ui(f, &app)).unwrap();
        let text: String = terminal.backend().buffer().content()
            .iter().map(|c| c.symbol()).collect();
        // Должен быть индикатор ↓ для строк ниже
        assert!(text.contains("↓"), "chat should show down-indicator when scrolled up");
    }

    #[test]
    fn test_ui_chat_scroll_all_fit() {
        // Все строки помещаются — никаких индикаторов
        let app = make_app(); // всего 3 строки
        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| ui(f, &app)).unwrap();
        let text: String = terminal.backend().buffer().content()
            .iter().map(|c| c.symbol()).collect();
        // Не должно быть ↑ или ↓ (всё помещается)
        assert!(!text.contains("↑"), "no up-indicator when all fit");
        assert!(!text.contains("↓"), "no down-indicator when all fit");
    }
}
