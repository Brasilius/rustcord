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
use crate::ui::layout::BentoLayout;
use crate::ui::theme::Theme;

/// Optional Kitty Graphics Protocol target emitted by `draw` so `main.rs` can
/// render crisp PNGs (either Login QR or inline Chat Image/GIF) at the exact cell rect.
#[derive(Debug, Clone)]
pub enum GraphicsTarget {
    Qr {
        fingerprint: String,
        png_bytes: Vec<u8>,
        area: Rect,
    },
    Media {
        cache_key: String,
        frame_idx: usize,
        png_bytes: Vec<u8>,
        area: Rect,
    },
}

pub fn draw(frame: &mut Frame, app: &App) -> Option<GraphicsTarget> {
    let area = frame.area();
    frame.render_widget(
        Block::default().style(Style::default().bg(Theme::BG)),
        area,
    );

    match app.screen {
        Screen::Login => draw_login(frame, app, area),
        Screen::Main => {
            let mut media_target = draw_main_bento(frame, app, area);
            // Suppress GPU media overlay whenever any modal popup is open so it never overlaps!
            if app.has_modal_open() {
                media_target = None;
            }
            if app.search_popup.open {
                draw_search_popup(frame, app, area);
            } else if app.audio_levels_menu.open {
                draw_audio_levels_submenu(frame, app, area);
            } else if app.audio_menu.open {
                draw_audio_submenu(frame, app, area);
            }
            media_target
        }
    }
}

fn draw_login(frame: &mut Frame, app: &App, area: Rect) -> Option<GraphicsTarget> {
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
                gpu_target = Some(GraphicsTarget::Qr {
                    fingerprint: fingerprint.clone(),
                    png_bytes: qr.png_bytes.clone(),
                    area: qr_rect,
                });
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

fn draw_main_bento(frame: &mut Frame, app: &App, area: Rect) -> Option<GraphicsTarget> {
    let layout = BentoLayout::compute(area, app.focus);

    if let Some(dms_rect) = layout.dms {
        draw_dms_box(frame, app, dms_rect);
    }
    if let Some(servers_rect) = layout.servers {
        draw_servers_box(frame, app, servers_rect);
    }
    let media_target = draw_chat_box(frame, app, layout.chat);
    if let Some(members_rect) = layout.members {
        draw_members_box(frame, app, members_rect);
    }
    draw_status_bar(frame, app, layout.status_bar);
    media_target
}

fn draw_dms_box(frame: &mut Frame, app: &App, area: Rect) {
    let focused = app.focus == FocusPane::Dms;
    let block = Block::default()
        .title(Span::styled(" DMs & Groups ", Theme::title_style(focused)))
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
                if dm.unread {
                    spans.push(Span::styled(" •", Style::default().fg(Theme::ACCENT)));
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
    let block = Block::default()
        .title(Span::styled(" Servers ", Theme::title_style(focused)))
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
                    ListItem::new(Line::from(vec![
                        Span::styled(chevron, Style::default().fg(Theme::ACCENT)),
                        Span::styled(
                            g.name.as_str(),
                            Style::default()
                                .fg(Theme::TEXT)
                                .add_modifier(Modifier::BOLD),
                        ),
                    ]))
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
                            let style = if is_active {
                                Style::default()
                                    .fg(Theme::TEXT)
                                    .add_modifier(Modifier::BOLD)
                            } else {
                                Style::default().fg(Theme::TEXT_MUTED)
                            };
                            ListItem::new(Line::from(vec![
                                Span::raw("  "),
                                Span::styled("# ", Style::default().fg(Theme::TEXT_DIM)),
                                Span::styled(ch.name.as_str(), style),
                            ]))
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

fn draw_chat_box(frame: &mut Frame, app: &App, area: Rect) -> Option<GraphicsTarget> {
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
    let media_tag = if app.media_enabled { " [MEDIA:ON]" } else { "" };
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
        return None;
    }

    let preview_media = app.current_preview_media();
    let media_height = if preview_media.is_some() && inner.height >= 14 {
        9u16
    } else {
        0u16
    };

    let [messages_area, media_area, audio_bar_area, input_area] = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(1),
            Constraint::Length(media_height),
            Constraint::Length(1),
            Constraint::Length(3),
        ])
        .areas(inner);

    // 1. Messages
    let msgs = app.active_messages();
    let mut lines: Vec<Line> = Vec::new();
    if msgs.is_empty() {
        lines.push(Line::styled(
            "No messages yet. Press Enter to compose.",
            Style::default().fg(Theme::TEXT_DIM),
        ));
    } else {
        for m in msgs {
            let is_hl = app.highlighted_message_id.as_deref() == Some(m.id.as_str());
            if let Some(reply_author) = &m.reply_to {
                lines.push(Line::from(vec![
                    Span::styled("  ┌─ reply to ", Style::default().fg(Theme::TEXT_DIM)),
                    Span::styled(reply_author.as_str(), Style::default().fg(Theme::ACCENT)),
                ]));
            }
            let content_style = if is_hl {
                Style::default()
                    .bg(Theme::SELECTED_ACTIVE_BG)
                    .fg(Theme::TEXT)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Theme::TEXT)
            };
            let mut spans = vec![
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
                Span::styled(m.content.as_str(), content_style),
            ];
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
        }
    }

    let visible_h = messages_area.height as usize;
    let total_lines = estimate_wrapped_lines(&lines, messages_area.width.max(1) as usize);
    let max_scroll = total_lines.saturating_sub(visible_h);
    let scroll_from_top = max_scroll.saturating_sub(app.chat_scroll);

    let messages_widget = Paragraph::new(lines)
        .wrap(Wrap { trim: false })
        .scroll((scroll_from_top as u16, 0));
    frame.render_widget(messages_widget, messages_area);

    // 2. Inline Image / GIF Preview Pane (only when toggled ON via Shift+P)
    let mut gpu_media_target = None;
    if media_height > 0 {
        if let Some((author, att, decoded)) = preview_media {
            let kind = if att.is_gif { "GIF" } else { "IMG" };
            let m_block = Block::default()
                .title(Span::styled(
                    format!(" {kind}: {} (by {author}) [Shift+P:Hide] ", att.filename),
                    Style::default().fg(Theme::IDLE),
                ))
                .borders(Borders::TOP)
                .border_style(Style::default().fg(Theme::BORDER_IDLE));
            let m_inner = m_block.inner(media_area);
            frame.render_widget(m_block, media_area);

            if let Some(decoded) = decoded {
                let f_idx = app.media_frame_idx % decoded.frames.len().max(1);
                let frame_data = &decoded.frames[f_idx];
                if app.caps.supports_kitty_graphics && m_inner.width >= 12 && m_inner.height >= 4 {
                    let cols = m_inner.width.min(36);
                    let rows = m_inner.height;
                    gpu_media_target = Some(GraphicsTarget::Media {
                        cache_key: decoded.url.clone(),
                        frame_idx: f_idx,
                        png_bytes: frame_data.png_bytes.clone(),
                        area: Rect::new(m_inner.x, m_inner.y, cols, rows),
                    });
                } else {
                    let half_lines: Vec<Line> = frame_data
                        .half_block_rows
                        .iter()
                        .take(m_inner.height as usize)
                        .map(|row| {
                            Line::from(
                                row.iter()
                                    .take(m_inner.width as usize)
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
                    frame.render_widget(Paragraph::new(half_lines), m_inner);
                }
            } else {
                frame.render_widget(
                    Paragraph::new(Span::styled(
                        "Loading image/GIF...",
                        Style::default().fg(Theme::TEXT_DIM),
                    )),
                    m_inner,
                );
            }
        }
    }

    // 3. In-Chat Audio Health Indicator (validates BOTH local TX and remote RX audio!)
    draw_chat_audio_indicator(frame, app, audio_bar_area);

    // 4. Input composer bar
    let placeholder = if focused && app.chat_composing {
        "Type message and press Enter (Esc to browse)...".to_string()
    } else {
        match &app.active_chat {
            Some(c) => format!("Press Enter to message {}...", c.title()),
            None => "Select a DM or channel...".to_string(),
        }
    };
    let input_block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(if focused && app.chat_composing {
            Style::default().fg(Theme::ONLINE)
        } else if focused {
            Style::default().fg(Theme::ACCENT)
        } else {
            Style::default().fg(Theme::BORDER_IDLE)
        });

    let input_text = if app.input_buffer.is_empty() {
        Line::styled(placeholder, Style::default().fg(Theme::TEXT_DIM))
    } else {
        Line::styled(app.input_buffer.as_str(), Style::default().fg(Theme::TEXT))
    };

    let input_widget = Paragraph::new(input_text).block(input_block);
    frame.render_widget(input_widget, input_area);

    if focused && app.chat_composing && !app.has_modal_open() {
        let cursor_x = (input_area.x + 1 + app.input_cursor as u16)
            .min(input_area.x + input_area.width.saturating_sub(2));
        let cursor_y = input_area.y + 1;
        frame.set_cursor_position((cursor_x, cursor_y));
    }

    gpu_media_target
}

/// Renders a live TX (local operator) and RX (other participants) audio indicator bar inside Chat.
fn draw_chat_audio_indicator(frame: &mut Frame, app: &App, area: Rect) {
    let line = match &app.voice_state {
        VoiceConnectionState::Disconnected => Line::from(vec![
            Span::styled(" 🔇 Audio: ", Style::default().fg(Theme::TEXT_DIM)),
            Span::styled("Not in VC ", Style::default().fg(Theme::TEXT_DIM)),
            Span::styled(
                format!("(In:{}% Out:{}% · Shift+O:Levels)", app.input_volume_pct, app.output_volume_pct),
                Style::default().fg(Theme::TEXT_DIM),
            ),
        ]),
        VoiceConnectionState::Connecting { channel_name, .. } => Line::from(vec![
            Span::styled(" 🔊 Audio: ", Style::default().fg(Theme::IDLE)),
            Span::styled(
                format!("Connecting to {channel_name}..."),
                Style::default().fg(Theme::IDLE),
            ),
        ]),
        VoiceConnectionState::Connected {
            muted, deafened, ..
        } => {
            let tx_meter = render_level_bar(app.local_audio_level, 6);
            let rx_meter = render_level_bar(app.remote_audio_level, 6);
            let (tx_tag, tx_color) = if *muted || app.input_volume_pct == 0 {
                ("MUTED", Theme::DND)
            } else if app.local_speaking || app.local_audio_level > 0.08 {
                ("LIVE", Theme::SPEAKING)
            } else {
                ("OK", Theme::ONLINE)
            };

            let me_id = app.current_user.as_ref().map(|u| u.id.as_str());
            let active_speakers: Vec<&str> = app
                .active_vc_participants()
                .iter()
                .filter(|p| p.speaking && Some(p.user_id.as_str()) != me_id)
                .map(|p| p.display_name.as_str())
                .collect();

            let (rx_tag, rx_color) = if *deafened || app.output_volume_pct == 0 {
                ("DEAF".to_string(), Theme::DND)
            } else if !active_speakers.is_empty() {
                (active_speakers.join(", "), Theme::SPEAKING)
            } else if app.remote_audio_level > 0.05 {
                ("ACTIVE".to_string(), Theme::SPEAKING)
            } else {
                ("OK".to_string(), Theme::ONLINE)
            };

            Line::from(vec![
                Span::styled(" TX ", Style::default().fg(Theme::TEXT_MUTED).add_modifier(Modifier::BOLD)),
                Span::styled(format!("[{tx_meter}]"), Style::default().fg(tx_color)),
                Span::styled(format!(" {tx_tag}"), Style::default().fg(tx_color)),
                Span::styled("  │  RX ", Style::default().fg(Theme::TEXT_MUTED).add_modifier(Modifier::BOLD)),
                Span::styled(format!("[{rx_meter}]"), Style::default().fg(rx_color)),
                Span::styled(format!(" {rx_tag}"), Style::default().fg(rx_color)),
                Span::styled(
                    format!("  │  In:{}% Out:{}%", app.input_volume_pct, app.output_volume_pct),
                    Style::default().fg(Theme::TEXT_DIM),
                ),
            ])
        }
    };

    frame.render_widget(
        Paragraph::new(line).style(Style::default().bg(Color::Rgb(24, 26, 33))),
        area,
    );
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

    let (list_area, vc_footer_area) = if in_vc && inner.height >= 6 {
        let [top, bot] = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(2), Constraint::Length(3)])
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

    if let Some(footer) = vc_footer_area {
        let (state_label, mute_str, deaf_str) = match &app.voice_state {
            VoiceConnectionState::Connecting { channel_name, .. } => {
                (format!("Joining {channel_name}..."), "Mic", "Spk")
            }
            VoiceConnectionState::Connected {
                channel_name,
                muted,
                deafened,
                ..
            } => (
                format!("● {channel_name}"),
                if *muted { "Muted" } else { "Live" },
                if *deafened { "Deaf" } else { "Audio" },
            ),
            VoiceConnectionState::Disconnected => (String::new(), "", ""),
        };

        let footer_lines = vec![
            Line::styled(
                state_label,
                Style::default()
                    .fg(Theme::ONLINE)
                    .add_modifier(Modifier::BOLD),
            ),
            Line::from(vec![
                Span::styled(format!("^M:{mute_str} "), Style::default().fg(Theme::TEXT_MUTED)),
                Span::styled(format!("^D:{deaf_str} "), Style::default().fg(Theme::TEXT_MUTED)),
                Span::styled("^L:Exit", Style::default().fg(Theme::DND)),
            ]),
        ];
        let p = Paragraph::new(footer_lines).block(
            Block::default()
                .borders(Borders::TOP)
                .border_style(Style::default().fg(Theme::BORDER_IDLE)),
        );
        frame.render_widget(p, footer);
    }
}

/// Floating Search Bar popup (`Shift + S`) filtering the currently focused bento box.
fn draw_search_popup(frame: &mut Frame, app: &App, area: Rect) {
    let modal_w = area.width.saturating_sub(6).min(64).max(34);
    let modal_h = area.height.saturating_sub(4).min(18).max(9);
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

    let [query_area, results_area, help_area] = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(2),
            Constraint::Length(1),
        ])
        .areas(inner);

    let query_widget = Paragraph::new(if app.search_popup.query.is_empty() {
        Line::styled("Type to filter...", Style::default().fg(Theme::TEXT_DIM))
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

    let matches = app.search_matches();
    let items: Vec<ListItem> = if matches.is_empty() {
        vec![ListItem::new(Span::styled(
            "No matching items",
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

    let help = Paragraph::new(Line::from(vec![
        Span::styled("↑/↓", Style::default().fg(Theme::ACCENT)),
        Span::styled(" Select  ", Style::default().fg(Theme::TEXT_DIM)),
        Span::styled("Enter", Style::default().fg(Theme::ONLINE)),
        Span::styled(" Jump  ", Style::default().fg(Theme::TEXT_DIM)),
        Span::styled("Esc", Style::default().fg(Theme::DND)),
        Span::styled(" Close", Style::default().fg(Theme::TEXT_DIM)),
    ]))
    .alignment(Alignment::Center);
    frame.render_widget(help, help_area);
}

/// Audio Levels (Input & Output Volume) sub-menu (`Shift + O`).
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

/// Rotational arrow-key audio device selector sub-menu (`Shift + A`).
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
        "  S+←→:Box  S+S:Search  S+O:Levels  S+A:Devices  S+P:Media  S+V:VC/All  S+Q:Quit"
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

fn estimate_wrapped_lines(lines: &[Line], width: usize) -> usize {
    let w = width.max(1);
    lines
        .iter()
        .map(|l| {
            let len = l.width();
            len.max(1).div_ceil(w)
        })
        .sum()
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
        let mut target = None;
        terminal
            .draw(|f| {
                target = draw(f, &app);
            })
            .unwrap();
        assert!(matches!(target, Some(GraphicsTarget::Qr { .. })));

        app.use_kitty_qr = false;
        terminal
            .draw(|f| {
                target = draw(f, &app);
            })
            .unwrap();
        assert!(target.is_none());

        app.handle_event(AppEvent::Auth(AuthState::AwaitingCaptcha {
            url: "http://127.0.0.1:43210/verify/abc".into(),
            service: "hcaptcha".into(),
        }));
        terminal
            .draw(|f| {
                target = draw(f, &app);
            })
            .unwrap();
        let captcha_screen = buffer_text(&terminal);
        assert!(captcha_screen.contains("Browser Verification Required (hcaptcha)"));
        assert!(captcha_screen.contains("[b] Open Browser"));
    }

    #[test]
    fn renders_bento_audio_indicator_search_levels_and_media() {
        let mut app = App::new(caps(true), true, PersistedState::default());
        let backend = TestBackend::new(120, 34);
        let mut terminal = Terminal::new(backend).unwrap();

        // 1. Join VC -> Chat displays TX/RX audio indicator and right panel shows VC members
        app.join_voice_channel("g_rust".into(), "vc_lounge".into(), "Voice Lounge".into());
        let mut target = None;
        terminal
            .draw(|f| {
                target = draw(f, &app);
            })
            .unwrap();
        let s1 = buffer_text(&terminal);
        assert!(s1.contains("TX"));
        assert!(s1.contains("RX"));
        assert!(s1.contains("VC [S+V:All]"));
        assert!(target.is_none()); // Media is OFF by default

        // 2. Enable media (Shift+P) -> returns Kitty Graphics Media target
        app.toggle_media_support();
        terminal
            .draw(|f| {
                target = draw(f, &app);
            })
            .unwrap();
        assert!(matches!(target, Some(GraphicsTarget::Media { .. })));

        // 3. Open Search popup (Shift+S) -> hides GPU media and shows search modal
        app.open_search_popup();
        terminal
            .draw(|f| {
                target = draw(f, &app);
            })
            .unwrap();
        assert!(target.is_none());
        let s3 = buffer_text(&terminal);
        assert!(s3.contains("Search Chat (Shift+S)"));

        // 4. Open Audio Levels submenu (Shift+O)
        app.search_popup.open = false;
        app.open_audio_levels_menu();
        terminal
            .draw(|f| {
                target = draw(f, &app);
            })
            .unwrap();
        let s4 = buffer_text(&terminal);
        assert!(s4.contains("Audio Levels (Shift+O)"));
        assert!(s4.contains("Input / Microphone Volume"));
        assert!(s4.contains("Output / Speaker Volume"));
    }
}
