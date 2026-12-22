//! 线上协议：两代握手、tools/list、tools/call 的 isError、未知方法、坏行。
//! 不需要 Chrome —— 只打到「还没 browser_open」的那条路径。

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

struct Client {
    input: tokio::io::DuplexStream,
    output: tokio::io::Lines<BufReader<tokio::io::DuplexStream>>,
    server: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl Client {
    fn start() -> Self {
        let (input, server_in) = tokio::io::duplex(64 * 1024);
        let (server_out, output) = tokio::io::duplex(64 * 1024);
        let server = tokio::spawn(dock_browser::serve(server_in, server_out));
        Self {
            input,
            output: BufReader::new(output).lines(),
            server,
        }
    }

    async fn send(&mut self, v: Value) {
        let mut line = v.to_string();
        line.push('\n');
        self.input.write_all(line.as_bytes()).await.unwrap();
    }

    async fn send_raw(&mut self, raw: &str) {
        self.input.write_all(raw.as_bytes()).await.unwrap();
    }

    async fn recv(&mut self) -> Value {
        let line = tokio::time::timeout(std::time::Duration::from_secs(5), self.output.next_line())
            .await
            .expect("server answered in time")
            .unwrap()
            .expect("server still writing");
        serde_json::from_str(&line).unwrap()
    }

    async fn close(self) {
        drop(self.input);
        tokio::time::timeout(std::time::Duration::from_secs(5), self.server)
            .await
            .expect("server exits when stdin closes")
            .unwrap()
            .unwrap();
    }
}

#[tokio::test]
async fn modern_discover_then_list() {
    let mut c = Client::start();
    c.send(json!({"jsonrpc":"2.0","id":1,"method":"server/discover","params":{}}))
        .await;
    let v = c.recv().await;
    assert_eq!(v["id"], 1);
    let versions = v["result"]["supportedVersions"].as_array().unwrap();
    assert_eq!(versions[0], "2026-07-28");
    assert_eq!(v["result"]["serverInfo"]["name"], "dock-browser");
    assert!(v["result"]["instructions"]
        .as_str()
        .is_some_and(|s| s.contains("browser_js") && s.contains("skill://browser-mcp/SKILL.md")));
    assert!(v["result"]["capabilities"]["resources"].is_object());
    assert!(v["result"]["capabilities"]["prompts"].is_object());

    c.send(json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}))
        .await;
    let v = c.recv().await;
    let tools = v["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 14);
    assert!(tools.iter().any(|t| t["name"] == "browser_open"));
    assert!(tools.iter().all(|t| t["inputSchema"]["type"] == "object"));
    c.close().await;
}

#[tokio::test]
async fn legacy_initialize_echoes_version() {
    let mut c = Client::start();
    c.send(json!({
        "jsonrpc":"2.0","id":"a","method":"initialize",
        "params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"0"}}
    }))
    .await;
    let v = c.recv().await;
    assert_eq!(v["id"], "a");
    assert_eq!(v["result"]["protocolVersion"], "2025-06-18");
    assert!(v["result"]["capabilities"]["tools"].is_object());
    assert!(v["result"]["capabilities"]["resources"].is_object());
    assert!(v["result"]["capabilities"]["prompts"].is_object());
    assert!(v["result"]["instructions"]
        .as_str()
        .is_some_and(|s| s.contains("browser_snapshot")));
    // initialized 是通知：不该有回复。紧跟一个 ping 验证下一条就是 ping 的结果。
    c.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
        .await;
    c.send(json!({"jsonrpc":"2.0","id":"p","method":"ping"}))
        .await;
    let v = c.recv().await;
    assert_eq!(v["id"], "p");
    assert_eq!(v["result"], json!({}));
    c.close().await;
}

#[tokio::test]
async fn call_before_open_is_an_error_result() {
    let mut c = Client::start();
    c.send(json!({
        "jsonrpc":"2.0","id":7,"method":"tools/call",
        "params":{"name":"browser_snapshot","arguments":{},"_meta":{"dock/sessionId":"s1"}}
    }))
    .await;
    let v = c.recv().await;
    assert_eq!(v["id"], 7);
    assert_eq!(v["result"]["isError"], true);
    let text = v["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("browser_open"), "{text}");
    c.close().await;
}

#[tokio::test]
async fn unknown_method_and_bad_line() {
    let mut c = Client::start();
    c.send_raw("{not json\n").await;
    let v = c.recv().await;
    assert_eq!(v["error"]["code"], -32700);
    assert_eq!(v["id"], Value::Null);

    c.send(json!({"jsonrpc":"2.0","id":3,"method":"no_such/method"}))
        .await;
    let v = c.recv().await;
    assert_eq!(v["id"], 3);
    assert_eq!(v["error"]["code"], -32601);

    c.send(json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{}}))
        .await;
    let v = c.recv().await;
    assert_eq!(v["error"]["code"], -32602);
    c.close().await;
}

#[tokio::test]
async fn resources_and_prompts_serve_skill_and_workflows() {
    let mut c = Client::start();

    c.send(json!({"jsonrpc":"2.0","id":10,"method":"resources/list"}))
        .await;
    let list = c.recv().await;
    let resources = list["result"]["resources"].as_array().unwrap();
    assert!(resources
        .iter()
        .any(|r| r["uri"] == dock_browser::server::SKILL_URI));
    assert!(resources
        .iter()
        .any(|r| r["uri"] == dock_browser::server::SKILL_ATOMIC_URI));

    c.send(json!({"jsonrpc":"2.0","id":11,"method":"resources/templates/list"}))
        .await;
    let tmpl = c.recv().await;
    assert_eq!(tmpl["result"]["resourceTemplates"], json!([]));

    c.send(json!({
        "jsonrpc":"2.0","id":12,"method":"resources/read",
        "params":{"uri": dock_browser::server::SKILL_URI}
    }))
    .await;
    let skill = c.recv().await;
    let skill_text = skill["result"]["contents"][0]["text"].as_str().unwrap();
    assert!(skill_text.contains("name: browser-mcp"));
    assert!(skill_text.contains("# browser_js guide"));

    c.send(json!({
        "jsonrpc":"2.0","id":13,"method":"resources/read",
        "params":{"uri":"skill://missing"}
    }))
    .await;
    let missing_res = c.recv().await;
    assert_eq!(missing_res["error"]["code"], -32602);

    c.send(json!({"jsonrpc":"2.0","id":14,"method":"prompts/list"}))
        .await;
    let prompts = c.recv().await;
    let p_list = prompts["result"]["prompts"].as_array().unwrap();
    assert!(p_list.iter().any(|p| p["name"] == "browse-task"));
    assert!(p_list.iter().any(|p| p["name"] == "read-pages"));

    c.send(json!({
        "jsonrpc":"2.0","id":15,"method":"prompts/get",
        "params":{"name":"browse-task","arguments":{"goal":"Inspect deploy status","url":"https://example.com"}}
    }))
    .await;
    let got = c.recv().await;
    let msg = got["result"]["messages"][0]["content"]["text"]
        .as_str()
        .unwrap();
    assert!(msg.contains("Inspect deploy status"));
    assert!(msg.contains("https://example.com"));

    c.send(json!({
        "jsonrpc":"2.0","id":16,"method":"prompts/get",
        "params":{"name":"browse-task","arguments":{}}
    }))
    .await;
    let missing_arg = c.recv().await;
    assert_eq!(missing_arg["error"]["code"], -32602);

    c.close().await;
}

/// 规范（2026-07-28）：每个结果必带 `resultType`，列表 / 读取 / discover 还要 `ttlMs` 与
/// `cacheScope`。Codex 按 schema 校验，缺了就连不上，也不退回 `initialize`。
#[tokio::test]
async fn results_carry_the_2026_07_28_fields() {
    let mut c = Client::start();
    let uri = dock_browser::server::SKILL_URI;
    for (method, params) in [
        ("server/discover", json!({})),
        ("tools/list", json!({})),
        ("resources/list", json!({})),
        ("resources/templates/list", json!({})),
        ("resources/read", json!({ "uri": uri })),
        ("prompts/list", json!({})),
    ] {
        c.send(json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}))
            .await;
        let r = c.recv().await["result"].clone();
        assert_eq!(r["resultType"], "complete", "{method}");
        assert_eq!(r["cacheScope"], "public", "{method}");
        assert_eq!(r["ttlMs"], 0, "{method}");
        if method == "server/discover" {
            let info = &r["_meta"]["io.modelcontextprotocol/serverInfo"];
            assert_eq!(info["name"], "dock-browser");
        }
    }
    for (method, params) in [
        (
            "prompts/get",
            json!({"name":"browse-task","arguments":{"goal":"x"}}),
        ),
        (
            "tools/call",
            json!({"name":"browser_snapshot","arguments":{}}),
        ),
    ] {
        c.send(json!({"jsonrpc":"2.0","id":2,"method":method,"params":params}))
            .await;
        let r = c.recv().await["result"].clone();
        assert_eq!(r["resultType"], "complete", "{method}");
        assert!(r.get("ttlMs").is_none(), "{method} 不是可缓存的结果");
    }
    c.close().await;
}

/// 规范（2026-07-28）：请求 `_meta` 声明了服务器不会的版本，**MUST** 回 `-32022` 并列出会的。
#[tokio::test]
async fn unknown_protocol_version_is_refused_with_the_supported_list() {
    let mut c = Client::start();
    for (version, ok) in [("1900-01-01", false), ("2026-07-28", true)] {
        c.send(json!({
            "jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{
                "name":"browser_snapshot","arguments":{},
                "_meta":{"io.modelcontextprotocol/protocolVersion": version}
            }
        }))
        .await;
        let v = c.recv().await;
        if ok {
            assert!(v["result"]["content"].is_array(), "{v}");
        } else {
            assert_eq!(v["error"]["code"], -32022, "{v}");
            assert_eq!(v["error"]["data"]["requested"], version);
            assert_eq!(v["error"]["data"]["supported"][0], "2026-07-28");
        }
    }
    c.close().await;
}
