//! Theme system — именованные цветовые схемы.
//!
//! Три встроенных темы: `edge` (по умолчанию, Tokyo Night), `dark`, `light`.
//! Резолвинг глубины цвета делает ratatui автоматически при рендеринге.

use ratatui::style::{Color, Modifier, Style};

/// Имя темы.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeName {
    Edge,
    Dark,
    Light,
}

impl ThemeName {
    /// Все известные имена.
    pub fn all() -> &'static [Self] {
        &[Self::Edge, Self::Dark, Self::Light]
    }

    /// Сериализованное имя (toml).
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Edge => "edge",
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }
}

impl std::fmt::Display for ThemeName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for ThemeName {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_lowercase().as_str() {
            "edge" => Ok(Self::Edge),
            "dark" => Ok(Self::Dark),
            "light" => Ok(Self::Light),
            _ => Err(()),
        }
    }
}

/// Полная цветовая палитра TUI.
#[derive(Debug, Clone)]
pub struct Theme {
    pub name: ThemeName,

    // Roster
    pub roster_border: Color,
    pub roster_title: Color,
    pub roster_item: Color,
    pub roster_highlight: Color,
    pub roster_group_header: Color,

    // Chat
    pub chat_border: Color,
    pub chat_title: Color,
    pub chat_self: Color,
    pub chat_other: Color,
    pub chat_timestamp: Color,

    /// Цвет URL в сообщениях.
    pub chat_url: Color,
    /// Модификатор URL (обычно Underlined).
    pub chat_url_modifier: Modifier,

    /// Палитра цветов для участников беседы (MUC) и собеседников (direct chat).
    /// Индекс выбирается детерминированно по хэшу ника/JID.
    /// Каждая тема определяет свой набор — от 6 до 12 различимых цветов,
    /// совместимых с её фоном. Для `dark`/`light` используются ANSI-цвета
    /// (работают на 16-цветных терминалах), для `edge` — RGB.
    pub chat_palette: Vec<Color>,

    // Input
    pub input_border: Color,
    pub input_title: Color,
    pub input_text: Color,

    // Status bar
    pub status_fg: Color,
    pub status_connected: Color,
    pub status_disconnected: Color,

    // Tab bar
    pub tab_active: Color,
    /// Модификатор активного таба (обычно Bold).
    pub tab_active_modifier: Modifier,
    pub tab_inactive: Color,

    // Context menu
    pub menu_border: Color,
    pub menu_highlight: Color,
    pub menu_item: Color,

    // Semantic
    pub error: Color,
    /// Модификатор ошибки (обычно Underlined).
    pub error_modifier: Modifier,
}

impl Theme {
    // ------------------------------------------------------------------
    // Встроенные темы
    // ------------------------------------------------------------------

    /// `edge` — Tokyo Night Storm (по умолчанию).
    pub fn edge() -> Self {
        Self {
            name: ThemeName::Edge,

            roster_border: rgb(0x56, 0x5f, 0x89),
            roster_title: rgb(0x7a, 0xa2, 0xf7),
            roster_item: rgb(0xa9, 0xb1, 0xd6),
            roster_highlight: rgb(0x7a, 0xa2, 0xf7),
            roster_group_header: rgb(0x73, 0x7c, 0x9f),

            chat_border: rgb(0x56, 0x5f, 0x89),
            chat_title: rgb(0x7a, 0xa2, 0xf7),
            chat_self: rgb(0xa9, 0xb1, 0xd6),
            chat_other: rgb(0xc0, 0xca, 0xf5),
            chat_timestamp: rgb(0x56, 0x5f, 0x89),
            chat_url: rgb(0x73, 0xda, 0xca),
            chat_url_modifier: Modifier::UNDERLINED,

            input_border: rgb(0x56, 0x5f, 0x89),
            input_title: rgb(0x7a, 0xa2, 0xf7),
            input_text: rgb(0xa9, 0xb1, 0xd6),

            status_fg: rgb(0xa9, 0xb1, 0xd6),
            status_connected: rgb(0x9e, 0xce, 0x6a),
            status_disconnected: rgb(0xf7, 0x76, 0x8e),

            tab_active: rgb(0x7a, 0xa2, 0xf7),
            tab_active_modifier: Modifier::BOLD,
            tab_inactive: rgb(0x56, 0x5f, 0x89),

            menu_border: rgb(0x56, 0x5f, 0x89),
            menu_highlight: rgb(0x7a, 0xa2, 0xf7),
            menu_item: rgb(0xa9, 0xb1, 0xd6),

            error: rgb(0xf7, 0x76, 0x8e),
            error_modifier: Modifier::UNDERLINED,

            // 8 различимых цветов для участников беседы на тёмном фоне.
            chat_palette: vec![
                rgb(0xf7, 0x76, 0x8e), // red
                rgb(0x9e, 0xce, 0x6a), // green
                rgb(0xe0, 0xaf, 0x68), // orange
                rgb(0x7a, 0xa2, 0xf7), // blue
                rgb(0xbb, 0x9a, 0xf7), // purple
                rgb(0x7d, 0xce, 0x94), // mint
                rgb(0x7d, 0xcf, 0xff), // cyan
                rgb(0xff, 0x9e, 0x64), // bright orange
            ],
        }
    }

    /// `dark` — generic 16-colour-safe.
    pub fn dark() -> Self {
        Self {
            name: ThemeName::Dark,

            roster_border: Color::DarkGray,
            roster_title: Color::Cyan,
            roster_item: Color::White,
            roster_highlight: Color::Cyan,
            roster_group_header: Color::DarkGray,

            chat_border: Color::DarkGray,
            chat_title: Color::Cyan,
            chat_self: Color::White,
            chat_other: Color::Gray,
            chat_timestamp: Color::DarkGray,
            chat_url: Color::Cyan,
            chat_url_modifier: Modifier::UNDERLINED,

            input_border: Color::DarkGray,
            input_title: Color::Cyan,
            input_text: Color::White,

            status_fg: Color::White,
            status_connected: Color::Green,
            status_disconnected: Color::Red,

            tab_active: Color::Cyan,
            tab_active_modifier: Modifier::BOLD,
            tab_inactive: Color::DarkGray,

            menu_border: Color::DarkGray,
            menu_highlight: Color::Cyan,
            menu_item: Color::White,

            error: Color::Red,
            error_modifier: Modifier::UNDERLINED,

            // 8 ANSI-цветов, различимых на тёмном фоне 16-цветного терминала.
            chat_palette: vec![
                Color::Red,
                Color::Green,
                Color::Yellow,
                Color::Blue,
                Color::Magenta,
                Color::Cyan,
                Color::White,
                Color::DarkGray,
            ],
        }
    }

    /// `light` — для терминалов со светлым фоном.
    pub fn light() -> Self {
        Self {
            name: ThemeName::Light,

            roster_border: Color::Gray,
            roster_title: Color::Blue,
            roster_item: Color::Black,
            roster_highlight: Color::Blue,
            roster_group_header: Color::Gray,

            chat_border: Color::Gray,
            chat_title: Color::Blue,
            chat_self: Color::Black,
            chat_other: Color::DarkGray,
            chat_timestamp: Color::Gray,
            chat_url: Color::Cyan,
            chat_url_modifier: Modifier::UNDERLINED,

            input_border: Color::Gray,
            input_title: Color::Blue,
            input_text: Color::Black,

            status_fg: Color::Black,
            status_connected: Color::Green,
            status_disconnected: Color::Red,

            tab_active: Color::Blue,
            tab_active_modifier: Modifier::BOLD,
            tab_inactive: Color::Gray,

            menu_border: Color::Gray,
            menu_highlight: Color::Blue,
            menu_item: Color::Black,

            error: Color::Red,
            error_modifier: Modifier::UNDERLINED,

            // 8 ANSI-цветов, различимых на светлом фоне 16-цветного терминала.
            chat_palette: vec![
                Color::Red,
                Color::Green,
                Color::Blue,
                Color::Magenta,
                Color::Cyan,
                Color::DarkGray,
                Color::Gray,
                Color::Black,
            ],
        }
    }

    // ------------------------------------------------------------------
    // Хелперы стилей
    // ------------------------------------------------------------------

    /// Style для URL-ссылок.
    pub fn url_style(&self) -> Style {
        Style::default()
            .fg(self.chat_url)
            .add_modifier(self.chat_url_modifier)
    }

    /// Style для сообщений об ошибках.
    pub fn error_style(&self) -> Style {
        Style::default()
            .fg(self.error)
            .add_modifier(self.error_modifier)
    }

    /// Style для неактивной вкладки таб-бара.
    pub fn tab_style(&self) -> Style {
        Style::default().fg(self.tab_inactive)
    }

    /// Style для активного таба.
    pub fn tab_active_style(&self) -> Style {
        Style::default()
            .fg(self.tab_active)
            .add_modifier(self.tab_active_modifier)
    }

    /// Style для строки чата, совпадающей с поиском (Ctrl+F).
    /// Использует REVERSED на цвете `chat_other` — заметно, не затирает
    /// внутренние стили (URL, ники) полностью.
    pub fn chat_search_highlight(&self) -> Style {
        Style::default()
            .fg(self.chat_other)
            .add_modifier(Modifier::REVERSED)
    }

    /// Цвет тела сообщения для отправителя `sender`.
    ///
    /// * `"me"` → [`Self::chat_self`]
    /// * всё остальное → детерминированный выбор из [`Self::chat_palette`]
    ///   по хэшу ника/JID
    pub fn sender_color(&self, sender: &str) -> Color {
        if sender == "me" {
            return self.chat_self;
        }
        if self.chat_palette.is_empty() {
            return self.chat_other;
        }
        // djb2 — простой, детерминированный, без импортов
        let hash = {
            let mut h: u64 = 5381;
            for &b in sender.as_bytes() {
                h = h.wrapping_mul(33).wrapping_add(b as u64);
            }
            h
        };
        let idx = (hash as usize) % self.chat_palette.len();
        self.chat_palette[idx]
    }

    /// Создать тему по имени. Регистр не важен.
    pub fn from_name(name: &str) -> Option<Self> {
        name.parse::<ThemeName>().ok().map(|n| match n {
            ThemeName::Edge => Self::edge(),
            ThemeName::Dark => Self::dark(),
            ThemeName::Light => Self::light(),
        })
    }
}

fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color::Rgb(r, g, b)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_theme_name_roundtrip() {
        use std::str::FromStr;
        for name in ThemeName::all() {
            let parsed = ThemeName::from_str(name.as_str()).unwrap();
            assert_eq!(parsed, *name);
        }
    }

    #[test]
    fn test_theme_name_case_insensitive() {
        use std::str::FromStr;
        assert_eq!(ThemeName::from_str("EDGE").ok(), Some(ThemeName::Edge));
        assert_eq!(ThemeName::from_str("Dark").ok(), Some(ThemeName::Dark));
        assert_eq!(ThemeName::from_str("LIGHT").ok(), Some(ThemeName::Light));
    }

    #[test]
    fn test_theme_name_invalid() {
        use std::str::FromStr;
        assert!(ThemeName::from_str("nonexistent").is_err());
        assert!(ThemeName::from_str("").is_err());
    }

    #[test]
    fn test_edge_theme_default() {
        let t = Theme::edge();
        assert_eq!(t.name, ThemeName::Edge);
        // Smoke: все поля заполнены (проверяем несколько)
        assert_ne!(t.roster_border, Color::Reset);
        assert_ne!(t.chat_url, Color::Reset);
        assert_ne!(t.error, Color::Reset);
        assert_eq!(t.chat_url_modifier, Modifier::UNDERLINED);
        assert_eq!(t.error_modifier, Modifier::UNDERLINED);
        assert_eq!(t.tab_active_modifier, Modifier::BOLD);
    }

    #[test]
    fn test_dark_theme() {
        let t = Theme::dark();
        assert_eq!(t.name, ThemeName::Dark);
        assert_eq!(t.roster_border, Color::DarkGray);
    }

    #[test]
    fn test_light_theme() {
        let t = Theme::light();
        assert_eq!(t.name, ThemeName::Light);
        assert_eq!(t.tab_inactive, Color::Gray);
    }

    #[test]
    fn test_url_style() {
        let t = Theme::edge();
        let s = t.url_style();
        assert_eq!(s.fg, Some(t.chat_url));
        assert!(s.add_modifier & t.chat_url_modifier == t.chat_url_modifier);
    }

    #[test]
    fn test_error_style() {
        let t = Theme::edge();
        let s = t.error_style();
        assert_eq!(s.fg, Some(t.error));
    }

    #[test]
    fn test_tab_style() {
        let t = Theme::edge();
        // tab_style для не-активного таба возвращает inactive цвет
        let s = t.tab_style();
        assert_eq!(s.fg, Some(t.tab_inactive));
    }

    #[test]
    fn test_url_style_difference() {
        // Разные темы — разные цвета URL
        let edge = Theme::edge();
        let dark = Theme::dark();
        assert_ne!(edge.chat_url, dark.chat_url);
    }
}
