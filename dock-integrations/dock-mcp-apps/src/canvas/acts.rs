//! 分步讲解里的「一场戏」和表演动作：换场、场内坐标、走位、说话的气泡、特效、递东西。
//!
//! 每一场是画板上 1600×900 的一格（[`Stage`]，三格一行，像连环画）。场里写的坐标都从这一格的左上角算，
//! 这里换成画板坐标再交给别的动作：模型永远只面对同一块 1600×900。

use std::collections::HashMap;

use serde_json::{json, Map, Value};

use super::charts;
use super::figures::{
    self, add_backdrop, backdrop_id, floor_of, next_panel, parse_pos, pick, stage_on_board,
    stand_of, List, Stage, PAPER, STAGE_H, STAGE_W,
};
use super::scene::{
    bool_arg, delete_one, id_of, is_stamp_part, num, opt_num, update_one, value_kind_hint, Scene,
};

/// 怎么登场。
pub const ENTERS: &[&str] = &["draw", "fade", "none", "pop", "drop", "grow", "fly", "walk"];
/// 怎么退场。
pub const EXITS: &[&str] = &["erase", "fade", "pop", "poof", "fly", "walk"];
const TRANSITIONS: &[&str] = &["page", "pan", "wipe", "iris", "fade", "cut"];
const HOWS: &[&str] = &["walk", "run", "jump", "fly", "slide", "sneak"];

fn str_of<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// 一个字段只能是这几个词之一。
pub fn one_of(raw: &str, list: &[&str], name: &str) -> Result<String, String> {
    let s = raw.trim().to_lowercase();
    if list.contains(&s.as_str()) {
        Ok(s)
    } else {
        Err(format!("{name} 只能是 {}，不是「{raw}」", list.join(" / ")))
    }
}

// ---- 换场 ----

pub struct Opened {
    pub stage: Stage,
    pub transition: Option<String>,
    /// 刚在画板上铺好的新的一场。
    pub fresh: bool,
}

fn paper(raw: &str) -> bool {
    matches!(
        raw.trim().to_lowercase().as_str(),
        "none" | "blank" | "white" | "plain" | "empty" | "paper" | "白纸" | "空白"
    )
}

fn backdrop_of(raw: &str) -> Result<String, String> {
    if paper(raw) {
        Ok(PAPER.into())
    } else {
        pick(List::Backdrops, raw)
    }
}

/// `scene: "office"` 或 `scene: { id, title, backdrop, transition }`：回到演过的那一场，或铺一场新的。
/// `used`：这次讲解里开过的场（按模型的叫法记）。
pub fn open_scene(
    scene: &mut Scene,
    raw: &Value,
    used: &mut HashMap<String, Stage>,
) -> Result<Opened, String> {
    let (id, title, backdrop, transition) = match raw {
        Value::String(s) => {
            let s = s.trim();
            if let Some(stage) = used.get(s) {
                return Ok(Opened {
                    stage: stage.clone(),
                    transition: None,
                    fresh: false,
                });
            }
            match backdrop_of(s) {
                Ok(b) => (None, None, Some(b), None),
                Err(_) if stage_on_board(scene, s).is_some() => (Some(s.into()), None, None, None),
                // 像是把布景名写错了：说出来；不像的当成给这一场起的名字。
                Err(e) if s.is_ascii() && !e.contains("可用") => return Err(e),
                Err(_) => (Some(s.to_string()), None, None, None),
            }
        }
        Value::Object(_) => {
            let b = str_of(raw, "backdrop").map(backdrop_of).transpose()?;
            let t = str_of(raw, "transition")
                .map(|t| one_of(t, TRANSITIONS, "scene.transition"))
                .transpose()?;
            (
                str_of(raw, "id").map(str::to_string),
                str_of(raw, "title").map(str::to_string),
                b,
                t,
            )
        }
        other => {
            return Err(format!(
                "scene 要是布景名，或 {{ id, title, backdrop, transition }}（收到的是{}）",
                value_kind_hint(other)
            ))
        }
    };
    let key = id
        .clone()
        .or_else(|| title.clone())
        .or_else(|| backdrop.clone())
        .unwrap_or_else(|| format!("scene-{}", used.len() + 1));
    let old = used
        .get(&key)
        .cloned()
        .or_else(|| id.as_deref().and_then(|i| stage_on_board(scene, i)));
    if let Some(mut stage) = old {
        if let Some(b) = backdrop.filter(|b| *b != stage.backdrop) {
            // 同一场换了布景（白天 → 晚上）。
            stage.floor = floor_of(&b);
            stage.backdrop = b;
            repaint(scene, &stage);
        }
        used.insert(key, stage.clone());
        return Ok(Opened {
            stage,
            transition,
            fresh: false,
        });
    }
    let backdrop = backdrop.unwrap_or_else(|| PAPER.into());
    let mut own = key.clone();
    let mut n = 2;
    // 上一遍讲完收走的那一场不占名字：重讲还叫原来的。
    while scene.shape(&backdrop_id(&own)).is_some() {
        own = format!("{key}-{n}");
        n += 1;
    }
    let (x, y) = next_panel(scene);
    let stage = Stage {
        id: own,
        title,
        floor: floor_of(&backdrop),
        backdrop,
        x,
        y,
    };
    add_backdrop(scene, &stage);
    used.insert(key, stage.clone());
    Ok(Opened {
        stage,
        transition,
        fresh: true,
    })
}

fn repaint(scene: &mut Scene, stage: &Stage) {
    let id = backdrop_id(&stage.id);
    if let Some(i) = scene.pending_index(&id) {
        scene.pending[i]["customData"]["dockBackdrop"] = json!(stage.backdrop);
    } else if let Some(i) = scene.index_of(&id) {
        scene.elements[i]["customData"]["dockBackdrop"] = json!(stage.backdrop);
        super::scene::bump(&mut scene.elements[i]);
    }
}

/// 记进回放记录里的那份。
pub fn scene_ref(o: &Opened) -> Value {
    let s = &o.stage;
    let mut v = json!({
        "id": s.id, "backdrop": s.backdrop, "x": s.x, "y": s.y, "width": STAGE_W, "height": STAGE_H,
    });
    if let Some(t) = &s.title {
        v["title"] = json!(t);
    }
    if let Some(t) = &o.transition {
        v["transition"] = json!(t);
    }
    v
}

// ---- 场内坐标 → 画板坐标 ----

fn is_pair(v: &Value) -> bool {
    v.as_array()
        .is_some_and(|a| a.len() == 2 && a.iter().all(Value::is_number))
}

fn shift_pair(v: &mut Value, o: (f64, f64)) {
    if is_pair(v) {
        let (x, y) = (v[0].as_f64().unwrap_or(0.0), v[1].as_f64().unwrap_or(0.0));
        *v = json!([x + o.0, y + o.1]);
    }
}

/// 把这个动作里写的坐标都加上这一场的左上角。`dx` / `dy`、宽高、比例不动。
pub fn shift_payload(v: &mut Value, o: (f64, f64)) {
    if o == (0.0, 0.0) {
        return;
    }
    let Some(m) = v.as_object_mut() else {
        return;
    };
    let placed = ["x", "y"]
        .iter()
        .any(|k| m.get(*k).is_some_and(|v| !v.is_null()));
    for (k, d) in [("x", o.0), ("y", o.1)] {
        let n = m.get(k).and_then(super::scene::num_arg);
        if let Some(n) = n {
            m.insert(k.into(), json!(n + d));
        }
    }
    for (k, v) in m.iter_mut() {
        match k.as_str() {
            // 给了 x / y 的线：points 是相对它的偏移。
            "points" if placed => {}
            "points" | "via" | "along" => {
                if let Some(list) = v.as_array_mut() {
                    for p in list {
                        shift_pair(p, o);
                    }
                }
            }
            "from" | "to" | "on" | "point" | "center" if is_pair(v) => shift_pair(v, o),
            "camera" | "send" | "point" | "fx" | "move" | "to" | "args" => shift_payload(v, o),
            "add" | "update" => {
                if let Some(list) = v.as_array_mut() {
                    for p in list {
                        // 误包的一层 { "item": {…} } 也算。
                        if let Some(inner) = p.get_mut("item").filter(|i| i.is_object()) {
                            shift_payload(inner, o);
                        } else {
                            shift_payload(p, o);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// 场里的画面大：没说字号、尺寸、线宽的，给适合这块画面的默认值。
pub fn stage_defaults(v: &mut Value) {
    let Some(list) = v.get_mut("add").and_then(Value::as_array_mut) else {
        return;
    };
    for s in list {
        let kind = s
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let mut put = |k: &str, v: Value| {
            if s.get(k).is_none_or(Value::is_null) {
                s[k] = v;
            }
        };
        match kind.as_str() {
            "text" => put("fontSize", json!(42)),
            "math" => put("fontSize", json!(52)),
            "rectangle" | "ellipse" | "diamond" => {
                put("fontSize", json!(30));
                put("width", json!(280));
                put("height", json!(120));
                put("strokeWidth", json!(3));
            }
            "arrow" | "line" => {
                put("fontSize", json!(28));
                put("strokeWidth", json!(3));
            }
            _ => {}
        }
    }
}

/// 场里的流程图：排完挪到画面中间。
pub fn center_in_stage(scene: &mut Scene, ids: &[String]) {
    let Some(stage) = scene.stage.clone() else {
        return;
    };
    let mut b: Option<(f64, f64, f64, f64)> = None;
    let mine = |e: &Value| {
        let id = id_of(e).unwrap_or("");
        ids.iter().any(|i| i == id)
            || e.pointer("/customData/dockStampPart")
                .and_then(Value::as_str)
                .is_some_and(|p| ids.iter().any(|i| i == p))
    };
    for e in scene.pending.iter().filter(|e| mine(e)) {
        let (x, y) = (num(e, "x"), num(e, "y"));
        let (w, h) = (num(e, "width").abs(), num(e, "height").abs());
        if !matches!(super::scene::kind_of(e), "arrow" | "line") {
            let n = b.unwrap_or((x, y, x + w, y + h));
            b = Some((n.0.min(x), n.1.min(y), n.2.max(x + w), n.3.max(y + h)));
        }
    }
    let Some((x0, y0, x1, y1)) = b else {
        return;
    };
    let dx = stage.x + STAGE_W / 2.0 - (x0 + x1) / 2.0;
    let dy = stage.y + 420.0 - (y0 + y1) / 2.0;
    for i in 0..scene.pending.len() {
        if mine(&scene.pending[i]) {
            let e = &mut scene.pending[i];
            e["x"] = json!(num(e, "x") + dx);
            e["y"] = json!(num(e, "y") + dy);
        }
    }
}

/// 场里的 `clear`：只清这一场（布景留着）。回删掉的 id。
pub fn clear_stage(scene: &mut Scene) -> Result<Vec<String>, String> {
    let Some(stage) = scene.stage.clone() else {
        return Ok(Vec::new());
    };
    let ids: Vec<String> = scene
        .live()
        .chain(scene.pending.iter())
        .filter(|e| {
            figures::backdrop_meta(e).is_none()
                && !is_stamp_part(e)
                && e.get("containerId").and_then(Value::as_str).is_none()
                && stage.contains(
                    num(e, "x") + num(e, "width").abs() / 2.0,
                    num(e, "y") + num(e, "height").abs() / 2.0,
                )
        })
        .filter_map(|e| id_of(e).map(str::to_string))
        .collect();
    let mut gone = Vec::new();
    for id in ids {
        // 画在别人身上的记号可能已经跟着一起删了。
        if scene.shape(&id).is_some() {
            delete_one(scene, &id)?;
            gone.push(id);
        }
    }
    Ok(gone)
}

// ---- 谁在说、主持怎么站 ----

/// `who`：板上某个人的 id；写成角色名、而这个角色只有一个，也认。
/// 指的人在别的场景里：这一场正好有一个同样角色的，就是他（换场后重新登场的同一个人）。
pub fn speaker(scene: &Scene, raw: &Value) -> Result<Option<String>, String> {
    let Some(name) = raw.as_str().map(str::trim) else {
        return Err(format!(
            "who 要是画板上某个人的 id（收到的是{}）",
            value_kind_hint(raw)
        ));
    };
    if name.is_empty() || matches!(name, "host" | "narrator" | "旁白") {
        return Ok(None);
    }
    let role_of = |e: &Value| {
        figures::actor_meta(e)
            .and_then(|m| m.get("role"))
            .or_else(|| figures::prop_meta(e).and_then(|m| m.get("kind")))
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    let here = |e: &&Value| {
        scene
            .stage
            .as_ref()
            .is_none_or(|s| s.contains(num(e, "x") + num(e, "width") / 2.0, num(e, "y") + 1.0))
    };
    let people: Vec<&Value> = scene
        .live()
        .chain(scene.pending.iter())
        .filter(|e| figures::is_figure(e))
        .filter(here)
        .collect();
    let named = scene.shape(name).filter(|e| figures::is_figure(e));
    if named.is_some_and(|e| here(&e)) {
        return Ok(Some(name.to_string()));
    }
    let role = named.and_then(role_of).unwrap_or_else(|| name.to_string());
    let same: Vec<&str> = people
        .iter()
        .filter(|e| role_of(e).as_deref() == Some(&role))
        .filter_map(|e| id_of(e))
        .collect();
    if let [one] = same.as_slice() {
        return Ok(Some(one.to_string()));
    }
    if named.is_some() {
        return Ok(Some(name.to_string()));
    }
    let ids: Vec<&str> = people.iter().filter_map(|e| id_of(e)).collect();
    Err(format!(
        "who「{name}」不在画板上（现在有 {}）；主持自己说就不写 who",
        if ids.is_empty() {
            "0 个人".into()
        } else {
            ids.join(" / ")
        }
    ))
}

/// `host`：`false` = 主持这一步不出场；`"think"` / `{ pose, mood }` = 主持怎么站。
pub fn host_field(raw: &Value) -> Result<Option<Value>, String> {
    match raw {
        Value::Null | Value::Bool(true) => Ok(None),
        Value::Bool(false) => Ok(Some(json!(false))),
        Value::String(s) if matches!(s.trim(), "off" | "none" | "hide" | "false") => {
            Ok(Some(json!(false)))
        }
        Value::String(s) => match pick(List::Poses, s) {
            Ok(p) => Ok(Some(json!({ "pose": p }))),
            Err(e) => match pick(List::Moods, s) {
                Ok(m) => Ok(Some(json!({ "mood": m }))),
                Err(_) => Err(format!("host：{e}")),
            },
        },
        Value::Object(_) => {
            let mut out = Map::new();
            if let Some(p) = str_of(raw, "pose") {
                out.insert("pose".into(), json!(pick(List::Poses, p)?));
            }
            if let Some(m) = str_of(raw, "mood") {
                out.insert("mood".into(), json!(pick(List::Moods, m)?));
            }
            Ok((!out.is_empty()).then_some(Value::Object(out)))
        }
        other => Err(format!(
            "host 要是 false、姿势名或 {{ pose, mood }}（收到的是{}）",
            value_kind_hint(other)
        )),
    }
}

// ---- 动作 ----

fn exists(scene: &Scene, id: &str, op: &str) -> Result<(), String> {
    if scene.shape(id).is_some() {
        return Ok(());
    }
    Err(format!("{op} 引用的「{id}」不存在"))
}

fn ids_in(payload: &Value, keys: &[&str]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for k in keys {
        match payload.get(*k) {
            Some(Value::String(s)) if !s.trim().is_empty() => out.push(s.trim().to_string()),
            Some(Value::Array(a)) => {
                out.extend(a.iter().filter_map(|v| v.as_str().map(str::to_string)))
            }
            _ => {}
        }
    }
    let mut seen = Vec::new();
    out.retain(|i| {
        let new = !seen.contains(i);
        seen.push(i.clone());
        new
    });
    out
}

/// `act`：换姿势 / 情绪 / 手里的东西 / 状态。回动到的 id。
pub fn apply_act(scene: &mut Scene, payload: &Value) -> Result<Vec<String>, String> {
    let ids = ids_in(payload, &["act", "id", "ids"]);
    if ids.is_empty() {
        return Err(
            "act 要写谁：{ \"act\": \"人物 id\", \"pose\": \"cheer\", \"mood\": \"joy\" }".into(),
        );
    }
    let mut patch = payload.as_object().cloned().unwrap_or_default();
    for k in ["act", "id", "ids", "op", "at", "duration", "enter", "exit"] {
        patch.remove(k);
    }
    if patch.is_empty() {
        return Err(
            "act 没说要变成什么样：人写 pose / mood / hold / emote，物件写 state / level / mood / text"
                .into(),
        );
    }
    let patch = Value::Object(patch);
    for id in &ids {
        exists(scene, id, "act")?;
        let p = figures::to_corner(scene, id, &patch);
        update_one(scene, id, &p)?;
    }
    Ok(ids)
}

pub struct Moved {
    pub id: String,
    pub path: Vec<(f64, f64)>,
    pub how: Option<String>,
}

/// `move` + `to`：走到哪儿（位置词、坐标、某个东西旁边）。
/// 一个地方：图形（取它身子的中心）、位置词，或 `[x, y]`。
pub fn spot(scene: &Scene, v: &Value, what: &str) -> Result<(f64, f64), String> {
    if let Some(s) = v.as_str().map(str::trim) {
        if let Some(e) = scene.shape(s) {
            let (x, y, w, h) = figures::solid_box(e);
            return Ok((x + w / 2.0, y + h / 2.0));
        }
        if parse_pos(s).is_none() {
            return Err(format!(
                "{what}「{s}」不存在：写画板上的 id、位置词（left / right top …）或 [x, y]"
            ));
        }
        return figures::center_for(scene, &json!({ "pos": s }), 0.0, 0.0)?
            .ok_or_else(|| format!("{what}「{s}」不认识"));
    }
    charts::resolve_point(scene, v).map_err(|e| format!("{what}：{e}"))
}

pub fn apply_move_to(scene: &mut Scene, payload: &Value) -> Result<Moved, String> {
    let id = ids_in(payload, &["id", "move"])
        .into_iter()
        .next()
        .ok_or("move 要写挪谁：{ \"move\": \"id\", \"to\": \"right\" }")?;
    let el = scene
        .shape(&id)
        .cloned()
        .ok_or_else(|| format!("没有图形「{id}」"))?;
    if matches!(super::scene::kind_of(&el), "arrow" | "line") {
        return Err("move 挪的是图形，不是线 / 箭头（线要整体挪用 update dx / dy）".into());
    }
    let how = str_of(payload, "how")
        .map(|h| {
            one_of(
                match h {
                    "teleport" | "walking" => "walk",
                    "running" => "run",
                    "tiptoe" => "sneak",
                    h => h,
                },
                HOWS,
                "how",
            )
        })
        .transpose()?;
    // 目标写成站位的几个键。
    let mut at = Map::new();
    match payload.get("to") {
        Some(Value::String(s)) => {
            let s = s.trim();
            if scene.shape(s).is_some() {
                at.insert("beside".into(), json!(s));
            } else if parse_pos(s).is_some() {
                at.insert("pos".into(), json!(s));
            } else {
                return Err(format!(
                    "move.to「{s}」既不是位置（left / center / right top …），也不是画板上的 id"
                ));
            }
        }
        Some(v @ Value::Array(_)) => {
            let (x, y) = charts::resolve_point(scene, v).map_err(|e| format!("move.to：{e}"))?;
            at.insert("x".into(), json!(x));
            at.insert("y".into(), json!(y));
        }
        Some(Value::Object(m)) => at = m.clone(),
        None | Some(Value::Null) => {}
        Some(other) => {
            return Err(format!(
                "move.to 要是位置词、[x, y] 或某个图形的 id（收到的是{}）",
                value_kind_hint(other)
            ))
        }
    }
    for k in ["pos", "beside", "above", "below", "side", "on"] {
        if let Some(v) = payload.get(k).filter(|v| !v.is_null()) {
            at.insert(k.into(), v.clone());
        }
    }
    let (dx, dy) = (opt_num(payload, "dx"), opt_num(payload, "dy"));
    let (w, h) = (num(&el, "width").abs(), num(&el, "height").abs());
    let start = (num(&el, "x") + w / 2.0, num(&el, "y") + h / 2.0);
    let mut patch = if at.is_empty() {
        if dx.is_none() && dy.is_none() {
            return Err(
                "move 要写去哪：to（位置词 / [x, y] / 图形 id）、dx / dy，或 along（沿一条线）"
                    .into(),
            );
        }
        json!({ "x": num(&el, "x") + dx.unwrap_or(0.0), "y": num(&el, "y") + dy.unwrap_or(0.0) })
    } else {
        Value::Object(at)
    };
    if figures::is_figure(&el) {
        // 上下没说就在原来的高度走。
        if patch.get("y").is_none() && patch.get("x").is_some() {
            patch["y"] = json!(stand_of(&el).map(|s| s.1).unwrap_or(0.0));
        }
        if dx.is_none() && dy.is_none() || patch.get("pos").is_some() {
            patch = figures::to_corner(scene, &id, &patch);
        }
        update_one(scene, &id, &patch)?;
    } else {
        let corner = match (opt_num(&patch, "x"), opt_num(&patch, "y")) {
            (Some(x), Some(y)) if dx.is_some() || dy.is_some() => (x, y),
            (Some(x), Some(y)) => (x - w / 2.0, y - h / 2.0),
            _ => charts::apply_on(scene, &patch, w, h)?
                .ok_or("move.to 要写位置词、[x, y] 或某个图形的 id")?,
        };
        update_one(scene, &id, &json!({ "x": corner.0, "y": corner.1 }))?;
    }
    let now = scene.shape(&id).cloned().unwrap_or(Value::Null);
    let end = (
        num(&now, "x") + num(&now, "width").abs() / 2.0,
        num(&now, "y") + num(&now, "height").abs() / 2.0,
    );
    // 跳、飞：走一道弧线。
    let dist = ((end.0 - start.0).powi(2) + (end.1 - start.1).powi(2)).sqrt();
    let lift = match how.as_deref() {
        Some("jump") => (dist * 0.32).clamp(90.0, 320.0),
        Some("fly") => dist * 0.16,
        _ => 0.0,
    };
    let path = if lift > 0.0 {
        (0..=16)
            .map(|i| {
                let u = i as f64 / 16.0;
                (
                    start.0 + (end.0 - start.0) * u,
                    start.1 + (end.1 - start.1) * u - (u * std::f64::consts::PI).sin() * lift,
                )
            })
            .collect()
    } else {
        vec![start, end]
    };
    Ok(Moved { id, path, how })
}

/// `bubble`：冒一个气泡（说的、想的、喊的、悄悄话），里面可以画一个物件。
pub fn bubble_cue(scene: &Scene, payload: &Value) -> Result<Value, String> {
    let id = ids_in(payload, &["bubble", "id"])
        .into_iter()
        .next()
        .ok_or("bubble 要写谁：{ \"bubble\": \"人物 id\", \"text\": \"…\" }")?;
    exists(scene, &id, "bubble")?;
    let mut cue = json!({ "kind": "bubble", "id": id });
    let text = str_of(payload, "text").or_else(|| str_of(payload, "say"));
    if let Some(t) = text {
        cue["text"] = json!(t);
    }
    let pic = str_of(payload, "prop").or_else(|| str_of(payload, "as"));
    if let Some(p) = pic {
        cue["as"] = json!({ "kind": pick(List::Props, p)? });
    }
    if text.is_none() && pic.is_none() {
        return Err("bubble 里要有 text（说什么）或 prop（画个什么）".into());
    }
    let style = match str_of(payload, "style").unwrap_or(if pic.is_some() && text.is_none() {
        "thought"
    } else {
        "speech"
    }) {
        "think" | "thinking" | "thoughts" | "dream" => "thought".to_string(),
        "say" | "talk" => "speech".into(),
        "yell" | "scream" => "shout".into(),
        s => one_of(s, &["speech", "thought", "shout", "whisper"], "style")?,
    };
    cue["style"] = json!(style);
    Ok(cue)
}

/// `fx`：在某处放一个特效。
pub fn fx_cue(scene: &Scene, payload: &Value) -> Result<Value, String> {
    let name = str_of(payload, "fx")
        .or_else(|| str_of(payload, "name"))
        .ok_or("fx 要写哪种特效：{ \"fx\": \"confetti\", \"id\": \"…\" }")?;
    let mut cue = json!({ "kind": "fx", "fx": pick(List::Fx, name)? });
    let target = ["id", "on", "at_id", "target"]
        .iter()
        .find_map(|k| str_of(payload, k));
    if let Some(id) = target {
        exists(scene, id, "fx")?;
        cue["id"] = json!(id);
    } else if let (Some(x), Some(y)) = (opt_num(payload, "x"), opt_num(payload, "y")) {
        cue["x"] = json!(x);
        cue["y"] = json!(y);
    } else if let Some((x, y)) = figures::center_for(scene, payload, 0.0, 0.0)? {
        cue["x"] = json!(x);
        cue["y"] = json!(y);
    } else if let Some(s) = &scene.stage {
        cue["x"] = json!(s.x + STAGE_W / 2.0);
        cue["y"] = json!(s.y + 400.0);
        cue["r"] = json!(330);
    }
    if let Some(r) = opt_num(payload, "r").or_else(|| opt_num(payload, "radius")) {
        cue["r"] = json!(r.clamp(20.0, 900.0));
    }
    Ok(cue)
}

/// `motion`：跳一下、抖一下、转一圈（不改位置）。
pub fn motion_cue(scene: &Scene, payload: &Value) -> Result<Value, String> {
    let name = str_of(payload, "motion")
        .ok_or("motion 要写哪种动作：{ \"motion\": \"jump\", \"id\": \"…\" }")?;
    let ids = ids_in(payload, &["id", "ids"]);
    if ids.is_empty() {
        return Err("motion 缺 id（谁在动）".into());
    }
    for id in &ids {
        exists(scene, id, "motion")?;
    }
    Ok(json!({ "kind": "motion", "motion": pick(List::Motions, name)?, "ids": ids }))
}

/// `send` 递的是什么东西、抛多高。
pub fn send_extra(inner: &Value, payload: &Value, cue: &mut Value) -> Result<(), String> {
    let what = inner.get("as").or_else(|| payload.get("as"));
    let text = str_of(inner, "text").or_else(|| str_of(payload, "text"));
    let kind = match what {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some((pick(List::Props, s)?, None, None)),
        Some(o @ Value::Object(_)) => {
            let k = str_of(o, "prop")
                .or_else(|| str_of(o, "kind"))
                .ok_or("send.as 要写物件名，或 { prop, text }")?;
            Some((pick(List::Props, k)?, str_of(o, "text"), Some(o)))
        }
        Some(o) => {
            return Err(format!(
                "send.as 要是物件名（收到的是{}）",
                value_kind_hint(o)
            ))
        }
    };
    let thrown = kind.is_some();
    if let Some((k, t, spec)) = kind {
        let mut a = json!({ "kind": k });
        let given = |key: &str| spec.and_then(|o| str_of(o, key));
        // 红的光、蓝的光：同一样东西靠颜色分。
        if let Some(c) = given("color").or_else(|| str_of(inner, "color")) {
            a["color"] = json!(figures::prop_color(c)?);
        }
        if let Some(m) = given("mood") {
            a["mood"] = json!(pick(List::Moods, m)?);
        }
        if let Some(t) = t.or(text) {
            a["text"] = json!(t);
        }
        cue["as"] = a;
    }
    let arc = inner.get("arc").or_else(|| payload.get("arc"));
    let on_line = cue
        .get("arrows")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
        || cue.get("path").is_some();
    let arc = match arc {
        Some(v) => match v {
            Value::Number(n) => n.as_f64().unwrap_or(0.0).clamp(0.0, 1.5),
            v => {
                if bool_arg(v) == Some(false) {
                    0.0
                } else {
                    0.3
                }
            }
        },
        // 递东西、又没有线可走：抛过去。
        None if thrown && !on_line => 0.3,
        None => 0.0,
    };
    if arc > 0.0 {
        cue["arc"] = json!(arc);
    }
    Ok(())
}
