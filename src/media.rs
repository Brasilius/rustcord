use std::io::Cursor;

use anyhow::{Context, Result, anyhow};
use image::codecs::gif::GifDecoder;
use image::imageops::FilterType;
use image::{AnimationDecoder, DynamicImage, GenericImageView, ImageFormat};

const MAX_DOWNLOAD_BYTES: usize = 12 * 1024 * 1024;
const MAX_STATIC_PREVIEW_W: u32 = 960;
const MAX_STATIC_PREVIEW_H: u32 = 640;
const MAX_GIF_PREVIEW_W: u32 = 640;
const MAX_GIF_PREVIEW_H: u32 = 480;
const MAX_GIF_FRAMES: usize = 48;

#[derive(Debug, Clone)]
pub struct DecodedFrame {
    pub png_bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// Compact Unicode half-block fallback (`▀`, fg=top RGB, bg=bottom RGB).
    pub half_block_rows: Vec<Vec<((u8, u8, u8), (u8, u8, u8))>>,
    /// Higher-resolution Unicode half-block fallback for the zoomed lightbox view.
    pub large_half_block_rows: Vec<Vec<((u8, u8, u8), (u8, u8, u8))>>,
}

#[derive(Debug, Clone)]
pub struct DecodedMedia {
    pub url: String,
    pub frames: Vec<DecodedFrame>,
}

/// Downloads and decodes an image (PNG/JPEG/WebP) or animated GIF into Kitty-ready
/// PNG frames + TrueColor Unicode half-block fallbacks.
pub async fn fetch_and_decode_media(url: String, label: String, is_gif: bool) -> Result<DecodedMedia> {
    let client = reqwest::Client::builder()
        .user_agent(crate::discord::DISCORD_USER_AGENT)
        .build()
        .context("failed to build media HTTP client")?;
    let resp = client
        .get(&url)
        .send()
        .await
        .with_context(|| format!("failed to fetch media {url}"))?;
    if !resp.status().is_success() {
        return Err(anyhow!("media HTTP {}", resp.status()));
    }
    if let Some(len) = resp.content_length() {
        if len as usize > MAX_DOWNLOAD_BYTES {
            return Err(anyhow!("media exceeds 12MB preview limit"));
        }
    }
    let bytes = resp.bytes().await?.to_vec();
    if bytes.len() > MAX_DOWNLOAD_BYTES {
        return Err(anyhow!("media exceeds 12MB preview limit"));
    }

    tokio::task::spawn_blocking(move || decode_media_bytes(&url, &label, is_gif, &bytes))
        .await
        .context("media decode task panicked")?
}

pub fn decode_media_bytes(
    url: &str,
    _label: &str,
    hint_gif: bool,
    bytes: &[u8],
) -> Result<DecodedMedia> {
    let guessed = image::guess_format(bytes).ok();
    let is_gif = hint_gif || guessed == Some(ImageFormat::Gif);

    if is_gif {
        if let Ok(decoder) = GifDecoder::new(Cursor::new(bytes)) {
            let raw_frames = decoder.into_frames();
            let mut frames = Vec::new();
            for frame_res in raw_frames.take(MAX_GIF_FRAMES) {
                let Ok(frame) = frame_res else {
                    break;
                };
                let dyn_img = DynamicImage::ImageRgba8(frame.into_buffer());
                frames.push(encode_preview_frame(&dyn_img, true)?);
            }
            if !frames.is_empty() {
                return Ok(DecodedMedia {
                    url: url.to_string(),
                    frames,
                });
            }
        }
    }

    let img = image::load_from_memory(bytes).context("unsupported image format")?;
    let frame = encode_preview_frame(&img, false)?;
    Ok(DecodedMedia {
        url: url.to_string(),
        frames: vec![frame],
    })
}

fn encode_preview_frame(img: &DynamicImage, is_gif: bool) -> Result<DecodedFrame> {
    let (w, h) = img.dimensions();
    let (max_w, max_h) = if is_gif {
        (MAX_GIF_PREVIEW_W, MAX_GIF_PREVIEW_H)
    } else {
        (MAX_STATIC_PREVIEW_W, MAX_STATIC_PREVIEW_H)
    };
    let resized = if w > max_w || h > max_h {
        img.resize(max_w, max_h, FilterType::Triangle)
    } else {
        img.clone()
    };

    let rgba = resized.to_rgba8();
    let (rw, rh) = rgba.dimensions();

    let mut png_bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png_bytes, rw, rh);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(rgba.as_raw())?;
    }

    let half_block_rows = build_half_blocks(&resized, 36, 20);
    let large_half_block_rows = build_half_blocks(&resized, 96, 56);

    Ok(DecodedFrame {
        png_bytes,
        width: rw,
        height: rh,
        half_block_rows,
        large_half_block_rows,
    })
}

fn build_half_blocks(
    img: &DynamicImage,
    max_cols: u32,
    max_pixel_rows: u32,
) -> Vec<Vec<((u8, u8, u8), (u8, u8, u8))>> {
    let small = img
        .resize(max_cols, max_pixel_rows, FilterType::Triangle)
        .to_rgba8();
    let (sw, sh) = small.dimensions();
    let mut rows = Vec::with_capacity((sh as usize).div_ceil(2));
    let mut y = 0;
    while y < sh {
        let mut row = Vec::with_capacity(sw as usize);
        for x in 0..sw {
            let top = small.get_pixel(x, y);
            let bot = if y + 1 < sh {
                small.get_pixel(x, y + 1)
            } else {
                top
            };
            row.push(((top[0], top[1], top[2]), (bot[0], bot[1], bot[2])));
        }
        rows.push(row);
        y += 2;
    }
    rows
}

/// Builds a tiny synthetic animated preview for `--demo` mode so `Shift + P`
/// image & GIF toggling and `Shift + Z` lightbox zoom can be demonstrated offline.
pub fn demo_animated_preview(url: &str, _label: &str) -> DecodedMedia {
    let mut frames = Vec::new();
    for phase in 0u8..4 {
        let mut buf = image::RgbaImage::new(192, 96);
        for (x, y, px) in buf.enumerate_pixels_mut() {
            let r = ((x as u16 * 2 + phase as u16 * 50) % 255) as u8;
            let g = ((y as u16 * 4 + phase as u16 * 35) % 255) as u8;
            let b = 210u8;
            *px = image::Rgba([r, g, b, 255]);
        }
        if let Ok(frame) = encode_preview_frame(&DynamicImage::ImageRgba8(buf), true) {
            frames.push(frame);
        }
    }
    DecodedMedia {
        url: url.to_string(),
        frames,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_png_bytes_into_kitty_png_and_half_blocks() {
        let mut raw_png = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut raw_png, 8, 8);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut w = enc.write_header().unwrap();
            w.write_image_data(&vec![128u8; 8 * 8 * 4]).unwrap();
        }
        let decoded = decode_media_bytes("https://example.com/a.png", "a.png", false, &raw_png)
            .unwrap();
        assert_eq!(decoded.frames.len(), 1);
        assert_eq!(&decoded.frames[0].png_bytes[..8], b"\x89PNG\r\n\x1a\n");
        assert!(!decoded.frames[0].half_block_rows.is_empty());
    }

    #[test]
    fn generates_demo_animated_gif_frames() {
        let demo = demo_animated_preview("demo://gif", "demo.gif");
        assert_eq!(demo.frames.len(), 4);
    }
}
