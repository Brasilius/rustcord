use std::process::Stdio;

use anyhow::{Context, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

use crate::voice::opus::OPUS_FRAME_PCM_LEN;

/// 960 stereo i16 samples = 3840 bytes per 20ms audio frame.
pub const PCM_FRAME_BYTES: usize = OPUS_FRAME_PCM_LEN * 2;

/// Low-latency 48kHz stereo PCM microphone capture via PulseAudio / PipeWire (`parec`).
pub struct AudioCapture {
    _child: Child,
    stdout: ChildStdout,
}

impl AudioCapture {
    pub fn start(device_id: Option<&str>) -> Result<Self> {
        let mut cmd = Command::new("parec");
        cmd.args([
            "--format=s16le",
            "--rate=48000",
            "--channels=2",
            "--latency-msec=20",
        ]);
        if let Some(dev) = device_id.filter(|d| !d.is_empty() && *d != "default") {
            cmd.arg(format!("--device={dev}"));
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);

        let mut child = cmd
            .spawn()
            .context("failed to spawn parec for microphone capture")?;
        let stdout = child
            .stdout
            .take()
            .context("parec stdout unavailable")?;
        Ok(Self {
            _child: child,
            stdout,
        })
    }

    pub async fn read_frame(&mut self, pcm_out: &mut [i16]) -> Result<()> {
        let mut raw = [0u8; PCM_FRAME_BYTES];
        self.stdout.read_exact(&mut raw).await?;
        for (dst, chunk) in pcm_out.iter_mut().zip(raw.chunks_exact(2)) {
            *dst = i16::from_le_bytes([chunk[0], chunk[1]]);
        }
        Ok(())
    }
}

/// Low-latency 48kHz stereo PCM speaker playback via PulseAudio / PipeWire (`paplay`).
pub struct AudioPlayback {
    _child: Child,
    stdin: ChildStdin,
}

impl AudioPlayback {
    pub fn start(device_id: Option<&str>) -> Result<Self> {
        let mut cmd = Command::new("paplay");
        cmd.args([
            "--raw",
            "--format=s16le",
            "--rate=48000",
            "--channels=2",
            "--latency-msec=20",
        ]);
        if let Some(dev) = device_id.filter(|d| !d.is_empty() && *d != "default") {
            cmd.arg(format!("--device={dev}"));
        }
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);

        let mut child = cmd
            .spawn()
            .context("failed to spawn paplay for speaker playback")?;
        let stdin = child.stdin.take().context("paplay stdin unavailable")?;
        Ok(Self {
            _child: child,
            stdin,
        })
    }

    pub async fn write_frame(&mut self, pcm: &[i16]) -> Result<()> {
        let mut raw = Vec::with_capacity(pcm.len() * 2);
        for &sample in pcm {
            raw.extend_from_slice(&sample.to_le_bytes());
        }
        self.stdin.write_all(&raw).await?;
        Ok(())
    }
}

/// Computes root-mean-square voice activity energy to gate silence cleanly.
pub fn frame_rms(pcm: &[i16]) -> f32 {
    if pcm.is_empty() {
        return 0.0;
    }
    let sum: f64 = pcm.iter().map(|&s| (s as f64) * (s as f64)).sum();
    (sum / pcm.len() as f64).sqrt() as f32
}

/// Scales signed 16-bit PCM samples by `gain_pct` (0% = mute, 100% = unity, 200% = 2x boost)
/// with clamping to prevent wrap-around distortion.
pub fn apply_gain_pcm(pcm: &mut [i16], gain_pct: u16) {
    if gain_pct == 100 {
        return;
    }
    if gain_pct == 0 {
        pcm.fill(0);
        return;
    }
    let factor = (gain_pct.min(200) as f32) / 100.0;
    for sample in pcm.iter_mut() {
        let scaled = (*sample as f32 * factor).clamp(i16::MIN as f32, i16::MAX as f32);
        *sample = scaled as i16;
    }
}

/// Maps PCM RMS energy to a smooth `0.0..=1.0` meter reading for UI audio indicators.
pub fn normalized_audio_level(rms: f32) -> f32 {
    if rms <= 40.0 {
        return 0.0;
    }
    ((rms - 40.0) / 5000.0).clamp(0.0, 1.0).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gain_scaling_mutes_attenuates_and_clamps() {
        let mut buf = vec![1000i16, -1000, 25000, -25000];
        apply_gain_pcm(&mut buf, 50);
        assert_eq!(buf, vec![500, -500, 12500, -12500]);

        let mut boost = vec![20000i16, -20000];
        apply_gain_pcm(&mut boost, 200);
        assert_eq!(boost, vec![i16::MAX, i16::MIN]);

        apply_gain_pcm(&mut boost, 0);
        assert_eq!(boost, vec![0, 0]);
    }

    #[test]
    fn audio_level_meter_stays_within_unit_interval() {
        assert_eq!(normalized_audio_level(0.0), 0.0);
        assert!(normalized_audio_level(800.0) > 0.2);
        assert_eq!(normalized_audio_level(30000.0), 1.0);
    }
}
