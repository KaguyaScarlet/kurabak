//! Telegram 通知：以 bot 的 `sendMessage` 傳送純文字訊息。

use std::time::Duration;

use anyhow::{Context as _, bail};
use serde::Deserialize;

use crate::applog;
use crate::settings::Telegram;

const API: &str = "https://api.telegram.org";

/// 第一行標明電腦名稱：每台電腦各自設定，可能送到同一個聊天。
pub fn message(title: &str, body: &str) -> String {
    let host = gethostname::gethostname();
    format!("[{}] {title}\n{body}", host.to_string_lossy())
}

/// 在新執行緒上傳送；失敗只寫 `gui.log`，不重試。
pub fn spawn(cfg: Telegram, text: String) {
    let res = std::thread::Builder::new()
        .name("telegram".into())
        .spawn(move || {
            if let Err(e) = send(&cfg, &text) {
                applog::line(&format!("無法傳送 Telegram 通知：{e:#}"));
            }
        });
    if let Err(e) = res {
        applog::line(&format!("無法傳送 Telegram 通知：無法建立執行緒：{e}"));
    }
}

/// 同步傳送，會阻塞到 Telegram 回應或逾時。
pub fn send(cfg: &Telegram, text: &str) -> anyhow::Result<()> {
    send_to(API, cfg, text)
}

#[derive(Deserialize)]
struct Reply {
    ok: bool,
    description: Option<String>,
}

fn send_to(base: &str, cfg: &Telegram, text: &str) -> anyhow::Result<()> {
    let token = cfg.bot_token.trim();
    // token 會組進 URL；格式不符時 ureq 的錯誤訊息可能帶出整個 URL，寫進 gui.log。
    if token.is_empty()
        || !token
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '_' | '-'))
    {
        bail!("Bot Token 格式不正確");
    }
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .http_status_as_error(false)
        .build()
        .into();
    let body = serde_json::json!({ "chat_id": cfg.chat_id.trim(), "text": text }).to_string();
    let mut resp = agent
        .post(format!("{base}/bot{token}/sendMessage"))
        .header("Content-Type", "application/json")
        .send(body)
        .context("無法連線至 Telegram")?;
    let status = resp.status();
    let reply: Reply = resp
        .body_mut()
        .read_json()
        .with_context(|| format!("無法解析 Telegram 的回應（HTTP {status}）"))?;
    if !reply.ok {
        bail!(
            "Telegram 拒絕：{}",
            reply
                .description
                .unwrap_or_else(|| format!("HTTP {status}"))
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead as _, BufReader, Read as _, Write as _};
    use std::net::TcpListener;

    /// 啟動只回應一次的 HTTP 伺服器，回傳 base URL 與收到的請求（請求列＋body）。
    fn fake_api(status: &str, body: &'static str) -> (String, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let status = status.to_string();
        let handle = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request_line = String::new();
            reader.read_line(&mut request_line).unwrap();
            let mut len = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap();
                }
            }
            let mut req_body = vec![0; len];
            reader.read_exact(&mut req_body).unwrap();
            let mut stream = stream;
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            format!("{}{}", request_line, String::from_utf8(req_body).unwrap())
        });
        (base, handle)
    }

    fn cfg(token: &str) -> Telegram {
        Telegram {
            bot_token: token.into(),
            chat_id: " -100 ".into(),
        }
    }

    /// 失敗代表送出的 URL 或 chat_id 不對，或 Telegram 拒絕時看不到它說的原因。
    #[::core::prelude::v1::test]
    fn send_reports_telegram_description() {
        let (base, server) = fake_api("200 OK", r#"{"ok":true,"result":{}}"#);
        send_to(&base, &cfg(" 123:abc "), "hi").unwrap();
        let req = server.join().unwrap();
        assert!(req.starts_with("POST /bot123:abc/sendMessage "), "{req}");
        let body: serde_json::Value = serde_json::from_str(req.lines().last().unwrap()).unwrap();
        assert_eq!(body, serde_json::json!({ "chat_id": "-100", "text": "hi" }));

        let (base, server) = fake_api(
            "400 Bad Request",
            r#"{"ok":false,"error_code":400,"description":"Bad Request: chat not found"}"#,
        );
        let err = format!("{:#}", send_to(&base, &cfg("123:abc"), "hi").unwrap_err());
        server.join().unwrap();
        assert!(err.contains("chat not found"), "{err}");
    }

    /// 失敗代表含空白或斜線的 token 被組進 URL 送出，錯誤訊息可能把 token 寫進 gui.log。
    #[::core::prelude::v1::test]
    fn send_rejects_malformed_token() {
        for token in ["", "12 3:abc", "123/abc"] {
            let err = send_to("http://127.0.0.1:1", &cfg(token), "hi").unwrap_err();
            assert_eq!(err.to_string(), "Bot Token 格式不正確");
        }
    }
}
