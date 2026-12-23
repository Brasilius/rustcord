use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD as BASE64, URL_SAFE_NO_PAD as BASE64_URL};
use futures_util::{SinkExt, StreamExt};
use rsa::pkcs8::EncodePublicKey;
use rsa::{Oaep, RsaPrivateKey, RsaPublicKey};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tracing::{debug, warn};

use crate::discord::captcha::{BrowserCaptchaServer, CaptchaChallenge, open_in_browser};
use crate::discord::{
    DISCORD_API_BASE, DISCORD_ORIGIN, DISCORD_REMOTE_AUTH_URL, DISCORD_USER_AGENT,
    super_properties_base64,
};
use crate::model::{AppEvent, AuthState};

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum RemoteAuthPayload {
    Hello {
        heartbeat_interval: u64,
        #[allow(dead_code)]
        timeout_ms: Option<u64>,
    },
    NonceProof {
        encrypted_nonce: String,
    },
    PendingRemoteInit {
        fingerprint: String,
    },
    PendingTicket {
        encrypted_user_payload: String,
    },
    PendingLogin {
        ticket: String,
    },
    HeartbeatAck,
    Cancel,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Deserialize)]
struct RemoteAuthLoginResponse {
    encrypted_token: String,
}

/// Generates a 2048-bit RSA keypair and encodes the SubjectPublicKeyInfo (SPKI)
/// bytes as standard Base64 for the Discord Remote Auth v2 `init` payload.
pub fn generate_rsa_keypair() -> Result<(RsaPrivateKey, String)> {
    let mut rng = rand::thread_rng();
    let private_key =
        RsaPrivateKey::new(&mut rng, 2048).context("failed to generate 2048-bit RSA key")?;
    let public_key = RsaPublicKey::from(&private_key);
    let spki_der = public_key
        .to_public_key_der()
        .context("failed to encode RSA public key as SPKI DER")?;
    let encoded_public_key = BASE64.encode(spki_der.as_bytes());
    Ok((private_key, encoded_public_key))
}

/// Solves Discord Remote Auth v2 `nonce_proof`:
/// 1. Base64-decode `encrypted_nonce`
/// 2. Decrypt via RSA-OAEP-SHA256
/// 3. SHA-256 hash decrypted nonce bytes
/// 4. Base64URL-encode without padding
pub fn compute_nonce_proof(private_key: &RsaPrivateKey, encrypted_nonce_b64: &str) -> Result<String> {
    let encrypted = BASE64
        .decode(encrypted_nonce_b64)
        .context("invalid base64 in encrypted_nonce")?;
    let decrypted = private_key
        .decrypt(Oaep::new::<Sha256>(), &encrypted)
        .context("RSA-OAEP decryption of nonce failed")?;
    let digest = Sha256::digest(&decrypted);
    Ok(BASE64_URL.encode(digest))
}

pub fn decrypt_oaep_utf8(private_key: &RsaPrivateKey, encrypted_b64: &str) -> Result<String> {
    let encrypted = BASE64
        .decode(encrypted_b64)
        .context("invalid base64 payload")?;
    let decrypted = private_key
        .decrypt(Oaep::new::<Sha256>(), &encrypted)
        .context("RSA-OAEP decryption failed")?;
    String::from_utf8(decrypted).context("decrypted payload is not valid UTF-8")
}

/// Runs a single Discord Remote Auth v2 QR login session until authentication
/// succeeds, fails, or the task is aborted.
pub async fn run_qr_login(event_tx: mpsc::UnboundedSender<AppEvent>) {
    let _ = event_tx.send(AppEvent::Auth(AuthState::Connecting));

    if let Err(err) = run_qr_login_inner(&event_tx).await {
        warn!(error = %err, "remote auth QR login failed");
        let _ = event_tx.send(AppEvent::Auth(AuthState::Error(err.to_string())));
    }
}

async fn run_qr_login_inner(event_tx: &mpsc::UnboundedSender<AppEvent>) -> Result<()> {
    // Generate 2048-bit RSA keypair on blocking thread pool so UI stays instant.
    let (private_key, encoded_public_key) =
        tokio::task::spawn_blocking(generate_rsa_keypair)
            .await
            .context("RSA keygen task panicked")??;

    let mut request = DISCORD_REMOTE_AUTH_URL
        .into_client_request()
        .context("invalid remote-auth gateway URL")?;
    request
        .headers_mut()
        .insert("Origin", HeaderValue::from_static(DISCORD_ORIGIN));
    request
        .headers_mut()
        .insert("User-Agent", HeaderValue::from_static(DISCORD_USER_AGENT));

    let (ws_stream, _) = connect_async(request)
        .await
        .context("failed to connect to Discord Remote Auth gateway")?;
    let (mut ws_sink, mut ws_read) = ws_stream.split();

    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
    let writer_handle = tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            if ws_sink.send(WsMessage::Text(msg.into())).await.is_err() {
                break;
            }
        }
    });

    let mut heartbeat_handle: Option<tokio::task::JoinHandle<()>> = None;

    let result = async {
        while let Some(frame) = ws_read.next().await {
            let frame = frame.context("remote auth WebSocket error")?;
            let text = match frame {
                WsMessage::Text(t) => t.to_string(),
                WsMessage::Close(close) => {
                    return Err(anyhow!("Remote Auth closed ({close:?}). Press 'r' to refresh QR."));
                }
                _ => continue,
            };

            debug!(payload = %text, "remote auth rx");
            let parsed: RemoteAuthPayload = match serde_json::from_str(&text) {
                Ok(p) => p,
                Err(e) => {
                    debug!(error = %e, "ignoring unrecognized remote auth payload");
                    continue;
                }
            };

            match parsed {
                RemoteAuthPayload::Hello {
                    heartbeat_interval, ..
                } => {
                    let hb_tx = out_tx.clone();
                    heartbeat_handle = Some(tokio::spawn(async move {
                        let mut interval =
                            tokio::time::interval(Duration::from_millis(heartbeat_interval));
                        interval.tick().await;
                        loop {
                            interval.tick().await;
                            let payload = json!({ "op": "heartbeat" }).to_string();
                            if hb_tx.send(payload).is_err() {
                                break;
                            }
                        }
                    }));

                    let init_payload = json!({
                        "op": "init",
                        "encoded_public_key": encoded_public_key,
                    })
                    .to_string();
                    out_tx
                        .send(init_payload)
                        .map_err(|_| anyhow!("failed to send init payload"))?;
                }
                RemoteAuthPayload::NonceProof { encrypted_nonce } => {
                    let proof = compute_nonce_proof(&private_key, &encrypted_nonce)?;
                    let reply = json!({
                        "op": "nonce_proof",
                        "proof": proof,
                    })
                    .to_string();
                    out_tx
                        .send(reply)
                        .map_err(|_| anyhow!("failed to send nonce_proof reply"))?;
                }
                RemoteAuthPayload::PendingRemoteInit { fingerprint } => {
                    let url = format!("https://discord.com/ra/{fingerprint}");
                    let _ = event_tx.send(AppEvent::Auth(AuthState::AwaitingScan {
                        url,
                        fingerprint,
                    }));
                }
                RemoteAuthPayload::PendingTicket {
                    encrypted_user_payload,
                } => {
                    let username = decrypt_oaep_utf8(&private_key, &encrypted_user_payload)
                        .ok()
                        .and_then(|s| s.split(':').nth(3).map(ToString::to_string))
                        .unwrap_or_else(|| "Discord User".to_string());
                    let _ = event_tx.send(AppEvent::Auth(AuthState::Scanned { username }));
                }
                RemoteAuthPayload::PendingLogin { ticket } => {
                    let _ = event_tx.send(AppEvent::Auth(AuthState::ExchangingTicket));
                    let token = exchange_ticket(&private_key, &ticket, event_tx).await?;
                    let _ = event_tx.send(AppEvent::Auth(AuthState::Authenticated { token }));
                    return Ok(());
                }
                RemoteAuthPayload::Cancel => {
                    return Err(anyhow!("Login cancelled on phone. Press 'r' for a new QR code."));
                }
                RemoteAuthPayload::HeartbeatAck | RemoteAuthPayload::Unknown => {}
            }
        }
        Err(anyhow!("Remote Auth connection ended before login completed."))
    }
    .await;

    if let Some(h) = heartbeat_handle {
        h.abort();
    }
    writer_handle.abort();
    result
}

struct CaptchaSubmission {
    key: String,
    rqtoken: Option<String>,
    session_id: Option<String>,
}

async fn exchange_ticket(
    private_key: &RsaPrivateKey,
    ticket: &str,
    event_tx: &mpsc::UnboundedSender<AppEvent>,
) -> Result<String> {
    let client = reqwest::Client::new();
    let url = format!("{DISCORD_API_BASE}/users/@me/remote-auth/login");
    let mut submission: Option<CaptchaSubmission> = None;

    for attempt in 0..3 {
        let mut req = client
            .post(&url)
            .header("Origin", DISCORD_ORIGIN)
            .header("User-Agent", DISCORD_USER_AGENT)
            .header("X-Super-Properties", super_properties_base64())
            .json(&json!({ "ticket": ticket }));

        if let Some(sub) = submission.take() {
            req = req.header("X-Captcha-Key", sub.key);
            if let Some(rqtoken) = sub.rqtoken {
                req = req.header("X-Captcha-Rqtoken", rqtoken);
            }
            if let Some(session_id) = sub.session_id {
                req = req.header("X-Captcha-Session-Id", session_id);
            }
        }

        let resp = req
            .send()
            .await
            .context("failed to call remote-auth/login")?;

        if resp.status().is_success() {
            let payload: RemoteAuthLoginResponse = resp
                .json()
                .await
                .context("invalid JSON from remote-auth/login")?;
            return decrypt_oaep_utf8(private_key, &payload.encrypted_token)
                .context("failed to decrypt Discord auth token");
        }

        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();

        if status == reqwest::StatusCode::BAD_REQUEST && attempt < 2 {
            if let Some(challenge) = CaptchaChallenge::try_from_error_body(&body) {
                let server = BrowserCaptchaServer::start(challenge.clone()).await?;
                let verify_url = server.url.clone();
                if let Err(err) = open_in_browser(&verify_url) {
                    warn!(error = %err, "could not auto-open browser; user can open URL manually");
                }
                let _ = event_tx.send(AppEvent::Auth(AuthState::AwaitingCaptcha {
                    url: verify_url,
                    service: challenge.captcha_service.clone(),
                }));

                let captcha_key = server.wait_for_token().await?;
                let _ = event_tx.send(AppEvent::Auth(AuthState::ExchangingTicket));

                submission = Some(CaptchaSubmission {
                    key: captcha_key,
                    rqtoken: challenge.captcha_rqtoken,
                    session_id: challenge.captcha_session_id,
                });
                continue;
            }
        }

        return Err(anyhow!(
            "remote-auth/login rejected ticket ({status}): {body}"
        ));
    }

    Err(anyhow!(
        "Discord kept requesting CAPTCHA verification. Press 'r' to generate a fresh QR code."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rsa_oaep_nonce_proof_and_token_roundtrip() {
        let mut rng = rand::thread_rng();
        let private_key = RsaPrivateKey::new(&mut rng, 1024).unwrap();
        let public_key = RsaPublicKey::from(&private_key);

        let nonce = b"super-secret-nonce-bytes";
        let encrypted_nonce = public_key
            .encrypt(&mut rng, Oaep::new::<Sha256>(), nonce)
            .unwrap();
        let proof = compute_nonce_proof(&private_key, &BASE64.encode(encrypted_nonce)).unwrap();
        let expected = BASE64_URL.encode(Sha256::digest(nonce));
        assert_eq!(proof, expected);

        let fake_token = "mfa.example_discord_token_value";
        let encrypted_token = public_key
            .encrypt(&mut rng, Oaep::new::<Sha256>(), fake_token.as_bytes())
            .unwrap();
        let decrypted =
            decrypt_oaep_utf8(&private_key, &BASE64.encode(encrypted_token)).unwrap();
        assert_eq!(decrypted, fake_token);
    }
}
