//! `canvas_run_steps`：分步施工 + 导演提示 + 时间轴。
//!
//! 一次调用原子地跑完所有步骤（任何一步出错整次不改），同时给界面留一份回放记录（`scene.trace`）：
//!
//! - 第 1 条记录带 `base`（施工前的场景）和 `order`（施工后的图层顺序）；
//! - 每一步一条记录：`say`（字幕 / 朗读）、`pause`、`duration`，以及 `beats`——`do` 里每个动作一拍：
//!   这一拍改了哪些元素（`set` 完整元素、`setPending` 骨架、`drop` 删掉的 id）、什么时候开始
//!   （`at`：say 里的一个词，念到它时开始；或秒数）、多久（`duration`）、怎么出现（`enter`）、
//!   导演提示（`cue`）、沿哪条路走（`path`）。
//!
//! 界面据此算出任意时刻的画面（补间、画进来、淡出、镜头），时间按字幕估算的朗读时长对齐。
//! `at` 的写法与时间估算参考 Drawcast（MIT，Copyright (c) 2026 Jude Gao）。

use std::collections::HashMap;

use serde_json::{json, Map, Value};

use super::charts;
use super::scene::{
    apply_edit, apply_layout_op, color, fnv1a, id_of, is_deleted, kind_of, num, op_name, opt_num,
    resolve_palette, update_one, value_kind_hint, Scene, LAYOUT_OPS,
};

pub const MAX_STEPS: usize = 40;
const MAX_PAUSE: f64 = 10.0;
const MAX_SECONDS: f64 = 30.0;

#[derive(Default, Debug, PartialEq)]
pub struct RunStepsReport {
    pub step_count: usize,
    pub added: Vec<String>,
    pub updated: Vec<String>,
    pub deleted: Vec<String>,
    /// 估算的播放时长（秒）。
    pub seconds: f64,
    /// 没拦下、但值得说一句的（`at` 没找到，改成接在上一个动作后面）。
    pub notes: Vec<String>,
}

// ---- 字幕：分词、估时、找词 ----

fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xf900..=0xfaff)
}

/// 小写的词；中文每个字是一个词。与界面 `timeline.ts` 的 `tokens` 同规则。
pub fn tokens(s: &str) -> Vec<String> {
    let chars: Vec<char> = s.to_lowercase().replace(['‘', '’'], "'").chars().collect();
    let mut out = Vec::new();
    let mut cur = String::new();
    for (i, &c) in chars.iter().enumerate() {
        if is_cjk(c) {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            out.push(c.to_string());
        } else if c.is_alphanumeric()
            || (c == '\'' && !cur.is_empty() && chars.get(i + 1).is_some_and(|n| n.is_alphabetic()))
        {
            cur.push(c);
        } else if !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// 一个词大约几个音节（中文一字一音节，数字按位数，英文按元音组）。
fn token_len(t: &str) -> f64 {
    let mut cs = t.chars();
    if cs.next().is_some_and(is_cjk) && cs.next().is_none() {
        return 1.0;
    }
    if t.chars().all(|c| c.is_ascii_digit()) {
        return t.len() as f64 * 1.6;
    }
    let w = t.strip_suffix('e').unwrap_or(t);
    let mut groups = 0;
    let mut prev = false;
    for c in w.chars() {
        let v = matches!(c, 'a' | 'e' | 'i' | 'o' | 'u' | 'y');
        if v && !prev {
            groups += 1;
        }
        prev = v;
    }
    groups.max(1) as f64
}

/// 朗读大约几秒（每秒 4.2 个音节，每句加 0.3 秒、句间 0.28 秒）。界面同一个公式。
pub fn speech_seconds(say: &str) -> f64 {
    let sentences = say
        .split(['.', '!', '?', '。', '！', '？', '…', '\n'])
        .filter(|s| !tokens(s).is_empty())
        .count()
        .max(1) as f64;
    let syll: f64 = tokens(say).iter().map(|t| token_len(t)).sum();
    0.3 * sentences + syll / 4.2 + 0.28 * (sentences - 1.0)
}

fn find_phrase(phrase: &[String], hay: &[String], from: usize) -> Option<usize> {
    if phrase.is_empty() || phrase.len() > hay.len() {
        return None;
    }
    (from..=hay.len() - phrase.len()).find(|&i| phrase.iter().zip(&hay[i..]).all(|(a, b)| a == b))
}

// ---- 动作：认 op ----

/// `{ "op": "edit", ... }`、`{ "args": {...} }`、或按键名认（`add` / `nodes` / `pulse` …）。
pub fn detect_step_op(action: &Value) -> Result<(String, Value), String> {
    let obj = action
        .as_object()
        .ok_or_else(|| format!("动作须是对象（收到的是{}）", value_kind_hint(action)))?;
    let payload = obj
        .get("args")
        .filter(|v| v.is_object())
        .cloned()
        .unwrap_or_else(|| action.clone());
    if let Some(op) = obj
        .get("op")
        .or_else(|| obj.get("tool"))
        .or_else(|| obj.get("action"))
        .and_then(Value::as_str)
    {
        return Ok((op_name(op), payload));
    }
    // HTML 卡片：`{ "html": "<!doctype html>…", "id": … }` 或只换数据 `{ "op": "html", "id", "data" }`。
    if obj.contains_key("html") {
        return Ok(("html".to_string(), payload));
    }
    for cue in ["focus", "camera", "pulse", "point", "send", "move"] {
        if obj.contains_key(cue) {
            return Ok((cue.to_string(), payload));
        }
    }
    if obj.contains_key("nodes") {
        return Ok(("graph".to_string(), payload));
    }
    if ["add", "update", "delete", "clear"]
        .iter()
        .any(|k| obj.contains_key(*k))
    {
        return Ok(("edit".to_string(), payload));
    }
    Err("动作缺 `op`（可用 edit/html/graph/style/layer/align/distribute/layout/place/fit_text/duplicate/group/focus/camera/pulse/point/send/move）".into())
}

fn push_unique(list: &mut Vec<String>, items: impl IntoIterator<Item = String>) {
    for id in items {
        if !list.contains(&id) {
            list.push(id);
        }
    }
}

fn active_shape_exists(scene: &Scene, id: &str) -> bool {
    scene.shape(id).is_some()
}

fn arrow_endpoints(e: &Value) -> Option<(String, String)> {
    let from = e
        .pointer("/start/id")
        .or_else(|| e.pointer("/startBinding/elementId"))
        .and_then(Value::as_str)?;
    let to = e
        .pointer("/end/id")
        .or_else(|| e.pointer("/endBinding/elementId"))
        .and_then(Value::as_str)?;
    Some((from.to_string(), to.to_string()))
}

fn find_arrow_between(scene: &Scene, from: &str, to: &str) -> Option<String> {
    let hit = |e: &Value| -> Option<String> {
        if !matches!(kind_of(e), "arrow" | "line") {
            return None;
        }
        let (a, b) = arrow_endpoints(e)?;
        (a == from && b == to).then(|| id_of(e).map(str::to_string))?
    };
    scene.pending.iter().rev().find_map(hit).or_else(|| {
        scene
            .elements
            .iter()
            .rev()
            .filter(|e| !is_deleted(e))
            .find_map(hit)
    })
}

fn cue_color(raw: &str) -> Result<String, String> {
    if let Some((stroke_hex, _)) = resolve_palette(raw) {
        return Ok(stroke_hex.to_string());
    }
    color(raw)
}

fn duration_ms(v: Option<&Value>) -> Option<u64> {
    v.and_then(Value::as_u64).map(|n| n.clamp(200, 5000))
}

fn ids_of(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
        Some(Value::String(s)) => vec![s.clone()],
        _ => Vec::new(),
    }
}

/// 线 / 箭头（含骨架）的画布坐标点。
fn absolute_points(e: &Value) -> Option<Vec<(f64, f64)>> {
    let pts = e.get("points")?.as_array()?;
    let (x, y) = (num(e, "x"), num(e, "y"));
    let out: Vec<(f64, f64)> = pts
        .iter()
        .filter_map(|p| {
            let a = p.as_array()?;
            Some((x + a.first()?.as_f64()?, y + a.get(1)?.as_f64()?))
        })
        .collect();
    (out.len() >= 2).then_some(out)
}

fn path_len(pts: &[(f64, f64)]) -> f64 {
    pts.windows(2)
        .map(|w| ((w[1].0 - w[0].0).powi(2) + (w[1].1 - w[0].1).powi(2)).sqrt())
        .sum()
}

/// 路径上 `a..b`（按长度的比例）那一段。
fn sub_path(pts: &[(f64, f64)], a: f64, b: f64) -> Vec<(f64, f64)> {
    let total = path_len(pts);
    if total < 1e-9 {
        return pts.to_vec();
    }
    let at = |t: f64| -> (f64, f64) {
        let mut left = t.clamp(0.0, 1.0) * total;
        for w in pts.windows(2) {
            let d = ((w[1].0 - w[0].0).powi(2) + (w[1].1 - w[0].1).powi(2)).sqrt();
            if left <= d || d < 1e-12 {
                let k = if d < 1e-12 { 0.0 } else { left / d };
                return (
                    w[0].0 + (w[1].0 - w[0].0) * k,
                    w[0].1 + (w[1].1 - w[0].1) * k,
                );
            }
            left -= d;
        }
        *pts.last().unwrap_or(&(0.0, 0.0))
    };
    let mut out = vec![at(a)];
    let mut run = 0.0;
    for w in pts.windows(2) {
        let d = ((w[1].0 - w[0].0).powi(2) + (w[1].1 - w[0].1).powi(2)).sqrt();
        run += d;
        let t = run / total;
        if t > a && t < b {
            out.push(w[1]);
        }
    }
    out.push(at(b));
    out
}

/// `along`：一条线 / 箭头 / 函数图像的 id，或一串坐标（可以是引用）。
fn path_of(scene: &Scene, along: &Value, name: &str) -> Result<Vec<(f64, f64)>, String> {
    match along {
        Value::String(id) => {
            let e = scene
                .shape(id)
                .ok_or_else(|| format!("{name}「{id}」不存在"))?;
            if !matches!(kind_of(e), "arrow" | "line") {
                return Err(format!("{name}「{id}」不是线或箭头（是 {}）", kind_of(e)));
            }
            absolute_points(e).ok_or_else(|| format!("{name}「{id}」还没有路径点"))
        }
        Value::Array(_) => {
            let pts = charts::resolve_points(scene, along, name)?;
            if pts.len() < 2 {
                return Err(format!("{name} 至少要两个点"));
            }
            Ok(pts)
        }
        other => Err(format!(
            "{name} 要是线 / 箭头的 id 或坐标数组（收到的是{}）",
            value_kind_hint(other)
        )),
    }
}

fn round_pts(pts: &[(f64, f64)]) -> Value {
    json!(pts
        .iter()
        .map(|(x, y)| json!([(x * 10.0).round() / 10.0, (y * 10.0).round() / 10.0]))
        .collect::<Vec<_>>())
}

/// 导演提示：不改场景，只给界面一份要演什么。
fn apply_cue(scene: &Scene, op: &str, payload: &Value) -> Result<Value, String> {
    match op {
        "focus" => {
            let ids = ids_of(payload.get("ids").or_else(|| payload.get("focus")));
            if ids.is_empty() {
                return Err("focus 动作缺 `ids`".into());
            }
            for id in &ids {
                if !active_shape_exists(scene, id) {
                    return Err(format!("focus 引用的图形「{id}」不存在"));
                }
            }
            Ok(json!({ "kind": "focus", "ids": ids }))
        }
        "camera" => {
            let inner = payload.get("camera").unwrap_or(payload);
            if inner.as_str() == Some("reset") {
                return Ok(json!({ "kind": "camera", "fit": "all" }));
            }
            let padding = opt_num(inner, "padding").unwrap_or(60.0).clamp(0.0, 600.0);
            match inner.get("fit") {
                Some(Value::String(s)) if s == "all" => {
                    return Ok(json!({ "kind": "camera", "fit": "all", "padding": padding }))
                }
                Some(v @ Value::Array(_)) => {
                    let ids = ids_of(Some(v));
                    if ids.is_empty() {
                        return Err("camera.fit 要是图形 id 数组或 \"all\"".into());
                    }
                    for id in &ids {
                        if !active_shape_exists(scene, id) {
                            return Err(format!("camera.fit 引用的图形「{id}」不存在"));
                        }
                    }
                    return Ok(json!({ "kind": "camera", "fit": ids, "padding": padding }));
                }
                Some(other) => {
                    return Err(format!(
                        "camera.fit 要是图形 id 数组或 \"all\"（收到的是{}）",
                        value_kind_hint(other)
                    ))
                }
                None => {}
            }
            let (Some(x), Some(y)) = (opt_num(inner, "x"), opt_num(inner, "y")) else {
                return Err("camera 要 `fit`（图形 id 数组或 \"all\"），或 `x` + `y` + `width`（可选 `height`），或 \"reset\"".into());
            };
            let w = opt_num(inner, "width")
                .filter(|w| *w > 10.0)
                .ok_or_else(|| "camera 给了 x / y 还要 width（看多宽一片）".to_string())?;
            let mut rect = json!({ "x": x, "y": y, "width": w });
            if let Some(h) = opt_num(inner, "height").filter(|h| *h > 10.0) {
                rect["height"] = json!(h);
            }
            Ok(json!({ "kind": "camera", "rect": rect }))
        }
        "pulse" => {
            let mut ids = ids_of(payload.get("ids"));
            ids.extend(ids_of(payload.get("id")));
            ids.extend(ids_of(payload.get("pulse")));
            if ids.is_empty() {
                return Err("pulse 动作缺 `id`（或 `ids`）".into());
            }
            for id in &ids {
                if !active_shape_exists(scene, id) {
                    return Err(format!("pulse 引用的图形「{id}」不存在"));
                }
            }
            let mut cue = json!({ "kind": "pulse", "id": ids[0], "ids": ids });
            if let Some(d) = duration_ms(payload.get("durationMs")) {
                cue["durationMs"] = json!(d);
            }
            Ok(cue)
        }
        "point" => {
            let raw = payload.get("point");
            let inner = raw.filter(|v| v.is_object()).unwrap_or(payload);
            let mut cue = json!({ "kind": "point" });
            if let Some(d) = duration_ms(
                inner
                    .get("durationMs")
                    .or_else(|| payload.get("durationMs")),
            ) {
                cue["durationMs"] = json!(d);
            }
            let id = inner
                .get("id")
                .and_then(Value::as_str)
                .or_else(|| raw.and_then(Value::as_str));
            if let Some(target) = id {
                if !active_shape_exists(scene, target) {
                    return Err(format!("point 引用的图形「{target}」不存在"));
                }
                cue["id"] = json!(target);
                return Ok(cue);
            }
            let (x, y) = match raw.filter(|v| v.is_array()) {
                Some(v) => charts::resolve_point(scene, v).map_err(|e| format!("point：{e}"))?,
                None => match (opt_num(inner, "x"), opt_num(inner, "y")) {
                    (Some(x), Some(y)) => (x, y),
                    _ => return Err("point 动作需要 `id`、数字 `x` + `y`，或坐标引用".into()),
                },
            };
            cue["x"] = json!(x);
            cue["y"] = json!(y);
            Ok(cue)
        }
        "send" => {
            let raw = payload.get("send");
            let inner = raw.filter(|v| v.is_object()).unwrap_or(payload);
            let mut arrows: Vec<String> = Vec::new();
            let mut path: Option<Vec<(f64, f64)>> = None;
            // along：一条或几条箭头 / 线的 id（同时跑），或一串坐标。
            let along = inner
                .get("along")
                .or_else(|| raw.filter(|v| v.is_string() || v.is_array()));
            match along {
                Some(Value::String(id)) => arrows.push(id.clone()),
                Some(Value::Array(a)) if a.iter().all(Value::is_string) => {
                    arrows.extend(a.iter().filter_map(|v| v.as_str().map(str::to_string)))
                }
                Some(v @ Value::Array(_)) => path = Some(path_of(scene, v, "send.along")?),
                Some(other) => {
                    return Err(format!(
                        "send.along 要是箭头 id、id 数组或坐标数组（收到的是{}）",
                        value_kind_hint(other)
                    ))
                }
                None => {}
            }
            if let Some(aid) = inner.get("arrowId").and_then(Value::as_str) {
                arrows.push(aid.to_string());
            }
            let from = inner.get("from").and_then(Value::as_str);
            let to = inner.get("to").and_then(Value::as_str);
            for (name, end) in [("起点", from), ("终点", to)] {
                if let Some(e) = end {
                    if !active_shape_exists(scene, e) {
                        return Err(format!("send 的{name}「{e}」不存在"));
                    }
                }
            }
            if arrows.is_empty() && path.is_none() {
                match (from, to) {
                    (Some(f), Some(t)) => {
                        if let Some(a) = find_arrow_between(scene, f, t) {
                            arrows.push(a);
                        }
                    }
                    _ => {
                        return Err(
                            "send 动作需要 `along`（箭头 id / id 数组 / 坐标），或 `from` + `to`"
                                .into(),
                        )
                    }
                }
            }
            for a in &arrows {
                let e = scene
                    .shape(a)
                    .ok_or_else(|| format!("send 的箭头「{a}」不存在"))?;
                if !matches!(kind_of(e), "arrow" | "line") {
                    return Err(format!("send 只能沿箭头或线跑：「{a}」是 {}", kind_of(e)));
                }
            }
            let color_hex = match inner.get("color").and_then(Value::as_str) {
                Some(c) => cue_color(c)?,
                None => "#f08c00".to_string(),
            };
            let mut cue = json!({ "kind": "send", "color": color_hex, "arrows": arrows });
            if let Some(f) = from {
                cue["from"] = json!(f);
            }
            if let Some(t) = to {
                cue["to"] = json!(t);
            }
            if let Some(first) = arrows.first() {
                cue["arrowId"] = json!(first);
            }
            if let Some(p) = path {
                cue["path"] = round_pts(&p);
            }
            if inner.get("reverse").and_then(Value::as_bool) == Some(true) {
                cue["reverse"] = json!(true);
            }
            if let Some(d) = duration_ms(
                inner
                    .get("durationMs")
                    .or_else(|| payload.get("durationMs")),
            ) {
                cue["durationMs"] = json!(d);
            }
            Ok(cue)
        }
        _ => Err(format!("不认识的导演提示「{op}」")),
    }
}

// ---- 每一拍改了什么 ----

type Prints = HashMap<String, (bool, u64)>;

/// 场景的指纹：完整元素看版本和 z 序键，骨架看整段内容。
fn prints(scene: &Scene) -> Prints {
    let mut m = HashMap::new();
    for e in scene.live() {
        if let Some(id) = id_of(e) {
            let key = format!(
                "{}|{}",
                num(e, "version"),
                e.get("index").and_then(Value::as_str).unwrap_or("")
            );
            m.insert(id.to_string(), (false, fnv1a(key.as_bytes())));
        }
    }
    for p in &scene.pending {
        if let Some(id) = id_of(p) {
            m.insert(id.to_string(), (true, fnv1a(p.to_string().as_bytes())));
        }
    }
    m
}

struct Delta {
    set: Vec<Value>,
    set_pending: Vec<Value>,
    drop: Vec<String>,
}

fn delta(before: &Prints, after_scene: &Scene) -> Delta {
    let after = prints(after_scene);
    let mut d = Delta {
        set: Vec::new(),
        set_pending: Vec::new(),
        drop: Vec::new(),
    };
    for e in after_scene.live() {
        if let Some(id) = id_of(e) {
            if before.get(id) != after.get(id) {
                d.set.push(e.clone());
            }
        }
    }
    for p in &after_scene.pending {
        if let Some(id) = id_of(p) {
            if before.get(id) != after.get(id) {
                d.set_pending.push(p.clone());
            }
        }
    }
    for id in before.keys() {
        if !after.contains_key(id) {
            d.drop.push(id.clone());
        }
    }
    d.drop.sort();
    d
}

// ---- 时间 ----

enum At {
    Phrase(String),
    Seconds(f64),
}

fn seconds_field(v: Option<&Value>, name: &str, max: f64) -> Result<Option<f64>, String> {
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let n = match v {
                Value::Number(n) => n.as_f64(),
                Value::String(s) => s.trim().parse::<f64>().ok(),
                _ => None,
            }
            .filter(|n| n.is_finite() && (0.0..=max).contains(n))
            .ok_or_else(|| format!("{name} 要是 0 到 {max} 的秒数"))?;
            Ok(Some(n))
        }
    }
}

/// 一拍缺省多久（给模型的估算；界面另按图形大小、路径长短细算）。
fn default_beat_seconds(op: &str, set: usize) -> f64 {
    match op {
        "pulse" => 0.6,
        "point" => 1.1,
        "send" => 1.0,
        "move" => 1.2,
        "focus" | "camera" => 0.8,
        _ => (0.4 + 0.5 * set.min(6) as f64).min(2.4),
    }
}

// ---- 主流程 ----

/// `canvas_run_steps`：一次原子执行多个 `{ say, do }` 步骤，记录时间轴供界面播放与回放。
pub fn apply_run_steps(scene: &mut Scene, args: &Value) -> Result<RunStepsReport, String> {
    let steps = args.get("steps").and_then(Value::as_array).ok_or_else(|| {
        "缺 `steps` 数组：格式为 [{ \"say\": \"...\", \"do\": [...] }]".to_string()
    })?;
    if steps.is_empty() {
        return Err("`steps` 不能为空：至少给 1 个步骤".into());
    }
    if steps.len() > MAX_STEPS {
        return Err(format!(
            "一次最多执行 {MAX_STEPS} 步（收到 {} 步）",
            steps.len()
        ));
    }

    let mut next = scene.clone();
    let mut report = RunStepsReport {
        step_count: steps.len(),
        ..Default::default()
    };
    let base = json!({
        "elements": next.live().cloned().collect::<Vec<_>>(),
        "pending": next.pending,
    });
    let mut records: Vec<Value> = Vec::with_capacity(steps.len());
    let run_id = format!("run-{}-{}", scene.rev + 1, super::scene::nonce());
    let mut total_seconds = 0.5;

    for (idx, step) in steps.iter().enumerate() {
        let n = idx + 1;
        let obj = step.as_object().ok_or_else(|| {
            format!(
                "第 {n} 步要是对象 {{ say, do }}（收到的是{}）",
                value_kind_hint(step)
            )
        })?;
        let say = obj
            .get("say")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let actions: &[Value] = match obj.get("do") {
            Some(Value::Array(a)) => a,
            None | Some(Value::Null) if say.is_some() => &[],
            None | Some(Value::Null) => return Err(format!("第 {n} 步既没有 `say` 也没有 `do`")),
            Some(other) => {
                return Err(format!(
                    "第 {n} 步的 `do` 要是动作数组（收到的是{}）",
                    value_kind_hint(other)
                ))
            }
        };
        let pause = seconds_field(obj.get("pause"), &format!("第 {n} 步的 pause"), MAX_PAUSE)?;
        let hold = seconds_field(
            obj.get("duration"),
            &format!("第 {n} 步的 duration"),
            MAX_SECONDS,
        )?;
        let say_tokens = say.as_deref().map(tokens).unwrap_or_default();
        let speech = say.as_deref().map(speech_seconds).unwrap_or(0.0);
        let mut cursor = 0usize;
        let mut beats: Vec<Value> = Vec::with_capacity(actions.len());
        // 估时：没写 at 的动作接在上一个后面。
        let mut clock = 0.0f64;
        let mut step_end = 0.0f64;

        for (ai, action) in actions.iter().enumerate() {
            let where_ = format!("第 {n} 步第 {} 个动作", ai + 1);
            let (op, payload) = detect_step_op(action).map_err(|e| format!("{where_}：{e}"))?;
            let err = |e: String| format!("{where_}（{op}）：{e}");
            let at = match action.get("at") {
                None | Some(Value::Null) => None,
                Some(Value::String(phrase)) => {
                    let Some(_) = say.as_ref() else {
                        return Err(err("这一步没有 say，at 只能写秒数".into()));
                    };
                    let want = tokens(phrase);
                    match find_phrase(&want, &say_tokens, cursor) {
                        Some(i) => {
                            cursor = i;
                            Some(At::Phrase(phrase.clone()))
                        }
                        // 抄错一个词不至于整次重来：接在上一个动作后面，结果里说一句。
                        None => {
                            report.notes.push(format!(
                                "{where_}：at「{phrase}」在 say 里没找到（或在上一个 at 之前），改成接在上一个动作后面；要对准就照抄 say 里的词、按说出来的顺序写"
                            ));
                            None
                        }
                    }
                }
                Some(v) => match seconds_field(Some(v), "at", 600.0) {
                    Ok(Some(s)) => Some(At::Seconds(s)),
                    _ => return Err(err("at 要是 say 里的一个词，或从这一步开始算的秒数".into())),
                },
            };
            let duration =
                seconds_field(action.get("duration"), "duration", MAX_SECONDS).map_err(err)?;
            let enter = match action.get("enter").and_then(Value::as_str) {
                None => None,
                Some(e @ ("draw" | "fade" | "none")) => Some(e.to_string()),
                Some(other) => {
                    return Err(err(format!(
                        "enter 只能是 draw / fade / none，不是「{other}」"
                    )))
                }
            };

            let before = prints(&next);
            let mut beat = Map::new();
            beat.insert("op".into(), json!(op));
            match op.as_str() {
                "edit" => {
                    let r = apply_edit(&mut next, &payload).map_err(err)?;
                    if r.cleared {
                        report.added.clear();
                        report.updated.clear();
                        report.deleted.clear();
                    }
                    push_unique(&mut report.deleted, r.deleted);
                    push_unique(&mut report.added, r.added);
                    for uid in r.updated {
                        if !report.added.contains(&uid) {
                            push_unique(&mut report.updated, [uid]);
                        }
                    }
                }
                "html" => {
                    if payload.get("old_string").is_some() || payload.get("new_string").is_some() {
                        return Err(err(
                            "分步讲解里改卡片给整页 html 或 data（局部替换 old_string 用 canvas_html）"
                                .into(),
                        ));
                    }
                    let r = super::card::apply_html(&mut next, &payload).map_err(err)?;
                    if r.created {
                        push_unique(&mut report.added, [r.element]);
                    } else if !report.added.contains(&r.element) {
                        push_unique(&mut report.updated, [r.element]);
                    }
                }
                op_ if LAYOUT_OPS.contains(&op_) => {
                    let (touched, added) =
                        apply_layout_op(&mut next, op_, &payload).map_err(err)?;
                    push_unique(&mut report.added, added);
                    for uid in touched {
                        if !report.added.contains(&uid) {
                            push_unique(&mut report.updated, [uid]);
                        }
                    }
                }
                "move" => {
                    let id = payload
                        .get("id")
                        .or_else(|| payload.get("move"))
                        .and_then(Value::as_str)
                        .ok_or_else(|| err("move 要 `id`（要挪的图形）和 `along`（路径）".into()))?
                        .to_string();
                    let el = next
                        .shape(&id)
                        .cloned()
                        .ok_or_else(|| err(format!("没有图形「{id}」")))?;
                    if matches!(kind_of(&el), "arrow" | "line") {
                        return Err(err(
                            "move 挪的是图形，不是线 / 箭头（线要整体挪用 update dx / dy）".into(),
                        ));
                    }
                    let along = payload
                        .get("along")
                        .ok_or_else(|| err("move 缺 `along`：线 / 箭头的 id 或坐标数组".into()))?;
                    let mut path = path_of(&next, along, "move.along").map_err(err)?;
                    if payload.get("reverse").and_then(Value::as_bool) == Some(true) {
                        path.reverse();
                    }
                    let (a, b) = match payload.get("span") {
                        None | Some(Value::Null) => (0.0, 1.0),
                        Some(v) => {
                            let arr = v.as_array().filter(|a| a.len() == 2);
                            let a = arr.and_then(|a| a[0].as_f64());
                            let b = arr.and_then(|a| a[1].as_f64());
                            match (a, b) {
                                (Some(a), Some(b)) if (0.0..b).contains(&a) && b <= 1.0 => (a, b),
                                _ => return Err(err("span 要是 [起, 止]，0 ≤ 起 < 止 ≤ 1".into())),
                            }
                        }
                    };
                    let sub = sub_path(&path, a, b);
                    let (w, h) = (num(&el, "width").abs(), num(&el, "height").abs());
                    let center = (num(&el, "x") + w / 2.0, num(&el, "y") + h / 2.0);
                    let mut full = Vec::with_capacity(sub.len() + 1);
                    let start = sub[0];
                    if ((start.0 - center.0).powi(2) + (start.1 - center.1).powi(2)).sqrt() > 1.0 {
                        full.push(center);
                    }
                    full.extend(sub.iter().copied());
                    let end = *full.last().unwrap_or(&center);
                    update_one(
                        &mut next,
                        &id,
                        &json!({ "x": end.0 - w / 2.0, "y": end.1 - h / 2.0 }),
                    )
                    .map_err(err)?;
                    if !report.added.contains(&id) {
                        push_unique(&mut report.updated, [id.clone()]);
                    }
                    beat.insert("target".into(), json!(id));
                    beat.insert("path".into(), round_pts(&full));
                }
                "focus" | "camera" | "pulse" | "point" | "send" => {
                    let cue = apply_cue(&next, op.as_str(), &payload).map_err(err)?;
                    beat.insert("cue".into(), cue);
                }
                other => {
                    return Err(format!(
                        "{where_} 不认识 op「{other}」（可用 edit/html/graph/style/layer/align/distribute/layout/place/fit_text/duplicate/group/focus/camera/pulse/point/send/move）"
                    ));
                }
            }
            let d = delta(&before, &next);
            let changed = d.set.len() + d.set_pending.len() + d.drop.len();
            if !d.set.is_empty() {
                beat.insert("set".into(), json!(d.set));
            }
            if !d.set_pending.is_empty() {
                beat.insert("setPending".into(), json!(d.set_pending));
            }
            if !d.drop.is_empty() {
                beat.insert("drop".into(), json!(d.drop));
            }
            let start = match &at {
                Some(At::Phrase(p)) => {
                    beat.insert("at".into(), json!(p));
                    // 词在 say 里的位置 × 朗读时长：估一个开始时刻。
                    let before_syll: f64 = say_tokens[..cursor].iter().map(|t| token_len(t)).sum();
                    let all: f64 = say_tokens
                        .iter()
                        .map(|t| token_len(t))
                        .sum::<f64>()
                        .max(1.0);
                    speech * before_syll / all
                }
                Some(At::Seconds(s)) => {
                    beat.insert("at".into(), json!(s));
                    *s
                }
                None => clock,
            };
            if let Some(dur) = duration {
                beat.insert("duration".into(), json!(dur));
            }
            if let Some(e) = enter {
                beat.insert("enter".into(), json!(e));
            }
            let len = duration.unwrap_or_else(|| default_beat_seconds(&op, changed));
            clock = start + len;
            step_end = step_end.max(clock);
            beats.push(Value::Object(beat));
        }

        let mut length = speech.max(step_end).max(hold.unwrap_or(0.0));
        length += pause.unwrap_or(0.0);
        total_seconds += length + if idx > 0 { 0.35 } else { 0.0 };
        let mut record = json!({
            "v": 2,
            "runId": run_id,
            "step": n,
            "total": steps.len(),
            "say": say,
            "beats": beats,
        });
        if let Some(p) = pause {
            record["pause"] = json!(p);
        }
        if let Some(h) = hold {
            record["duration"] = json!(h);
        }
        records.push(record);
    }
    total_seconds += 1.0;

    let final_rev = scene.rev + 1;
    next.rev = final_rev;
    let order: Vec<Value> = next
        .live()
        .chain(next.pending.iter())
        .filter_map(|e| id_of(e).map(|i| json!(i)))
        .collect();
    for r in &mut records {
        r["targetRev"] = json!(final_rev);
    }
    if let Some(first) = records.first_mut() {
        first["base"] = base;
        first["order"] = json!(order);
    }
    // 界面只回放最新一次施工：整份换掉，旧 run 不留，也不会被条数上限截掉这次的开头几步。
    next.trace = records;
    report.seconds = (total_seconds * 10.0).round() / 10.0;
    *scene = next;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(s: &mut Scene, steps: Value) -> Result<RunStepsReport, String> {
        apply_run_steps(s, &json!({ "steps": steps }))
    }

    #[test]
    fn records_base_beats_and_resolves_cues() {
        let mut s = Scene::default();
        apply_edit(
            &mut s,
            &json!({ "add": [{ "type": "rectangle", "id": "old" }] }),
        )
        .unwrap();
        let report = run(
            &mut s,
            json!([
                {
                    "say": "1. 绘制主架构",
                    "do": [
                        {
                            "op": "graph",
                            "nodes": [
                                { "id": "gw", "text": "Gateway", "color": "blue" },
                                { "id": "db", "text": "DB", "color": "teal" }
                            ],
                            "edges": [ { "id": "e1", "from": "gw", "to": "db", "text": "SQL" } ],
                            "layout": "row"
                        },
                        { "op": "focus", "ids": ["gw", "db"] }
                    ]
                },
                {
                    "say": "2. 加背景域并沉底",
                    "do": [
                        { "op": "edit", "add": [{ "type": "rectangle", "id": "zone", "x": 80, "y": 80, "width": 500, "height": 140, "color": "gray", "opacity": 35 }] },
                        { "op": "layer", "ids": ["zone"], "to": "back" }
                    ]
                },
                {
                    "say": "3. 追踪请求流向",
                    "do": [
                        { "op": "pulse", "id": "gw" },
                        { "op": "send", "from": "gw", "to": "db", "color": "orange" },
                        { "op": "point", "id": "db" }
                    ]
                }
            ]),
        )
        .unwrap();
        assert_eq!(report.step_count, 3);
        assert!(report.seconds > 1.0, "{}", report.seconds);
        assert_eq!(s.rev, 2);
        assert_eq!(s.trace.len(), 3);
        let t0 = &s.trace[0];
        assert_eq!(t0["v"], 2);
        assert_eq!(t0["targetRev"], 2);
        assert_eq!(t0["say"], "1. 绘制主架构");
        // 施工前的场景 + 施工后的顺序
        assert_eq!(t0["base"]["pending"][0]["id"], "old");
        assert!(t0["order"].as_array().unwrap().iter().any(|v| v == "e1"));
        // 第 1 拍画了 3 个骨架（两个节点 + 一条边）
        assert_eq!(t0["beats"][0]["op"], "graph");
        assert_eq!(t0["beats"][0]["setPending"].as_array().unwrap().len(), 3);
        assert_eq!(t0["beats"][1]["cue"]["kind"], "focus");
        // 第 2 步沉底：zone 在 order 里排在最前
        assert_eq!(t0["order"][0], "zone");
        // 第 3 步：send 找到 e1、颜色走语义色
        let send = &s.trace[2]["beats"][1]["cue"];
        assert_eq!(send["kind"], "send");
        assert_eq!(send["arrows"][0], "e1");
        assert_eq!(send["color"], "#f08c00");
        assert_eq!(s.trace[2]["beats"][2]["cue"]["id"], "db");
    }

    #[test]
    fn at_phrases_must_follow_the_narration() {
        let mut s = Scene::default();
        // request 在 server 之前说，排在后面就找不到：不整次拒绝，接在上一个动作后面并说一句。
        let mut s0 = Scene::default();
        let report = run(
            &mut s0,
            json!([{ "say": "A client sends a request to the server.", "do": [
                { "at": "client", "add": { "type": "rectangle", "id": "c" } },
                { "at": "server", "add": { "type": "rectangle", "id": "sv" } },
                { "at": "request", "add": { "type": "arrow", "id": "r", "from": "c", "to": "sv" } }
            ] }]),
        )
        .unwrap();
        assert_eq!(report.notes.len(), 1, "{:?}", report.notes);
        assert!(report.notes[0].contains("request"), "{:?}", report.notes);
        let beats = &s0.trace[0]["beats"];
        assert_eq!(beats[1]["at"], "server");
        assert!(
            beats[2].get("at").is_none(),
            "没找到的 at 不写进回放：{}",
            beats[2]
        );
        run(
            &mut s,
            json!([{ "say": "客户端把请求发给服务器。", "do": [
                { "at": "客户端", "add": { "type": "rectangle", "id": "c" } },
                { "at": "服务器", "duration": 0.5, "enter": "fade", "add": { "type": "rectangle", "id": "sv" } },
                { "at": 2.5, "send": { "along": [[0, 0], [100, 0]] } }
            ] }]),
        )
        .unwrap();
        let beats = &s.trace[0]["beats"];
        assert_eq!(beats[0]["at"], "客户端");
        assert_eq!(beats[1]["enter"], "fade");
        assert_eq!(beats[1]["duration"], 0.5);
        assert_eq!(beats[2]["at"], 2.5);
        assert_eq!(beats[2]["cue"]["path"][1][0], 100.0);
        let e = run(&mut s, json!([{ "do": [{ "at": "x", "pulse": "c" }] }])).unwrap_err();
        assert!(e.contains("没有 say"), "{e}");
        let e = run(
            &mut s,
            json!([{ "say": "a", "do": [{ "enter": "zoom", "pulse": "c" }] }]),
        )
        .unwrap_err();
        assert!(e.contains("enter"), "{e}");
    }

    #[test]
    fn move_travels_along_an_arrow_and_records_its_path() {
        let mut s = Scene::default();
        run(
            &mut s,
            json!([
                { "say": "两个盒子", "do": [{ "add": [
                    { "type": "rectangle", "id": "a", "x": 0, "y": 0, "width": 100, "height": 60 },
                    { "type": "rectangle", "id": "b", "x": 400, "y": 0, "width": 100, "height": 60 },
                    { "type": "arrow", "id": "road", "from": "a", "to": "b" },
                    { "type": "ellipse", "id": "dot", "on": ["a"], "width": 20, "height": 20 }
                ] }] },
                { "say": "点沿着路走过去", "do": [{ "at": "走", "move": "dot", "along": "road" }] }
            ]),
        )
        .unwrap();
        let beat = &s.trace[1]["beats"][0];
        assert_eq!(beat["op"], "move");
        assert_eq!(beat["target"], "dot");
        let path = beat["path"].as_array().unwrap();
        assert_eq!(path[0], json!([50.0, 30.0]), "从现在的中心出发");
        let dot = s.shape("dot").unwrap();
        let end = path.last().unwrap();
        assert!((num(dot, "x") + 10.0 - end[0].as_f64().unwrap()).abs() < 0.2);
        assert!(beat["setPending"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == "dot"));
    }

    #[test]
    fn camera_send_lists_and_silent_steps() {
        let mut s = Scene::default();
        run(
            &mut s,
            json!([
                { "say": "三个", "do": [{ "add": [
                    { "type": "rectangle", "id": "a" }, { "type": "rectangle", "id": "b" }, { "type": "rectangle", "id": "c" },
                    { "type": "arrow", "id": "ab", "from": "a", "to": "b" }, { "type": "arrow", "id": "bc", "from": "b", "to": "c" }
                ] }] },
                { "do": [
                    { "camera": { "fit": ["a", "b"], "padding": 80 } },
                    { "send": { "along": ["ab", "bc"], "color": "green", "reverse": true } },
                    { "pulse": ["a", "c"] },
                    { "camera": "reset" }
                ], "duration": 2, "pause": 1 }
            ]),
        )
        .unwrap();
        let st = &s.trace[1];
        assert_eq!(st["say"], Value::Null);
        assert_eq!(st["duration"], 2.0);
        assert_eq!(st["pause"], 1.0);
        assert_eq!(st["beats"][0]["cue"]["fit"], json!(["a", "b"]));
        assert_eq!(st["beats"][1]["cue"]["arrows"], json!(["ab", "bc"]));
        assert_eq!(st["beats"][1]["cue"]["reverse"], true);
        assert_eq!(st["beats"][1]["cue"]["color"], "#2f9e44");
        assert_eq!(st["beats"][2]["cue"]["ids"], json!(["a", "c"]));
        assert_eq!(st["beats"][3]["cue"]["fit"], "all");
        let e = run(&mut s, json!([{ "do": [{ "send": { "along": "a" } }] }])).unwrap_err();
        assert!(e.contains("只能沿箭头"), "{e}");
    }

    #[test]
    fn keeps_every_step_of_the_latest_run_for_replay() {
        // 一次允许 MAX_STEPS 步：界面按最新 runId 回放，开头几步不能被裁掉。
        let mut s = Scene::default();
        let run_of = |tag: &str, n: usize| {
            json!((1..=n).map(|i| json!({
                "say": format!("第 {i} 步"),
                "do": [{ "op": "edit", "add": [{ "type": "rectangle", "id": format!("{tag}{i}") }] }]
            })).collect::<Vec<_>>())
        };
        run(&mut s, run_of("a", 3)).unwrap();
        run(&mut s, run_of("b", MAX_STEPS)).unwrap();
        let latest = s.trace.last().unwrap()["runId"].clone();
        let all: Vec<&Value> = s.trace.iter().filter(|t| t["runId"] == latest).collect();
        assert_eq!(all.len(), MAX_STEPS, "最新一次施工的步骤要齐");
        assert_eq!(all[0]["say"], "第 1 步");
        assert_eq!(all[0]["step"], 1);
        assert_eq!(s.trace.len(), MAX_STEPS, "旧 run 不再留在 trace 里");
    }

    #[test]
    fn rolls_back_on_step_error() {
        let mut s = Scene::default();
        let err = run(
            &mut s,
            json!([
                { "say": "合法第一步", "do": [{ "op": "edit", "add": [{ "type": "rectangle", "id": "a" }] }] },
                { "say": "错误第二步", "do": [{ "op": "send", "from": "a", "to": "missing_node" }] }
            ]),
        )
        .unwrap_err();
        assert!(err.contains("第 2 步"), "{err}");
        assert_eq!(s.rev, 0);
        assert!(s.pending.is_empty());
        assert!(s.trace.is_empty());
    }

    #[test]
    fn tokens_and_speech_estimate() {
        assert_eq!(
            tokens("It's the Server, 2024!"),
            ["it's", "the", "server", "2024"]
        );
        assert_eq!(tokens("客户端 sends"), ["客", "户", "端", "sends"]);
        let zh = speech_seconds("客户端把请求发给服务器。");
        assert!((2.5..4.0).contains(&zh), "{zh}");
        assert_eq!(
            find_phrase(
                &tokens("the server"),
                &tokens("the client and the server"),
                1
            ),
            Some(3)
        );
    }
}
