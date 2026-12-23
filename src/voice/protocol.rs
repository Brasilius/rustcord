use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::num::NonZeroU16;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use davey::{
    DAVE_PROTOCOL_VERSION, DaveSession, MediaType, OPUS_SILENCE_PACKET, ProposalsOperationType,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tracing::{debug, info, warn};

use crate::discord::{DISCORD_ORIGIN, DISCORD_USER_AGENT};
use crate::model::AppEvent;
use crate::voice::audio::{
    AudioCapture, AudioPlayback, apply_gain_pcm, frame_rms, normalized_audio_level,
};
use crate::voice::opus::{OPUS_FRAME_PCM_LEN, OPUS_FRAME_SAMPLES, OpusDecoder, OpusLib};

const MODE_XCHACHA20_RTPSIZE: &str = "aead_xchacha20_poly1305_rtpsize";
const RTP_PAYLOAD_TYPE_OPUS: u8 = 0x78;

// Discord Voice Gateway v8 DAVE binary opcodes
const OP_DAVE_MLS_EXTERNAL_SENDER: u8 = 25;
const OP_DAVE_MLS_KEY_PACKAGE: u8 = 26;
const OP_DAVE_MLS_PROPOSALS: u8 = 27;
const OP_DAVE_MLS_COMMIT_WELCOME: u8 = 28;
const OP_DAVE_MLS_ANNOUNCE_COMMIT_TRANSITION: u8 = 29;
const OP_DAVE_MLS_WELCOME: u8 = 30;

#[derive(Debug, Clone)]
pub struct VoiceSessionConfig {
    pub guild_id: String,
    pub channel_id: String,
    pub channel_name: String,
    pub user_id: String,
    pub session_id: String,
    pub token: String,
    pub endpoint: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveAudioDevices {
    pub input_id: String,
    pub output_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioLevels {
    pub input_volume_pct: u16,
    pub output_volume_pct: u16,
}

impl Default for AudioLevels {
    fn default() -> Self {
        Self {
            input_volume_pct: 100,
            output_volume_pct: 100,
        }
    }
}

enum OutgoingWs {
    Text(String),
    Binary(Vec<u8>),
    Pong(Vec<u8>),
}

/// Shared DAVE E2EE state synchronized between the Voice Gateway signaling loop
/// and the bidirectional UDP Opus audio loops.
struct SharedDave {
    session: Option<DaveSession>,
    protocol_version: u16,
    pending_external_sender: Option<Vec<u8>>,
    user_id: u64,
    channel_id: u64,
}

impl SharedDave {
    fn new(user_id: u64, channel_id: u64) -> Self {
        Self {
            session: None,
            protocol_version: 0,
            pending_external_sender: None,
            user_id,
            channel_id,
        }
    }

    fn init_for_version(&mut self, version: u16) -> Result<Option<Vec<u8>>> {
        self.protocol_version = version;
        let Some(nz_ver) = NonZeroU16::new(version) else {
            if let Some(sess) = self.session.as_mut() {
                let _ = sess.reset();
                sess.set_passthrough_mode(true, Some(24));
            }
            return Ok(None);
        };

        if let Some(sess) = self.session.as_mut() {
            sess.reinit(nz_ver, self.user_id, self.channel_id, None)
                .map_err(|e| anyhow!("DAVE reinit failed: {e:?}"))?;
        } else {
            let mut sess = DaveSession::new(nz_ver, self.user_id, self.channel_id, None)
                .map_err(|e| anyhow!("DAVE init failed: {e:?}"))?;
            if let Some(ext) = self.pending_external_sender.as_deref() {
                sess.set_external_sender(ext)
                    .map_err(|e| anyhow!("DAVE set_external_sender failed: {e:?}"))?;
            }
            self.session = Some(sess);
        }

        let kp = self
            .session
            .as_mut()
            .expect("DAVE session initialized")
            .create_key_package()
            .map_err(|e| anyhow!("DAVE create_key_package failed: {e:?}"))?;
        Ok(Some(kp))
    }

    fn set_external_sender(&mut self, data: &[u8]) -> Result<()> {
        self.pending_external_sender = Some(data.to_vec());
        if let Some(sess) = self.session.as_mut() {
            sess.set_external_sender(data)
                .map_err(|e| anyhow!("DAVE set_external_sender failed: {e:?}"))?;
        }
        Ok(())
    }
}

/// Builds a client-to-server Voice Gateway v8 binary frame: `[opcode: u8][payload...]`.
pub fn build_dave_binary_frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(1 + payload.len());
    out.push(opcode);
    out.extend_from_slice(payload);
    out
}

/// Parses a server-to-client Voice Gateway v8 binary frame: `[seq: u16 BE][opcode: u8][body...]`.
pub fn parse_dave_binary_frame(bytes: &[u8]) -> Result<(u16, u8, &[u8])> {
    if bytes.len() < 3 {
        return Err(anyhow!("binary voice frame too short ({} bytes)", bytes.len()));
    }
    let seq = u16::from_be_bytes([bytes[0], bytes[1]]);
    let opcode = bytes[2];
    Ok((seq, opcode, &bytes[3..]))
}

/// Builds the 74-byte Discord UDP IP Discovery request packet.
pub fn build_ip_discovery_packet(ssrc: u32) -> [u8; 74] {
    let mut pkt = [0u8; 74];
    pkt[0..2].copy_from_slice(&1u16.to_be_bytes());
    pkt[2..4].copy_from_slice(&70u16.to_be_bytes());
    pkt[4..8].copy_from_slice(&ssrc.to_be_bytes());
    pkt
}

/// Parses the 74-byte Discord UDP IP Discovery response packet -> `(external_ip, external_port)`.
pub fn parse_ip_discovery_response(buf: &[u8]) -> Result<(String, u16)> {
    if buf.len() < 74 {
        return Err(anyhow!("IP discovery response too short: {} bytes", buf.len()));
    }
    let pkt_type = u16::from_be_bytes([buf[0], buf[1]]);
    if pkt_type != 2 {
        return Err(anyhow!("unexpected IP discovery packet type {pkt_type}"));
    }
    let ip_slice = &buf[8..72];
    let nul_pos = ip_slice.iter().position(|&b| b == 0).unwrap_or(ip_slice.len());
    let ip = std::str::from_utf8(&ip_slice[..nul_pos])
        .context("invalid UTF-8 in IP discovery address")?
        .to_string();
    let port = u16::from_be_bytes([buf[72], buf[73]]);
    Ok((ip, port))
}

/// Encrypts an audio frame using Discord's `aead_xchacha20_poly1305_rtpsize` mode:
/// `[12-byte RTP header (AAD)] || [ciphertext + 16-byte tag] || [4-byte BE nonce counter]`.
pub fn encrypt_rtp_xchacha20_rtpsize(
    key: &[u8; 32],
    seq: u16,
    timestamp: u32,
    ssrc: u32,
    nonce_counter: u32,
    audio_payload: &[u8],
) -> Result<Vec<u8>> {
    let mut header = [0u8; 12];
    header[0] = 0x80; // RTP v2, no padding, no extension, 0 CSRCs
    header[1] = RTP_PAYLOAD_TYPE_OPUS;
    header[2..4].copy_from_slice(&seq.to_be_bytes());
    header[4..8].copy_from_slice(&timestamp.to_be_bytes());
    header[8..12].copy_from_slice(&ssrc.to_be_bytes());

    let nonce_suffix = nonce_counter.to_be_bytes();
    let mut full_nonce = [0u8; 24];
    full_nonce[0..4].copy_from_slice(&nonce_suffix);

    let cipher = XChaCha20Poly1305::new(key.into());
    let ciphertext = cipher
        .encrypt(
            XNonce::from_slice(&full_nonce),
            Payload {
                msg: audio_payload,
                aad: &header,
            },
        )
        .map_err(|_| anyhow!("XChaCha20-Poly1305 encryption failed"))?;

    let mut packet = Vec::with_capacity(header.len() + ciphertext.len() + 4);
    packet.extend_from_slice(&header);
    packet.extend_from_slice(&ciphertext);
    packet.extend_from_slice(&nonce_suffix);
    Ok(packet)
}

/// Decrypts an incoming `aead_xchacha20_poly1305_rtpsize` UDP packet -> `(ssrc, payload_bytes)`.
pub fn decrypt_rtp_xchacha20_rtpsize(key: &[u8; 32], packet: &[u8]) -> Result<(u32, Vec<u8>)> {
    if packet.len() < 32 {
        return Err(anyhow!("RTP packet too short"));
    }

    let first_byte = packet[0];
    let version = first_byte >> 6;
    if version != 2 {
        return Err(anyhow!("unsupported RTP version {version}"));
    }

    // Ignore RTCP packets (payload types 200..204)
    let pt = packet[1] & 0x7F;
    if (72..=76).contains(&pt) {
        return Err(anyhow!("RTCP control packet"));
    }

    let has_extension = (first_byte & 0x10) != 0;
    let csrc_count = (first_byte & 0x0F) as usize;
    let ssrc = u32::from_be_bytes([packet[8], packet[9], packet[10], packet[11]]);

    let mut aad_len = 12 + csrc_count * 4;
    let mut ext_body_words = 0usize;
    if has_extension {
        if packet.len() < aad_len + 4 + 20 {
            return Err(anyhow!("truncated RTP header extension"));
        }
        ext_body_words = u16::from_be_bytes([packet[aad_len + 2], packet[aad_len + 3]]) as usize;
        aad_len += 4;
    }

    let suffix_start = packet.len() - 4;
    if aad_len >= suffix_start {
        return Err(anyhow!("invalid RTP AAD length"));
    }

    let aad = &packet[..aad_len];
    let ciphertext = &packet[aad_len..suffix_start];
    let nonce_suffix = &packet[suffix_start..];

    let mut full_nonce = [0u8; 24];
    full_nonce[0..4].copy_from_slice(nonce_suffix);

    let cipher = XChaCha20Poly1305::new(key.into());
    let mut plaintext = cipher
        .decrypt(
            XNonce::from_slice(&full_nonce),
            Payload {
                msg: ciphertext,
                aad,
            },
        )
        .map_err(|_| anyhow!("XChaCha20-Poly1305 decryption failed"))?;

    let ext_body_bytes = ext_body_words * 4;
    if has_extension {
        if plaintext.len() < ext_body_bytes {
            return Err(anyhow!("decrypted payload shorter than RTP extension body"));
        }
        plaintext.drain(..ext_body_bytes);
    }

    Ok((ssrc, plaintext))
}

/// Runs a full Discord Voice Gateway v8 + DAVE E2EE + encrypted UDP audio session until cancelled.
pub async fn run_voice_session(
    cfg: VoiceSessionConfig,
    muted: Arc<AtomicBool>,
    deafened: Arc<AtomicBool>,
    mut device_rx: watch::Receiver<ActiveAudioDevices>,
    levels_rx: watch::Receiver<AudioLevels>,
    event_tx: mpsc::UnboundedSender<AppEvent>,
) {
    match run_voice_inner(&cfg, muted, deafened, &mut device_rx, levels_rx, &event_tx).await {
        Ok(()) => {
            info!(channel = %cfg.channel_name, "voice session ended");
            let _ = event_tx.send(AppEvent::VoiceDisconnected(None));
        }
        Err(err) => {
            let detail = format!("{err:#}");
            warn!(error = %detail, "voice session terminated");
            let _ = event_tx.send(AppEvent::VoiceDisconnected(Some(detail)));
        }
    }
}

/// Builds the Voice Gateway v8 WebSocket URL from Discord's `VOICE_SERVER_UPDATE` endpoint.
pub fn build_voice_ws_url(endpoint: &str) -> String {
    let clean = endpoint
        .trim_start_matches("wss://")
        .trim_start_matches("https://")
        .trim_end_matches('/');
    if clean.contains('?') {
        format!("wss://{clean}&v=8")
    } else if clean.contains('/') {
        format!("wss://{clean}?v=8")
    } else {
        format!("wss://{clean}/?v=8")
    }
}

async fn run_voice_inner(
    cfg: &VoiceSessionConfig,
    muted: Arc<AtomicBool>,
    deafened: Arc<AtomicBool>,
    device_rx: &mut watch::Receiver<ActiveAudioDevices>,
    levels_rx: watch::Receiver<AudioLevels>,
    event_tx: &mpsc::UnboundedSender<AppEvent>,
) -> Result<()> {
    let ws_url = build_voice_ws_url(&cfg.endpoint);
    info!(url = %ws_url, channel = %cfg.channel_name, "connecting to Discord Voice Gateway v8");

    let mut request = ws_url
        .as_str()
        .into_client_request()
        .context("invalid voice gateway URL")?;
    request
        .headers_mut()
        .insert("Origin", HeaderValue::from_static(DISCORD_ORIGIN));
    request
        .headers_mut()
        .insert("User-Agent", HeaderValue::from_static(DISCORD_USER_AGENT));

    let (ws_stream, _) = connect_async(request)
        .await
        .context("failed to connect to Discord Voice Gateway")?;
    let (mut ws_sink, mut ws_read) = ws_stream.split();

    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<OutgoingWs>();
    let writer = tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            let ws_msg = match msg {
                OutgoingWs::Text(t) => WsMessage::Text(t.into()),
                OutgoingWs::Binary(b) => WsMessage::Binary(b.into()),
                OutgoingWs::Pong(p) => WsMessage::Pong(p.into()),
            };
            if ws_sink.send(ws_msg).await.is_err() {
                break;
            }
        }
    });

    let user_id_u64: u64 = cfg.user_id.parse().unwrap_or(0);
    let channel_id_u64: u64 = cfg.channel_id.parse().unwrap_or(0);

    let last_seq = Arc::new(AtomicI64::new(-1));
    let dave = Arc::new(Mutex::new(SharedDave::new(user_id_u64, channel_id_u64)));
    let ssrc_to_user: Arc<RwLock<HashMap<u32, u64>>> = Arc::new(RwLock::new(HashMap::new()));
    let mut connected_users: HashSet<u64> = HashSet::new();
    if user_id_u64 != 0 {
        connected_users.insert(user_id_u64);
    }

    let mut heartbeat_handle: Option<tokio::task::JoinHandle<()>> = None;
    let mut audio_handles: Vec<tokio::task::JoinHandle<()>> = Vec::new();
    let mut udp_socket: Option<Arc<UdpSocket>> = None;
    let mut local_ssrc: u32 = 0;
    let mut identified = false;

    let local_level_bits = Arc::new(AtomicU32::new(0));
    let local_speaking_flag = Arc::new(AtomicBool::new(false));
    let remote_level_bits = Arc::new(AtomicU32::new(0));

    let session_result: Result<()> = async {
        while let Some(frame) = ws_read.next().await {
            let frame = frame.context("voice WebSocket frame error")?;
            match frame {
                WsMessage::Ping(data) => {
                    let _ = out_tx.send(OutgoingWs::Pong(data.to_vec()));
                }
                WsMessage::Close(close_frame) => {
                    if let Some(cf) = close_frame {
                        return Err(anyhow!(
                            "Voice Gateway closed ({}: {})",
                            u16::from(cf.code),
                            cf.reason
                        ));
                    }
                    return Err(anyhow!("Voice Gateway closed connection"));
                }
                WsMessage::Binary(bin) => {
                    let (seq, op, body) = parse_dave_binary_frame(&bin)?;
                    last_seq.store(seq as i64, Ordering::Relaxed);
                    handle_dave_binary(op, body, &dave, &out_tx);
                }
                WsMessage::Text(text) => {
                    let payload: Value = match serde_json::from_str(&text) {
                        Ok(v) => v,
                        Err(_) => continue,
                    };
                    if let Some(seq) = payload.get("seq").and_then(Value::as_i64) {
                        last_seq.store(seq, Ordering::Relaxed);
                    }
                    let op = payload.get("op").and_then(Value::as_u64).unwrap_or(999);
                    let d = payload.get("d").unwrap_or(&Value::Null);

                    match op {
                        8 => {
                            // Hello -> start Voice Gateway v8 heartbeat (op 3 with seq_ack) + Identify (op 0)
                            let interval_ms = d
                                .get("heartbeat_interval")
                                .and_then(Value::as_f64)
                                .unwrap_or(13750.0) as u64;
                            let hb_tx = out_tx.clone();
                            let hb_seq = Arc::clone(&last_seq);
                            if let Some(h) = heartbeat_handle.take() {
                                h.abort();
                            }
                            heartbeat_handle = Some(tokio::spawn(async move {
                                let mut ticker =
                                    tokio::time::interval(Duration::from_millis(interval_ms));
                                ticker.tick().await;
                                loop {
                                    ticker.tick().await;
                                    let nonce = SystemTime::now()
                                        .duration_since(UNIX_EPOCH)
                                        .map(|d| d.as_millis() as u64)
                                        .unwrap_or(1);
                                    let seq_ack = hb_seq.load(Ordering::Relaxed);
                                    let hb = json!({
                                        "op": 3,
                                        "d": {
                                            "t": nonce,
                                            "seq_ack": seq_ack
                                        }
                                    });
                                    if hb_tx.send(OutgoingWs::Text(hb.to_string())).is_err() {
                                        break;
                                    }
                                }
                            }));

                            if !identified {
                                identified = true;
                                let identify = json!({
                                    "op": 0,
                                    "d": {
                                        "server_id": cfg.guild_id,
                                        "user_id": cfg.user_id,
                                        "session_id": cfg.session_id,
                                        "token": cfg.token,
                                        "video": false,
                                        "max_dave_protocol_version": DAVE_PROTOCOL_VERSION
                                    }
                                });
                                let _ = out_tx.send(OutgoingWs::Text(identify.to_string()));
                            }
                        }
                        2 => {
                            // Voice Ready -> UDP IP Discovery -> Select Protocol (op 1)
                            let ssrc = d.get("ssrc").and_then(Value::as_u64).unwrap_or(0) as u32;
                            let ip = d.get("ip").and_then(Value::as_str).unwrap_or("");
                            let port = d.get("port").and_then(Value::as_u64).unwrap_or(0) as u16;
                            local_ssrc = ssrc;

                            let remote: SocketAddr = format!("{ip}:{port}")
                                .parse()
                                .context("invalid voice server UDP address")?;
                            let sock = UdpSocket::bind("0.0.0.0:0").await?;
                            sock.connect(remote).await?;

                            let req = build_ip_discovery_packet(ssrc);
                            sock.send(&req).await?;

                            let mut resp = [0u8; 128];
                            let n =
                                tokio::time::timeout(Duration::from_secs(5), sock.recv(&mut resp))
                                    .await
                                    .context("UDP IP discovery timed out")??;
                            let (ext_ip, ext_port) = parse_ip_discovery_response(&resp[..n])?;
                            debug!(%ext_ip, ext_port, ssrc, "voice UDP IP discovery succeeded");

                            udp_socket = Some(Arc::new(sock));

                            let select_protocol = json!({
                                "op": 1,
                                "d": {
                                    "protocol": "udp",
                                    "data": {
                                        "address": ext_ip,
                                        "port": ext_port,
                                        "mode": MODE_XCHACHA20_RTPSIZE
                                    }
                                }
                            });
                            let _ = out_tx.send(OutgoingWs::Text(select_protocol.to_string()));
                        }
                        4 => {
                            // Session Description -> secret_key + DAVE protocol initialization
                            let key_vec: Vec<u8> = d
                                .get("secret_key")
                                .and_then(Value::as_array)
                                .map(|arr| {
                                    arr.iter()
                                        .filter_map(|v| v.as_u64().map(|n| n as u8))
                                        .collect()
                                })
                                .unwrap_or_default();

                            if key_vec.len() != 32 {
                                return Err(anyhow!(
                                    "unexpected voice secret_key length: {}",
                                    key_vec.len()
                                ));
                            }
                            let mut key = [0u8; 32];
                            key.copy_from_slice(&key_vec);

                            let dave_ver = d
                                .get("dave_protocol_version")
                                .and_then(Value::as_u64)
                                .unwrap_or(0) as u16;
                            info!(
                                dave_protocol_version = dave_ver,
                                channel = %cfg.channel_name,
                                "voice session description received"
                            );

                            if dave_ver > 0 {
                                let kp = {
                                    let mut guard = dave.lock().unwrap();
                                    guard.init_for_version(dave_ver)
                                };
                                match kp {
                                    Ok(Some(key_package)) => {
                                        let _ = out_tx.send(OutgoingWs::Binary(
                                            build_dave_binary_frame(
                                                OP_DAVE_MLS_KEY_PACKAGE,
                                                &key_package,
                                            ),
                                        ));
                                    }
                                    Ok(None) => {}
                                    Err(err) => warn!(error = %err, "DAVE initialization error"),
                                }
                            }

                            let _ = event_tx.send(AppEvent::VoiceConnected {
                                guild_id: cfg.guild_id.clone(),
                                channel_id: cfg.channel_id.clone(),
                                channel_name: cfg.channel_name.clone(),
                            });

                            if let Some(sock) = udp_socket.clone() {
                                for h in audio_handles.drain(..) {
                                    h.abort();
                                }

                                // Send initial 5 silence frames so NAT opens inbound UDP path immediately.
                                send_initial_silence_burst(&sock, &key, local_ssrc).await;

                                // Periodic audio telemetry so chat displays real TX/RX audio meters.
                                let meter_tx = event_tx.clone();
                                let meter_local = Arc::clone(&local_level_bits);
                                let meter_speaking = Arc::clone(&local_speaking_flag);
                                let meter_remote = Arc::clone(&remote_level_bits);
                                audio_handles.push(tokio::spawn(async move {
                                    let mut ticker =
                                        tokio::time::interval(Duration::from_millis(120));
                                    loop {
                                        ticker.tick().await;
                                        let local_lvl =
                                            f32::from_bits(meter_local.load(Ordering::Relaxed));
                                        let local_spk = meter_speaking.load(Ordering::Relaxed);
                                        let remote_raw =
                                            f32::from_bits(meter_remote.load(Ordering::Relaxed));
                                        // Gentle decay for remote RX meter between packets
                                        let decayed = (remote_raw * 0.65).max(0.0);
                                        meter_remote.store(
                                            if decayed < 0.02 { 0 } else { decayed.to_bits() },
                                            Ordering::Relaxed,
                                        );
                                        if meter_tx
                                            .send(AppEvent::VoiceAudioTelemetry {
                                                local_level: local_lvl,
                                                local_speaking: local_spk,
                                                remote_level: remote_raw,
                                            })
                                            .is_err()
                                        {
                                            break;
                                        }
                                    }
                                }));

                                match OpusLib::load() {
                                    Ok(opus_lib) => {
                                        let tx_handle = spawn_capture_sender(
                                            Arc::clone(&sock),
                                            key,
                                            local_ssrc,
                                            Arc::clone(&muted),
                                            Arc::clone(&dave),
                                            out_tx.clone(),
                                            device_rx.clone(),
                                            levels_rx.clone(),
                                            Arc::clone(&local_level_bits),
                                            Arc::clone(&local_speaking_flag),
                                            opus_lib,
                                        );
                                        audio_handles.push(tx_handle);

                                        if let Ok(rx_opus) = OpusLib::load() {
                                            let rx_handle = spawn_udp_receiver(
                                                sock,
                                                key,
                                                Arc::clone(&deafened),
                                                Arc::clone(&dave),
                                                Arc::clone(&ssrc_to_user),
                                                device_rx.clone(),
                                                levels_rx.clone(),
                                                Arc::clone(&remote_level_bits),
                                                rx_opus,
                                            );
                                            audio_handles.push(rx_handle);
                                        }
                                    }
                                    Err(err) => {
                                        let _ = event_tx.send(AppEvent::StatusNotice(format!(
                                            "Voice connected (signaling only: {err})"
                                        )));
                                    }
                                }
                            }
                        }
                        5 => {
                            // Speaking event -> update SSRC -> user_id map (needed for DAVE decryption!)
                            if let Some(user_id) = d.get("user_id").and_then(Value::as_str) {
                                if let (Some(ssrc), Ok(uid_u64)) =
                                    (d.get("ssrc").and_then(Value::as_u64), user_id.parse::<u64>())
                                {
                                    ssrc_to_user.write().unwrap().insert(ssrc as u32, uid_u64);
                                }
                                let speaking_flags =
                                    d.get("speaking").and_then(Value::as_u64).unwrap_or(0);
                                let _ = event_tx.send(AppEvent::VoiceSpeaking {
                                    user_id: user_id.to_string(),
                                    speaking: speaking_flags != 0,
                                });
                            }
                        }
                        11 => {
                            // Clients Connect
                            if let Some(ids) = d.get("user_ids").and_then(Value::as_array) {
                                for uid in ids
                                    .iter()
                                    .filter_map(Value::as_str)
                                    .filter_map(|s| s.parse::<u64>().ok())
                                {
                                    connected_users.insert(uid);
                                }
                            }
                        }
                        12 => {
                            // Video / Media SSRC mapping (sometimes carries audio_ssrc + user_id)
                            if let (Some(uid_str), Some(ssrc)) = (
                                d.get("user_id").and_then(Value::as_str),
                                d.get("audio_ssrc").and_then(Value::as_u64),
                            ) {
                                if let Ok(uid_u64) = uid_str.parse::<u64>() {
                                    if ssrc != 0 {
                                        ssrc_to_user.write().unwrap().insert(ssrc as u32, uid_u64);
                                    }
                                }
                            }
                        }
                        13 => {
                            // Client Disconnect
                            if let Some(user_id) = d.get("user_id").and_then(Value::as_str) {
                                if let Ok(uid_u64) = user_id.parse::<u64>() {
                                    connected_users.remove(&uid_u64);
                                }
                                let _ = event_tx.send(AppEvent::VoiceSpeaking {
                                    user_id: user_id.to_string(),
                                    speaking: false,
                                });
                            }
                        }
                        21 => {
                            // DAVE Prepare Transition
                            let transition_id =
                                d.get("transition_id").and_then(Value::as_u64).unwrap_or(0) as u16;
                            let protocol_version = d
                                .get("protocol_version")
                                .and_then(Value::as_u64)
                                .unwrap_or(0) as u16;
                            let mut guard = dave.lock().unwrap();
                            guard.protocol_version = protocol_version;
                            if let Some(sess) = guard.session.as_mut() {
                                if let Err(err) =
                                    sess.prepare_transition(transition_id, protocol_version)
                                {
                                    warn!(error = ?err, transition_id, "DAVE prepare_transition failed");
                                }
                                if protocol_version == 0 {
                                    sess.set_passthrough_mode(true, Some(24));
                                }
                            }
                            if transition_id != 0 {
                                let ready = json!({
                                    "op": 23,
                                    "d": { "transition_id": transition_id }
                                });
                                let _ = out_tx.send(OutgoingWs::Text(ready.to_string()));
                            }
                        }
                        22 => {
                            // DAVE Execute Transition
                            let transition_id =
                                d.get("transition_id").and_then(Value::as_u64).unwrap_or(0) as u16;
                            let mut guard = dave.lock().unwrap();
                            let ver = guard.protocol_version;
                            if let Some(sess) = guard.session.as_mut() {
                                if let Err(err) = sess.execute_transition(transition_id) {
                                    warn!(error = ?err, transition_id, "DAVE execute_transition failed");
                                } else if ver > 0 {
                                    sess.set_passthrough_mode(false, Some(10));
                                }
                            }
                        }
                        24 => {
                            // DAVE Prepare Epoch
                            let epoch = d.get("epoch").and_then(Value::as_u64).unwrap_or(0);
                            let protocol_version = d
                                .get("protocol_version")
                                .and_then(Value::as_u64)
                                .unwrap_or(0) as u16;
                            if epoch == 1 {
                                let kp = {
                                    let mut guard = dave.lock().unwrap();
                                    guard.init_for_version(protocol_version)
                                };
                                match kp {
                                    Ok(Some(key_package)) => {
                                        let _ = out_tx.send(OutgoingWs::Binary(
                                            build_dave_binary_frame(
                                                OP_DAVE_MLS_KEY_PACKAGE,
                                                &key_package,
                                            ),
                                        ));
                                    }
                                    Ok(None) => {}
                                    Err(err) => warn!(error = %err, "DAVE prepare_epoch failed"),
                                }
                            }
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
    .await;

    for h in audio_handles {
        h.abort();
    }
    if let Some(h) = heartbeat_handle {
        h.abort();
    }
    writer.abort();
    session_result
}

fn handle_dave_binary(
    opcode: u8,
    body: &[u8],
    dave: &Arc<Mutex<SharedDave>>,
    out_tx: &mpsc::UnboundedSender<OutgoingWs>,
) {
    match opcode {
        OP_DAVE_MLS_EXTERNAL_SENDER => {
            let mut guard = dave.lock().unwrap();
            if let Err(err) = guard.set_external_sender(body) {
                warn!(error = %err, "failed to set DAVE external sender");
            }
        }
        OP_DAVE_MLS_PROPOSALS => {
            if body.len() < 2 {
                return;
            }
            let op_type = match body[0] {
                0 => ProposalsOperationType::APPEND,
                1 => ProposalsOperationType::REVOKE,
                other => {
                    warn!(op_type = other, "unknown DAVE proposals operation_type");
                    return;
                }
            };
            let proposals_bytes = &body[1..];
            let mut guard = dave.lock().unwrap();
            let Some(sess) = guard.session.as_mut() else {
                return;
            };
            match sess.process_proposals(op_type, proposals_bytes, None) {
                Ok(Some(cw)) => {
                    let mut payload = cw.commit;
                    if let Some(welcome) = cw.welcome {
                        payload.extend_from_slice(&welcome);
                    }
                    let _ = out_tx.send(OutgoingWs::Binary(build_dave_binary_frame(
                        OP_DAVE_MLS_COMMIT_WELCOME,
                        &payload,
                    )));
                }
                Ok(None) => {}
                Err(err) => warn!(error = ?err, "DAVE process_proposals failed"),
            }
        }
        OP_DAVE_MLS_ANNOUNCE_COMMIT_TRANSITION => {
            if body.len() < 2 {
                return;
            }
            let transition_id = u16::from_be_bytes([body[0], body[1]]);
            let commit_bytes = &body[2..];
            let mut guard = dave.lock().unwrap();
            let ver = guard.protocol_version;
            let result = guard
                .session
                .as_mut()
                .map(|s| s.process_commit(commit_bytes));

            match result {
                Some(Ok(true)) => {
                    if let Some(sess) = guard.session.as_mut() {
                        if let Err(err) = sess.prepare_transition(transition_id, ver) {
                            warn!(error = ?err, "DAVE prepare_transition after commit failed");
                        }
                    }
                    if transition_id != 0 {
                        let _ = out_tx.send(OutgoingWs::Text(
                            json!({ "op": 23, "d": { "transition_id": transition_id } })
                                .to_string(),
                        ));
                    }
                }
                Some(Ok(false)) | None => {}
                Some(Err(err)) => {
                    warn!(error = ?err, transition_id, "DAVE process_commit failed; requesting re-add");
                    send_invalid_commit_and_rekey(transition_id, &mut guard, out_tx);
                }
            }
        }
        OP_DAVE_MLS_WELCOME => {
            if body.len() < 2 {
                return;
            }
            let transition_id = u16::from_be_bytes([body[0], body[1]]);
            let welcome_bytes = &body[2..];
            let mut guard = dave.lock().unwrap();
            let ver = guard.protocol_version;
            let result = guard
                .session
                .as_mut()
                .map(|s| s.process_welcome(welcome_bytes, None));

            match result {
                Some(Ok(())) => {
                    if let Some(sess) = guard.session.as_mut() {
                        if let Err(err) = sess.prepare_transition(transition_id, ver) {
                            warn!(error = ?err, "DAVE prepare_transition after welcome failed");
                        }
                    }
                    if transition_id != 0 {
                        let _ = out_tx.send(OutgoingWs::Text(
                            json!({ "op": 23, "d": { "transition_id": transition_id } })
                                .to_string(),
                        ));
                    }
                }
                None => {}
                Some(Err(err)) => {
                    warn!(error = ?err, transition_id, "DAVE process_welcome failed; requesting re-add");
                    send_invalid_commit_and_rekey(transition_id, &mut guard, out_tx);
                }
            }
        }
        other => {
            debug!(opcode = other, len = body.len(), "ignoring unhandled binary voice opcode");
        }
    }
}

fn send_invalid_commit_and_rekey(
    transition_id: u16,
    guard: &mut SharedDave,
    out_tx: &mpsc::UnboundedSender<OutgoingWs>,
) {
    let _ = out_tx.send(OutgoingWs::Text(
        json!({ "op": 31, "d": { "transition_id": transition_id } }).to_string(),
    ));
    let ver = guard.protocol_version;
    if let Ok(Some(kp)) = guard.init_for_version(ver) {
        let _ = out_tx.send(OutgoingWs::Binary(build_dave_binary_frame(
            OP_DAVE_MLS_KEY_PACKAGE,
            &kp,
        )));
    }
}

async fn send_initial_silence_burst(sock: &UdpSocket, key: &[u8; 32], ssrc: u32) {
    for i in 0u16..5 {
        if let Ok(rtp) = encrypt_rtp_xchacha20_rtpsize(
            key,
            i,
            (i as u32) * (OPUS_FRAME_SAMPLES as u32),
            ssrc,
            i as u32 + 1,
            &OPUS_SILENCE_PACKET,
        ) {
            let _ = sock.send(&rtp).await;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_capture_sender(
    sock: Arc<UdpSocket>,
    key: [u8; 32],
    ssrc: u32,
    muted: Arc<AtomicBool>,
    dave: Arc<Mutex<SharedDave>>,
    ws_tx: mpsc::UnboundedSender<OutgoingWs>,
    mut device_rx: watch::Receiver<ActiveAudioDevices>,
    levels_rx: watch::Receiver<AudioLevels>,
    local_level_bits: Arc<AtomicU32>,
    local_speaking_flag: Arc<AtomicBool>,
    opus_lib: OpusLib,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let Ok(mut encoder) = opus_lib.create_encoder() else {
            return;
        };

        let mut active_input = device_rx.borrow().input_id.clone();
        let mut capture = AudioCapture::start(Some(&active_input)).ok();
        let mut pcm = vec![0i16; OPUS_FRAME_PCM_LEN];
        let mut seq: u16 = 5;
        let mut timestamp: u32 = 5 * (OPUS_FRAME_SAMPLES as u32);
        let mut nonce_counter: u32 = 10;
        let mut was_speaking = false;
        let mut silence_frames: u8 = 0;

        loop {
            if device_rx.has_changed().unwrap_or(false) {
                let next_input = device_rx.borrow_and_update().input_id.clone();
                if next_input != active_input {
                    active_input = next_input;
                    capture = AudioCapture::start(Some(&active_input)).ok();
                }
            }

            if muted.load(Ordering::Relaxed) {
                local_level_bits.store(0, Ordering::Relaxed);
                local_speaking_flag.store(false, Ordering::Relaxed);
                if was_speaking {
                    was_speaking = false;
                    let _ = ws_tx.send(OutgoingWs::Text(
                        json!({ "op": 5, "d": { "speaking": 0, "delay": 0, "ssrc": ssrc } })
                            .to_string(),
                    ));
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
                continue;
            }

            let Some(cap) = capture.as_mut() else {
                local_level_bits.store(0, Ordering::Relaxed);
                local_speaking_flag.store(false, Ordering::Relaxed);
                tokio::time::sleep(Duration::from_millis(250)).await;
                capture = AudioCapture::start(Some(&active_input)).ok();
                continue;
            };

            if cap.read_frame(&mut pcm).await.is_err() {
                capture = None;
                continue;
            }

            let input_gain_pct = levels_rx.borrow().input_volume_pct;
            apply_gain_pcm(&mut pcm, input_gain_pct);

            let energy = frame_rms(&pcm);
            let norm = normalized_audio_level(energy);
            local_level_bits.store(norm.to_bits(), Ordering::Relaxed);

            let is_voice = energy > 180.0 && input_gain_pct > 0;
            if is_voice {
                silence_frames = 0;
                if !was_speaking {
                    was_speaking = true;
                    let _ = ws_tx.send(OutgoingWs::Text(
                        json!({ "op": 5, "d": { "speaking": 1, "delay": 0, "ssrc": ssrc } })
                            .to_string(),
                    ));
                }
            } else if was_speaking {
                silence_frames = silence_frames.saturating_add(1);
                if silence_frames > 15 {
                    was_speaking = false;
                    let _ = ws_tx.send(OutgoingWs::Text(
                        json!({ "op": 5, "d": { "speaking": 0, "delay": 0, "ssrc": ssrc } })
                            .to_string(),
                    ));
                }
            }
            local_speaking_flag.store(was_speaking, Ordering::Relaxed);

            if was_speaking {
                if let Ok(opus_pkt) = encoder.encode(&pcm) {
                    let wire_payload = {
                        let mut guard = dave.lock().unwrap();
                        if guard.protocol_version > 0 {
                            match guard.session.as_mut() {
                                Some(sess) if sess.can_encrypt() => {
                                    match sess.encrypt_opus(&opus_pkt) {
                                        Ok(enc) => Some(enc.into_owned()),
                                        Err(_) => None,
                                    }
                                }
                                // Wait for MLS group keys before transmitting media in E2EE call.
                                _ => None,
                            }
                        } else {
                            Some(opus_pkt)
                        }
                    };

                    if let Some(payload) = wire_payload {
                        if let Ok(rtp) = encrypt_rtp_xchacha20_rtpsize(
                            &key,
                            seq,
                            timestamp,
                            ssrc,
                            nonce_counter,
                            &payload,
                        ) {
                            let _ = sock.send(&rtp).await;
                        }
                        seq = seq.wrapping_add(1);
                        timestamp = timestamp.wrapping_add(OPUS_FRAME_SAMPLES as u32);
                        nonce_counter = nonce_counter.wrapping_add(1);
                    }
                }
            }
        }
    })
}

#[allow(clippy::too_many_arguments)]
fn spawn_udp_receiver(
    sock: Arc<UdpSocket>,
    key: [u8; 32],
    deafened: Arc<AtomicBool>,
    dave: Arc<Mutex<SharedDave>>,
    ssrc_to_user: Arc<RwLock<HashMap<u32, u64>>>,
    mut device_rx: watch::Receiver<ActiveAudioDevices>,
    levels_rx: watch::Receiver<AudioLevels>,
    remote_level_bits: Arc<AtomicU32>,
    opus_lib: OpusLib,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut active_output = device_rx.borrow().output_id.clone();
        let mut playback = AudioPlayback::start(Some(&active_output)).ok();
        let mut decoders: HashMap<u32, OpusDecoder> = HashMap::new();
        let mut buf = [0u8; 2048];

        loop {
            if device_rx.has_changed().unwrap_or(false) {
                let next_output = device_rx.borrow_and_update().output_id.clone();
                if next_output != active_output {
                    active_output = next_output;
                    playback = AudioPlayback::start(Some(&active_output)).ok();
                }
            }

            let Ok(n) = sock.recv(&mut buf).await else {
                break;
            };
            if deafened.load(Ordering::Relaxed) {
                remote_level_bits.store(0, Ordering::Relaxed);
                continue;
            }
            let Ok((ssrc, transport_payload)) = decrypt_rtp_xchacha20_rtpsize(&key, &buf[..n])
            else {
                continue;
            };
            if transport_payload.is_empty() {
                continue;
            }

            let opus_data = if transport_payload.as_slice() == OPUS_SILENCE_PACKET {
                transport_payload
            } else {
                let mut guard = dave.lock().unwrap();
                if guard.protocol_version > 0 {
                    let Some(uid) = ssrc_to_user.read().unwrap().get(&ssrc).copied() else {
                        continue;
                    };
                    let Some(sess) = guard.session.as_mut() else {
                        continue;
                    };
                    match sess.decrypt(uid, MediaType::AUDIO, &transport_payload) {
                        Ok(plain) => plain,
                        Err(_) => continue,
                    }
                } else {
                    transport_payload
                }
            };

            let decoder = match decoders.entry(ssrc) {
                std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::hash_map::Entry::Vacant(v) => {
                    let Ok(dec) = opus_lib.create_decoder() else {
                        continue;
                    };
                    v.insert(dec)
                }
            };

            if let Ok(mut pcm) = decoder.decode(&opus_data) {
                let out_gain_pct = levels_rx.borrow().output_volume_pct;
                apply_gain_pcm(&mut pcm, out_gain_pct);
                let rx_lvl = normalized_audio_level(frame_rms(&pcm));
                let prev = f32::from_bits(remote_level_bits.load(Ordering::Relaxed));
                if rx_lvl > prev {
                    remote_level_bits.store(rx_lvl.to_bits(), Ordering::Relaxed);
                }

                if playback.is_none() {
                    playback = AudioPlayback::start(Some(&active_output)).ok();
                }
                if let Some(pb) = playback.as_mut() {
                    if pb.write_frame(&pcm).await.is_err() {
                        playback = None;
                    }
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ip_discovery_request_and_response_roundtrip() {
        let req = build_ip_discovery_packet(0x11223344);
        assert_eq!(req.len(), 74);
        assert_eq!(&req[0..2], &1u16.to_be_bytes());
        assert_eq!(&req[2..4], &70u16.to_be_bytes());
        assert_eq!(&req[4..8], &0x11223344u32.to_be_bytes());

        let mut resp = [0u8; 74];
        resp[0..2].copy_from_slice(&2u16.to_be_bytes());
        resp[2..4].copy_from_slice(&70u16.to_be_bytes());
        resp[4..8].copy_from_slice(&0x11223344u32.to_be_bytes());
        resp[8..17].copy_from_slice(b"198.51.10");
        resp[72..74].copy_from_slice(&50001u16.to_be_bytes());

        let (ip, port) = parse_ip_discovery_response(&resp).unwrap();
        assert_eq!(ip, "198.51.10");
        assert_eq!(port, 50001);
    }

    #[test]
    fn rtp_xchacha20_rtpsize_encrypt_decrypt_roundtrip() {
        let key = [0x42u8; 32];
        let opus = b"\xf8\xff\xfehello-opus-frame";
        let encrypted =
            encrypt_rtp_xchacha20_rtpsize(&key, 7, 960 * 7, 0xAABBCCDD, 123, opus).unwrap();
        let (ssrc, decrypted) = decrypt_rtp_xchacha20_rtpsize(&key, &encrypted).unwrap();
        assert_eq!(ssrc, 0xAABBCCDD);
        assert_eq!(decrypted, opus);
    }

    #[test]
    fn dave_binary_framing_roundtrip() {
        let client_frame = build_dave_binary_frame(OP_DAVE_MLS_KEY_PACKAGE, &[1, 2, 3]);
        assert_eq!(client_frame, vec![26, 1, 2, 3]);

        let server_frame = [0x00, 0x07, OP_DAVE_MLS_EXTERNAL_SENDER, 0xAA, 0xBB];
        let (seq, op, body) = parse_dave_binary_frame(&server_frame).unwrap();
        assert_eq!(seq, 7);
        assert_eq!(op, 25);
        assert_eq!(body, &[0xAA, 0xBB]);
    }

    #[test]
    fn voice_ws_url_handles_host_and_path_endpoints() {
        assert_eq!(
            build_voice_ws_url("us-east123.discord.media:443"),
            "wss://us-east123.discord.media:443/?v=8"
        );
        assert_eq!(
            build_voice_ws_url("snam.discord.media:443/1531680801421262882"),
            "wss://snam.discord.media:443/1531680801421262882?v=8"
        );
    }
}
