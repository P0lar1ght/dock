//! HTML 卡片：模型写的自包含网页（看板、图表、表格、报告、界面原型、小工具），
//! 作为画布上的一个元素，和结构图混排；界面一键铺满面板当看板 / 原型看。
//!
//! 落盘按项目、按卡片，HTML 与数据不进 `scene.json`：
//!
//! ```text
//! <项目目录>/cards/<卡片 id>/
//!   meta.json    { id, title, createdMs, updatedMs, dataUpdatedMs, dataRev, versions[{ n, note, createdMs, bytes }] }
//!   v1.html …    每版一份完整 HTML；回滚 = 把旧版拷成新版，历史不丢
//!   data.json    数据一份，不分版本（页面经 `dock.onData` 就地重绘）
//! ```
//!
//! 场景里的元素是 Excalidraw 的 `embeddable`（`link = dock-card://<卡片 id>`），只记
//! `customData.dockCard = { id, title, v, d }`：`v` 最新版、`d` 数据版，界面看到变了才去取。
//! 卡片 id 在项目里唯一（几页之间也不撞），默认就是元素 id。
//!
//! 卡片只经 [`apply_html`] 建和改（`canvas_html`，或 `canvas_run_steps` 的 `html` 动作）；`canvas_edit` 只挪位置、
//! 改大小和样式。场景操作是纯函数：要写的文件先记在 [`CardOps::writes`]，调用方存场景前统一落盘（[`commit`]）；
//! 整次失败就一个文件都不写。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use super::scene::{
    bump, check_num, claim_id_and_clear_tombstones, now_ms, opt_num, style_into, update_one, Scene,
};

/// 单版 HTML 上限。卡片是一页，不是一个站点。
pub const HTML_LIMIT: usize = 2 * 1024 * 1024;
/// `data.json` 上限。
pub const DATA_LIMIT: usize = 4 * 1024 * 1024;
const TITLE_LIMIT: usize = 80;
const ID_LIMIT: usize = 48;
pub const LINK_PREFIX: &str = "dock-card://";
pub const DEFAULT_W: f64 = 720.0;
pub const DEFAULT_H: f64 = 480.0;

/// 场景操作要用的卡片信息：磁盘上已有的（调用前读好），和这次要写的。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CardOps {
    /// 卡片 id → (最新版, 数据版)。
    pub known: BTreeMap<String, (u32, u64)>,
    pub writes: Vec<CardWrite>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CardWrite {
    Create {
        id: String,
        title: String,
        html: String,
        data: Option<Value>,
    },
    Version {
        id: String,
        html: String,
        note: String,
    },
    Title {
        id: String,
        title: String,
    },
    Data {
        id: String,
        data: Value,
    },
}

// ---- 落盘 ----

pub fn root(proj_dir: &Path) -> PathBuf {
    proj_dir.join("cards")
}

/// 只认 `[A-Za-z0-9_-]`，挡住 `..` 之类的路径。
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= ID_LIMIT
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn card_dir(proj_dir: &Path, id: &str) -> Result<PathBuf, String> {
    if !valid_id(id) {
        return Err(format!("卡片 id 不对：{id}"));
    }
    let dir = root(proj_dir).join(id);
    if !dir.join("meta.json").is_file() {
        return Err(format!("没有这张卡片：{id}"));
    }
    Ok(dir)
}

fn read_meta(dir: &Path) -> Result<Value, String> {
    let raw =
        std::fs::read_to_string(dir.join("meta.json")).map_err(|e| format!("读卡片失败：{e}"))?;
    serde_json::from_str::<Value>(&raw)
        .ok()
        .filter(Value::is_object)
        .ok_or_else(|| "卡片的 meta.json 坏了".to_string())
}

/// 先写临时文件再改名，读的一方不会看到半个文件。
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    std::fs::write(&tmp, bytes).map_err(|e| format!("写卡片失败：{e}"))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("写卡片失败：{e}"))
}

fn write_meta(dir: &Path, meta: &Value) -> Result<(), String> {
    let raw = serde_json::to_vec_pretty(meta).map_err(|e| e.to_string())?;
    write_atomic(&dir.join("meta.json"), &raw)
}

pub fn latest(meta: &Value) -> u32 {
    meta.get("versions")
        .and_then(Value::as_array)
        .and_then(|v| v.last())
        .and_then(|v| v.get("n"))
        .and_then(Value::as_u64)
        .unwrap_or(0) as u32
}

pub fn data_rev(meta: &Value) -> u64 {
    meta.get("dataRev").and_then(Value::as_u64).unwrap_or(0)
}

pub fn title_of(meta: &Value) -> &str {
    meta.get("title").and_then(Value::as_str).unwrap_or("")
}

pub fn check_html(html: &str) -> Result<(), String> {
    if html.trim().is_empty() {
        return Err("HTML 不能为空".into());
    }
    if html.len() > HTML_LIMIT {
        return Err(format!(
            "HTML 太大：{} KB，上限 {} KB。把数据放进 data，库用 dock:lib/ 或 CDN 引用",
            html.len() / 1024,
            HTML_LIMIT / 1024
        ));
    }
    Ok(())
}

pub fn check_data(data: &Value) -> Result<(), String> {
    let len = serde_json::to_vec(data).map(|v| v.len()).unwrap_or(0);
    if len > DATA_LIMIT {
        return Err(format!(
            "数据太大：{} KB，上限 {} KB",
            len / 1024,
            DATA_LIMIT / 1024
        ));
    }
    Ok(())
}

pub fn clean_title(title: &str) -> String {
    let title = title.trim();
    let title = if title.is_empty() {
        "未命名卡片"
    } else {
        title
    };
    title.chars().take(TITLE_LIMIT).collect()
}

fn write_data(dir: &Path, meta: &mut Value, data: &Value) -> Result<(), String> {
    check_data(data)?;
    let raw = serde_json::to_vec(data).map_err(|e| e.to_string())?;
    write_atomic(&dir.join("data.json"), &raw)?;
    meta["dataUpdatedMs"] = json!(now_ms());
    meta["dataRev"] = json!(data_rev(meta) + 1);
    Ok(())
}

fn push_version(dir: &Path, meta: &mut Value, html: &str, note: &str) -> Result<(), String> {
    check_html(html)?;
    let n = latest(meta) + 1;
    write_atomic(&dir.join(format!("v{n}.html")), html.as_bytes())?;
    let now = now_ms();
    let note = note.trim();
    let note = if note.is_empty() {
        "改了页面"
    } else {
        note
    };
    if let Some(list) = meta.get_mut("versions").and_then(Value::as_array_mut) {
        list.push(json!({ "n": n, "note": note, "createdMs": now, "bytes": html.len() }));
    }
    meta["updatedMs"] = json!(now);
    Ok(())
}

fn read_version(dir: &Path, n: u32) -> Result<String, String> {
    std::fs::read_to_string(dir.join(format!("v{n}.html"))).map_err(|_| format!("没有 v{n} 这一版"))
}

/// 磁盘上所有卡片：id → (最新版, 数据版)。坏掉的目录跳过。
pub fn known(proj_dir: &Path) -> BTreeMap<String, (u32, u64)> {
    let Ok(entries) = std::fs::read_dir(root(proj_dir)) else {
        return BTreeMap::new();
    };
    entries
        .flatten()
        .filter_map(|e| {
            let id = e.file_name().to_string_lossy().to_string();
            if !valid_id(&id) {
                return None;
            }
            let meta = read_meta(&e.path()).ok()?;
            Some((id, (latest(&meta), data_rev(&meta))))
        })
        .collect()
}

/// 把这次场景操作记下的文件写出去。按记录顺序写；中途失败就报错（场景不存）。
pub fn commit(proj_dir: &Path, writes: &[CardWrite]) -> Result<(), String> {
    for w in writes {
        match w {
            CardWrite::Create {
                id,
                title,
                html,
                data,
            } => {
                if !valid_id(id) {
                    return Err(format!("卡片 id 不对：{id}"));
                }
                let dir = root(proj_dir).join(id);
                std::fs::create_dir_all(&dir).map_err(|e| format!("建卡片目录失败：{e}"))?;
                let now = now_ms();
                let mut meta = json!({
                    "id": id, "title": clean_title(title), "createdMs": now, "updatedMs": now,
                    "dataUpdatedMs": 0, "dataRev": 0, "versions": [],
                });
                if let Some(data) = data.as_ref().filter(|d| !d.is_null()) {
                    write_data(&dir, &mut meta, data)?;
                }
                push_version(&dir, &mut meta, html, "初版")?;
                write_meta(&dir, &meta)?;
            }
            CardWrite::Version { id, html, note } => {
                let dir = card_dir(proj_dir, id)?;
                let mut meta = read_meta(&dir)?;
                push_version(&dir, &mut meta, html, note)?;
                write_meta(&dir, &meta)?;
            }
            CardWrite::Title { id, title } => {
                let dir = card_dir(proj_dir, id)?;
                let mut meta = read_meta(&dir)?;
                meta["title"] = json!(clean_title(title));
                meta["updatedMs"] = json!(now_ms());
                write_meta(&dir, &meta)?;
            }
            CardWrite::Data { id, data } => {
                let dir = card_dir(proj_dir, id)?;
                let mut meta = read_meta(&dir)?;
                write_data(&dir, &mut meta, data)?;
                write_meta(&dir, &meta)?;
            }
        }
    }
    Ok(())
}

/// 读出来的一版。
pub struct Loaded {
    pub meta: Value,
    pub version: u32,
    pub html: String,
    /// `data.json`；没有就是 `Value::Null`。
    pub data: Value,
}

/// 读一版（默认最新）连同数据。
pub fn read(proj_dir: &Path, id: &str, version: Option<u32>) -> Result<Loaded, String> {
    let dir = card_dir(proj_dir, id)?;
    let meta = read_meta(&dir)?;
    let n = version.unwrap_or_else(|| latest(&meta));
    let html = read_version(&dir, n)?;
    let data = std::fs::read_to_string(dir.join("data.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(Value::Null);
    Ok(Loaded {
        meta,
        version: n,
        html,
        data,
    })
}

/// 最新版里把 `old` 换成 `new`（`old` 要恰好出现一次）。
pub fn patched(proj_dir: &Path, id: &str, old: &str, new: &str) -> Result<String, String> {
    if old.is_empty() {
        return Err("old_string 不能为空".into());
    }
    let cur = read(proj_dir, id, None)?;
    match cur.html.matches(old).count() {
        0 => Err(format!(
            "v{} 里没找到 old_string：先 canvas_read {{ card }} 看现在的 HTML",
            cur.version
        )),
        1 => Ok(cur.html.replacen(old, new, 1)),
        n => Err(format!(
            "old_string 在 v{} 里出现了 {n} 次，要恰好一次；带上更多上下文",
            cur.version
        )),
    }
}

/// 用户在页面里改的数据（`dock.setData`）。不出新版。
pub fn save_data(proj_dir: &Path, id: &str, data: &Value) -> Result<Value, String> {
    let dir = card_dir(proj_dir, id)?;
    let mut meta = read_meta(&dir)?;
    write_data(&dir, &mut meta, data)?;
    write_meta(&dir, &meta)?;
    Ok(meta)
}

/// 回滚：把 `to` 那一版拷成新的最新版，历史不丢。
pub fn rollback(proj_dir: &Path, id: &str, to: u32) -> Result<Value, String> {
    let dir = card_dir(proj_dir, id)?;
    let mut meta = read_meta(&dir)?;
    if to == latest(&meta) {
        return Err(format!("v{to} 已经是最新版"));
    }
    let html = read_version(&dir, to)?;
    push_version(&dir, &mut meta, &html, &format!("回滚到 v{to}"))?;
    write_meta(&dir, &meta)?;
    Ok(meta)
}

/// 给模型看的一行：`「标题」最新 v3，版本：v1 初版；v2 …`。
pub fn header(meta: &Value) -> String {
    let versions: Vec<String> = meta
        .get("versions")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .map(|v| {
                    format!(
                        "v{} {}",
                        v.get("n").and_then(Value::as_u64).unwrap_or(0),
                        v.get("note").and_then(Value::as_str).unwrap_or("")
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    format!(
        "「{}」最新 v{}，版本：{}",
        title_of(meta),
        latest(meta),
        versions.join("；")
    )
}

// ---- 场景里的卡片元素 ----

pub fn card_meta(e: &Value) -> Option<&Value> {
    e.pointer("/customData/dockCard")
}

pub fn card_id_of(e: &Value) -> Option<&str> {
    card_meta(e)
        .and_then(|c| c.get("id"))
        .and_then(Value::as_str)
}

/// 给模型看的文字：`销售看板 v3`。
pub fn display_text(e: &Value) -> Option<String> {
    let c = card_meta(e)?;
    let title = c.get("title").and_then(Value::as_str).unwrap_or("");
    let v = c.get("v").and_then(Value::as_u64).unwrap_or(0);
    Some(format!("{title} v{v}"))
}

/// 元素 id → 项目里没人用的卡片 id（默认就是元素 id）。
fn fresh_card_id(scene: &Scene, element_id: &str) -> String {
    let mut base: String = element_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(ID_LIMIT - 4)
        .collect();
    if base.is_empty() {
        base = "card".into();
    }
    let taken = |id: &str| {
        scene.cards.known.contains_key(id)
            || scene
                .cards
                .writes
                .iter()
                .any(|w| matches!(w, CardWrite::Create { id: c, .. } if c == id))
    };
    if !taken(&base) {
        return base;
    }
    (2..)
        .map(|n| format!("{base}-{n}"))
        .find(|id| !taken(id))
        .expect("unbounded")
}

/// 新建卡片：元素进骨架，文件记进待写。字段同 `canvas_html`（`title`、`html`、`data?`、`x/y/width/height` 或 `on`）。
fn add_card(scene: &mut Scene, shape: &Value) -> Result<String, String> {
    let where_ = "canvas_html".to_string();
    let index = 0;
    for key in ["x", "y", "width", "height"] {
        check_num(shape, key, &where_)?;
    }
    let html = shape
        .get("html")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| {
            "新建卡片要给 html（一页完整的 <!doctype html> … </html>）和 title".to_string()
        })?;
    check_html(html)?;
    let data = shape.get("data").filter(|d| !d.is_null()).cloned();
    if let Some(d) = &data {
        check_data(d)?;
    }
    let title = clean_title(
        shape
            .get("title")
            .or_else(|| shape.get("text"))
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    let (id, min_version) = claim_id_and_clear_tombstones(scene, shape, &where_, index)?;
    let w = opt_num(shape, "width").unwrap_or(DEFAULT_W).max(80.0);
    let h = opt_num(shape, "height").unwrap_or(DEFAULT_H).max(60.0);
    let (x, y) = super::charts::position(scene, shape, w, h)?;
    let card = fresh_card_id(scene, &id);
    let mut s = Map::new();
    s.insert("type".into(), json!("embeddable"));
    s.insert("id".into(), json!(id));
    s.insert("x".into(), json!(x));
    s.insert("y".into(), json!(y));
    s.insert("width".into(), json!(w));
    s.insert("height".into(), json!(h));
    s.insert("link".into(), json!(format!("{LINK_PREFIX}{card}")));
    s.insert("strokeColor".into(), json!("#ced4da"));
    s.insert("backgroundColor".into(), json!("transparent"));
    s.insert("strokeWidth".into(), json!(1));
    s.insert("roughness".into(), json!(0));
    s.insert("roundness".into(), json!({ "type": 3 }));
    style_into(&mut s, shape)?;
    let mut custom = Map::new();
    custom.insert(
        "dockCard".into(),
        json!({ "id": card, "title": title, "v": 1, "d": u64::from(data.is_some()) }),
    );
    if let Some(v) = min_version {
        custom.insert("dockMinVersion".into(), json!(v));
    }
    s.insert("customData".into(), Value::Object(custom));
    scene.pending.push(Value::Object(s));
    scene.cards.writes.push(CardWrite::Create {
        id: card,
        title,
        html: html.to_string(),
        data,
    });
    Ok(id)
}

/// 这次 `canvas_html` 做了什么。
#[derive(Debug, PartialEq)]
pub struct HtmlOutcome {
    pub element: String,
    pub created: bool,
    /// 出了新版（新建、整页重写）。
    pub new_version: bool,
    pub data_changed: bool,
}

/// `canvas_html` / 分步讲解的 `html` 动作：有这个 id 的卡片就改（`html` 整页重写出新版、`data`、`title`、`note`，
/// 位置尺寸顺带），没有就新建。`old_string` → `new_string` 由调用方先换成整页 `html`（要读盘）。
pub fn apply_html(scene: &mut Scene, args: &Value) -> Result<HtmlOutcome, String> {
    let id = args
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(id) = id.filter(|i| scene.shape(i).is_some()) {
        if scene.shape(id).and_then(card_meta).is_none() {
            return Err(format!("「{id}」不是 HTML 卡片：换一个 id 新建卡片"));
        }
        update_card(scene, id, args)?;
        let mut geo = Map::new();
        for key in ["x", "y", "width", "height", "dx", "dy", "opacity"] {
            if let Some(v) = args.get(key) {
                geo.insert(key.into(), v.clone());
            }
        }
        if !geo.is_empty() {
            update_one(scene, id, &Value::Object(geo))?;
        }
        return Ok(HtmlOutcome {
            element: id.to_string(),
            created: false,
            new_version: args.get("html").is_some_and(|h| !h.is_null()),
            data_changed: args.get("data").is_some(),
        });
    }
    let element = add_card(scene, args)?;
    Ok(HtmlOutcome {
        element,
        created: true,
        new_version: true,
        data_changed: args.get("data").is_some_and(|d| !d.is_null()),
    })
}

/// 卡片的内容字段：`html`（整页重写，出新版）、`data`、`title`、`note`。位置尺寸交给通用的更新。
fn update_card(scene: &mut Scene, id: &str, patch: &Value) -> Result<(), String> {
    let html = patch.get("html").and_then(Value::as_str);
    let data = patch.get("data");
    let title = patch.get("title").and_then(Value::as_str);
    if html.is_none() && data.is_none() && title.is_none() {
        return Ok(());
    }
    let (pending, i) = match (scene.pending_index(id), scene.index_of(id)) {
        (Some(i), _) => (true, i),
        (None, Some(i)) if !super::scene::is_deleted(&scene.elements[i]) => (false, i),
        _ => return Err(format!("没有图形「{id}」：先用 canvas_read 看现有的 id")),
    };
    let el = if pending {
        &scene.pending[i]
    } else {
        &scene.elements[i]
    };
    let card = card_id_of(el)
        .map(str::to_string)
        .ok_or_else(|| format!("「{id}」不是 HTML 卡片：html / data / title 只能改卡片"))?;
    let mut info = card_meta(el).cloned().unwrap_or_else(|| json!({}));
    // 这张卡片在磁盘上的版本（同一次里先建后改也算）。
    let created_now = scene
        .cards
        .writes
        .iter()
        .any(|w| matches!(w, CardWrite::Create { id: c, .. } if *c == card));
    if !created_now && !scene.cards.known.contains_key(&card) {
        return Err(format!("卡片「{id}」的文件不见了（{card}）：删掉重建"));
    }
    if let Some(html) = html {
        check_html(html).map_err(|e| format!("「{id}」：{e}"))?;
        let note = patch.get("note").and_then(Value::as_str).unwrap_or("");
        scene.cards.writes.push(CardWrite::Version {
            id: card.clone(),
            html: html.to_string(),
            note: note.to_string(),
        });
        info["v"] = json!(info.get("v").and_then(Value::as_u64).unwrap_or(0) + 1);
    }
    if let Some(data) = data {
        check_data(data).map_err(|e| format!("「{id}」：{e}"))?;
        scene.cards.writes.push(CardWrite::Data {
            id: card.clone(),
            data: data.clone(),
        });
        info["d"] = json!(info.get("d").and_then(Value::as_u64).unwrap_or(0) + 1);
    }
    if let Some(title) = title {
        let title = clean_title(title);
        scene.cards.writes.push(CardWrite::Title {
            id: card.clone(),
            title: title.clone(),
        });
        info["title"] = json!(title);
    }
    let el = if pending {
        &mut scene.pending[i]
    } else {
        &mut scene.elements[i]
    };
    if !el.get("customData").is_some_and(Value::is_object) {
        el["customData"] = json!({});
    }
    el["customData"]["dockCard"] = info;
    if !pending {
        bump(el);
    }
    Ok(())
}

/// 场景里元素 id → 卡片 id。
pub fn card_of_element(scene: &Scene, id: &str) -> Result<String, String> {
    let el = scene
        .shape(id)
        .ok_or_else(|| format!("没有图形「{id}」：先用 canvas_read 看现有的 id"))?;
    card_id_of(el)
        .map(str::to_string)
        .ok_or_else(|| format!("「{id}」不是 HTML 卡片"))
}

/// 磁盘上的版本变了（回滚、页面存数据之外的写）：把指着这张卡片的元素对上。
pub fn sync_elements(scene: &mut Scene, card: &str, meta: &Value) -> Vec<String> {
    let mut touched = Vec::new();
    let v = latest(meta);
    let d = data_rev(meta);
    let title = title_of(meta).to_string();
    for (pending, list) in [(true, &mut scene.pending), (false, &mut scene.elements)] {
        for el in list.iter_mut() {
            if card_id_of(el) != Some(card) || (!pending && super::scene::is_deleted(el)) {
                continue;
            }
            let info = json!({ "id": card, "title": title, "v": v, "d": d });
            if card_meta(el) == Some(&info) {
                continue;
            }
            el["customData"]["dockCard"] = info;
            if !pending {
                bump(el);
            }
            if let Some(id) = el.get("id").and_then(Value::as_str) {
                touched.push(id.to_string());
            }
        }
    }
    touched
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page() -> &'static str {
        "<!doctype html><html><head></head><body><h1 id=t>A</h1></body></html>"
    }

    #[test]
    fn add_records_writes_and_commit_versions_files() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Scene::default();
        apply_html(
            &mut s,
            &json!({ "id": "dash", "title": "销售", "html": page(), "data": { "n": 1 } }),
        )
        .unwrap();
        let el = s.pending.iter().find(|e| e["id"] == "dash").unwrap();
        assert_eq!(el["type"], "embeddable");
        assert_eq!(el["link"], "dock-card://dash");
        assert_eq!(el["customData"]["dockCard"]["v"], 1);
        assert_eq!(el["customData"]["dockCard"]["d"], 1);
        // HTML 不进场景。
        assert!(!s.to_json().to_string().contains("<h1"));
        commit(dir.path(), &s.cards.writes).unwrap();
        let got = read(dir.path(), "dash", None).unwrap();
        assert_eq!(got.version, 1);
        assert_eq!(got.data, json!({ "n": 1 }));
        assert_eq!(title_of(&got.meta), "销售");

        // 改 HTML 出 v2，只换数据不出新版。
        let mut s2 = s.clone();
        s2.cards = CardOps {
            known: known(dir.path()),
            writes: Vec::new(),
        };
        let out = apply_html(
            &mut s2,
            &json!({ "id": "dash", "html": page().replace('A', "B"), "note": "换标题", "data": { "n": 2 } }),
        )
        .unwrap();
        assert!(!out.created && out.new_version && out.data_changed);
        let el = s2.pending.iter().find(|e| e["id"] == "dash").unwrap();
        assert_eq!(el["customData"]["dockCard"]["v"], 2);
        assert_eq!(el["customData"]["dockCard"]["d"], 2);
        commit(dir.path(), &s2.cards.writes).unwrap();
        let got = read(dir.path(), "dash", None).unwrap();
        assert_eq!(got.version, 2);
        assert!(got.html.contains(">B<"));
        assert_eq!(got.data, json!({ "n": 2 }));
        assert!(
            header(&got.meta).contains("v2 换标题"),
            "{}",
            header(&got.meta)
        );
        assert_eq!(read(dir.path(), "dash", Some(1)).unwrap().html, page());

        // 回滚 = 拷成新版。
        let meta = rollback(dir.path(), "dash", 1).unwrap();
        assert_eq!(latest(&meta), 3);
        let touched = sync_elements(&mut s2, "dash", &meta);
        assert_eq!(touched, vec!["dash".to_string()]);
        assert_eq!(read(dir.path(), "dash", None).unwrap().html, page());
    }

    #[test]
    fn patch_needs_exactly_one_match() {
        let dir = tempfile::tempdir().unwrap();
        commit(
            dir.path(),
            &[CardWrite::Create {
                id: "c".into(),
                title: "t".into(),
                html: "<p>x</p><p>x</p><b>y</b>".into(),
                data: None,
            }],
        )
        .unwrap();
        assert!(patched(dir.path(), "c", "<p>x</p>", "z")
            .unwrap_err()
            .contains("2 次"));
        assert!(patched(dir.path(), "c", "nope", "z")
            .unwrap_err()
            .contains("没找到"));
        assert_eq!(
            patched(dir.path(), "c", "<b>y</b>", "<i>y</i>").unwrap(),
            "<p>x</p><p>x</p><i>y</i>"
        );
    }

    #[test]
    fn card_ids_are_unique_per_project_and_safe() {
        let mut s = Scene::default();
        s.cards.known.insert("dash".into(), (3, 0));
        apply_html(&mut s, &json!({ "id": "dash", "html": page() })).unwrap();
        apply_html(&mut s, &json!({ "id": "../evil", "html": page() })).unwrap();
        let cards: Vec<&str> = s.pending.iter().filter_map(card_id_of).collect();
        assert_eq!(cards, vec!["dash-2", "evil"]);
        assert!(!valid_id("../x") && !valid_id("") && valid_id("a-b_1"));
        let dir = tempfile::tempdir().unwrap();
        assert!(read(dir.path(), "../x", None).is_err());
    }

    #[test]
    fn content_fields_only_through_canvas_html() {
        use crate::canvas::scene::apply_edit;
        let mut s = Scene::default();
        apply_edit(
            &mut s,
            &json!({ "add": [{ "type": "rectangle", "id": "r" }] }),
        )
        .unwrap();
        let err = apply_html(&mut s, &json!({ "id": "r", "html": page() })).unwrap_err();
        assert!(err.contains("不是 HTML 卡片"), "{err}");
        let err = apply_html(&mut s, &json!({ "id": "c" })).unwrap_err();
        assert!(err.contains("要给 html"), "{err}");
        // canvas_edit 不建卡片、不改卡片内容，只挪位置 / 改大小。
        let err = apply_edit(
            &mut s,
            &json!({ "add": [{ "type": "html", "id": "c", "html": page() }] }),
        )
        .unwrap_err();
        assert!(err.contains("canvas_html"), "{err}");
        apply_html(&mut s, &json!({ "id": "c", "title": "t", "html": page() })).unwrap();
        let err = apply_edit(
            &mut s,
            &json!({ "update": [{ "id": "c", "data": { "n": 1 } }] }),
        )
        .unwrap_err();
        assert!(err.contains("canvas_html"), "{err}");
        apply_edit(
            &mut s,
            &json!({ "update": [{ "id": "c", "x": 500, "width": 900 }] }),
        )
        .unwrap();
        let el = s.shape("c").unwrap();
        assert_eq!(el["x"], 500.0);
        assert_eq!(el["width"], 900.0);
    }
}
