//! 内置画布（`dock mcp canvas`）：Excalidraw 无限画板 + 交互式 HTML 卡片，按项目存。
//!
//! - 结构图谱：`canvas_read`（读、找，不挂界面）、`canvas_edit`（增删改 + `ops` 排版：align/distribute/layout/place/
//!   style/layer/group/fit_text/duplicate/graph）、`canvas_run_steps`、`canvas_graph`（改，挂界面 `ui://canvas/board.html`）；
//! - 会动的人物、物件和一场场戏（[`figures`]、[`acts`]）：讲解里有人在演，不只是框和箭头；
//! - 出片：`canvas_film`（把讲解做成带配音的 MP4，见 [`film`]）；
//! - 交互网页：`canvas_html`（建 / 改 HTML 卡片，分版本；只换数据、只打开看也是它）；卡片是画板上的元素，
//!   和结构图混排，界面里一键铺满面板当看板 / 原型看。HTML 与数据单独落盘（[`card`]），不进场景；
//! - 界面用只给界面的 `canvas_load` / `canvas_save` 读写场景，`canvas_draft` 试算还没写完的讲解，`canvas_card` / `canvas_card_data` /
//!   `canvas_card_rollback` 读卡片、存页面里改的数据、回滚版本；
//! - 按 Dock 带来的 `_meta["dock/cwd"]` 分项目：`$DOCK_HOME/apps/canvas/<项目目录名>/`
//!   （`scene.json` + `pages/<id>.json` 多页，`cards/<卡片 id>/` 卡片）。

mod acts;
mod card;
mod charts;
mod direct;
mod expr;
pub mod figures;
mod film;
pub mod library;
mod lint;
pub mod scene;
pub mod steps;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use serde_json::{json, Value};

use crate::stdio::{tool_result, App, BoxFuture};
use scene::Scene;

/// Dock 里的服务器键名：公名 `mcp_canvas__*`。
pub const SERVER_NAME: &str = "canvas";
pub const RESOURCE_URI: &str = "ui://canvas/board.html";
pub const SKILL_URI: &str = "skill://canvas-mcp/SKILL.md";
pub const SKILL_PALETTE_URI: &str = "skill://canvas-mcp/references/palette.md";
pub const SKILL_STEPS_URI: &str = "skill://canvas-mcp/references/steps.md";
pub const SKILL_LIBRARY_URI: &str = "skill://canvas-mcp/references/library.md";
pub const SKILL_ELEMENTS_URI: &str = "skill://canvas-mcp/references/elements.md";
pub const SKILL_PRACTICE_URI: &str = "skill://canvas-mcp/references/practice.md";
pub const SKILL_PATTERNS_URI: &str = "skill://canvas-mcp/references/patterns.md";
pub const SKILL_LAYOUT_URI: &str = "skill://canvas-mcp/references/layout.md";
pub const SKILL_CARDS_URI: &str = "skill://canvas-mcp/references/cards.md";
pub const SKILL_FILM_URI: &str = "skill://canvas-mcp/references/film.md";
pub const SKILL_CAST_URI: &str = "skill://canvas-mcp/references/cast.md";
const MIME: &str = "text/html;profile=mcp-app";
const MD_MIME: &str = "text/markdown";
/// 支持从 `_meta` 读取的工作目录键（先 Dock 惯例，再通用 MCP 宿主惯例）。
const META_CWDS: &[&str] = &["dock/cwd", "cwd", "workspaceFolder"];

const INSTRUCTIONS: &str = concat!(
    "Dock canvas: a persistent, multi-page infinite board shared live with the user. What it holds:\n",
    "1. Performances — `canvas_run_steps`: hand-drawn people (`actor`) and things (`prop`) act out an explanation on scenes with backdrops: they walk in, talk in bubbles, throw letters, cry, cheer; captions, voice, sound and camera follow. `canvas_film` turns the last performance into a narrated MP4.\n",
    "2. Structure — diagrams, architecture, flowcharts, sketches on Excalidraw (`canvas_edit`, `canvas_graph`, also inside steps).\n",
    "3. Interactive web pages — HTML cards for dashboards, charts, tables, reports, comparisons, mini tools and UI prototypes (`canvas_html`; `{ id, data }` refreshes the numbers). A card sits on the board next to the drawings; the user can open it to fill the panel.\n",
    "- User asks for a tutorial / explainer / video on a topic: read `canvas_guide { \"topics\": [\"film\"] }`, write the script as `canvas_run_steps` calls (`append: true` for each further chapter), check it with `canvas_film { \"preview\": true }`, fix, then `canvas_film`. Deliver the file; don't ask them to plan it.\n",
    "- Explaining something in chat: `canvas_run_steps`, `steps: [{ scene?, say, who?, do }]`; put `at` (a word from `say`) on each action so it happens as it is said. Tell it as a small story with someone in it; every sentence changes the picture; it must make sense with the sound off.\n",
    "- Read before modifying an existing board (`canvas_read`; `find` locates shapes, `card` returns a card's HTML and data).\n",
    "- Arrange diagrams with `canvas_edit` `ops` in the same atomic call as the edit; for node-and-edge topologies use `graph` instead of guessing coordinates.\n",
    "- Draw things, not labelled boxes: `{ \"actor\": \"dev\" }`, `{ \"prop\": \"server\" }`, software logos (`canvas_library`, `{ \"stamp\": \"logo/redis\" }`), LaTeX (`type: \"math\"`), function plots (`line` with `fn`), `axes`, pie `slice`s, small inline SVG (`type: \"image\"`, `svg`).\n",
    "- Results list layout hints (`版面提示`, `structuredContent.warnings`) and, for performances, direction hints (`演出提示`): fix them before handing the board over. Sending a script again with the same ids replaces the last telling.\n",
    "- Pages: `canvas_pages`; every read/edit tool takes optional `page`.\n",
    "- Playbook: `canvas_guide` (quick start; `topics` for `film`, `cast`, `steps`, `practice`, `patterns`, `cards`, `elements`, `layout`, `palette`, `library`), also as resources `skill://canvas-mcp/SKILL.md` and `references/*.md`. See the rendered pixels with `canvas_film { \"preview\": true }` (the performance) or the UI `snapshot` view tool (`app_canvas__snapshot` in Dock)."
);

/// 构建好的界面（`dock-integrations/dock-mcp-apps/web/canvas`，`npm run build` 生成）。
const BOARD_HTML: &str = include_str!("../../assets/canvas.html");

/// 中文手写字体（Xiaolai，12 MB）不打进界面：联网时从这里取，离线退回系统字体。
const FONT_CDN: &str = "https://esm.sh";
/// HTML 卡片能取库和资源的 CDN（卡片是界面里的 srcdoc iframe，沿用界面的 CSP）。别的站点一律不通。
const CARD_CDNS: &[&str] = &[
    "https://cdn.jsdelivr.net",
    "https://unpkg.com",
    "https://cdnjs.cloudflare.com",
    FONT_CDN,
];

const READ_DESC: &str = "Read the project's canvas (diagram / whiteboard board): every shape with id/type/label/position/size/colors/arrow endpoints, plus reusable `patches` you can copy into canvas_edit update/add. The board is shared with the user — read before editing. Optional `page` targets a tab (default: the active one).\n\nOn a big board narrow it: `overview` (totals and bounds), `ids` (only these), `related` (a shape plus its container, label, arrow ends, arrows pointing at it, group), or `find` ([{ text?, type?, stroke?, fill?, near?, radius? }] — by text: exact, prefix, contains; by type, colour, distance to `near`) instead of guessing ids.\n\n`card` (an HTML card's id): that card's HTML (latest, or `version`), its data — including what the user changed inside the page — and its version history.\n\nTo SEE the real rendering (cards included), use the UI `snapshot` view tool (`app_canvas__snapshot` in Dock) once the panel is open.";

const EDIT_DESC: &str = concat!(
    "Edit the project's canvas — diagrams, architecture, flowcharts, sketches on an Excalidraw whiteboard the user sees live. ",
    "One atomic call: `clear`?, then `delete`? (ids), `update`? (objects with `id`; `id` may be a list), `add`? (objects), then `ops`? (layout operations in order). Flat arrays, NOT {\"item\": [...]}.\n",
    "Example: {\"add\": [{\"type\":\"rectangle\",\"id\":\"api\",\"x\":0,\"y\":0,\"color\":\"blue\",\"text\":\"API\"}], \"ops\": [{\"op\":\"align\",\"ids\":[\"api\",\"db\"],\"align\":\"center_y\"}]}\n\n",
    "Living figures: `{ \"actor\": \"dev\", \"id\", \"x\", \"y\", \"pose\", \"mood\", \"hold\", \"label\" }`, `{ \"prop\": \"server\", \"id\", \"x\", \"y\", \"state\", \"level\", \"mood\" }` — their `x`/`y` is where they stand (centre, feet); `beside` / `above` / `on` another shape's id instead of coordinates; names: `canvas_guide` topic `cast`.\n",
    "Shapes: `type` ∈ rectangle|ellipse|diamond|text|arrow|line|stamp|image|math|slice|axes. Beyond the listed fields: `on` (a point/reference to centre on), `fontFamily` (hand|normal|code), `textAlign`, `stroke`/`fill` (#rrggbb|transparent), `fillStyle`, `strokeStyle` (solid|dashed|dotted), `strokeWidth`, `roughness` (0..3), `roundness`, `angle`; ",
    "arrows `via`, `startArrowhead`/`endArrowhead`; lines `points`; `image` `svg`; `math` `tex` (double backslashes); plot = `line` with `fn` (\"sin(x+p)\"), `domain`, `range`?, `p`?; `axes` `domain`/`range`/`xTicks`/`yTicks`/`xLabel`/`yLabel`; `slice` `center`+`radius` or `after`, `share` (%). ",
    "References: [\"shape\"] (centre), [\"plot\", x], [\"axes\", x, y]. Update also takes `dx`/`dy`, a plot's `p`/`fn`, a formula's `tex`.\n",
    "`ops`: { op: align, ids, align: left|right|top|bottom|center_x|center_y } · { op: distribute, ids (≥3), direction: horizontal|vertical } · { op: layout, ids, columns, gap_x?, gap_y? } · ",
    "{ op: place, id, ref, where: left|right|above|below, gap? } · { op: style, ids, color?, stroke?, fill?, strokeStyle?, strokeWidth?, opacity?, roundness?, startArrowhead?, endArrowhead? } · ",
    "{ op: layer, ids, to: front|back|forward|backward } · { op: group, ids, ungroup? } · { op: fit_text, ids } · { op: duplicate, ids, count?, texts?, place?|dx?/dy? } · { op: graph, nodes, edges?, layout? }.\n\n",
    "Results list layout hints with a ready `fix` (canvas_edit arguments) where one can be measured. HTML cards are created and changed with canvas_html; here they only move, resize and restyle. ",
    "For explanations use `canvas_run_steps`. Full field reference: `canvas_guide { \"topics\": [\"elements\"] }`."
);

const RUN_STEPS_DESC: &str = concat!(
    "Explain, tell or build something on the canvas as a narrated performance: hand-drawn people and things act it out while you talk. One atomic call, `steps: [{ scene?, say?, who?, host?, do?, pause? }]`, 1..40 steps; `append: true` continues the last run (long pieces: one call per chapter). ",
    "It plays like an animated film: `say` is the caption and the voice, every action in `do` happens on the word in its `at`, a narrator walks around drawing, the camera follows; the final board stays editable. `canvas_film` renders it to MP4.\n\n",
    "- `scene`: a backdrop name (room|office|classroom|city|nature|sky|night|space|sea|underwater|lab|data|stage|desert|kitchen|library|village|factory|paper) or `{ id?, title?, backdrop, transition? }` (page|pan|wipe|iris|fade|cut). Each scene is its own 1600×900 stage; coordinates inside are relative to it. Later steps stay in it; naming it again returns to it. Change scene when the place or the question changes.\n",
    "- `say`: 1–2 short spoken sentences. `who`: the id of the actor/prop who says them (speech bubble, moving mouth); leave out for the narrator. `host`: false hides the narrator, or a pose / `{ pose, mood }`.\n",
    "- Every action may carry `at` (a word copied from this step's `say`, in spoken order; or seconds), `duration` (seconds), `enter` (draw|pop|drop|grow|fly|walk|fade|none), `exit` for deletions (erase|pop|poof|fly|walk|fade).\n\n",
    "Actions in `do`:\n",
    "- Put on stage: `{ \"actor\": role, \"id\", \"pos\", \"pose\"?, \"mood\"?, \"hold\"?, \"emote\"?, \"label\"?, \"size\"? }`, `{ \"prop\": kind, \"id\", \"pos\", \"state\"?, \"level\"? 0..1, \"text\"?, \"mood\"? (gives it a face), \"label\"?, \"size\"? }`. `pos`: far-left|left|mid-left|center|mid-right|right|far-right, plus a height top|upper|middle|lower|floor (\"right top\"); or `beside`/`above`/`below`/`on`: id. Everyday nouns work (server, letter, rocket, coin, robot, chef…); poses, moods and all names: `canvas_guide` topic `cast`.\n",
    "- `{ \"title\": \"…\", \"sub\"? }` big heading · `{ \"text\": \"…\", \"pos\" }` · `{ \"add\": [shapes] }`, `{ \"update\": [...] }`, `{ \"delete\": [...] }`, `{ \"clear\": true }` (this scene) as in canvas_edit · `{ \"nodes\", \"edges\", \"layout\" }` graph (nodes may be actors / props) · `html` cards · layout ops by `op`.\n",
    "- Act: `{ \"act\": id, \"pose\"|\"mood\"|\"hold\"|\"emote\"|\"state\"|\"level\"… }` · `{ \"move\": id, \"to\": pos | id | [x,y], \"how\"?: walk|run|jump|fly|slide|sneak }` (or `along` a line) · `{ \"motion\": jump|shake|nod|spin|tada|tremble|…, \"id\" }` · `{ \"exit\": id, \"how\": walk|poof|… }`.\n",
    "- Show: `{ \"send\": { \"from\", \"to\" }, \"as\"?: prop }` throws a thing across (or a dot `along` an arrow) · `{ \"bubble\": id, \"text\"|\"prop\", \"style\"?: speech|thought|shout|whisper }` · `{ \"fx\": confetti|boom|sparkle|poof|fire|rain|shine|…, \"id\"? }` · `{ \"mark\": id, \"how\": circle|underline|cross|check|highlight|box|strike }` drawn by hand · `{ \"point\": id }` · `{ \"camera\": { \"fit\": [ids] } }` close-up.\n\n",
    "Make it a story: someone wants something, something gets in the way, it is solved. Change the picture with every sentence, react with moods, use one metaphor all the way through, few words on the board. Read `canvas_guide` (quick start) and topics `film`, `cast`, `practice` before the first one."
);

const FILM_DESC: &str = concat!(
    "Turn the page's last `canvas_run_steps` performance into a finished video: narration in the user's configured voice, characters' voices, captions, sound effects, music, 1920×1080 MP4. ",
    "Saved under Movies/Dock (or `path`); returns the file path and a poster. ",
    "First call with `preview: true`: a contact sheet (one frame per step, seconds to make) — look at it, fix overlaps and empty stages, preview again, then render. ",
    "Rendering takes a few minutes; a call returns after at most ~50 s with the progress — call again with the same arguments until it returns the path. Needs Chrome / Edge / Chromium on this machine."
);

const HTML_DESC: &str = concat!(
    "Create or change an interactive web page (HTML card) on the canvas: a dashboard, chart, table, report, KPI panel, comparison, calculator, mini tool, ",
    "UI prototype or mockup — anything that reads better rendered than as markdown (data visualization included: build the dashboard, chart or table here). The card sits on the board next to diagrams; ",
    "the user can click into it and open it to fill the panel. Each HTML change saves a new version (the user can view and roll back).\n\n",
    "New card: `title` + `html` (complete `<!doctype html>` … `</html>`, inline CSS/JS), optional `id`, `data`, `x`/`y`/`width`/`height` (default 720×480, free spot) or `on`. ",
    "Change a card: `id` plus `old_string` → `new_string` (must occur exactly once in the latest version — prefer this), or `html` (whole page), and/or `title`, `data`, `note` (one line for the history), position. ",
    "`open: \"full\"` opens the card filling the panel; `{ id, open }` alone just shows an existing card. This is the one tool for card content — new data is `{ id, data }`.\n\n",
    "The page runs in a sandboxed iframe: scripts run, libraries load from cdn.jsdelivr.net / unpkg.com / cdnjs.cloudflare.com / esm.sh, but it cannot reach other sites, the user's files or Dock. ",
    "Offline Chart.js 4: `<script src=\"dock:lib/chart.js\"></script>` (global `Chart`). Keep the numbers/rows in `data`, not in the HTML, and render from `window.dock.data`; then refresh with `{ id, data }` without rewriting the page. Bridge:\n",
    "- `window.dock.data` — current data (null if none)\n",
    "- `dock.onData(fn)` — called with new data; re-render there\n",
    "- `dock.setData(obj)` — save what the user changed in the page (you see it in `canvas_read { card }`)\n",
    "- `dock.send(text)` — offer the user a message to send you (they confirm it)\n",
    "Runtime errors, blocked resources and data the user changed reach you in the next step's context; the snapshot view tool shows the rendered card. Guide: `canvas_guide { \"topics\": [\"cards\"] }`."
);

// 技能正文是仓库里的文件（`skills/canvas-mcp/`），编进二进制。
const SKILL_MD: &str = include_str!("../../skills/canvas-mcp/SKILL.md");
const SKILL_STEPS_MD: &str = include_str!("../../skills/canvas-mcp/references/steps.md");
const SKILL_ELEMENTS_MD: &str = include_str!("../../skills/canvas-mcp/references/elements.md");
const SKILL_PRACTICE_MD: &str = include_str!("../../skills/canvas-mcp/references/practice.md");
const SKILL_PATTERNS_MD: &str = include_str!("../../skills/canvas-mcp/references/patterns.md");
const SKILL_LAYOUT_MD: &str = include_str!("../../skills/canvas-mcp/references/layout.md");
const SKILL_PALETTE_MD: &str = include_str!("../../skills/canvas-mcp/references/palette.md");
const SKILL_LIBRARY_MD: &str = include_str!("../../skills/canvas-mcp/references/library.md");
const SKILL_CARDS_MD: &str = include_str!("../../skills/canvas-mcp/references/cards.md");
const SKILL_FILM_MD: &str = include_str!("../../skills/canvas-mcp/references/film.md");
/// 由 `web/canvas/scripts/cast.mjs` 从 dock-core/sketch 的名单生成（`npm run build` 时一起）。
const SKILL_CAST_MD: &str = include_str!("../../skills/canvas-mcp/references/cast.md");

/// `(主题, 资源 uri, 正文, 资源标题)`。
const SKILL_FILES: &[(&str, &str, &str, &str)] = &[
    (
        "film",
        SKILL_FILM_URI,
        SKILL_FILM_MD,
        "From a topic to a finished video (canvas_film)",
    ),
    (
        "cast",
        SKILL_CAST_URI,
        SKILL_CAST_MD,
        "Every person, thing, pose, mood, backdrop and effect",
    ),
    (
        "cards",
        SKILL_CARDS_URI,
        SKILL_CARDS_MD,
        "Interactive HTML cards (canvas_html)",
    ),
    (
        "steps",
        SKILL_STEPS_URI,
        SKILL_STEPS_MD,
        "Performances: scenes, narration, actions (canvas_run_steps)",
    ),
    (
        "elements",
        SKILL_ELEMENTS_URI,
        SKILL_ELEMENTS_MD,
        "Element types and fields",
    ),
    (
        "practice",
        SKILL_PRACTICE_URI,
        SKILL_PRACTICE_MD,
        "How to explain with the canvas",
    ),
    (
        "patterns",
        SKILL_PATTERNS_URI,
        SKILL_PATTERNS_MD,
        "Worked scripts by the question they answer",
    ),
    (
        "layout",
        SKILL_LAYOUT_URI,
        SKILL_LAYOUT_MD,
        "Layout, spacing and layout hints",
    ),
    (
        "palette",
        SKILL_PALETTE_URI,
        SKILL_PALETTE_MD,
        "Colours, zones and dark boards",
    ),
    (
        "library",
        SKILL_LIBRARY_URI,
        SKILL_LIBRARY_MD,
        "Software logos and system-design stamps",
    ),
];

/// `patterns.md` 里按 `## <名字>` 分节的示例。
const PATTERN_TOPICS: &[&str] = &[
    "story",
    "dialogue",
    "flow",
    "architecture",
    "timeline",
    "comparison",
    "before-after",
    "chart",
    "plot",
    "derivation",
    "algorithm",
    "code-change",
];

/// `canvas_guide { topics? }`：不给主题回快速上手（SKILL.md），给了按主题拼。
fn guide(args: &Value) -> Result<String, String> {
    let list: Vec<String> = match args.get("topics") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::String(s)) => s
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|t| !t.is_empty())
            .map(|t| t.to_ascii_lowercase())
            .collect(),
        Some(Value::Array(a)) => a
            .iter()
            .map(|v| {
                v.as_str()
                    .map(|t| t.trim().to_ascii_lowercase())
                    .ok_or_else(|| "topics 要是主题名字符串数组".to_string())
            })
            .collect::<Result<_, _>>()?,
        Some(_) => return Err("topics 要是主题名字符串数组".into()),
    };
    if list.is_empty() {
        return Ok(SKILL_MD.to_string());
    }
    let known: Vec<&str> = SKILL_FILES
        .iter()
        .map(|(t, ..)| *t)
        .chain(PATTERN_TOPICS.iter().copied())
        .chain(["full"])
        .collect();
    let mut out: Vec<String> = Vec::new();
    for topic in &list {
        if topic == "full" {
            out.push(SKILL_MD.to_string());
            out.extend(SKILL_FILES.iter().map(|(_, _, text, _)| text.to_string()));
            continue;
        }
        if let Some((_, _, text, _)) = SKILL_FILES.iter().find(|(t, ..)| t == topic) {
            // 只要 patterns：给目录和全部示例（就是整份）。
            out.push(text.to_string());
            continue;
        }
        if PATTERN_TOPICS.contains(&topic.as_str()) {
            let head = format!("\n## {topic}\n");
            let start = SKILL_PATTERNS_MD
                .find(&head)
                .ok_or_else(|| format!("示例「{topic}」缺失"))?;
            let rest = &SKILL_PATTERNS_MD[start + 1..];
            let end = rest[3..].find("\n## ").map(|i| i + 4).unwrap_or(rest.len());
            out.push(rest[..end].trim_end().to_string());
            continue;
        }
        return Err(format!(
            "不认识的主题「{topic}」，可用：{}",
            known.join(", ")
        ));
    }
    Ok(out.join("\n\n"))
}

/// 任意对象（流程图的节点 / 边、分步讲解的步骤、查找条件）：字段写在描述里。
fn free_object_schema() -> Value {
    json!({ "type": "object", "additionalProperties": true })
}

/// 常用字段的名字和类型（其余字段照收，见描述和 `canvas_guide`）。只列平的标量字段：
/// 嵌套一长串会让部分模型把数组包成 `{item: ...}`（服务端照样剥掉，结果里说一句）。
fn shape_fields() -> serde_json::Map<String, Value> {
    let colors = json!([
        "blue", "violet", "green", "teal", "orange", "yellow", "red", "pink", "gray", "black"
    ]);
    let point = json!({ "description": "A shape id, or a point [x, y] / reference" });
    let obj = json!({
        "id": { "type": "string" },
        "x": { "type": "number", "description": "Left edge (canvas units)." },
        "y": { "type": "number", "description": "Top edge (y grows downward)." },
        "width": { "type": "number" },
        "height": { "type": "number" },
        "text": { "type": "string", "description": "Label inside a shape / on an arrow, or the text itself. Line breaks are real newlines in the string (JSON \"a\\nb\" = two lines); a backslash followed by n is drawn as those two characters." },
        "fontSize": { "type": "number" },
        "color": { "type": "string", "enum": colors, "description": "Semantic stroke + fill pair." },
        "from": point.clone(),
        "to": point,
        "actor": { "type": "string", "description": "A living hand-drawn person / creature: me, dev, boss, teacher, robot, cat … (instead of `type`)." },
        "prop": { "type": "string", "description": "A living thing: server, letter, rocket, coin, brain … (instead of `type`)." },
        "pose": { "type": "string" },
        "mood": { "type": "string" },
        "beside": { "type": "string", "description": "Stand next to this shape (also `above`, `below`, `on`)." },
        "stamp": { "type": "string", "description": "Built-in hand-drawn stamp id, e.g. sys/relational-db (see canvas_library)." },
        "opacity": { "type": "number" }
    });
    obj.as_object().cloned().unwrap_or_default()
}

fn shape_item_schema() -> Value {
    let mut props = shape_fields();
    props.insert(
        "type".into(),
        json!({ "type": "string", "enum": ["actor", "prop", "rectangle", "ellipse", "diamond", "text", "arrow", "line", "stamp", "image", "math", "slice", "axes"] }),
    );
    json!({ "type": "object", "properties": props, "additionalProperties": true })
}

fn update_item_schema() -> Value {
    let mut props = shape_fields();
    props.insert(
        "id".into(),
        json!({ "description": "Shape id, or a list of ids (same change for each)." }),
    );
    props.insert("dx".into(), json!({ "type": "number" }));
    props.insert("dy".into(), json!({ "type": "number" }));
    json!({ "type": "object", "properties": props, "required": ["id"], "additionalProperties": true })
}

fn op_item_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "op": { "type": "string", "enum": scene::LAYOUT_OPS },
            "ids": { "type": "array", "items": { "type": "string" } }
        },
        "required": ["op"],
        "additionalProperties": true
    })
}

pub struct Canvas {
    root: PathBuf,
    default_cwd: Option<String>,
    /// 读改写串在一起：模型的编辑和界面的保存会撞。
    lock: Arc<Mutex<()>>,
    /// 读 `[tts]` 和存旁白缓存的地方。
    dock_home: PathBuf,
    tts: Arc<dock_tts::Tts>,
    studio: film::Studio,
}

impl Canvas {
    /// 场景存在 `root/<项目目录名>/scene.json` 与 `pages/<id>.json`。
    pub fn new(root: PathBuf) -> Self {
        Self::with_default_cwd(root, None)
    }

    pub fn with_default_cwd(root: PathBuf, default_cwd: Option<String>) -> Self {
        let dock_home = dock_tts::dock_home();
        Self {
            root,
            default_cwd,
            lock: Arc::default(),
            tts: Arc::new(dock_tts::Tts::new(&dock_home)),
            studio: film::Studio::default(),
            dock_home,
        }
    }

    /// 换一个 `$DOCK_HOME`（测试用，免得读到本机的配置）。
    pub fn with_dock_home(mut self, dock_home: PathBuf) -> Self {
        self.tts = Arc::new(dock_tts::Tts::new(&dock_home));
        self.dock_home = dock_home;
        self
    }

    /// 界面要配音：不带 `text` 问开没开，带了就合成这一句。不碰场景，也不拿项目锁
    /// （合成一句要好几秒，画布这时得照样能改）。
    async fn speech(&self, args: &Value) -> Value {
        // 每次现读：改了 config.toml 不用重启。
        let text = args.get("text").and_then(Value::as_str);
        let config = match dock_tts::TtsConfig::load(&self.dock_home) {
            Ok(c) => c,
            // 问开没开：写错了和没配要分得清，界面才说得出原因。
            Err(e) if text.is_none() => {
                let sc = json!({ "enabled": false, "error": e });
                return tool_result(e, Some(sc), false);
            }
            Err(e) => return tool_result(e, None, true),
        };
        let Some(text) = text else {
            return match config {
                Some(c) => tool_result(
                    "配音开着",
                    Some(
                        json!({ "enabled": true, "id": c.id(), "model": c.model, "voice": c.voice }),
                    ),
                    false,
                ),
                None => tool_result("没配语音服务", Some(json!({ "enabled": false })), false),
            };
        };
        let Some(config) = config else {
            return tool_result("没配语音服务（config.toml 的 [tts]）", None, true);
        };
        match self.tts.speak(&config, text).await {
            Ok(s) => tool_result(
                format!("{:.1} 秒", s.seconds),
                Some(json!({
                    "audio": base64::engine::general_purpose::STANDARD.encode(&s.wav),
                    "mimeType": "audio/wav",
                    "seconds": s.seconds,
                })),
                false,
            ),
            Err(e) => tool_result(e, None, true),
        }
    }

    /// 这一页最近一次讲解，拿去出片。
    fn film_order(&self, args: &Value, cwd: Option<String>) -> Result<film::Order, String> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let proj = scene::project_dir(&self.root, cwd.as_deref());
        let _file = lock_project(&proj)?;
        let manifest = scene::PagesManifest::load(&proj)?;
        let page = manifest
            .resolve(args.get("page").and_then(Value::as_str))?
            .clone();
        let (scene, _) = Scene::load(&scene::page_scene_path(&proj, &page.id))?;
        let run = scene.trace.last().and_then(|r| r.get("runId")).cloned();
        Ok(film::Order {
            trace: scene
                .trace
                .into_iter()
                .filter(|r| r.get("runId") == run.as_ref())
                .collect(),
            files: scene.files,
            rev: scene.rev,
            page: format!("{}#{}", proj.display(), page.id),
            page_title: page.title,
            cwd,
        })
    }

    /// 默认位置：`CANVAS_DATA_DIR` > `$DOCK_HOME/apps/canvas` > `~/.dock/apps/canvas`。
    pub fn in_dock_home() -> Self {
        Self::new(scene::default_data_root())
    }

    fn run(&self, name: &str, args: &Value, cwd: Option<&str>) -> Value {
        if name == "canvas_guide" {
            return match guide(args) {
                Ok(text) => tool_result(text, None, false),
                Err(e) => tool_result(e, None, true),
            };
        }
        if name == "canvas_library" {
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
        if name == "canvas_pages" {
            return match scene::apply_pages(&mut manifest, &proj_dir, args) {
                Ok(report) => tool_result(report.text, Some(report.structured), false),
                Err(e) => not_changed(e, args),
            };
        }
        // 界面读卡片 / 存页面里改的数据：按卡片 id，不分页。
        if name == "canvas_card" || name == "canvas_card_data" {
            return card_app_tool(name, args, &proj_dir);
        }
        let page_query = args.get("page").and_then(Value::as_str);
        let target = match manifest.resolve(page_query) {
            Ok(p) => p.clone(),
            Err(e) => return not_changed(e, args),
        };
        let path = scene::page_scene_path(&proj_dir, &target.id);
        let (mut scene, note) = match Scene::load(&path) {
            Ok(loaded) => loaded,
            Err(e) => return tool_result(e, None, true),
        };
        scene.cards.known = card::known(&proj_dir);
        let at = At {
            scene: path,
            proj: proj_dir,
        };
        let mut out = apply(name, args, &at, scene, &target, &manifest);
        if let Some(note) = note {
            if let Some(text) = out.pointer_mut("/content/0/text") {
                *text = json!(format!("{note}\n{}", text.as_str().unwrap_or_default()));
            }
        }
        out
    }
}

/// 这一页的场景文件和项目目录（卡片落在项目目录下）。
struct At {
    scene: PathBuf,
    proj: PathBuf,
}

/// 存盘 + 回结果。正文只讲这次改了什么：全量场景（几十行 + shapes + patches）交给
/// `canvas_read` —— 每次工具都回全量，几轮就把上下文吃满了。
fn save_ok(
    scene: &mut Scene,
    path: &At,
    head: String,
    detail: String,
    extra: Option<Value>,
    lint_ids: &[String],
) -> Value {
    // 版面提示：量得出来的问题（重叠、放不下、穿过去…）回给模型自己修；不拦这次改动。
    let warnings = lint::check(scene, lint_ids);
    let detail = if warnings.is_empty() {
        detail
    } else {
        let tips = warnings
            .iter()
            .map(|w| format!("- {}", w.line()))
            .collect::<Vec<_>>()
            .join("\n");
        let sep = if detail.is_empty() { "" } else { "\n" };
        format!("{detail}{sep}版面提示（建议修掉再交给用户）：\n{tips}")
    };
    scene.gc_files();
    // 卡片文件先写：场景指着的版本得在磁盘上。写失败整次不存。
    if let Err(e) = card::commit(&path.proj, &scene.cards.writes) {
        return tool_result(e, None, true);
    }
    scene.cards.writes.clear();
    if let Err(e) = scene.save(&path.scene) {
        return tool_result(e, None, true);
    }
    let mut sc = json!({ "rev": scene.rev });
    if let Some(Value::Object(m)) = extra {
        for (k, v) in m {
            sc[k] = v;
        }
    }
    if !warnings.is_empty() {
        // 只认 structuredContent 的宿主也要看得到。
        sc["warnings"] = Value::Array(warnings.iter().map(lint::Warning::to_json).collect());
    }
    let text = if detail.is_empty() {
        head
    } else {
        format!("{head}\n{detail}")
    };
    tool_result(text, Some(sc), false)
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
        format!("画布没改：{e}")
    } else {
        format!("画布没改：{e}（这次收到：{hint}）")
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
    path: &At,
    mut scene: Scene,
    target: &scene::PageMeta,
    manifest: &scene::PagesManifest,
) -> Value {
    let mut out = match name {
        "canvas_read" if args.get("card").is_some_and(|c| !c.is_null()) => {
            match read_card(&scene, args, &path.proj) {
                Ok((text, data)) => tool_result(text, Some(data), false),
                Err(e) => not_found(format!("卡片没读：{e}"), args),
            }
        }
        "canvas_html" => match html_tool(&mut scene, args, &path.proj) {
            // 只是打开看（没有要改的）：不存盘、不出新版。
            Ok(HtmlDone::Opened(text, extra)) => tool_result(text, Some(extra), false),
            Ok(HtmlDone::Changed(head, ids, extra)) => {
                let detail = scene::lines_for(&scene, &ids);
                save_ok(&mut scene, path, head, detail, Some(extra), &ids)
            }
            Err(e) => not_changed(e, args),
        },
        "canvas_card_rollback" => {
            let card_id = args.get("card").and_then(Value::as_str).unwrap_or_default();
            let Some(to) = args.get("version").and_then(scene::num_arg) else {
                return tool_result("回滚要给 version", None, true);
            };
            match card::rollback(&path.proj, card_id, to as u32) {
                Ok(meta) => {
                    let touched = card::sync_elements(&mut scene, card_id, &meta);
                    if !touched.is_empty() {
                        scene.rev += 1;
                        if let Err(e) = scene.save(&path.scene) {
                            return tool_result(e, None, true);
                        }
                    }
                    tool_result(
                        format!("卡片 {card_id} 已回滚：{}", card::header(&meta)),
                        Some(json!({ "card": meta, "touched": touched, "rev": scene.rev })),
                        false,
                    )
                }
                Err(e) => tool_result(e, None, true),
            }
        }
        "canvas_read" if args.get("find").is_some_and(|f| !f.is_null()) => {
            let mut find = json!({ "queries": args["find"].clone() });
            if let Some(limit) = args.get("limit") {
                find["limit"] = limit.clone();
            }
            match scene::apply_find(&mut scene, &find) {
                Ok(r) => tool_result(r.detail, Some(json!({ "found": r.found })), false),
                Err(e) => not_found(e, args),
            }
        }
        "canvas_read" => {
            // 分层读：整板 / 总览 / 只看这几个 / 某个图形的相关。
            let scope = match scene::read_scope(args) {
                Ok(s) => s,
                Err(e) => return not_found(format!("画布没读：{e}"), args),
            };
            let (text, data) = match scope {
                scene::ReadScope::All => scene::summary(&scene),
                scene::ReadScope::Overview => scene::overview(&scene),
                scene::ReadScope::Ids(ids) => scene::summary_with(&scene, Some(&ids), true),
                scene::ReadScope::Related(id) => {
                    let ids = scene::related_ids(&scene, &id);
                    scene::summary_with(&scene, Some(&ids), true)
                }
            };
            tool_result(text, Some(data), false)
        }
        "canvas_edit" => match scene::apply_edit(&mut scene, args) {
            Ok(report) => {
                let mut head = format!(
                    "已改画布：新增 {}、修改 {}、删除 {}",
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
                save_ok(&mut scene, path, head, detail, Some(extra), &ids)
            }
            Err(e) => not_changed(e, args),
        },
        "canvas_graph" => match scene::apply_graph(&mut scene, args) {
            Ok(report) => {
                let mut head = format!("已改画布：{}", report.detail);
                if report.unwrapped_item {
                    head.push_str("。已自动去掉 item 包装层");
                }
                head.push('。');
                let detail = scene::lines_for(&scene, &report.added);
                let ids = report.added.clone();
                save_ok(
                    &mut scene,
                    path,
                    head,
                    detail,
                    Some(json!({ "added": report.added })),
                    &ids,
                )
            }
            Err(e) => not_changed(e, args),
        },
        "canvas_run_steps" => match steps::apply_run_steps(&mut scene, args) {
            Ok(report) => {
                let mut head = format!(
                    "已按 {} 个步骤完成画布施工（新增 {}、修改 {}、删除 {}），界面播放约 {} 秒。",
                    report.step_count,
                    report.added.len(),
                    report.updated.len(),
                    report.deleted.len(),
                    report.seconds
                );
                for note in &report.notes {
                    head.push_str(&format!("\n提示：{note}"));
                }
                if !report.layout.is_empty() {
                    head.push_str("\n版面提示（画面里真有的问题：改脚本里那一步，整段重讲一遍）：");
                    for (n, w) in report.layout.iter().take(24) {
                        head.push_str(&format!("\n- 第 {n} 步 {}", w.hint()));
                    }
                    if report.layout.len() > 24 {
                        head.push_str(&format!("\n- 还有 {} 条", report.layout.len() - 24));
                    }
                }
                if !report.direction.is_empty() {
                    head.push_str("\n演出提示（量出来的；要拿去出片就先照着改，同样的 id 整段重讲会自动换掉这一遍）：");
                    for d in &report.direction {
                        head.push_str(&format!("\n- {d}"));
                    }
                }
                let mut ids = report.added.clone();
                ids.extend(report.updated.clone());
                let detail = scene::lines_for(&scene, &ids);
                // 用了场的：每一步都量过了，最后不再重复。
                let lint_ids = if report.staged { Vec::new() } else { ids };
                save_ok(
                    &mut scene,
                    path,
                    head,
                    detail,
                    Some(json!({
                        "steps": report.step_count,
                        "seconds": report.seconds,
                        "added": report.added,
                        "updated": report.updated,
                        "deleted": report.deleted,
                        "notes": report.notes,
                        "direction": report.direction,
                        "layout": report.layout.iter().map(|(n, w)| json!({ "step": n, "text": w.hint() })).collect::<Vec<_>>(),
                    })),
                    &lint_ids,
                )
            }
            Err(e) => not_changed(e, args),
        },
        "canvas_draft" => match steps::draft(&scene, args) {
            Ok(mut d) => {
                d["page"] = json!(target.id);
                tool_result("试算", Some(d), false)
            }
            Err(e) => tool_result(e, None, true),
        },
        "canvas_load" => {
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
        "canvas_save" => match scene::merge_save(&mut scene, args) {
            Ok(changed) => {
                if changed {
                    scene.gc_files();
                    if let Err(e) = scene.save(&path.scene) {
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

/// `canvas_read { card, version? }`：卡片的 HTML、数据和版本。
fn read_card(scene: &Scene, args: &Value, proj: &Path) -> Result<(String, Value), String> {
    let id = args
        .get("card")
        .and_then(Value::as_str)
        .ok_or("card 要是卡片的元素 id")?;
    let card_id = card::card_of_element(scene, id)?;
    let version = args
        .get("version")
        .and_then(scene::num_arg)
        .map(|n| n as u32);
    let c = card::read(proj, &card_id, version)?;
    let data = serde_json::to_string(&c.data).unwrap_or_default();
    let text = format!(
        "卡片 {id}{}\n\n--- v{} HTML ---\n{}\n\n--- data ---\n{}",
        card::header(&c.meta),
        c.version,
        c.html,
        data
    );
    Ok((
        text,
        json!({ "card": id, "version": c.version, "meta": c.meta }),
    ))
}

/// `canvas_html` 的结果：改了（要存盘），或只是打开看。
enum HtmlDone {
    Changed(String, Vec<String>, Value),
    Opened(String, Value),
}

/// `canvas_html`：有这张卡片就改（整页 `html`，或 `old_string` → `new_string`，出新版；`title` /
/// `data` / 位置顺带），没有就新建；只给 `id` + `open` 就是打开看。
fn html_tool(scene: &mut Scene, args: &Value, proj: &Path) -> Result<HtmlDone, String> {
    let id = args
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let html = args.get("html").and_then(Value::as_str);
    let old = args.get("old_string").and_then(Value::as_str);
    let new = args.get("new_string").and_then(Value::as_str);
    let open = match args.get("open").and_then(Value::as_str) {
        None => None,
        Some("full" | "fullscreen") => Some("full"),
        Some("board") => Some("board"),
        Some(o) => return Err(format!("open 只能是 full / board（收到「{o}」）")),
    };
    let existing = id.filter(|i| scene.shape(i).is_some());
    let mut call = args.clone();
    if let Some(m) = call.as_object_mut() {
        for k in ["old_string", "new_string", "open", "page"] {
            m.remove(k);
        }
    }
    if let Some(id) = existing {
        let card_id = card::card_of_element(scene, id)?;
        match (html, old, new) {
            (Some(_), Some(_), _) | (Some(_), _, Some(_)) => {
                return Err("html 和 old_string / new_string 二选一".into())
            }
            (None, Some(o), Some(n)) => call["html"] = json!(card::patched(proj, &card_id, o, n)?),
            (None, Some(_), None) | (None, None, Some(_)) => {
                return Err("old_string 和 new_string 要一起给".into())
            }
            _ => {}
        }
        let changes = call.as_object().map_or(0, |m| m.len()) > 1;
        if !changes {
            let Some(open) = open else {
                return Err(
                    "没有要改的：给 html、old_string + new_string、data、title、位置，或 open 打开它"
                        .into(),
                );
            };
            let el = scene.shape(id).cloned().unwrap_or_default();
            let info = card::card_meta(&el).cloned().unwrap_or_else(|| json!({}));
            let title = info.get("title").and_then(Value::as_str).unwrap_or("");
            let text = if open == "full" {
                format!("已在面板里铺满打开卡片 {id}「{title}」。")
            } else {
                format!("已把画面移到卡片 {id}「{title}」。")
            };
            return Ok(HtmlDone::Opened(
                text,
                json!({ "card": { "element": id, "id": card_id, "title": title }, "open": open, "focus": [id] }),
            ));
        }
    } else if old.is_some() || new.is_some() {
        return Err(match id {
            Some(i) => format!("没有卡片「{i}」：新建要给完整的 html，不是 old_string"),
            None => "改卡片要给它的 id".into(),
        });
    }
    let mut next = scene.clone();
    let out = card::apply_html(&mut next, &call)?;
    next.rev = scene.rev + 1;
    *scene = next;
    let element = out.element;
    let el = scene.shape(&element).cloned().unwrap_or_default();
    let info = card::card_meta(&el).cloned().unwrap_or_else(|| json!({}));
    let title = info.get("title").and_then(Value::as_str).unwrap_or("");
    let v = info.get("v").and_then(Value::as_u64).unwrap_or(1);
    let head = if out.created {
        format!("已创建卡片 {element}「{title}」v1，用户在画布上看得到（可一键铺满面板查看）。")
    } else if out.new_version {
        format!("卡片 {element}「{title}」已更新到 v{v}。")
    } else if out.data_changed {
        format!("卡片 {element}「{title}」的数据已更新（仍是 v{v}），打开的页面会就地重绘。")
    } else {
        format!("卡片 {element}「{title}」已更新（仍是 v{v}）。")
    };
    let extra = json!({
        "card": { "element": element, "id": info.get("id"), "title": title, "v": v, "d": info.get("d") },
        "open": open,
        "focus": [element],
    });
    Ok(HtmlDone::Changed(head, vec![element], extra))
}

/// 只给界面用的卡片读写：`canvas_card { card, version? }`、`canvas_card_data { card, data }`。
fn card_app_tool(name: &str, args: &Value, proj: &Path) -> Value {
    let Some(card_id) = args.get("card").and_then(Value::as_str) else {
        return tool_result("要给 card（卡片 id）", None, true);
    };
    if name == "canvas_card_data" {
        let Some(data) = args.get("data") else {
            return tool_result("要给 data", None, true);
        };
        return match card::save_data(proj, card_id, data) {
            Ok(meta) => tool_result(
                format!("卡片 {card_id} 的数据已存"),
                Some(json!({ "card": meta })),
                false,
            ),
            Err(e) => tool_result(e, None, true),
        };
    }
    let version = args
        .get("version")
        .and_then(scene::num_arg)
        .map(|n| n as u32);
    match card::read(proj, card_id, version) {
        Ok(c) => tool_result(
            format!("卡片 {card_id} v{}", c.version),
            Some(json!({ "card": c.meta, "version": c.version, "html": c.html, "data": c.data })),
            false,
        ),
        Err(e) => tool_result(e, None, true),
    }
}

/// 项目目录里的 `scene.lock`：拿到排他锁才读改写，放手（drop）就解锁。
fn lock_project(dir: &std::path::Path) -> Result<std::fs::File, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("建画布目录失败：{e}"))?;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("scene.lock"))
        .map_err(|e| format!("打开画布锁失败：{e}"))?;
    file.lock().map_err(|e| format!("锁画布失败：{e}"))?;
    Ok(file)
}

impl App for Canvas {
    fn name(&self) -> &'static str {
        "dock-canvas"
    }

    fn tools(&self) -> Vec<Value> {
        let app_only = json!({ "ui": { "resourceUri": RESOURCE_URI, "visibility": ["app"] } });
        let ui = || json!({ "ui": { "resourceUri": RESOURCE_URI } });
        let agy_panel = json!({
            "ui": { "resourceUri": RESOURCE_URI },
            "com.google.antigravity/ui": {
                "entrypoints": [
                    { "type": "aux_pane", "title": "画布" },
                    { "type": "global", "title": "画布" }
                ]
            }
        });
        let mut list = vec![
            json!({
                "name": "canvas_pages",
                "description": "Manage multi-page canvas tabs (`list|create|switch|rename|delete`). Defaults to `list`. Creating/switching/deleting updates the active page shown in the UI.",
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
                "name": "canvas_read",
                "description": READ_DESC,
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "overview": { "type": "boolean", "description": "Only totals and the board bounds." },
                        "ids": { "type": "array", "items": { "type": "string" }, "description": "Only these shapes." },
                        "related": { "type": "string", "description": "This shape plus its container, label, arrow ends, arrows pointing at it, and its group." },
                        "find": { "type": "array", "items": free_object_schema(), "description": "Find shapes: [{ text?, type?, stroke?, fill?, near?, radius? }], each ranked on its own." },
                        "limit": { "type": "integer", "description": "With `find`: results per query (default 20)." },
                        "card": { "type": "string", "description": "An HTML card's id: return its HTML, data and versions." },
                        "version": { "type": "integer", "description": "With `card`: that version's HTML (default latest)." }
                    }
                },
                "annotations": { "readOnlyHint": true },
            }),
            json!({
                "name": "canvas_edit",
                "description": EDIT_DESC,
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "add": { "type": "array", "items": shape_item_schema(), "description": "New shapes (flat array of objects)." },
                        "update": { "type": "array", "items": update_item_schema(), "description": "Changes to existing shapes; `id` may be a list." },
                        "delete": { "type": "array", "items": { "type": "string" }, "description": "Shape ids to delete." },
                        "ops": { "type": "array", "items": op_item_schema(), "description": "Layout operations, applied in order after add/update/delete." },
                        "clear": { "type": "boolean", "description": "Empty the page first." }
                    }
                },
                "_meta": ui(),
            }),
            json!({
                "name": "canvas_html",
                "description": HTML_DESC,
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "id": { "type": "string", "description": "Card id. Existing card: change it. New card: optional short id." },
                        "title": { "type": "string", "description": "Short title shown on the card." },
                        "html": { "type": "string", "description": "Complete HTML document. New card, or a whole-page rewrite." },
                        "old_string": { "type": "string", "description": "Exact text in the latest version to replace (exactly one occurrence)." },
                        "new_string": { "type": "string", "description": "Replacement for old_string." },
                        "data": { "description": "JSON the page renders from (`window.dock.data`)." },
                        "note": { "type": "string", "description": "One line describing this change (version history)." },
                        "x": { "type": "number" },
                        "y": { "type": "number" },
                        "width": { "type": "number" },
                        "height": { "type": "number" },
                        "on": { "description": "Centre the new card on a point / reference instead of x/y." },
                        "open": { "type": "string", "description": "full: open the card filling the panel." }
                    }
                },
                "_meta": ui(),
            }),
            json!({
                "name": "canvas_run_steps",
                "description": RUN_STEPS_DESC,
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "steps": {
                            "type": "array",
                            "items": free_object_schema(),
                            "description": "Ordered steps [{ \"scene\"?, \"say\": string, \"who\"?, \"do\": object[] }]."
                        },
                        "append": { "type": "boolean", "description": "Continue the last run instead of starting a new one (same film)." }
                    },
                    "required": ["steps"]
                },
                "_meta": ui(),
            }),
            json!({
                "name": "canvas_film",
                "description": FILM_DESC,
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "preview": { "type": "boolean", "description": "Contact sheet only: one frame per step, no video." },
                        "steps": { "type": "array", "items": { "type": "integer" }, "description": "With `preview`: only these steps, several frames each." },
                        "title": { "type": "string", "description": "File name (default: the first title in the performance)." },
                        "path": { "type": "string", "description": "Where to save the MP4 (absolute, or relative to the project)." },
                        "music": { "type": "string", "enum": ["bright", "calm", "curious", "none"] },
                        "voice": { "type": "boolean", "description": "Narration (default true)." },
                        "host": { "type": "boolean", "description": "Show the narrator (default true)." },
                        "width": { "type": "integer" },
                        "height": { "type": "integer" }
                    }
                },
            }),
            json!({
                "name": "canvas_graph",
                "description": "Draw a flowchart from nodes+edges without guessing coordinates. Args: `nodes` [{id, text?, type?, stamp?, color?, fill?, stroke?, roundness?, opacity?, strokeWidth?, width?, height?}] (type default rectangle; also ellipse|diamond|text|stamp, or `actor` / `prop` with a name for a living figure; passing `stamp` e.g. \"logo/kubernetes\" inserts a curated hand-drawn stamp), `edges`? [{from, to, text?, id?, color?, stroke?, strokeStyle?, strokeWidth?, startArrowhead?, endArrowhead?}], `layout`? ∈ layered|layered_lr|row|column|grid (default layered: top-to-bottom longest path; layered_lr: left-to-right horizontal pipelines; back edges still draw without changing level), `columns`? (grid default 3), `gap_x`?/`gap_y`? (default 60/80, or 128 horizontally in layered_lr / 108 vertically when edges have labels). Regular boxes default 200×80 while stamps keep their natural aspect ratio. Edges automatically route around intermediate nodes. Atomic; unwraps exactly-one-key {item:[...]}. NOT {\"item\":...} wrappers for nodes/edges arrays.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "nodes": { "type": "array", "items": free_object_schema() },
                        "edges": { "type": "array", "items": free_object_schema() },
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
                "name": "canvas_library",
                "description": "Search & visually inspect built-in curated Excalidraw stamps (48 System Design components, Software Logos, Architecture shapes) and the names of living figures. Read-only, no UI. Pass `query` (keywords e.g. \"redis cache k8s\"), `category` (all|system|logos|arch; or roles|poses|moods|props|states|backdrops|fx|motions|emotes for the full list with notes), and/or `preview: true` to attach crisp ID-labeled catalog PNG images so you can see every stamp's exact look before inserting via `stamp`.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string", "description": "Space/comma-separated keywords matched against id/title/tags/visual." },
                        "category": { "type": "string", "description": "all | system | logos | arch, or a list of names: roles | poses | moods | props | states | backdrops | fx | motions | emotes." },
                        "preview": { "type": "boolean", "description": "Attach ID-labeled catalog PNG image(s) for visual inspection (default false)." }
                    }
                },
                "annotations": { "readOnlyHint": true },
            }),
            json!({
                "name": "canvas_guide",
                "description": "The canvas playbook. Without `topics`: the quick start (workflow, how to explain well, an example, the topic list). Read it before the first canvas_run_steps or canvas_html in a conversation. `topics`: cards | steps | elements | practice | patterns | layout | palette | library | full, or one worked pattern: flow | architecture | timeline | comparison | before-after | chart | plot | derivation | algorithm | code-change. Read-only, no UI.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "topics": { "type": "array", "items": { "type": "string" }, "description": "Guide topics; leave out for the quick start." }
                    }
                },
                "annotations": { "readOnlyHint": true },
            }),
            json!({
                "name": "canvas_load",
                "description": "Load the whole scene (for the canvas UI).",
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
                "name": "canvas_draft",
                "description": "Dry-run the steps written so far, nothing is saved (for the canvas UI: the performance starts while the call is still being written).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "page": { "type": "string" },
                        "steps": { "type": "array" },
                        "append": { "type": "boolean" }
                    },
                    "required": ["steps"]
                },
                "_meta": app_only,
                "annotations": { "readOnlyHint": true },
            }),
            json!({
                "name": "canvas_card",
                "description": "Load an HTML card's page and data (for the canvas UI).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "card": { "type": "string" },
                        "version": { "type": "integer" }
                    },
                    "required": ["card"]
                },
                "_meta": app_only,
            }),
            json!({
                "name": "canvas_card_data",
                "description": "Save data the user changed inside an HTML card (`dock.setData`).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "card": { "type": "string" },
                        "data": {}
                    },
                    "required": ["card", "data"]
                },
                "_meta": app_only,
            }),
            json!({
                "name": "canvas_card_rollback",
                "description": "Copy an older version of an HTML card as its newest version.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "card": { "type": "string" },
                        "version": { "type": "integer" },
                        "page": { "type": "string" }
                    },
                    "required": ["card", "version"]
                },
                "_meta": app_only,
            }),
            json!({
                "name": "canvas_speech",
                "description": "Narration audio for one caption (for the canvas UI). Without `text`: whether a speech service is configured.",
                "inputSchema": {
                    "type": "object",
                    "properties": { "text": { "type": "string" } }
                },
                "_meta": app_only,
                "annotations": { "readOnlyHint": true },
            }),
            json!({
                "name": "canvas_save",
                "description": "Save elements edited in the canvas UI (merged by element version).",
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
                "canvas_pages"
                    | "canvas_guide"
                    | "canvas_library"
                    | "canvas_load"
                    | "canvas_draft"
                    | "canvas_save"
                    | "canvas_card"
                    | "canvas_card_data"
                    | "canvas_card_rollback"
                    | "canvas_speech"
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
                "name": "canvas",
                "title": "画布",
                "mimeType": MIME,
            }),
            json!({
                "uri": SKILL_URI,
                "name": "canvas-mcp-skill",
                "title": "Canvas MCP Playbook (Skill)",
                "description": "Quick start: workflow, how to explain with the board, an example, and the topic index.",
                "mimeType": MD_MIME,
            }),
        ]
        .into_iter()
        .chain(SKILL_FILES.iter().map(|(topic, uri, _, title)| {
            json!({
                "uri": uri,
                "name": format!("canvas-mcp-{topic}"),
                "title": title,
                "mimeType": MD_MIME,
            })
        }))
        .collect()
    }

    fn read(&self, uri: &str) -> Option<Value> {
        match uri {
            RESOURCE_URI => Some(json!({ "contents": [{
                "uri": RESOURCE_URI,
                "mimeType": MIME,
                "text": BOARD_HTML,
                "_meta": { "ui": {
                    // 字体走 @font-face（font-src）；卡片里的页面从这几个 CDN 取库、fetch 数据文件。
                    "csp": { "resourceDomains": CARD_CDNS, "connectDomains": CARD_CDNS },
                    "permissions": { "clipboardWrite": {} },
                    "prefersBorder": true,
                } },
            }] })),
            SKILL_URI => Some(json!({ "contents": [{
                "uri": SKILL_URI,
                "mimeType": MD_MIME,
                "text": SKILL_MD,
            }] })),
            other => SKILL_FILES
                .iter()
                .find(|(_, u, ..)| *u == other)
                .map(|(_, u, text, _)| json!({ "contents": [{ "uri": u, "mimeType": MD_MIME, "text": text }] })),
        }
    }

    fn call(self: Arc<Self>, name: String, args: Value, meta: Value) -> BoxFuture<Value> {
        Box::pin(async move {
            if name == "canvas_speech" {
                return self.speech(&args).await;
            }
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
                    std::env::var("CANVAS_CWD")
                        .ok()
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                })
                .or_else(|| self.default_cwd.clone());
            let me = self.clone();
            if name == "canvas_film" {
                let (a, c) = (args.clone(), cwd.clone());
                let order = tokio::task::spawn_blocking(move || me.film_order(&a, c))
                    .await
                    .unwrap_or_else(|e| Err(format!("画布工具没跑完：{e}")));
                return match order {
                    Ok(o) => {
                        self.studio
                            .film(&args, o, &self.dock_home, self.tts.clone())
                            .await
                    }
                    Err(e) => tool_result(e, None, true),
                };
            }
            tokio::task::spawn_blocking(move || me.run(&name, &args, cwd.as_deref()))
                .await
                .unwrap_or_else(|e| tool_result(format!("画布工具没跑完：{e}"), None, true))
        })
    }
}

/// 在进程自己的 stdin / stdout 上跑（`dock mcp canvas`）。
pub async fn serve_stdio() -> std::io::Result<()> {
    crate::stdio::serve_stdio(Arc::new(Canvas::in_dock_home())).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json_blocks(md: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut rest = md;
        while let Some(i) = rest.find("```json\n") {
            let body = &rest[i + 8..];
            let Some(j) = body.find("```") else { break };
            out.push(body[..j].to_string());
            rest = &body[j + 3..];
        }
        out
    }

    fn top_ids(s: &Scene) -> Vec<String> {
        s.live()
            .chain(s.pending.iter())
            .filter(|e| {
                e.pointer("/customData/dockStampPart").is_none()
                    && e.get("containerId").is_none_or(Value::is_null)
            })
            .filter_map(|e| e.get("id").and_then(Value::as_str).map(str::to_string))
            .collect()
    }

    /// 技能里的示例就是协议的样例：每段 run_steps 都要在空白页上跑通、没有版面提示；
    /// 单个元素的片段也要能加上去。文档和实现对不上，这里就红。
    #[test]
    fn skill_examples_run_cleanly() {
        let docs: Vec<(&str, &str)> = std::iter::once(("SKILL.md", SKILL_MD))
            .chain(SKILL_FILES.iter().map(|(t, _, text, _)| (*t, *text)))
            .collect();
        let mut failures = Vec::new();
        let mut scripts = 0;
        for (doc, md) in docs {
            for (k, block) in json_blocks(md).iter().enumerate() {
                let values: Vec<Value> = match serde_json::from_str::<Value>(block) {
                    Ok(v) => vec![v],
                    // 一行一个对象的片段（比如两个扇区）
                    Err(_) => match block
                        .lines()
                        .filter(|l| !l.trim().is_empty())
                        .map(serde_json::from_str::<Value>)
                        .collect::<Result<Vec<_>, _>>()
                    {
                        Ok(v) => v,
                        Err(e) => {
                            failures.push(format!("{doc} 第 {} 段 JSON 解析不了：{e}", k + 1));
                            continue;
                        }
                    },
                };
                let mut s = Scene::default();
                for v in values {
                    if v.get("steps").is_some() {
                        scripts += 1;
                        match steps::apply_run_steps(&mut s, &v) {
                            Ok(_) => {
                                let w = lint::check(&s, &top_ids(&s));
                                if !w.is_empty() {
                                    failures
                                        .push(format!("{doc} 第 {} 段有版面提示：{w:?}", k + 1));
                                }
                            }
                            Err(e) => failures.push(format!("{doc} 第 {} 段跑不通：{e}", k + 1)),
                        }
                    } else if v.get("type").is_some() {
                        if let Err(e) = scene::apply_edit(&mut s, &json!({ "add": [v] })) {
                            failures.push(format!("{doc} 第 {} 段元素加不上：{e}", k + 1));
                        }
                    } else if v.get("html").is_some() {
                        // canvas_html 的参数
                        if let Err(e) = card::apply_html(&mut s, &v) {
                            failures.push(format!("{doc} 第 {} 段卡片建不出来：{e}", k + 1));
                        }
                    }
                }
            }
        }
        assert!(scripts >= 12, "示例脚本少了：{scripts}");
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn guide_returns_quick_start_topics_and_single_patterns() {
        assert!(guide(&json!({})).unwrap().contains("name: canvas-mcp"));
        let plot = guide(&json!({ "topics": ["plot"] })).unwrap();
        assert!(plot.starts_with("## plot"), "{plot}");
        assert!(!plot.contains("## derivation"), "只给这一节");
        let two = guide(&json!({ "topics": "steps, palette" })).unwrap();
        assert!(two.contains("canvas_run_steps") && two.contains("Background zones"));
        let last = guide(&json!({ "topics": ["code-change"] })).unwrap();
        assert!(last.contains("EmailWorker"));
        assert!(guide(&json!({ "topics": ["nope"] }))
            .unwrap_err()
            .contains("nope"));
        assert!(guide(&json!({ "topics": ["full"] }))
            .unwrap()
            .contains("## timeline"));
    }
}
