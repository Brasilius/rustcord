use ratatui::layout::{Constraint, Direction, Layout, Rect};

use crate::app::FocusPane;

/// Responsive bento box rectangles that strictly prioritize keeping the center
/// text chat panel readable as the terminal window shrinks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BentoLayout {
    pub dms: Option<Rect>,
    pub servers: Option<Rect>,
    pub chat: Rect,
    pub members: Option<Rect>,
    pub status_bar: Rect,
}

impl BentoLayout {
    pub fn compute(area: Rect, focus: FocusPane) -> Self {
        let [body, status_bar] = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(5), Constraint::Length(1)])
            .areas(area);

        let w = body.width;

        // Wide terminal: full 3-column bento (Left DMs/Servers | Center Chat | Far-Right Members).
        if w >= 96 {
            let side_w = if w >= 120 { 26 } else { 22 };
            let [left, chat, right] = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([
                    Constraint::Length(side_w),
                    Constraint::Min(44),
                    Constraint::Length(side_w),
                ])
                .areas(body);
            let (dms, servers) = split_left_rail(left);
            return Self {
                dms: Some(dms),
                servers: Some(servers),
                chat,
                members: Some(right),
                status_bar,
            };
        }

        // Compact terminal (66..96): keep Chat wide (>= 44 cols) by showing only ONE side
        // rail at a time (Left rail by default; swap to Right Members when focused).
        if w >= 66 {
            let side_w = 20;
            if focus == FocusPane::Members {
                let [chat, right] = Layout::default()
                    .direction(Direction::Horizontal)
                    .constraints([Constraint::Min(44), Constraint::Length(side_w)])
                    .areas(body);
                return Self {
                    dms: None,
                    servers: None,
                    chat,
                    members: Some(right),
                    status_bar,
                };
            } else {
                let [left, chat] = Layout::default()
                    .direction(Direction::Horizontal)
                    .constraints([Constraint::Length(side_w), Constraint::Min(44)])
                    .areas(body);
                let (dms, servers) = split_left_rail(left);
                return Self {
                    dms: Some(dms),
                    servers: Some(servers),
                    chat,
                    members: None,
                    status_bar,
                };
            }
        }

        // Narrow terminal (44..66): Chat dominates by default; if user Tabs to a side
        // box, give it a compact 18-col drawer while preserving Chat alongside it.
        if w >= 44 {
            match focus {
                FocusPane::Chat => Self {
                    dms: None,
                    servers: None,
                    chat: body,
                    members: None,
                    status_bar,
                },
                FocusPane::Dms | FocusPane::Servers => {
                    let [left, chat] = Layout::default()
                        .direction(Direction::Horizontal)
                        .constraints([Constraint::Length(18), Constraint::Min(26)])
                        .areas(body);
                    let (dms, servers) = split_left_rail(left);
                    Self {
                        dms: Some(dms),
                        servers: Some(servers),
                        chat,
                        members: None,
                        status_bar,
                    }
                }
                FocusPane::Members => {
                    let [chat, right] = Layout::default()
                        .direction(Direction::Horizontal)
                        .constraints([Constraint::Min(26), Constraint::Length(18)])
                        .areas(body);
                    Self {
                        dms: None,
                        servers: None,
                        chat,
                        members: Some(right),
                        status_bar,
                    }
                }
            }
        } else {
            // Ultra-narrow (< 44 cols): preserve full width for Chat unconditionally!
            Self {
                dms: None,
                servers: None,
                chat: body,
                members: None,
                status_bar,
            }
        }
    }
}

fn split_left_rail(left: Rect) -> (Rect, Rect) {
    let [dms, servers] = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Percentage(42), Constraint::Percentage(58)])
        .areas(left);
    (dms, servers)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_layout_shows_all_four_bento_boxes() {
        let layout = BentoLayout::compute(Rect::new(0, 0, 120, 40), FocusPane::Chat);
        assert!(layout.dms.is_some());
        assert!(layout.servers.is_some());
        assert!(layout.members.is_some());
        assert!(layout.chat.width >= 60);
        // DMs top-left, Servers bottom-left
        let dms = layout.dms.unwrap();
        let servers = layout.servers.unwrap();
        assert_eq!(dms.x, 0);
        assert_eq!(servers.x, 0);
        assert!(dms.y < servers.y);
        // Chat in middle, Members on far right
        let members = layout.members.unwrap();
        assert!(dms.x < layout.chat.x);
        assert!(layout.chat.x < members.x);
    }

    #[test]
    fn shrinking_window_preserves_chat_width() {
        let compact = BentoLayout::compute(Rect::new(0, 0, 80, 24), FocusPane::Chat);
        assert!(compact.chat.width >= 55);
        assert!(compact.members.is_none());

        let narrow = BentoLayout::compute(Rect::new(0, 0, 56, 20), FocusPane::Chat);
        assert_eq!(narrow.chat.width, 56);
        assert!(narrow.dms.is_none());
        assert!(narrow.members.is_none());

        let tiny = BentoLayout::compute(Rect::new(0, 0, 36, 16), FocusPane::Members);
        assert_eq!(tiny.chat.width, 36);
    }
}
