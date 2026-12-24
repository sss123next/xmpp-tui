//! TUI: реэкспорт из `app/` + тесты (вынесены в `src/tests.rs`).
//!
//! В ходе рефакторинга Phase 3 весь production-код переехал в `app/`.
//! `tui.rs` остаётся точкой сборки для тестов, которые используют
//! `use crate::tui::*;`.

pub use crate::app::*;

// Re-exports for tests
pub use crate::buffer::BufferKind;
pub use crate::config::{ScrollAction, UiConfig};
pub use crate::mam::{MamEvent, MamUserCmd};
pub use crate::terminal::{render_with_sync, TerminalCapabilities};
pub use crate::theme::Theme;
pub use crate::ui::ui;
pub use crate::ui::*;
pub use crate::xmpp::{XmppCommand, XmppEvent};
pub use crossterm::event::{self, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEventKind};
pub use ratatui::layout::{Margin, Rect};
pub use ratatui::style::{Modifier, Style};
pub use ratatui::text::Span;
pub use ratatui::Terminal;
pub use std::collections::HashMap;
pub use std::sync::{Arc, Mutex};
pub use std::time::{Duration, Instant};
pub use tokio::sync::mpsc;
pub use tui_textarea::CursorMove;
pub use tui_textarea::TextArea;
