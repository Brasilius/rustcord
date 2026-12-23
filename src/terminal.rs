use std::env;
use std::io::{self, Stdout, Write};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use crossterm::cursor::MoveTo;
use crossterm::event::{
    KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
    supports_keyboard_enhancement,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;

/// Detected capabilities for Kitty, Ghostty, and compatible modern terminals.
#[derive(Debug, Clone)]
pub struct TerminalCapabilities {
    pub supports_kitty_graphics: bool,
    pub supports_kitty_keyboard: bool,
    pub supports_sync_output: bool,
    pub terminal_label: String,
}

impl TerminalCapabilities {
    pub fn detect(force_ascii_qr: bool) -> Self {
        let term = env::var("TERM").unwrap_or_default();
        let term_program = env::var("TERM_PROGRAM").unwrap_or_default();
        let has_kitty_env = env::var_os("KITTY_WINDOW_ID").is_some();
        let has_ghostty_env = env::var_os("GHOSTTY_RESOURCES_DIR").is_some()
            || env::var_os("GHOSTTY_BIN_DIR").is_some();

        let is_kitty =
            has_kitty_env || term.contains("kitty") || term_program.eq_ignore_ascii_case("kitty");
        let is_ghostty = has_ghostty_env
            || term.contains("ghostty")
            || term_program.eq_ignore_ascii_case("ghostty");

        let supports_kitty_graphics = !force_ascii_qr && (is_kitty || is_ghostty);
        let supports_sync_output = is_kitty || is_ghostty;
        let supports_kitty_keyboard =
            (is_kitty || is_ghostty) && supports_keyboard_enhancement().unwrap_or(false);

        let terminal_label = if is_ghostty {
            "Ghostty".to_string()
        } else if is_kitty {
            "Kitty".to_string()
        } else if !term_program.is_empty() {
            term_program
        } else if !term.is_empty() {
            term
        } else {
            "Terminal".to_string()
        };

        Self {
            supports_kitty_graphics,
            supports_kitty_keyboard,
            supports_sync_output,
            terminal_label,
        }
    }
}

/// Kitty Graphics Protocol helpers (supported natively by Kitty and Ghostty).
pub struct KittyGraphics;

impl KittyGraphics {
    pub const QR_IMAGE_ID: u32 = 4242;
    pub const MEDIA_IMAGE_BASE_ID: u32 = 4300;
    pub const MAX_MEDIA_SLOTS: usize = 8;

    /// Transmits a PNG image via chunked base64 APC sequences (`<= 4096` bytes/chunk)
    /// and displays it positioned at `(col, row)` fitted within `cols x rows` cells.
    pub fn render_png(
        writer: &mut impl Write,
        image_id: u32,
        png_bytes: &[u8],
        col: u16,
        row: u16,
        cols: u16,
        rows: u16,
    ) -> io::Result<()> {
        if cols == 0 || rows == 0 || png_bytes.is_empty() {
            return Ok(());
        }

        // First clear previous placement of this image ID so resizes never leave artifacts.
        Self::clear_image(writer, image_id)?;

        // Position cursor at top-left cell of target rect.
        execute!(writer, MoveTo(col, row))?;

        let encoded = BASE64.encode(png_bytes);
        let bytes = encoded.as_bytes();
        const CHUNK_SIZE: usize = 4096;

        let total_chunks = bytes.len().div_ceil(CHUNK_SIZE);
        for (idx, chunk) in bytes.chunks(CHUNK_SIZE).enumerate() {
            let more = u8::from(idx + 1 < total_chunks);
            if idx == 0 {
                // a=T: transmit & display, f=100: PNG, i=id, p=1: placement id,
                // c/r: target cells, C=1: do not move cursor, q=2: quiet responses.
                write!(
                    writer,
                    "\x1b_Ga=T,f=100,i={image_id},p=1,c={cols},r={rows},C=1,q=2,m={more};"
                )?;
            } else {
                write!(writer, "\x1b_Gm={more},q=2;")?;
            }
            writer.write_all(chunk)?;
            writer.write_all(b"\x1b\\")?;
        }
        writer.flush()
    }

    pub fn clear_image(writer: &mut impl Write, image_id: u32) -> io::Result<()> {
        write!(writer, "\x1b_Ga=d,d=i,i={image_id},q=2\x1b\\")?;
        writer.flush()
    }

    pub fn clear_all(writer: &mut impl Write) -> io::Result<()> {
        writer.write_all(b"\x1b_Ga=d,d=A,q=2\x1b\\")?;
        writer.flush()
    }
}

/// One Kitty Graphics media tile placement (supports multiple visible images at once).
#[derive(Debug, Clone)]
pub struct MediaGraphicsPlacement {
    pub cache_key: String,
    pub frame_idx: usize,
    pub png_bytes: Vec<u8>,
    pub col: u16,
    pub row: u16,
    pub cols: u16,
    pub rows: u16,
}

/// Manages Ratatui terminal lifecycle including Kitty/Ghostty keyboard protocol
/// and tear-free synchronized output.
pub struct TuiTerminal {
    pub terminal: Terminal<CrosstermBackend<Stdout>>,
    pub caps: TerminalCapabilities,
    keyboard_enhanced: bool,
    qr_visible_on_gpu: bool,
    last_qr_placement: Option<(String, u16, u16, u16, u16)>,
    last_media_placements: Vec<(u32, String, usize, u16, u16, u16, u16)>,
}

impl TuiTerminal {
    pub fn enter(force_ascii_qr: bool) -> io::Result<Self> {
        let caps = TerminalCapabilities::detect(force_ascii_qr);
        enable_raw_mode()?;

        let mut stdout = io::stdout();
        execute!(stdout, EnterAlternateScreen)?;

        let mut keyboard_enhanced = false;
        if caps.supports_kitty_keyboard {
            if execute!(
                stdout,
                PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
            )
            .is_ok()
            {
                keyboard_enhanced = true;
            }
        }

        let backend = CrosstermBackend::new(stdout);
        let terminal = Terminal::new(backend)?;

        Ok(Self {
            terminal,
            caps,
            keyboard_enhanced,
            qr_visible_on_gpu: false,
            last_qr_placement: None,
            last_media_placements: Vec::new(),
        })
    }

    pub fn begin_sync(&mut self) -> io::Result<()> {
        if self.caps.supports_sync_output {
            self.terminal.backend_mut().write_all(b"\x1b[?2026h")?;
        }
        Ok(())
    }

    pub fn end_sync(&mut self) -> io::Result<()> {
        if self.caps.supports_sync_output {
            self.terminal.backend_mut().write_all(b"\x1b[?2026l")?;
            self.terminal.backend_mut().flush()?;
        }
        Ok(())
    }

    pub fn draw_qr_graphics(
        &mut self,
        fingerprint: &str,
        png_bytes: &[u8],
        col: u16,
        row: u16,
        cols: u16,
        rows: u16,
    ) -> io::Result<()> {
        let placement = (fingerprint.to_string(), col, row, cols, rows);
        if self.last_qr_placement.as_ref() == Some(&placement) && self.qr_visible_on_gpu {
            return Ok(());
        }
        KittyGraphics::render_png(
            self.terminal.backend_mut(),
            KittyGraphics::QR_IMAGE_ID,
            png_bytes,
            col,
            row,
            cols,
            rows,
        )?;
        self.qr_visible_on_gpu = true;
        self.last_qr_placement = Some(placement);
        Ok(())
    }

    pub fn clear_qr_graphics(&mut self) -> io::Result<()> {
        if self.qr_visible_on_gpu {
            KittyGraphics::clear_image(self.terminal.backend_mut(), KittyGraphics::QR_IMAGE_ID)?;
            self.qr_visible_on_gpu = false;
            self.last_qr_placement = None;
        }
        Ok(())
    }

    pub fn sync_media_graphics(
        &mut self,
        placements: &[MediaGraphicsPlacement],
    ) -> io::Result<()> {
        let desired: Vec<(u32, String, usize, u16, u16, u16, u16)> = placements
            .iter()
            .take(KittyGraphics::MAX_MEDIA_SLOTS)
            .enumerate()
            .map(|(i, p)| {
                (
                    KittyGraphics::MEDIA_IMAGE_BASE_ID + i as u32,
                    p.cache_key.clone(),
                    p.frame_idx,
                    p.col,
                    p.row,
                    p.cols,
                    p.rows,
                )
            })
            .collect();

        if self.last_media_placements == desired {
            return Ok(());
        }

        // Clear any previously active slots beyond the new count.
        for old in &self.last_media_placements {
            if !desired.iter().any(|d| d.0 == old.0) {
                KittyGraphics::clear_image(self.terminal.backend_mut(), old.0)?;
            }
        }

        // Render only slots whose image, animation frame, or geometry changed.
        for (idx, item) in desired.iter().enumerate() {
            let unchanged = self.last_media_placements.get(idx) == Some(item);
            if !unchanged {
                let p = &placements[idx];
                KittyGraphics::render_png(
                    self.terminal.backend_mut(),
                    item.0,
                    &p.png_bytes,
                    p.col,
                    p.row,
                    p.cols,
                    p.rows,
                )?;
            }
        }

        self.last_media_placements = desired;
        Ok(())
    }

    pub fn clear_media_graphics(&mut self) -> io::Result<()> {
        if !self.last_media_placements.is_empty() {
            for old in self.last_media_placements.drain(..) {
                KittyGraphics::clear_image(self.terminal.backend_mut(), old.0)?;
            }
        }
        Ok(())
    }

    pub fn restore(&mut self) -> io::Result<()> {
        let _ = self.clear_qr_graphics();
        let _ = self.clear_media_graphics();
        if self.caps.supports_kitty_graphics {
            let _ = KittyGraphics::clear_all(self.terminal.backend_mut());
        }
        if self.keyboard_enhanced {
            let _ = execute!(self.terminal.backend_mut(), PopKeyboardEnhancementFlags);
            self.keyboard_enhanced = false;
        }
        disable_raw_mode()?;
        execute!(self.terminal.backend_mut(), LeaveAlternateScreen)?;
        self.terminal.show_cursor()?;
        Ok(())
    }
}

impl Drop for TuiTerminal {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

/// Installs a panic hook that always restores terminal state so Kitty/Ghostty
/// is never left stuck in raw mode or enhanced keyboard mode.
pub fn install_panic_hook() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let mut stdout = io::stdout();
        let _ = KittyGraphics::clear_all(&mut stdout);
        let _ = execute!(stdout, PopKeyboardEnhancementFlags);
        let _ = disable_raw_mode();
        let _ = execute!(stdout, LeaveAlternateScreen);
        prev(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kitty_graphics_chunks_png_cleanly() {
        let mut buf = Vec::new();
        let fake_png = vec![0xAB; 5000];
        KittyGraphics::render_png(&mut buf, 42, &fake_png, 5, 3, 20, 10).unwrap();
        let text = String::from_utf8(buf).unwrap();
        assert!(text.contains("\x1b_Ga=d,d=i,i=42,q=2\x1b\\"));
        assert!(text.contains("\x1b_Ga=T,f=100,i=42,p=1,c=20,r=10,C=1,q=2,m=1;"));
        assert!(text.contains("\x1b_Gm=0,q=2;"));
    }
}
