use std::ffi::c_int;
use std::ptr::NonNull;
use std::sync::Arc;

use anyhow::{Result, anyhow};
use libloading::{Library, Symbol};

pub const OPUS_SAMPLE_RATE: i32 = 48_000;
pub const OPUS_CHANNELS: i32 = 2;
/// 20ms frame at 48kHz = 960 samples per channel.
pub const OPUS_FRAME_SAMPLES: usize = 960;
pub const OPUS_FRAME_PCM_LEN: usize = OPUS_FRAME_SAMPLES * (OPUS_CHANNELS as usize);
const OPUS_APPLICATION_VOIP: c_int = 2048;

#[repr(C)]
struct OpusEncoderRaw {
    _private: [u8; 0],
}

#[repr(C)]
struct OpusDecoderRaw {
    _private: [u8; 0],
}

type FnEncoderCreate = unsafe extern "C" fn(i32, c_int, c_int, *mut c_int) -> *mut OpusEncoderRaw;
type FnEncode = unsafe extern "C" fn(*mut OpusEncoderRaw, *const i16, c_int, *mut u8, i32) -> i32;
type FnEncoderDestroy = unsafe extern "C" fn(*mut OpusEncoderRaw);

type FnDecoderCreate = unsafe extern "C" fn(i32, c_int, *mut c_int) -> *mut OpusDecoderRaw;
type FnDecode =
    unsafe extern "C" fn(*mut OpusDecoderRaw, *const u8, i32, *mut i16, c_int, c_int) -> c_int;
type FnDecoderDestroy = unsafe extern "C" fn(*mut OpusDecoderRaw);

/// Dynamically loaded `libopus` handle so `rustcord` builds without `-devel`
/// headers or `cmake` while using the system's native `libopus.so.0` at runtime.
pub struct OpusLib {
    lib: Arc<Library>,
}

impl OpusLib {
    pub fn load() -> Result<Self> {
        let candidates = [
            "libopus.so.0",
            "libopus.so",
            "/usr/lib64/libopus.so.0",
            "/usr/lib/x86_64-linux-gnu/libopus.so.0",
            "libopus.0.dylib",
            "libopus.dylib",
        ];

        for candidate in candidates {
            if let Ok(lib) = unsafe { Library::new(candidate) } {
                return Ok(Self { lib: Arc::new(lib) });
            }
        }
        Err(anyhow!(
            "system libopus shared library not found (install opus runtime library)"
        ))
    }

    pub fn create_encoder(&self) -> Result<OpusEncoder> {
        let mut err: c_int = 0;
        let ptr = unsafe {
            let create: Symbol<FnEncoderCreate> = self.lib.get(b"opus_encoder_create\0")?;
            create(
                OPUS_SAMPLE_RATE,
                OPUS_CHANNELS,
                OPUS_APPLICATION_VOIP,
                &mut err,
            )
        };
        if err != 0 {
            return Err(anyhow!("opus_encoder_create failed with code {err}"));
        }
        let raw = NonNull::new(ptr).ok_or_else(|| anyhow!("opus_encoder_create returned null"))?;
        Ok(OpusEncoder {
            lib: Arc::clone(&self.lib),
            raw,
        })
    }

    pub fn create_decoder(&self) -> Result<OpusDecoder> {
        let mut err: c_int = 0;
        let ptr = unsafe {
            let create: Symbol<FnDecoderCreate> = self.lib.get(b"opus_decoder_create\0")?;
            create(OPUS_SAMPLE_RATE, OPUS_CHANNELS, &mut err)
        };
        if err != 0 {
            return Err(anyhow!("opus_decoder_create failed with code {err}"));
        }
        let raw = NonNull::new(ptr).ok_or_else(|| anyhow!("opus_decoder_create returned null"))?;
        Ok(OpusDecoder {
            lib: Arc::clone(&self.lib),
            raw,
        })
    }
}

pub struct OpusEncoder {
    lib: Arc<Library>,
    raw: NonNull<OpusEncoderRaw>,
}

unsafe impl Send for OpusEncoder {}

impl OpusEncoder {
    pub fn encode(&mut self, pcm: &[i16]) -> Result<Vec<u8>> {
        if pcm.len() != OPUS_FRAME_PCM_LEN {
            return Err(anyhow!(
                "expected {OPUS_FRAME_PCM_LEN} PCM samples, got {}",
                pcm.len()
            ));
        }
        let mut out = vec![0u8; 4000];
        let written = unsafe {
            let encode_fn: Symbol<FnEncode> = self.lib.get(b"opus_encode\0")?;
            encode_fn(
                self.raw.as_ptr(),
                pcm.as_ptr(),
                OPUS_FRAME_SAMPLES as c_int,
                out.as_mut_ptr(),
                out.len() as i32,
            )
        };
        if written < 0 {
            return Err(anyhow!("opus_encode failed with code {written}"));
        }
        out.truncate(written as usize);
        Ok(out)
    }
}

impl Drop for OpusEncoder {
    fn drop(&mut self) {
        unsafe {
            if let Ok(destroy) = self.lib.get::<FnEncoderDestroy>(b"opus_encoder_destroy\0") {
                destroy(self.raw.as_ptr());
            }
        }
    }
}

pub struct OpusDecoder {
    lib: Arc<Library>,
    raw: NonNull<OpusDecoderRaw>,
}

unsafe impl Send for OpusDecoder {}

impl OpusDecoder {
    pub fn decode(&mut self, packet: &[u8]) -> Result<Vec<i16>> {
        let mut pcm = vec![0i16; OPUS_FRAME_PCM_LEN];
        let decoded_samples = unsafe {
            let decode_fn: Symbol<FnDecode> = self.lib.get(b"opus_decode\0")?;
            decode_fn(
                self.raw.as_ptr(),
                packet.as_ptr(),
                packet.len() as i32,
                pcm.as_mut_ptr(),
                OPUS_FRAME_SAMPLES as c_int,
                0,
            )
        };
        if decoded_samples < 0 {
            return Err(anyhow!("opus_decode failed with code {decoded_samples}"));
        }
        pcm.truncate((decoded_samples as usize) * (OPUS_CHANNELS as usize));
        Ok(pcm)
    }
}

impl Drop for OpusDecoder {
    fn drop(&mut self) {
        unsafe {
            if let Ok(destroy) = self.lib.get::<FnDecoderDestroy>(b"opus_decoder_destroy\0") {
                destroy(self.raw.as_ptr());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opus_encode_decode_roundtrip_if_system_lib_present() {
        let Ok(lib) = OpusLib::load() else {
            return;
        };
        let mut enc = lib.create_encoder().unwrap();
        let mut dec = lib.create_decoder().unwrap();

        let mut pcm = vec![0i16; OPUS_FRAME_PCM_LEN];
        for i in 0..OPUS_FRAME_SAMPLES {
            let sample = ((i as f32 * 440.0 * std::f32::consts::TAU / 48000.0).sin() * 8000.0)
                as i16;
            pcm[i * 2] = sample;
            pcm[i * 2 + 1] = sample;
        }

        let packet = enc.encode(&pcm).unwrap();
        assert!(!packet.is_empty());
        let decoded = dec.decode(&packet).unwrap();
        assert_eq!(decoded.len(), OPUS_FRAME_PCM_LEN);
    }
}
