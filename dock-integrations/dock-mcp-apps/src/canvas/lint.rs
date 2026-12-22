//! 版面检查：改完之后量一量，能量出来的问题（部分重叠、文字互相盖住、挨得太近、标签放不下、
//! 箭头穿过别的图形 / 穿过文字、箭头交叉、箭头上的字比箭头还长、文字里有多转义一层的 `\\n`）
//! 回成提示，让模型自己修。
//!
//! 只查这次动过的图形（和连在它们上面的箭头），不翻旧账；提示不拦改动。
//! 量得出改法的（重叠、太近、标签放不下）附一份可以直接交给 `canvas_edit` 的参数（[`Warning::fix`]）。
//! 检查项参考 Drawcast 的 `src/format/check.ts`（MIT，Copyright (c) 2026 Jude Gao）。

use std::collections::HashSet;

use serde_json::{json, Value};

use super::charts;
use super::figures;
use super::scene::{id_of, is_stamp_part, kind_of, num, opt_num, Scene};

/// 一条版面提示；量得出改法的带 `fix`（`canvas_edit` 的参数，照抄就能修）。
#[derive(Clone, Debug, PartialEq)]
pub struct Warning {
    pub text: String,
    pub fix: Option<Value>,
}

impl Warning {
    fn plain(text: String) -> Self {
        Self { text, fix: None }
    }

    fn with(text: String, fix: Value) -> Self {
        Self {
            text,
            fix: Some(fix),
        }
    }

    /// 给模型看的一行：提示 + 改法。
    pub fn line(&self) -> String {
        match &self.fix {
            Some(f) => format!("{}　修：canvas_edit {f}", self.text),
            None => self.text.clone(),
        }
    }

    /// 提示 + 该挪多少（脚本里的坐标自己改，不是一份能照抄的参数）。
    pub fn hint(&self) -> String {
        let u = self.fix.as_ref().and_then(|f| f.pointer("/update/0"));
        let get = |k: &str| u.and_then(|u| u.get(k)).and_then(Value::as_f64);
        let tips: Vec<String> = [("dx", "x"), ("dy", "y")]
            .iter()
            .filter_map(|(k, name)| get(k).map(|v| format!("{name} {v:+.0}")))
            .collect();
        if tips.is_empty() {
            self.text.clone()
        } else {
            format!("{}（建议 {}）", self.text, tips.join("、"))
        }
    }

    pub fn to_json(&self) -> Value {
        match &self.fix {
            Some(f) => json!({ "text": self.text, "fix": f }),
            None => json!({ "text": self.text }),
        }
    }
}

/// 把 `a` 挪出 `b`（再留 `gap`）：四个方向里挪得最少、挪完又不跟别的图形部分重叠的那个
/// （整个放进 / 包住别的图形不算，比如背景区）。`(dx, dy)` 只有一个不为 0。
fn push_out(a: &Rect, b: &Rect, gap: f64, others: &[Rect]) -> (f64, f64) {
    let right = b.x + b.w + gap - a.x;
    let left = b.x - gap - (a.x + a.w);
    let down = b.y + b.h + gap - a.y;
    let up = b.y - gap - (a.y + a.h);
    let mut cands = [(right, 0.0), (left, 0.0), (0.0, down), (0.0, up)];
    cands.sort_by(|p, q| (p.0.abs() + p.1.abs()).total_cmp(&(q.0.abs() + q.1.abs())));
    let clear = |(dx, dy): (f64, f64)| {
        let m = Rect {
            x: a.x + dx,
            y: a.y + dy,
            ..*a
        };
        !others
            .iter()
            .any(|o| m.overlaps(o) && !(m.inside(o) || o.inside(&m)))
    };
    let best = cands
        .iter()
        .copied()
        .find(|c| clear(*c))
        .unwrap_or(cands[0]);
    (best.0.round(), best.1.round())
}

fn move_fix(id: &str, (dx, dy): (f64, f64)) -> Value {
    let mut u = json!({ "id": id });
    if dx != 0.0 {
        u["dx"] = json!(dx);
    }
    if dy != 0.0 {
        u["dy"] = json!(dy);
    }
    json!({ "update": [u] })
}

/// 最多回几条（再多就只报个数）。
const MAX_WARNINGS: usize = 10;
/// 并排的两个图形至少隔这么多。
const MIN_GAP: f64 = 16.0;
/// 场里（讲解、出片）的字至少这么大。
const STAGE_FONT: f64 = 24.0;

#[derive(Clone, Copy, Debug)]
struct Rect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

impl Rect {
    fn overlaps(&self, o: &Rect) -> bool {
        self.x < o.x + o.w && o.x < self.x + self.w && self.y < o.y + o.h && o.y < self.y + self.h
    }

    fn inside(&self, o: &Rect) -> bool {
        self.x >= o.x - 0.5
            && self.y >= o.y - 0.5
            && self.x + self.w <= o.x + o.w + 0.5
            && self.y + self.h <= o.y + o.h + 0.5
    }

    fn span(&self) -> String {
        format!(
            "x {:.0}–{:.0}、y {:.0}–{:.0}",
            self.x,
            self.x + self.w,
            self.y,
            self.y + self.h
        )
    }

    fn area(&self) -> f64 {
        self.w * self.h
    }

    /// 盖住了较小的那个的几成。
    fn cover(&self, o: &Rect) -> f64 {
        let w = (self.x + self.w).min(o.x + o.w) - self.x.max(o.x);
        let h = (self.y + self.h).min(o.y + o.h) - self.y.max(o.y);
        w.max(0.0) * h.max(0.0) / self.area().min(o.area()).max(1.0)
    }

    fn shrink(&self, d: f64) -> Rect {
        Rect {
            x: self.x + d,
            y: self.y + d,
            w: (self.w - 2.0 * d).max(0.0),
            h: (self.h - 2.0 * d).max(0.0),
        }
    }

    fn contains_pt(&self, p: (f64, f64)) -> bool {
        p.0 >= self.x && p.0 <= self.x + self.w && p.1 >= self.y && p.1 <= self.y + self.h
    }
}

struct Item {
    id: String,
    kind: String,
    rect: Rect,
    label: Option<(String, f64)>,
    opacity: f64,
    /// 线 / 箭头：画布坐标的点。
    pts: Option<Vec<(f64, f64)>>,
    ends: (Option<String>, Option<String>),
    zone: bool,
    chart: bool,
    slice: Option<(f64, f64)>,
    /// 人物 / 物件：框已经收到身子上。
    figure: bool,
    /// 字号（只有文字）。
    font: f64,
    /// 文字 / 标签的原文（没有折行插进去的换行）：查多转义一层的 `\\n`，改法也按它写。
    source: Option<String>,
}

fn label_of(scene: &Scene, e: &Value, id: &str) -> Option<(String, f64)> {
    if let Some(t) = e.pointer("/label/text").and_then(Value::as_str) {
        let f = e
            .pointer("/label/fontSize")
            .and_then(Value::as_f64)
            .unwrap_or(20.0);
        return Some((t.to_string(), f));
    }
    scene
        .live()
        .find(|t| t.get("containerId").and_then(Value::as_str) == Some(id))
        .and_then(|t| {
            Some((
                t.get("text")?.as_str()?.to_string(),
                num(t, "fontSize").max(8.0),
            ))
        })
}

/// 文字元素的原文；图形 / 箭头是它的标签原文（骨架的 `label.text`，或绑着的那段文字的
/// `originalText`——`text` 里有折行插进去的换行）；图章是它的说明（`customData.dockStampLabel`，
/// 骨架是 `text`）。线没有标签；公式（`math`）的 LaTeX 不是要画的文字，不查。扇区、坐标轴的
/// 标签在图表自己的部件里，改它们走图表的参数（`text` / `xLabel`…），这项检查不管。
fn source_text(scene: &Scene, e: &Value, id: &str, kind: &str) -> Option<String> {
    let original = |t: &Value| {
        t.get("originalText")
            .or_else(|| t.get("text"))
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    if kind == "line" || kind == "math" || charts::math_meta(e).is_some() {
        return None;
    }
    if let Some(caption) = e
        .pointer("/customData/dockStampLabel")
        .and_then(Value::as_str)
    {
        return Some(caption.to_string());
    }
    // 坐标轴的代理也带 `dockStamp`（`chart/axes`）：不是图章，没有要查的说明。
    if charts::axes_meta(e).is_some() || charts::slice_meta(e).is_some() {
        return None;
    }
    if kind == "stamp" || e.pointer("/customData/dockStamp").is_some() {
        return e.get("text").and_then(Value::as_str).map(str::to_string);
    }
    match kind {
        "text" => original(e),
        _ => e
            .pointer("/label/text")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| {
                scene
                    .live()
                    .find(|t| t.get("containerId").and_then(Value::as_str) == Some(id))
                    .and_then(original)
            }),
    }
}

/// 反斜杠后面紧跟 n / t 的 LaTeX 命令：普通文字里写它们是要画出这几个字符（文字不排版），
/// 不当成多转义的换行。按反斜杠后面整段 ASCII 字母比，`\nUser` 这种照样算换行。
/// `\nu` `\ni` `\ne` 这种短的不放：普通文字里少见，放了会把「换行 + u / i / e」也放过。
const TEX_WORDS: &[&str] = &[
    "newline",
    "newpage",
    "noindent",
    "nonumber",
    "normalsize",
    "node",
    "nabla",
    "neq",
    "neg",
    "not",
    "notin",
    "nmid",
    "nexists",
    "nearrow",
    "nwarrow",
    "theta",
    "tau",
    "times",
    "text",
    "textbf",
    "textit",
    "texttt",
    "textrm",
    "textsf",
    "textsc",
    "textup",
    "textnormal",
    "textcolor",
    "tilde",
    "tiny",
    "title",
    "tag",
    "to",
    "top",
    "triangle",
    "tan",
    "tanh",
    "tfrac",
    "therefore",
];

/// 文字里多转义了一层的换行 / 制表。
struct Escapes {
    /// 换成真换行 / 制表之后的文字。
    fixed: String,
    newline: bool,
    tab: bool,
    /// 第一处在原文里的位置（字符下标），提示截取它附近的一段。
    first: usize,
}

/// 找多转义一层的 `\n` / `\t`：一串**奇数**个反斜杠后面紧跟 n / t（偶数个是转义过的反斜杠
/// 本身，比如要画出 `\\n`），而且不是 LaTeX 命令。改法只退这一层：最后一个反斜杠和字母换成
/// 真换行 / 制表，前面成对的各留一个。改完不会再命中。没有就是 `None`。
fn literal_escapes(text: &str) -> Option<Escapes> {
    let chars: Vec<char> = text.chars().collect();
    let mut fixed = String::with_capacity(text.len());
    let (mut newline, mut tab, mut first) = (false, false, None);
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '\\' {
            fixed.push(chars[i]);
            i += 1;
            continue;
        }
        let start = i;
        while i < chars.len() && chars[i] == '\\' {
            i += 1;
        }
        let run = i - start;
        let letter = chars.get(i).copied();
        let word: String = chars[i..]
            .iter()
            .take_while(|c| c.is_ascii_alphabetic())
            .collect();
        let escape = run % 2 == 1
            && matches!(letter, Some('n') | Some('t'))
            && !TEX_WORDS.contains(&word.as_str());
        if !escape {
            fixed.extend(std::iter::repeat_n('\\', run));
            continue;
        }
        fixed.extend(std::iter::repeat_n('\\', run / 2));
        if letter == Some('n') {
            fixed.push('\n');
            newline = true;
        } else {
            fixed.push('\t');
            tab = true;
        }
        first.get_or_insert(start + run - 1);
        i += 1;
    }
    first.map(|first| Escapes {
        fixed,
        newline,
        tab,
        first,
    })
}

/// 第一处多转义附近的一小段；真换行画成 ↵，和字面的 `\n` 分得开。
fn escape_snippet(text: &str, at: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    let from = at.saturating_sub(10);
    let to = (at + 12).min(chars.len());
    let mut out = String::new();
    if from > 0 {
        out.push('…');
    }
    out.extend(chars[from..to].iter().map(|&c| match c {
        '\n' => '↵',
        '\t' => '⇥',
        c => c,
    }));
    if to < chars.len() {
        out.push('…');
    }
    out
}

fn points_of(e: &Value) -> Option<Vec<(f64, f64)>> {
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

fn items(scene: &Scene) -> Vec<Item> {
    let mut out = Vec::new();
    for e in scene.live().chain(scene.pending.iter()) {
        if is_stamp_part(e) || e.get("containerId").and_then(Value::as_str).is_some() {
            continue;
        }
        let Some(id) = id_of(e) else { continue };
        // 布景本来就垫在底下，圈、下划线本来就压着别人；名字跟着人走。
        if figures::backdrop_meta(e).is_some() || figures::mark_target(e).is_some() {
            continue;
        }
        let kind = kind_of(e).to_string();
        let mut rect = Rect {
            x: num(e, "x"),
            y: num(e, "y"),
            w: num(e, "width").abs(),
            h: num(e, "height").abs(),
        };
        if kind == "text" {
            let t = e.get("text").and_then(Value::as_str).unwrap_or("");
            let f = opt_num(e, "fontSize").unwrap_or(20.0);
            let (w, h) = charts::text_size(t, f);
            // 骨架没有量过的尺寸：用估算；完整元素有就用它的。
            if rect.w < 1.0 {
                rect.w = w;
            }
            if rect.h < 1.0 {
                rect.h = h;
            }
        }
        let figure = figures::is_figure(e);
        if figure {
            let (x, y, w, h) = figures::solid_box(e);
            rect = Rect { x, y, w, h };
        }
        let pts = if matches!(kind.as_str(), "arrow" | "line") {
            points_of(e)
        } else {
            None
        };
        if let Some(p) = &pts {
            let (x0, x1) = p
                .iter()
                .fold((f64::MAX, f64::MIN), |a, q| (a.0.min(q.0), a.1.max(q.0)));
            let (y0, y1) = p
                .iter()
                .fold((f64::MAX, f64::MIN), |a, q| (a.0.min(q.1), a.1.max(q.1)));
            rect = Rect {
                x: x0,
                y: y0,
                w: x1 - x0,
                h: y1 - y0,
            };
        }
        let ends = (
            e.pointer("/start/id")
                .or_else(|| e.pointer("/startBinding/elementId"))
                .and_then(Value::as_str)
                .map(str::to_string),
            e.pointer("/end/id")
                .or_else(|| e.pointer("/endBinding/elementId"))
                .and_then(Value::as_str)
                .map(str::to_string),
        );
        let opacity = opt_num(e, "opacity").unwrap_or(100.0);
        let stamp = e.pointer("/customData/dockStamp").is_some();
        let chart = charts::axes_meta(e).is_some() || charts::plot_meta(e).is_some();
        // 半透明的大框是背景分区：本来就要盖住、包住别的图形。
        let zone = !stamp
            && !chart
            && matches!(kind.as_str(), "rectangle" | "ellipse" | "diamond")
            && opacity <= 40.0;
        let slice = charts::slice_meta(e).map(|m| (num(m, "cx"), num(m, "cy")));
        let source = source_text(scene, e, id, &kind);
        out.push(Item {
            id: id.to_string(),
            label: if matches!(kind.as_str(), "text" | "line") {
                None
            } else {
                label_of(scene, e, id)
            },
            kind,
            rect,
            opacity,
            pts,
            ends,
            zone,
            chart,
            slice,
            figure,
            font: opt_num(e, "fontSize").unwrap_or(20.0),
            source,
        });
    }
    out
}

/// 线段 a-b 在矩形里的长度（Liang-Barsky 裁剪）。
fn inside_len(a: (f64, f64), b: (f64, f64), r: &Rect) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let (mut lo, mut hi) = (0.0f64, 1.0f64);
    for (p, q) in [
        (-dx, a.0 - r.x),
        (dx, r.x + r.w - a.0),
        (-dy, a.1 - r.y),
        (dy, r.y + r.h - a.1),
    ] {
        if p == 0.0 {
            if q < 0.0 {
                return 0.0;
            }
            continue;
        }
        let t = q / p;
        if p < 0.0 {
            lo = lo.max(t);
        } else {
            hi = hi.min(t);
        }
    }
    if hi > lo {
        (hi - lo) * (dx * dx + dy * dy).sqrt()
    } else {
        0.0
    }
}

/// 两条线段在中段相交（不算端点附近）。
fn crossing(a: (f64, f64), b: (f64, f64), c: (f64, f64), d: (f64, f64)) -> Option<(f64, f64)> {
    let r = (b.0 - a.0, b.1 - a.1);
    let s = (d.0 - c.0, d.1 - c.1);
    let den = r.0 * s.1 - r.1 * s.0;
    if den.abs() < 1e-9 {
        return None;
    }
    let t = ((c.0 - a.0) * s.1 - (c.1 - a.1) * s.0) / den;
    let u = ((c.0 - a.0) * r.1 - (c.1 - a.1) * r.0) / den;
    let m = 0.04;
    (t > m && t < 1.0 - m && u > m && u < 1.0 - m).then_some((a.0 + t * r.0, a.1 + t * r.1))
}

fn path_len(p: &[(f64, f64)]) -> f64 {
    p.windows(2)
        .map(|w| ((w[1].0 - w[0].0).powi(2) + (w[1].1 - w[0].1).powi(2)).sqrt())
        .sum()
}

fn clip(s: &str) -> String {
    let one = s.replace('\n', " ");
    let mut out: String = one.chars().take(16).collect();
    if one.chars().count() > 16 {
        out.push('…');
    }
    out
}

/// 标签在框里要几行（中文哪儿都能断，英文按词断）。
fn label_lines(text: &str, font: f64, avail: f64) -> (usize, bool) {
    let mut lines = 0usize;
    let mut too_wide_word = false;
    for raw in text.split('\n') {
        let mut cur = 0.0f64;
        let mut n = 1usize;
        for word in raw.split_inclusive(' ') {
            let w = charts::text_size(word, font).0;
            let cjk = !word.is_ascii();
            if !cjk && w > avail {
                too_wide_word = true;
            }
            if cur + w > avail && cur > 0.0 {
                if cjk {
                    // 中文逐字断：多出来的部分算进新行。
                    let total = cur + w;
                    n += ((total - avail) / avail).ceil().max(1.0) as usize;
                    cur = (total - avail) % avail;
                } else {
                    n += 1;
                    cur = w;
                }
            } else if w > avail && cjk {
                n += ((w - avail) / avail).ceil() as usize;
                cur = w % avail;
            } else {
                cur += w;
            }
        }
        lines += n;
    }
    (lines.max(1), too_wide_word)
}

/// 查这些图形（和连着它们的箭头）；回人话提示。
pub fn check(scene: &Scene, touched: &[String]) -> Vec<Warning> {
    let all = items(scene);
    let stages: Vec<Rect> = scene
        .live()
        .chain(scene.pending.iter())
        .filter(|e| figures::backdrop_meta(e).is_some())
        .map(|e| Rect {
            x: num(e, "x"),
            y: num(e, "y"),
            w: num(e, "width"),
            h: num(e, "height"),
        })
        .collect();
    let mut focus: HashSet<&str> = touched.iter().map(String::as_str).collect();
    // 用绑着的那段文字自己的 id 改了标签：算到它的容器头上（标签的检查都挂在容器上）。
    for t in scene.live() {
        if let (Some(id), Some(container)) =
            (id_of(t), t.get("containerId").and_then(Value::as_str))
        {
            if touched.iter().any(|x| x == id) {
                focus.insert(container);
            }
        }
    }
    // 动了图形，连在它上面的箭头也重新排了：一起查。
    for it in &all {
        let hit = [&it.ends.0, &it.ends.1]
            .iter()
            .any(|e| e.as_deref().is_some_and(|x| touched.iter().any(|t| t == x)));
        if hit {
            focus.insert(it.id.as_str());
        }
    }
    let mut warns: Vec<Warning> = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();
    let mut pair = |a: &str, b: &str| {
        let k = if a < b {
            (a.to_string(), b.to_string())
        } else {
            (b.to_string(), a.to_string())
        };
        seen.insert(k)
    };
    let solid = |it: &Item| !matches!(it.kind.as_str(), "arrow" | "line") && it.opacity > 0.0;
    // 挪开某个图形时要避开的：别的实心图形。
    let others_of = |id: &str| -> Vec<Rect> {
        all.iter()
            .filter(|o| o.id != id && solid(o))
            .map(|o| o.rect)
            .collect()
    };

    for a in all.iter().filter(|i| focus.contains(i.id.as_str())) {
        // 0. 多转义一层的换行：模型在 JSON 里写成了 `\\n`，收到的是反斜杠加 n，原样画成两个
        //    字符。不替它换（画代码片段时就是要这两个字符），提示 + 给一份换成真换行的改法。
        if let Some(src) = a.source.as_deref() {
            if let Some(found) = literal_escapes(src) {
                let (what, want) = match (found.newline, found.tab) {
                    (true, true) => (
                        "反斜杠加 n / t",
                        "要换行 / 制表就在参数里放真正的换行 / 制表符",
                    ),
                    (false, true) => ("反斜杠加 t", "要制表就在参数里放真正的制表符"),
                    _ => ("反斜杠加 n", "要换行就在参数里放真正的换行"),
                };
                warns.push(Warning::with(
                    format!(
                        "「{}」的文字「{}」里有字面的{what}，会照原样画出反斜杠和字母：{want}（JSON 字符串里只转义一层）",
                        a.id,
                        escape_snippet(src, found.first)
                    ),
                    json!({ "update": [{ "id": a.id, "text": found.fixed }] }),
                ));
            }
        }
        // 0.5 场里的东西：出了画面、字小得看不清。
        if let Some(st) = stages.iter().find(|r| r.overlaps(&a.rect)) {
            if solid(a) && !a.zone && !a.rect.shrink(6.0).inside(st) {
                let dx = (st.x + 20.0 - a.rect.x).max(0.0)
                    + (st.x + st.w - 20.0 - a.rect.x - a.rect.w).min(0.0);
                let dy = (st.y + 20.0 - a.rect.y).max(0.0)
                    + (st.y + st.h - 20.0 - a.rect.y - a.rect.h).min(0.0);
                warns.push(Warning::with(
                    format!("「{}」有一截在这一场的画面外面（场内 1600×900）", a.id),
                    move_fix(&a.id, (dx.round(), dy.round())),
                ));
            }
            if a.kind == "text" && a.font < STAGE_FONT {
                warns.push(Warning::with(
                    format!(
                        "「{}」的字号 {:.0} 在视频里看不清：场里的字至少 {STAGE_FONT:.0}",
                        a.id, a.font
                    ),
                    json!({ "update": [{ "id": a.id, "fontSize": STAGE_FONT + 4.0 }] }),
                ));
            }
        }
        // 1. 重叠 / 盖住 / 太近
        if solid(a) {
            for b in all.iter().filter(|b| b.id != a.id && solid(b)) {
                if let (Some(ca), Some(cb)) = (a.slice, b.slice) {
                    if (ca.0 - cb.0).abs() < 1e-6 && (ca.1 - cb.1).abs() < 1e-6 {
                        continue;
                    }
                }
                // 人站在桌子后面、抱着东西是常事：盖住一大半才说；压着字、压着带字的图形才算错。
                if a.figure || b.figure {
                    let both = a.figure && b.figure;
                    let wordy = |i: &Item| {
                        i.kind == "text"
                            || i.label.as_ref().is_some_and(|(t, _)| !t.trim().is_empty())
                    };
                    let cover = a.rect.cover(&b.rect);
                    let bad = if both {
                        cover > 0.5
                    } else {
                        cover > 0.12 && (wordy(a) || wordy(b)) && !(a.zone || b.zone)
                    };
                    if bad && pair(&a.id, &b.id) {
                        let what = if both {
                            "叠在一起，看不清谁是谁：换个站位（pos）或缩小（size）"
                        } else {
                            "互相挡住，字看不全：挪开"
                        };
                        warns.push(Warning::with(
                            format!(
                                "「{}」（{}）和「{}」（{}）{what}",
                                a.id,
                                a.rect.span(),
                                b.id,
                                b.rect.span()
                            ),
                            move_fix(&a.id, push_out(&a.rect, &b.rect, 30.0, &others_of(&a.id))),
                        ));
                    }
                    continue;
                }
                let texts = a.kind == "text" && b.kind == "text";
                if a.rect.overlaps(&b.rect) {
                    let contained = a.rect.inside(&b.rect) || b.rect.inside(&a.rect);
                    if texts {
                        if pair(&a.id, &b.id) {
                            warns.push(Warning::with(
                                format!(
                                    "文字「{}」和「{}」互相盖住：挪开一个或缩短文字",
                                    a.id, b.id
                                ),
                                move_fix(
                                    &a.id,
                                    push_out(&a.rect, &b.rect, 20.0, &others_of(&a.id)),
                                ),
                            ));
                        }
                    } else if !(contained || a.chart || b.chart) && pair(&a.id, &b.id) {
                        warns.push(Warning::with(
                            format!(
                                "「{}」（{}）和「{}」（{}）部分重叠：挪开，或把一个完整放进另一个里",
                                a.id,
                                a.rect.span(),
                                b.id,
                                b.rect.span()
                            ),
                            move_fix(&a.id, push_out(&a.rect, &b.rect, 40.0, &others_of(&a.id))),
                        ));
                    }
                    continue;
                }
                let peers = texts || (a.label.is_some() && b.label.is_some() && !a.zone && !b.zone);
                if !peers {
                    continue;
                }
                let xo = (a.rect.x + a.rect.w).min(b.rect.x + b.rect.w) - a.rect.x.max(b.rect.x);
                let yo = (a.rect.y + a.rect.h).min(b.rect.y + b.rect.h) - a.rect.y.max(b.rect.y);
                let gap = if yo >= a.rect.h.min(b.rect.h) / 2.0 && xo <= 0.0 {
                    -xo
                } else if xo >= a.rect.w.min(b.rect.w) / 2.0 && yo <= 0.0 {
                    -yo
                } else {
                    f64::INFINITY
                };
                if gap < MIN_GAP && pair(&a.id, &b.id) {
                    // 沿着隔开的方向把 a 推到隔 40。
                    let more = (40.0 - gap).round();
                    let shift = if yo >= a.rect.h.min(b.rect.h) / 2.0 && xo <= 0.0 {
                        (if a.rect.x < b.rect.x { -more } else { more }, 0.0)
                    } else {
                        (0.0, if a.rect.y < b.rect.y { -more } else { more })
                    };
                    warns.push(Warning::with(
                        format!(
                            "「{}」和「{}」只隔 {:.0}：至少留 {MIN_GAP:.0}（建议 40 上下），看起来才是两样东西",
                            a.id, b.id, gap
                        ),
                        move_fix(&a.id, shift),
                    ));
                }
            }
        }
        // 2. 标签放不下
        if let (Some((text, font)), true) = (
            &a.label,
            matches!(a.kind.as_str(), "rectangle" | "ellipse" | "diamond"),
        ) {
            let (wk, hk) = match a.kind.as_str() {
                "ellipse" => (0.7, 0.7),
                "diamond" => (0.5, 0.5),
                _ => (1.0, 1.0),
            };
            let avail_w = (a.rect.w * wk - 10.0).max(8.0);
            let avail_h = a.rect.h * hk;
            let (lines, too_wide) = label_lines(text, *font, avail_w);
            let need_h = lines as f64 * font * 1.25 + 8.0;
            if too_wide || need_h > avail_h + 2.0 {
                warns.push(Warning::with(
                    format!(
                        "「{}」的标签「{}」要约 {lines} 行、{need_h:.0} 高，框只有 {:.0}×{:.0}：加宽 / 加高，或缩短标签",
                        a.id,
                        clip(text),
                        a.rect.w,
                        a.rect.h
                    ),
                    json!({ "ops": [{ "op": "fit_text", "ids": [a.id] }] }),
                ));
            }
        }
        // 3. 线 / 箭头
        if let Some(pts) = &a.pts {
            let own_ends: Vec<&str> = [&a.ends.0, &a.ends.1]
                .iter()
                .filter_map(|e| e.as_deref())
                .collect();
            let end_rects: Vec<Rect> = all
                .iter()
                .filter(|i| own_ends.contains(&i.id.as_str()))
                .map(|i| i.rect)
                .collect();
            let first = pts[0];
            let last = *pts.last().unwrap_or(&first);
            for b in all
                .iter()
                .filter(|b| b.id != a.id && solid(b) && !b.zone && !b.chart)
            {
                if own_ends.contains(&b.id.as_str()) {
                    continue;
                }
                // 箭头的端点在这个图形里（容器、图章框）：穿过它的边是应该的。
                if b.rect.contains_pt(first) || b.rect.contains_pt(last) {
                    continue;
                }
                if end_rects.iter().any(|r| r.inside(&b.rect)) {
                    continue;
                }
                let inner = b.rect.shrink(2.0);
                let through: f64 = pts.windows(2).map(|w| inside_len(w[0], w[1], &inner)).sum();
                // 普通线（时间轴、道路）上放标记是有意的：线只查有没有压字，箭头才查穿过图形。
                if a.kind == "line" && b.kind != "text" {
                    continue;
                }
                if through > 8.0 && pair(&a.id, &b.id) {
                    if b.kind == "text" {
                        warns.push(Warning::plain(format!(
                            "「{}」从文字「{}」上穿过去：把文字挪到线旁边（隔 20 左右）",
                            a.id, b.id
                        )));
                    } else {
                        warns.push(Warning::plain(format!(
                            "「{}」穿过了「{}」（不是它的两端）：挪开图形，或用 via 绕过去",
                            a.id, b.id
                        )));
                    }
                }
            }
            if a.kind == "arrow" {
                for b in all.iter().filter(|b| b.id != a.id && b.kind == "arrow") {
                    let Some(bp) = &b.pts else { continue };
                    let shared = [&a.ends.0, &a.ends.1]
                        .iter()
                        .any(|e| e.is_some() && (*e == &b.ends.0 || *e == &b.ends.1));
                    if shared {
                        continue;
                    }
                    let hit = pts
                        .windows(2)
                        .find_map(|w| bp.windows(2).find_map(|v| crossing(w[0], w[1], v[0], v[1])));
                    if let Some(at) = hit {
                        if pair(&a.id, &b.id) {
                            warns.push(Warning::plain(format!(
                                "箭头「{}」和「{}」在 ({:.0}, {:.0}) 交叉：挪图形让它们不交叉，或用 via 绕开",
                                a.id, b.id, at.0, at.1
                            )));
                        }
                    }
                }
                if let Some((text, font)) = &a.label {
                    let (lw, _) = charts::text_size(text, *font);
                    let len = path_len(pts);
                    if lw > len * 0.8 {
                        warns.push(Warning::plain(format!(
                            "箭头「{}」上的字「{}」约 {lw:.0} 宽，箭头才 {len:.0} 长，字会盖住箭头：把两端拉开，或把字放到箭头旁边",
                            a.id,
                            clip(text)
                        )));
                    }
                }
            }
        }
    }
    if warns.len() > MAX_WARNINGS {
        let more = warns.len() - MAX_WARNINGS;
        warns.truncate(MAX_WARNINGS);
        warns.push(Warning::plain(format!("还有 {more} 条类似的版面提示")));
    }
    warns
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::scene::apply_edit;
    use serde_json::json;

    fn scene(adds: Value) -> Scene {
        let mut s = Scene::default();
        apply_edit(&mut s, &json!({ "add": adds })).unwrap();
        s
    }

    fn ids(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn partial_overlap_and_text_cover() {
        let s = scene(json!([
            { "type": "rectangle", "id": "a", "x": 0, "y": 0, "width": 200, "height": 100 },
            { "type": "rectangle", "id": "b", "x": 150, "y": 50, "width": 200, "height": 100 },
            { "type": "rectangle", "id": "zone", "x": -50, "y": -50, "width": 600, "height": 400, "opacity": 30 },
            { "type": "text", "id": "t1", "x": 0, "y": 300, "text": "Hello world" },
            { "type": "text", "id": "t2", "x": 10, "y": 305, "text": "Hello world" }
        ]));
        let w = check(&s, &ids(&["a", "t1"]));
        assert!(
            w.iter()
                .any(|m| m.text.contains("「a」") && m.text.contains("部分重叠")),
            "{w:?}"
        );
        assert!(w.iter().any(|m| m.text.contains("互相盖住")), "{w:?}");
        // 量得出改法的带 fix：一份 canvas_edit 参数，挪开以后不再重叠。
        let fix = w
            .iter()
            .find(|m| m.text.contains("部分重叠"))
            .and_then(|m| m.fix.clone())
            .expect("重叠带 fix");
        let mut fixed = s.clone();
        crate::canvas::scene::apply_edit(&mut fixed, &fix).unwrap();
        assert!(
            !check(&fixed, &ids(&["a"]))
                .iter()
                .any(|m| m.text.contains("「a」") && m.text.contains("部分重叠")),
            "照 fix 改完不再重叠：{fix}"
        );
        assert!(
            !w.iter().any(|m| m.text.contains("zone")),
            "完整包住的背景区不算：{w:?}"
        );
        assert!(check(&s, &ids(&["zone"]))
            .iter()
            .all(|m| !m.text.contains("部分重叠")));
    }

    /// 模型把换行多转义了一层（JSON 里写成 `\\n`），画布收到的是反斜杠加 n，原样画成两个
    /// 字符。提示带一份改法：换成真正的换行；照改完不再提示。真正的换行不提示。
    #[test]
    fn literal_escape_in_text_is_flagged_with_a_fix() {
        let s = scene(json!([
            { "type": "rectangle", "id": "box", "x": 0, "y": 0, "width": 400, "height": 160,
              "text": "dock-triggers · /loop\\n定时 / cron\\n[待加] Webhook" },
            { "type": "text", "id": "note", "x": 0, "y": 300, "text": "第一行\\t缩进" },
            { "type": "rectangle", "id": "ok", "x": 600, "y": 0, "width": 400, "height": 160,
              "text": "真的\n换行" },
            { "type": "rectangle", "id": "far", "x": 600, "y": 400, "width": 200, "height": 80 },
            { "type": "arrow", "id": "edge", "from": "ok", "to": "far", "text": "a\\nb" }
        ]));
        let w = check(&s, &ids(&["box", "note", "ok", "edge"]));
        let flagged: Vec<&Warning> = w.iter().filter(|m| m.text.contains("反斜杠")).collect();
        let named = |id: &str| {
            flagged
                .iter()
                .any(|m| m.text.contains(&format!("「{id}」")))
        };
        assert!(named("box") && named("note") && named("edge"), "{w:?}");
        assert!(!named("ok"), "真正的换行不提示：{w:?}");

        let mut fixed = s.clone();
        for m in &flagged {
            crate::canvas::scene::apply_edit(&mut fixed, m.fix.as_ref().expect("带 fix")).unwrap();
        }
        // 骨架和完整元素都认：图形的标签、文字元素的原文。
        let text_of = |id: &str| -> String {
            let e = fixed
                .live()
                .chain(fixed.pending.iter())
                .find(|e| id_of(e) == Some(id))
                .unwrap_or_else(|| panic!("没有 {id}"));
            source_text(&fixed, e, id, kind_of(e)).unwrap_or_default()
        };
        assert_eq!(
            text_of("box"),
            "dock-triggers · /loop\n定时 / cron\n[待加] Webhook"
        );
        assert_eq!(text_of("edge"), "a\nb");
        assert_eq!(text_of("note"), "第一行\t缩进");
        assert!(
            !check(&fixed, &ids(&["box", "note", "edge"]))
                .iter()
                .any(|m| m.text.contains("反斜杠")),
            "照 fix 改完不再提示"
        );
    }

    fn escape_hits(w: &[Warning]) -> Vec<&Warning> {
        w.iter().filter(|m| m.text.contains("反斜杠")).collect()
    }

    /// 审阅 #378：反斜杠的个数要算——偶数个是转义过的反斜杠本身（要画出 `\\n`），不提示；
    /// 奇数个时最后一个和 n 是多出来的那层转义，前面成对的各留一个。fix 是完整的一份
    /// `update`（只带 id 和 text），照改完位置、尺寸、颜色都不变，也不再提示。
    #[test]
    fn literal_escape_counts_backslashes_and_the_fix_is_exact() {
        let s = scene(json!([
            { "type": "rectangle", "id": "even", "x": 0, "y": 0, "width": 300, "height": 100,
              "text": "printf(\"a\\\\n\")" },
            { "type": "rectangle", "id": "odd", "x": 0, "y": 200, "width": 300, "height": 100,
              "color": "green", "text": "x\\\\\\ny" },
            { "type": "rectangle", "id": "plain", "x": 0, "y": 400, "width": 300, "height": 100,
              "color": "blue", "text": "Step 1\\nLoad data" }
        ]));
        let w = check(&s, &ids(&["even", "odd", "plain"]));
        let hits = escape_hits(&w);
        let named = |id: &str| hits.iter().find(|m| m.text.contains(&format!("「{id}」")));
        assert!(named("even").is_none(), "偶数个反斜杠是要画出来的：{w:?}");
        assert_eq!(
            named("odd").and_then(|m| m.fix.clone()),
            Some(json!({ "update": [{ "id": "odd", "text": "x\\\ny" }] })),
            "三个反斜杠：前面一对留一个，最后一个和 n 换成真换行"
        );
        assert_eq!(
            named("plain").and_then(|m| m.fix.clone()),
            Some(json!({ "update": [{ "id": "plain", "text": "Step 1\nLoad data" }] })),
            "后面跟英文单词照样是换行"
        );

        let before = s.clone();
        let mut fixed = s.clone();
        for id in ["odd", "plain"] {
            apply_edit(&mut fixed, named(id).unwrap().fix.as_ref().unwrap()).unwrap();
        }
        for id in ["odd", "plain"] {
            let pick = |sc: &Scene| {
                let e = sc
                    .live()
                    .chain(sc.pending.iter())
                    .find(|e| id_of(e) == Some(id))
                    .unwrap()
                    .clone();
                [
                    "x",
                    "y",
                    "width",
                    "height",
                    "strokeColor",
                    "backgroundColor",
                    "color",
                ]
                .map(|k| e.get(k).cloned())
            };
            assert_eq!(
                pick(&before),
                pick(&fixed),
                "「{id}」照 fix 改完别的字段不变"
            );
        }
        assert!(
            escape_hits(&check(&fixed, &ids(&["odd", "plain"]))).is_empty(),
            "照 fix 改完不再提示"
        );
    }

    /// 审阅 #378：LaTeX 命令（`\nabla`、`\theta`、`\textbf`……）开头的不算多转义的换行；
    /// 公式元素（`math`）的 LaTeX 不查。
    #[test]
    fn latex_commands_are_not_escapes() {
        let s = scene(json!([
            { "type": "rectangle", "id": "tex", "x": 0, "y": 0, "width": 400, "height": 100,
              "text": "\\nabla f = \\theta \\times \\textbf{x}\\newline" },
            { "type": "math", "id": "eq", "x": 0, "y": 200, "tex": "\\nabla \\cdot \\theta" }
        ]));
        let w = check(&s, &ids(&["tex", "eq"]));
        assert!(escape_hits(&w).is_empty(), "{w:?}");

        // 复审 #378：表里补了常见的 `\newpage` `\noindent` `\node` `\tiny` `\title`……；
        // `\nu` `\ni` `\ne` 去掉了——普通文字里少见，留着会把「换行 + u / i / e」放过。
        let s = scene(json!([
            { "type": "rectangle", "id": "more", "x": 0, "y": 0, "width": 400, "height": 100,
              "text": "\\newpage \\noindent \\node \\tiny \\title{x} \\tag{1}" },
            { "type": "rectangle", "id": "short", "x": 0, "y": 200, "width": 400, "height": 100,
              "text": "A\\ni B\\nu C\\ne" }
        ]));
        let w = check(&s, &ids(&["more", "short"]));
        let hits = escape_hits(&w);
        assert!(!hits.iter().any(|m| m.text.contains("「more」")), "{w:?}");
        assert_eq!(
            hits.iter()
                .find(|m| m.text.contains("「short」"))
                .and_then(|m| m.fix.clone()),
            Some(json!({ "update": [{ "id": "short", "text": "A\ni B\nu C\ne" }] }))
        );
    }

    /// 复审 #378：坐标轴的代理也带 `customData.dockStamp`（`chart/axes`），不能当图章读它的
    /// `text`；扇区、坐标轴的标签不在这项检查里（文档写明了）。
    #[test]
    fn chart_proxies_are_not_read_as_stamps() {
        let axes = json!({ "type": "rectangle", "id": "ax", "text": "a\\nb",
            "customData": { "dockStamp": "chart/axes", "dockAxes": { "domain": [0, 1] } } });
        assert_eq!(
            source_text(&Scene::default(), &axes, "ax", "rectangle"),
            None
        );
        let stamp = json!({ "type": "rectangle", "id": "db", "text": "a\\nb",
            "customData": { "dockStamp": "sys/relational-db" } });
        assert_eq!(
            source_text(&Scene::default(), &stamp, "db", "rectangle").as_deref(),
            Some("a\\nb")
        );
    }

    /// 审阅 #378：这次没碰到的不翻旧账；图章说明也查（存在 `customData.dockStampLabel`，
    /// 改法照样是 `update` 它的 text）；用绑着的那段文字自己的 id 改标签，算到容器头上。
    #[test]
    fn literal_escape_scope_stamps_and_bound_labels() {
        let s = scene(json!([
            { "type": "rectangle", "id": "old", "x": 0, "y": 0, "width": 300, "height": 100,
              "text": "旧的\\n没动过" },
            { "type": "stamp", "id": "db", "stamp": "sys/relational-db", "x": 0, "y": 300,
              "text": "订单库\\n主从" }
        ]));
        let w = check(&s, &ids(&["db"]));
        let hits = escape_hits(&w);
        assert!(
            !hits.iter().any(|m| m.text.contains("「old」")),
            "没碰到的不提示：{w:?}"
        );
        let stamp = hits
            .iter()
            .find(|m| m.text.contains("「db」"))
            .unwrap_or_else(|| panic!("图章说明要查：{w:?}"));
        let mut fixed = s.clone();
        apply_edit(&mut fixed, stamp.fix.as_ref().unwrap()).unwrap();
        let caption = fixed
            .live()
            .chain(fixed.pending.iter())
            .find(|e| id_of(e) == Some("db"))
            .and_then(|e| source_text(&fixed, e, "db", kind_of(e)))
            .unwrap_or_default();
        assert_eq!(caption, "订单库\n主从");

        // 界面画出来以后，标签是一段绑着的文字、有自己的 id：用它改，提示算到容器 old 上。
        let drawn = Scene {
            elements: vec![
                json!({ "type": "rectangle", "id": "old", "x": 0, "y": 0, "width": 300, "height": 100,
                    "isDeleted": false }),
                json!({ "type": "text", "id": "old-label", "containerId": "old", "x": 10, "y": 30,
                    "width": 200, "height": 25, "fontSize": 20, "isDeleted": false,
                    "text": "旧的\\n没动过", "originalText": "旧的\\n没动过" }),
            ],
            ..Scene::default()
        };
        let w = check(&drawn, &ids(&["old-label"]));
        let hit = escape_hits(&w)
            .into_iter()
            .find(|m| m.text.contains("「old」"))
            .unwrap_or_else(|| panic!("{w:?}"));
        assert_eq!(
            hit.fix,
            Some(json!({ "update": [{ "id": "old", "text": "旧的\n没动过" }] }))
        );
    }

    /// 只有 `\t` 时提示说「制表」，不说「换行」；片段里真换行画成 ↵，和字面的 `\n` 分得开。
    #[test]
    fn literal_escape_hint_names_what_it_found() {
        let s = scene(json!([
            { "type": "text", "id": "tab", "x": 0, "y": 0, "text": "名字\\t值" },
            { "type": "text", "id": "mix", "x": 0, "y": 200, "text": "第一行\n第二行\\n第三行" }
        ]));
        let w = check(&s, &ids(&["tab", "mix"]));
        let tab = w.iter().find(|m| m.text.contains("「tab」")).unwrap();
        assert!(
            tab.text.contains("制表") && !tab.text.contains("换行"),
            "{}",
            tab.text
        );
        let mix = w.iter().find(|m| m.text.contains("「mix」")).unwrap();
        assert!(
            mix.text.contains("↵") && mix.text.contains("\\n"),
            "{}",
            mix.text
        );
    }

    #[test]
    fn label_too_long_and_gap_too_small() {
        let s = scene(json!([
            { "type": "rectangle", "id": "a", "x": 0, "y": 0, "width": 80, "height": 40, "text": "A very long label for a tiny box" },
            { "type": "rectangle", "id": "b", "x": 85, "y": 0, "width": 200, "height": 40, "text": "B" },
            { "type": "rectangle", "id": "c", "x": 400, "y": 0, "width": 200, "height": 80, "text": "fits" }
        ]));
        let w = check(&s, &ids(&["a", "c"]));
        assert!(w.iter().any(|m| m.text.contains("「a」的标签")), "{w:?}");
        assert!(w.iter().any(|m| m.text.contains("只隔 5")), "{w:?}");
        let label = w.iter().find(|m| m.text.contains("「a」的标签")).unwrap();
        assert_eq!(
            label.fix.as_ref().unwrap()["ops"][0]["op"],
            "fit_text",
            "标签放不下的 fix 是 fit_text"
        );
        assert!(label.line().contains("修：canvas_edit"), "{}", label.line());
        assert!(!w.iter().any(|m| m.text.contains("「c」的标签")), "{w:?}");
    }

    #[test]
    fn arrows_through_shapes_text_and_each_other() {
        let s = scene(json!([
            { "type": "rectangle", "id": "a", "x": 0, "y": 0, "width": 100, "height": 60 },
            { "type": "rectangle", "id": "b", "x": 500, "y": 0, "width": 100, "height": 60 },
            { "type": "rectangle", "id": "mid", "x": 250, "y": 200, "width": 100, "height": 60 },
            { "type": "text", "id": "note", "x": 280, "y": 20, "text": "note" },
            { "type": "line", "id": "l", "points": [[50, 30], [550, 30]] },
            { "type": "arrow", "id": "v", "points": [[300, -100], [300, 400]] },
            { "type": "arrow", "id": "h", "points": [[0, 150], [600, 150]], "text": "a really long label on a line" }
        ]));
        let w = check(&s, &ids(&["l", "v", "h"]));
        assert!(
            w.iter()
                .any(|m| m.text.contains("「l」从文字「note」上穿过去")),
            "{w:?}"
        );
        assert!(
            w.iter().any(|m| m.text.contains("「v」穿过了「mid」")),
            "{w:?}"
        );
        assert!(w.iter().any(|m| m.text.contains("交叉")), "{w:?}");
        // 连在两个图形之间、自动绕开障碍的箭头：不报
        let s2 = scene(json!([
            { "type": "rectangle", "id": "a", "x": 0, "y": 0, "width": 100, "height": 60 },
            { "type": "rectangle", "id": "b", "x": 500, "y": 0, "width": 100, "height": 60 },
            { "type": "rectangle", "id": "mid", "x": 250, "y": 0, "width": 100, "height": 60 },
            { "type": "arrow", "id": "ab", "from": "a", "to": "b" }
        ]));
        let w2 = check(&s2, &ids(&["ab"]));
        assert!(!w2.iter().any(|m| m.text.contains("穿过")), "{w2:?}");
    }
}
