use anyhow::{Context, Result};
use qrcode::{Color, EcLevel, QrCode};

/// A generated QR code with both a crisp PNG representation (for Kitty / Ghostty
/// graphics protocol) and a Unicode half-block fallback representation.
#[derive(Debug, Clone)]
pub struct QrGraphic {
    pub width: usize,
    pub modules: Vec<bool>,
    pub png_bytes: Vec<u8>,
}

impl QrGraphic {
    pub fn from_url(url: &str) -> Result<Self> {
        let code = QrCode::with_error_correction_level(url.as_bytes(), EcLevel::M)
            .context("failed to encode QR code")?;
        let width = code.width();
        let modules: Vec<bool> = code
            .into_colors()
            .into_iter()
            .map(|c| c == Color::Dark)
            .collect();

        let png_bytes = encode_qr_png(width, &modules, 2, 8)?;

        Ok(Self {
            width,
            modules,
            png_bytes,
        })
    }

    /// Renders the QR code using Unicode half-block characters (`█`, `▀`, `▄`, ` `)
    /// with a 2-module quiet zone so phone cameras can scan it on dark terminals.
    /// Expects the caller to style foreground as black and background as white
    /// (or vice versa with dark=foreground, light=background).
    pub fn render_unicode_half_blocks(&self) -> Vec<String> {
        let quiet = 2usize;
        let total = self.width + quiet * 2;
        let is_dark = |x: usize, y: usize| -> bool {
            if x < quiet || y < quiet || x >= self.width + quiet || y >= self.width + quiet {
                return false;
            }
            let mx = x - quiet;
            let my = y - quiet;
            self.modules[my * self.width + mx]
        };

        let mut lines = Vec::with_capacity(total.div_ceil(2));
        let mut y = 0;
        while y < total {
            let mut line = String::with_capacity(total * 3);
            for x in 0..total {
                let top = is_dark(x, y);
                let bottom = if y + 1 < total {
                    is_dark(x, y + 1)
                } else {
                    false
                };
                // Foreground = black (dark), Background = white (light)
                let ch = match (top, bottom) {
                    (true, true) => '█',
                    (true, false) => '▀',
                    (false, true) => '▄',
                    (false, false) => ' ',
                };
                line.push(ch);
            }
            lines.push(line);
            y += 2;
        }
        lines
    }
}

fn encode_qr_png(width: usize, modules: &[bool], quiet: usize, scale: usize) -> Result<Vec<u8>> {
    let total_modules = width + quiet * 2;
    let img_dim = (total_modules * scale) as u32;

    let mut pixels = vec![255u8; (img_dim * img_dim) as usize];
    for my in 0..width {
        for mx in 0..width {
            if modules[my * width + mx] {
                let px0 = (mx + quiet) * scale;
                let py0 = (my + quiet) * scale;
                for dy in 0..scale {
                    let row_offset = (py0 + dy) * (img_dim as usize);
                    for dx in 0..scale {
                        pixels[row_offset + px0 + dx] = 0u8;
                    }
                }
            }
        }
    }

    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, img_dim, img_dim);
        encoder.set_color(png::ColorType::Grayscale);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .context("failed to write PNG header for QR code")?;
        writer
            .write_image_data(&pixels)
            .context("failed to write PNG pixels for QR code")?;
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_valid_png_and_half_blocks() {
        let qr = QrGraphic::from_url("https://discord.com/ra/test-fingerprint-12345").unwrap();
        assert!(qr.width >= 21);
        assert_eq!(qr.modules.len(), qr.width * qr.width);
        // PNG magic header
        assert_eq!(&qr.png_bytes[..8], b"\x89PNG\r\n\x1a\n");

        let lines = qr.render_unicode_half_blocks();
        assert!(!lines.is_empty());
        assert_eq!(lines[0].chars().count(), qr.width + 4);
    }
}
