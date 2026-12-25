//! 测试用的假语言服务器：规则简单、快慢可调，不用装真的。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::Mutex as TokioMutex;

const TICK: Duration = Duration::from_millis(25);

/// 一台假服务器：`USE x` 这一行要有哪个开着的文件里写了 `DEF x`，不然是错；`BAD` 开头的
/// 总是错。像 TypeScript 那样只推送、错误没变就不吭声。
#[derive(Default)]
pub struct Fake {
    pub delay_ms: AtomicU64,
    /// 是真的时一直说自己在建索引。
    pub loading: AtomicBool,
    /// 悬停有没有东西可说；没有就回空。
    pub hover: AtomicBool,
    /// 收到过几次打开 / 修改。
    pub writes: AtomicU64,
}

impl Fake {
    /// 开起来，回地址：配置里写 `"transport": "socket", "command": 地址`。只接一个连接。
    pub async fn serve(self: &Arc<Self>) -> String {
        let fake = self.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (read, write) = stream.into_split();
            let out = Arc::new(TokioMutex::new(write));
            let docs = Arc::new(Mutex::new(HashMap::<String, String>::new()));
            let said = Arc::new(Mutex::new(HashMap::<String, Value>::new()));
            let mut read = BufReader::new(read);
            loop {
                let mut len = 0;
                loop {
                    let mut line = String::new();
                    if read.read_line(&mut line).await.unwrap_or(0) == 0 {
                        return;
                    }
                    if let Some(n) = line.strip_prefix("Content-Length: ") {
                        len = n.trim().parse().unwrap();
                    }
                    if line == "\r\n" {
                        break;
                    }
                }
                let mut body = vec![0; len];
                read.read_exact(&mut body).await.unwrap();
                let msg: Value = serde_json::from_slice(&body).unwrap();
                let doc = &msg["params"]["textDocument"];
                match msg["method"].as_str().unwrap_or_default() {
                    "initialize" => {
                        let sync = json!({ "openClose": true, "change": 1, "save": true });
                        let result = json!({ "capabilities": { "textDocumentSync": sync } });
                        say(&out, json!({ "id": msg["id"], "result": result })).await;
                    }
                    "initialized" => {
                        if fake.loading.load(Ordering::Relaxed) {
                            progress(&out, json!({ "kind": "begin", "title": "Indexing" })).await;
                            let (fake, out) = (fake.clone(), out.clone());
                            tokio::spawn(async move {
                                while fake.loading.load(Ordering::Relaxed) {
                                    tokio::time::sleep(TICK).await;
                                }
                                progress(&out, json!({ "kind": "end" })).await;
                            });
                        } else {
                            progress(&out, json!({ "kind": "begin", "title": "x" })).await;
                            progress(&out, json!({ "kind": "end" })).await;
                        }
                    }
                    "textDocument/didOpen" | "textDocument/didChange" => {
                        let text = doc["text"]
                            .as_str()
                            .or(msg["params"]["contentChanges"][0]["text"].as_str())
                            .unwrap();
                        let uri = doc["uri"].as_str().unwrap().to_string();
                        docs.lock().unwrap().insert(uri, text.to_string());
                        fake.writes.fetch_add(1, Ordering::Relaxed);
                        let (fake, out) = (fake.clone(), out.clone());
                        let (docs, said) = (docs.clone(), said.clone());
                        tokio::spawn(async move {
                            let delay = fake.delay_ms.load(Ordering::Relaxed);
                            tokio::time::sleep(Duration::from_millis(delay)).await;
                            let docs = docs.lock().unwrap().clone();
                            for (uri, text) in &docs {
                                let items = judge(text, &docs);
                                let old = said.lock().unwrap().insert(uri.clone(), items.clone());
                                if old.as_ref() != Some(&items) {
                                    let params = json!({ "uri": uri, "diagnostics": items });
                                    let method = "textDocument/publishDiagnostics";
                                    say(&out, json!({ "method": method, "params": params })).await;
                                }
                            }
                        });
                    }
                    // 听到「已保存」就重读磁盘（jdtls 就这样）。
                    "textDocument/didSave" => {
                        let uri = doc["uri"].as_str().unwrap();
                        let path = uri.strip_prefix("file://").unwrap();
                        if let Ok(text) = std::fs::read_to_string(path) {
                            docs.lock().unwrap().insert(uri.to_string(), text);
                        }
                    }
                    "textDocument/didClose" => {
                        docs.lock().unwrap().remove(doc["uri"].as_str().unwrap());
                    }
                    "textDocument/hover" => {
                        let known = fake.hover.load(Ordering::Relaxed);
                        let result = known.then(|| json!({ "contents": "found it" }));
                        say(&out, json!({ "id": msg["id"], "result": result })).await;
                    }
                    _ if msg.get("id").is_some() => {
                        let error = json!({ "code": -32601, "message": "no" });
                        say(&out, json!({ "id": msg["id"], "error": error })).await;
                    }
                    _ => {}
                }
            }
        });
        address
    }
}

fn judge(text: &str, docs: &HashMap<String, String>) -> Value {
    let defined = |name: &str| {
        docs.values()
            .any(|t| t.lines().any(|l| l.strip_prefix("DEF ") == Some(name)))
    };
    let mut items = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let message = match line.strip_prefix("USE ") {
            Some(name) if !defined(name) => format!("no {name}"),
            None if line.starts_with("BAD") => line.to_string(),
            _ => continue,
        };
        let at = |c: usize| json!({ "line": i, "character": c });
        items.push(json!({
            "range": { "start": at(0), "end": at(1) }, "severity": 1, "message": message
        }));
    }
    Value::Array(items)
}

type Out = Arc<TokioMutex<tokio::net::tcp::OwnedWriteHalf>>;

async fn say(out: &Out, mut msg: Value) {
    msg["jsonrpc"] = json!("2.0");
    let body = msg.to_string();
    let framed = format!("Content-Length: {}\r\n\r\n{body}", body.len());
    let _ = out.lock().await.write_all(framed.as_bytes()).await;
}

async fn progress(out: &Out, value: Value) {
    let params = json!({ "token": "t", "value": value });
    say(out, json!({ "method": "$/progress", "params": params })).await;
}
