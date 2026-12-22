//! 画布 MCP 服务走一遍真协议（duplex 代替 stdio）：握手、工具表、界面资源、按项目读写。

use std::sync::Arc;

use dock_mcp_apps::canvas::{
    Canvas, RESOURCE_URI, SKILL_CARDS_URI, SKILL_ELEMENTS_URI, SKILL_LAYOUT_URI, SKILL_LIBRARY_URI,
    SKILL_PALETTE_URI, SKILL_PATTERNS_URI, SKILL_PRACTICE_URI, SKILL_STEPS_URI, SKILL_URI,
};
use dock_mcp_apps::stdio::serve;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

struct Client {
    tx: tokio::io::DuplexStream,
    rx: tokio::io::Lines<BufReader<tokio::io::DuplexStream>>,
    next: u64,
}

impl Client {
    async fn call(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        let msg = json!({ "jsonrpc": "2.0", "id": self.next, "method": method, "params": params });
        self.tx
            .write_all(format!("{msg}\n").as_bytes())
            .await
            .unwrap();
        loop {
            let line = self.rx.next_line().await.unwrap().expect("server closed");
            let v: Value = serde_json::from_str(&line).unwrap();
            if v["id"] == json!(self.next) {
                return v;
            }
        }
    }

    async fn tool(&mut self, name: &str, args: Value, cwd: &str) -> Value {
        let r = self
            .call(
                "tools/call",
                json!({ "name": name, "arguments": args, "_meta": { "dock/cwd": cwd, "dock/sessionId": "s1" } }),
            )
            .await;
        r["result"].clone()
    }
}

fn start(root: std::path::PathBuf) -> Client {
    let (client_w, server_r) = tokio::io::duplex(1 << 20);
    let (server_w, client_r) = tokio::io::duplex(1 << 20);
    tokio::spawn(serve(Arc::new(Canvas::new(root)), server_r, server_w));
    Client {
        tx: client_w,
        rx: BufReader::new(client_r).lines(),
        next: 0,
    }
}

/// 回归：`ping` 是 initialize 时代的方法，结果必须是空对象。官方 TypeScript SDK 按
/// `EmptyResultSchema`（strict）校验，多一个 `resultType` 它就判 ping 失败。
#[tokio::test]
async fn ping_result_stays_empty() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = start(dir.path().to_path_buf());
    let pong = c.call("ping", json!({})).await;
    assert_eq!(pong["result"], json!({}));
}

/// 规范（2026-07-28）：每个结果必带 `resultType`，列表 / 读取 / discover 还要 `ttlMs` 与
/// `cacheScope`。Codex 按 schema 校验，缺了就连不上，也不退回 `initialize`。
#[tokio::test]
async fn results_carry_the_2026_07_28_fields() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = start(dir.path().to_path_buf());
    for (method, params) in [
        ("server/discover", json!({})),
        ("tools/list", json!({})),
        ("resources/list", json!({})),
        ("resources/templates/list", json!({})),
        ("resources/read", json!({ "uri": SKILL_URI })),
    ] {
        let r = c.call(method, params).await["result"].clone();
        assert_eq!(r["resultType"], "complete", "{method}");
        assert_eq!(r["cacheScope"], "public", "{method}");
        assert_eq!(r["ttlMs"], 0, "{method}");
        if method == "server/discover" {
            let info = &r["_meta"]["io.modelcontextprotocol/serverInfo"];
            assert_eq!(*info, r["serverInfo"]);
            assert!(info["name"].is_string(), "{info}");
        }
    }
    let cwd = dir.path().to_string_lossy().into_owned();
    let r = c.tool("canvas_read", json!({}), &cwd).await;
    assert_eq!(r["resultType"], "complete");
    assert!(r.get("ttlMs").is_none(), "tools/call 不是可缓存的结果");
}

/// 规范（2026-07-28）：请求 `_meta` 声明了服务器不会的版本，**MUST** 回 `-32022` 并列出会的。
#[tokio::test]
async fn unknown_protocol_version_is_refused_with_the_supported_list() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = start(dir.path().to_path_buf());
    let meta = |v: &str| json!({ "_meta": { "io.modelcontextprotocol/protocolVersion": v } });

    let no = c.call("tools/list", meta("1900-01-01")).await;
    assert_eq!(no["error"]["code"], -32022, "{no}");
    assert_eq!(no["error"]["data"]["requested"], "1900-01-01");
    assert_eq!(no["error"]["data"]["supported"][0], "2026-07-28");

    let yes = c.call("tools/list", meta("2026-07-28")).await;
    assert!(yes["result"]["tools"].is_array(), "{yes}");
}

#[tokio::test]
async fn canvas_speaks_mcp_apps_and_keeps_one_scene_per_project() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = start(dir.path().to_path_buf());

    let hello = c.call("server/discover", json!({})).await;
    assert!(hello["result"]["supportedVersions"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v == "2026-07-28"));
    assert!(hello["result"]["instructions"]
        .as_str()
        .unwrap_or("")
        .contains("canvas_run_steps"));
    let init = c
        .call("initialize", json!({ "protocolVersion": "2025-06-18" }))
        .await;
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert!(init["result"]["instructions"]
        .as_str()
        .unwrap_or("")
        .contains("skill://canvas-mcp/SKILL.md"));

    let resources = c.call("resources/list", json!({})).await;
    let res_uris: Vec<&str> = resources["result"]["resources"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["uri"].as_str())
        .collect();
    for expected in [
        RESOURCE_URI,
        SKILL_URI,
        SKILL_PALETTE_URI,
        SKILL_STEPS_URI,
        SKILL_LIBRARY_URI,
        SKILL_ELEMENTS_URI,
        SKILL_PRACTICE_URI,
        SKILL_PATTERNS_URI,
        SKILL_LAYOUT_URI,
        SKILL_CARDS_URI,
    ] {
        assert!(
            res_uris.contains(&expected),
            "缺资源 {expected}：{res_uris:?}"
        );
    }
    let skill_doc = c.call("resources/read", json!({ "uri": SKILL_URI })).await;
    let skill_text = skill_doc["result"]["contents"][0]["text"].as_str().unwrap();
    assert!(skill_text.contains("canvas_run_steps"), "{skill_text}");

    let tools = c.call("tools/list", json!({})).await;
    let tools = tools["result"]["tools"].as_array().unwrap().clone();
    let by = |n: &str| tools.iter().find(|t| t["name"] == n).unwrap().clone();
    assert_eq!(
        by("canvas_edit")["_meta"]["ui"]["resourceUri"],
        RESOURCE_URI
    );
    assert!(by("canvas_read").get("_meta").is_none(), "读不挂界面");
    assert_eq!(
        by("canvas_save")["_meta"]["ui"]["visibility"],
        json!(["app"])
    );
    // 图形对象：列常用字段（平的标量），其余照收。
    let add_items = &by("canvas_edit")["inputSchema"]["properties"]["add"]["items"];
    assert_eq!(add_items["type"], "object");
    assert_eq!(add_items["additionalProperties"], true);
    for field in ["type", "id", "x", "y", "text", "color", "from", "to"] {
        assert!(add_items["properties"].get(field).is_some(), "{add_items}");
    }
    let ops = &by("canvas_edit")["inputSchema"]["properties"]["ops"]["items"];
    assert!(ops["properties"]["op"]["enum"]
        .as_array()
        .unwrap()
        .iter()
        .any(|o| o == "align"));
    // 模型的工具收成 9 颗：排版是 canvas_edit 的 ops，查找是 canvas_read 的 find，卡片数据走 canvas_html。
    let model_tools: Vec<&str> = tools
        .iter()
        .filter(|t| t["_meta"]["ui"]["visibility"] != json!(["app"]))
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert_eq!(
        model_tools,
        [
            "canvas_pages",
            "canvas_read",
            "canvas_edit",
            "canvas_html",
            "canvas_run_steps",
            "canvas_film",
            "canvas_graph",
            "canvas_library",
            "canvas_guide"
        ],
        "{model_tools:?}"
    );
    for name in ["canvas_run_steps", "canvas_graph", "canvas_guide"] {
        let t = by(name);
        if name != "canvas_guide" {
            assert_eq!(
                t["_meta"]["ui"]["resourceUri"], RESOURCE_URI,
                "{name} 必须挂 UI"
            );
        }
        assert!(tools.iter().any(|t| t["name"] == name), "缺工具 {name}");
    }
    assert!(by("canvas_guide").get("_meta").is_none(), "指南不挂界面");
    let guide = c.tool("canvas_guide", json!({}), "/work/a").await;
    assert_eq!(guide["isError"], false);
    let quick = guide["content"][0]["text"].as_str().unwrap();
    assert!(
        quick.contains("canvas_run_steps") && quick.contains("## Topics"),
        "{guide}"
    );
    let palette = c
        .tool("canvas_guide", json!({ "topics": ["palette"] }), "/work/a")
        .await;
    assert!(
        palette["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Background zones"),
        "{palette}"
    );
    let bad = c
        .tool("canvas_guide", json!({ "topics": ["nope"] }), "/work/a")
        .await;
    assert_eq!(bad["isError"], true, "{bad}");
    let read_props = &by("canvas_read")["inputSchema"]["properties"];
    assert_eq!(read_props["overview"]["type"], "boolean");
    assert_eq!(read_props["ids"]["type"], "array");
    assert_eq!(read_props["ids"]["items"]["type"], "string");
    assert!(
        read_props["ids"].get("properties").is_none(),
        "{read_props}"
    );
    assert_eq!(read_props["related"]["type"], "string");
    let nodes_items = &by("canvas_graph")["inputSchema"]["properties"]["nodes"]["items"];
    assert_eq!(nodes_items["additionalProperties"], true);
    assert!(nodes_items.get("properties").is_none(), "{nodes_items}");

    let res = c
        .call("resources/read", json!({ "uri": RESOURCE_URI }))
        .await;
    let item = &res["result"]["contents"][0];
    assert_eq!(item["mimeType"], "text/html;profile=mcp-app");
    assert!(item["text"].as_str().unwrap().contains("<html"));
    assert!(item["_meta"]["ui"]["csp"]["resourceDomains"].is_array());
    let missing = c
        .call("resources/read", json!({ "uri": "ui://nope" }))
        .await;
    assert!(missing.get("error").is_some());

    // Agent 在项目 A 加图，项目 B 看不到。
    let edited = c
        .tool(
            "canvas_edit",
            json!({ "add": [{ "type": "rectangle", "id": "a", "text": "登录" }] }),
            "/work/a",
        )
        .await;
    assert_eq!(edited["isError"], false, "{edited}");
    assert_eq!(edited["structuredContent"]["added"], json!(["a"]));
    let other = c.tool("canvas_read", json!({}), "/work/b").await;
    assert!(
        other["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("空的"),
        "{other}"
    );

    // 界面载入、画好骨架存回来；之后 Agent 读到的是完整元素。
    let loaded = c.tool("canvas_load", json!({}), "/work/a").await;
    let rev = loaded["structuredContent"]["rev"].as_u64().unwrap();
    assert_eq!(loaded["structuredContent"]["pending"][0]["id"], "a");
    let unchanged = c
        .tool("canvas_load", json!({ "sinceRev": rev }), "/work/a")
        .await;
    assert_eq!(unchanged["structuredContent"]["unchanged"], true);
    let el = json!({ "id": "a", "type": "rectangle", "x": 100, "y": 100, "width": 180, "height": 80,
                     "version": 2, "versionNonce": 1, "isDeleted": false });
    let saved = c
        .tool(
            "canvas_save",
            json!({ "elements": [el], "consumed": ["a"] }),
            "/work/a",
        )
        .await;
    assert_eq!(saved["structuredContent"]["changed"], true, "{saved}");
    let read = c.tool("canvas_read", json!({}), "/work/a").await;
    let text = read["content"][0]["text"].as_str().unwrap();
    assert!(
        text.contains("rectangle id=a") && !text.contains("待画"),
        "{text}"
    );

    // 恰好 {item:[...]} 的包装会被剥掉
    let wrapped = c
        .tool(
            "canvas_edit",
            json!({ "add": { "item": [{ "type": "ellipse", "id": "e1", "text": "圆" }] } }),
            "/work/a",
        )
        .await;
    assert_eq!(wrapped["isError"], false, "{wrapped}");
    let wtext = wrapped["content"][0]["text"].as_str().unwrap();
    assert!(wtext.contains("已自动去掉 item 包装层"), "{wtext}");
    assert_eq!(wrapped["structuredContent"]["unwrappedItem"], true);
    // 工具结果只讲这次改了什么（全量场景交给 canvas_read）。
    assert_eq!(wrapped["structuredContent"]["added"], json!(["e1"]));
    assert!(
        wtext.contains("ellipse id=e1"),
        "结果里要说清新图形：{wtext}"
    );
    assert!(
        !wrapped["structuredContent"]["shapes"].is_array(),
        "不再回全量场景：{wrapped}"
    );

    let read2 = c.tool("canvas_read", json!({}), "/work/a").await;
    assert!(
        read2["structuredContent"]["patches"]
            .as_array()
            .unwrap()
            .len()
            >= 2,
        "{read2}"
    );

    let bad = c
        .tool("canvas_edit", json!({ "delete": ["ghost"] }), "/work/a")
        .await;
    assert_eq!(bad["isError"], true);
    assert!(std::fs::read_dir(dir.path()).unwrap().any(|e| e
        .unwrap()
        .file_name()
        .to_string_lossy()
        .starts_with("work-a-")));
}

/// 终端和桌面端各拉起一个画布服务，同时往同一个项目写：读改写由文件锁串起来，谁的都不丢。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_servers_writing_the_same_project_do_not_lose_edits() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = start(dir.path().to_path_buf());
    let mut b = start(dir.path().to_path_buf());
    let edits = |c: &'static str| {
        (0..15)
            .map(move |i| json!({ "add": [{ "type": "rectangle", "id": format!("{c}{i}"), "x": 0, "y": 0 }] }))
            .collect::<Vec<_>>()
    };
    let run_a = async {
        for e in edits("a") {
            let r = a.tool("canvas_edit", e, "/work/shared").await;
            assert_eq!(r["isError"], false, "{r}");
        }
        a
    };
    let run_b = async {
        for e in edits("b") {
            let r = b.tool("canvas_edit", e, "/work/shared").await;
            assert_eq!(r["isError"], false, "{r}");
        }
        b
    };
    let (mut a, _b) = tokio::join!(run_a, run_b);
    let read = a.tool("canvas_read", json!({}), "/work/shared").await;
    assert_eq!(
        read["structuredContent"]["shapes"]
            .as_array()
            .unwrap()
            .len(),
        30,
        "两边的 30 个都在"
    );
    assert_eq!(
        read["structuredContent"]["rev"], 30,
        "每次编辑一版，不会重号"
    );
}

/// 界面工具：画好的完整元素（版本压过服务端，模拟界面存回来的）。
fn ui_el(id: &str) -> Value {
    json!({ "id": id, "type": "rectangle", "x": 0, "y": 0, "width": 100, "height": 50,
            "version": 2, "versionNonce": 1, "isDeleted": false })
}

async fn three_shapes(c: &mut Client, cwd: &str) {
    let added = c
        .tool(
            "canvas_edit",
            json!({ "add": [
                { "type": "rectangle", "id": "a" },
                { "type": "rectangle", "id": "b" },
                { "type": "rectangle", "id": "c" },
            ] }),
            cwd,
        )
        .await;
    assert_eq!(added["isError"], false, "{added}");
    let els: Vec<Value> = ["a", "b", "c"].iter().map(|id| ui_el(id)).collect();
    let saved = c
        .tool(
            "canvas_save",
            json!({ "elements": els, "consumed": ["a", "b", "c"] }),
            cwd,
        )
        .await;
    assert_eq!(saved["isError"], false, "{saved}");
}

async fn load_ids(c: &mut Client, cwd: &str) -> Vec<String> {
    let loaded = c.tool("canvas_load", json!({}), cwd).await;
    loaded["structuredContent"]["elements"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["id"].as_str().unwrap().to_string())
        .collect()
}

/// 回归：`overview` 只给总数与范围（工具描述这么写），不能把每个图形再列一遍——
/// 大板子正是靠它省上下文；只认 structuredContent 的宿主（如 Claude Code）也一样。
#[tokio::test]
async fn canvas_read_overview_gives_only_totals_and_bounds() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = start(dir.path().to_path_buf());
    let cwd = "/tmp/proj-overview";
    three_shapes(&mut c, cwd).await;

    let r = c
        .tool("canvas_read", json!({ "overview": true }), cwd)
        .await;
    assert_eq!(r["isError"], false, "{r}");
    let sc = &r["structuredContent"];
    assert_eq!(sc["count"], 3, "{sc}");
    assert!(sc.get("bounds").is_some(), "{sc}");
    assert!(sc.get("shapes").is_none(), "overview 不该带逐个图形：{sc}");
    assert!(sc.get("patches").is_none(), "{sc}");
    let text = r["content"][0]["text"].as_str().unwrap();
    assert_eq!(text.lines().count(), 1, "overview 正文只一行：{text}");
    assert!(text.contains("3 个图形"), "{text}");

    // 不带 overview 仍是全量
    let full = c.tool("canvas_read", json!({}), cwd).await;
    assert_eq!(
        full["structuredContent"]["shapes"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
}

/// 回归：layer 要真改「渲染顺序」（Excalidraw 按数组顺序画，index 只是持久化的 z 序键）。
#[tokio::test]
async fn canvas_layer_moves_array_order_and_index() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = start(dir.path().to_path_buf());
    let cwd = "/work/layer";
    three_shapes(&mut c, cwd).await;

    let layered = c
        .tool(
            "canvas_edit",
            json!({ "ops": [{ "op": "layer", "ids": ["a"], "to": "front" }] }),
            cwd,
        )
        .await;
    assert_eq!(layered["isError"], false, "{layered}");

    let ids = load_ids(&mut c, cwd).await;
    assert_eq!(
        ids,
        vec!["b", "c", "a"],
        "front 之后 a 要排在最后（数组顺序=渲染顺序）"
    );

    let loaded = c.tool("canvas_load", json!({}), cwd).await;
    let elements = loaded["structuredContent"]["elements"].as_array().unwrap();
    let idx = |id: &str| {
        elements.iter().find(|e| e["id"] == json!(id)).unwrap()["index"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert!(
        idx("a") > idx("b") && idx("a") > idx("c"),
        "a 的 index 要最大：a={} b={} c={}",
        idx("a"),
        idx("b"),
        idx("c")
    );

    // back 回到最前。
    let back = c
        .tool(
            "canvas_edit",
            json!({ "ops": [{ "op": "layer", "ids": ["a"], "to": "back" }] }),
            cwd,
        )
        .await;
    assert_eq!(back["isError"], false, "{back}");
    assert_eq!(load_ids(&mut c, cwd).await, vec!["a", "b", "c"]);
}

/// 回归：界面的数组顺序（= z 序）要能被服务端采纳，用户拖的层序才留得住。
#[tokio::test]
async fn canvas_save_keeps_ui_array_order() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = start(dir.path().to_path_buf());
    let cwd = "/work/order";
    three_shapes(&mut c, cwd).await;

    let saved = c
        .tool(
            "canvas_save",
            json!({ "elements": [ui_el("a"), ui_el("b"), ui_el("c")], "order": ["c", "a", "b"] }),
            cwd,
        )
        .await;
    assert_eq!(saved["isError"], false, "{saved}");
    assert_eq!(load_ids(&mut c, cwd).await, vec!["c", "a", "b"]);
}

/// 回归：复制时两端都在选区里的骨架箭头跟着走，绑定改到副本上，只沿放置方向平移。
#[tokio::test]
async fn canvas_duplicate_retargets_pending_arrow_and_shifts_by_place() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = start(dir.path().to_path_buf());
    let cwd = "/work/dup";
    let edited = c
        .tool(
            "canvas_edit",
            json!({ "add": [
                { "type": "rectangle", "id": "a", "x": 100, "y": 0 },
                { "type": "rectangle", "id": "b", "x": 400, "y": 0 },
                { "type": "arrow", "id": "edge", "from": "a", "to": "b" }
            ] }),
            cwd,
        )
        .await;
    assert_eq!(edited["isError"], false, "{edited}");
    let duplicated = c
        .tool(
            "canvas_edit",
            json!({ "ops": [{ "op": "duplicate", "ids": ["a", "b"], "place": "right" }] }),
            cwd,
        )
        .await;
    assert_eq!(duplicated["isError"], false, "{duplicated}");
    let loaded = c.tool("canvas_load", json!({}), cwd).await;
    let pending = loaded["structuredContent"]["pending"].as_array().unwrap();
    let find = |id: &str| {
        pending
            .iter()
            .find(|e| e["id"] == id)
            .unwrap_or_else(|| panic!("没有 {id}：{pending:?}"))
    };
    let edge = find("edge-copy");
    assert_eq!(edge["start"]["id"], "a-copy");
    assert_eq!(edge["end"]["id"], "b-copy");
    let a = find("a");
    let a_copy = find("a-copy");
    let ax = a["x"].as_f64().unwrap();
    let ay = a["y"].as_f64().unwrap();
    let cx = a_copy["x"].as_f64().unwrap();
    let cy = a_copy["y"].as_f64().unwrap();
    assert!(cx > ax + 100.0, "a-copy.x={cx} a.x={ax}");
    assert!((cy - ay).abs() < 1e-6, "y 不变：{cy} vs {ay}");
}

/// `canvas_run_steps` 返回轻量摘要给模型，时间轴（每拍的改动）走 `canvas_load` 给界面回放。
#[tokio::test]
async fn canvas_run_steps_protocol_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = start(dir.path().to_path_buf());
    let cwd = "/work/steps";

    let res = c
        .tool(
            "canvas_run_steps",
            json!({
                "steps": [
                    {
                        "say": "1. 放入网关与服务",
                        "do": [{
                            "op": "graph",
                            "nodes": [
                                { "id": "gw", "text": "Gateway", "color": "blue" },
                                { "id": "svc", "text": "Order", "color": "violet" }
                            ],
                            "edges": [{ "id": "e1", "from": "gw", "to": "svc", "text": "gRPC" }],
                            "layout": "row"
                        }]
                    },
                    {
                        "say": "2. 发送脉冲",
                        "do": [
                            { "op": "pulse", "id": "gw" },
                            { "op": "send", "from": "gw", "to": "svc", "color": "blue" }
                        ]
                    }
                ]
            }),
            cwd,
        )
        .await;
    assert_eq!(res["isError"], false, "{res}");
    assert_eq!(res["structuredContent"]["steps"], 2);
    assert!(
        res["structuredContent"].get("trace").is_none(),
        "trace 不进模型工具返回，避免挤占上下文：{res}"
    );

    let loaded = c.tool("canvas_load", json!({}), cwd).await;
    let trace = loaded["structuredContent"]["trace"].as_array().unwrap();
    assert_eq!(trace.len(), 2);
    assert_eq!(trace[0]["say"], "1. 放入网关与服务");
    assert_eq!(trace[0]["v"], 2);
    assert_eq!(
        trace[0]["beats"][0]["setPending"].as_array().unwrap().len(),
        3
    );
    assert_eq!(trace[1]["beats"][1]["cue"]["arrowId"], "e1");
    assert_eq!(trace[1]["beats"][1]["cue"]["color"], "#1971c2");
    assert!(
        res["structuredContent"]["seconds"].as_f64().unwrap() > 1.0,
        "{res}"
    );
    assert!(
        res["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("播放约"),
        "{res}"
    );
}

/// 多页画布隔离与通用 `_meta["cwd"]` 支持（不依赖 Dock 专属字段）。
#[tokio::test]
async fn canvas_multi_page_isolation_and_generic_cwd() {
    async fn call_generic(c: &mut Client, name: &str, args: Value) -> Value {
        let r = c
            .call(
                "tools/call",
                json!({ "name": name, "arguments": args, "_meta": { "cwd": "/generic/harness" } }),
            )
            .await;
        r["result"].clone()
    }

    let dir = tempfile::tempdir().unwrap();
    let mut c = start(dir.path().to_path_buf());

    // 默认页写入一个矩形
    let r1 = call_generic(
        &mut c,
        "canvas_edit",
        json!({ "add": [{ "type": "rectangle", "id": "p1_box", "text": "Main Box" }] }),
    )
    .await;
    assert_eq!(r1["isError"], false, "{r1}");

    // 创建第 2 页并切换过去
    let created = call_generic(
        &mut c,
        "canvas_pages",
        json!({ "action": "create", "title": "状态机", "id": "fsm" }),
    )
    .await;
    assert_eq!(created["isError"], false, "{created}");
    assert_eq!(created["structuredContent"]["activePage"], "fsm");

    // 即使携带第 1 页的 sinceRev=1，因为页面换成了 fsm 且 manifestRev 变了，不能回 unchanged=true
    let loaded_fsm = call_generic(
        &mut c,
        "canvas_load",
        json!({ "sinceRev": 1, "sincePage": "main", "sinceManifestRev": 0 }),
    )
    .await;
    assert_ne!(loaded_fsm["structuredContent"]["unchanged"], true);
    assert_eq!(loaded_fsm["structuredContent"]["page"], "fsm");
    assert!(loaded_fsm["structuredContent"]["pending"]
        .as_array()
        .unwrap()
        .is_empty());

    // 在第 2 页加图形，不串入第 1 页
    let r2 = call_generic(
        &mut c,
        "canvas_edit",
        json!({ "add": [{ "type": "diamond", "id": "p2_node", "text": "Idle" }] }),
    )
    .await;
    assert_eq!(r2["isError"], false, "{r2}");

    // 通过可选 `page` 参数读取第 1 页内容，仍能看到 p1_box 而不是 p2_node
    let read_p1 = call_generic(&mut c, "canvas_read", json!({ "page": "main" })).await;
    let p1_text = read_p1["content"][0]["text"].as_str().unwrap();
    assert!(
        p1_text.contains("p1_box") && !p1_text.contains("p2_node"),
        "{p1_text}"
    );

    // 删掉 fsm 后自动切回 main
    let deleted = call_generic(
        &mut c,
        "canvas_pages",
        json!({ "action": "delete", "page": "fsm" }),
    )
    .await;
    assert_eq!(deleted["structuredContent"]["activePage"], "main");
}

#[tokio::test]
async fn canvas_library_returns_catalog_and_stamps_work_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = start(dir.path().to_path_buf());
    let cwd = "/tmp/stamp-e2e";

    // 1) 资源清单含 library reference
    let res = c
        .call("resources/read", json!({ "uri": SKILL_LIBRARY_URI }))
        .await;
    let md = res["result"]["contents"][0]["text"].as_str().unwrap();
    assert!(md.contains("canvas_library"));

    // 2) canvas_library 按关键词检索 + preview: true 返回真实图鉴 PNG
    let lib = c
        .tool(
            "canvas_library",
            json!({ "query": "redis", "category": "logos", "preview": true }),
            cwd,
        )
        .await;
    assert_eq!(lib["isError"], false, "{lib}");
    let items = lib["structuredContent"]["items"].as_array().unwrap();
    assert!(items.iter().any(|x| x["id"] == "logo/redis"));
    let blocks = lib["content"].as_array().unwrap();
    assert_eq!(blocks[0]["type"], "text");
    assert_eq!(blocks[1]["type"], "image");
    assert_eq!(blocks[1]["mimeType"], "image/png");
    assert!(!blocks[1]["data"].as_str().unwrap().is_empty());

    // 3) canvas_run_steps 混用 stamp 节点、连线与导演提示，并折叠返回摘要
    let run = c
        .tool(
            "canvas_run_steps",
            json!({
                "steps": [
                    {
                        "say": "1. 放入用户与 Redis 缓存",
                        "do": [
                            {
                                "op": "graph",
                                "nodes": [
                                    { "id": "u", "stamp": "logo/kubernetes", "text": "用户" },
                                    { "id": "r", "stamp": "logo/redis", "text": "缓存" }
                                ],
                                "edges": [
                                    { "id": "e1", "from": "u", "to": "r", "text": "GET" }
                                ],
                                "layout": "row"
                            },
                            { "op": "pulse", "id": "u" },
                            { "op": "send", "from": "u", "to": "r" }
                        ]
                    }
                ]
            }),
            cwd,
        )
        .await;
    assert_eq!(run["isError"], false, "{run}");
    let read = c.tool("canvas_read", json!({}), cwd).await;
    let shapes = read["structuredContent"]["shapes"].as_array().unwrap();
    // 折叠为 u、r、e1 共 3 个逻辑图形（而非数十个原始线条）
    assert_eq!(shapes.len(), 3, "{read}");
    let patches = read["structuredContent"]["patches"].as_array().unwrap();
    let u_patch = patches.iter().find(|p| p["id"] == "u").unwrap();
    assert!(u_patch.get("stroke").is_none());
    assert!(u_patch.get("fill").is_none());
    assert_eq!(u_patch["stamp"], "logo/kubernetes");
}

#[tokio::test]
async fn canvas_duplicate_stamp_and_graph_layered_lr_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = start(dir.path().to_path_buf());
    let cwd = "/tmp/stamp-dup-e2e";

    let gr = c
        .tool(
            "canvas_graph",
            json!({
                "nodes": [
                    { "id": "gw", "stamp": "sys/gateway-bar", "text": "API 网关" },
                    { "id": "w1", "stamp": "logo/kubernetes", "text": "Worker #1" }
                ],
                "edges": [{ "id": "e1", "from": "gw", "to": "w1", "text": "dispatch" }],
                "layout": "layered_lr"
            }),
            cwd,
        )
        .await;
    assert_eq!(gr["isError"], false, "{gr}");

    let dup = c
        .tool(
            "canvas_edit",
            json!({ "ops": [{
                "op": "duplicate",
                "ids": ["w1"],
                "count": 2,
                "place": "below",
                "texts": ["Worker #2", "Worker #3"]
            }] }),
            cwd,
        )
        .await;
    assert_eq!(dup["isError"], false, "{dup}");
    let dup_ids = dup["structuredContent"]["added"].as_array().unwrap();
    assert_eq!(dup_ids.len(), 2, "{dup}");

    let read = c.tool("canvas_read", json!({}), cwd).await;
    let shapes = read["structuredContent"]["shapes"].as_array().unwrap();
    // gw + w1 + e1 + 2 个复制出来的 worker = 5 个逻辑实体
    assert_eq!(shapes.len(), 5, "{read}");
    let summary_text = read["content"][0]["text"].as_str().unwrap();
    assert!(summary_text.contains("Worker #2"), "{summary_text}");
    assert!(summary_text.contains("Worker #3"), "{summary_text}");

    let patches = read["structuredContent"]["patches"].as_array().unwrap();
    let gw_p = patches.iter().find(|p| p["id"] == "gw").unwrap();
    let w1_p = patches.iter().find(|p| p["id"] == "w1").unwrap();
    let gw_x = gw_p["x"].as_f64().unwrap();
    let gw_w = gw_p["width"].as_f64().unwrap();
    let w1_x = w1_p["x"].as_f64().unwrap();
    assert!(
        w1_x - (gw_x + gw_w) >= 120.0,
        "layered_lr 列距过窄: {gw_x}+{gw_w} -> {w1_x}"
    );
}

/// HTML 卡片走一遍真协议：建（文件按版本落在项目的 cards/ 下，HTML 不进场景）、读、
/// 局部改出新版、只换数据、界面读卡片 / 存页面数据 / 回滚。
#[tokio::test]
async fn html_cards_live_on_the_board_with_versioned_files() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = start(dir.path().to_path_buf());
    let cwd = "/work/cards";
    let page = "<!doctype html><html><head></head><body><h1>Q1</h1><script>document.body.dataset.n=dock.data&&dock.data.n</script></body></html>";

    let tools = c.call("tools/list", json!({})).await;
    let tools = tools["result"]["tools"].as_array().unwrap().clone();
    let by = |n: &str| tools.iter().find(|t| t["name"] == n).unwrap().clone();
    assert_eq!(
        by("canvas_html")["_meta"]["ui"]["resourceUri"],
        RESOURCE_URI
    );
    for app in ["canvas_card", "canvas_card_data", "canvas_card_rollback"] {
        assert_eq!(
            by(app)["_meta"]["ui"]["visibility"],
            json!(["app"]),
            "{app}"
        );
    }
    // search_tool 按描述检索：结构图谱与交互网页两类词都要在。
    let html_desc = by("canvas_html")["description"]
        .as_str()
        .unwrap()
        .to_lowercase();
    for word in [
        "html",
        "dashboard",
        "chart",
        "table",
        "prototype",
        "ui",
        "interactive",
    ] {
        assert!(html_desc.contains(word), "canvas_html 描述缺「{word}」");
    }
    let edit_desc = by("canvas_edit")["description"]
        .as_str()
        .unwrap()
        .to_lowercase();
    for word in [
        "diagram",
        "architecture",
        "flowchart",
        "whiteboard",
        "sketch",
    ] {
        assert!(edit_desc.contains(word), "canvas_edit 描述缺「{word}」");
    }

    let made = c
        .tool(
            "canvas_html",
            json!({ "id": "kpi", "title": "季度指标", "html": page, "data": { "n": 1 }, "open": "full" }),
            cwd,
        )
        .await;
    assert_eq!(made["isError"], false, "{made}");
    let text = made["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("已创建卡片 kpi「季度指标」v1"), "{text}");
    assert_eq!(made["structuredContent"]["open"], "full");
    assert_eq!(made["structuredContent"]["card"]["id"], "kpi");

    let proj = std::fs::read_dir(dir.path())
        .unwrap()
        .flatten()
        .find(|e| e.path().is_dir())
        .unwrap()
        .path();
    assert!(proj.join("cards/kpi/v1.html").is_file());
    assert!(proj.join("cards/kpi/data.json").is_file());
    let scene_text = std::fs::read_to_string(proj.join("scene.json")).unwrap();
    assert!(!scene_text.contains("<h1>"), "HTML 不进 scene.json");
    assert!(scene_text.contains("dock-card://kpi"));

    let read = c.tool("canvas_read", json!({}), cwd).await;
    let board = read["content"][0]["text"].as_str().unwrap();
    assert!(board.contains("html id=kpi「季度指标 v1」"), "{board}");

    let patched = c
        .tool(
            "canvas_html",
            json!({ "id": "kpi", "old_string": "<h1>Q1</h1>", "new_string": "<h1>Q2</h1>", "note": "换成二季度" }),
            cwd,
        )
        .await;
    assert_eq!(patched["isError"], false, "{patched}");
    assert!(patched["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("v2"));
    let twice = c
        .tool(
            "canvas_html",
            json!({ "id": "kpi", "old_string": "<h1>Q1</h1>", "new_string": "x" }),
            cwd,
        )
        .await;
    assert_eq!(twice["isError"], true, "旧文本已经不在了");

    let data = c
        .tool(
            "canvas_html",
            json!({ "id": "kpi", "data": { "n": 2 } }),
            cwd,
        )
        .await;
    assert_eq!(data["isError"], false, "{data}");
    assert!(data["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("仍是 v2"));

    // 界面：读卡片、存页面里改的数据、回滚。
    let loaded = c.tool("canvas_card", json!({ "card": "kpi" }), cwd).await;
    assert_eq!(loaded["structuredContent"]["version"], 2);
    assert!(loaded["structuredContent"]["html"]
        .as_str()
        .unwrap()
        .contains("Q2"));
    assert_eq!(loaded["structuredContent"]["data"], json!({ "n": 2 }));
    let saved = c
        .tool(
            "canvas_card_data",
            json!({ "card": "kpi", "data": { "n": 7, "picked": "east" } }),
            cwd,
        )
        .await;
    assert_eq!(saved["isError"], false, "{saved}");
    let back = c
        .tool(
            "canvas_card_rollback",
            json!({ "card": "kpi", "version": 1 }),
            cwd,
        )
        .await;
    assert_eq!(back["isError"], false, "{back}");
    assert_eq!(back["structuredContent"]["touched"], json!(["kpi"]));

    let card = c.tool("canvas_read", json!({ "card": "kpi" }), cwd).await;
    let text = card["content"][0]["text"].as_str().unwrap();
    assert!(
        text.contains("最新 v3") && text.contains("v3 回滚到 v1"),
        "{text}"
    );
    assert!(text.contains("<h1>Q1</h1>"), "回滚后是 v1 的页面");
    assert!(
        text.contains("\"picked\":\"east\""),
        "模型看得到用户在页面里改的数据：{text}"
    );
    let old = c
        .tool("canvas_read", json!({ "card": "kpi", "version": 2 }), cwd)
        .await;
    assert!(old["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("<h1>Q2</h1>"));

    // 卡片 id 不能拿来穿路径；不是卡片的图形不认内容字段。
    let evil = c.tool("canvas_card", json!({ "card": "../x" }), cwd).await;
    assert_eq!(evil["isError"], true);
    c.tool(
        "canvas_edit",
        json!({ "add": [{ "type": "rectangle", "id": "box" }] }),
        cwd,
    )
    .await;
    let wrong = c
        .tool("canvas_html", json!({ "id": "box", "data": {} }), cwd)
        .await;
    assert_eq!(wrong["isError"], true);
    assert!(wrong["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("不是 HTML 卡片"));
}

/// 只打开看（`{ id, open }`）不出新版、不存盘；`canvas_read { find }` 代替原来的 canvas_find；
/// canvas_edit 不建卡片、不改卡片内容；版面提示带可以照抄的 fix。
#[tokio::test]
async fn converged_tools_open_find_and_fix() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = start(dir.path().to_path_buf());
    let cwd = "/work/converged";
    let page = "<!doctype html><html><head></head><body>x</body></html>";
    let made = c
        .tool(
            "canvas_html",
            json!({ "id": "k", "title": "K", "html": page }),
            cwd,
        )
        .await;
    assert_eq!(made["isError"], false, "{made}");
    let rev = made["structuredContent"]["rev"].clone();
    let opened = c
        .tool("canvas_html", json!({ "id": "k", "open": "full" }), cwd)
        .await;
    assert_eq!(opened["isError"], false, "{opened}");
    assert_eq!(opened["structuredContent"]["open"], "full");
    assert_eq!(opened["structuredContent"]["focus"], json!(["k"]));
    let loaded = c.tool("canvas_load", json!({}), cwd).await;
    assert_eq!(loaded["structuredContent"]["rev"], rev, "只打开不存盘");
    let nothing = c.tool("canvas_html", json!({ "id": "k" }), cwd).await;
    assert_eq!(nothing["isError"], true, "{nothing}");

    let refused = c
        .tool(
            "canvas_edit",
            json!({ "update": [{ "id": "k", "data": { "n": 1 } }] }),
            cwd,
        )
        .await;
    assert_eq!(refused["isError"], true);
    assert!(refused["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("canvas_html"));

    c.tool(
        "canvas_edit",
        json!({ "add": [
            { "type": "rectangle", "id": "a", "x": 1000, "y": 0, "width": 200, "height": 100, "text": "Alpha" },
            { "type": "rectangle", "id": "b", "x": 1150, "y": 50, "width": 200, "height": 100, "text": "Beta" }
        ] }),
        cwd,
    )
    .await;
    let found = c
        .tool("canvas_read", json!({ "find": [{ "text": "alp" }] }), cwd)
        .await;
    assert_eq!(found["structuredContent"]["found"], json!(["a"]), "{found}");

    let edited = c
        .tool(
            "canvas_edit",
            json!({ "update": [{ "id": "b", "text": "Beta 2" }] }),
            cwd,
        )
        .await;
    let warnings = edited["structuredContent"]["warnings"].as_array().unwrap();
    let fix = warnings
        .iter()
        .find(|w| w["text"].as_str().unwrap().contains("部分重叠"))
        .and_then(|w| w.get("fix"))
        .unwrap_or_else(|| panic!("{edited}"))
        .clone();
    let fixed = c.tool("canvas_edit", fix, cwd).await;
    assert_eq!(fixed["isError"], false, "{fixed}");
    assert!(
        fixed["structuredContent"].get("warnings").is_none(),
        "照 fix 改完没有提示了：{fixed}"
    );
}

/// 24 kHz 单声道 16 位的一段静音。
fn wav(ms: usize) -> Vec<u8> {
    let len = (ms * 48) as u32;
    let mut b = b"RIFF".to_vec();
    b.extend((36 + len).to_le_bytes());
    b.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    b.extend(24_000u32.to_le_bytes());
    b.extend(48_000u32.to_le_bytes());
    b.extend(b"\x02\0\x10\0data");
    b.extend(len.to_le_bytes());
    b.resize(44 + len as usize, 0);
    b
}

/// 配音：没配 `[tts]` 是「没开」；配了（不用重启）回音频；合成的那几秒画布照样能改。
#[tokio::test]
async fn speech_follows_the_config_and_does_not_hold_the_board() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let board = Canvas::new(dir.path().join("data")).with_dock_home(home.clone());
    let (client_w, server_r) = tokio::io::duplex(1 << 20);
    let (server_w, client_r) = tokio::io::duplex(1 << 20);
    tokio::spawn(serve(Arc::new(board), server_r, server_w));
    let mut c = Client {
        tx: client_w,
        rx: BufReader::new(client_r).lines(),
        next: 0,
    };
    let cwd = "/tmp/speech";
    let off = c.tool("canvas_speech", json!({}), cwd).await;
    assert_eq!(off["structuredContent"]["enabled"], false, "{off}");
    let no = c
        .tool("canvas_speech", json!({ "text": "你好" }), cwd)
        .await;
    assert_eq!(no["isError"], true);
    // 写错了和没配分得清：带着原因
    std::fs::write(
        home.join("config.toml"),
        "[tts]\napi_base_url = \"没有协议\"\n",
    )
    .unwrap();
    let wrong = c.tool("canvas_speech", json!({}), cwd).await;
    assert_eq!(wrong["structuredContent"]["enabled"], false, "{wrong}");
    let why = wrong["structuredContent"]["error"].as_str().unwrap();
    assert!(why.contains("api_base_url"), "{why}");

    // 假的语音服务：收到请求后压着，等放行才回。
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let (release, released) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(async move {
        let (mut s, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 4096];
        let _ = tokio::io::AsyncReadExt::read(&mut s, &mut buf).await;
        released.await.unwrap();
        let body = wav(750);
        let head = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n", body.len());
        s.write_all(head.as_bytes()).await.unwrap();
        s.write_all(&body).await.unwrap();
    });
    std::fs::write(
        home.join("config.toml"),
        format!("[tts]\napi_base_url = \"{base}\"\nvoice = \"me\"\n"),
    )
    .unwrap();
    let on = c.tool("canvas_speech", json!({}), cwd).await;
    assert_eq!(on["structuredContent"]["enabled"], true, "{on}");
    assert_eq!(on["structuredContent"]["voice"], "me");
    assert_eq!(on["structuredContent"]["id"].as_str().unwrap().len(), 16);

    let ask = json!({ "jsonrpc": "2.0", "id": "speech", "method": "tools/call",
        "params": { "name": "canvas_speech", "arguments": { "text": "你好" } } });
    c.tx.write_all(format!("{ask}\n").as_bytes()).await.unwrap();
    // 配音还压着，改画布先回来了
    let edit = c
        .tool(
            "canvas_edit",
            json!({ "add": [{ "type": "rectangle", "id": "a", "x": 0, "y": 0 }] }),
            cwd,
        )
        .await;
    assert_eq!(edit["isError"], false, "{edit}");
    release.send(()).unwrap();
    let line = c.rx.next_line().await.unwrap().unwrap();
    let got: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(got["id"], "speech");
    let sc = &got["result"]["structuredContent"];
    assert_eq!(sc["seconds"], 0.75, "{got}");
    assert!(sc["audio"].as_str().unwrap().starts_with("UklGR"));

    let list = c.call("tools/list", json!({})).await;
    let tools = list["result"]["tools"].as_array().unwrap().clone();
    let t = tools.iter().find(|t| t["name"] == "canvas_speech").unwrap();
    assert_eq!(t["_meta"]["ui"]["visibility"], json!(["app"]));
    assert!(t["inputSchema"]["properties"].get("page").is_none());
}
