//! 内置白板（`dock mcp whiteboard`）：Excalidraw 界面 + 按项目存的场景。
//!
//! - 模型用 `whiteboard_read`（读，不挂界面）、`whiteboard_edit`（改，挂界面 `ui://whiteboard/board.html`），
//!   以及 group/align/style/layer/fit_text/distribute/layout/place/graph（布局与样式，避免塞进 edit 撑爆 schema）；
//! - 界面用只给界面的 `whiteboard_load` / `whiteboard_save` 读写同一份场景；
//! - 场景按 Dock 带来的 `_meta["dock/cwd"]` 分项目：`$DOCK_HOME/apps/whiteboard/<项目目录名>/scene.json`。

pub mod library;
pub mod scene;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use crate::stdio::{tool_result, App, BoxFuture};
use scene::Scene;

/// Dock 里的服务器键名：公名 `mcp_whiteboard__*`。
pub const SERVER_NAME: &str = "whiteboard";
pub const RESOURCE_URI: &str = "ui://whiteboard/board.html";
pub const SKILL_URI: &str = "skill://whiteboard-mcp/SKILL.md";
pub const SKILL_PALETTE_URI: &str = "skill://whiteboard-mcp/references/palette.md";
pub const SKILL_STEPS_URI: &str = "skill://whiteboard-mcp/references/steps.md";
pub const SKILL_LIBRARY_URI: &str = "skill://whiteboard-mcp/references/library.md";
const MIME: &str = "text/html;profile=mcp-app";
const MD_MIME: &str = "text/markdown";
/// 支持从 `_meta` 读取的工作目录键（先 Dock 惯例，再通用 MCP 宿主惯例）。
const META_CWDS: &[&str] = &["dock/cwd", "cwd", "workspaceFolder"];

const INSTRUCTIONS: &str = concat!(
    "Persistent, live-editable multi-page Excalidraw whiteboard shared with the user.\n",
    "- Read before modifying an existing board (`whiteboard_read`, or `whiteboard_find` to locate shapes).\n",
    "- Use built-in curated hand-drawn icons & system stamps via `whiteboard_library` (`preview: true` returns labeled visual catalog PNGs; `query` filters by keyword/category). Insert stamps via `{\"type\":\"stamp\",\"stamp\":\"logo/kubernetes\",\"id\":\"k8s\"}` in `edit`/`run_steps`, or `{ \"id\": \"db\", \"stamp\": \"sys/relational-db\" }` directly as `whiteboard_graph` nodes.\n",
    "- Manage multiple board tabs/pages with `whiteboard_pages` (`list|create|switch|rename|delete`); any read/edit tool also accepts optional `page` (id or title, defaults to the active page).\n",
    "- Prefer `whiteboard_run_steps` when building or explaining multi-part diagrams: group changes into `steps: [{ say, do }]` so the user watches each construction step unfold live in the whiteboard app (with optional `focus`, `pulse`, `point`, `send` director cues) while still keeping the final board directly editable.\n",
    "- Prefer `graph` (`whiteboard_graph` or `{ \"op\": \"graph\", ... }` inside `run_steps`) for node-and-edge topologies instead of guessing coordinates; edges auto-route around obstacles.\n",
    "- Use the semantic `color` shorthand (`blue|violet|green|teal|orange|yellow|red|pink|gray|black`) for harmonious stroke+fill pairs (explicit `stroke`/`fill` override it).\n",
    "- Read the full playbook via MCP resources `skill://whiteboard-mcp/SKILL.md` (plus `references/steps.md`, `references/palette.md`, and `references/library.md`), or call `whiteboard_guide`. Inspect the real rendered pixels with the UI `snapshot` view tool (exposed as `app_whiteboard__snapshot` in Dock)."
);

/// 构建好的界面（`dock-integrations/dock-mcp-apps/web/whiteboard`，`npm run build` 生成）。
const BOARD_HTML: &str = include_str!("../../assets/whiteboard.html");

/// 中文手写字体（Xiaolai，12 MB）不打进界面：联网时从这里取，离线退回系统字体。
const FONT_CDN: &str = "https://esm.sh";

const READ_DESC: &str = "Read the project's whiteboard: every shape with id/type/label/position/size/colors/arrow endpoints, plus reusable `patches` you can copy into whiteboard_edit update/add. The board is shared with the user — read before editing. Pass optional `page` to target a specific tab (defaults to active page).\n\nScope it on a big board: `overview` (just the totals and the board bounds), `ids` (only these shapes), `related` (this shape plus its container, label, arrow ends, arrows pointing at it, and its group). Find shapes by meaning with whiteboard_find instead of guessing ids.\n\nFor recommended pastel palettes, dark-mode colors, zone boxes (`opacity: 35`), and readability rules, call `whiteboard_guide`.\n\nTo SEE what the board actually looks like (the real rendering, not coordinates), use the UI `snapshot` view tool (exposed as `app_whiteboard__snapshot` in Dock) — calling any UI-enabled tool opens the board panel, after which view tools are available.";

const EDIT_DESC: &str = concat!(
    "Edit the project's whiteboard (Excalidraw; user sees it too). One call: `clear`?, `delete`? (id strings), ",
    "`update`? (objects), `add`? (objects). Whole edit is atomic.\n\n",
    "`add`/`update` MUST be flat arrays of objects — NOT {\"item\": [...]}. ",
    "Example: \"add\": [{\"type\":\"rectangle\",\"x\":0,\"y\":0,\"color\":\"blue\"}].\n\n",
    "Shape fields (validated server-side): `type` ∈ rectangle|ellipse|diamond|text|arrow|line|stamp; `id`?; ",
    "`stamp`? (built-in catalog stamp id e.g. `logo/kubernetes`, `sys/relational-db`, `person/user`; implies `type: \"stamp\"`); ",
    "`x`/`y`/`width`/`height`? (for stamps, omitting width/height uses balanced defaults, passing one scales proportionally); `text`? (label inside shape / replaces stamp label or adds caption below / on arrow); ",
    "`color`? (semantic palette: blue|violet|green|teal|orange|yellow|red|pink|gray|black -> sets paired stroke+fill); ",
    "`stroke`? / `fill`? (#rrggbb or transparent, overrides `color`); `strokeStyle`? ∈ solid|dashed|dotted; `strokeWidth`? (0..20); ",
    "`opacity`? (0..100, e.g. 35 for translucent background zones); `roundness`? (round|sharp|proportional|bool); ",
    "`from`/`to`? (arrow/line endpoint shape ids, auto-routed around obstacles); ",
    "`startArrowhead`/`endArrowhead`? ∈ arrow|bar|dot|triangle|none|null; `fontSize`? (text shapes). ",
    "Omit x/y to stack new shapes in a column to the right of existing content. ",
    "Give short ids to shapes you will connect or update later.\n\n",
    "Prefer `whiteboard_run_steps` for multi-step diagrams/explanations; for standalone layout ops use the dedicated whiteboard_* tools. Call `whiteboard_guide` or read `skill://whiteboard-mcp/SKILL.md`."
);

const RUN_STEPS_DESC: &str = concat!(
    "Execute a sequence of named construction steps atomically in one call (`steps: [{ say, do }]`). ",
    "While streaming, the UI reveals the step checklist and draft live; on completion, the UI steps through each phase with subtitles and visual director cues without locking user editing.\n\n",
    "`steps` is a flat array of `{ \"say\": \"short user-facing step caption\", \"do\": [ ...actions ] }` (1..40 steps).\n",
    "Each action in `do` is an object with `op`:\n",
    "- Scene ops: `edit` (`clear`/`delete`/`update`/`add`), `graph` (`nodes`/`edges`/`layout`...), `style`, `layer` (works on pending & drawn shapes), `align`, `distribute`, `layout`, `place`, `fit_text`, `duplicate`, `group`.\n",
    "- Director cues (non-destructive overlay): `focus` (`ids`: string[]), `pulse` (`id`, `durationMs`?), `point` (`id` or `x`/`y`, `durationMs`?), `send` (`from`, `to` or `arrowId`, `color`?, `durationMs`?).\n",
    "Give short `id`s to shapes so later steps and cues (`pulse`/`send`/`layer`) can reference them. Read `skill://whiteboard-mcp/references/steps.md` for full examples."
);

const SKILL_MD: &str = r##"---
name: whiteboard-mcp
description: Playbook for drawing clear, stepped, live-animated Excalidraw diagrams on Dock Whiteboard via MCP (`whiteboard_run_steps`, `whiteboard_graph`, `whiteboard_edit`, and director cues).
---

# Dock Whiteboard MCP Skill

Dock Whiteboard is a **live, persistent, collaborative Excalidraw canvas** shared between the model and the user. Every mutation persists to the project scene (`scene.json`), streams partial drafts while the tool call is still generating, and lets the user take over and edit at any time.

## Core Workflow

1. **Inspect first when modifying an existing board**
   - Call `whiteboard_read` (`overview: true` on large boards) or `whiteboard_find` before placing new boxes on an occupied canvas.
2. **Default to `whiteboard_run_steps` for explanations & multi-part diagrams**
   - Break a diagram into 3–8 logical steps (`steps: [{ say, do }]`) rather than dumping 30 raw elements in one opaque batch.
   - Example narrative arc:
     1. Lay down main topology with `{ "op": "graph", "nodes": [...], "edges": [...] }`
     2. Add translucent background zones (`opacity: 35`, `roundness: "round"`) and push them behind with `{ "op": "layer", "ids": [...], "to": "back" }`
     3. Highlight or trace key data flows using `{ "op": "pulse", ... }` / `{ "op": "send", ... }` / `{ "op": "point", ... }`
3. **Never guess coordinates for topologies**
   - Use `whiteboard_graph` (or `{ "op": "graph", ... }`) with `nodes` + `edges` and `layout` (`layered` | `layered_lr` | `row` | `column` | `grid`).
   - Use `layered_lr` for horizontal left-to-right data pipelines (`gap_x` defaults to `128` when edges carry labels); `layered` stacks top-to-bottom (`gap_y` defaults to `108` when edges carry labels). Arrows automatically route around obstacles.
4. **Use semantic `color` shorthands**
   - Pass `"color": "blue"` (or `violet`, `green`, `teal`, `orange`, `yellow`, `red`, `pink`, `gray`, `black`) instead of memorizing hex pairs. Explicit `stroke` / `fill` override it.
   - See `skill://whiteboard-mcp/references/palette.md`.
5. **Verify visually**
   - Call the UI `snapshot` view tool (e.g. `app_whiteboard__snapshot` in Dock) after drawing complex diagrams to check real pixel rendering, overlaps, and readability.
6. **Organize across pages / tabs**
   - Use `whiteboard_pages` (`list`, `create`, `switch`, `rename`, `delete`) to separate sub-diagrams onto dedicated pages, or pass `page` to any edit/read tool.

## Reference Docs

- `skill://whiteboard-mcp/references/steps.md` — `whiteboard_run_steps` action schemas, director cues (`focus`, `pulse`, `point`, `send`), and full examples.
- `skill://whiteboard-mcp/references/palette.md` — Semantic color palette table, dark-mode recipes, and background zone styling.
- `skill://whiteboard-mcp/references/library.md` — Built-in 57 curated open-source hand-drawn stamps (`whiteboard_library`, visual catalog previews, and `stamp` usage in `edit`/`graph`/`run_steps`).
"##;

const SKILL_LIBRARY_MD: &str = r##"# Built-in Stamp Library (`whiteboard_library` & `stamp`)

Dock Whiteboard ships 57 curated hand-drawn Excalidraw components across 4 categories (System Design `sys/*`, Software & Infra Logos `logo/*`, Architecture Shapes `arch/*`, and Stick Figures `person/*`). These stamps match the user's right-hand Library drawer 1:1.

## Discovery & Visual Inspection

1. Search or list stamps without polluting the canvas:
   - `whiteboard_library({ "query": "redis cache" })` — returns matching stamp IDs, default dimensions, whether `text` replaces an embedded label or adds a caption below, and visual descriptions.
   - `whiteboard_library({ "category": "logos", "preview": true })` — also attaches crisp, ID-labeled catalog PNG image(s) so you can inspect the exact hand-drawn look before placing stamps.

## Inserting & Connecting Stamps

Each stamp acts as a **single logical entity** addressed by its `id`:
- A transparent bounding proxy shape owns `id` and groups all child sub-elements together.
- `whiteboard_graph` arrows (`from`/`to`), `place`, `align`, `layer`, `delete`, `update` (x/y move), and director cues (`focus`/`pulse`/`point`/`send`) all work directly on that `id`!
- `whiteboard_read` automatically collapses the internal strokes of a stamp into a single readable line (`stamp[<stamp_id>]`).

### In `whiteboard_edit` or `whiteboard_run_steps`:
```json
{ "type": "stamp", "stamp": "person/user", "id": "client", "text": "Mobile User", "x": 100, "y": 180 }
```
Tip: omit `width`/`height` for natural proportions, or supply only `width` (or `height`) to scale proportionally.

### In `whiteboard_graph`:
```json
{
  "nodes": [
    { "id": "u", "stamp": "person/user", "text": "User" },
    { "id": "lb", "stamp": "sys/load-balancer", "text": "ALB" },
    { "id": "k8s", "stamp": "logo/kubernetes", "text": "API Cluster" },
    { "id": "cache", "stamp": "logo/redis", "text": "Redis" },
    { "id": "db", "stamp": "sys/relational-db", "text": "Primary DB" }
  ],
  "edges": [
    { "from": "u", "to": "lb", "text": "HTTPS" },
    { "from": "lb", "to": "k8s" },
    { "from": "k8s", "to": "cache", "text": "GET" },
    { "from": "k8s", "to": "db", "text": "SQL" }
  ]
}
```
"##;

const SKILL_PALETTE_MD: &str = r##"# Semantic Color Palette & Styling Reference

Pass `"color": "<name>"` on shapes in `edit`, `graph` (`nodes`/`edges`), `style`, or `run_steps` actions. Explicit `stroke` or `fill` always overrides the shorthand.

| Name | Stroke | Fill | Typical Meaning |
|---|---|---|---|
| `blue` | `#1971c2` | `#a5d8ff` | Client / Gateway / Primary Input |
| `violet` (alias `purple`) | `#7048e8` | `#d0bfff` | Compute / Service / Logic |
| `green` | `#2f9e44` | `#b2f2bb` | Success / Output / Verified |
| `teal` | `#0c8599` | `#c3fae8` | Database / Storage / State |
| `orange` | `#f08c00` | `#ffd8a8` | Queue / Cache / Async Warning |
| `yellow` | `#f59f00` | `#fff3bf` | Note / Decision / Highlight |
| `red` | `#e03131` | `#ffc9c9` | Alert / Error / Dead-letter |
| `pink` | `#c2255c` | `#fcc2d7` | External Webhook / Accent |
| `gray` | `#495057` | `#e9ecef` | Neutral / Infra / Container |
| `black` | `#1e1e1e` | `transparent` | Sketch / Monochrome / UML |

## Background Zones & Containers

- Draw a rectangle slightly larger than its grouped nodes, set `"color": "blue"` (or `"gray"`/`"violet"`), `"opacity": 35`, `"strokeWidth": 1`, `"roundness": "round"`.
- Follow immediately with `{ "op": "layer", "ids": ["zone_id"], "to": "back" }` (works in the same `run_steps` call even before the UI consumes pending shapes).
"##;

const SKILL_STEPS_MD: &str = r##"# Stepped Drawing Protocol (`whiteboard_run_steps`)

`whiteboard_run_steps` executes `steps: [{ say, do }]` atomically on the server and records each step's visual state + director cues so the MCP App can animate the construction step-by-step while keeping the canvas interactive.

## Step Shape

```json
{
  "steps": [
    {
      "say": "1. Place API Gateway and Auth Service",
      "do": [
        {
          "op": "graph",
          "nodes": [
            { "id": "gw", "text": "API Gateway", "color": "blue", "roundness": "round" },
            { "id": "auth", "text": "Auth Service", "color": "violet", "roundness": "round" },
            { "id": "db", "text": "Users DB", "color": "teal", "roundness": "round" }
          ],
          "edges": [
            { "id": "e1", "from": "gw", "to": "auth", "text": "verify JWT", "color": "blue" },
            { "id": "e2", "from": "auth", "to": "db", "text": "query", "color": "teal" }
          ],
          "layout": "row"
        },
        { "op": "focus", "ids": ["gw", "auth", "db"] }
      ]
    },
    {
      "say": "2. Trace token verification flow",
      "do": [
        { "op": "pulse", "id": "gw" },
        { "op": "send", "from": "gw", "to": "auth", "color": "blue" },
        { "op": "send", "from": "auth", "to": "db", "color": "teal" },
        { "op": "point", "id": "db" }
      ]
    }
  ]
}
```

## Supported `op` Values in `do`

### Scene Mutation Ops
- `edit`: `{ "op": "edit", "clear"?: bool, "delete"?: string[], "update"?: Shape[], "add"?: Shape[] }`
- `graph`: `{ "op": "graph", "nodes": [...], "edges"?: [...], "layout"?: "layered"|"layered_lr"|"row"|"column"|"grid", "columns"?: int, "gap_x"?: num, "gap_y"?: num }`
- `style`: `{ "op": "style", "ids": string[], "color"?, "stroke"?, "fill"?, "strokeStyle"?, "strokeWidth"?, "opacity"?, "roundness"?, "startArrowhead"?, "endArrowhead"? }`
- `layer`: `{ "op": "layer", "ids": string[], "to": "front"|"back"|"forward"|"backward" }`
- `align`: `{ "op": "align", "ids": string[], "align": "left"|"right"|"top"|"bottom"|"center_x"|"center_y" }`
- `distribute`: `{ "op": "distribute", "ids": string[], "direction": "horizontal"|"vertical" }`
- `layout`: `{ "op": "layout", "ids": string[], "columns": int, "gap_x"?: num, "gap_y"?: num }`
- `place`: `{ "op": "place", "id": string, "ref": string, "where": "left"|"right"|"above"|"below", "gap"?: num }`
- `fit_text`: `{ "op": "fit_text", "ids": string[] }`
- `duplicate`: `{ "op": "duplicate", "ids": string[], "count"?, "texts"?, "place"?, "dx"?, "dy"? }`
- `group`: `{ "op": "group", "ids": string[], "ungroup"?: bool }`

### Non-destructive Director Cues
- `focus`: `{ "op": "focus", "ids": string[] }` — smoothly frames these shapes in the viewport during this step.
- `pulse`: `{ "op": "pulse", "id": string, "durationMs"?: number }` — highlights the target shape with a glowing pulse ring.
- `point`: `{ "op": "point", "id"?: string, "x"?: number, "y"?: number, "durationMs"?: number }` — places a temporary laser pointer ping.
- `send`: `{ "op": "send", "from": string, "to": string, "arrowId"?: string, "color"?: string, "durationMs"?: number }` — launches a glowing packet traveling along the connector (or straight segment between centers).
"##;

const GUIDE_TEXT: &str = r##"# Dock Whiteboard Design Cheat Sheet

## 1. Pastel Color Palette (Light Mode)
- Primary / Input:  fill `#a5d8ff`, stroke `#1971c2`
- Processing / Logic: fill `#d0bfff`, stroke `#7048e8`
- Success / Output: fill `#b2f2bb`, stroke `#2f9e44`
- Storage / Data:   fill `#c3fae8`, stroke `#0c8599`
- Warning / Cache:  fill `#ffd8a8`, stroke `#f08c00`
- Alert / Error:    fill `#ffc9c9`, stroke `#e03131`
- Note / Decision:  fill `#fff3bf`, stroke `#f59f00`
- Background Zones: fill `#dbe4ff` / `#e5dbff` / `#d3f9d8`, `opacity: 35`, `strokeWidth: 1`, `roundness: "round"` -> then call `whiteboard_layer { ids: [...], to: "back" }`

## 2. Dark Mode Colors (when user requests dark theme)
- Canvas backdrop: huge rectangle (`width: 8000, height: 6000`, fill `#1e1e2e`, stroke `transparent`, `strokeWidth: 0`), put `to: "back"`
- Fills: `#1e3a5f` (blue), `#2d1b69` (purple), `#1a4d2e` (green), `#1a4d4d` (teal), `#5c3d1a` (orange), `#5c1a1a` (red)
- Strokes / text: `#e5e5e5` primary, `#a0a0a0` muted, or bright accents (`#4a9eed`, `#8b5cf6`, `#22c55e`, `#f59e0b`)

## 3. Readability & Layout Rules
- Use `roundness: "round"` on cards/nodes for cleaner diagrams; reserve sharp corners for tables/grids.
- Text contrast: avoid light gray (`#b0b0b0`) on white; minimum `#757575` on light backgrounds.
- Font sizes: titles >= 20, body/node labels >= 16, secondary notes >= 14.
- Avoid emoji in text (Excalidraw's hand-drawn font falls back inconsistently).
- Prefer `whiteboard_graph` for topologies (supports `fill`/`stroke`/`roundness`/`strokeWidth`/`opacity` directly on `nodes` and `edges`).
- UML lifelines: `type: "arrow"`, `strokeStyle: "dashed"`, `endArrowhead: "none"`, `stroke: "#868e96"`.
- Moving nodes with `whiteboard_edit` automatically reroutes connected arrows around obstacles while keeping arrow ids. Use the UI `snapshot` view tool (`app_whiteboard__snapshot` in Dock) to inspect visually."##;

/// 故意不列 properties：嵌套一长串会触发部分模型把数组包成 `{item: ...}`。
fn shape_item_schema() -> Value {
    json!({ "type": "object", "additionalProperties": true })
}

fn ids_schema() -> Value {
    json!({ "type": "array", "items": { "type": "string" } })
}

pub struct Whiteboard {
    root: PathBuf,
    default_cwd: Option<String>,
    /// 读改写串在一起：模型的编辑和界面的保存会撞。
    lock: Arc<Mutex<()>>,
}

impl Whiteboard {
    /// 场景存在 `root/<项目目录名>/scene.json` 与 `pages/<id>.json`。
    pub fn new(root: PathBuf) -> Self {
        Self::with_default_cwd(root, None)
    }

    pub fn with_default_cwd(root: PathBuf, default_cwd: Option<String>) -> Self {
        Self {
            root,
            default_cwd,
            lock: Arc::default(),
        }
    }

    /// 默认位置：`WHITEBOARD_DATA_DIR` > `$DOCK_HOME/apps/whiteboard` > `~/.dock/apps/whiteboard`。
    pub fn in_dock_home() -> Self {
        Self::new(scene::default_data_root())
    }

    fn run(&self, name: &str, args: &Value, cwd: Option<&str>) -> Value {
        if name == "whiteboard_guide" {
            return tool_result(GUIDE_TEXT, None, false);
        }
        if name == "whiteboard_library" {
            return library::apply_library(args);
        }
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let proj_dir = scene::project_dir(&self.root, cwd);
        // 读改写整段拿项目文件锁：多页索引与各页场景共享同一把锁，多进程并发不互相覆盖。
        let _file = match lock_project(&proj_dir) {
            Ok(f) => f,
            Err(e) => return tool_result(e, None, true),
        };
        let mut manifest = match scene::PagesManifest::load(&proj_dir) {
            Ok(m) => m,
            Err(e) => return tool_result(e, None, true),
        };
        if name == "whiteboard_pages" {
            return match scene::apply_pages(&mut manifest, &proj_dir, args) {
                Ok(report) => tool_result(report.text, Some(report.structured), false),
                Err(e) => not_changed(e, args),
            };
        }
        let page_query = args.get("page").and_then(Value::as_str);
        let target = match manifest.resolve(page_query) {
            Ok(p) => p.clone(),
            Err(e) => return not_changed(e, args),
        };
        let path = scene::page_scene_path(&proj_dir, &target.id);
        let (scene, note) = match Scene::load(&path) {
            Ok(loaded) => loaded,
            Err(e) => return tool_result(e, None, true),
        };
        let mut out = apply(name, args, &path, scene, &target, &manifest);
        if let Some(note) = note {
            if let Some(text) = out.pointer_mut("/content/0/text") {
                *text = json!(format!("{note}\n{}", text.as_str().unwrap_or_default()));
            }
        }
        out
    }
}

/// 存盘 + 回结果。正文只讲这次改了什么：全量场景（几十行 + shapes + patches）交给
/// `whiteboard_read` —— 每次工具都回全量，几轮就把上下文吃满了。
fn save_ok(
    scene: &mut Scene,
    path: &std::path::Path,
    head: String,
    detail: String,
    extra: Option<Value>,
) -> Value {
    scene.gc_files();
    if let Err(e) = scene.save(path) {
        return tool_result(e, None, true);
    }
    let mut sc = json!({ "rev": scene.rev });
    if let Some(Value::Object(m)) = extra {
        for (k, v) in m {
            sc[k] = v;
        }
    }
    let text = if detail.is_empty() {
        head
    } else {
        format!("{head}\n{detail}")
    };
    tool_result(text, Some(sc), false)
}

fn arrange_ok(scene: &mut Scene, path: &std::path::Path, report: scene::ArrangeReport) -> Value {
    let head = format!("已改白板：{}。", report.detail);
    let detail = scene::lines_for(scene, &report.touched);
    save_ok(
        scene,
        path,
        head,
        detail,
        Some(json!({ "touched": report.touched })),
    )
}

/// 这次调用实际收到的参数（键 + 类型）：模型能一眼看出哪个参数没到服务端。
fn args_hint(args: &Value) -> String {
    let Some(m) = args.as_object() else {
        return String::new();
    };
    m.iter()
        .map(|(k, v)| {
            let t = match v {
                Value::Array(_) => "array",
                Value::Object(_) => "object",
                Value::String(_) => "string",
                Value::Number(_) => "number",
                Value::Bool(_) => "bool",
                Value::Null => "null",
            };
            format!("{k}={t}")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// 工具没改成的结果：带上「实际收到什么」。
fn not_changed(e: String, args: &Value) -> Value {
    let hint = args_hint(args);
    let text = if hint.is_empty() {
        format!("白板没改：{e}")
    } else {
        format!("白板没改：{e}（这次收到：{hint}）")
    };
    tool_result(text, None, true)
}

/// 工具没读成的结果（find / read）。
fn not_found(e: String, args: &Value) -> Value {
    let hint = args_hint(args);
    let text = if hint.is_empty() {
        format!("没找到：{e}")
    } else {
        format!("没找到：{e}（这次收到：{hint}）")
    };
    tool_result(text, None, true)
}

/// 一次工具调用：读 / 改 / 存都在调用方拿着锁的时候做。
fn apply(
    name: &str,
    args: &Value,
    path: &std::path::Path,
    mut scene: Scene,
    target: &scene::PageMeta,
    manifest: &scene::PagesManifest,
) -> Value {
    let mut out = match name {
        "whiteboard_read" => {
            // 分层读：整板 / 总览 / 只看这几个 / 某个图形的相关。
            let scope = match scene::read_scope(args) {
                Ok(s) => s,
                Err(e) => return not_found(format!("白板没读：{e}"), args),
            };
            let (text, data) = match scope {
                scene::ReadScope::All => scene::summary(&scene),
                scene::ReadScope::Overview => scene::summary_with(&scene, None, false),
                scene::ReadScope::Ids(ids) => scene::summary_with(&scene, Some(&ids), true),
                scene::ReadScope::Related(id) => {
                    let ids = scene::related_ids(&scene, &id);
                    scene::summary_with(&scene, Some(&ids), true)
                }
            };
            tool_result(text, Some(data), false)
        }
        "whiteboard_edit" => match scene::apply_edit(&mut scene, args) {
            Ok(report) => {
                let mut head = format!(
                    "已改白板：新增 {}、修改 {}、删除 {}",
                    report.added.len(),
                    report.updated.len(),
                    report.deleted.len()
                );
                if report.cleared {
                    head.push_str("（先清空了）");
                }
                if report.unwrapped_item {
                    head.push_str("。已自动去掉 item 包装层");
                }
                head.push('。');
                if !report.ignored.is_empty() {
                    head.push_str(&format!(
                        "忽略了不认识的字段：{}（可用：type/stamp/id/x/y/width/height/text/color/stroke/fill/strokeStyle/strokeWidth/opacity/roundness/startArrowhead/endArrowhead/from/to/fontSize/points）",
                        report.ignored.join("、")
                    ));
                }
                let mut ids = report.added.clone();
                ids.extend(report.updated.clone());
                let detail = scene::lines_for(&scene, &ids);
                let mut extra = json!({
                    "added": report.added,
                    "updated": report.updated,
                    "deleted": report.deleted,
                    "unwrappedItem": report.unwrapped_item,
                });
                if !report.ignored.is_empty() {
                    extra["ignored"] = json!(report.ignored);
                }
                save_ok(&mut scene, path, head, detail, Some(extra))
            }
            Err(e) => not_changed(e, args),
        },
        "whiteboard_group" => match scene::apply_group(&mut scene, args) {
            Ok(r) => arrange_ok(&mut scene, path, r),
            Err(e) => not_changed(e, args),
        },
        "whiteboard_align" => match scene::apply_align(&mut scene, args) {
            Ok(r) => arrange_ok(&mut scene, path, r),
            Err(e) => not_changed(e, args),
        },
        "whiteboard_style" => match scene::apply_style(&mut scene, args) {
            Ok(r) => arrange_ok(&mut scene, path, r),
            Err(e) => not_changed(e, args),
        },
        "whiteboard_layer" => match scene::apply_layer(&mut scene, args) {
            Ok(r) => arrange_ok(&mut scene, path, r),
            Err(e) => not_changed(e, args),
        },
        "whiteboard_find" => match scene::apply_find(&mut scene, args) {
            Ok(r) => tool_result(r.detail, Some(json!({ "found": r.found })), false),
            Err(e) => not_found(e, args),
        },
        "whiteboard_duplicate" => match scene::apply_duplicate(&mut scene, args) {
            Ok(r) => arrange_ok(&mut scene, path, r),
            Err(e) => not_changed(e, args),
        },
        "whiteboard_fit_text" => match scene::apply_fit_text(&mut scene, args) {
            Ok(r) => arrange_ok(&mut scene, path, r),
            Err(e) => not_changed(e, args),
        },
        "whiteboard_distribute" => match scene::apply_distribute(&mut scene, args) {
            Ok(r) => arrange_ok(&mut scene, path, r),
            Err(e) => not_changed(e, args),
        },
        "whiteboard_layout" => match scene::apply_layout(&mut scene, args) {
            Ok(r) => arrange_ok(&mut scene, path, r),
            Err(e) => not_changed(e, args),
        },
        "whiteboard_place" => match scene::apply_place(&mut scene, args) {
            Ok(r) => arrange_ok(&mut scene, path, r),
            Err(e) => not_changed(e, args),
        },
        "whiteboard_graph" => match scene::apply_graph(&mut scene, args) {
            Ok(report) => {
                let mut head = format!("已改白板：{}", report.detail);
                if report.unwrapped_item {
                    head.push_str("。已自动去掉 item 包装层");
                }
                head.push('。');
                let detail = scene::lines_for(&scene, &report.added);
                save_ok(
                    &mut scene,
                    path,
                    head,
                    detail,
                    Some(json!({ "added": report.added })),
                )
            }
            Err(e) => not_changed(e, args),
        },
        "whiteboard_run_steps" => match scene::apply_run_steps(&mut scene, args) {
            Ok(report) => {
                let head = format!(
                    "已按 {} 个步骤完成白板施工（新增 {}、修改 {}、删除 {}）。",
                    report.step_count,
                    report.added.len(),
                    report.updated.len(),
                    report.deleted.len()
                );
                let mut ids = report.added.clone();
                ids.extend(report.updated.clone());
                let detail = scene::lines_for(&scene, &ids);
                save_ok(
                    &mut scene,
                    path,
                    head,
                    detail,
                    Some(json!({
                        "steps": report.step_count,
                        "added": report.added,
                        "updated": report.updated,
                        "deleted": report.deleted,
                    })),
                )
            }
            Err(e) => not_changed(e, args),
        },
        "whiteboard_guide" => tool_result(GUIDE_TEXT, None, false),
        "whiteboard_load" => {
            let since = args.get("sinceRev").and_then(Value::as_u64);
            let since_page = args.get("sincePage").and_then(Value::as_str);
            let since_mrev = args.get("sinceManifestRev").and_then(Value::as_u64);
            let same_rev = since == Some(scene.rev);
            let same_page = since_page.is_none_or(|p| p == target.id);
            let same_mrev = since_mrev.is_none_or(|r| r == manifest.rev);
            if same_rev && same_page && same_mrev {
                return tool_result(
                    "没有变化",
                    Some(json!({
                        "rev": scene.rev,
                        "page": target.id,
                        "activePage": manifest.active,
                        "manifestRev": manifest.rev,
                        "unchanged": true,
                    })),
                    false,
                );
            }
            let mut payload = scene.to_json();
            payload["page"] = json!(target.id);
            payload["pageTitle"] = json!(target.title);
            payload["activePage"] = json!(manifest.active);
            payload["manifestRev"] = json!(manifest.rev);
            payload["pages"] = manifest.pages_json();
            tool_result(format!("第 {} 版", scene.rev), Some(payload), false)
        }
        "whiteboard_save" => match scene::merge_save(&mut scene, args) {
            Ok(changed) => {
                if changed {
                    scene.gc_files();
                    if let Err(e) = scene.save(path) {
                        return tool_result(e, None, true);
                    }
                }
                tool_result(
                    format!("第 {} 版", scene.rev),
                    Some(json!({
                        "rev": scene.rev,
                        "changed": changed,
                        "page": target.id,
                        "activePage": manifest.active,
                        "manifestRev": manifest.rev,
                    })),
                    false,
                )
            }
            Err(e) => tool_result(e, None, true),
        },
        other => tool_result(format!("没有工具 {other}"), None, true),
    };
    let ok = out.get("isError") == Some(&Value::Bool(false));
    if ok {
        if let Some(sc) = out
            .get_mut("structuredContent")
            .and_then(Value::as_object_mut)
        {
            if !sc.contains_key("page") {
                sc.insert("page".into(), json!(target.id));
            }
        }
    }
    out
}

/// 项目目录里的 `scene.lock`：拿到排他锁才读改写，放手（drop）就解锁。
fn lock_project(dir: &std::path::Path) -> Result<std::fs::File, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("建白板目录失败：{e}"))?;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("scene.lock"))
        .map_err(|e| format!("打开白板锁失败：{e}"))?;
    file.lock().map_err(|e| format!("锁白板失败：{e}"))?;
    Ok(file)
}

impl App for Whiteboard {
    fn name(&self) -> &'static str {
        "dock-whiteboard"
    }

    fn tools(&self) -> Vec<Value> {
        let app_only = json!({ "ui": { "resourceUri": RESOURCE_URI, "visibility": ["app"] } });
        let ui = || json!({ "ui": { "resourceUri": RESOURCE_URI } });
        let agy_panel = json!({
            "ui": { "resourceUri": RESOURCE_URI },
            "com.google.antigravity/ui": {
                "entrypoints": [
                    { "type": "aux_pane", "title": "白板" },
                    { "type": "global", "title": "白板" }
                ]
            }
        });
        let mut list = vec![
            json!({
                "name": "whiteboard_pages",
                "description": "Manage multi-page whiteboard tabs (`list|create|switch|rename|delete`). Defaults to `list`. Creating/switching/deleting updates the active page shown in the UI.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "action": { "type": "string", "description": "list|create|switch|rename|delete" },
                        "page": { "type": "string", "description": "Target page id or title (for switch/rename/delete)." },
                        "id": { "type": "string", "description": "Optional short ASCII id when creating a page." },
                        "title": { "type": "string", "description": "Page title (for create/rename)." },
                        "switch": { "type": "boolean", "description": "Switch active tab to the newly created page (default true)." }
                    }
                },
                "_meta": agy_panel,
            }),
            json!({
                "name": "whiteboard_read",
                "description": READ_DESC,
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "overview": { "type": "boolean" },
                        "ids": ids_schema(),
                        "related": { "type": "string" }
                    }
                },
                "annotations": { "readOnlyHint": true },
            }),
            json!({
                "name": "whiteboard_run_steps",
                "description": RUN_STEPS_DESC,
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "steps": {
                            "type": "array",
                            "items": shape_item_schema(),
                            "description": "Ordered construction steps [{ \"say\": string, \"do\": object[] }]."
                        }
                    },
                    "required": ["steps"]
                },
                "_meta": ui(),
            }),
            json!({
                "name": "whiteboard_edit",
                "description": EDIT_DESC,
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "add": { "type": "array", "items": shape_item_schema() },
                        "update": { "type": "array", "items": shape_item_schema() },
                        "delete": { "type": "array", "items": { "type": "string" } },
                        "clear": { "type": "boolean" }
                    }
                },
                "_meta": ui(),
            }),
            json!({
                "name": "whiteboard_group",
                "description": "Group shapes together or ungroup them. Pass flat `ids` string array (NOT {\"item\":...}). `ungroup: true` clears groupIds; otherwise needs ≥2 ids.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "ids": ids_schema(),
                        "ungroup": { "type": "boolean" }
                    },
                    "required": ["ids"]
                },
                "_meta": ui(),
            }),
            json!({
                "name": "whiteboard_align",
                "description": "Align ≥2 shapes. `align` ∈ left|right|top|bottom|center_x|center_y. `ids` must be a flat string array.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "ids": ids_schema(),
                        "align": { "type": "string" }
                    },
                    "required": ["ids", "align"]
                },
                "_meta": ui(),
            }),
            json!({
                "name": "whiteboard_style",
                "description": "Batch-set color/stroke/fill/strokeStyle/strokeWidth/opacity/roundness/arrowheads on many shapes. Flat args: `ids` plus optional `color` (blue|violet|green|teal|orange|yellow|red|pink|gray|black), `stroke`, `fill`, `strokeStyle` (solid|dashed|dotted), `strokeWidth` (0..20), `opacity` (0..100), `roundness` (round|sharp|proportional|bool), `startArrowhead`/`endArrowhead` (arrow|bar|dot|triangle|none|null).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "ids": ids_schema(),
                        "color": { "type": "string" },
                        "stroke": { "type": "string" },
                        "fill": { "type": "string" },
                        "strokeStyle": { "type": "string" },
                        "strokeWidth": { "type": "number" },
                        "opacity": { "type": "number" },
                        "roundness": {},
                        "startArrowhead": { "type": "string" },
                        "endArrowhead": { "type": "string" }
                    },
                    "required": ["ids"]
                },
                "_meta": ui(),
            }),
            json!({
                "name": "whiteboard_layer",
                "description": "Change z-order of shapes (works for both pending and already-drawn shapes). `to` ∈ front|back|forward|backward. `ids` flat string array.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "ids": ids_schema(),
                        "to": { "type": "string" }
                    },
                    "required": ["ids", "to"]
                },
                "_meta": ui(),
            }),
            json!({
                "name": "whiteboard_fit_text",
                "description": "Resize rectangle/ellipse/diamond/text boxes to fit their label/text. Diamond height is raised only (lower bound). `ids` flat string array.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "ids": ids_schema()
                    },
                    "required": ["ids"]
                },
                "_meta": ui(),
            }),
            json!({
                "name": "whiteboard_distribute",
                "description": "Evenly distribute ≥3 shapes. `direction` ∈ horizontal|vertical: keep outermost positions, space the middle ones evenly. `ids` flat string array (order ignored; sorted by current position).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "ids": ids_schema(),
                        "direction": { "type": "string" }
                    },
                    "required": ["ids", "direction"]
                },
                "_meta": ui(),
            }),
            json!({
                "name": "whiteboard_layout",
                "description": "Arrange existing shapes into a grid. `columns` (required), optional `gap_x`/`gap_y` (defaults 60/80). Starts at the selection's top-left; keeps each shape's size. `ids` flat string array.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "ids": ids_schema(),
                        "columns": { "type": "integer" },
                        "gap_x": { "type": "number" },
                        "gap_y": { "type": "number" }
                    },
                    "required": ["ids", "columns"]
                },
                "_meta": ui(),
            }),
            json!({
                "name": "whiteboard_place",
                "description": "Place one existing shape next to another. Args: `id` (move), `ref` (anchor), `where` ∈ left|right|above|below, optional `gap` (default 40). Works for pending and completed shapes.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "id": { "type": "string" },
                        "ref": { "type": "string" },
                        "where": { "type": "string" },
                        "gap": { "type": "number" }
                    },
                    "required": ["id", "ref", "where"]
                },
                "_meta": ui(),
            }),
            json!({
                "name": "whiteboard_graph",
                "description": "Draw a flowchart from nodes+edges without guessing coordinates. Args: `nodes` [{id, text?, type?, stamp?, color?, fill?, stroke?, roundness?, opacity?, strokeWidth?, width?, height?}] (type default rectangle; also ellipse|diamond|text|stamp; passing `stamp` e.g. \"logo/kubernetes\" inserts a curated hand-drawn stamp), `edges`? [{from, to, text?, id?, color?, stroke?, strokeStyle?, strokeWidth?, startArrowhead?, endArrowhead?}], `layout`? ∈ layered|layered_lr|row|column|grid (default layered: top-to-bottom longest path; layered_lr: left-to-right horizontal pipelines; back edges still draw without changing level), `columns`? (grid default 3), `gap_x`?/`gap_y`? (default 60/80, or 128 horizontally in layered_lr / 108 vertically when edges have labels). Regular boxes default 200×80 while stamps keep their natural aspect ratio. Edges automatically route around intermediate nodes. Atomic; unwraps exactly-one-key {item:[...]}. NOT {\"item\":...} wrappers for nodes/edges arrays.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "nodes": { "type": "array", "items": shape_item_schema() },
                        "edges": { "type": "array", "items": shape_item_schema() },
                        "layout": { "type": "string" },
                        "columns": { "type": "integer" },
                        "gap_x": { "type": "number" },
                        "gap_y": { "type": "number" }
                    },
                    "required": ["nodes"]
                },
                "_meta": ui(),
            }),
            json!({
                "name": "whiteboard_library",
                "description": "Search & visually inspect built-in curated Excalidraw stamps (57 hand-drawn System Design components, Software Logos, Architecture shapes, Stick Figures). Read-only, no UI. Pass `query` (keywords e.g. \"redis cache k8s\"), `category` (all|system|logos|arch|people), and/or `preview: true` to attach crisp ID-labeled catalog PNG images so you can see every stamp's exact look before inserting via `stamp`.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string", "description": "Space/comma-separated keywords matched against id/title/tags/visual." },
                        "category": { "type": "string", "description": "Filter by category: all | system | logos | arch | people." },
                        "preview": { "type": "boolean", "description": "Attach ID-labeled catalog PNG image(s) for visual inspection (default false)." }
                    }
                },
                "annotations": { "readOnlyHint": true },
            }),
            json!({
                "name": "whiteboard_guide",
                "description": "Return a concise Excalidraw design cheat sheet: pastel & dark-mode color palettes, translucent background zones (`opacity: 35`), typography/contrast rules, and UML lifeline tips. Read-only, no UI.",
                "inputSchema": { "type": "object", "properties": {} },
                "annotations": { "readOnlyHint": true },
            }),
            json!({
                "name": "whiteboard_find",
                "description": "Find shapes by text, type, color, or distance — not vector search. `queries` [{text?, type?, stroke?, fill?, near?, radius?}] — several per call, each ranked and truncated on its own. text is case-insensitive and ranks exact match, then prefix, then contains. type ∈ rectangle|ellipse|diamond|text|arrow|line|stamp. stroke/fill are colors. near must be an existing shape id (the anchor itself is excluded); closer hits rank first after the text tier (radius default 300). An unknown near fails the whole call.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "queries": { "type": "array", "items": { "type": "object", "additionalProperties": true } },
                        "limit": { "type": "integer" }
                    },
                    "required": ["queries"]
                },
            }),
            json!({
                "name": "whiteboard_duplicate",
                "description": "Copy the given shapes together (including full `stamp` sub-elements, labels, and groups), keeping relative positions. Arrows or lines are also copied when both ends are in `ids` (one-ended arrows stay on the originals). Group ids are regenerated per copy. `ids` is a flat string array. `count`? (default 1, max 20); `texts`? copy k uses texts[k] (cycled) as the label/caption of every requested shape (re-centering & auto-fitting stamp captions); auto-copied arrows keep their labels. `place`? ∈ right|left|above|below shifts by the selection's real bounding box; or pass `dx`/`dy` (the missing one is 0). Otherwise each copy lands in a free spot. Copies get new z-index keys. Returns new ids: requested shapes, then auto-copied arrows — labels are not listed.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "ids": ids_schema(),
                        "count": { "type": "integer" },
                        "texts": { "type": "array", "items": { "type": "string" } },
                        "place": { "type": "string" },
                        "dx": { "type": "number" },
                        "dy": { "type": "number" }
                    },
                    "required": ["ids"]
                },
                "_meta": ui(),
            }),
            json!({
                "name": "whiteboard_load",
                "description": "Load the whole scene (for the whiteboard UI).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "page": { "type": "string" },
                        "sinceRev": { "type": "integer" },
                        "sincePage": { "type": "string" },
                        "sinceManifestRev": { "type": "integer" }
                    }
                },
                "_meta": app_only,
            }),
            json!({
                "name": "whiteboard_save",
                "description": "Save elements edited in the whiteboard UI (merged by element version).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "page": { "type": "string" },
                        "elements": { "type": "array" },
                        "consumed": { "type": "array", "items": { "type": "string" } },
                        "appState": { "type": "object" },
                        "files": { "type": "object" },
                        "order": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "Current array order of the UI (= z-order). Send it only when the order changed.",
                        }
                    }
                },
                "_meta": app_only,
            }),
        ];
        for t in &mut list {
            let Some(name) = t.get("name").and_then(Value::as_str).map(str::to_string) else {
                continue;
            };
            if matches!(
                name.as_str(),
                "whiteboard_pages"
                    | "whiteboard_guide"
                    | "whiteboard_library"
                    | "whiteboard_load"
                    | "whiteboard_save"
            ) {
                continue;
            }
            if let Some(props) = t
                .pointer_mut("/inputSchema/properties")
                .and_then(Value::as_object_mut)
            {
                props.entry("page").or_insert_with(|| {
                    json!({ "type": "string", "description": "Optional page id or title (defaults to active page)." })
                });
            }
        }
        list
    }

    fn instructions(&self) -> Option<&'static str> {
        Some(INSTRUCTIONS)
    }

    fn resources(&self) -> Vec<Value> {
        vec![
            json!({
                "uri": RESOURCE_URI,
                "name": "whiteboard",
                "title": "白板",
                "mimeType": MIME,
            }),
            json!({
                "uri": SKILL_URI,
                "name": "whiteboard-mcp-skill",
                "title": "Whiteboard MCP Playbook (Skill)",
                "description": "Agent instructions, stepped drawing workflow, semantic palette, and layout best practices.",
                "mimeType": MD_MIME,
            }),
            json!({
                "uri": SKILL_PALETTE_URI,
                "name": "whiteboard-mcp-palette",
                "title": "Whiteboard Semantic Palette Reference",
                "description": "Semantic color shorthand table and background zone styling.",
                "mimeType": MD_MIME,
            }),
            json!({
                "uri": SKILL_STEPS_URI,
                "name": "whiteboard-mcp-steps",
                "title": "Whiteboard Stepped Protocol Reference",
                "description": "whiteboard_run_steps schema, op reference, and director cues (focus/pulse/point/send).",
                "mimeType": MD_MIME,
            }),
            json!({
                "uri": SKILL_LIBRARY_URI,
                "name": "whiteboard-mcp-library",
                "title": "Whiteboard Stamp Library Reference",
                "description": "Curated 57 hand-drawn stamps (whiteboard_library, visual catalog previews, and stamp usage).",
                "mimeType": MD_MIME,
            }),
        ]
    }

    fn read(&self, uri: &str) -> Option<Value> {
        match uri {
            RESOURCE_URI => Some(json!({ "contents": [{
                "uri": RESOURCE_URI,
                "mimeType": MIME,
                "text": BOARD_HTML,
                "_meta": { "ui": {
                    // 字体走 @font-face（font-src），不用放开 connect-src。
                    "csp": { "resourceDomains": [FONT_CDN] },
                    "permissions": { "clipboardWrite": {} },
                    "prefersBorder": true,
                } },
            }] })),
            SKILL_URI => Some(json!({ "contents": [{
                "uri": SKILL_URI,
                "mimeType": MD_MIME,
                "text": SKILL_MD,
            }] })),
            SKILL_PALETTE_URI => Some(json!({ "contents": [{
                "uri": SKILL_PALETTE_URI,
                "mimeType": MD_MIME,
                "text": SKILL_PALETTE_MD,
            }] })),
            SKILL_STEPS_URI => Some(json!({ "contents": [{
                "uri": SKILL_STEPS_URI,
                "mimeType": MD_MIME,
                "text": SKILL_STEPS_MD,
            }] })),
            SKILL_LIBRARY_URI => Some(json!({ "contents": [{
                "uri": SKILL_LIBRARY_URI,
                "mimeType": MD_MIME,
                "text": SKILL_LIBRARY_MD,
            }] })),
            _ => None,
        }
    }

    fn call(self: Arc<Self>, name: String, args: Value, meta: Value) -> BoxFuture<Value> {
        Box::pin(async move {
            let cwd = META_CWDS
                .iter()
                .find_map(|k| {
                    meta.get(*k)
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                })
                .or_else(|| {
                    std::env::var("WHITEBOARD_CWD")
                        .ok()
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                })
                .or_else(|| self.default_cwd.clone());
            let me = self.clone();
            tokio::task::spawn_blocking(move || me.run(&name, &args, cwd.as_deref()))
                .await
                .unwrap_or_else(|e| tool_result(format!("白板工具没跑完：{e}"), None, true))
        })
    }
}

/// 在进程自己的 stdin / stdout 上跑（`dock mcp whiteboard`）。
pub async fn serve_stdio() -> std::io::Result<()> {
    crate::stdio::serve_stdio(Arc::new(Whiteboard::in_dock_home())).await
}
