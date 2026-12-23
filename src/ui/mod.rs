pub mod layout;
pub mod theme;

use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap,
};

use crate::app::{App, AudioMenuRow, FocusPane, MembersView, Screen, ServerRow};
use crate::model::{AuthState, ChannelKind, OnlineStatus, VoiceConnectionState};
use crate::terminal::MediaGraphicsPlacement;
use crate::ui::layout::BentoLayout;
use crate::ui::theme::Theme;

/// Optional Kitty Graphics Protocol targets emitted by `draw` (either Login QR
/// or one or more simultaneously visible inline Chat images/GIFs).
#[derive(Debug, Clone)]
pub struct DrawOutput {
    pub qr: Option<(String, Vec<u8>, Rect)>,
    pub media: Vec<MediaGraphicsPlacement>,
    pub visible_chat_rows: usize,
}

impl Default for DrawOutput {
    fn default() -> Self {
        Self {
            qr: None,
            media: Vec::new(),
            visible_chat_rows: 16,
        }
    }
}

pub fn draw(frame: &mut Frame, app: &App) -> DrawOutput {
    let area = frame.area();
    frame.render_widget(
        Block::default().style(Style::default().bg(Theme::BG)),
        area,
    );

    match app.screen {
        Screen::Login => DrawOutput {
            qr: draw_login(frame, app, area),
            media: Vec::new(),
            visible_chat_rows: app.visible_chat_rows,
        },
        Screen::Main => {
            let mut out = draw_main_bento(frame, app, area);
            if app.has_modal_open() {
                out.media.clear();
            }
            if app.search_popup.open {
                draw_search_popup(frame, app, area);
            } else if app.audio_levels_menu.open {
                draw_audio_levels_submenu(frame, app, area);
            } else if app.audio_menu.open {
                draw_audio_submenu(frame, app, area);
            } else if app.media_zoomed {
                out.media.clear();
                if let Some(zoom_placement) = draw_media_lightbox(frame, app, area) {
                    out.media.push(zoom_placement);
                }
            }
            out
        }
    }
}

fn draw_login(frame: &mut Frame, app: &App, area: Rect) -> Option<(String, Vec<u8>, Rect)> {
    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(14),
            Constraint::Length(4),
            Constraint::Length(1),
        ])
        .split(area);

    let header = Paragraph::new(vec![Line::from(vec![
        Span::styled(
            " RUSTCORD ",
            Style::default()
                .bg(Theme::ACCENT)
                .fg(Color::Black)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("  "),
        Span::styled(
            format!(
                "Discord TUI · {} ({})",
                app.caps.terminal_label,
                if app.use_kitty_qr {
                    "Kitty Graphics QR"
                } else {
                    "Unicode QR"
                }
            ),
            Style::default().fg(Theme::TEXT_MUTED),
        ),
    ])])
    .alignment(Alignment::Center)
    .block(
        Block::default()
            .borders(Borders::BOTTOM)
            .border_style(Style::default().fg(Theme::BORDER_IDLE)),
    );
    frame.render_widget(header, outer[0]);

    let card_w = area.width.saturating_sub(4).min(56);
    let card_h = outer[1].height.min(26);
    let card = centered_rect_exact(outer[1], card_w, card_h);

    let qr_block = Block::default()
        .title(" Sign in with Discord Mobile QR ")
        .title_alignment(Alignment::Center)
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(Theme::BORDER_ACTIVE))
        .style(Style::default().bg(Theme::PANEL_BG));
    let inner = qr_block.inner(card);
    frame.render_widget(qr_block, card);

    let mut gpu_target = None;

    match (&app.auth_state, &app.qr_graphic) {
        (AuthState::AwaitingScan { fingerprint, .. }, Some(qr)) => {
            if app.use_kitty_qr && inner.width >= 16 && inner.height >= 8 {
                let rows = inner.height.saturating_sub(2).min(20);
                let cols = (rows * 2).min(inner.width.saturating_sub(2));
                let qr_rect = centered_rect_exact(inner, cols, rows);
                gpu_target = Some((fingerprint.clone(), qr.png_bytes.clone(), qr_rect));
            } else {
                let lines: Vec<Line> = qr
                    .render_unicode_half_blocks()
                    .into_iter()
                    .map(|l| {
                        Line::from(Span::styled(
                            l,
                            Style::default().fg(Color::Black).bg(Color::White),
                        ))
                    })
                    .collect();
                let qr_widget = Paragraph::new(lines).alignment(Alignment::Center);
                frame.render_widget(qr_widget, inner);
            }
        }
        (AuthState::Scanned { username }, _) => {
            let msg = Paragraph::new(vec![
                Line::raw(""),
                Line::styled(
                    "✓ QR Code Scanned!",
                    Style::default()
                        .fg(Theme::ONLINE)
                        .add_modifier(Modifier::BOLD),
                ),
                Line::raw(""),
                Line::styled(
                    format!("Account: {username}"),
                    Style::default().fg(Theme::TEXT),
                ),
                Line::raw(""),
                Line::styled(
                    "Tap 'Yes, log me in' on your phone.",
                    Style::default().fg(Theme::TEXT_MUTED),
                ),
            ])
            .alignment(Alignment::Center);
            frame.render_widget(msg, inner);
        }
        (AuthState::AwaitingCaptcha { url, service }, _) => {
            let msg = Paragraph::new(vec![
                Line::raw(""),
                Line::styled(
                    format!("Browser Verification Required ({service})"),
                    Style::default()
                        .fg(Theme::IDLE)
                        .add_modifier(Modifier::BOLD),
                ),
                Line::raw(""),
                Line::styled(
                    "Discord asked for human verification to complete sign-in.",
                    Style::default().fg(Theme::TEXT),
                ),
                Line::styled(
                    "Complete the challenge in your browser, then return here.",
                    Style::default().fg(Theme::TEXT_MUTED),
                ),
                Line::raw(""),
                Line::styled(
                    url.as_str(),
                    Style::default()
                        .fg(Theme::ACCENT)
                        .add_modifier(Modifier::UNDERLINED),
                ),
                Line::raw(""),
                Line::styled(
                    "Press [b] to reopen browser or [r] for a fresh QR code.",
                    Style::default().fg(Theme::TEXT_DIM),
                ),
            ])
            .wrap(Wrap { trim: false })
            .alignment(Alignment::Center);
            frame.render_widget(msg, inner);
        }
        (AuthState::ExchangingTicket, _) => {
            let msg = Paragraph::new(vec![
                Line::raw(""),
                Line::styled(
                    "Exchanging Remote Auth ticket...",
                    Style::default()
                        .fg(Theme::ACCENT)
                        .add_modifier(Modifier::BOLD),
                ),
            ])
            .alignment(Alignment::Center);
            frame.render_widget(msg, inner);
        }
        (AuthState::Error(err), _) => {
            let msg = Paragraph::new(vec![
                Line::raw(""),
                Line::styled(
                    "QR Login Error",
                    Style::default()
                        .fg(Theme::DND)
                        .add_modifier(Modifier::BOLD),
                ),
                Line::raw(""),
                Line::styled(err.as_str(), Style::default().fg(Theme::TEXT)),
                Line::raw(""),
                Line::styled(
                    "Press [r] to retry or [d] for Demo Mode.",
                    Style::default().fg(Theme::TEXT_MUTED),
                ),
            ])
            .wrap(Wrap { trim: true })
            .alignment(Alignment::Center);
            frame.render_widget(msg, inner);
        }
        _ => {
            let msg = Paragraph::new(vec![
                Line::raw(""),
                Line::styled(
                    "Generating 2048-bit RSA keypair & connecting...",
                    Style::default().fg(Theme::TEXT_MUTED),
                ),
                Line::raw(""),
                Line::styled(
                    "Open Discord Mobile → Settings → Scan QR Code",
                    Style::default().fg(Theme::TEXT_DIM),
                ),
            ])
            .alignment(Alignment::Center);
            frame.render_widget(msg, inner);
        }
    }

    let mut action_spans = vec![
        Span::styled(
            "[r]",
            Style::default()
                .fg(Theme::ACCENT)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" Refresh QR   ", Style::default().fg(Theme::TEXT_DIM)),
    ];
    if matches!(app.auth_state, AuthState::AwaitingCaptcha { .. }) {
        action_spans.push(Span::styled(
            "[b]",
            Style::default()
                .fg(Theme::IDLE)
                .add_modifier(Modifier::BOLD),
        ));
        action_spans.push(Span::styled(
            " Open Browser   ",
            Style::default().fg(Theme::TEXT_DIM),
        ));
    } else {
        action_spans.push(Span::styled(
            "[g]",
            Style::default()
                .fg(Theme::ACCENT)
                .add_modifier(Modifier::BOLD),
        ));
        action_spans.push(Span::styled(
            " Toggle Kitty/Unicode QR   ",
            Style::default().fg(Theme::TEXT_DIM),
        ));
    }
    action_spans.extend([
        Span::styled(
            "[d]",
            Style::default()
                .fg(Theme::ONLINE)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" Demo UI   ", Style::default().fg(Theme::TEXT_DIM)),
        Span::styled(
            "[q]",
            Style::default().fg(Theme::DND).add_modifier(Modifier::BOLD),
        ),
        Span::styled(" Quit", Style::default().fg(Theme::TEXT_DIM)),
    ]);

    let instructions = Paragraph::new(vec![
        Line::styled(
            "1. Open Discord on your phone   2. Go to Settings → Scan QR Code   3. Point at QR",
            Style::default().fg(Theme::TEXT_MUTED),
        ),
        Line::from(action_spans),
    ])
    .alignment(Alignment::Center);
    frame.render_widget(instructions, outer[2]);

    draw_status_bar(frame, app, outer[3]);
    gpu_target
}

fn draw_main_bento(frame: &mut Frame, app: &App, area: Rect) -> DrawOutput {
    let layout = BentoLayout::compute(area, app.focus);

    if let Some(dms_rect) = layout.dms {
        draw_dms_box(frame, app, dms_rect);
    }
    if let Some(servers_rect) = layout.servers {
        draw_servers_box(frame, app, servers_rect);
    }
    let (media, visible_chat_rows) = draw_chat_box(frame, app, layout.chat);
    if let Some(members_rect) = layout.members {
        draw_members_box(frame, app, members_rect);
    }
    draw_status_bar(frame, app, layout.status_bar);

    DrawOutput {
        qr: None,
        media,
        visible_chat_rows,
    }
}

fn draw_dms_box(frame: &mut Frame, app: &App, area: Rect) {
    let focused = app.focus == FocusPane::Dms;
    let unread_dms = app.unread_dm_count();
    let title = if unread_dms > 0 {
        format!(" DMs & Groups ({unread_dms} new) ")
    } else {
        " DMs & Groups ".to_string()
    };
    let block = Block::default()
        .title(Span::styled(title, Theme::title_style(focused)))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Theme::border_style(focused))
        .style(Style::default().bg(Theme::PANEL_BG));

    let items: Vec<ListItem> = if app.dms.is_empty() {
        vec![ListItem::new(Span::styled(
            "No DMs yet",
            Style::default().fg(Theme::TEXT_DIM),
        ))]
    } else {
        app.dms
            .iter()
            .map(|dm| {
                let is_active = app.active_chat.as_ref().map(|c| c.channel_id()) == Some(&dm.id);
                let dot_color = status_color(dm.status);
                let prefix = if dm.is_group { "👥 " } else { "@ " };
                let name_style = if dm.unread || is_active {
                    Style::default()
                        .fg(Theme::TEXT)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(Theme::TEXT_MUTED)
                };
                let mut spans = vec![
                    Span::styled(dm.status.indicator(), Style::default().fg(dot_color)),
                    Span::raw(" "),
                    Span::styled(prefix, Style::default().fg(Theme::TEXT_DIM)),
                    Span::styled(dm.name.as_str(), name_style),
                ];
                if dm.mention_count > 0 {
                    spans.push(Span::styled(
                        format!(" @{}", dm.mention_count),
                        Style::default()
                            .fg(Theme::DND)
                            .add_modifier(Modifier::BOLD),
                    ));
                } else if dm.unread {
                    spans.push(Span::styled(
                        " •",
                        Style::default()
                            .fg(Theme::ONLINE)
                            .add_modifier(Modifier::BOLD),
                    ));
                }
                ListItem::new(Line::from(spans))
            })
            .collect()
    };

    let mut state = ListState::default();
    if !app.dms.is_empty() {
        state.select(Some(app.selected_dm.min(app.dms.len() - 1)));
    }

    let list = List::new(items)
        .block(block)
        .highlight_style(Theme::list_highlight(focused));
    frame.render_stateful_widget(list, area, &mut state);
}

fn draw_servers_box(frame: &mut Frame, app: &App, area: Rect) {
    let focused = app.focus == FocusPane::Servers;
    let unread_total = app.unread_guild_channel_count();
    let title = if unread_total > 0 {
        format!(" Servers ({unread_total} new) ")
    } else {
        " Servers ".to_string()
    };
    let block = Block::default()
        .title(Span::styled(title, Theme::title_style(focused)))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Theme::border_style(focused))
        .style(Style::default().bg(Theme::PANEL_BG));

    let rows = app.server_rows();
    let items: Vec<ListItem> = if rows.is_empty() {
        vec![ListItem::new(Span::styled(
            "No servers loaded",
            Style::default().fg(Theme::TEXT_DIM),
        ))]
    } else {
        rows.iter()
            .map(|row| match row {
                ServerRow::GuildHeader { guild_idx } => {
                    let g = &app.guilds[*guild_idx];
                    let chevron = if g.expanded { "▾ " } else { "▸ " };
                    let g_unread = g.channels.iter().filter(|c| c.unread).count();
                    let g_mentions: u32 = g.channels.iter().map(|c| c.mention_count).sum();
                    let mut spans = vec![
                        Span::styled(chevron, Style::default().fg(Theme::ACCENT)),
                        Span::styled(
                            g.name.as_str(),
                            Style::default()
                                .fg(Theme::TEXT)
                                .add_modifier(Modifier::BOLD),
                        ),
                    ];
                    if g_mentions > 0 {
                        spans.push(Span::styled(
                            format!(" @{g_mentions}"),
                            Style::default()
                                .fg(Theme::DND)
                                .add_modifier(Modifier::BOLD),
                        ));
                    } else if g_unread > 0 {
                        spans.push(Span::styled(
                            format!(" •{g_unread}"),
                            Style::default()
                                .fg(Theme::ONLINE)
                                .add_modifier(Modifier::BOLD),
                        ));
                    }
                    ListItem::new(Line::from(spans))
                }
                ServerRow::Channel {
                    guild_idx,
                    channel_idx,
                } => {
                    let ch = &app.guilds[*guild_idx].channels[*channel_idx];
                    match ch.kind {
                        ChannelKind::Text => {
                            let is_active =
                                app.active_chat.as_ref().map(|c| c.channel_id()) == Some(&ch.id);
                            let style = if is_active || ch.unread {
                                Style::default()
                                    .fg(Theme::TEXT)
                                    .add_modifier(Modifier::BOLD)
                            } else {
                                Style::default().fg(Theme::TEXT_MUTED)
                            };
                            let mut spans = vec![
                                Span::raw("  "),
                                Span::styled("# ", Style::default().fg(Theme::TEXT_DIM)),
                                Span::styled(ch.name.as_str(), style),
                            ];
                            if ch.mention_count > 0 {
                                spans.push(Span::styled(
                                    format!(" @{}", ch.mention_count),
                                    Style::default()
                                        .fg(Theme::DND)
                                        .add_modifier(Modifier::BOLD),
                                ));
                            } else if ch.unread {
                                spans.push(Span::styled(
                                    " •",
                                    Style::default()
                                        .fg(Theme::ONLINE)
                                        .add_modifier(Modifier::BOLD),
                                ));
                            }
                            ListItem::new(Line::from(spans))
                        }
                        ChannelKind::Voice => {
                            let joined = app.voice_state.channel_id() == Some(ch.id.as_str());
                            let vc_count = app.vc_count_for_channel(&ch.id);
                            let icon_color = if joined {
                                Theme::ONLINE
                            } else {
                                Theme::TEXT_DIM
                            };
                            let label_style = if joined {
                                Style::default()
                                    .fg(Theme::ONLINE)
                                    .add_modifier(Modifier::BOLD)
                            } else {
                                Style::default().fg(Theme::TEXT_MUTED)
                            };
                            let mut spans = vec![
                                Span::raw("  "),
                                Span::styled("🔊 ", Style::default().fg(icon_color)),
                                Span::styled(ch.name.as_str(), label_style),
                            ];
                            if vc_count > 0 {
                                spans.push(Span::styled(
                                    format!(" ({vc_count})"),
                                    Style::default().fg(Theme::TEXT_DIM),
                                ));
                            }
                            ListItem::new(Line::from(spans))
                        }
                        _ => ListItem::new(Line::raw("")),
                    }
                }
            })
            .collect()
    };

    let mut state = ListState::default();
    if !rows.is_empty() {
        state.select(Some(app.selected_server_row.min(rows.len() - 1)));
    }

    let list = List::new(items)
        .block(block)
        .highlight_style(Theme::list_highlight(focused));
    frame.render_stateful_widget(list, area, &mut state);
}

fn draw_chat_box(frame: &mut Frame, app: &App, area: Rect) -> (Vec<MediaGraphicsPlacement>, usize) {
    let focused = app.focus == FocusPane::Chat;
    let base_title = app
        .active_chat
        .as_ref()
        .map(|c| c.title())
        .unwrap_or_else(|| "Chat".to_string());
    let mode_tag = if focused && app.chat_composing {
        " [COMPOSE]"
    } else {
        ""
    };
    let preview_items = app.preview_media_items();
    let media_tag = if app.media_enabled {
        format!(" [MEDIA:ON ({})]", preview_items.len())
    } else {
        String::new()
    };
    let title = format!(" {base_title}{mode_tag}{media_tag} ");

    let block = Block::default()
        .title(Span::styled(title, Theme::title_style(focused)))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Theme::border_style(focused))
        .style(Style::default().bg(Theme::PANEL_BG));

    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height < 4 {
        return (Vec::new(), 4);
    }

    let mention_suggestions = if focused && app.chat_composing {
        app.mention_suggestions()
    } else {
        Vec::new()
    };
    let hist = app.active_history_state();
    let has_historical_bar = hist.viewing_historical;
    let has_mention_bar = !mention_suggestions.is_empty();
    let has_reply_bar = app.replying_to.is_some();
    let media_height = if !preview_items.is_empty() && !app.media_zoomed && inner.height >= 14 {
        9u16
    } else {
        0u16
    };

    // Dynamically size the composer box (1..=5 visible wrapped text lines) so long
    // drafts wrap cleanly and remain 100% readable past the textbox width!
    let composer_inner_w = inner.width.saturating_sub(2).max(1) as usize;
    let (wrapped_input, cursor_row, cursor_col) =
        wrap_composer_text(&app.input_buffer, app.input_cursor, composer_inner_w);
    let max_input_lines = inner
        .height
        .saturating_sub(media_height + u16::from(has_historical_bar) + u16::from(has_reply_bar) + u16::from(has_mention_bar) + 5)
        .clamp(1, 5) as usize;
    let input_visible_lines = wrapped_input.len().clamp(1, max_input_lines);
    let input_box_height = (input_visible_lines as u16) + 2;

    let [
        messages_area,
        media_area,
        historical_bar_area,
        reply_bar_area,
        mention_bar_area,
        input_area,
    ] = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(1),
            Constraint::Length(media_height),
            Constraint::Length(u16::from(has_historical_bar)),
            Constraint::Length(u16::from(has_reply_bar)),
            Constraint::Length(u16::from(has_mention_bar)),
            Constraint::Length(input_box_height),
        ])
        .areas(inner);

    // 1. Windowed Message Rendering (stays 60fps even with thousands of loaded history messages!)
    let msgs = app.active_messages();
    let visible_h = messages_area.height as usize;
    let me_mention_tag = app
        .current_user
        .as_ref()
        .map(|u| format!("@{}", u.display_name()).to_ascii_lowercase());

    let window_span = (visible_h * 4).max(80);
    let anchor_end = msgs.len().saturating_sub(app.chat_scroll).clamp(0, msgs.len());
    let render_end = (anchor_end + visible_h + 12).min(msgs.len());
    let render_start = render_end.saturating_sub(window_span);
    let bottom_clipped = msgs.len().saturating_sub(render_end);
    let local_scroll_from_bottom = app.chat_scroll.saturating_sub(bottom_clipped);

    let mut lines: Vec<Line> = Vec::new();
    if msgs.is_empty() {
        lines.push(Line::styled(
            "No messages yet. Press Enter to compose.",
            Style::default().fg(Theme::TEXT_DIM),
        ));
    } else {
        // History status header at the very top of loaded messages
        if render_start == 0 {
            let banner = if hist.loading_older {
                "  ↑ Loading older messages..."
            } else if hist.reached_beginning {
                "  ─── Beginning of channel history ───"
            } else {
                "  ↑ Scroll up (↑ / PgUp) to load older history"
            };
            lines.push(Line::styled(
                banner,
                Style::default().fg(if hist.loading_older {
                    Theme::IDLE
                } else {
                    Theme::TEXT_DIM
                }),
            ));
        }

        for (idx, m) in msgs.iter().enumerate().skip(render_start).take(render_end - render_start) {
            let is_selected = app.selected_chat_msg == Some(idx);
            let is_hl = is_selected || app.highlighted_message_id.as_deref() == Some(m.id.as_str());

            if let Some(reply) = &m.reply_to {
                let max_preview = messages_area.width.saturating_sub(22).max(12) as usize;
                let snippet = if reply.content_preview.chars().count() > max_preview {
                    let mut s: String = reply
                        .content_preview
                        .chars()
                        .take(max_preview.saturating_sub(1))
                        .collect();
                    s.push('…');
                    s
                } else {
                    reply.content_preview.clone()
                };
                lines.push(Line::from(vec![
                    Span::styled("  ╭─ ↩ ", Style::default().fg(Theme::TEXT_DIM)),
                    Span::styled(
                        format!("@{}: ", reply.author_name),
                        Style::default()
                            .fg(Theme::ACCENT)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        snippet,
                        Style::default()
                            .fg(Theme::TEXT_MUTED)
                            .add_modifier(Modifier::ITALIC),
                    ),
                ]));
            }

            let mentions_me = me_mention_tag
                .as_deref()
                .is_some_and(|tag| m.content.to_ascii_lowercase().contains(tag));

            let content_style = if is_hl {
                Style::default()
                    .bg(Theme::SELECTED_ACTIVE_BG)
                    .fg(Theme::TEXT)
                    .add_modifier(Modifier::BOLD)
            } else if mentions_me {
                Style::default()
                    .bg(Color::Rgb(62, 54, 34))
                    .fg(Theme::TEXT)
            } else {
                Style::default().fg(Theme::TEXT)
            };

            let prefix_marker = if is_selected { "▸ " } else { "" };
            let mut content_lines = m.content.split('\n');
            let first_line = content_lines.next().unwrap_or("");

            let mut spans = vec![
                Span::styled(prefix_marker, Style::default().fg(Theme::ONLINE)),
                Span::styled(
                    format!("{} ", m.timestamp),
                    Style::default().fg(Theme::TEXT_DIM),
                ),
                Span::styled(
                    format!("{}: ", m.author_name),
                    Style::default()
                        .fg(Theme::ACCENT)
                        .add_modifier(Modifier::BOLD),
                ),
            ];
            spans.extend(style_content_with_mentions(first_line, content_style));

            let extra_lines: Vec<&str> = content_lines.collect();
            if extra_lines.is_empty() {
                if !m.media.is_empty() {
                    let tag = if app.media_enabled {
                        format!(
                            " [{}]",
                            m.media
                                .iter()
                                .map(|a| a.filename.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        )
                    } else {
                        format!(" [{} media hidden · Shift+P]", m.media.len())
                    };
                    spans.push(Span::styled(tag, Style::default().fg(Theme::IDLE)));
                }
                if m.edited {
                    spans.push(Span::styled(" (edited)", Style::default().fg(Theme::TEXT_DIM)));
                }
                lines.push(Line::from(spans));
            } else {
                lines.push(Line::from(spans));
                let last_extra = extra_lines.len() - 1;
                for (ei, extra) in extra_lines.into_iter().enumerate() {
                    let mut cont_spans = vec![Span::raw("  ")];
                    cont_spans.extend(style_content_with_mentions(extra, content_style));
                    if ei == last_extra {
                        if !m.media.is_empty() {
                            let tag = if app.media_enabled {
                                format!(
                                    " [{}]",
                                    m.media
                                        .iter()
                                        .map(|a| a.filename.as_str())
                                        .collect::<Vec<_>>()
                                        .join(", ")
                                )
                            } else {
                                format!(" [{} media hidden · Shift+P]", m.media.len())
                            };
                            cont_spans.push(Span::styled(tag, Style::default().fg(Theme::IDLE)));
                        }
                        if m.edited {
                            cont_spans.push(Span::styled(
                                " (edited)",
                                Style::default().fg(Theme::TEXT_DIM),
                            ));
                        }
                    }
                    lines.push(Line::from(cont_spans));
                }
            }
        }

        if hist.loading_newer && render_end == msgs.len() {
            lines.push(Line::styled(
                "  ↓ Loading newer messages...",
                Style::default().fg(Theme::IDLE),
            ));
        }
    }

    // Wrap styled lines explicitly to `messages_area.width` so row count is 100% exact
    // and the newest message ALWAYS levels cleanly above the composer with zero clipping!
    let wrapped = wrap_lines_exact(lines, messages_area.width.max(1) as usize);
    let total_rows = wrapped.len();
    let end_row = total_rows.saturating_sub(local_scroll_from_bottom);
    let start_row = end_row.saturating_sub(visible_h);
    let visible_slice: Vec<Line> = wrapped[start_row..end_row].to_vec();
    let messages_widget = Paragraph::new(visible_slice);
    frame.render_widget(messages_widget, messages_area);

    // 2. Multi-image Inline Media Strip (shows ALL visible images/GIFs side-by-side + cycling!)
    let mut gpu_placements = Vec::new();
    if media_height > 0 && !preview_items.is_empty() {
        let total_vis = preview_items.len();
        let active_idx = app.selected_media_idx.min(total_vis - 1);
        let max_tiles = (media_area.width / 20).clamp(1, 4) as usize;
        let tile_count = total_vis.min(max_tiles);

        // Compute sliding window that always keeps `active_idx` visible in the strip.
        let window_start = if total_vis <= tile_count {
            0
        } else if active_idx + tile_count <= total_vis {
            active_idx
        } else {
            total_vis - tile_count
        };
        let shown = &preview_items[window_start..window_start + tile_count];

        let strip_title = format!(
            " Visible Media ({}/{total_vis}) · Shift+Z: Zoom · [/]: Cycle · Shift+P: Hide ",
            active_idx + 1
        );
        let strip_block = Block::default()
            .title(Span::styled(strip_title, Style::default().fg(Theme::IDLE)))
            .borders(Borders::TOP)
            .border_style(Style::default().fg(Theme::BORDER_IDLE));
        let strip_inner = strip_block.inner(media_area);
        frame.render_widget(strip_block, media_area);

        let constraints: Vec<Constraint> = (0..tile_count)
            .map(|_| Constraint::Ratio(1, tile_count as u32))
            .collect();
        let tile_rects = Layout::default()
            .direction(Direction::Horizontal)
            .constraints(constraints)
            .split(strip_inner);

        for (offset, (author, att, decoded)) in shown.iter().enumerate() {
            let item_idx = window_start + offset;
            let is_focused_tile = item_idx == active_idx;
            let tile_area = tile_rects[offset];
            if tile_area.width < 6 || tile_area.height < 3 {
                continue;
            }

            let kind = if att.is_gif { "GIF" } else { "IMG" };
            let tile_block = Block::default()
                .title(Span::styled(
                    format!(" {kind}: {} ({author}) ", att.filename),
                    Style::default().fg(if is_focused_tile {
                        Theme::ONLINE
                    } else {
                        Theme::TEXT_MUTED
                    }),
                ))
                .borders(Borders::ALL)
                .border_style(Style::default().fg(if is_focused_tile {
                    Theme::BORDER_ACTIVE
                } else {
                    Theme::BORDER_IDLE
                }));
            let t_inner = tile_block.inner(tile_area);
            frame.render_widget(tile_block, tile_area);

            if let Some(decoded) = decoded {
                let f_idx = app.media_frame_idx % decoded.frames.len().max(1);
                let frame_data = &decoded.frames[f_idx];
                if app.caps.supports_kitty_graphics && t_inner.width >= 8 && t_inner.height >= 3 {
                    gpu_placements.push(MediaGraphicsPlacement {
                        cache_key: decoded.url.clone(),
                        frame_idx: f_idx,
                        png_bytes: frame_data.png_bytes.clone(),
                        col: t_inner.x,
                        row: t_inner.y,
                        cols: t_inner.width,
                        rows: t_inner.height,
                    });
                } else {
                    let half_lines: Vec<Line> = frame_data
                        .half_block_rows
                        .iter()
                        .take(t_inner.height as usize)
                        .map(|row| {
                            Line::from(
                                row.iter()
                                    .take(t_inner.width as usize)
                                    .map(|&((tr, tg, tb), (br, bg, bb))| {
                                        Span::styled(
                                            "▀",
                                            Style::default()
                                                .fg(Color::Rgb(tr, tg, tb))
                                                .bg(Color::Rgb(br, bg, bb)),
                                        )
                                    })
                                    .collect::<Vec<_>>(),
                            )
                        })
                        .collect();
                    frame.render_widget(Paragraph::new(half_lines), t_inner);
                }
            } else {
                frame.render_widget(
                    Paragraph::new(Span::styled(
                        "Loading...",
                        Style::default().fg(Theme::TEXT_DIM),
                    )),
                    t_inner,
                );
            }
        }
    }

    // 2.5 Historical time-travel notice banner
    if has_historical_bar {
        let anchor = hist
            .historical_anchor_label
            .as_deref()
            .unwrap_or("past");
        let h_line = Line::from(vec![
            Span::styled(
                format!(" ⏱ Viewing history ({anchor}) "),
                Style::default()
                    .fg(Theme::IDLE)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                "· ↑/↓ browse time · End / Shift+J: Jump to Present",
                Style::default().fg(Theme::TEXT_MUTED),
            ),
        ]);
        frame.render_widget(
            Paragraph::new(h_line).style(Style::default().bg(Color::Rgb(46, 40, 26))),
            historical_bar_area,
        );
    }

    // 3. Reply banner when composing a reply
    if let Some(reply) = &app.replying_to {
        let reply_line = Line::from(vec![
            Span::styled(
                format!(" ↩ Replying to @{}: ", reply.author_name),
                Style::default()
                    .fg(Theme::ONLINE)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                reply.content_preview.as_str(),
                Style::default().fg(Theme::TEXT_MUTED),
            ),
            Span::styled("  (Esc: cancel)", Style::default().fg(Theme::TEXT_DIM)),
        ]);
        frame.render_widget(
            Paragraph::new(reply_line).style(Style::default().bg(Color::Rgb(32, 42, 38))),
            reply_bar_area,
        );
    }

    // 5. Live `@` Mention Tab-Autocomplete strip
    if has_mention_bar {
        let active_tab_idx = app.mention_tab.as_ref().map_or(0, |s| s.idx);
        let mut spans = vec![Span::styled(
            " Tab → ",
            Style::default()
                .fg(Theme::ACCENT)
                .add_modifier(Modifier::BOLD),
        )];
        for (idx, u) in mention_suggestions.iter().take(5).enumerate() {
            let selected = idx == active_tab_idx;
            let style = if selected {
                Style::default()
                    .bg(Theme::SELECTED_ACTIVE_BG)
                    .fg(Theme::TEXT)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Theme::TEXT_MUTED)
            };
            let label = if u.display_name.eq_ignore_ascii_case(&u.username) {
                format!(" @{} ", u.username)
            } else {
                format!(" @{} ({}) ", u.username, u.display_name)
            };
            spans.push(Span::styled(label, style));
            spans.push(Span::raw(" "));
        }
        frame.render_widget(
            Paragraph::new(Line::from(spans)).style(Style::default().bg(Color::Rgb(28, 31, 44))),
            mention_bar_area,
        );
    }

    // 6. Auto-wrapping & vertically scrolling Input Composer bar
    let placeholder = if focused && app.chat_composing {
        "Type message (@user + Tab to mention, Enter to send, Esc to browse)...".to_string()
    } else {
        match &app.active_chat {
            Some(c) => format!("Enter: compose · ↑↓+r: reply in {}...", c.title()),
            None => "Select a DM or channel...".to_string(),
        }
    };
    let char_count = app.input_buffer.chars().count();
    let mut input_block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(if focused && app.chat_composing {
            Style::default().fg(Theme::ONLINE)
        } else if focused {
            Style::default().fg(Theme::ACCENT)
        } else {
            Style::default().fg(Theme::BORDER_IDLE)
        });
    if char_count > 40 {
        let count_color = if char_count > 2000 {
            Theme::DND
        } else {
            Theme::TEXT_DIM
        };
        input_block = input_block.title_bottom(
            Line::styled(format!(" {char_count}/2000 "), Style::default().fg(count_color))
                .alignment(Alignment::Right),
        );
    }

    let (input_lines, visible_cursor_y): (Vec<Line>, u16) = if app.input_buffer.is_empty() {
        (
            vec![Line::styled(placeholder, Style::default().fg(Theme::TEXT_DIM))],
            0,
        )
    } else {
        let vis_rows = input_area.height.saturating_sub(2).max(1) as usize;
        let scroll_top = if cursor_row >= vis_rows {
            cursor_row + 1 - vis_rows
        } else {
            0
        };
        let end = (scroll_top + vis_rows).min(wrapped_input.len());
        let lines = wrapped_input[scroll_top..end]
            .iter()
            .map(|row| Line::styled(row.as_str(), Style::default().fg(Theme::TEXT)))
            .collect();
        (lines, cursor_row.saturating_sub(scroll_top) as u16)
    };

    let input_widget = Paragraph::new(input_lines).block(input_block);
    frame.render_widget(input_widget, input_area);

    if focused && app.chat_composing && !app.has_modal_open() && !app.media_zoomed {
        let cursor_x = (input_area.x + 1 + cursor_col as u16)
            .min(input_area.x + input_area.width.saturating_sub(2));
        let cursor_y = (input_area.y + 1 + visible_cursor_y)
            .min(input_area.y + input_area.height.saturating_sub(2));
        frame.set_cursor_position((cursor_x, cursor_y));
    }

    (gpu_placements, visible_h.max(4))
}

/// Highlights `@mention` tokens cleanly inside rendered chat messages.
fn style_content_with_mentions<'a>(content: &'a str, base: Style) -> Vec<Span<'a>> {
    let mut spans = Vec::new();
    let mut last = 0;
    let bytes = content.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'@'
            && (i == 0 || bytes[i - 1].is_ascii_whitespace() || matches!(bytes[i - 1], b'(' | b'['))
        {
            let mut end = i + 1;
            while end < bytes.len()
                && !bytes[end].is_ascii_whitespace()
                && !matches!(bytes[end], b',' | b'.' | b'!' | b'?' | b':' | b';' | b')' | b']')
            {
                end += 1;
            }
            if end > i + 1 {
                if i > last {
                    spans.push(Span::styled(&content[last..i], base));
                }
                spans.push(Span::styled(
                    &content[i..end],
                    Style::default()
                        .fg(Theme::ACCENT)
                        .bg(Color::Rgb(42, 48, 74))
                        .add_modifier(Modifier::BOLD),
                ));
                last = end;
                i = end;
                continue;
            }
        }
        i += 1;
    }
    if last < content.len() {
        spans.push(Span::styled(&content[last..], base));
    }
    if spans.is_empty() {
        spans.push(Span::styled(content, base));
    }
    spans
}

fn draw_members_audio_footer(frame: &mut Frame, app: &App, area: Rect) {
    let lines = match &app.voice_state {
        VoiceConnectionState::Disconnected => vec![
            Line::styled("🔇 Audio: Not in VC", Style::default().fg(Theme::TEXT_DIM)),
            Line::styled(
                format!("In:{}% Out:{}% (S+O)", app.input_volume_pct, app.output_volume_pct),
                Style::default().fg(Theme::TEXT_DIM),
            ),
        ],
        VoiceConnectionState::Connecting { channel_name, .. } => vec![
            Line::styled(
                format!("🔊 Joining {channel_name}..."),
                Style::default().fg(Theme::IDLE),
            ),
            Line::styled(
                format!("In:{}% Out:{}% (S+O)", app.input_volume_pct, app.output_volume_pct),
                Style::default().fg(Theme::TEXT_DIM),
            ),
        ],
        VoiceConnectionState::Connected {
            channel_name,
            muted,
            deafened,
            ..
        } => {
            let tx_meter = render_level_bar(app.local_audio_level, 5);
            let rx_meter = render_level_bar(app.remote_audio_level, 5);
            let (tx_tag, tx_color) = if *muted || app.input_volume_pct == 0 {
                ("MUTE", Theme::DND)
            } else if app.local_speaking || app.local_audio_level > 0.08 {
                ("LIVE", Theme::SPEAKING)
            } else {
                ("OK", Theme::ONLINE)
            };

            let me_id = app.current_user.as_ref().map(|u| u.id.as_str());
            let active_speaker = app
                .active_vc_participants()
                .iter()
                .find(|p| p.speaking && Some(p.user_id.as_str()) != me_id)
                .map(|p| p.display_name.as_str());

            let (rx_tag, rx_color) = if *deafened || app.output_volume_pct == 0 {
                ("DEAF".to_string(), Theme::DND)
            } else if let Some(name) = active_speaker {
                (name.to_string(), Theme::SPEAKING)
            } else if app.remote_audio_level > 0.05 {
                ("ACT".to_string(), Theme::SPEAKING)
            } else {
                ("OK".to_string(), Theme::ONLINE)
            };

            let mute_str = if *muted { "Muted" } else { "Mic" };
            let deaf_str = if *deafened { "Deaf" } else { "Spk" };

            vec![
                Line::styled(
                    format!("● {channel_name}"),
                    Style::default()
                        .fg(Theme::ONLINE)
                        .add_modifier(Modifier::BOLD),
                ),
                Line::from(vec![
                    Span::styled("TX ", Style::default().fg(Theme::TEXT_MUTED)),
                    Span::styled(format!("[{tx_meter}] "), Style::default().fg(tx_color)),
                    Span::styled(tx_tag, Style::default().fg(tx_color)),
                ]),
                Line::from(vec![
                    Span::styled("RX ", Style::default().fg(Theme::TEXT_MUTED)),
                    Span::styled(format!("[{rx_meter}] "), Style::default().fg(rx_color)),
                    Span::styled(rx_tag, Style::default().fg(rx_color)),
                ]),
                Line::styled(
                    format!("In:{}% Out:{}% (S+O)", app.input_volume_pct, app.output_volume_pct),
                    Style::default().fg(Theme::TEXT_DIM),
                ),
                Line::from(vec![
                    Span::styled(format!("^M:{mute_str} "), Style::default().fg(Theme::TEXT_MUTED)),
                    Span::styled(format!("^D:{deaf_str} "), Style::default().fg(Theme::TEXT_MUTED)),
                    Span::styled("^L:Exit", Style::default().fg(Theme::DND)),
                ]),
            ]
        }
    };

    let p = Paragraph::new(lines).block(
        Block::default()
            .borders(Borders::TOP)
            .border_style(Style::default().fg(Theme::BORDER_IDLE))
            .style(Style::default().bg(Color::Rgb(24, 26, 33))),
    );
    frame.render_widget(p, area);
}

fn draw_members_box(frame: &mut Frame, app: &App, area: Rect) {
    let focused = app.focus == FocusPane::Members;
    let in_vc = app.voice_state.is_active();
    let showing_vc = in_vc && app.members_view == MembersView::VoiceChannel;

    let title = if showing_vc {
        " 🔊 VC [S+V:All] ".to_string()
    } else if in_vc {
        " Members [S+V:VC] ".to_string()
    } else {
        " Members ".to_string()
    };

    let border_style = if focused {
        Theme::border_style(true)
    } else if showing_vc {
        Style::default().fg(Theme::BORDER_VOICE)
    } else {
        Theme::border_style(false)
    };

    let block = Block::default()
        .title(Span::styled(title, Theme::title_style(focused || showing_vc)))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(border_style)
        .style(Style::default().bg(Theme::PANEL_BG));

    let inner = block.inner(area);
    frame.render_widget(block, area);

    // Audio banner + VC controls live in the far-right Members box footer so they NEVER
    // occupy or cover the main center Chat window!
    let footer_height = match &app.voice_state {
        VoiceConnectionState::Connected { .. } if inner.height >= 9 => 6u16,
        _ if inner.height >= 6 => 3u16,
        _ => 0u16,
    };

    let (list_area, audio_footer_area) = if footer_height > 0 {
        let [top, bot] = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(2), Constraint::Length(footer_height)])
            .areas(inner);
        (top, Some(bot))
    } else {
        (inner, None)
    };

    if showing_vc {
        let participants = app.active_vc_participants();
        let items: Vec<ListItem> = if participants.is_empty() {
            vec![ListItem::new(Span::styled(
                "Connecting to VC...",
                Style::default().fg(Theme::TEXT_DIM),
            ))]
        } else {
            participants
                .iter()
                .map(|p| {
                    let (icon, color) = if p.speaking {
                        ("◉ ", Theme::SPEAKING)
                    } else if p.self_deaf || p.server_deaf {
                        ("🔇", Theme::DND)
                    } else if p.self_mute || p.server_mute {
                        ("⊘ ", Theme::IDLE)
                    } else {
                        ("○ ", Theme::ONLINE)
                    };
                    let mut spans = vec![
                        Span::styled(icon, Style::default().fg(color)),
                        Span::raw(" "),
                        Span::styled(
                            p.display_name.as_str(),
                            Style::default().fg(if p.speaking {
                                Theme::SPEAKING
                            } else {
                                Theme::TEXT
                            }),
                        ),
                    ];
                    if p.self_mute || p.server_mute {
                        spans.push(Span::styled(" [M]", Style::default().fg(Theme::IDLE)));
                    }
                    if p.self_deaf || p.server_deaf {
                        spans.push(Span::styled(" [D]", Style::default().fg(Theme::DND)));
                    }
                    ListItem::new(Line::from(spans))
                })
                .collect()
        };

        let mut state = ListState::default();
        if !participants.is_empty() {
            state.select(Some(app.selected_member.min(participants.len() - 1)));
        }
        let list = List::new(items).highlight_style(Theme::list_highlight(focused));
        frame.render_stateful_widget(list, list_area, &mut state);
    } else {
        let members = app.active_server_members();
        let items: Vec<ListItem> = if members.is_empty() {
            vec![ListItem::new(Span::styled(
                "No members",
                Style::default().fg(Theme::TEXT_DIM),
            ))]
        } else {
            members
                .iter()
                .map(|m| {
                    ListItem::new(Line::from(vec![
                        Span::styled(
                            m.status.indicator(),
                            Style::default().fg(status_color(m.status)),
                        ),
                        Span::raw(" "),
                        Span::styled(m.display_name.as_str(), Style::default().fg(Theme::TEXT)),
                    ]))
                })
                .collect()
        };

        let mut state = ListState::default();
        if !members.is_empty() {
            state.select(Some(app.selected_member.min(members.len() - 1)));
        }
        let list = List::new(items).highlight_style(Theme::list_highlight(focused));
        frame.render_stateful_widget(list, list_area, &mut state);
    }

    if let Some(footer) = audio_footer_area {
        draw_members_audio_footer(frame, app, footer);
    }
}

/// Large full-terminal Lightbox overlay (`Shift + Z`) for inspecting images & GIFs clearly.
fn draw_media_lightbox(
    frame: &mut Frame,
    app: &App,
    area: Rect,
) -> Option<MediaGraphicsPlacement> {
    let items = app.preview_media_items();
    if items.is_empty() {
        return None;
    }
    let idx = app.selected_media_idx.min(items.len() - 1);
    let (author, att, decoded) = &items[idx];

    let modal_w = area.width.saturating_sub(4).max(24);
    let modal_h = area.height.saturating_sub(2).max(12);
    let rect = centered_rect_exact(area, modal_w, modal_h);
    frame.render_widget(Clear, rect);

    let kind = if att.is_gif { "GIF" } else { "IMG" };
    let title = format!(
        " 🔍 {kind} ({}/{}): {} (by {author}) · ←/→: Cycle · Shift+Z / Esc: Close ",
        idx + 1,
        items.len(),
        att.filename
    );
    let block = Block::default()
        .title(Span::styled(
            title,
            Style::default()
                .fg(Theme::TEXT)
                .add_modifier(Modifier::BOLD),
        ))
        .title_alignment(Alignment::Center)
        .borders(Borders::ALL)
        .border_type(BorderType::Double)
        .border_style(Style::default().fg(Theme::BORDER_ACTIVE))
        .style(Style::default().bg(Theme::MODAL_BG));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);

    let Some(decoded) = decoded else {
        frame.render_widget(
            Paragraph::new(Line::styled(
                "Loading full-size preview...",
                Style::default().fg(Theme::TEXT_MUTED),
            ))
            .alignment(Alignment::Center),
            inner,
        );
        return None;
    };

    let f_idx = app.media_frame_idx % decoded.frames.len().max(1);
    let frame_data = &decoded.frames[f_idx];

    if app.caps.supports_kitty_graphics && inner.width >= 10 && inner.height >= 6 {
        // Fit image preserving natural aspect ratio inside terminal cells (cell aspect ~1:2).
        let img_w = frame_data.width.max(1) as f64;
        let img_h = frame_data.height.max(1) as f64;
        let max_c = inner.width as f64;
        let max_r = inner.height as f64;
        // Effective visual ratio in cells: cols / rows ≈ (img_w / img_h) * 2.0
        let target_cell_ratio = (img_w / img_h) * 2.0;
        let (cols, rows) = if max_c / max_r > target_cell_ratio {
            let r = max_r;
            let c = (r * target_cell_ratio).clamp(4.0, max_c);
            (c.round() as u16, r.round() as u16)
        } else {
            let c = max_c;
            let r = (c / target_cell_ratio).clamp(3.0, max_r);
            (c.round() as u16, r.round() as u16)
        };
        let target_rect = centered_rect_exact(inner, cols, rows);
        return Some(MediaGraphicsPlacement {
            cache_key: format!("zoom::{}", decoded.url),
            frame_idx: f_idx,
            png_bytes: frame_data.png_bytes.clone(),
            col: target_rect.x,
            row: target_rect.y,
            cols: target_rect.width,
            rows: target_rect.height,
        });
    }

    // High-resolution TrueColor half-block fallback for non-Kitty terminals
    let half_lines: Vec<Line> = frame_data
        .large_half_block_rows
        .iter()
        .take(inner.height as usize)
        .map(|row| {
            Line::from(
                row.iter()
                    .take(inner.width as usize)
                    .map(|&((tr, tg, tb), (br, bg, bb))| {
                        Span::styled(
                            "▀",
                            Style::default()
                                .fg(Color::Rgb(tr, tg, tb))
                                .bg(Color::Rgb(br, bg, bb)),
                        )
                    })
                    .collect::<Vec<_>>(),
            )
        })
        .collect();
    frame.render_widget(Paragraph::new(half_lines).alignment(Alignment::Center), inner);
    None
}

/// Wraps composer text cleanly to `inner_width` and computes the exact `(row, col)`
/// cursor coordinates so typing long messages stays 100% readable and editable.
fn wrap_composer_text(text: &str, cursor_char_idx: usize, inner_width: usize) -> (Vec<String>, usize, usize) {
    let w = inner_width.max(1);
    let mut rows = vec![String::new()];
    let mut cur_w = 0usize;
    let mut cursor_row = 0usize;
    let mut cursor_col = 0usize;
    let mut char_pos = 0usize;

    for ch in text.chars() {
        if char_pos == cursor_char_idx {
            cursor_row = rows.len() - 1;
            cursor_col = cur_w;
        }
        if ch == '\n' {
            rows.push(String::new());
            cur_w = 0;
        } else {
            let cw = Span::raw(ch.to_string()).width().max(1);
            if cur_w + cw > w && cur_w > 0 {
                rows.push(String::new());
                cur_w = 0;
            }
            rows.last_mut().unwrap().push(ch);
            cur_w += cw;
        }
        char_pos += 1;
    }

    if cursor_char_idx >= char_pos {
        cursor_row = rows.len() - 1;
        cursor_col = cur_w;
    }

    (rows, cursor_row, cursor_col)
}

fn draw_search_popup(frame: &mut Frame, app: &App, area: Rect) {
    let is_chat = app.search_popup.scope == FocusPane::Chat;
    let modal_w = area.width.saturating_sub(6).min(78).max(38);
    let modal_h = area.height.saturating_sub(4).min(22).max(11);
    let rect = centered_rect_exact(area, modal_w, modal_h);

    frame.render_widget(Clear, rect);

    let block = Block::default()
        .title(format!(" Search {} (Shift+S) ", app.search_popup.scope.label()))
        .title_alignment(Alignment::Center)
        .borders(Borders::ALL)
        .border_type(BorderType::Double)
        .border_style(Style::default().fg(Theme::BORDER_ACTIVE))
        .style(Style::default().bg(Theme::MODAL_BG));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);

    let [query_area, hint_area, results_area, help_area] = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Length(u16::from(is_chat)),
            Constraint::Min(2),
            Constraint::Length(1),
        ])
        .areas(inner);

    let placeholder = if is_chat {
        "Search text, after:YYYY-MM-DD, before:YYYY-MM-DD, during:YYYY-MM-DD, last:7d, from:@user"
    } else {
        "Type to filter..."
    };
    let query_widget = Paragraph::new(if app.search_popup.query.is_empty() {
        Line::styled(placeholder, Style::default().fg(Theme::TEXT_DIM))
    } else {
        Line::styled(app.search_popup.query.as_str(), Style::default().fg(Theme::TEXT))
    })
    .block(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(Theme::ACCENT)),
    );
    frame.render_widget(query_widget, query_area);

    let cursor_x = (query_area.x + 1 + app.search_popup.query.chars().count() as u16)
        .min(query_area.x + query_area.width.saturating_sub(2));
    frame.set_cursor_position((cursor_x, query_area.y + 1));

    if is_chat {
        let status_line = if app.search_popup.remote_indexing {
            Line::styled(
                " ⏳ Discord is indexing channel history — retrying automatically...",
                Style::default().fg(Theme::IDLE),
            )
        } else if app.search_popup.remote_loading {
            Line::styled(
                " ⏳ Searching full Discord history...",
                Style::default().fg(Theme::ACCENT),
            )
        } else if let Some(ref err) = app.search_popup.remote_error {
            Line::styled(format!(" ! {err}"), Style::default().fg(Theme::DND))
        } else if app.search_popup.remote_active {
            let start = if app.search_popup.remote_total == 0 {
                0
            } else {
                app.search_popup.remote_offset + 1
            };
            let end = (app.search_popup.remote_offset + app.search_popup.remote_results.len())
                .min(app.search_popup.remote_total);
            Line::styled(
                format!(
                    " Discord History: {start}-{end} of {} results (PgUp/PgDn: page · Enter: jump in time)",
                    app.search_popup.remote_total
                ),
                Style::default().fg(Theme::ONLINE),
            )
        } else {
            Line::styled(
                " Local matches · Press Tab (or Enter w/ date filter) to search full Discord history",
                Style::default().fg(Theme::TEXT_DIM),
            )
        };
        frame.render_widget(Paragraph::new(status_line), hint_area);
    }

    let matches = app.search_matches();
    let items: Vec<ListItem> = if matches.is_empty() {
        vec![ListItem::new(Span::styled(
            if is_chat && !app.search_popup.remote_active && !app.demo_mode {
                "No local matches — press Tab or Enter to search full Discord history"
            } else {
                "No matching items"
            },
            Style::default().fg(Theme::TEXT_DIM),
        ))]
    } else {
        matches
            .iter()
            .map(|m| {
                let mut spans = vec![Span::styled(m.label.as_str(), Style::default().fg(Theme::TEXT))];
                if !m.detail.is_empty() {
                    spans.push(Span::styled(
                        format!("  ({})", m.detail),
                        Style::default().fg(Theme::TEXT_DIM),
                    ));
                }
                ListItem::new(Line::from(spans))
            })
            .collect()
    };

    let mut state = ListState::default();
    if !matches.is_empty() {
        state.select(Some(app.search_popup.selected.min(matches.len() - 1)));
    }
    let list = List::new(items).highlight_style(Theme::list_highlight(true));
    frame.render_stateful_widget(list, results_area, &mut state);

    let help_spans = if is_chat {
        vec![
            Span::styled("Tab", Style::default().fg(Theme::IDLE)),
            Span::styled(" Search All Time  ", Style::default().fg(Theme::TEXT_DIM)),
            Span::styled("↑/↓", Style::default().fg(Theme::ACCENT)),
            Span::styled(" Select  ", Style::default().fg(Theme::TEXT_DIM)),
            Span::styled("Enter", Style::default().fg(Theme::ONLINE)),
            Span::styled(" Jump  ", Style::default().fg(Theme::TEXT_DIM)),
            Span::styled("PgUp/Dn", Style::default().fg(Theme::ACCENT)),
            Span::styled(" Page  ", Style::default().fg(Theme::TEXT_DIM)),
            Span::styled("Esc", Style::default().fg(Theme::DND)),
            Span::styled(" Close", Style::default().fg(Theme::TEXT_DIM)),
        ]
    } else {
        vec![
            Span::styled("↑/↓", Style::default().fg(Theme::ACCENT)),
            Span::styled(" Select  ", Style::default().fg(Theme::TEXT_DIM)),
            Span::styled("Enter", Style::default().fg(Theme::ONLINE)),
            Span::styled(" Jump  ", Style::default().fg(Theme::TEXT_DIM)),
            Span::styled("Esc", Style::default().fg(Theme::DND)),
            Span::styled(" Close", Style::default().fg(Theme::TEXT_DIM)),
        ]
    };
    let help = Paragraph::new(Line::from(help_spans)).alignment(Alignment::Center);
    frame.render_widget(help, help_area);
}

fn draw_audio_levels_submenu(frame: &mut Frame, app: &App, area: Rect) {
    let modal_w = area.width.saturating_sub(6).min(58).max(36);
    let modal_h = 11u16.min(area.height.saturating_sub(2));
    let rect = centered_rect_exact(area, modal_w, modal_h);

    frame.render_widget(Clear, rect);

    let block = Block::default()
        .title(" Audio Levels (Shift+O) ")
        .title_alignment(Alignment::Center)
        .borders(Borders::ALL)
        .border_type(BorderType::Double)
        .border_style(Style::default().fg(Theme::BORDER_ACTIVE))
        .style(Style::default().bg(Theme::MODAL_BG));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);

    let mic_active = app.audio_levels_menu.active_row == AudioMenuRow::Microphone;
    let spk_active = app.audio_levels_menu.active_row == AudioMenuRow::Speaker;

    let row_style = |active: bool| {
        if active {
            Style::default()
                .bg(Theme::SELECTED_ACTIVE_BG)
                .fg(Theme::TEXT)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Theme::TEXT_MUTED)
        }
    };

    let mic_bar = render_level_bar(app.input_volume_pct as f32 / 200.0, 20);
    let spk_bar = render_level_bar(app.output_volume_pct as f32 / 200.0, 20);

    let lines = vec![
        Line::raw(""),
        Line::styled(
            format!("  Input / Microphone Volume ({}%)", app.input_volume_pct),
            Style::default().fg(if mic_active {
                Theme::ACCENT
            } else {
                Theme::TEXT_DIM
            }),
        ),
        Line::styled(
            format!("  ◀  [{mic_bar}] {:>3}%  ▶", app.input_volume_pct),
            row_style(mic_active),
        ),
        Line::raw(""),
        Line::styled(
            format!("  Output / Speaker Volume ({}%)", app.output_volume_pct),
            Style::default().fg(if spk_active {
                Theme::ACCENT
            } else {
                Theme::TEXT_DIM
            }),
        ),
        Line::styled(
            format!("  ◀  [{spk_bar}] {:>3}%  ▶", app.output_volume_pct),
            row_style(spk_active),
        ),
        Line::raw(""),
        Line::from(vec![
            Span::styled("  ↑/↓", Style::default().fg(Theme::ACCENT)),
            Span::styled(" Row  ", Style::default().fg(Theme::TEXT_DIM)),
            Span::styled("←/→", Style::default().fg(Theme::ACCENT)),
            Span::styled(" ±5% (0-200%)  ", Style::default().fg(Theme::TEXT_DIM)),
            Span::styled("Enter/Esc", Style::default().fg(Theme::ONLINE)),
            Span::styled(" Done", Style::default().fg(Theme::TEXT_DIM)),
        ]),
    ];

    frame.render_widget(Paragraph::new(lines), inner);
}

fn draw_audio_submenu(frame: &mut Frame, app: &App, area: Rect) {
    let modal_w = area.width.saturating_sub(6).min(60).max(32);
    let modal_h = 11u16.min(area.height.saturating_sub(2));
    let rect = centered_rect_exact(area, modal_w, modal_h);

    frame.render_widget(Clear, rect);

    let block = Block::default()
        .title(" Audio Devices (Shift+A · Rotational) ")
        .title_alignment(Alignment::Center)
        .borders(Borders::ALL)
        .border_type(BorderType::Double)
        .border_style(Style::default().fg(Theme::BORDER_ACTIVE))
        .style(Style::default().bg(Theme::MODAL_BG));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);

    let mic_label = app
        .audio_devices
        .inputs
        .get(app.audio_menu.preview_input_idx)
        .map(|d| d.label())
        .unwrap_or("System Default Microphone");
    let mic_count = app.audio_devices.inputs.len().max(1);
    let mic_pos = app.audio_menu.preview_input_idx + 1;

    let spk_label = app
        .audio_devices
        .outputs
        .get(app.audio_menu.preview_output_idx)
        .map(|d| d.label())
        .unwrap_or("System Default Speaker");
    let spk_count = app.audio_devices.outputs.len().max(1);
    let spk_pos = app.audio_menu.preview_output_idx + 1;

    let mic_active = app.audio_menu.active_row == AudioMenuRow::Microphone;
    let spk_active = app.audio_menu.active_row == AudioMenuRow::Speaker;

    let row_style = |active: bool| {
        if active {
            Style::default()
                .bg(Theme::SELECTED_ACTIVE_BG)
                .fg(Theme::TEXT)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Theme::TEXT_MUTED)
        }
    };

    let lines = vec![
        Line::raw(""),
        Line::styled(
            format!("  Microphone ({mic_pos}/{mic_count})"),
            Style::default().fg(if mic_active {
                Theme::ACCENT
            } else {
                Theme::TEXT_DIM
            }),
        ),
        Line::styled(format!("  ◀  {mic_label}  ▶"), row_style(mic_active)),
        Line::raw(""),
        Line::styled(
            format!("  Speaker ({spk_pos}/{spk_count})"),
            Style::default().fg(if spk_active {
                Theme::ACCENT
            } else {
                Theme::TEXT_DIM
            }),
        ),
        Line::styled(format!("  ◀  {spk_label}  ▶"), row_style(spk_active)),
        Line::raw(""),
        Line::from(vec![
            Span::styled("  ↑/↓", Style::default().fg(Theme::ACCENT)),
            Span::styled(" Row  ", Style::default().fg(Theme::TEXT_DIM)),
            Span::styled("←/→", Style::default().fg(Theme::ACCENT)),
            Span::styled(" Rotate  ", Style::default().fg(Theme::TEXT_DIM)),
            Span::styled("Enter", Style::default().fg(Theme::ONLINE)),
            Span::styled(" Apply  ", Style::default().fg(Theme::TEXT_DIM)),
            Span::styled("r", Style::default().fg(Theme::IDLE)),
            Span::styled(" Rescan  ", Style::default().fg(Theme::TEXT_DIM)),
            Span::styled("Esc", Style::default().fg(Theme::DND)),
            Span::styled(" Cancel", Style::default().fg(Theme::TEXT_DIM)),
        ]),
    ];

    frame.render_widget(Paragraph::new(lines), inner);
}

fn draw_status_bar(frame: &mut Frame, app: &App, area: Rect) {
    let focus_badge = Span::styled(
        format!(" {} ", app.focus.label()),
        Style::default()
            .bg(Theme::ACCENT)
            .fg(Color::Black)
            .add_modifier(Modifier::BOLD),
    );

    let msg_color = if app.status_is_error {
        Theme::DND
    } else {
        Theme::TEXT_MUTED
    };

    let hints = if app.screen == Screen::Main {
        "  S+←→:Box  r:Reply  @+Tab:Ping  S+P:Media  S+Z:Zoom  S+S:Search  S+O:Levels  S+Q:Quit"
    } else {
        ""
    };

    let line = Line::from(vec![
        focus_badge,
        Span::raw(" "),
        Span::styled(app.status_message.as_str(), Style::default().fg(msg_color)),
        Span::styled(hints, Style::default().fg(Theme::TEXT_DIM)),
    ]);

    frame.render_widget(
        Paragraph::new(line).style(Style::default().bg(Color::Rgb(20, 21, 26))),
        area,
    );
}

fn render_level_bar(ratio: f32, width: usize) -> String {
    let filled = ((ratio.clamp(0.0, 1.0) * width as f32).round() as usize).min(width);
    let mut s = String::with_capacity(width * 3);
    for i in 0..width {
        s.push(if i < filled { '█' } else { '░' });
    }
    s
}

fn status_color(status: OnlineStatus) -> Color {
    match status {
        OnlineStatus::Online => Theme::ONLINE,
        OnlineStatus::Idle => Theme::IDLE,
        OnlineStatus::Dnd => Theme::DND,
        OnlineStatus::Offline => Theme::TEXT_DIM,
    }
}

fn centered_rect_exact(area: Rect, width: u16, height: u16) -> Rect {
    let w = width.min(area.width);
    let h = height.min(area.height);
    let x = area.x + (area.width.saturating_sub(w)) / 2;
    let y = area.y + (area.height.saturating_sub(h)) / 2;
    Rect::new(x, y, w, h)
}

/// Word-wraps styled Ratatui lines to an exact column width so every line in the
/// returned `Vec<Line>` occupies strictly 1 terminal row (exact bottom-pinning!).
fn wrap_lines_exact(lines: Vec<Line<'_>>, max_width: usize) -> Vec<Line<'static>> {
    let w = max_width.max(1);
    let mut out: Vec<Line<'static>> = Vec::with_capacity(lines.len());

    for line in lines {
        if line.spans.is_empty() {
            out.push(Line::raw(""));
            continue;
        }

        let mut cur_spans: Vec<Span<'static>> = Vec::new();
        let mut cur_w: usize = 0;

        for span in line.spans {
            let style = span.style;
            let text = span.content.as_ref();
            if text.is_empty() {
                continue;
            }

            // Split into alternating whitespace / non-whitespace chunks to wrap on word boundaries.
            let mut idx = 0;
            let bytes = text.as_bytes();
            while idx < text.len() {
                let is_ws = text[idx..].chars().next().is_some_and(char::is_whitespace);
                let start = idx;
                while idx < text.len() {
                    let ch = text[idx..].chars().next().unwrap();
                    if ch.is_whitespace() != is_ws {
                        break;
                    }
                    idx += ch.len_utf8();
                }
                let _ = bytes;
                let chunk = &text[start..idx];
                let chunk_w = Span::raw(chunk).width();

                if cur_w + chunk_w <= w {
                    cur_spans.push(Span::styled(chunk.to_string(), style));
                    cur_w += chunk_w;
                } else if !is_ws && chunk_w <= w {
                    // Wrap whole word onto the next row
                    if !cur_spans.is_empty() {
                        out.push(Line::from(std::mem::take(&mut cur_spans)));
                    }
                    cur_spans.push(Span::styled(chunk.to_string(), style));
                    cur_w = chunk_w;
                } else if is_ws {
                    // Drop trailing spaces at wrap edge, start fresh line
                    if !cur_spans.is_empty() {
                        out.push(Line::from(std::mem::take(&mut cur_spans)));
                        cur_w = 0;
                    }
                } else {
                    // Single token wider than `w` (e.g. long URL): wrap character-by-character
                    let mut buf = String::new();
                    for ch in chunk.chars() {
                        let ch_str = ch.to_string();
                        let cw = Span::raw(ch_str.as_str()).width();
                        if cur_w + cw > w && (cur_w > 0 || !buf.is_empty()) {
                            if !buf.is_empty() {
                                cur_spans.push(Span::styled(std::mem::take(&mut buf), style));
                            }
                            out.push(Line::from(std::mem::take(&mut cur_spans)));
                            cur_w = 0;
                        }
                        buf.push(ch);
                        cur_w += cw;
                    }
                    if !buf.is_empty() {
                        cur_spans.push(Span::styled(buf, style));
                    }
                }
            }
        }

        if !cur_spans.is_empty() || out.is_empty() {
            out.push(Line::from(cur_spans));
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;
    use crate::model::AppEvent;
    use crate::state::PersistedState;
    use crate::terminal::TerminalCapabilities;

    fn caps(kitty_gfx: bool) -> TerminalCapabilities {
        TerminalCapabilities {
            supports_kitty_graphics: kitty_gfx,
            supports_kitty_keyboard: true,
            supports_sync_output: true,
            terminal_label: "Ghostty".into(),
        }
    }

    fn buffer_text(terminal: &Terminal<TestBackend>) -> String {
        let buf = terminal.backend().buffer();
        let mut out = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn renders_login_qr_and_browser_captcha() {
        let mut app = App::new(caps(true), false, PersistedState::default());
        app.handle_event(AppEvent::Auth(AuthState::AwaitingScan {
            url: "https://discord.com/ra/sample-fp".into(),
            fingerprint: "sample-fp".into(),
        }));

        let backend = TestBackend::new(80, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut out = DrawOutput::default();
        terminal
            .draw(|f| {
                out = draw(f, &app);
            })
            .unwrap();
        assert!(out.qr.is_some());

        app.use_kitty_qr = false;
        terminal
            .draw(|f| {
                out = draw(f, &app);
            })
            .unwrap();
        assert!(out.qr.is_none());

        app.handle_event(AppEvent::Auth(AuthState::AwaitingCaptcha {
            url: "http://127.0.0.1:43210/verify/abc".into(),
            service: "hcaptcha".into(),
        }));
        terminal
            .draw(|f| {
                out = draw(f, &app);
            })
            .unwrap();
        let captcha_screen = buffer_text(&terminal);
        assert!(captcha_screen.contains("Browser Verification Required (hcaptcha)"));
        assert!(captcha_screen.contains("[b] Open Browser"));
    }

    #[test]
    fn renders_replies_mentions_multi_media_and_modals() {
        let mut app = App::new(caps(true), true, PersistedState::default());
        let backend = TestBackend::new(120, 36);
        let mut terminal = Terminal::new(backend).unwrap();

        // 1. Default view shows visible reply preview text AND hides media by default
        let mut out = DrawOutput::default();
        terminal
            .draw(|f| {
                out = draw(f, &app);
            })
            .unwrap();
        let s1 = buffer_text(&terminal);
        assert!(s1.contains("╭─ ↩ @Maya:"));
        assert!(s1.contains("Press Shift+P to view all"));
        assert!(out.media.is_empty());

        // 2. Enable media (Shift+P) -> renders ALL visible images simultaneously (2 demo GIFs!)
        app.toggle_media_support();
        terminal
            .draw(|f| {
                out = draw(f, &app);
            })
            .unwrap();
        assert_eq!(out.media.len(), 2);

        // 3. Typing @al in Compose shows Tab autocomplete hint bar
        app.chat_composing = true;
        app.input_buffer = "@al".into();
        app.input_cursor = 3;
        terminal
            .draw(|f| {
                out = draw(f, &app);
            })
            .unwrap();
        let s3 = buffer_text(&terminal);
        assert!(s3.contains("Tab →"));
        assert!(s3.contains("@alex_rs"));

        // 4. Open Search popup -> suppresses GPU media overlays cleanly
        app.open_search_popup();
        terminal
            .draw(|f| {
                out = draw(f, &app);
            })
            .unwrap();
        assert!(out.media.is_empty());
        let s4 = buffer_text(&terminal);
        assert!(s4.contains("Search Chat (Shift+S)"));
    }

    #[test]
    fn newest_wrapped_multiline_messages_stay_visible_and_audio_banner_lives_in_members_box() {
        let mut app = App::new(caps(true), true, PersistedState::default());
        app.join_voice_channel("g_rust".into(), "vc_lounge".into(), "Voice Lounge".into());

        // Push many long wrapped messages + a final multi-line message with a unique bottom sentinel
        let list = app.messages_by_channel.get_mut("c_general").unwrap();
        for i in 0..25 {
            list.push(crate::model::Message {
                id: format!("spam_{i}"),
                channel_id: "c_general".into(),
                author_id: "100001".into(),
                author_name: "Alex".into(),
                content: format!(
                    "Long wrapped conversation message number {i} with several words that force word-boundary line wrapping across rows"
                ),
                timestamp: "15:30".into(),
                timestamp_ms: 1_700_000_000_000 + i * 1000,
                edited: false,
                reply_to: None,
                mentions: Vec::new(),
                media: Vec::new(),
            });
        }
        list.push(crate::model::Message {
            id: "newest_msg".into(),
            channel_id: "c_general".into(),
            author_id: "100002".into(),
            author_name: "Maya".into(),
            content: "First line of newest message\nFINAL_SENTINEL_MUST_BE_VISIBLE".into(),
            timestamp: "15:45".into(),
            timestamp_ms: 1_700_000_999_000,
            edited: false,
            reply_to: None,
            mentions: Vec::new(),
            media: Vec::new(),
        });

        let backend = TestBackend::new(110, 26);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                let _ = draw(f, &app);
            })
            .unwrap();

        let layout = BentoLayout::compute(Rect::new(0, 0, 110, 26), app.focus);
        let buf = terminal.backend().buffer();

        // Extract text strictly inside the center Chat rect vs far-right Members rect
        let rect_text = |r: Rect| -> String {
            let mut s = String::new();
            for y in r.y..r.y + r.height {
                for x in r.x..r.x + r.width {
                    s.push_str(buf[(x, y)].symbol());
                }
                s.push('\n');
            }
            s
        };

        let chat_text = rect_text(layout.chat);
        let members_text = rect_text(layout.members.unwrap());

        // 1. The bottom line of the newest multi-line message MUST be visible in Chat!
        assert!(chat_text.contains("FINAL_SENTINEL_MUST_BE_VISIBLE"));
        // 2. Audio TX/RX and volume banner MUST be in the far-right Members box, NOT Chat!
        assert!(!chat_text.contains("In:100% Out:100%"));
        assert!(members_text.contains("TX "));
        assert!(members_text.contains("RX "));
        assert!(members_text.contains("In:100% Out:100%"));
    }

    #[test]
    fn long_composer_draft_wraps_and_scrolls_and_zoom_lightbox_renders_large() {
        let mut app = App::new(caps(true), true, PersistedState::default());
        app.chat_composing = true;
        // Build a 180-char draft much longer than the chat composer width (~58 cols)
        let long_draft = "This is a very long message being typed into the rustcord composer box so we can verify that the tail end of the text remains completely readable: TAIL_END_VISIBLE_12345";
        app.input_buffer = long_draft.into();
        app.input_cursor = long_draft.chars().count();

        let backend = TestBackend::new(110, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut out = DrawOutput::default();
        terminal
            .draw(|f| {
                out = draw(f, &app);
            })
            .unwrap();
        let rendered = buffer_text(&terminal);
        assert!(rendered.contains("TAIL_END_VISIBLE_12345"));
        assert!(rendered.contains("/2000"));

        // Test Shift+Z zoomed media lightbox emits a large Kitty Graphics placement!
        app.chat_composing = false;
        app.toggle_media_zoom();
        terminal
            .draw(|f| {
                out = draw(f, &app);
            })
            .unwrap();
        assert_eq!(out.media.len(), 1);
        assert!(out.media[0].rows >= 15);
        assert!(out.media[0].cols >= 30);
        let zoomed_text = buffer_text(&terminal);
        assert!(zoomed_text.contains("Shift+Z / Esc: Close"));
    }
}
