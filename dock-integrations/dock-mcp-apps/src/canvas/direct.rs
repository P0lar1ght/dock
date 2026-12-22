//! 演出提示：一段讲解演完，量一量「好不好看」里量得出来的几条，指名道姓地告诉模型改哪几步。
//!
//! 手册里写了怎么导演，但模型写着写着就退回「旁白 + 图解」。版面提示管「看不看得清」，这里管「有没有在演」：
//! 有没有人开口、台上有没有人、讲的时候画面动不动、东西是真的递过去还是只画箭头、表情变不变。
//! 只看回放记录，不拦、不改，一次最多说 [`MAX`] 条最要紧的。

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use super::scene::id_of;
use super::steps::{phrase_at, speech_seconds};

/// 短的（聊天里随手讲几步）不评。
const MIN_STEPS: usize = 6;
const MAX: usize = 4;

fn beats(r: &Value) -> impl Iterator<Item = &Value> {
    r.get("beats")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|b| b.get("op").and_then(Value::as_str) != Some("scene"))
}

fn shapes(b: &Value) -> impl Iterator<Item = &Value> {
    [b.get("set"), b.get("setPending")]
        .into_iter()
        .flatten()
        .filter_map(Value::as_array)
        .flatten()
}

fn data<'a>(e: &'a Value, key: &str) -> Option<&'a Value> {
    e.get("customData")?.get(key)
}

/// 「3–6、9」。
fn ranges(steps: &BTreeSet<usize>) -> String {
    let mut out: Vec<(usize, usize)> = Vec::new();
    for &n in steps {
        match out.last_mut() {
            Some((_, b)) if *b + 1 == n => *b = n,
            _ => out.push((n, n)),
        }
    }
    out.iter()
        .map(|(a, b)| {
            if a == b {
                a.to_string()
            } else {
                format!("{a}–{b}")
            }
        })
        .collect::<Vec<_>>()
        .join("、")
}

/// `run`：最近一次讲解的全部步骤（接着演的也在里面）。
pub fn notes(run: &[Value]) -> Vec<String> {
    let staged = run.iter().any(|r| r.get("scene").is_some());
    if run.len() < MIN_STEPS || !staged {
        return Vec::new();
    }
    let mut speaking = 0usize;
    // 场 → 这一场上过台的人（和有表情的东西）。
    let mut cast: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut place = String::new();
    let mut empty = BTreeSet::new();
    let mut still: Vec<(usize, f64)> = Vec::new();
    let mut arrows = BTreeSet::new();
    let (mut arrow_count, mut thrown) = (0usize, 0usize);
    let mut faces: BTreeSet<String> = BTreeSet::new();
    let (mut people, mut things) = (BTreeSet::new(), BTreeSet::new());

    for (i, r) in run.iter().enumerate() {
        let n = i + 1;
        if let Some(id) = r.pointer("/scene/id").and_then(Value::as_str) {
            place = id.to_string();
        }
        let on = cast.entry(place.clone()).or_default();
        let said = r.get("say").and_then(Value::as_str).unwrap_or("");
        let seconds = speech_seconds(said);
        if r.get("who").is_some() {
            speaking += 1;
        }
        let mut last = 0.0f64;
        let mut moves = 0usize;
        for b in beats(r) {
            moves += 1;
            last = last.max(match b.get("at") {
                Some(Value::String(p)) => phrase_at(said, p).unwrap_or(0.0) * seconds,
                Some(v) => v.as_f64().unwrap_or(0.0),
                None => last,
            });
            if b.pointer("/cue/kind").and_then(Value::as_str) == Some("send")
                && b.pointer("/cue/as").is_some()
            {
                thrown += 1;
            }
            if b.get("op").and_then(Value::as_str) == Some("move") {
                thrown += 1;
            }
            for e in shapes(b) {
                let Some(id) = id_of(e) else { continue };
                let who = data(e, "dockActor");
                let thing = data(e, "dockProp");
                if let Some(mood) = who
                    .or(thing)
                    .and_then(|d| d.get("mood"))
                    .and_then(Value::as_str)
                {
                    faces.insert(mood.to_string());
                    on.insert(id.to_string());
                }
                if who.is_some() {
                    on.insert(id.to_string());
                    people.insert(id.to_string());
                } else if thing.is_some() {
                    things.insert(id.to_string());
                }
                if e.get("type").and_then(Value::as_str) == Some("arrow")
                    && b.get("op").and_then(Value::as_str) == Some("edit")
                {
                    arrow_count += 1;
                    arrows.insert(n);
                }
            }
            // 擦掉的、退场的不算还在台上。
            for id in b
                .get("drop")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if let Some(id) = id.as_str() {
                    on.remove(id);
                }
            }
        }
        let host = r.get("host").and_then(Value::as_bool) != Some(false);
        if !host && on.is_empty() && r.get("who").is_none() {
            empty.insert(n);
        }
        // 一口气讲好几秒，画面早就停了。
        let quiet = seconds - last;
        if seconds > 5.0 && (moves <= 1 || quiet > 4.5) {
            still.push((n, if moves == 0 { seconds } else { quiet }));
        }
    }

    let total = run.len();
    let mut out = Vec::new();
    if speaking * 4 < total {
        let mut names: Vec<String> = people.iter().take(3).cloned().collect();
        names.extend(things.iter().take(3).cloned());
        let who = names
            .iter()
            .map(|n| format!("「{n}」"))
            .collect::<Vec<_>>()
            .join("");
        out.push(format!(
            "{total} 步里只有 {speaking} 步是台上的人自己说的，其余全是旁白，像在念课件。再挑 {} 步改成角色开口：写 `who`，说他自己的话（发问、抱怨、吹牛、吓一跳）。{}",
            (total.div_ceil(3)).saturating_sub(speaking).max(1),
            if who.is_empty() {
                "先请一个人上台（`actor`）".to_string()
            } else {
                format!("能开口的有 {who}；东西给了 `mood` 就有脸、有手，也能说话")
            }
        ));
    }
    if !empty.is_empty() {
        out.push(format!(
            "第 {} 步台上一张脸都没有（主持 `host: false`，也没有人物）：让主持留下来边画边讲（去掉 `host: false`），或者给主角一个 `mood`，让它自己去经历这件事",
            ranges(&empty)
        ));
    }
    if arrow_count >= 3 && thrown < 2 {
        out.push(format!(
            "第 {} 步画了 {arrow_count} 支箭头，可没有东西真的动过：谁给了谁什么，就让它飞过去（`send` 带 `as`: letter / package / coin / ball …），或者让那样东西自己走（`move`）、自己弹开（`motion`）",
            ranges(&arrows)
        ));
    }
    still.sort_by(|a, b| b.1.total_cmp(&a.1));
    if !still.is_empty() {
        let list = still
            .iter()
            .take(3)
            .map(|(n, s)| format!("第 {n} 步最后 {s:.0} 秒"))
            .collect::<Vec<_>>()
            .join("、");
        out.push(format!(
            "{list}画面是停住的：每半句话配一个动作（来一样东西、谁有反应、镜头推近），`at` 写那半句里的词；没有可演的就把话说短"
        ));
    }
    if (faces.len() < 3 && !people.is_empty()) || (faces.is_empty() && !things.is_empty()) {
        out.push(
            "从头到尾差不多一个表情：麻烦来的时候怕、解决的时候乐，中间有疑惑有得意（`act` 的 `mood` + `pose`），观众跟着他走".into(),
        );
    }
    out.truncate(MAX);
    out
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

    use super::super::scene::Scene;
    use super::super::steps::apply_run_steps;

    fn direction(steps: Value) -> Vec<String> {
        let mut s = Scene::default();
        apply_run_steps(&mut s, &json!({ "steps": steps }))
            .unwrap()
            .direction
    }

    /// 上过台的人被清场擦掉以后，那几步台上就是没人；说完话退场的那一步不算。
    #[test]
    fn a_cleared_stage_counts_as_empty() {
        let bar = |id: &str, x: i32| json!({ "host": false, "say": "再看这一根。", "do": [{ "add": [{ "type": "rectangle", "id": id, "x": x, "y": 400, "width": 120, "height": 300 }] }] });
        let out = direction(json!([
            { "scene": { "id": "a", "backdrop": "paper" }, "host": false, "say": "它来了。", "do": [{ "prop": "atom", "id": "air", "mood": "happy" }] },
            { "who": "air", "host": false, "say": "我撞！", "do": [{ "act": "air", "mood": "furious" }] },
            { "who": "air", "host": false, "say": "先走啦。", "do": [{ "exit": "air", "how": "poof" }] },
            bar("b1", 200),
            bar("b2", 500),
            { "say": "看懂了吗？", "do": [{ "pulse": "b2" }] },
        ]));
        let hit: Vec<&String> = out.iter().filter(|n| n.contains("一张脸都没有")).collect();
        assert_eq!(hit.len(), 1, "{out:?}");
        assert!(hit[0].starts_with("第 4–5 步"), "{hit:?}");
    }

    /// 旁白 + 图解：没人开口、台上没脸、只画箭头、画面停住，逐条点名。
    #[test]
    fn a_narrated_diagram_is_told_what_is_missing() {
        let mut steps = vec![
            json!({ "scene": { "id": "air", "backdrop": "sky" }, "host": false, "say": "阳光冲进大气层，一头撞上数不清的空气分子。", "do": [
                { "prop": "sun", "id": "sun", "pos": "far-left lower" },
                { "prop": "atom", "id": "m1", "pos": "center middle", "at": "撞上" },
            ] }),
            json!({ "host": false, "say": "蓝光波长短，一撞上空气分子，就被弹向四面八方。", "do": [
                { "type": "arrow", "id": "b1", "from": "m1", "to": [540, 300], "at": "四面八方" },
                { "type": "arrow", "id": "b2", "from": "m1", "to": [1060, 300], "at": "四面八方" },
                { "type": "arrow", "id": "b3", "from": "m1", "to": [520, 470], "at": "四面八方" },
            ] }),
        ];
        for _ in 0..4 {
            steps.push(json!({ "host": false, "say": "关键在大小：空气分子比光的波长还要小得多，所以这件事才会发生。", "do": [{ "pulse": "m1", "at": "关键" }] }));
        }
        let d = direction(json!(steps));
        assert_eq!(d.len(), 4, "{d:#?}");
        assert!(d[0].contains("6 步里只有 0 步") && d[0].contains("「m1」"));
        assert!(d[1].contains("第 1–6 步台上一张脸都没有"));
        assert!(d[2].contains("第 2 步画了 3 支箭头"));
        assert!(d[3].contains("停住"));
    }

    /// 手册里的样片自己过得去；随手讲几步的不评。
    #[test]
    fn a_real_performance_and_a_short_one_get_no_notes() {
        let film = include_str!("../../skills/canvas-mcp/references/film.md");
        let script = film.split("```json").nth(1).unwrap();
        let script: Value = serde_json::from_str(script.split("```").next().unwrap()).unwrap();
        let d = direction(script["steps"].clone());
        assert!(d.is_empty(), "{d:#?}");
        let short = json!([{ "scene": "room", "host": false, "say": "一二三四五六七八九十一二三四五六七八九十一二三四五六七八九十。" }]);
        assert!(direction(short).is_empty());
    }
}
