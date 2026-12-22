//! 画布上的「讲解元素」：内联 SVG 图片、LaTeX 公式、函数图像、饼图扇区、坐标轴，以及把它们当坐标用的引用。
//!
//! - 都先存成骨架（`pending`），界面打开时画成完整元素；公式由界面用 MathJax 排版成 SVG 图片。
//! - 坐标轴和断成几段的函数图像是「一个 id + 若干子元素」（子元素带 `customData.dockStampPart`，
//!   与图章同一套：读的时候折叠、删除 / 平移一起走）。
//! - 引用（`on`、`points`、`move.along`、`point`）：`[x, y]` 画布坐标；`["plot", x]` 曲线上横坐标为 x 的点；
//!   `["axes", x, y]` 坐标轴里的读数；`["shape"]` 图形中心。
//!
//! 函数图像、饼图扇区的几何改写自 Drawcast（MIT，Copyright (c) 2026 Jude Gao）。

use serde_json::{json, Map, Value};

use super::expr::{self, PlotBox};
use super::scene::{
    bump, check_num, claim_id_and_clear_tombstones, default_x, default_y, encode_svg_data_url,
    free_slot, id_of, is_deleted, nonce, now_ms, num, opt_num, resolve_palette, set_polyline,
    style_into, tombstone, value_kind_hint, Scene,
};

pub const PLOT_SAMPLES: usize = 96;
const MAX_SVG_BYTES: usize = 200 * 1024;

pub fn plot_meta(e: &Value) -> Option<&Value> {
    e.pointer("/customData/dockPlot")
}

pub fn axes_meta(e: &Value) -> Option<&Value> {
    e.pointer("/customData/dockAxes")
}

pub fn math_meta(e: &Value) -> Option<&Value> {
    e.pointer("/customData/dockMath")
}

pub fn slice_meta(e: &Value) -> Option<&Value> {
    e.pointer("/customData/dockSlice")
}

/// 读出来给模型看的类型名：公式、函数图像、扇区、坐标轴不显示成 image / line / stamp。
pub fn display_kind(e: &Value) -> Option<&'static str> {
    if let Some(k) = super::figures::display_kind(e) {
        Some(k)
    } else if math_meta(e).is_some() {
        Some("math")
    } else if plot_meta(e).is_some() {
        Some("plot")
    } else if slice_meta(e).is_some() {
        Some("slice")
    } else if axes_meta(e).is_some() {
        Some("axes")
    } else if super::card::card_meta(e).is_some() {
        Some("html")
    } else if e.pointer("/customData/dockSvg").is_some() {
        Some("image")
    } else {
        None
    }
}

/// 读出来给模型看的文字：公式的 TeX、函数图像的 fn。
pub fn display_text(e: &Value) -> Option<String> {
    if let Some(t) = super::card::display_text(e).or_else(|| super::figures::display_text(e)) {
        return Some(t);
    }
    if let Some(m) = math_meta(e) {
        return m.get("tex").and_then(Value::as_str).map(str::to_string);
    }
    if let Some(p) = plot_meta(e) {
        let f = p.get("fn").and_then(Value::as_str).unwrap_or_default();
        return Some(match p.get("p").and_then(Value::as_f64) {
            Some(v) => format!("y = {f}（p = {v}）"),
            None => format!("y = {f}"),
        });
    }
    None
}

fn pair(v: Option<&Value>, name: &str, increasing: bool) -> Result<Option<(f64, f64)>, String> {
    let Some(v) = v.filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let arr = v.as_array().filter(|a| a.len() == 2).ok_or_else(|| {
        format!(
            "{name} 要是两个数字 [a, b]（收到的是{}）",
            value_kind_hint(v)
        )
    })?;
    let a = arr[0]
        .as_f64()
        .ok_or_else(|| format!("{name}[0] 要是数字"))?;
    let b = arr[1]
        .as_f64()
        .ok_or_else(|| format!("{name}[1] 要是数字"))?;
    if !a.is_finite() || !b.is_finite() || (increasing && a >= b) {
        return Err(format!("{name} 要从小到大：[{a}, {b}]"));
    }
    Ok(Some((a, b)))
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// 完整的 Excalidraw 线（子元素用：界面原样还原，不走骨架转换）。
fn raw_line(
    id: &str,
    pts: &[(f64, f64)],
    style: &Map<String, Value>,
    group: &str,
    parent: &str,
) -> Value {
    let mut s = Map::new();
    set_polyline(&mut s, pts);
    let mut e = json!({
        "type": "line", "id": id, "angle": 0,
        "strokeColor": style.get("strokeColor").cloned().unwrap_or(json!("#1e1e1e")),
        "backgroundColor": style.get("backgroundColor").cloned().unwrap_or(json!("transparent")),
        "fillStyle": style.get("fillStyle").cloned().unwrap_or(json!("solid")),
        "strokeWidth": style.get("strokeWidth").cloned().unwrap_or(json!(2)),
        "strokeStyle": style.get("strokeStyle").cloned().unwrap_or(json!("solid")),
        "roughness": style.get("roughness").cloned().unwrap_or(json!(0)),
        "opacity": style.get("opacity").cloned().unwrap_or(json!(100)),
        "roundness": style.get("roundness").cloned().unwrap_or(Value::Null),
        "groupIds": [group], "frameId": null, "seed": nonce() % 2_000_000_000, "version": 1,
        "versionNonce": nonce() % 2_000_000_000, "isDeleted": false, "boundElements": null,
        "updated": now_ms(), "link": null, "locked": false,
        "startBinding": null, "endBinding": null, "startArrowhead": null,
        "endArrowhead": style.get("endArrowhead").cloned().unwrap_or(Value::Null),
        "lastCommittedPoint": null,
        "customData": { "dockStampPart": parent },
    });
    for k in ["x", "y", "width", "height", "points"] {
        e[k] = s.get(k).cloned().unwrap_or(Value::Null);
    }
    e
}

/// 子元素里的一段文字：`(cx, top)` 是对齐点（左 / 中 / 右）和上边。
pub(super) struct TextPart<'a> {
    pub id: String,
    pub text: &'a str,
    pub cx: f64,
    pub top: f64,
    pub font: f64,
    pub stroke: &'a str,
    pub align: &'static str,
}

/// 完整的 Excalidraw 文字（子元素用）。
pub(super) fn raw_text(t: TextPart<'_>, group: &str, parent: &str) -> Value {
    let (w, h) = text_size(t.text, t.font);
    let x = match t.align {
        "right" => t.cx - w,
        "left" => t.cx,
        _ => t.cx - w / 2.0,
    };
    json!({
        "type": "text", "id": t.id, "x": round2(x), "y": round2(t.top), "width": round2(w), "height": round2(h),
        "angle": 0, "strokeColor": t.stroke, "backgroundColor": "transparent", "fillStyle": "solid",
        "strokeWidth": 1, "strokeStyle": "solid", "roughness": 0, "opacity": 100, "groupIds": [group],
        "frameId": null, "roundness": null, "seed": nonce() % 2_000_000_000, "version": 1,
        "versionNonce": nonce() % 2_000_000_000, "isDeleted": false, "boundElements": null,
        "updated": now_ms(), "link": null, "locked": false, "text": t.text, "originalText": t.text,
        "fontSize": t.font, "fontFamily": 5, "textAlign": t.align, "verticalAlign": "top",
        "containerId": null, "autoResize": true, "lineHeight": 1.25,
        "customData": { "dockStampPart": parent },
    })
}

/// 文字的估算尺寸（手写体：中文一个字宽、拉丁字母约 0.6 个）。
pub fn text_size(text: &str, font: f64) -> (f64, f64) {
    let lines: Vec<&str> = text.split('\n').collect();
    let em = lines
        .iter()
        .map(|l| {
            l.chars()
                .map(|c| if c.is_ascii() { 0.6 } else { 1.0 })
                .sum::<f64>()
        })
        .fold(0.0, f64::max);
    (
        (em * font).max(font * 0.6),
        lines.len().max(1) as f64 * font * 1.25,
    )
}

fn shape_center(e: &Value) -> (f64, f64) {
    (
        num(e, "x") + num(e, "width").abs() / 2.0,
        num(e, "y") + num(e, "height").abs() / 2.0,
    )
}

/// 一个坐标引用 → 画布坐标。
pub fn resolve_point(scene: &Scene, v: &Value) -> Result<(f64, f64), String> {
    let arr = v
        .as_array()
        .ok_or_else(|| format!("坐标要是 [x, y]、[\"曲线 id\", x]、[\"坐标轴 id\", x, y] 或 [\"图形 id\"]（收到的是{}）", value_kind_hint(v)))?;
    match arr.as_slice() {
        [a, b] if a.is_number() && b.is_number() => {
            let (x, y) = (a.as_f64().unwrap_or(0.0), b.as_f64().unwrap_or(0.0));
            if x.is_finite() && y.is_finite() {
                Ok((x, y))
            } else {
                Err("坐标要是有限的数字".into())
            }
        }
        [Value::String(id)] => {
            let e = scene
                .shape(id)
                .ok_or_else(|| format!("坐标引用的图形「{id}」不存在"))?;
            Ok(shape_center(e))
        }
        [Value::String(id), x] if x.is_number() => {
            let e = scene
                .shape(id)
                .ok_or_else(|| format!("坐标引用的曲线「{id}」不存在"))?;
            let x = x.as_f64().unwrap_or(0.0);
            plot_point(e, x).ok_or_else(|| {
                format!("曲线「{id}」在 x = {x} 处没有值（不是函数图像，或出了 domain / range）")
            })
        }
        [Value::String(id), x, y] if x.is_number() && y.is_number() => {
            let e = scene
                .shape(id)
                .ok_or_else(|| format!("坐标引用的坐标轴「{id}」不存在"))?;
            axes_point(e, x.as_f64().unwrap_or(0.0), y.as_f64().unwrap_or(0.0))
                .ok_or_else(|| format!("「{id}」不是坐标轴（type: \"axes\"）"))
        }
        _ => {
            Err("坐标要是 [x, y]、[\"曲线 id\", x]、[\"坐标轴 id\", x, y] 或 [\"图形 id\"]".into())
        }
    }
}

pub fn resolve_points(scene: &Scene, v: &Value, name: &str) -> Result<Vec<(f64, f64)>, String> {
    let arr = v
        .as_array()
        .ok_or_else(|| format!("{name} 要是坐标数组（收到的是{}）", value_kind_hint(v)))?;
    let mut out: Vec<(f64, f64)> = Vec::new();
    for (i, p) in arr.iter().enumerate() {
        // 同一条曲线上相邻的两个引用：沿着曲线走，不是拉直线。
        if let (Some(prev), Some([Value::String(id), x])) = (
            i.checked_sub(1).and_then(|j| arr.get(j)),
            p.as_array().map(Vec::as_slice),
        ) {
            if let (Some([Value::String(pid), px]), true) =
                (prev.as_array().map(Vec::as_slice), x.is_number())
            {
                if pid == id && px.is_number() {
                    if let Some(e) = scene.shape(id).filter(|e| plot_meta(e).is_some()) {
                        let (a, b) = (px.as_f64().unwrap_or(0.0), x.as_f64().unwrap_or(0.0));
                        let n = 48;
                        for k in 1..=n {
                            let t = a + (b - a) * k as f64 / n as f64;
                            if let Some(pt) = plot_point(e, t) {
                                out.push(pt);
                            }
                        }
                        continue;
                    }
                }
            }
        }
        out.push(resolve_point(scene, p).map_err(|e| format!("{name}[{i}]：{e}"))?);
    }
    Ok(out)
}

/// 存在 `customData.dockPlot` 里的一条曲线。
struct PlotDef {
    e: expr::Expr,
    p: f64,
    b: PlotBox,
    domain: (f64, f64),
    range: Option<(f64, f64)>,
    samples: usize,
}

fn plot_def(meta: &Value) -> Option<PlotDef> {
    let f = meta.get("fn").and_then(Value::as_str)?;
    let b = meta.get("box")?;
    Some(PlotDef {
        e: expr::parse(f).ok()?,
        p: meta.get("p").and_then(Value::as_f64).unwrap_or(0.0),
        b: PlotBox {
            x: num(b, "x"),
            y: num(b, "y"),
            w: num(b, "width"),
            h: num(b, "height"),
        },
        domain: pair(meta.get("domain"), "domain", true).ok()??,
        range: pair(meta.get("range"), "range", true).ok()?,
        samples: meta
            .get("samples")
            .and_then(Value::as_u64)
            .map(|n| n as usize)
            .unwrap_or(PLOT_SAMPLES),
    })
}

fn plot_point(e: &Value, x: f64) -> Option<(f64, f64)> {
    let d = plot_def(plot_meta(e)?)?;
    let y = d.e.eval(x, d.p);
    // 上下界照画曲线时一样的采样算（没给 range 时取曲线自己的范围）。
    let (plot, _) = expr::segments(&d.e, d.p, d.b, d.domain, d.range, d.samples);
    if !y.is_finite() || y < plot.lo - 1e-9 || y > plot.hi + 1e-9 {
        return None;
    }
    Some(plot.to_canvas(x, y))
}

fn axes_point(e: &Value, x: f64, y: f64) -> Option<(f64, f64)> {
    let m = axes_meta(e)?;
    let (d0, d1) = pair(m.get("domain"), "domain", true).ok()??;
    let (r0, r1) = pair(m.get("range"), "range", true).ok()??;
    let (bx, by) = (num(e, "x"), num(e, "y"));
    let (bw, bh) = (
        m.get("width")
            .and_then(Value::as_f64)
            .unwrap_or(num(e, "width")),
        m.get("height")
            .and_then(Value::as_f64)
            .unwrap_or(num(e, "height")),
    );
    Some((
        bx + (x - d0) / (d1 - d0) * bw,
        by + bh - (y - r0) / (r1 - r0) * bh,
    ))
}

/// `on` / `pos` / `beside` / `above` / `below`：把新图形的中心放到这个地方。
pub fn apply_on(
    scene: &Scene,
    shape: &Value,
    w: f64,
    h: f64,
) -> Result<Option<(f64, f64)>, String> {
    let at = super::figures::center_for(scene, shape, w, h)?;
    Ok(at.map(|(cx, cy)| (cx - w / 2.0, cy - h / 2.0)))
}

pub(super) fn position(scene: &Scene, shape: &Value, w: f64, h: f64) -> Result<(f64, f64), String> {
    if let Some(p) = apply_on(scene, shape, w, h)? {
        return Ok(p);
    }
    Ok(match (opt_num(shape, "x"), opt_num(shape, "y")) {
        (Some(x), Some(y)) => (x, y),
        (Some(x), None) => (x, default_y(scene)),
        (None, Some(y)) => (default_x(scene), y),
        (None, None) => free_slot(scene, w, h),
    })
}

fn with_min_version(custom: &mut Map<String, Value>, min_version: Option<u64>) {
    if let Some(v) = min_version {
        custom.insert("dockMinVersion".into(), json!(v));
    }
}

// ---- 内联 SVG 图片 ----

/// 从 `<svg>` 的 viewBox / width / height 读出自然比例。
fn svg_natural_size(svg: &str) -> Option<(f64, f64)> {
    let head_end = svg.find('>')?;
    let head = &svg[..head_end];
    let attr = |name: &str| -> Option<String> {
        let key = format!("{name}=");
        let i = head.find(&key)? + key.len();
        let quote = head[i..].chars().next()?;
        if quote != '"' && quote != '\'' {
            return None;
        }
        let rest = &head[i + 1..];
        let j = rest.find(quote)?;
        Some(rest[..j].to_string())
    };
    if let Some(vb) = attr("viewBox") {
        let n: Vec<f64> = vb
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|s| !s.is_empty())
            .filter_map(|s| s.parse().ok())
            .collect();
        if n.len() == 4 && n[2] > 0.0 && n[3] > 0.0 {
            return Some((n[2], n[3]));
        }
    }
    let px = |s: String| s.trim_end_matches("px").trim().parse::<f64>().ok();
    match (attr("width").and_then(px), attr("height").and_then(px)) {
        (Some(w), Some(h)) if w > 0.0 && h > 0.0 => Some((w, h)),
        _ => None,
    }
}

/// 内联 SVG 是不是写对了的 XML。不对的浏览器整张不画、也不报错，画面上就是空的。回错在哪。
fn svg_broken(svg: &str) -> Option<String> {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(svg);
    let near = |at: u64| -> String {
        let at = (at as usize).min(svg.len());
        let from = (0..=at.saturating_sub(30))
            .rev()
            .find(|i| svg.is_char_boundary(*i))
            .unwrap_or(0);
        svg[from..].chars().take(50).collect()
    };
    let mut open = 0usize;
    loop {
        let at = reader.buffer_position();
        let why = match reader.read_event() {
            Err(e) => e.to_string(),
            Ok(Event::Eof) if open > 0 => "有标签没关上".into(),
            Ok(Event::Eof) => return None,
            Ok(e) => {
                let bad = match &e {
                    Event::Start(t) | Event::Empty(t) => t.attributes().find_map(|a| match a {
                        Err(e) => Some(e.to_string()),
                        Ok(a) => a
                            .value
                            .contains(&b'<')
                            .then(|| "属性里的 < 要写成 &lt;".to_string()),
                    }),
                    Event::GeneralRef(r) => {
                        let name = String::from_utf8_lossy(r).into_owned();
                        let known = name.starts_with('#')
                            || ["lt", "gt", "amp", "quot", "apos"].contains(&name.as_str());
                        (!known).then(|| format!("不认识 &{name};（SVG 里直接写那个字符）"))
                    }
                    _ => None,
                };
                match e {
                    Event::Start(_) => open += 1,
                    Event::End(_) => open = open.saturating_sub(1),
                    _ => {}
                }
                match bad {
                    Some(b) => b,
                    None => continue,
                }
            }
        };
        return Some(format!("{why}，在「{}」附近", near(at)));
    }
}

pub fn add_image(scene: &mut Scene, shape: &Value, index: usize) -> Result<String, String> {
    let where_ = format!("add[{index}]");
    let svg = shape
        .get("svg")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            format!(
                "第 {} 个图片缺 svg（{where_}：给内联的 <svg …>…</svg> 标记）",
                index + 1
            )
        })?;
    if !svg.starts_with("<svg") || !svg.ends_with("</svg>") {
        return Err(format!(
            "第 {} 个图片的 svg 要以 <svg 开头、</svg> 结尾（{where_}）",
            index + 1
        ));
    }
    if svg.len() > MAX_SVG_BYTES {
        return Err(format!(
            "第 {} 个图片的 svg 太大（{} KB，上限 {} KB）：用更少的路径",
            index + 1,
            svg.len() / 1024,
            MAX_SVG_BYTES / 1024
        ));
    }
    let lower = svg.to_ascii_lowercase();
    if lower.contains("<script") || lower.contains("<foreignobject") {
        return Err(format!(
            "第 {} 个图片的 svg 不能带 <script> 或 <foreignObject>（{where_}）",
            index + 1
        ));
    }
    if let Some(why) = svg_broken(svg) {
        return Err(format!(
            "第 {} 个图片的 svg 写坏了，画不出来（{where_}）：{why}",
            index + 1
        ));
    }
    let svg = if svg.contains("xmlns=") {
        svg.to_string()
    } else {
        svg.replacen("<svg", "<svg xmlns='http://www.w3.org/2000/svg'", 1)
    };
    let (nw, nh) = svg_natural_size(&svg).unwrap_or((120.0, 120.0));
    let (w, h) = match (opt_num(shape, "width"), opt_num(shape, "height")) {
        (Some(w), Some(h)) => (w, h),
        (Some(w), None) => (w, w * nh / nw),
        (None, Some(h)) => (h * nw / nh, h),
        (None, None) => {
            // 默认 160 宽左右，保持比例。
            let s = 160.0 / nw.max(nh);
            (nw * s, nh * s)
        }
    };
    let (id, min_version) = claim_id_and_clear_tombstones(scene, shape, &where_, index)?;
    let (x, y) = position(scene, shape, w, h)?;
    let file_id = format!("dock-svg-{:016x}", super::scene::fnv1a(svg.as_bytes()));
    if let Some(files) = scene.files.as_object_mut() {
        files.entry(file_id.clone()).or_insert_with(|| {
            json!({
                "id": file_id,
                "mimeType": "image/svg+xml",
                "dataURL": encode_svg_data_url(&svg),
                "created": now_ms(),
            })
        });
    }
    let mut s = Map::new();
    s.insert("type".into(), json!("image"));
    s.insert("id".into(), json!(id));
    s.insert("x".into(), json!(round2(x)));
    s.insert("y".into(), json!(round2(y)));
    s.insert("width".into(), json!(round2(w)));
    s.insert("height".into(), json!(round2(h)));
    s.insert("fileId".into(), json!(file_id));
    s.insert("status".into(), json!("saved"));
    s.insert("scale".into(), json!([1, 1]));
    style_into(&mut s, shape)?;
    // 图片不要描边 / 填充（Excalidraw 会给图片画框）。
    s.insert("strokeColor".into(), json!("transparent"));
    s.insert("backgroundColor".into(), json!("transparent"));
    let mut custom = Map::new();
    custom.insert("dockSvg".into(), json!(true));
    with_min_version(&mut custom, min_version);
    s.insert("customData".into(), Value::Object(custom));
    scene.pending.push(Value::Object(s));
    Ok(id)
}

// ---- LaTeX 公式（界面排版）----

/// 估公式的大小：MathJax 排出来才准，这里给排版和检查用的近似值。
pub fn estimate_math(tex: &str, font: f64) -> (f64, f64) {
    let mut glyphs = 0.0;
    let mut chars = tex.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                let mut name = String::new();
                while let Some(&n) = chars.peek() {
                    if n.is_ascii_alphabetic() {
                        name.push(n);
                        chars.next();
                    } else {
                        break;
                    }
                }
                glyphs += match name.as_str() {
                    "frac" | "dfrac" | "tfrac" | "left" | "right" | "text" | "mathrm"
                    | "mathbf" | "mathbb" | "operatorname" | "begin" | "end" | "quad" | "qquad"
                    | "," => 0.0,
                    "sum" | "int" | "prod" | "oint" => 1.4,
                    "" => 0.3,
                    _ => 1.0,
                };
            }
            '{' | '}' | '^' | '_' | '$' | '&' => {}
            c if c.is_whitespace() => {}
            _ => glyphs += if c.is_ascii() { 0.6 } else { 1.0 },
        }
    }
    let tall = [
        "\\frac", "\\dfrac", "\\sum", "\\int", "\\prod", "\\sqrt", "\\begin", "\\\\",
    ]
    .iter()
    .any(|k| tex.contains(k));
    let lines = tex.matches("\\\\").count() + 1;
    let w = (glyphs * font * 0.95).max(font);
    let h = font * if tall { 2.3 } else { 1.3 } * lines as f64;
    (w, h)
}

fn math_custom(
    shape: &Value,
    tex: &str,
    font: f64,
    color_hex: &str,
    anchor: Option<(f64, &str)>,
) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("tex".into(), json!(tex));
    m.insert("fontSize".into(), json!(font));
    m.insert("color".into(), json!(color_hex));
    if let Some((x, align)) = anchor {
        m.insert("anchorX".into(), json!(x));
        m.insert("align".into(), json!(align));
    }
    let _ = shape;
    m
}

fn tex_of(shape: &Value) -> Result<Option<String>, String> {
    match shape.get("tex") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            let t = s.trim();
            if t.is_empty() {
                return Err("tex 不能为空".into());
            }
            if t.len() > 4000 {
                return Err("tex 太长（上限 4000 字符）".into());
            }
            Ok(Some(t.to_string()))
        }
        Some(other) => Err(format!(
            "tex 要是字符串（收到的是{}）",
            value_kind_hint(other)
        )),
    }
}

fn stroke_of(shape: &Value, default: &str) -> Result<String, String> {
    if let Some(c) = shape.get("stroke").and_then(Value::as_str) {
        return super::scene::color(c);
    }
    if let Some(name) = shape.get("color").and_then(Value::as_str) {
        return resolve_palette(name)
            .map(|(s, _)| s.to_string())
            .ok_or_else(|| format!("color「{name}」不认识（可用 blue|violet|green|teal|orange|yellow|red|pink|gray|black）"));
    }
    Ok(default.to_string())
}

fn align_of(shape: &Value) -> Result<&'static str, String> {
    match shape.get("textAlign").and_then(Value::as_str) {
        None => Ok("left"),
        Some("left") => Ok("left"),
        Some("center") => Ok("center"),
        Some("right") => Ok("right"),
        Some(o) => Err(format!(
            "textAlign 只能是 left / center / right，不是「{o}」"
        )),
    }
}

pub fn add_math(scene: &mut Scene, shape: &Value, index: usize) -> Result<String, String> {
    let where_ = format!("add[{index}]");
    let tex = tex_of(shape)?.ok_or_else(|| {
        format!(
            "第 {} 个公式缺 tex（{where_}：LaTeX，不带 $，反斜杠在 JSON 里写两个）",
            index + 1
        )
    })?;
    let font = opt_num(shape, "fontSize").unwrap_or(28.0).clamp(8.0, 200.0);
    let color_hex = stroke_of(shape, "#1e1e1e")?;
    let align = align_of(shape)?;
    let (w, h) = estimate_math(&tex, font);
    let (id, min_version) = claim_id_and_clear_tombstones(scene, shape, &where_, index)?;
    let (mut x, y) = position(scene, shape, w, h)?;
    let anchor_x = x;
    if shape.get("on").is_none() {
        x -= match align {
            "center" => w / 2.0,
            "right" => w,
            _ => 0.0,
        };
    } else {
        // on 已经按中心放了
    }
    let anchor = if shape.get("on").is_some() {
        Some((x + w / 2.0, "center"))
    } else if align == "left" {
        None
    } else {
        Some((anchor_x, align))
    };
    let mut custom = Map::new();
    custom.insert(
        "dockMath".into(),
        Value::Object(math_custom(shape, &tex, font, &color_hex, anchor)),
    );
    with_min_version(&mut custom, min_version);
    let mut s = Map::new();
    s.insert("type".into(), json!("image"));
    s.insert("id".into(), json!(id));
    s.insert("x".into(), json!(round2(x)));
    s.insert("y".into(), json!(round2(y)));
    s.insert("width".into(), json!(round2(w)));
    s.insert("height".into(), json!(round2(h)));
    s.insert("scale".into(), json!([1, 1]));
    s.insert("strokeColor".into(), json!("transparent"));
    s.insert("backgroundColor".into(), json!("transparent"));
    if let Some(op) = opt_num(shape, "opacity") {
        s.insert("opacity".into(), json!(op.clamp(0.0, 100.0)));
    }
    s.insert("customData".into(), Value::Object(custom));
    scene.pending.push(Value::Object(s));
    Ok(id)
}

/// 改公式（tex / 颜色 / 字号）：已画好的退回骨架让界面重排（同 id，压过墓碑）。
pub fn update_math(scene: &mut Scene, id: &str, patch: &Value) -> Result<bool, String> {
    let Some(cur) = scene.shape(id).cloned() else {
        return Ok(false);
    };
    let Some(meta) = math_meta(&cur).cloned() else {
        return Ok(false);
    };
    let tex = tex_of(patch)?.unwrap_or_else(|| {
        meta.get("tex")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    });
    let font = opt_num(patch, "fontSize")
        .map(|f| f.clamp(8.0, 200.0))
        .unwrap_or_else(|| meta.get("fontSize").and_then(Value::as_f64).unwrap_or(28.0));
    let color_hex = stroke_of(
        patch,
        meta.get("color")
            .and_then(Value::as_str)
            .unwrap_or("#1e1e1e"),
    )?;
    let changed_look = patch.get("tex").is_some()
        || patch.get("fontSize").is_some()
        || patch.get("stroke").is_some()
        || patch.get("color").is_some();
    let (w, h) = estimate_math(&tex, font);
    // 位置：给了 x/y 就用；没给，原来的锚点（左 / 中 / 右）不动。
    let align = meta
        .get("align")
        .and_then(Value::as_str)
        .unwrap_or("left")
        .to_string();
    let anchor_old = meta
        .get("anchorX")
        .and_then(Value::as_f64)
        .unwrap_or_else(|| num(&cur, "x"));
    let (x, anchor_x) = match opt_num(patch, "x") {
        Some(nx) => (
            nx,
            nx + if align == "center" {
                num(&cur, "width") / 2.0
            } else if align == "right" {
                num(&cur, "width")
            } else {
                0.0
            },
        ),
        None => {
            let left = match align.as_str() {
                "center" => anchor_old - w / 2.0,
                "right" => anchor_old - w,
                _ => num(&cur, "x"),
            };
            (left, anchor_old)
        }
    };
    let y = opt_num(patch, "y").unwrap_or_else(|| num(&cur, "y"));
    let anchor = if align == "left" {
        None
    } else {
        Some((anchor_x, align.as_str()))
    };
    let new_meta = Value::Object(math_custom(patch, &tex, font, &color_hex, anchor));
    let opacity = opt_num(patch, "opacity").or_else(|| opt_num(&cur, "opacity"));
    if let Some(i) = scene.pending_index(id) {
        let p = &mut scene.pending[i];
        p["x"] = json!(round2(x));
        p["y"] = json!(round2(y));
        p["width"] = json!(round2(w));
        p["height"] = json!(round2(h));
        if let Some(op) = opacity {
            p["opacity"] = json!(op);
        }
        let mut custom = p
            .get("customData")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        custom.insert("dockMath".into(), new_meta);
        p["customData"] = Value::Object(custom);
        return Ok(true);
    }
    let Some(i) = scene
        .index_of(id)
        .filter(|&i| !is_deleted(&scene.elements[i]))
    else {
        return Ok(false);
    };
    if !changed_look {
        // 只挪位置 / 透明度：改完整元素就行，不必重排。
        let e = &mut scene.elements[i];
        e["x"] = json!(round2(x));
        e["y"] = json!(round2(y));
        if let Some(op) = opacity {
            e["opacity"] = json!(op);
        }
        if let Some(m) = e.get_mut("customData").and_then(Value::as_object_mut) {
            m.insert("dockMath".into(), new_meta);
        }
        bump(e);
        return Ok(true);
    }
    let old_version = num(&scene.elements[i], "version") as u64;
    tombstone(&mut scene.elements[i]);
    let top = (num(&scene.elements[i], "version") as u64).max(old_version) + 1;
    let mut custom = Map::new();
    custom.insert("dockMath".into(), new_meta);
    custom.insert("dockMinVersion".into(), json!(top));
    let mut s = Map::new();
    s.insert("type".into(), json!("image"));
    s.insert("id".into(), json!(id));
    s.insert("x".into(), json!(round2(x)));
    s.insert("y".into(), json!(round2(y)));
    s.insert("width".into(), json!(round2(w)));
    s.insert("height".into(), json!(round2(h)));
    s.insert("scale".into(), json!([1, 1]));
    s.insert("strokeColor".into(), json!("transparent"));
    s.insert("backgroundColor".into(), json!("transparent"));
    if let Some(op) = opacity {
        s.insert("opacity".into(), json!(op));
    }
    s.insert("customData".into(), Value::Object(custom));
    scene.pending.push(Value::Object(s));
    Ok(true)
}

// ---- 函数图像 ----

fn plot_style(shape: &Value) -> Result<Map<String, Value>, String> {
    let mut s = Map::new();
    style_into(&mut s, shape)?;
    // 线不填色；默认平滑、干净（手绘抖动在几十个采样点上会发毛）。
    s.insert("backgroundColor".into(), json!("transparent"));
    s.entry("roughness").or_insert(json!(0));
    s.entry("strokeWidth").or_insert(json!(3));
    s.entry("roundness").or_insert(json!({ "type": 2 }));
    Ok(s)
}

struct PlotSpec {
    fn_src: String,
    p: Option<f64>,
    b: PlotBox,
    domain: (f64, f64),
    range: Option<(f64, f64)>,
    samples: usize,
}

fn plot_segments_of(spec: &PlotSpec) -> Result<Vec<Vec<(f64, f64)>>, String> {
    let e = expr::parse(&spec.fn_src)?;
    if e.uses_p() && spec.p.is_none() {
        return Err("fn 里用了 p：给 p 一个起始数字（之后 update 它让曲线动起来）".into());
    }
    let (_, segs) = expr::segments(
        &e,
        spec.p.unwrap_or(0.0),
        spec.b,
        spec.domain,
        spec.range,
        spec.samples,
    );
    if segs.is_empty() {
        return Err(format!(
            "y = {} 在 domain [{}, {}] 里没有落在 range 内的点：检查 domain / range",
            spec.fn_src, spec.domain.0, spec.domain.1
        ));
    }
    Ok(segs)
}

fn plot_meta_json(spec: &PlotSpec) -> Value {
    let mut m = json!({
        "fn": spec.fn_src,
        "domain": [spec.domain.0, spec.domain.1],
        "box": { "x": spec.b.x, "y": spec.b.y, "width": spec.b.w, "height": spec.b.h },
        "samples": spec.samples,
    });
    if let Some(p) = spec.p {
        m["p"] = json!(p);
    }
    if let Some((lo, hi)) = spec.range {
        m["range"] = json!([lo, hi]);
    }
    m
}

fn seg_part_ids(scene: &Scene, id: &str) -> Vec<String> {
    let prefix = format!("{id}__seg");
    scene
        .live()
        .chain(scene.pending.iter())
        .filter_map(|e| {
            id_of(e)
                .filter(|i| i.starts_with(&prefix))
                .map(str::to_string)
        })
        .collect()
}

pub fn add_plot(scene: &mut Scene, shape: &Value, index: usize) -> Result<String, String> {
    let where_ = format!("add[{index}]");
    let fn_src = shape
        .get("fn")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("第 {} 个函数图像的 fn 要是字符串（{where_}）", index + 1))?
        .to_string();
    let domain = pair(shape.get("domain"), "domain", true)
        .map_err(|e| format!("第 {} 个函数图像：{e}（{where_}）", index + 1))?
        .ok_or_else(|| format!("第 {} 个函数图像缺 domain [起, 止]（{where_}）", index + 1))?;
    let range = pair(shape.get("range"), "range", true)
        .map_err(|e| format!("第 {} 个函数图像：{e}（{where_}）", index + 1))?;
    for key in ["x", "y", "width", "height"] {
        check_num(shape, key, &where_)?;
    }
    let w = opt_num(shape, "width").unwrap_or(480.0).max(10.0);
    let h = opt_num(shape, "height").unwrap_or(240.0).max(10.0);
    let (x, y) = position(scene, shape, w, h)?;
    let samples = shape
        .get("samples")
        .and_then(Value::as_u64)
        .map(|n| (n as usize).clamp(8, 400))
        .unwrap_or(PLOT_SAMPLES);
    let spec = PlotSpec {
        fn_src,
        p: opt_num(shape, "p"),
        b: PlotBox { x, y, w, h },
        domain,
        range,
        samples,
    };
    let segs = plot_segments_of(&spec)
        .map_err(|e| format!("第 {} 个函数图像：{e}（{where_}）", index + 1))?;
    let style = plot_style(shape)?;
    let (id, min_version) = claim_id_and_clear_tombstones(scene, shape, &where_, index)?;
    let group = format!("dock-plot-grp:{id}");
    let mut s = style.clone();
    s.insert("type".into(), json!("line"));
    s.insert("id".into(), json!(id));
    set_polyline(&mut s, &segs[0]);
    if segs.len() > 1 {
        s.insert("groupIds".into(), json!([group]));
    }
    let mut custom = Map::new();
    custom.insert("dockPlot".into(), plot_meta_json(&spec));
    with_min_version(&mut custom, min_version);
    s.insert("customData".into(), Value::Object(custom));
    scene.pending.push(Value::Object(s));
    for (k, seg) in segs.iter().enumerate().skip(1) {
        let pid = format!("{id}__seg{k}-{}", nonce() % 100_000);
        scene.pending.push(raw_line(&pid, seg, &style, &group, &id));
    }
    Ok(id)
}

/// 改函数图像（`p`、`fn`、`domain`、`range`、挪位置、样式）：重算采样点。返回 `false` = 不是函数图像。
pub fn update_plot(scene: &mut Scene, id: &str, patch: &Value) -> Result<bool, String> {
    let Some(cur) = scene.shape(id).cloned() else {
        return Ok(false);
    };
    let Some(meta) = plot_meta(&cur).cloned() else {
        return Ok(false);
    };
    let old_box = meta.get("box").cloned().unwrap_or(json!({}));
    let mut b = PlotBox {
        x: num(&old_box, "x"),
        y: num(&old_box, "y"),
        w: num(&old_box, "width"),
        h: num(&old_box, "height"),
    };
    // x / y 是元素位置（第一个点）：照位移平移框；width / height 按比例缩框。
    let dx = opt_num(patch, "x")
        .map(|nx| nx - num(&cur, "x"))
        .unwrap_or(0.0)
        + opt_num(patch, "dx").unwrap_or(0.0);
    let dy = opt_num(patch, "y")
        .map(|ny| ny - num(&cur, "y"))
        .unwrap_or(0.0)
        + opt_num(patch, "dy").unwrap_or(0.0);
    b.x += dx;
    b.y += dy;
    if let Some(nw) = opt_num(patch, "width").filter(|w| *w > 1.0) {
        let cw = num(&cur, "width").max(1.0);
        b.w *= nw / cw;
    }
    if let Some(nh) = opt_num(patch, "height").filter(|h| *h > 1.0) {
        let ch = num(&cur, "height").max(1.0);
        b.h *= nh / ch;
    }
    let fn_src = patch
        .get("fn")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| {
            meta.get("fn")
                .and_then(Value::as_str)
                .unwrap_or("x")
                .to_string()
        });
    let domain = match pair(patch.get("domain"), "domain", true)? {
        Some(d) => d,
        None => pair(meta.get("domain"), "domain", true)?.unwrap_or((0.0, 1.0)),
    };
    let range = match patch.get("range") {
        Some(Value::Null) => None,
        Some(v) => pair(Some(v), "range", true)?,
        None => pair(meta.get("range"), "range", true)?,
    };
    let spec = PlotSpec {
        fn_src,
        p: opt_num(patch, "p").or_else(|| meta.get("p").and_then(Value::as_f64)),
        b,
        domain,
        range,
        samples: meta
            .get("samples")
            .and_then(Value::as_u64)
            .map(|n| n as usize)
            .unwrap_or(PLOT_SAMPLES),
    };
    let segs = plot_segments_of(&spec)?;
    let mut style_patch = Map::new();
    style_into(&mut style_patch, patch)?;
    style_patch.remove("backgroundColor");
    style_patch.remove("fillStyle");
    // 旧的分段子元素拿掉，按新曲线重建。
    for pid in seg_part_ids(scene, id) {
        if let Some(i) = scene.pending_index(&pid) {
            scene.pending.remove(i);
        } else if let Some(i) = scene.index_of(&pid) {
            tombstone(&mut scene.elements[i]);
        }
    }
    let group = format!("dock-plot-grp:{id}");
    let apply = |m: &mut Map<String, Value>| {
        set_polyline(m, &segs[0]);
        for (k, v) in &style_patch {
            m.insert(k.clone(), v.clone());
        }
        let mut custom = m
            .get("customData")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        custom.insert("dockPlot".into(), plot_meta_json(&spec));
        m.insert("customData".into(), Value::Object(custom));
        if segs.len() > 1 {
            m.insert("groupIds".into(), json!([group]));
        }
    };
    let style_now: Map<String, Value>;
    if let Some(i) = scene.pending_index(id) {
        let mut m = scene.pending[i].as_object().cloned().unwrap_or_default();
        apply(&mut m);
        style_now = m.clone();
        scene.pending[i] = Value::Object(m);
    } else if let Some(i) = scene
        .index_of(id)
        .filter(|&i| !is_deleted(&scene.elements[i]))
    {
        let mut m = scene.elements[i].as_object().cloned().unwrap_or_default();
        apply(&mut m);
        style_now = m.clone();
        let mut e = Value::Object(m);
        bump(&mut e);
        scene.elements[i] = e;
    } else {
        return Ok(false);
    }
    for (k, seg) in segs.iter().enumerate().skip(1) {
        let pid = format!("{id}__seg{k}-{}", nonce() % 100_000);
        scene
            .pending
            .push(raw_line(&pid, seg, &style_now, &group, id));
    }
    Ok(true)
}

// ---- 饼图扇区 ----

const TURN: f64 = std::f64::consts::TAU;

fn arc_point(cx: f64, cy: f64, r: f64, at: f64, fraction: f64) -> (f64, f64) {
    let theta = at * TURN / 100.0;
    (
        cx + r * fraction * theta.sin(),
        cy - r * fraction * theta.cos(),
    )
}

/// 扇区轮廓（闭合）：`start` / `share` 是百分比，从 12 点钟顺时针。整圆没有半径边。
pub fn slice_outline(cx: f64, cy: f64, r: f64, start: f64, share: f64) -> Vec<(f64, f64)> {
    let end = start + share;
    let mut pts = vec![arc_point(cx, cy, r, start, 1.0)];
    let stride = 100.0 / 96.0;
    let mut i = (start / stride).floor() + 1.0;
    while i * stride < end {
        pts.push(arc_point(cx, cy, r, i * stride, 1.0));
        i += 1.0;
    }
    if share < 100.0 {
        pts.push(arc_point(cx, cy, r, end, 1.0));
        pts.insert(0, (cx, cy));
    }
    let first = pts[0];
    pts.push(first);
    pts
}

pub fn add_slice(scene: &mut Scene, shape: &Value, index: usize) -> Result<String, String> {
    let where_ = format!("add[{index}]");
    let share = opt_num(shape, "share")
        .filter(|s| *s > 0.0 && *s <= 100.0)
        .ok_or_else(|| {
            format!(
                "第 {} 个扇区的 share 要是 (0, 100] 的百分比（{where_}）",
                index + 1
            )
        })?;
    let (cx, cy, r, start) = if let Some(after) = shape.get("after").and_then(Value::as_str) {
        let prev = scene
            .shape(after)
            .and_then(slice_meta)
            .cloned()
            .ok_or_else(|| {
                format!(
                    "第 {} 个扇区的 after「{after}」不是已有的扇区（{where_}）",
                    index + 1
                )
            })?;
        (
            num(&prev, "cx"),
            num(&prev, "cy"),
            num(&prev, "r"),
            (num(&prev, "start") + num(&prev, "share")) % 100.0,
        )
    } else {
        let center = shape.get("center").ok_or_else(|| {
            format!(
                "第 {} 个扇区要 center [x, y] + radius，或 after 上一个扇区（{where_}）",
                index + 1
            )
        })?;
        let (cx, cy) = resolve_point(scene, center)
            .map_err(|e| format!("第 {} 个扇区的 center：{e}", index + 1))?;
        let r = opt_num(shape, "radius")
            .filter(|r| *r > 4.0)
            .ok_or_else(|| format!("第 {} 个扇区缺 radius（{where_}）", index + 1))?;
        (
            cx,
            cy,
            r,
            opt_num(shape, "start").unwrap_or(0.0).rem_euclid(100.0),
        )
    };
    let (id, min_version) = claim_id_and_clear_tombstones(scene, shape, &where_, index)?;
    let pts = slice_outline(cx, cy, r, start, share);
    let mut s = Map::new();
    s.insert("type".into(), json!("line"));
    s.insert("id".into(), json!(id));
    style_into(&mut s, shape)?;
    if !s.contains_key("backgroundColor") {
        s.insert("strokeColor".into(), json!("#495057"));
        s.insert("backgroundColor".into(), json!("#e9ecef"));
        s.insert("fillStyle".into(), json!("solid"));
    }
    s.entry("roundness").or_insert(Value::Null);
    set_polyline(&mut s, &pts);
    let group = format!("dock-slice-grp:{id}");
    let mut custom = Map::new();
    custom.insert(
        "dockSlice".into(),
        json!({ "cx": cx, "cy": cy, "r": r, "start": start, "share": share }),
    );
    with_min_version(&mut custom, min_version);
    let label = shape
        .get("text")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty());
    if label.is_some() {
        s.insert("groupIds".into(), json!([group]));
    }
    s.insert("customData".into(), Value::Object(custom));
    let stroke = s
        .get("strokeColor")
        .and_then(Value::as_str)
        .unwrap_or("#1e1e1e")
        .to_string();
    scene.pending.push(Value::Object(s));
    if let Some(t) = label {
        let font = opt_num(shape, "fontSize").unwrap_or(24.0);
        let (lx, ly) = arc_point(
            cx,
            cy,
            r,
            start + share / 2.0,
            if share >= 100.0 { 0.0 } else { 0.6 },
        );
        let (_, th) = text_size(t, font);
        let mut txt = raw_text(
            TextPart {
                id: format!("{id}__label"),
                text: t,
                cx: lx,
                top: ly - th / 2.0,
                font,
                stroke: &stroke,
                align: "center",
            },
            &group,
            &id,
        );
        if let Some(v) = min_version {
            txt["customData"]["dockMinVersion"] = json!(v);
        }
        scene.pending.push(txt);
    }
    Ok(id)
}

// ---- 坐标轴 ----

fn ticks(v: Option<&Value>, name: &str) -> Result<Vec<f64>, String> {
    match v {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(a)) => a
            .iter()
            .map(|t| {
                t.as_f64()
                    .filter(|f| f.is_finite())
                    .ok_or_else(|| format!("{name} 要是数字数组"))
            })
            .collect(),
        Some(o) => Err(format!(
            "{name} 要是数字数组（收到的是{}）",
            value_kind_hint(o)
        )),
    }
}

fn fmt_tick(v: f64) -> String {
    if (v - v.round()).abs() < 1e-9 {
        format!("{}", v.round() as i64)
    } else {
        let s = format!("{v:.3}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

pub fn add_axes(scene: &mut Scene, shape: &Value, index: usize) -> Result<String, String> {
    let where_ = format!("add[{index}]");
    for key in ["x", "y", "width", "height"] {
        check_num(shape, key, &where_)?;
    }
    let domain = pair(shape.get("domain"), "domain", true)
        .map_err(|e| format!("第 {} 个坐标轴：{e}（{where_}）", index + 1))?
        .ok_or_else(|| format!("第 {} 个坐标轴缺 domain [起, 止]（{where_}）", index + 1))?;
    let range = pair(shape.get("range"), "range", true)
        .map_err(|e| format!("第 {} 个坐标轴：{e}（{where_}）", index + 1))?
        .ok_or_else(|| format!("第 {} 个坐标轴缺 range [下, 上]（{where_}）", index + 1))?;
    let w = opt_num(shape, "width").unwrap_or(480.0).max(40.0);
    let h = opt_num(shape, "height").unwrap_or(280.0).max(40.0);
    let (x, y) = position(scene, shape, w, h)?;
    let x_ticks = ticks(shape.get("xTicks"), "xTicks")?;
    let y_ticks = ticks(shape.get("yTicks"), "yTicks")?;
    let font = opt_num(shape, "fontSize").unwrap_or(18.0).clamp(8.0, 72.0);
    let stroke = stroke_of(shape, "#495057")?;
    let (id, min_version) = claim_id_and_clear_tombstones(scene, shape, &where_, index)?;
    let group = format!("dock-axes-grp:{id}:{}", scene.rev.saturating_add(1));
    let map = |vx: f64, vy: f64| -> (f64, f64) {
        (
            x + (vx - domain.0) / (domain.1 - domain.0) * w,
            y + h - (vy - range.0) / (range.1 - range.0) * h,
        )
    };
    // 轴放在 0 处（0 在范围内时），否则贴边。
    let x_axis_y = if range.0 <= 0.0 && 0.0 <= range.1 {
        map(0.0, 0.0).1
    } else {
        y + h
    };
    let y_axis_x = if domain.0 <= 0.0 && 0.0 <= domain.1 {
        map(0.0, 0.0).0
    } else {
        x
    };
    let mut style = Map::new();
    style.insert("strokeColor".into(), json!(stroke));
    style.insert(
        "strokeWidth".into(),
        json!(opt_num(shape, "strokeWidth").unwrap_or(2.0)),
    );
    style.insert("roughness".into(), json!(0));
    if let Some(op) = opt_num(shape, "opacity") {
        style.insert("opacity".into(), json!(op.clamp(0.0, 100.0)));
    }
    let mut parts: Vec<Value> = Vec::new();
    let mut arrow_style = style.clone();
    arrow_style.insert("endArrowhead".into(), json!("triangle"));
    let mut xa = raw_line(
        &format!("{id}__xaxis"),
        &[(x, x_axis_y), (x + w + 12.0, x_axis_y)],
        &arrow_style,
        &group,
        &id,
    );
    xa["type"] = json!("arrow");
    let mut ya = raw_line(
        &format!("{id}__yaxis"),
        &[(y_axis_x, y + h), (y_axis_x, y - 12.0)],
        &arrow_style,
        &group,
        &id,
    );
    ya["type"] = json!("arrow");
    parts.push(xa);
    parts.push(ya);
    let tick_font = font * 0.85;
    for (k, &t) in x_ticks.iter().enumerate() {
        if t < domain.0 || t > domain.1 {
            return Err(format!(
                "xTicks 里的 {t} 不在 domain [{}, {}] 内",
                domain.0, domain.1
            ));
        }
        let (tx, _) = map(t, 0.0);
        parts.push(raw_line(
            &format!("{id}__xt{k}"),
            &[(tx, x_axis_y - 5.0), (tx, x_axis_y + 5.0)],
            &style,
            &group,
            &id,
        ));
        parts.push(raw_text(
            TextPart {
                id: format!("{id}__xl{k}"),
                text: &fmt_tick(t),
                cx: tx,
                top: x_axis_y + 8.0,
                font: tick_font,
                stroke: &stroke,
                align: "center",
            },
            &group,
            &id,
        ));
    }
    for (k, &t) in y_ticks.iter().enumerate() {
        if t < range.0 || t > range.1 {
            return Err(format!(
                "yTicks 里的 {t} 不在 range [{}, {}] 内",
                range.0, range.1
            ));
        }
        let (_, ty) = map(0.0, t);
        parts.push(raw_line(
            &format!("{id}__yt{k}"),
            &[(y_axis_x - 5.0, ty), (y_axis_x + 5.0, ty)],
            &style,
            &group,
            &id,
        ));
        let (_, th) = text_size(&fmt_tick(t), tick_font);
        parts.push(raw_text(
            TextPart {
                id: format!("{id}__yl{k}"),
                text: &fmt_tick(t),
                cx: y_axis_x - 10.0,
                top: ty - th / 2.0,
                font: tick_font,
                stroke: &stroke,
                align: "right",
            },
            &group,
            &id,
        ));
    }
    if let Some(lbl) = shape
        .get("xLabel")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        let (_, th) = text_size(lbl, font);
        parts.push(raw_text(
            TextPart {
                id: format!("{id}__xlabel"),
                text: lbl,
                cx: x + w + 18.0,
                top: x_axis_y - th / 2.0,
                font,
                stroke: &stroke,
                align: "left",
            },
            &group,
            &id,
        ));
    }
    if let Some(lbl) = shape
        .get("yLabel")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        let (_, th) = text_size(lbl, font);
        parts.push(raw_text(
            TextPart {
                id: format!("{id}__ylabel"),
                text: lbl,
                cx: y_axis_x,
                top: y - 20.0 - th,
                font,
                stroke: &stroke,
                align: "center",
            },
            &group,
            &id,
        ));
    }
    let mut custom = Map::new();
    custom.insert("dockStamp".into(), json!("chart/axes"));
    custom.insert(
        "dockAxes".into(),
        json!({ "domain": [domain.0, domain.1], "range": [range.0, range.1], "width": w, "height": h }),
    );
    with_min_version(&mut custom, min_version);
    let proxy = json!({
        "type": "rectangle", "id": id, "x": round2(x), "y": round2(y), "width": round2(w), "height": round2(h),
        "strokeColor": "transparent", "backgroundColor": "transparent", "fillStyle": "solid",
        "strokeWidth": 0, "opacity": 100, "groupIds": [group], "customData": custom,
    });
    scene.pending.push(proxy);
    for mut p in parts {
        if let Some(v) = min_version {
            p["customData"]["dockMinVersion"] = json!(v);
        }
        scene.pending.push(p);
    }
    Ok(id)
}

/// 新元素类型的入口：`None` = 不归这里管。
pub fn add_special(
    scene: &mut Scene,
    kind: &str,
    shape: &Value,
    index: usize,
) -> Option<Result<String, String>> {
    match kind {
        "actor" | "prop" => Some(super::figures::add_figure(scene, kind, shape, index)),
        "image" => Some(add_image(scene, shape, index)),
        "math" => Some(add_math(scene, shape, index)),
        "slice" => Some(add_slice(scene, shape, index)),
        "axes" => Some(add_axes(scene, shape, index)),
        "line" if shape.get("fn").is_some() => Some(add_plot(scene, shape, index)),
        _ => None,
    }
}

/// 让 `kind_of` 之外的调用方知道这个元素有没有被这里接管更新。
pub fn update_special(scene: &mut Scene, id: &str, patch: &Value) -> Result<bool, String> {
    if super::figures::update_figure(scene, id, patch)? || update_plot(scene, id, patch)? {
        return Ok(true);
    }
    update_math(scene, id, patch)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::scene::apply_edit;

    #[test]
    fn plot_samples_points_and_p_moves_the_curve() {
        let mut s = Scene::default();
        apply_edit(
            &mut s,
            &json!({ "add": [{ "type": "line", "id": "wave", "fn": "sin(x + p)", "p": 0, "domain": [0, std::f64::consts::TAU], "range": [-1, 1], "x": 100, "y": 100, "width": 600, "height": 200 }] }),
        )
        .unwrap();
        let w = s
            .pending
            .iter()
            .find(|p| p["id"] == "wave")
            .unwrap()
            .clone();
        let pts = w["points"].as_array().unwrap().len();
        assert_eq!(pts, PLOT_SAMPLES + 1);
        assert_eq!(w["x"], 100.0);
        assert!(
            (w["y"].as_f64().unwrap() - 200.0).abs() < 1e-6,
            "sin(0) 在框中线：{}",
            w["y"]
        );
        apply_edit(
            &mut s,
            &json!({ "update": [{ "id": "wave", "p": std::f64::consts::FRAC_PI_2 }] }),
        )
        .unwrap();
        let w2 = s.pending.iter().find(|p| p["id"] == "wave").unwrap();
        assert_eq!(
            w2["points"].as_array().unwrap().len(),
            pts,
            "同样的采样数，界面能逐点补间"
        );
        assert!(
            (w2["y"].as_f64().unwrap() - 100.0).abs() < 1e-3,
            "sin(π/2) 顶到框上沿：{}",
            w2["y"]
        );
        assert_eq!(
            w2["customData"]["dockPlot"]["p"],
            std::f64::consts::FRAC_PI_2
        );
    }

    #[test]
    fn plot_requires_p_when_used_and_reports_bad_fn() {
        let mut s = Scene::default();
        let e = apply_edit(
            &mut s,
            &json!({ "add": [{ "type": "line", "fn": "x + p", "domain": [0, 1] }] }),
        )
        .unwrap_err();
        assert!(e.contains("p"), "{e}");
        let e = apply_edit(
            &mut s,
            &json!({ "add": [{ "type": "line", "fn": "wat(x)", "domain": [0, 1] }] }),
        )
        .unwrap_err();
        assert!(e.contains("wat"), "{e}");
    }

    #[test]
    fn refs_resolve_on_plot_axes_and_shapes() {
        let mut s = Scene::default();
        apply_edit(
            &mut s,
            &json!({ "add": [
                { "type": "axes", "id": "ax", "x": 100, "y": 100, "width": 400, "height": 200, "domain": [0, 4], "range": [0, 2], "xTicks": [0, 2, 4], "yTicks": [1, 2], "xLabel": "t", "yLabel": "v" },
                { "type": "line", "id": "loss", "fn": "x^2/8", "domain": [0, 4], "range": [0, 2], "x": 100, "y": 100, "width": 400, "height": 200 },
                { "type": "ellipse", "id": "ball", "on": ["loss", 2], "width": 20, "height": 20 },
                { "type": "ellipse", "id": "dot", "on": ["ax", 4, 2], "width": 10, "height": 10 }
            ] }),
        )
        .unwrap();
        let ball = s.shape("ball").unwrap();
        // x=2 → 屏幕 300；y=0.5 → 100 + 200 - 0.5/2*200 = 250
        assert!((num(ball, "x") + 10.0 - 300.0).abs() < 1e-6);
        assert!((num(ball, "y") + 10.0 - 250.0).abs() < 1e-6);
        let dot = s.shape("dot").unwrap();
        assert!(
            (num(dot, "x") + 5.0 - 500.0).abs() < 1e-6
                && (num(dot, "y") + 5.0 - 100.0).abs() < 1e-6
        );
        // 坐标轴是一个逻辑图形：子元素带 dockStampPart
        assert!(s
            .pending
            .iter()
            .any(|p| p["id"] == "ax__xaxis" && p["customData"]["dockStampPart"] == "ax"));
        let (text, _) = crate::canvas::scene::summary(&s);
        assert!(text.contains("axes id=ax"), "{text}");
        assert!(text.contains("plot id=loss"), "{text}");
        assert!(!text.contains("ax__xl"), "子元素折叠：{text}");
    }

    #[test]
    fn slices_chain_with_after_and_close_their_outline() {
        let mut s = Scene::default();
        apply_edit(
            &mut s,
            &json!({ "add": [
                { "type": "slice", "id": "a", "center": [300, 300], "radius": 100, "share": 75, "color": "blue", "text": "Sales\n75%" },
                { "type": "slice", "id": "b", "after": "a", "share": 25, "color": "teal" }
            ] }),
        )
        .unwrap();
        let b = s.shape("b").unwrap();
        assert_eq!(b["customData"]["dockSlice"]["start"], 75.0);
        let pts = b["points"].as_array().unwrap();
        assert_eq!(pts.first(), pts.last(), "闭合才会填色");
        assert_eq!(b["backgroundColor"], "#c3fae8");
        assert!(s
            .pending
            .iter()
            .any(|p| p["id"] == "a__label" && p["customData"]["dockStampPart"] == "a"));
    }

    /// 写坏了的 SVG 浏览器一声不吭地不画：当场退回，说清错在哪；写对的别误伤。
    #[test]
    fn a_broken_svg_is_refused_with_the_place() {
        let add = |svg: &str| {
            apply_edit(
                &mut Scene::default(),
                &json!({ "add": [{ "type": "image", "svg": svg }] }),
            )
        };
        for (svg, word) in [
            ("<svg viewBox='0 0 9 9'><g><circle r='3'/></svg>", "写坏了"),
            (
                "<svg viewBox='0 0 9 9'><text>锁 & 钥匙</text></svg>",
                "钥匙",
            ),
            ("<svg viewBox='0 0 9 9'><text>a&nbsp;b</text></svg>", "nbsp"),
            ("<svg viewBox='0 0 9 9'><rect x='1' x='2'/></svg>", "写坏了"),
            ("<svg viewBox='0 0 9 9'><rect width=10 /></svg>", "写坏了"),
        ] {
            let e = add(svg).expect_err(svg);
            assert!(e.contains(word), "{svg} → {e}");
        }
        for svg in [
            "<svg viewBox='0 0 9 9'><!-- 说明 --><text>A &amp; B &#x4e2d; 通缉令</text><path d='M0 0h9'/></svg>",
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 9 9\"><style>.a{fill:red}</style><g class=\"a\"><circle r=\"3\"/></g></svg>",
        ] {
            add(svg).unwrap_or_else(|e| panic!("{svg} → {e}"));
        }
    }

    #[test]
    fn svg_image_goes_into_files_and_survives_gc() {
        let mut s = Scene::default();
        apply_edit(
            &mut s,
            &json!({ "add": [{ "type": "image", "id": "key", "svg": "<svg viewBox='0 0 100 50'><circle cx='20' cy='25' r='16'/></svg>", "width": 200 }] }),
        )
        .unwrap();
        let img = s.shape("key").unwrap().clone();
        assert_eq!(img["height"], 100.0, "按 viewBox 比例");
        let fid = img["fileId"].as_str().unwrap().to_string();
        assert!(s.files[&fid]["dataURL"]
            .as_str()
            .unwrap()
            .starts_with("data:image/svg+xml;base64,"));
        s.gc_files();
        assert!(s.files.get(&fid).is_some(), "骨架里的图片不能被回收");
        let e = apply_edit(
            &mut s,
            &json!({ "add": [{ "type": "image", "svg": "<svg><script>alert(1)</script></svg>" }] }),
        )
        .unwrap_err();
        assert!(e.contains("script"), "{e}");
    }

    #[test]
    fn math_is_a_pending_image_typeset_by_the_ui() {
        let mut s = Scene::default();
        apply_edit(
            &mut s,
            &json!({ "add": [{ "type": "math", "id": "eq", "tex": "\\frac{a}{b} = c", "x": 400, "y": 100, "textAlign": "center", "fontSize": 32 }] }),
        )
        .unwrap();
        let eq = s.shape("eq").unwrap().clone();
        assert_eq!(eq["type"], "image");
        assert_eq!(eq["customData"]["dockMath"]["tex"], "\\frac{a}{b} = c");
        assert_eq!(eq["customData"]["dockMath"]["anchorX"], 400.0);
        assert!(num(&eq, "x") < 400.0, "居中：左边在锚点左侧");
        apply_edit(
            &mut s,
            &json!({ "update": [{ "id": "eq", "tex": "c = \\frac{a}{b}" }] }),
        )
        .unwrap();
        assert_eq!(
            s.shape("eq").unwrap()["customData"]["dockMath"]["tex"],
            "c = \\frac{a}{b}"
        );
        let (text, _) = crate::canvas::scene::summary(&s);
        assert!(text.contains("math id=eq"), "{text}");
    }
}
