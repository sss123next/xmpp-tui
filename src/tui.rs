//! TUI-ядро: ratatui terminal, лэйаут, event loop, рендер.

use std::time::Duration;
use ratatui::{
    layout::{Constraint, Direction, Layout},
    widgets::{Block, Borders, List, ListItem, Paragraph},
    Terminal,
};
use crossterm::event::{self, Event, KeyCode, KeyEventKind};
use tokio::sync::mpsc;
use crate::xmpp::{XmppCommand, XmppEvent};

/// Приложение TUI.
pub struct App {
    pub chat_log: Vec<String>,
    pub roster: Vec<String>,
    pub input: String,
    pub connected: bool,
    pub jid: String,
    pub current_target: Option<String>,
}

impl App {
    pub fn new(jid: String) -> Self {
        Self {
            chat_log: vec![
                format!("xmpp-tui v{}", env!("CARGO_PKG_VERSION")),
                format!("jid: {jid}"),
                String::new(),
            ],
            roster: Vec::new(),
            input: String::new(),
            connected: false,
            jid,
            current_target: None,
        }
    }

    pub fn handle_xmpp_event(&mut self, event: XmppEvent) {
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
                let entry = format!("{icon}{nick} ({show})");
                if !self.roster.iter().any(|e| e.contains(&nick)) {
                    self.roster.push(entry);
                }
                let ts = now();
                self.chat_log.push(format!("[{ts}] {from} is {show}"));
            }
            XmppEvent::Error(err) => {
                self.chat_log.push(format!("⚠ {err}"));
            }
        }
    }
}

fn now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (h, m) = (((secs / 3600) + 3) % 24, (secs / 60) % 60); // +3 MSK
    format!("{h:02}:{m:02}")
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
    let backend = ratatui::backend::CrosstermBackend::new(std::io::stdout());
    let mut terminal = Terminal::new(backend)?;
    // При панике restore
    let _restore = RestoreOnDrop;

    let mut app = App::new(jid);
    let tick_rate = Duration::from_millis(50);
    run_loop(&mut terminal, &mut app, xmpp_event_rx, xmpp_cmd_tx, tick_rate).await?;

    // Восстановление
    crossterm::terminal::disable_raw_mode()?;
    crossterm::execute!(std::io::stdout(), crossterm::terminal::LeaveAlternateScreen)?;
    Ok(())
}

struct RestoreOnDrop;
impl Drop for RestoreOnDrop {
    fn drop(&mut self) {
        let _ = crossterm::terminal::disable_raw_mode();
        let _ = crossterm::execute!(std::io::stdout(), crossterm::terminal::LeaveAlternateScreen);
    }
}

async fn run_loop(
    terminal: &mut Terminal<ratatui::backend::CrosstermBackend<std::io::Stdout>>,
    app: &mut App,
    xmpp_event_rx: &mut mpsc::UnboundedReceiver<XmppEvent>,
    xmpp_cmd_tx: mpsc::UnboundedSender<XmppCommand>,
    tick_rate: Duration,
) -> color_eyre::Result<()> {
    let mut should_quit = false;

    loop {
        terminal.draw(|f| ui(f, app))?;

        // XMPP events (async, non-blocking)
        tokio::select! {
            Some(event) = xmpp_event_rx.recv() => {
                app.handle_xmpp_event(event);
            }
            _ = tokio::time::sleep(tick_rate) => {}
        }

        // Keyboard input (non-blocking poll)
        if event::poll(Duration::from_millis(5))? {
            if let Event::Key(key) = event::read()? {
                if key.kind == KeyEventKind::Press {
                    match key.code {
                        KeyCode::Char('q') => {
                            let _ = xmpp_cmd_tx.send(XmppCommand::Disconnect);
                            should_quit = true;
                        }
                        KeyCode::Enter => {
                            let input = std::mem::take(&mut app.input);
                            if input.starts_with('/') {
                                handle_command(&input, app, &xmpp_cmd_tx);
                            } else if !input.is_empty() {
                                send_chat(input, app, &xmpp_cmd_tx);
                            }
                        }
                        KeyCode::Backspace => {
                            app.input.pop();
                        }
                        KeyCode::Char(c) => {
                            app.input.push(c);
                        }
                        _ => {}
                    }
                }
            }
        }

        if should_quit {
            break;
        }
    }
    Ok(())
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
        "/help" | "/h" => {
            app.chat_log.push("Commands:".into());
            app.chat_log.push("  /msg <jid> <text>  — send to JID".into());
            app.chat_log.push("  /target <jid>      — set current target".into());
            app.chat_log.push("  /say <text>        — send to current target".into());
            app.chat_log.push("  /quit              — exit".into());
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
        .constraints([Constraint::Min(1), Constraint::Length(3)])
        .split(area);

    let main_chunks = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Length(16),
            Constraint::Min(1),
        ])
        .split(chunks[0]);

    // Ростер
    let roster_items: Vec<ListItem> = app.roster.iter()
        .map(|item| ListItem::new(item.as_str()))
        .collect();
    let roster = List::new(roster_items)
        .block(Block::default().borders(Borders::ALL).title(" Roster "));
    frame.render_widget(roster, main_chunks[0]);

    // Лог
    let log_text = app.chat_log.join("\n");
    let log = Paragraph::new(log_text)
        .block(Block::default().borders(Borders::ALL).title(format!(
            " Chat {} ",
            if app.connected { "●" } else { "○" }
        )));
    frame.render_widget(log, main_chunks[1]);

    // Строка ввода
    let input_text = match &app.current_target {
        Some(t) => format!("[{t}] {}", app.input),
        None => app.input.clone(),
    };
    let input = Paragraph::new(input_text)
        .block(Block::default().borders(Borders::ALL).title(" Input "));
    frame.render_widget(input, chunks[1]);
}
