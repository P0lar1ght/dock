//! 内置精选开源素材库（来自 `assets/stamps.json` 与 Chrome 渲染的分类图鉴 PNG）。
//!
//! 职责：
//! 1. 解析一次打包好的 57 个精选 Excalidraw 手绘素材及其语义视觉描述；
//! 2. 为 `whiteboard_library` 工具提供关键词检索、分类过滤以及多模态图鉴 PNG 返回；
//! 3. 为 `scene.rs` 提供 `stamp` 查找与实例化所需的默认尺寸与原始元素模板。

use std::collections::BTreeSet;
use std::sync::OnceLock;

use serde_json::{json, Value};

const STAMPS_JSON: &str = include_str!("../../assets/stamps.json");
const CATALOG_SYSTEM_PNG: &[u8] = include_bytes!("../../assets/catalog_system.png");
const CATALOG_LOGOS_PNG: &[u8] = include_bytes!("../../assets/catalog_logos.png");
const CATALOG_ARCH_PNG: &[u8] = include_bytes!("../../assets/catalog_arch.png");
const CATALOG_PEOPLE_PNG: &[u8] = include_bytes!("../../assets/catalog_people.png");

#[derive(Debug, Clone)]
pub struct Stamp {
    pub id: String,
    pub title: String,
    pub category: String,
    pub visual: String,
    pub tags: Vec<String>,
    pub width: f64,
    pub height: f64,
    pub label_index: Option<usize>,
    pub elements: Vec<Value>,
}

pub struct StampCatalog {
    pub stamps: Vec<Stamp>,
}

static CATALOG: OnceLock<StampCatalog> = OnceLock::new();
static B64_SYSTEM: OnceLock<String> = OnceLock::new();
static B64_LOGOS: OnceLock<String> = OnceLock::new();
static B64_ARCH: OnceLock<String> = OnceLock::new();
static B64_PEOPLE: OnceLock<String> = OnceLock::new();

pub fn catalog() -> &'static StampCatalog {
    CATALOG.get_or_init(|| {
        let root: Value =
            serde_json::from_str(STAMPS_JSON).expect("内置 assets/stamps.json 必须是合法 JSON");
        let list = root
            .get("stamps")
            .and_then(Value::as_array)
            .expect("assets/stamps.json 必须含 stamps 数组");
        let stamps = list
            .iter()
            .filter_map(|v| {
                Some(Stamp {
                    id: v.get("id")?.as_str()?.to_string(),
                    title: v.get("title")?.as_str()?.to_string(),
                    category: v.get("category")?.as_str()?.to_string(),
                    visual: v.get("visual")?.as_str()?.to_string(),
                    tags: v
                        .get("tags")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_string)
                                .collect()
                        })
                        .unwrap_or_default(),
                    width: v.get("width")?.as_f64()?,
                    height: v.get("height")?.as_f64()?,
                    label_index: v
                        .get("labelIndex")
                        .and_then(Value::as_u64)
                        .map(|n| n as usize),
                    elements: v
                        .get("elements")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default(),
                })
            })
            .collect();
        StampCatalog { stamps }
    })
}

/// 标准 Base64 编码（避免为了 4 张静态图引入额外外部 crate）。
fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn category_png_base64(cat: &str) -> Option<&'static str> {
    match cat {
        "system" => Some(B64_SYSTEM.get_or_init(|| encode_base64(CATALOG_SYSTEM_PNG))),
        "logos" => Some(B64_LOGOS.get_or_init(|| encode_base64(CATALOG_LOGOS_PNG))),
        "arch" => Some(B64_ARCH.get_or_init(|| encode_base64(CATALOG_ARCH_PNG))),
        "people" => Some(B64_PEOPLE.get_or_init(|| encode_base64(CATALOG_PEOPLE_PNG))),
        _ => None,
    }
}

pub fn normalize_category(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "all" | "*" => Some("all"),
        "system" | "sys" | "system-design" | "infra" => Some("system"),
        "logos" | "logo" | "software-logos" => Some("logos"),
        "arch" | "architecture" | "software-architecture" => Some("arch"),
        "people" | "person" | "stick-figures" | "actor" | "actors" => Some("people"),
        _ => None,
    }
}

/// 按精确 `id`（或唯一的无前缀短名）查找素材；若短名冲突或未找到，返回候选提示。
pub fn resolve_stamp(name: &str) -> Result<&'static Stamp, String> {
    let cat = catalog();
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("stamp 不能为空，请先调用 whiteboard_library 查可用 id".into());
    }
    let needle = trimmed.to_ascii_lowercase();
    if let Some(s) = cat
        .stamps
        .iter()
        .find(|s| s.id.to_ascii_lowercase() == needle)
    {
        return Ok(s);
    }
    let short_matches: Vec<&Stamp> = cat
        .stamps
        .iter()
        .filter(|s| {
            s.id.split_once('/')
                .is_some_and(|(_, short)| short.to_ascii_lowercase() == needle)
        })
        .collect();
    if short_matches.len() == 1 {
        return Ok(short_matches[0]);
    }
    if short_matches.len() > 1 {
        let choices = short_matches
            .iter()
            .map(|s| s.id.as_str())
            .collect::<Vec<_>>()
            .join("、");
        return Err(format!(
            "stamp `{trimmed}` 有多个同名素材，请写完整 id：{choices}"
        ));
    }
    let fuzzy: Vec<&str> = cat
        .stamps
        .iter()
        .filter(|s| {
            s.id.to_ascii_lowercase().contains(&needle)
                || s.title.to_ascii_lowercase().contains(&needle)
                || s.tags
                    .iter()
                    .any(|t| t.to_ascii_lowercase().contains(&needle))
        })
        .take(6)
        .map(|s| s.id.as_str())
        .collect();
    if fuzzy.is_empty() {
        Err(format!(
            "找不到内置素材 `{trimmed}`；请调用 whiteboard_library 检索或看图鉴"
        ))
    } else {
        Err(format!(
            "找不到内置素材 `{trimmed}`，你是想用：{} ？",
            fuzzy.join("、")
        ))
    }
}

fn score_stamp(stamp: &Stamp, terms: &[String]) -> usize {
    if terms.is_empty() {
        return 1;
    }
    let id_l = stamp.id.to_ascii_lowercase();
    let short_l = id_l.split_once('/').map_or(id_l.as_str(), |(_, s)| s);
    let title_l = stamp.title.to_ascii_lowercase();
    let visual_l = stamp.visual.to_ascii_lowercase();
    let mut score = 0usize;
    for t in terms {
        if id_l == *t || short_l == *t {
            score += 120;
        } else if id_l.contains(t) {
            score += 60;
        }
        if stamp.tags.iter().any(|tag| tag.to_ascii_lowercase() == *t) {
            score += 50;
        } else if stamp
            .tags
            .iter()
            .any(|tag| tag.to_ascii_lowercase().contains(t))
        {
            score += 25;
        }
        if title_l.contains(t) {
            score += 20;
        }
        if visual_l.contains(t) {
            score += 10;
        }
    }
    score
}

/// 响应只读工具 `whiteboard_library`。
pub fn apply_library(args: &Value) -> Value {
    let cat_raw = args
        .get("category")
        .and_then(Value::as_str)
        .unwrap_or("all");
    let category = match normalize_category(cat_raw) {
        Some(c) => c,
        None => {
            return crate::stdio::tool_result(
                format!("不认识分类 `{cat_raw}`（可选：all、system、logos、arch、people）"),
                None,
                true,
            );
        }
    };
    let query = args
        .get("query")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let preview = args
        .get("preview")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let terms: Vec<String> = query
        .split(|c: char| c.is_whitespace() || c == ',' || c == '，' || c == '|')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();

    let all = &catalog().stamps;
    let mut scored: Vec<(usize, &Stamp)> = all
        .iter()
        .filter(|s| category == "all" || s.category == category)
        .filter_map(|s| {
            let sc = score_stamp(s, &terms);
            if terms.is_empty() || sc > 0 {
                Some((sc, s))
            } else {
                None
            }
        })
        .collect();
    if !terms.is_empty() {
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
    }

    let matched: Vec<&Stamp> = scored.into_iter().map(|(_, s)| s).collect();
    let mut lines = Vec::new();
    lines.push(format!(
        "内置开源素材库（共 {} 个，本次匹配 {} 个，分类={}）：",
        all.len(),
        matched.len(),
        category
    ));
    for s in &matched {
        let label_note = if s.label_index.is_some() {
            "，传 text 可替换内置标签"
        } else {
            "，传 text 在图标下方加标签"
        };
        lines.push(format!(
            "- `{}` [{}] ({:.0}×{:.0}{}) — {}：{}",
            s.id,
            s.category,
            s.width.round(),
            s.height.round(),
            label_note,
            s.title,
            s.visual
        ));
    }
    if matched.is_empty() {
        lines.push(
            "未命中关键词。可放宽 query 或传 `preview: true` 查看完整视觉图鉴（system / logos / arch / people）。"
                .into(),
        );
    } else {
        lines.push(String::new());
        lines.push(
            "用法示例：whiteboard_edit/whiteboard_run_steps 用 `{\"type\":\"stamp\",\"stamp\":\"logo/kubernetes\",\"id\":\"k8s\",\"text\":\"集群\"}`；或在 whiteboard_graph 节点里直接写 `{\"id\":\"db\",\"stamp\":\"sys/relational-db\",\"text\":\"用户库\"}`。"
                .into(),
        );
    }

    let mut preview_cats: Vec<&'static str> = Vec::new();
    if preview {
        if category != "all" {
            preview_cats.push(category);
        } else if !terms.is_empty() && !matched.is_empty() {
            let mut uniq = BTreeSet::new();
            for s in &matched {
                uniq.insert(s.category.as_str());
            }
            for order in ["system", "logos", "arch", "people"] {
                if uniq.contains(order) {
                    preview_cats.push(order);
                }
            }
        } else {
            preview_cats.extend(["system", "logos", "arch", "people"]);
        }
    }

    let mut content = vec![json!({ "type": "text", "text": lines.join("\n") })];
    for c in &preview_cats {
        if let Some(b64) = category_png_base64(c) {
            content.push(json!({
                "type": "image",
                "data": b64,
                "mimeType": "image/png",
            }));
        }
    }

    let items_json: Vec<Value> = matched
        .iter()
        .map(|s| {
            json!({
                "id": s.id,
                "title": s.title,
                "category": s.category,
                "visual": s.visual,
                "tags": s.tags,
                "width": s.width,
                "height": s.height,
                "hasEmbeddedLabel": s.label_index.is_some(),
            })
        })
        .collect();

    json!({
        "content": content,
        "structuredContent": {
            "total": all.len(),
            "matched": items_json.len(),
            "category": category,
            "items": items_json,
            "previews": preview_cats,
        },
        "isError": false,
    })
}
