use ratatui::style::{Color, Modifier, Style};

/// 24-bit TrueColor palette tuned for Kitty and Ghostty dark themes.
pub struct Theme;

impl Theme {
    pub const BG: Color = Color::Rgb(24, 25, 30);
    pub const PANEL_BG: Color = Color::Rgb(30, 32, 39);
    pub const MODAL_BG: Color = Color::Rgb(35, 38, 47);

    pub const BORDER_IDLE: Color = Color::Rgb(62, 67, 82);
    pub const BORDER_ACTIVE: Color = Color::Rgb(114, 137, 218); // Discord blurple
    pub const BORDER_VOICE: Color = Color::Rgb(59, 165, 93); // Voice green

    pub const TEXT: Color = Color::Rgb(228, 231, 238);
    pub const TEXT_MUTED: Color = Color::Rgb(142, 149, 168);
    pub const TEXT_DIM: Color = Color::Rgb(102, 108, 126);

    pub const ACCENT: Color = Color::Rgb(114, 137, 218);
    pub const ONLINE: Color = Color::Rgb(59, 165, 93);
    pub const IDLE: Color = Color::Rgb(250, 166, 26);
    pub const DND: Color = Color::Rgb(237, 66, 69);
    pub const SPEAKING: Color = Color::Rgb(67, 217, 123);

    pub const SELECTED_BG: Color = Color::Rgb(54, 60, 82);
    pub const SELECTED_ACTIVE_BG: Color = Color::Rgb(71, 82, 132);

    pub fn border_style(focused: bool) -> Style {
        if focused {
            Style::default()
                .fg(Self::BORDER_ACTIVE)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Self::BORDER_IDLE)
        }
    }

    pub fn title_style(focused: bool) -> Style {
        if focused {
            Style::default()
                .fg(Self::TEXT)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Self::TEXT_MUTED)
        }
    }

    pub fn list_highlight(focused: bool) -> Style {
        Style::default()
            .bg(if focused {
                Self::SELECTED_ACTIVE_BG
            } else {
                Self::SELECTED_BG
            })
            .fg(Self::TEXT)
            .add_modifier(Modifier::BOLD)
    }
}
