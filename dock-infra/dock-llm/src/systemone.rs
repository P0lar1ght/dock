//! SystemOne 结构化决策协议的客户端：`POST /v1/systemone`，非流式。只服务判断请求
//! （智能授权），**不进**生成式的三条 wire，也不出现在 `/protocol` 里。
//!
//! 请求 `{"model", "state", "questions"}`，回 `{"model", "answers", "usage"}`；问什么、
//! 怎么读回答由调用方定（Dock 的是 `dock-guardrail` 的 `approval::systemone`）。

use std::time::Duration;

use serde_json::{json, Value};

use crate::{client_builder, transport_detail, LLM_USER_AGENT};

/// 只写到根、`/v1` 或完整路径都行：补成 `…/v1/systemone`。
pub fn endpoint_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("SystemOne 端点没配（[approval] endpoint）".into());
    }
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return Err(format!("SystemOne 端点只认 http(s)：{trimmed}"));
    }
    Ok(if trimmed.ends_with("/systemone") {
        trimmed.to_string()
    } else if trimmed.ends_with("/v1") {
        format!("{trimmed}/systemone")
    } else {
        format!("{trimmed}/v1/systemone")
    })
}

fn client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        client_builder()
            .user_agent(LLM_USER_AGENT)
            .connect_timeout(Duration::from_secs(10))
            .build()
            .expect("dock user-agent is a valid header value")
    })
}

/// 问一次，回整个响应体（JSON）。超时、非 2xx、回的不是 JSON 都是 `Err`（一句中文）。
pub async fn ask(
    endpoint: &str,
    api_key: Option<&str>,
    model: &str,
    state: &str,
    questions: &Value,
    timeout: Duration,
) -> Result<Value, String> {
    let url = endpoint_url(endpoint)?;
    let mut send = client()
        .post(&url)
        .header(reqwest::header::ACCEPT, "application/json")
        .timeout(timeout)
        .json(&json!({ "model": model, "state": state, "questions": questions }));
    if let Some(key) = api_key.map(str::trim).filter(|k| !k.is_empty()) {
        send = send.bearer_auth(key);
    }
    let response = send.send().await.map_err(|e| {
        if e.is_timeout() {
            "SystemOne 超时".to_string()
        } else {
            format!("SystemOne 请求失败：{}", transport_detail(&e))
        }
    })?;
    let status = response.status();
    let text = response
        .text()
        .await
        .map_err(|e| format!("SystemOne 响应读取失败：{}", transport_detail(&e)))?;
    if matches!(status.as_u16(), 401 | 403) {
        return Err(format!(
            "SystemOne 鉴权失败（HTTP {}）：密钥不对或没配",
            status.as_u16()
        ));
    }
    if !status.is_success() {
        let detail: String = text.chars().take(200).collect();
        return Err(format!("SystemOne HTTP {}：{detail}", status.as_u16()));
    }
    serde_json::from_str(&text).map_err(|_| "SystemOne 回的不是 JSON".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// 回归：没配密钥时服务端回 401，以前审批框里只看到截断的「SystemOne HTTP 401：{…}」。
    #[tokio::test]
    async fn an_auth_failure_says_the_key_is_wrong_or_missing() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 16 * 1024];
            let _ = sock.read(&mut buf).await;
            let body = r#"{"error":{"message":"invalid API key","code":"invalid_api_key"}}"#;
            let reply = format!(
                "HTTP/1.1 401 Unauthorized\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(reply.as_bytes()).await.unwrap();
        });
        let err = ask(
            &format!("http://{addr}"),
            None,
            "m",
            "{}",
            &json!({}),
            Duration::from_secs(5),
        )
        .await
        .unwrap_err();
        assert_eq!(err, "SystemOne 鉴权失败（HTTP 401）：密钥不对或没配");
    }

    #[test]
    fn endpoints_are_completed() {
        assert_eq!(
            endpoint_url("https://api.example.ai").unwrap(),
            "https://api.example.ai/v1/systemone"
        );
        assert_eq!(
            endpoint_url("http://127.0.0.1:8000/v1/").unwrap(),
            "http://127.0.0.1:8000/v1/systemone"
        );
        assert_eq!(
            endpoint_url("http://h/v1/systemone").unwrap(),
            "http://h/v1/systemone"
        );
        assert!(endpoint_url("").is_err());
        assert!(endpoint_url("ftp://h").is_err());
    }

    /// 本机假服务：收到的请求体带 model / state / questions 和 Bearer；回的 JSON 原样交回。
    #[tokio::test]
    async fn posts_the_questions_and_returns_the_answers() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 64 * 1024];
            let mut got = Vec::new();
            loop {
                let n = sock.read(&mut buf).await.unwrap();
                got.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&got);
                if let Some(head_end) = text.find("\r\n\r\n") {
                    let len = text[..head_end]
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse::<usize>().unwrap())
                        })
                        .unwrap_or(0);
                    if got.len() >= head_end + 4 + len {
                        break;
                    }
                }
            }
            let body = r#"{"model":"m","answers":{"action_risk":{"noul":0.1}}}"#;
            let reply = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(reply.as_bytes()).await.unwrap();
            String::from_utf8_lossy(&got).to_string()
        });
        let questions = json!({ "action_risk": { "type": "noul" } });
        let out = ask(
            &format!("http://{addr}"),
            Some("sk-test"),
            "intern-decision-4b",
            "{\"current_action\":{}}",
            &questions,
            Duration::from_secs(5),
        )
        .await
        .unwrap();
        assert_eq!(out["answers"]["action_risk"]["noul"], 0.1);
        let request = server.await.unwrap();
        assert!(request.starts_with("POST /v1/systemone "), "{request}");
        assert!(request
            .to_ascii_lowercase()
            .contains("authorization: bearer sk-test"));
        assert!(request.contains("\"model\":\"intern-decision-4b\""));
        assert!(request.contains("\"questions\""));
    }
}
