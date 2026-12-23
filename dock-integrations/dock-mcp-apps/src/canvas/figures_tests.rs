use serde_json::{json, Value};

use super::*;
use crate::canvas::scene::{apply_edit, Scene};
use crate::canvas::steps::apply_run_steps;

fn run(scene: &mut Scene, steps: Value) -> crate::canvas::steps::RunStepsReport {
    apply_run_steps(scene, &json!({ "steps": steps })).unwrap()
}
fn fail(scene: &mut Scene, steps: Value) -> String {
    let before = scene.clone();
    let e = apply_run_steps(scene, &json!({ "steps": steps })).unwrap_err();
    assert_eq!(*scene, before, "出错整次不改");
    e
}
fn stand(s: &Scene, id: &str) -> (f64, f64) {
    let (x, y, _) = stand_of(s.shape(id).unwrap()).unwrap();
    (x.round(), y.round())
}
fn step(s: &Scene, i: usize) -> &Value {
    &s.trace[i]
}

#[test]
fn every_alias_points_at_something_that_exists() {
    for list in [
        List::Roles,
        List::Poses,
        List::Moods,
        List::Emotes,
        List::Props,
        List::States,
        List::Backdrops,
        List::Fx,
        List::Motions,
    ] {
        let names = list.names();
        assert!(names.len() > 5, "{list:?} 名单是空的");
        for (to, from) in list.aliases() {
            assert!(
                names.contains(to) || *to == "none",
                "{list:?}：别名指向不存在的 {to}"
            );
            for f in from.split(' ') {
                // 别名不许盖住名单里本来就有的名字。
                assert!(
                    !names.contains(&f),
                    "{list:?}：{f} 本来就有，不该当 {to} 的别名"
                );
                assert_eq!(pick(list, f).as_deref(), Ok(*to), "{list:?} {f}");
            }
        }
    }
}

#[test]
fn names_are_forgiving_but_typos_get_a_suggestion() {
    assert_eq!(pick(List::Props, "Traffic Light").unwrap(), "traffic-light");
    assert_eq!(pick(List::Props, "envelope").unwrap(), "letter");
    assert_eq!(pick(List::Poses, "running").unwrap(), "run");
    assert_eq!(pick(List::Poses, "typing").unwrap(), "type");
    assert_eq!(pick(List::Roles, "用户").unwrap(), "me");
    let e = pick(List::Props, "servr").unwrap_err();
    assert!(e.contains("server"), "{e}");
    let e = pick(List::Props, "qwertyuiop").unwrap_err();
    assert!(e.contains("canvas_library"), "{e}");
}

#[test]
fn positions_read_columns_rows_and_chinese() {
    let p = |s| parse_pos(s).map(|p| (p.x, p.row));
    assert_eq!(p("left"), Some((Some(370.0), None)));
    assert_eq!(p("far-left"), Some((Some(160.0), None)));
    assert_eq!(p("right top"), Some((Some(1230.0), Some("top"))));
    assert_eq!(p("top-left"), Some((Some(370.0), Some("top"))));
    assert_eq!(p("middle"), Some((None, Some("middle"))));
    assert_eq!(p("左上"), Some((Some(370.0), Some("top"))));
    assert_eq!(p("右边"), Some((Some(1230.0), None)));
    assert_eq!(p("somewhere"), None);
}

#[test]
fn figures_stand_where_told_and_read_back_the_same_way() {
    let mut s = Scene::default();
    apply_edit(
        &mut s,
        &json!({ "add": [
            { "actor": "developer", "id": "li", "x": 300, "y": 500, "pose": "typing", "mood": "happy", "label": "小李" },
            { "type": "prop", "kind": "server", "id": "srv", "x": 800, "y": 500, "size": "big", "level": 70 },
        ] }),
    )
    .unwrap();
    assert_eq!(stand(&s, "li"), (300.0, 500.0));
    assert_eq!(stand(&s, "srv"), (800.0, 500.0));
    let li = s.shape("li").unwrap();
    assert_eq!(
        li["customData"]["dockActor"],
        json!({ "role": "dev", "pose": "type", "mood": "happy" })
    );
    assert_eq!(
        s.shape("srv").unwrap()["customData"]["dockProp"]["level"],
        json!(0.7)
    );
    // 名字写在脚下，是他的部件：一起走。
    let name = s.shape("li__name").unwrap().clone();
    assert_eq!(name["text"], "小李");
    assert_eq!(s.shape("li").unwrap()["groupIds"], name["groupIds"]);
    assert!(s.shape("srv").unwrap().get("groupIds").is_none());
    apply_edit(
        &mut s,
        &json!({ "update": [{ "id": "li", "x": 500, "pose": "cheer" }] }),
    )
    .unwrap();
    assert_eq!(stand(&s, "li"), (500.0, 500.0));
    assert_eq!(
        num(s.shape("li__name").unwrap(), "x"),
        num(&name, "x") + 200.0
    );
    // 换姿势没说情绪：旧情绪不留着。
    assert_eq!(
        s.shape("li").unwrap()["customData"]["dockActor"],
        json!({ "role": "dev", "pose": "cheer" })
    );
    let (text, out) = crate::canvas::scene::summary(&s);
    assert!(
        text.contains("actor id=li「dev pose=cheer」 站在(500,500)"),
        "{text}"
    );
    let patch = &out["patches"][0];
    assert_eq!(
        (&patch["type"], &patch["role"], &patch["x"], &patch["y"]),
        (&json!("actor"), &json!("dev"), &json!(500.0), &json!(500.0))
    );
    apply_edit(&mut s, &json!({ "delete": ["li"] })).unwrap();
    assert!(s.shape("li__name").is_none());
}

/// 画出来的人：起名、改名、去名字，人和名字始终同组或都不成组；用户自己编的组留着。
#[test]
fn a_drawn_figure_shares_a_group_with_its_name() {
    let mut s = Scene::default();
    s.elements.push(json!({
        "type": "image", "id": "li", "x": 0.0, "y": 0.0, "width": 100.0, "height": 200.0,
        "version": 3, "versionNonce": 1, "isDeleted": false, "groupIds": ["mine"],
        "customData": { "dockActor": { "role": "dev" } },
    }));
    for label in ["小李", "老李"] {
        apply_edit(
            &mut s,
            &json!({ "update": [{ "id": "li", "label": label }] }),
        )
        .unwrap();
        assert_eq!(
            s.shape("li").unwrap()["groupIds"],
            json!(["li-g", "mine"]),
            "{label}"
        );
        assert_eq!(s.shape("li__name").unwrap()["groupIds"], json!(["li-g"]));
    }
    apply_edit(&mut s, &json!({ "update": [{ "id": "li", "label": "" }] })).unwrap();
    assert!(s.shape("li__name").is_none());
    assert_eq!(s.shape("li").unwrap()["groupIds"], json!(["mine"]));
}

#[test]
fn a_drawn_figure_changes_in_place_and_keeps_its_layer() {
    let mut s = Scene::default();
    apply_edit(
        &mut s,
        &json!({ "add": [{ "actor": "me", "id": "a", "x": 0, "y": 0 }] }),
    )
    .unwrap();
    let mut done = s.pending.remove(0);
    done["version"] = json!(3);
    done["index"] = json!("a1");
    s.elements.push(done);
    apply_edit(
        &mut s,
        &json!({ "update": [{ "id": "a", "pose": "wave" }] }),
    )
    .unwrap();
    assert!(s.pending.is_empty(), "不退回骨架");
    assert_eq!(s.elements[0]["customData"]["dockActor"]["pose"], "wave");
    assert_eq!(s.elements[0]["index"], "a1");
    assert!(num(&s.elements[0], "version") > 3.0);
}

#[test]
fn a_scene_gets_its_own_panel_and_its_own_coordinates() {
    let mut s = Scene::default();
    apply_edit(&mut s, &json!({ "add": [{ "type": "rectangle", "id": "old", "x": 0, "y": 0, "width": 100, "height": 100 }] })).unwrap();
    run(
        &mut s,
        json!([
            { "scene": "office", "say": "小李在上班", "do": [
                { "actor": "dev", "id": "li", "pos": "left" },
                { "prop": "server", "id": "srv", "pos": "right" },
                { "type": "text", "id": "t", "x": 100, "y": 100, "text": "hi" },
                { "add": [{ "type": "arrow", "id": "a", "points": [[400, 500], [900, 500]] }] },
            ] },
            { "say": "还在这一场" },
            { "scene": { "title": "第二幕", "backdrop": "night" }, "do": [{ "actor": "cat", "id": "c", "pos": "center" }] },
            { "scene": "office", "do": [{ "move": "li", "to": "center" }] },
        ]),
    );
    let one = &step(&s, 0)["scene"];
    let (ox, oy) = (num(one, "x"), num(one, "y"));
    assert_eq!((ox, oy), (340.0, 0.0), "放在现有内容右边");
    assert_eq!((num(one, "width"), num(one, "height")), (1600.0, 900.0));
    assert_eq!(stand(&s, "srv"), (ox + 1230.0, floor_of("office")));
    assert_eq!(num(s.shape("t").unwrap(), "x"), ox + 100.0);
    assert_eq!(
        num(s.shape("a").unwrap(), "x"),
        ox + 400.0,
        "points 是场内坐标"
    );
    assert_eq!(num(s.shape("a").unwrap(), "strokeWidth"), 3.0);
    // 布景是这一步的第一拍，锁着、在最底下。
    let beat = &step(&s, 0)["beats"][0];
    assert_eq!(
        (
            &beat["op"],
            &beat["setPending"][0]["customData"]["dockBackdrop"]
        ),
        (&json!("scene"), &json!("office"))
    );
    assert_eq!(s.shape("scene:office").unwrap()["locked"], json!(true));
    assert!(step(&s, 1).get("scene").is_none(), "没换场就不写");
    // 第二格挨着第一格排；回到第一场还是原来那一格。
    assert_eq!(num(&step(&s, 2)["scene"], "x"), ox + 1800.0);
    assert_eq!(step(&s, 2)["scene"]["title"], "第二幕");
    assert_eq!(step(&s, 3)["scene"]["x"], one["x"]);
    assert_eq!(stand(&s, "li").0, ox + 800.0);
    // 下一次讲解写同样的布景：开新的一格，不盖住旧的。
    run(
        &mut s,
        json!([{ "scene": "office", "do": [{ "actor": "me", "id": "m" }] }]),
    );
    assert_eq!(step(&s, 0)["scene"]["id"], "office-2");
    assert!(s.stage.is_none());
}

#[test]
fn people_do_not_stand_on_top_of_each_other() {
    let mut s = Scene::default();
    run(
        &mut s,
        json!([{ "scene": "room", "do": [
            { "actor": "me", "id": "a", "pos": "left" },
            { "actor": "dev", "id": "b", "pos": "left" },
            { "actor": "boss", "id": "c" },
            { "actor": "chef", "id": "d", "beside": "c" },
            { "prop": "laptop", "id": "l", "on": "tbl0" },
        ] }])
        .as_array()
        .map(|v| {
            let mut v = v.clone();
            v[0]["do"]
                .as_array_mut()
                .unwrap()
                .insert(4, json!({ "prop": "table", "id": "tbl0", "pos": "center" }));
            json!(v)
        })
        .unwrap(),
    );
    let boxes: Vec<_> = ["a", "b", "c", "d"]
        .iter()
        .map(|i| body_box(s.shape(i).unwrap()).unwrap())
        .collect();
    for (i, a) in boxes.iter().enumerate() {
        for b in &boxes[i + 1..] {
            assert!(
                a.0 + a.2 <= b.0 + 14.0 || b.0 + b.2 <= a.0 + 14.0,
                "{a:?} {b:?}"
            );
        }
    }
    let table = body_box(s.shape("tbl0").unwrap()).unwrap();
    assert!((stand(&s, "l").1 - table.1).abs() < 6.0, "电脑放在桌面上");
}

#[test]
fn acting_moving_and_talking_become_beats() {
    let mut s = Scene::default();
    run(
        &mut s,
        json!([
            { "scene": "city", "say": "快递员来了", "who": "courier", "host": false, "do": [
                { "actor": "courier", "id": "kd", "pos": "far-left", "enter": "walk", "at": "快递" },
                { "actor": "me", "id": "u", "pos": "right" },
            ] },
            { "say": "他把包裹扔过来", "host": "think", "do": [
                { "act": "kd", "pose": "throw", "at": "他" },
                { "send": { "from": "kd", "to": "u" }, "as": "parcel", "at": "扔" },
                { "motion": "jump", "id": "u" },
                { "fx": "confetti", "id": "u" },
                { "bubble": "u", "text": "谢谢！" },
                { "move": "kd", "to": "u", "how": "run" },
                { "exit": "kd", "how": "walk" },
            ] },
        ]),
    );
    let a = step(&s, 0);
    assert_eq!(
        (&a["who"], &a["host"]),
        (&json!("kd"), &json!(false)),
        "写角色名也认得出是谁"
    );
    assert_eq!(a["beats"][1]["enter"], "walk");
    let b = step(&s, 1);
    assert_eq!(b["host"], json!({ "pose": "think" }));
    let beats = b["beats"].as_array().unwrap();
    assert_eq!(
        beats[0]["setPending"][0]["customData"]["dockActor"]["pose"],
        "throw"
    );
    assert_eq!(beats[1]["cue"]["as"], json!({ "kind": "package" }));
    assert_eq!(beats[1]["cue"]["arc"], json!(0.3), "没有线可走就抛过去");
    assert_eq!(
        (&beats[2]["cue"]["kind"], &beats[2]["cue"]["motion"]),
        (&json!("motion"), &json!("jump"))
    );
    assert_eq!(
        (&beats[3]["cue"]["kind"], &beats[3]["cue"]["fx"]),
        (&json!("fx"), &json!("confetti"))
    );
    assert_eq!(
        (&beats[4]["cue"]["text"], &beats[4]["cue"]["style"]),
        (&json!("谢谢！"), &json!("speech"))
    );
    assert_eq!(
        (&beats[5]["target"], &beats[5]["how"]),
        (&json!("kd"), &json!("run"))
    );
    assert_eq!(beats[5]["path"].as_array().unwrap().len(), 2);
    assert_eq!(
        (&beats[6]["drop"][0], &beats[6]["exit"]),
        (&json!("kd"), &json!("walk"))
    );
    assert!(s.shape("kd").is_none());
}

#[test]
fn jumping_goes_over_an_arc_and_lands_on_the_ground() {
    let mut s = Scene::default();
    run(
        &mut s,
        json!([{ "scene": "nature", "do": [
            { "actor": "rabbit", "id": "r", "pos": "left" },
            { "move": "r", "to": "right", "how": "jump" },
        ] }]),
    );
    let path = step(&s, 0)["beats"][2]["path"].as_array().unwrap().clone();
    let y = |i: usize| path[i][1].as_f64().unwrap();
    assert!(y(path.len() / 2) < y(0) - 80.0);
    assert!((y(0) - y(path.len() - 1)).abs() < 1.0);
    assert_eq!(stand(&s, "r").1, floor_of("nature"));
}

#[test]
fn titles_and_marks_are_really_drawn() {
    let mut s = Scene::default();
    let r = run(
        &mut s,
        json!([{ "scene": "stage", "do": [
            { "title": "消息队列", "sub": "为什么大公司都在用" },
            { "prop": "server", "id": "srv", "pos": "center" },
            { "mark": "srv", "how": "circle", "color": "green" },
            { "mark": "srv", "how": "x" },
        ] }]),
    );
    assert!(
        r.added.contains(&"title-stage".to_string()),
        "{:?}",
        r.added
    );
    let t = s.shape("title-stage").unwrap();
    assert_eq!(
        (&t["type"], &t["customData"]["dockAnchor"]["x"]),
        (&json!("text"), &json!(800.0))
    );
    assert_eq!(
        s.shape("title-stage__p2").unwrap()["text"],
        "为什么大公司都在用"
    );
    let m = s.shape("mark-srv").unwrap();
    assert_eq!(
        (&m["type"], &m["strokeColor"]),
        (&json!("freedraw"), &json!("#2f9e44"))
    );
    let (bx, by, bw, bh) = body_box(s.shape("srv").unwrap()).unwrap();
    assert!(num(m, "width") > bw && num(m, "height") > bh, "圈得住");
    let xs: Vec<f64> = m["points"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| num(m, "x") + p[0].as_f64().unwrap())
        .collect();
    assert!(
        xs.iter().cloned().fold(f64::MAX, f64::min) < bx,
        "{bx} {by}"
    );
    assert!(s.shape("mark-srv-2__p1").is_some(), "叉是两笔");
    // 东西没了，画在它身上的记号也没了。
    apply_edit(&mut s, &json!({ "delete": ["srv"] })).unwrap();
    assert!(s.shape("mark-srv").is_none() && s.shape("mark-srv-2__p1").is_none());
}

#[test]
fn clearing_a_scene_leaves_the_others_alone() {
    let mut s = Scene::default();
    run(
        &mut s,
        json!([
            { "scene": "room", "do": [{ "actor": "me", "id": "a" }] },
            { "scene": "lab", "do": [{ "actor": "scientist", "id": "b" }, { "prop": "flask", "id": "f" }] },
            { "do": [{ "clear": true, "exit": "poof" }, { "prop": "bulb", "id": "g" }] },
        ]),
    );
    assert!(s.shape("a").is_some() && s.shape("g").is_some());
    assert!(s.shape("b").is_none() && s.shape("f").is_none());
    assert!(s.shape("scene:lab").is_some(), "布景留着");
    let beat = &step(&s, 2)["beats"][0];
    assert_eq!(
        (&beat["drop"], &beat["exit"]),
        (&json!(["b", "f"]), &json!("poof"))
    );
}

#[test]
fn append_continues_the_same_run_in_the_same_scene() {
    let mut s = Scene::default();
    run(
        &mut s,
        json!([{ "scene": "office", "say": "一", "do": [{ "actor": "dev", "id": "li", "pos": "left" }] }]),
    );
    let r = apply_run_steps(
        &mut s,
        &json!({ "append": true, "steps": [
            { "say": "二", "do": [{ "move": "li", "to": "right" }] },
            { "scene": "office", "say": "三" },
        ] }),
    )
    .unwrap();
    assert_eq!((r.step_count, r.total_steps, s.trace.len()), (2, 3, 3));
    assert_eq!(stand(&s, "li").0, 1230.0, "还在上次停下的那一场里");
    assert!(step(&s, 0).get("base").is_some() && step(&s, 1).get("base").is_none());
    for (i, rec) in s.trace.iter().enumerate() {
        assert_eq!(rec["runId"], s.trace[0]["runId"]);
        assert_eq!(rec["targetRev"], json!(s.rev));
        assert_eq!((&rec["step"], &rec["total"]), (&json!(i + 1), &json!(3)));
    }
    assert!(step(&s, 2).get("scene").is_none(), "已经在这一场");
    // 不写 append：从头来，旧记录换掉。
    run(&mut s, json!([{ "say": "新的" }]));
    assert_eq!(s.trace.len(), 1);
}

#[test]
fn mistakes_say_what_to_write_instead() {
    let mut s = Scene::default();
    let e = fail(&mut s, json!([{ "scene": "ofice", "say": "x" }]));
    assert!(e.contains("office"), "{e}");
    let e = fail(
        &mut s,
        json!([{ "scene": "room", "do": [{ "actor": "dev", "id": "li", "pos": "nowhere" }] }]),
    );
    assert!(e.contains("far-left"), "{e}");
    let e = fail(
        &mut s,
        json!([{ "who": "ghost9", "say": "x", "scene": "room", "do": [{ "actor": "dev", "id": "li" }] }]),
    );
    assert!(e.contains("li"), "{e}");
    let e = fail(
        &mut s,
        json!([{ "scene": "room", "do": [{ "actor": "dev", "id": "li" }, { "act": "li" }] }]),
    );
    assert!(e.contains("pose"), "{e}");
    let e = fail(
        &mut s,
        json!([{ "do": [{ "actor": "dev", "id": "li", "enter": "explode" }] }]),
    );
    assert!(e.contains("walk"), "{e}");
    let e = fail(&mut s, json!([{ "do": [{ "foo": 1 }] }]));
    assert!(e.contains("bubble"), "{e}");
}

/// 抛出去的东西能有颜色、有表情：红光蓝光都是同一颗星，靠颜色分。回归：以前写了颜色没人接，全是黄的。
#[test]
fn a_thrown_thing_keeps_its_color_and_mood() {
    let mut s = Scene::default();
    run(
        &mut s,
        json!([
            { "scene": "sunset", "say": "蓝光被弹走了", "do": [
                { "actor": "kid", "id": "k", "pos": "right" },
                { "prop": "atom", "id": "m", "pos": "center" },
                { "send": { "from": "m", "to": "k" }, "as": { "prop": "star", "color": "#1971c2", "mood": "scared" } },
                { "send": { "from": "m", "to": "k" }, "as": { "prop": "star", "color": "red" } },
            ] },
        ]),
    );
    let beats = step(&s, 0)["beats"].clone();
    let sent: Vec<&Value> = beats
        .as_array()
        .unwrap()
        .iter()
        .filter(|b| b["cue"]["kind"] == "send")
        .map(|b| &b["cue"]["as"])
        .collect();
    assert_eq!(
        sent,
        [
            &json!({ "kind": "star", "color": "#1971c2", "mood": "scared" }),
            &json!({ "kind": "star", "color": "#ff8787" }),
        ]
    );
}
