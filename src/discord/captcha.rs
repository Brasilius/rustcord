use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use rand::RngCore;
use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tracing::{debug, info};

/// Discord `400 Bad Request` payload when an endpoint requires interactive CAPTCHA verification.
#[derive(Debug, Clone, Deserialize)]
pub struct CaptchaChallenge {
    pub captcha_sitekey: String,
    #[serde(default = "default_service")]
    pub captcha_service: String,
    pub captcha_rqdata: Option<String>,
    pub captcha_rqtoken: Option<String>,
    pub captcha_session_id: Option<String>,
}

fn default_service() -> String {
    "hcaptcha".to_string()
}

impl CaptchaChallenge {
    /// Parses a Discord error body as a `CaptchaChallenge` if it contains `captcha_sitekey`.
    pub fn try_from_error_body(body: &str) -> Option<Self> {
        let parsed: Self = serde_json::from_str(body).ok()?;
        if parsed.captcha_sitekey.is_empty() {
            return None;
        }
        Some(parsed)
    }
}

/// Ephemeral localhost HTTP server that displays the official hCaptcha widget in the
/// user's visible desktop browser and receives the human-verified token via POST callback.
pub struct BrowserCaptchaServer {
    pub url: String,
    rx: oneshot::Receiver<Result<String>>,
    task: tokio::task::JoinHandle<()>,
}

impl BrowserCaptchaServer {
    pub async fn start(challenge: CaptchaChallenge) -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .context("failed to bind localhost browser verification server")?;
        let port = listener.local_addr()?.port();

        let mut nonce_bytes = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut nonce_bytes);
        let path_token: String = nonce_bytes.iter().map(|b| format!("{b:02x}")).collect();

        let verify_path = format!("/verify/{path_token}");
        let submit_path = format!("/submit/{path_token}");
        let url = format!("http://127.0.0.1:{port}{verify_path}");

        let html = render_captcha_html(&challenge, &submit_path);
        let (tx, rx) = oneshot::channel();

        let task = tokio::spawn(async move {
            let outcome = run_http_loop(listener, verify_path, submit_path, html).await;
            let _ = tx.send(outcome);
        });

        info!(%url, service = %challenge.captcha_service, "started browser captcha handoff server");

        Ok(Self { url, rx, task })
    }

    pub async fn wait_for_token(mut self) -> Result<String> {
        let result = tokio::time::timeout(Duration::from_secs(300), &mut self.rx)
            .await
            .map_err(|_| anyhow!("Browser verification timed out after 5 minutes. Press 'r' to retry."))?;
        self.task.abort();
        result.map_err(|_| anyhow!("Browser verification server closed unexpectedly"))?
    }
}

impl Drop for BrowserCaptchaServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Opens a URL in the user's visible desktop browser without interfering with the TUI's stdio.
pub fn open_in_browser(url: &str) -> Result<()> {
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = std::process::Command::new("open");
        c.arg(url);
        c
    };

    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = std::process::Command::new("cmd");
        c.args(["/C", "start", "", url]);
        c
    };

    #[cfg(all(unix, not(target_os = "macos")))]
    let mut cmd = {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(url);
        c
    };

    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("failed to launch system browser")?;
    Ok(())
}

#[derive(Deserialize)]
struct SubmitBody {
    captcha_key: String,
}

async fn run_http_loop(
    listener: TcpListener,
    verify_path: String,
    submit_path: String,
    html: String,
) -> Result<String> {
    loop {
        let (mut stream, _) = listener.accept().await?;
        let req = match read_http_request(&mut stream).await {
            Ok(r) => r,
            Err(_) => continue,
        };
        debug!(method = %req.method, path = %req.path, "captcha server request");

        if req.method == "GET" && req.path == verify_path {
            write_http_response(
                &mut stream,
                "200 OK",
                "text/html; charset=utf-8",
                html.as_bytes(),
            )
            .await?;
        } else if req.method == "POST" && req.path == submit_path {
            match serde_json::from_slice::<SubmitBody>(&req.body) {
                Ok(parsed) if !parsed.captcha_key.trim().is_empty() => {
                    write_http_response(
                        &mut stream,
                        "200 OK",
                        "application/json",
                        br#"{"ok":true}"#,
                    )
                    .await?;
                    return Ok(parsed.captcha_key);
                }
                _ => {
                    write_http_response(
                        &mut stream,
                        "400 Bad Request",
                        "application/json",
                        br#"{"ok":false,"error":"missing captcha_key"}"#,
                    )
                    .await?;
                }
            }
        } else {
            write_http_response(&mut stream, "404 Not Found", "text/plain", b"Not Found").await?;
        }
    }
}

struct ParsedHttpRequest {
    method: String,
    path: String,
    body: Vec<u8>,
}

async fn read_http_request(stream: &mut tokio::net::TcpStream) -> Result<ParsedHttpRequest> {
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 2048];
    let header_end;

    loop {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            return Err(anyhow!("EOF before HTTP headers completed"));
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
        if buf.len() > 64 * 1024 {
            return Err(anyhow!("HTTP headers too large"));
        }
    }

    let header_str = std::str::from_utf8(&buf[..header_end])?;
    let mut lines = header_str.lines();
    let req_line = lines.next().ok_or_else(|| anyhow!("empty HTTP request"))?;
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let raw_path = parts.next().unwrap_or("");
    let path = raw_path.split('?').next().unwrap_or(raw_path).to_string();

    let mut content_length: usize = 0;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                content_length = v.trim().parse().unwrap_or(0);
            }
        }
    }

    if content_length > 256 * 1024 {
        return Err(anyhow!("HTTP body too large"));
    }

    let mut body = buf[header_end..].to_vec();
    while body.len() < content_length {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
    }
    body.truncate(content_length);

    Ok(ParsedHttpRequest { method, path, body })
}

async fn write_http_response(
    stream: &mut tokio::net::TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
) -> Result<()> {
    let headers = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         Connection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(headers.as_bytes()).await?;
    stream.write_all(body).await?;
    stream.flush().await?;
    Ok(())
}

/// Builds a self-contained dark HTML page that loads the official hCaptcha widget
/// so the human user can complete Discord's verification directly in their browser.
pub fn render_captcha_html(challenge: &CaptchaChallenge, submit_path: &str) -> String {
    let sitekey_js = serde_json::to_string(&challenge.captcha_sitekey).unwrap_or_else(|_| "\"\"".into());
    let rqdata_js = match &challenge.captcha_rqdata {
        Some(rq) => serde_json::to_string(rq).unwrap_or_else(|_| "null".into()),
        None => "null".into(),
    };
    let submit_js = serde_json::to_string(submit_path).unwrap_or_else(|_| "\"/submit\"".into());

    format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>rustcord — Discord Verification</title>
  <script src="https://js.hcaptcha.com/1/api.js?onload=onHcaptchaLoad&render=explicit" async defer></script>
  <style>
    body {{
      margin: 0;
      min-height: 100vh;
      display: flex;
      align-items: center;
      justify-content: center;
      background: #18191e;
      color: #e4e7ee;
      font-family: system-ui, -apple-system, sans-serif;
    }}
    .card {{
      background: #1e2027;
      border: 1px solid #3e4352;
      border-radius: 12px;
      padding: 28px 32px;
      max-width: 420px;
      width: 90%;
      text-align: center;
      box-shadow: 0 12px 32px rgba(0,0,0,0.45);
    }}
    h1 {{
      margin: 0 0 8px;
      font-size: 1.25rem;
      color: #7289da;
    }}
    p {{
      margin: 0 0 20px;
      color: #8e95a8;
      font-size: 0.92rem;
      line-height: 1.4;
    }}
    #captcha-box {{
      display: flex;
      justify-content: center;
      min-height: 78px;
      margin-bottom: 16px;
    }}
    #status {{
      font-size: 0.9rem;
      color: #8e95a8;
    }}
    .ok {{ color: #3ba55d !important; font-weight: 600; }}
    .err {{ color: #ed4245 !important; }}
  </style>
</head>
<body>
  <div class="card">
    <h1>rustcord Verification</h1>
    <p>Discord requested human verification to finish your QR sign-in. Complete the challenge below and return to your terminal.</p>
    <div id="captcha-box"></div>
    <div id="status">Loading hCaptcha...</div>
  </div>
  <script>
    const SITEKEY = {sitekey_js};
    const RQDATA = {rqdata_js};
    const SUBMIT_PATH = {submit_js};
    const statusEl = document.getElementById('status');

    function setStatus(msg, cls) {{
      statusEl.textContent = msg;
      statusEl.className = cls || '';
    }}

    window.onHcaptchaLoad = function() {{
      setStatus('Please complete the verification above.');
      try {{
        const opts = {{
          sitekey: SITEKEY,
          theme: 'dark',
          callback: async function(token) {{
            setStatus('Sending verification to rustcord...');
            try {{
              const resp = await fetch(SUBMIT_PATH, {{
                method: 'POST',
                headers: {{ 'Content-Type': 'application/json' }},
                body: JSON.stringify({{ captcha_key: token }})
              }});
              if (resp.ok) {{
                setStatus('Verified! You can close this tab and return to rustcord.', 'ok');
              }} else {{
                setStatus('rustcord rejected submission (' + resp.status + ').', 'err');
              }}
            }} catch (e) {{
              setStatus('Could not reach rustcord: ' + e, 'err');
            }}
          }},
          'error-callback': function() {{
            setStatus('hCaptcha reported an error. Try refreshing this page.', 'err');
          }},
          'expired-callback': function() {{
            setStatus('Verification expired — please try again.', 'err');
          }}
        }};
        if (RQDATA) {{
          opts.rqdata = RQDATA;
        }}
        const widgetId = hcaptcha.render('captcha-box', opts);
        if (RQDATA && typeof hcaptcha.setData === 'function') {{
          hcaptcha.setData(widgetId, {{ rqdata: RQDATA }});
        }}
      }} catch (err) {{
        setStatus('Failed to initialize hCaptcha: ' + err, 'err');
      }}
    }};
  </script>
</body>
</html>"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpStream;

    #[test]
    fn parses_discord_hcaptcha_400_payload() {
        let raw = r#"{
            "captcha_key": ["captcha-required"],
            "captcha_sitekey": "a9b5fb07-92ff-493f-86fe-352a2803b3df",
            "captcha_service": "hcaptcha",
            "captcha_session_id": "759c2372-0110-44bf-b8d8-8c863eef674f",
            "captcha_rqdata": "sample-rqdata-value",
            "captcha_rqtoken": "sample-rqtoken-value"
        }"#;
        let parsed = CaptchaChallenge::try_from_error_body(raw).unwrap();
        assert_eq!(parsed.captcha_sitekey, "a9b5fb07-92ff-493f-86fe-352a2803b3df");
        assert_eq!(parsed.captcha_service, "hcaptcha");
        assert_eq!(parsed.captcha_rqdata.as_deref(), Some("sample-rqdata-value"));
        assert_eq!(parsed.captcha_rqtoken.as_deref(), Some("sample-rqtoken-value"));
        assert_eq!(
            parsed.captcha_session_id.as_deref(),
            Some("759c2372-0110-44bf-b8d8-8c863eef674f")
        );
    }

    #[test]
    fn html_embeds_sitekey_and_rqdata_safely() {
        let ch = CaptchaChallenge {
            captcha_sitekey: "sitekey-123".into(),
            captcha_service: "hcaptcha".into(),
            captcha_rqdata: Some("rq\"data".into()),
            captcha_rqtoken: Some("rqtok".into()),
            captcha_session_id: None,
        };
        let html = render_captcha_html(&ch, "/submit/abc");
        assert!(html.contains("https://js.hcaptcha.com/1/api.js?onload=onHcaptchaLoad&render=explicit"));
        assert!(html.contains("\"sitekey-123\""));
        assert!(html.contains("\"rq\\\"data\""));
        assert!(html.contains("hcaptcha.setData"));
    }

    #[tokio::test]
    async fn browser_captcha_server_serves_html_and_receives_token() {
        let ch = CaptchaChallenge {
            captcha_sitekey: "sitekey-xyz".into(),
            captcha_service: "hcaptcha".into(),
            captcha_rqdata: Some("rq-blob".into()),
            captcha_rqtoken: Some("rq-token".into()),
            captcha_session_id: None,
        };

        let server = BrowserCaptchaServer::start(ch).await.unwrap();
        let url = server.url.clone();
        let without_scheme = url.strip_prefix("http://").unwrap();
        let (addr, verify_path) = without_scheme.split_once('/').unwrap();
        let verify_path = format!("/{verify_path}");
        let submit_path = verify_path.replacen("/verify/", "/submit/", 1);

        // 1. GET the verification HTML page
        let mut s1 = TcpStream::connect(addr).await.unwrap();
        let get_req = format!("GET {verify_path} HTTP/1.1\r\nHost: {addr}\r\n\r\n");
        s1.write_all(get_req.as_bytes()).await.unwrap();
        let mut resp1 = String::new();
        s1.read_to_string(&mut resp1).await.unwrap();
        assert!(resp1.contains("200 OK"));
        assert!(resp1.contains("sitekey-xyz"));

        // 2. POST the user-completed captcha token
        let payload = r#"{"captcha_key":"P1_verified_user_token"}"#;
        let mut s2 = TcpStream::connect(addr).await.unwrap();
        let post_req = format!(
            "POST {submit_path} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{payload}",
            payload.len()
        );
        s2.write_all(post_req.as_bytes()).await.unwrap();
        let mut resp2 = String::new();
        s2.read_to_string(&mut resp2).await.unwrap();
        assert!(resp2.contains("200 OK"));

        let received = server.wait_for_token().await.unwrap();
        assert_eq!(received, "P1_verified_user_token");
    }
}
