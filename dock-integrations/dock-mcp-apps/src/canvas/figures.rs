//! 画板上会动的东西：人物（`actor`）、物件（`prop`）、一场戏的布景（`backdrop`），
//! 以及标题和手画的记号（圈、下划线、叉……）。
//!
//! - 有哪些角色 / 姿势 / 情绪 / 物件 / 布景 / 特效：以 `dock-core/sketch` 的名单为准，构建界面时写成
//!   `assets/cast.json` 编进来（[`cast`]）；名字写错时认别名、认近似的，再不行报错并给出最像的几个；
//! - 元素本身是 Excalidraw 的图片（`customData.dockActor / dockProp / dockBackdrop` 记着它是什么样），
//!   界面按它现画，姿势和表情都是活的；
//! - 位置：`x` = 站着的中心，`y` = 脚底；在一场戏（[`Stage`]）里可以只说 `pos: "left"`，不用算坐标。

use std::sync::OnceLock;

use serde_json::{json, Map, Value};

use super::charts;
use super::scene::{
    bump, claim_id_and_clear_tombstones, free_slot, id_of, kind_of, nonce, now_ms, num, opt_num,
    resolve_palette, shift_stamp_parts, value_kind_hint, Scene,
};

const CAST_JSON: &str = include_str!("../../assets/cast.json");

/// 一场戏的画框。
pub const STAGE_W: f64 = 1600.0;
pub const STAGE_H: f64 = 900.0;
/// 没有布景的一场：一张白纸。
pub const PAPER: &str = "paper";

/// 人物 1 倍时的身宽、身高（与 `dock-core/sketch` 的 ACTOR_W / ACTOR_H 一致，读自名单）。
const ACTOR_W: f64 = 130.0;
const ACTOR_H: f64 = 220.0;
/// 元素的框比身体大一圈：头顶的记号、伸出去的手也在里面（与界面 `actors.ts` 的 PAD 一致）。
const ACTOR_PAD_W: f64 = 1.36;
const ACTOR_PAD_H: f64 = 1.138;
const PROP_PAD_H: f64 = 1.03;

pub fn cast() -> &'static Value {
    static CAST: OnceLock<Value> = OnceLock::new();
    CAST.get_or_init(|| serde_json::from_str(CAST_JSON).expect("assets/cast.json 是构建产物"))
}

// ---- 名单：认名字 ----

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum List {
    Roles,
    Poses,
    Moods,
    Emotes,
    Props,
    States,
    Backdrops,
    Fx,
    Motions,
}

impl List {
    fn key(self) -> &'static str {
        match self {
            List::Roles => "roles",
            List::Poses => "poses",
            List::Moods => "moods",
            List::Emotes => "emotes",
            List::Props => "props",
            List::States => "states",
            List::Backdrops => "backdrops",
            List::Fx => "fx",
            List::Motions => "motions",
        }
    }

    fn title(self) -> &'static str {
        match self {
            List::Roles => "角色",
            List::Poses => "姿势",
            List::Moods => "情绪",
            List::Emotes => "头顶记号",
            List::Props => "物件",
            List::States => "状态",
            List::Backdrops => "布景",
            List::Fx => "特效",
            List::Motions => "动作",
        }
    }

    pub fn names(self) -> Vec<&'static str> {
        match cast().get(self.key()) {
            Some(Value::Object(m)) => m.keys().map(String::as_str).collect(),
            Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).collect(),
            _ => Vec::new(),
        }
    }

    /// 名单里这一项的说明。
    pub fn note(self, name: &str) -> Option<&'static str> {
        let v = cast().get(self.key())?.get(name)?;
        v.as_str().or_else(|| v.get("note").and_then(Value::as_str))
    }

    fn aliases(self) -> &'static [(&'static str, &'static str)] {
        match self {
            List::Roles => ROLE_ALIASES,
            List::Poses => POSE_ALIASES,
            List::Moods => MOOD_ALIASES,
            List::Emotes => EMOTE_ALIASES,
            List::Props => PROP_ALIASES,
            List::States => STATE_ALIASES,
            List::Backdrops => BACKDROP_ALIASES,
            List::Fx => FX_ALIASES,
            List::Motions => MOTION_ALIASES,
        }
    }
}

/// `目标 ← 说法、说法……`：模型常写的同义词、中文名。
const ROLE_ALIASES: &[(&str, &str)] = &[
    ("me", "person user customer human people guy everyone client visitor buyer 用户 我 你 顾客 客户 普通人 路人"),
    ("dev", "developer programmer coder software-engineer 开发者 程序员 开发 码农"),
    ("host", "narrator dock presenter speaker mc 主持 主持人 旁白 讲解员"),
    ("boss", "manager ceo leader executive 老板 经理 上司"),
    ("teacher", "professor lecturer tutor 老师 教授"),
    ("scientist", "researcher 科学家 研究员"),
    ("robot", "agent ai bot assistant llm model android 机器人 智能体 模型"),
    ("police", "cop policeman guard security officer 警察 保安 守卫"),
    ("courier", "delivery postman mailman messenger delivery-man 快递员 外卖员 邮递员"),
    ("detective", "spy investigator 侦探"),
    ("thief", "attacker villain burglar bad-guy 小偷 坏人 攻击者"),
    ("hacker", "cracker 黑客"),
    ("wizard", "mage magician 巫师 魔法师"),
    ("hero", "superhero superman 超人 英雄"),
    ("woman", "mother mom lady wife 女人 妈妈 女士"),
    ("man", "father dad gentleman husband 男人 爸爸 先生"),
    ("kid", "boy child baby son 小孩 男孩 孩子 小朋友"),
    ("girl", "daughter 女孩"),
    ("granny", "grandma grandmother old-woman 奶奶 外婆"),
    ("grandpa", "grandfather old-man 爷爷 外公 老人"),
    ("cat", "kitty kitten 猫 猫咪"),
    ("dog", "puppy 狗 小狗"),
    ("rabbit", "bunny 兔子"),
    ("support", "operator customer-service call-center 客服"),
    ("engineer", "worker builder mechanic 工程师 工人"),
    ("designer", "artist painter 设计师 画家"),
    ("pm", "product-manager 产品经理 产品"),
    ("student", "pupil learner 学生"),
    ("doctor", "physician 医生 大夫"),
    ("chef", "cook waiter 厨师 服务员"),
    ("king", "国王 皇帝"),
    ("queen", "princess 女王 公主"),
    ("astronaut", "spaceman 宇航员"),
    ("farmer", "农民"),
    ("nurse", "护士"),
    ("athlete", "runner player 运动员"),
    ("bug", "error defect 虫子"),
    ("virus", "malware germ 病毒"),
    ("ghost", "鬼"),
    ("alien", "外星人"),
    ("devil", "demon monster 恶魔"),
    ("angel", "天使"),
];
const POSE_ALIASES: &[(&str, &str)] = &[
    ("stand", "idle normal neutral walk still"),
    ("think", "wonder consider ponder"),
    ("type", "work code program"),
    ("wave", "hello greet hi bye goodbye"),
    ("cheer", "celebrate victory celebration happy hooray"),
    ("startle", "surprise surprised shock shocked"),
    ("scratch", "confuse confused puzzled"),
    ("present", "show introduce"),
    ("faint", "lie collapse dead fall"),
    ("stomp", "angry"),
    ("cry", "sad weep"),
    ("write", "draw paint"),
    ("look", "watch observe gaze"),
    ("talk", "speak say chat"),
    ("hips", "confident proud akimbo"),
    ("cross", "arms-crossed refuse"),
    ("thumbs", "thumbs-up approve ok like"),
    ("offer", "give hand-over deliver"),
    ("beg", "plead pray please"),
    ("idea", "eureka aha"),
    ("sit", "rest"),
    ("facepalm", "regret"),
    ("shrug", "dunno"),
    ("tired", "exhausted slump"),
];
const MOOD_ALIASES: &[(&str, &str)] = &[
    ("calm", "neutral normal default plain relaxed"),
    ("happy", "smile happiness glad pleased relieved"),
    ("joy", "excited laugh laughing celebrate thrilled"),
    ("proud", "confident satisfied"),
    ("confused", "puzzled"),
    ("shocked", "shock stunned"),
    ("scared", "panic fear afraid terrified"),
    ("angry", "mad"),
    ("annoyed", "bored frustrated"),
    ("determined", "focused serious"),
    ("shy", "embarrassed"),
    ("dizzy", "sick overwhelmed"),
    ("worried", "nervous anxious concerned"),
    ("love", "in-love heart-eyes"),
    ("smug", "cool"),
    ("curious", "hopeful interested"),
    ("sad", "upset disappointed unhappy"),
    ("thinking", "think"),
    ("star", "amazed starry inspired"),
];
const EMOTE_ALIASES: &[(&str, &str)] = &[
    ("?", "question questions"),
    ("!", "exclamation alert"),
    ("bulb", "idea lightbulb"),
    ("hearts", "love heart"),
    ("zzz", "sleep sleeping"),
    ("note", "music notes"),
    ("check", "ok yes tick correct"),
    ("cross", "no wrong x"),
    ("money", "coins dollar"),
    ("stars", "star dizzy"),
    ("none", "off empty"),
];
const PROP_ALIASES: &[(&str, &str)] = &[
    (
        "laptop",
        "computer pc notebook-computer macbook 电脑 笔记本电脑",
    ),
    ("monitor", "screen display desktop 显示器 屏幕"),
    ("phone", "smartphone mobile cellphone iphone 手机"),
    (
        "letter",
        "envelope mail email message request packet response 信 信封 邮件 消息 请求",
    ),
    ("tv", "video television film movie 电视 视频"),
    (
        "document",
        "file doc page paper invoice receipt contract report article 文件 文档 纸",
    ),
    ("clipboard", "list checklist todo form 清单"),
    (
        "package",
        "box parcel container carton crate 包裹 箱子 盒子 快递",
    ),
    ("coins", "money dollars 钱 金币堆"),
    ("coin", "dollar token penny 金币 硬币"),
    ("cash", "bill banknote 钞票"),
    ("magnifier", "search magnifying-glass loupe 放大镜"),
    ("bulb", "light lightbulb idea 灯泡"),
    ("stopwatch", "timer 秒表"),
    ("clock", "watch alarm-clock time 钟 闹钟 时钟"),
    ("siren", "alarm alert 警报"),
    (
        "database",
        "db storage disk harddrive hard-drive redis 数据库",
    ),
    ("server", "backend machine host-machine 服务器"),
    ("plug", "api socket connector 插头"),
    ("browser", "website web webpage site 浏览器 网页 网站"),
    ("terminal", "cli shell console command-line 终端"),
    ("chip", "cpu gpu processor 芯片"),
    ("brain", "ai model llm mind 大脑"),
    ("gear", "settings config cog 齿轮"),
    ("wall", "firewall bricks 墙 防火墙"),
    ("trash", "bin garbage rubbish trash-can 垃圾桶"),
    ("cloud", "internet 云"),
    ("router", "network gateway 路由器"),
    ("globe", "world earth planet 地球"),
    ("camera", "photo picture 相机"),
    ("pin", "location gps marker-pin 定位"),
    ("calendar", "date schedule 日历"),
    ("sticky", "note post-it memo 便签"),
    ("board", "whiteboard blackboard slide 白板 黑板"),
    ("gift", "present 礼物"),
    ("trophy", "prize award cup-trophy 奖杯"),
    ("coffee", "cup mug 咖啡"),
    ("glass", "water cup-of-water 水杯"),
    ("table", "desk counter 桌子"),
    ("chair", "seat 椅子"),
    ("house", "home 房子 家"),
    (
        "building",
        "office skyscraper school hospital company 大楼 公司",
    ),
    ("shop", "store market supermarket restaurant 商店"),
    ("snowflake", "ice frozen 雪花"),
    ("chart", "graph bar-chart stats 图表"),
    ("gauge", "speedometer dashboard speed meter 仪表"),
    ("conveyor", "queue belt conveyor-belt 传送带 队列"),
    ("funnel", "filter 漏斗"),
    ("chest", "cache treasure treasure-chest 宝箱"),
    ("safe", "vault 保险箱"),
    ("scale", "balance law scales 天平"),
    ("scroll", "certificate license rules 卷轴"),
    ("key", "password credential 钥匙"),
    ("lock", "padlock 锁"),
    ("shield", "security protection 盾牌"),
    ("fire", "flame 火"),
    ("sun", "weather 太阳"),
    ("medal", "winner 奖牌"),
    ("apple", "fruit 苹果"),
    ("ball", "football soccer 球"),
    ("car", "vehicle taxi 汽车 车"),
    ("truck", "lorry van 卡车 货车"),
    ("plane", "airplane aeroplane 飞机"),
    ("boat", "ship 船"),
    ("bike", "bicycle 自行车"),
    ("rocket", "launch 火箭"),
    ("cart", "shopping-cart basket 购物车"),
    ("tap", "faucet 水龙头"),
    ("bucket", "pail 桶"),
    ("tree", "树"),
    ("plant", "sprout seed 植物"),
    ("book", "书"),
    ("card", "credit-card id-card 卡片"),
    ("bed", "床"),
    ("door", "门"),
    ("star", "星星"),
    ("heart", "爱心"),
    ("bomb", "炸弹"),
    ("bell", "notification 铃铛"),
    ("puzzle", "piece plugin 拼图"),
    ("blocks", "bricks-toy lego 积木"),
    ("stop-sign", "stop 停"),
    ("traffic-light", "traffic-lights 红绿灯"),
    ("robot-arm", "arm 机械臂"),
];
const STATE_ALIASES: &[(&str, &str)] = &[
    ("on", "active running busy working ok lit online"),
    ("off", "inactive idle stopped dark offline"),
    ("broken", "error failed down dead crashed cracked"),
    ("open", "opened unlocked"),
    ("closed", "close shut locked"),
    ("green", "success go"),
    ("yellow", "warning"),
    ("red", "danger stop"),
];
const BACKDROP_ALIASES: &[(&str, &str)] = &[
    ("room", "home house living-room bedroom indoor 房间 家 室内"),
    ("office", "company workplace 办公室 公司"),
    ("classroom", "school class 教室 学校"),
    ("city", "street town road 城市 街道"),
    ("nature", "park forest garden outdoor outdoors field farm countryside 户外 草地 公园 森林"),
    ("sky", "cloud clouds air heaven 天空 云端"),
    ("night", "midnight evening 夜晚 晚上"),
    ("space", "galaxy universe cosmos 太空 宇宙"),
    ("sea", "ocean beach water island 大海 海边"),
    ("lab", "laboratory science 实验室"),
    ("data", "server-room datacenter data-center computer cyber circuit network matrix internet 机房 网络 数据"),
    ("stage", "theater theatre show 舞台"),
    ("desert", "sand 沙漠"),
    ("kitchen", "restaurant cafe canteen 厨房 后厨 餐厅"),
    ("library", "archive bookstore study 图书馆 书房 档案室"),
    ("village", "suburb neighborhood neighbourhood houses 村庄 小镇 小区"),
    ("factory", "plant workshop warehouse assembly-line 工厂 车间 仓库"),
    ("underwater", "seabed deep-sea aquarium 海底 水下"),
];
const FX_ALIASES: &[(&str, &str)] = &[
    ("boom", "explode explosion crash blast 爆炸"),
    ("confetti", "celebrate celebration party 撒花 彩带"),
    ("sparkle", "star stars glow magic sparkles 闪光"),
    ("hearts", "love heart 爱心"),
    ("money", "coins cash"),
    ("notes", "music"),
    ("poof", "puff vanish"),
    ("ripple", "wave signal pulse"),
    ("lightning", "flash thunder 闪电"),
    ("shine", "light rays highlight"),
    ("fire", "burn flame 着火"),
    ("impact", "hit bang"),
    ("speed", "fast dash"),
    ("fireworks", "firework 烟花"),
    ("smoke", "steam 冒烟"),
];
const MOTION_ALIASES: &[(&str, &str)] = &[
    ("bounce", "bob"),
    ("jump", "hop leap"),
    ("spin", "rotate turn"),
    ("pop", "pulse grow"),
    ("tremble", "vibrate shiver"),
    ("sway", "swing"),
    ("heartbeat", "beat"),
    ("drop", "fall"),
    ("float", "hover drift"),
    ("tada", "celebrate"),
    ("recoil", "hit push-back"),
    ("nod", "yes"),
    ("shake", "no error"),
];

fn distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            let next = (prev + cost).min(row[j] + 1).min(row[j + 1] + 1);
            prev = row[j + 1];
            row[j + 1] = next;
        }
    }
    row[b.len()]
}

/// 同一个词的几种写法：去 `-ing`、去复数。
fn forms(name: &str) -> Vec<String> {
    let mut out = vec![name.to_string()];
    if let Some(stem) = name.strip_suffix("ing").filter(|s| s.len() >= 2) {
        out.push(stem.to_string());
        out.push(format!("{stem}e"));
        let c: Vec<char> = stem.chars().collect();
        if c.len() >= 2 && c[c.len() - 1] == c[c.len() - 2] {
            out.push(c[..c.len() - 1].iter().collect());
        }
    }
    if let Some(s) = name.strip_suffix("es") {
        out.push(s.to_string());
    }
    if let Some(s) = name.strip_suffix('s') {
        out.push(s.to_string());
    }
    out
}

fn normal(raw: &str) -> String {
    raw.trim().to_lowercase().replace([' ', '_'], "-")
}

fn lookup(list: List, raw: &str) -> Option<String> {
    let names = list.names();
    for f in forms(&normal(raw)) {
        if names.contains(&f.as_str()) {
            return Some(f);
        }
        if let Some((to, _)) = list
            .aliases()
            .iter()
            .find(|(to, from)| *to == f || from.split(' ').any(|w| w == f))
        {
            return Some(to.to_string());
        }
    }
    None
}

/// 最像的几个名字。
fn similar(list: List, raw: &str) -> Vec<String> {
    let name = normal(raw);
    let mut scored: Vec<(usize, String)> = list
        .names()
        .into_iter()
        .filter_map(|n| {
            let d = distance(&name, n);
            let near = d <= (n.chars().count().max(name.chars().count()) / 3).max(1);
            let part = name.len() >= 3 && (n.contains(&name) || name.contains(n));
            let said = name.len() >= 3 && list.note(n).is_some_and(|t| t.contains(&name));
            match (near, part, said) {
                (true, _, _) => Some((d, n.to_string())),
                (_, true, _) => Some((10 + d, n.to_string())),
                (_, _, true) => Some((30 + d, n.to_string())),
                _ => None,
            }
        })
        .collect();
    scored.sort();
    scored.into_iter().take(4).map(|(_, n)| n).collect()
}

/// 认一个名字：原名、别名、`-ing` / 复数；认不出就报错并给出最像的几个。
pub fn pick(list: List, raw: &str) -> Result<String, String> {
    if let Some(n) = lookup(list, raw) {
        return Ok(n);
    }
    let near = similar(list, raw);
    let hint = if !near.is_empty() {
        format!("最像的是 {}", near.join(" / "))
    } else if matches!(
        list,
        List::Moods | List::Emotes | List::States | List::Backdrops | List::Fx | List::Motions
    ) {
        format!("可用 {}", list.names().join(" / "))
    } else {
        format!(
            "全部名单用 canvas_library {{\"category\":\"{}\"}} 看",
            list.key()
        )
    };
    Err(format!("没有{}「{}」：{hint}", list.title(), raw.trim()))
}

fn text_field<'a>(v: &'a Value, key: &str) -> Result<Option<&'a str>, String> {
    match v.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.trim())),
        Some(other) => Err(format!(
            "{key} 要是字符串（收到的是{}）",
            value_kind_hint(other)
        )),
    }
}

// ---- 元素上记的样子 ----

pub fn actor_meta(e: &Value) -> Option<&Value> {
    e.pointer("/customData/dockActor")
}
pub fn prop_meta(e: &Value) -> Option<&Value> {
    e.pointer("/customData/dockProp")
}
pub fn backdrop_meta(e: &Value) -> Option<&str> {
    e.pointer("/customData/dockBackdrop")
        .and_then(Value::as_str)
}
pub fn is_figure(e: &Value) -> bool {
    actor_meta(e).is_some() || prop_meta(e).is_some()
}
/// 圈、下划线这类手画记号画在谁身上。
pub fn mark_target(e: &Value) -> Option<&str> {
    e.pointer("/customData/dockMark").and_then(Value::as_str)
}

pub fn display_kind(e: &Value) -> Option<&'static str> {
    if actor_meta(e).is_some() {
        Some("actor")
    } else if prop_meta(e).is_some() {
        Some("prop")
    } else if backdrop_meta(e).is_some() {
        Some("scene")
    } else if mark_target(e).is_some() {
        Some("mark")
    } else {
        None
    }
}

/// 给模型看的一句话：谁、什么姿势、什么情绪。
pub fn display_text(e: &Value) -> Option<String> {
    if let Some(kind) = backdrop_meta(e) {
        let title = e
            .pointer("/customData/dockScene/title")
            .and_then(Value::as_str)
            .unwrap_or("");
        let id = e
            .pointer("/customData/dockScene/id")
            .and_then(Value::as_str)
            .unwrap_or("");
        return Some(format!("场景 {id}（布景 {kind}）{title}").trim().into());
    }
    if let Some(t) = mark_target(e) {
        return Some(format!("记号，画在 {t} 上"));
    }
    let (m, first) = match (actor_meta(e), prop_meta(e)) {
        (Some(m), _) => (m, "role"),
        (_, Some(m)) => (m, "kind"),
        _ => return None,
    };
    let mut parts = vec![m
        .get(first)
        .and_then(Value::as_str)
        .unwrap_or("?")
        .to_string()];
    for k in ["pose", "mood", "hold", "state", "emote", "text", "holdText"] {
        if let Some(v) = m.get(k).and_then(Value::as_str) {
            parts.push(format!("{k}={v}"));
        }
    }
    if let Some(l) = m.get("level").and_then(Value::as_f64) {
        parts.push(format!("level={l}"));
    }
    Some(parts.join(" "))
}

/// 1 倍时身体的宽高。
fn body_of(meta: &Value, actor: bool) -> (f64, f64) {
    if actor {
        let role = meta.get("role").and_then(Value::as_str).unwrap_or("me");
        let own = meta.pointer("/look/size").and_then(Value::as_f64);
        let size = own
            .or_else(|| {
                cast()
                    .pointer(&format!("/roles/{role}/size"))
                    .and_then(Value::as_f64)
            })
            .unwrap_or(1.0);
        (ACTOR_W * size, ACTOR_H * size)
    } else {
        let kind = meta.get("kind").and_then(Value::as_str).unwrap_or("");
        let p = cast().get("props").and_then(|p| p.get(kind));
        let get = |k: &str| {
            p.and_then(|p| p.get(k))
                .and_then(Value::as_f64)
                .unwrap_or(90.0)
        };
        (get("w"), get("h"))
    }
}

/// 站在哪、多大：`(中心 x, 脚底 y, 倍数)`。
pub fn stand_of(e: &Value) -> Option<(f64, f64, f64)> {
    let actor = actor_meta(e).is_some();
    let meta = actor_meta(e).or_else(|| prop_meta(e))?;
    let (_, bh) = body_of(meta, actor);
    let (w, h) = (num(e, "width").abs(), num(e, "height").abs());
    let cx = num(e, "x") + w / 2.0;
    Some(if actor {
        (
            cx,
            num(e, "y") + h * (1.0 - 0.03 / ACTOR_PAD_H),
            h / (bh * ACTOR_PAD_H),
        )
    } else {
        (cx, num(e, "y") + h / PROP_PAD_H, h / (bh * PROP_PAD_H))
    })
}

/// 身体真正占的地方 `(x, y, w, h)`（元素的框大一圈，算重叠、连箭头用这个）。
pub fn body_box(e: &Value) -> Option<(f64, f64, f64, f64)> {
    let (cx, base, k) = stand_of(e)?;
    let actor = actor_meta(e).is_some();
    let (w, h) = body_of(actor_meta(e).or_else(|| prop_meta(e))?, actor);
    let w = if actor { w * 0.72 } else { w };
    Some((cx - w * k / 2.0, base - h * k, w * k, h * k))
}

/// 脚底中心 + 倍数 → 元素的框（左上角、宽高）。
fn frame_at(meta: &Value, actor: bool, cx: f64, base: f64, k: f64) -> (f64, f64, f64, f64) {
    let (bw, bh) = body_of(meta, actor);
    if actor {
        let (w, h) = (bw * ACTOR_PAD_W * k, bh * ACTOR_PAD_H * k);
        (cx - w / 2.0, base - h * (1.0 - 0.03 / ACTOR_PAD_H), w, h)
    } else {
        let (w, h) = (bw * k, bh * PROP_PAD_H * k);
        (cx - w / 2.0, base - h / PROP_PAD_H, w, h)
    }
}

// ---- 一场戏：站位 ----

/// 正在演的这一场（`canvas_run_steps` 用；不落盘）。
#[derive(Clone, Debug, PartialEq)]
pub struct Stage {
    pub id: String,
    pub title: Option<String>,
    pub backdrop: String,
    pub x: f64,
    pub y: f64,
    /// 地面在这一场里的 y。
    pub floor: f64,
}

pub fn floor_of(backdrop: &str) -> f64 {
    cast()
        .pointer(&format!("/backdrops/{backdrop}/floor"))
        .and_then(Value::as_f64)
        .unwrap_or(790.0)
}

impl Stage {
    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && x <= self.x + STAGE_W && y >= self.y && y <= self.y + STAGE_H
    }
}

const COLUMNS: &[(&str, f64)] = &[
    ("far-left", 160.0),
    ("mid-left", 590.0),
    ("left", 370.0),
    ("center", 800.0),
    ("far-right", 1440.0),
    ("mid-right", 1010.0),
    ("right", 1230.0),
];
const ROWS: &[&str] = &["top", "upper", "middle", "lower", "floor"];

/// `"far-left"`、`"right top"`、`"top-left"`：列（横着哪儿）+ 行（多高）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pos {
    pub x: Option<f64>,
    pub row: Option<&'static str>,
}

pub fn parse_pos(raw: &str) -> Option<Pos> {
    let mut s = normal(raw).replace([',', '/'], "-");
    let mut pos = Pos { x: None, row: None };
    let zh = [
        ("左边", "left"),
        ("右边", "right"),
        ("中间", "center"),
        ("左", "left"),
        ("右", "right"),
        ("中", "center"),
        ("上", "-top"),
        ("下", "-floor"),
    ];
    for (a, b) in zh {
        s = s.replace(a, b);
    }
    // 长的先认（far-left 里也有 left）。
    for (name, x) in COLUMNS {
        if let Some(i) = s.find(name) {
            pos.x = Some(*x);
            s.replace_range(i..i + name.len(), "");
            break;
        }
    }
    if pos.x.is_none() && s.contains("centre") {
        pos.x = Some(800.0);
        s = s.replace("centre", "");
    }
    for word in s.split('-').filter(|w| !w.is_empty()) {
        let row = match word {
            "bottom" | "ground" | "down" => "floor",
            "up" | "high" | "sky" => "top",
            "low" => "lower",
            w => ROWS.iter().find(|r| **r == w).copied()?,
        };
        pos.row = Some(row);
    }
    // "center middle" / "middle"：middle 单独写就是正中间。
    if pos.x.is_none() && pos.row.is_none() {
        return None;
    }
    Some(pos)
}

/// 人和物件：这一行的脚底在哪（场内坐标）。
fn base_row(row: Option<&str>, floor: f64) -> f64 {
    match row {
        Some("top") => 270.0,
        Some("upper") => 400.0,
        Some("middle") => 560.0,
        Some("lower") => 680.0,
        _ => floor,
    }
}
/// 文字和图形：这一行的中心在哪。
fn mid_row(row: Option<&str>) -> f64 {
    match row {
        Some("top") => 120.0,
        Some("upper") => 285.0,
        Some("lower") | Some("floor") => 640.0,
        _ => 440.0,
    }
}

fn origin(scene: &Scene) -> (f64, f64) {
    scene.stage.as_ref().map(|s| (s.x, s.y)).unwrap_or_default()
}
fn floor(scene: &Scene) -> f64 {
    scene.stage.as_ref().map(|s| s.floor).unwrap_or(790.0)
}

/// 身体占的框；不是人物 / 物件的就是它自己的框。
pub fn solid_box(e: &Value) -> (f64, f64, f64, f64) {
    body_box(e).unwrap_or_else(|| {
        (
            num(e, "x"),
            num(e, "y"),
            num(e, "width").abs(),
            num(e, "height").abs(),
        )
    })
}

/// `beside` / `above` / `below`：挨着谁放，回中心点。`w`、`h` 是自己的大小。
fn beside(
    scene: &Scene,
    shape: &Value,
    w: f64,
    h: f64,
) -> Result<Option<(f64, f64, &'static str)>, String> {
    for key in ["beside", "above", "below"] {
        let Some(id) = text_field(shape, key)? else {
            continue;
        };
        let e = scene
            .shape(id)
            .ok_or_else(|| format!("{key} 引用的「{id}」不存在"))?;
        let (x, y, ew, eh) = solid_box(e);
        let gap = opt_num(shape, "gap").unwrap_or(if key == "beside" { 34.0 } else { 18.0 });
        return Ok(Some(match key {
            "above" => (x + ew / 2.0, y - gap - h / 2.0, "above"),
            "below" => (x + ew / 2.0, y + eh + gap + h / 2.0, "below"),
            _ => {
                let left = match text_field(shape, "side")? {
                    Some("left") => true,
                    Some("right") => false,
                    Some(o) => return Err(format!("side 只能是 left / right，不是「{o}」")),
                    // 没说哪边：往画面中间那边站。
                    None => scene
                        .stage
                        .as_ref()
                        .is_some_and(|s| x + ew / 2.0 > s.x + STAGE_W / 2.0 + 60.0),
                };
                if left {
                    (x - gap - w / 2.0, y + eh / 2.0, "left")
                } else {
                    (x + ew + gap + w / 2.0, y + eh / 2.0, "right")
                }
            }
        }));
    }
    Ok(None)
}

/// 图形、文字、公式：`on` / `pos` / `beside` / `above` / `below` → 中心点。都没写回 `None`。
pub fn center_for(
    scene: &Scene,
    shape: &Value,
    w: f64,
    h: f64,
) -> Result<Option<(f64, f64)>, String> {
    match shape.get("on") {
        None | Some(Value::Null) => {}
        Some(Value::String(id)) => {
            return charts::resolve_point(scene, &json!([id]))
                .map(Some)
                .map_err(|e| format!("on：{e}"));
        }
        Some(v) => {
            return charts::resolve_point(scene, v)
                .map(Some)
                .map_err(|e| format!("on：{e}"))
        }
    }
    if let Some((x, y, _)) = beside(scene, shape, w, h)? {
        return Ok(Some((x, y)));
    }
    let Some(raw) = text_field(shape, "pos")? else {
        return Ok(None);
    };
    let pos = parse_pos(raw).ok_or_else(|| bad_pos(raw))?;
    let (ox, oy) = origin(scene);
    // 靠边的列：宽的东西往里收，别伸出画框。
    let x = pos.x.unwrap_or(800.0).clamp(
        (w / 2.0 + 40.0).min(800.0),
        (STAGE_W - w / 2.0 - 40.0).max(800.0),
    );
    let y = mid_row(pos.row).max(h / 2.0 + 30.0);
    Ok(Some((ox + x, oy + y)))
}

fn bad_pos(raw: &str) -> String {
    format!("pos「{raw}」不认识：写「列 行」，列 far-left / left / mid-left / center / mid-right / right / far-right，行 floor（站地上，默认）/ top / upper / middle / lower")
}

/// `size`：倍数，或 small / normal / big / huge。
fn size_of(shape: &Value) -> Result<Option<f64>, String> {
    match shape.get("size") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.trim().parse::<f64>().is_err() => match normal(s).as_str() {
            "tiny" => Ok(Some(0.45)),
            "small" | "s" => Ok(Some(0.7)),
            "normal" | "medium" | "m" => Ok(Some(1.0)),
            "big" | "large" | "l" => Ok(Some(1.45)),
            "huge" | "giant" | "xl" => Ok(Some(2.1)),
            o => Err(format!(
                "size「{o}」不认识：写倍数，或 small / normal / big / huge"
            )),
        },
        Some(_) => opt_num(shape, "size")
            .filter(|n| *n > 0.0)
            .map(|n| Some(n.clamp(0.2, 6.0)))
            .ok_or_else(|| "size 要是大于 0 的倍数，或 small / normal / big / huge".into()),
    }
}

/// 场里的人和东西要大一点才压得住画面。
fn base_scale(scene: &Scene) -> f64 {
    if scene.stage.is_some() {
        1.9
    } else {
        1.0
    }
}

/// 和这一片里别的人 / 物件重叠多少（身体的框）。
fn clash(scene: &Scene, me: &str, x: f64, y: f64, w: f64, h: f64) -> f64 {
    scene
        .live()
        .chain(scene.pending.iter())
        .filter(|e| is_figure(e) && id_of(e) != Some(me))
        .filter_map(body_box)
        .map(|(ex, ey, ew, eh)| {
            let ox = (x + w).min(ex + ew) - x.max(ex);
            let oy = (y + h).min(ey + eh) - y.max(ey);
            if ox > 0.0 && oy > 0.0 {
                ox * oy
            } else {
                0.0
            }
        })
        .sum()
}

/// 新来的人 / 物件站哪：`(中心 x, 脚底 y)`。
fn place(
    scene: &Scene,
    shape: &Value,
    me: &str,
    actor: bool,
    w: f64,
    h: f64,
) -> Result<(f64, f64), String> {
    let (ox, oy) = origin(scene);
    let bw = if actor { w * 0.72 } else { w };
    // `on: "table"`：站在它上面。
    match shape.get("on") {
        None | Some(Value::Null) => {}
        Some(Value::String(id)) => {
            let e = scene
                .shape(id)
                .ok_or_else(|| format!("on 引用的「{id}」不存在"))?;
            let (x, y, ew, _) = solid_box(e);
            // 上面已经有东西了：并排放。
            let mut at = (x + ew / 2.0, y + 3.0);
            for d in [0.0, -0.32, 0.32, -0.5, 0.5] {
                let c = (x + ew / 2.0 + d * ew, y + 3.0);
                if clash(scene, me, c.0 - bw / 2.0, c.1 - h, bw, h - 8.0) < 1.0 {
                    at = c;
                    break;
                }
            }
            return Ok(at);
        }
        Some(v) => {
            let (x, y) = charts::resolve_point(scene, v).map_err(|e| format!("on：{e}"))?;
            return Ok((x, y + h / 2.0));
        }
    }
    let (x, y) = (opt_num(shape, "x"), opt_num(shape, "y"));
    if let (Some(x), Some(y)) = (x, y) {
        return Ok((x, y));
    }
    let near = beside(scene, shape, bw, h)?;
    let raw = text_field(shape, "pos")?;
    let pos = match raw {
        Some(r) => Some(parse_pos(r).ok_or_else(|| bad_pos(r))?),
        None => None,
    };
    let (mut cx, base, step) = match (near, pos) {
        (Some((cx, cy, side)), pos) => {
            let base = match side {
                "above" | "below" => cy + h / 2.0,
                // 并排：站在同一条线上（对方悬空时也跟着悬空）。
                _ => {
                    let id = text_field(shape, "beside")?.unwrap_or("");
                    let e = scene.shape(id).cloned().unwrap_or(Value::Null);
                    match pos.and_then(|p| p.row) {
                        Some(r) => oy + base_row(Some(r), floor(scene)),
                        None => stand_of(&e).map(|s| s.1).unwrap_or(cy + h / 2.0),
                    }
                }
            };
            (
                cx,
                base,
                match side {
                    "left" => -1.0,
                    "right" => 1.0,
                    _ => 0.0,
                },
            )
        }
        (None, Some(p)) => (
            p.x.map(|v| ox + v)
                .or(x)
                .unwrap_or_else(|| ox + free_column(scene, me, actor, bw, h, p.row)),
            y.unwrap_or(oy + base_row(p.row, floor(scene))),
            0.0,
        ),
        (None, None) if x.is_some() || y.is_some() || scene.stage.is_some() => (
            x.unwrap_or_else(|| ox + free_column(scene, me, actor, bw, h, None)),
            y.unwrap_or(oy + floor(scene)),
            0.0,
        ),
        (None, None) => {
            let (sx, sy) = free_slot(scene, w, h);
            return Ok((sx + w / 2.0, sy + h));
        }
    };
    // 只说了大概位置的：和别人叠在一起就往旁边让一让。
    if x.is_none() && clash(scene, me, cx - bw / 2.0, base - h, bw, h) > bw * h * 0.06 {
        let (lo, hi) = match &scene.stage {
            Some(s) => (s.x + bw / 2.0 + 20.0, s.x + STAGE_W - bw / 2.0 - 20.0),
            None => (f64::MIN, f64::MAX),
        };
        let mut best = (f64::MAX, cx);
        for i in 0..40 {
            for sign in [1.0, -1.0] {
                if step != 0.0 && sign != step {
                    continue;
                }
                let c = cx + sign * i as f64 * 24.0;
                if c < lo || c > hi {
                    continue;
                }
                let cost =
                    clash(scene, me, c - bw / 2.0, base - h, bw, h) * 4.0 + (c - cx).abs() * 6.0;
                if cost < best.0 {
                    best = (cost, c);
                }
            }
        }
        cx = best.1;
    }
    Ok((cx, base))
}

/// 没说站哪：挑一列最空的（人靠两边，东西先放中间）。
fn free_column(
    scene: &Scene,
    me: &str,
    actor: bool,
    w: f64,
    h: f64,
    row: Option<&'static str>,
) -> f64 {
    let (ox, oy) = origin(scene);
    let base = oy + base_row(row, floor(scene));
    let order: [f64; 7] = if actor {
        [370.0, 1230.0, 800.0, 590.0, 1010.0, 160.0, 1440.0]
    } else {
        [800.0, 1010.0, 590.0, 1230.0, 370.0, 1440.0, 160.0]
    };
    let mut best = (f64::MAX, order[0]);
    for (i, x) in order.iter().enumerate() {
        let c = clash(scene, me, ox + x - w / 2.0, base - h, w, h) + i as f64;
        if c < best.0 {
            best = (c, *x);
        }
    }
    best.1
}

// ---- 建、改 ----

fn flip_of(shape: &Value) -> Result<Option<bool>, String> {
    if let Some(b) = shape.get("flip").and_then(super::scene::bool_arg) {
        return Ok(Some(b));
    }
    match text_field(shape, "facing")? {
        None => Ok(None),
        Some("left") => Ok(Some(true)),
        Some("right") => Ok(Some(false)),
        Some(o) => Err(format!("facing 只能是 left / right，不是「{o}」")),
    }
}

pub fn prop_color(raw: &str) -> Result<String, String> {
    // 物件用中间调：比线条色淡、比底色深。
    let mid = match normal(raw).as_str() {
        "blue" => "#74c0fc",
        "violet" | "purple" => "#b197fc",
        "green" => "#8ce99a",
        "teal" | "cyan" => "#66d9e8",
        "orange" => "#ffa94d",
        "yellow" | "amber" => "#ffe066",
        "red" => "#ff8787",
        "pink" => "#faa2c1",
        "gray" | "grey" => "#ced4da",
        "black" => "#495057",
        _ => return super::scene::color(raw),
    };
    Ok(mid.into())
}

/// 把 `shape` 里说的样子并进 `meta`；回：样子变没变。
fn dress(meta: &mut Map<String, Value>, shape: &Value, actor: bool) -> Result<bool, String> {
    let before = meta.clone();
    let mut set = |k: &str, v: Option<Value>| match v {
        Some(v) => {
            meta.insert(k.into(), v);
        }
        None => {
            meta.remove(k);
        }
    };
    if actor {
        if let Some(r) = text_field(shape, "role")? {
            set("role", Some(json!(pick(List::Roles, r)?)));
        }
        if shape.get("pose").is_some() {
            set(
                "pose",
                match text_field(shape, "pose")? {
                    Some(p) => Some(json!(pick(List::Poses, p)?)),
                    None => None,
                },
            );
            // 换了姿势没说情绪：旧情绪、旧记号不跟着留下来（刚哭完不会哭着打字）。
            for k in ["mood", "emote"] {
                if shape.get(k).is_none() {
                    set(k, None);
                }
            }
        }
        if let Some(h) = shape.get("hold") {
            let v = match h {
                Value::Null | Value::Bool(false) => json!("none"),
                Value::String(s) if normal(s) == "none" || s.trim().is_empty() => json!("none"),
                Value::String(s) => json!(pick(List::Props, s)?),
                o => return Err(format!("hold 要是物件名（收到的是{}）", value_kind_hint(o))),
            };
            set("hold", Some(v));
        }
        if let Some(t) = text_field(shape, "holdText")? {
            set("holdText", (!t.is_empty()).then(|| json!(t)));
        }
        if let Some(l) = shape.get("look") {
            match l {
                Value::Object(m) if !m.is_empty() => set("look", Some(l.clone())),
                Value::Null | Value::Object(_) => set("look", None),
                o => {
                    return Err(format!(
                    "look 要是对象，比如 {{\"hair\":\"long\",\"color\":\"#ffa94d\"}}（收到的是{}）",
                    value_kind_hint(o)
                ))
                }
            }
        }
        // 直接写 `color` 也认：和物件一样，就是 `look.color`。
        if let Some(c) = text_field(shape, "color")? {
            let mut look = shape
                .get("look")
                .or_else(|| before.get("look"))
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            look.insert("color".into(), json!(prop_color(c)?));
            set("look", Some(Value::Object(look)));
        }
    } else {
        if let Some(k) = text_field(shape, "kind")? {
            set("kind", Some(json!(pick(List::Props, k)?)));
        }
        if shape.get("state").is_some() {
            set(
                "state",
                match text_field(shape, "state")? {
                    Some(s) => Some(json!(pick(List::States, s)?)),
                    None => None,
                },
            );
        }
        if shape.get("level").is_some() {
            set(
                "level",
                opt_num(shape, "level").map(|l| {
                    // 写成百分数的也认。
                    let l = if l > 1.0 { l / 100.0 } else { l };
                    json!((l.clamp(0.0, 1.0) * 1000.0).round() / 1000.0)
                }),
            );
        }
        if let Some(t) = text_field(shape, "text")? {
            set("text", (!t.is_empty()).then(|| json!(t)));
        }
        for key in ["fill", "color"] {
            if let Some(c) = text_field(shape, key)? {
                set("color", Some(json!(prop_color(c)?)));
            }
        }
    }
    if shape.get("mood").is_some() {
        set(
            "mood",
            match text_field(shape, "mood")? {
                Some(m) if normal(m) != "none" => Some(json!(pick(List::Moods, m)?)),
                _ => None,
            },
        );
    }
    if actor && shape.get("emote").is_some() {
        set(
            "emote",
            match text_field(shape, "emote")? {
                Some(e) if normal(e) == "none" => Some(json!("none")),
                Some(e) => Some(json!(pick(List::Emotes, e)?)),
                None => None,
            },
        );
    }
    if let Some(f) = flip_of(shape)? {
        set("flip", Some(json!(f)));
    }
    Ok(before != *meta)
}

/// 旧的火柴人图章 → 现在的人物。
fn from_stamp(m: &Map<String, Value>) -> Option<Value> {
    let name = m.get("stamp")?.as_str()?.trim().strip_prefix("person/")?;
    let (role, look) = match name {
        "gentleman" | "guy" => ("man", None),
        "girl" => ("girl", None),
        "elder" => ("grandpa", None),
        "child" => ("kid", None),
        "shrug" => ("me", Some(("pose", "shrug"))),
        "happy" => ("me", Some(("mood", "happy"))),
        "sad" => ("me", Some(("mood", "sad"))),
        _ => ("me", None),
    };
    let mut out = Value::Object(m.clone());
    out["type"] = json!("actor");
    out["role"] = json!(role);
    if let Some((k, v)) = look {
        out[k] = json!(v);
    }
    // 图章的 x / y 是左上角。
    let (w, h) = (
        opt_num(&out, "width").unwrap_or(52.0),
        opt_num(&out, "height").unwrap_or(115.0),
    );
    if let Some(x) = opt_num(&out, "x") {
        out["x"] = json!(x + w / 2.0);
    }
    if let Some(y) = opt_num(&out, "y") {
        out["y"] = json!(y + h);
    }
    out["size"] = json!(h / ACTOR_H);
    for k in ["stamp", "width", "height"] {
        out.as_object_mut()?.remove(k);
    }
    Some(out)
}

/// `{ "actor": "dev" }` / `{ "prop": "server" }`：不写 type 的简写。
pub fn shorthand(shape: &Value) -> Option<Value> {
    let m = shape.as_object()?;
    if let Some(s) = from_stamp(m) {
        return Some(s);
    }
    if let Some(Value::String(t)) = m.get("type") {
        // `type: "person"` 之类直接把角色 / 物件名写进 type。
        return match t.as_str() {
            "actor" | "prop" => {
                let mut out = shape.clone();
                for (from, to) in [("actor", "role"), ("name", "role"), ("prop", "kind")] {
                    if m.get(to).is_none() {
                        if let Some(v) = m.get(from).filter(|v| v.is_string()) {
                            if (t == "actor") == (to == "role") {
                                out[to] = v.clone();
                            }
                        }
                    }
                }
                Some(out)
            }
            _ => None,
        };
    }
    for (key, kind, to) in [("actor", "actor", "role"), ("prop", "prop", "kind")] {
        if let Some(v) = m.get(key).filter(|v| v.is_string()) {
            let mut out = shape.clone();
            out["type"] = json!(kind);
            out[to] = v.clone();
            return Some(out);
        }
    }
    let kind = if m.contains_key("role") {
        "actor"
    } else if m.contains_key("kind") && !m.contains_key("text") {
        "prop"
    } else {
        return None;
    };
    let mut out = shape.clone();
    out["type"] = json!(kind);
    Some(out)
}

pub fn add_figure(
    scene: &mut Scene,
    kind: &str,
    shape: &Value,
    index: usize,
) -> Result<String, String> {
    let actor = kind == "actor";
    let where_ = format!("add[{index}]");
    let head = |e: String| {
        format!(
            "第 {} 个图形（{}）：{e}（{where_}）",
            index + 1,
            if actor { "人物" } else { "物件" }
        )
    };
    let mut meta = Map::new();
    dress(&mut meta, shape, actor).map_err(head)?;
    if actor && !meta.contains_key("role") {
        meta.insert("role".into(), json!("me"));
    }
    if !actor && !meta.contains_key("kind") {
        return Err(head(
            "缺 kind（什么物件，比如 server；全部名单 canvas_library {\"category\":\"props\"}）"
                .into(),
        ));
    }
    let (id, min_version) = claim_id_and_clear_tombstones(scene, shape, &where_, index)?;
    let meta = Value::Object(meta);
    let k = size_of(shape).map_err(head)?.unwrap_or(1.0) * base_scale(scene);
    let (bw, bh) = body_of(&meta, actor);
    let (cx, base) = place(scene, shape, &id, actor, bw * k, bh * k).map_err(head)?;
    let (x, y, w, h) = frame_at(&meta, actor, cx, base, k);
    let mut custom = Map::new();
    custom.insert(
        if actor { "dockActor" } else { "dockProp" }.into(),
        meta.clone(),
    );
    if let Some(v) = min_version {
        custom.insert("dockMinVersion".into(), json!(v));
    }
    let mut e = image_skeleton(&id, (x, y, w, h), custom);
    if let Some(op) = opt_num(shape, "opacity") {
        e["opacity"] = json!(op.clamp(0.0, 100.0));
    }
    scene.pending.push(e);
    // 人物没有「身上的字」：写 text 就是给他起名字。
    let label = match text_field(shape, "label").map_err(head)? {
        None if actor => text_field(shape, "text").map_err(head)?,
        l => l,
    };
    if let Some(l) = label {
        set_label(scene, &id, l);
    }
    Ok(id)
}

/// 流程图里的人物 / 物件节点：占多大。
pub fn node_size(node: &Value) -> Result<(f64, f64), String> {
    let actor = node.get("type").and_then(Value::as_str) == Some("actor");
    let mut meta = Map::new();
    dress(&mut meta, node, actor)?;
    let k = size_of(node)?.unwrap_or(1.0);
    let (w, h) = body_of(&Value::Object(meta), actor);
    let named = node
        .get("text")
        .and_then(Value::as_str)
        .map(|t| charts::text_size(t, 20.0).0)
        .unwrap_or(0.0);
    Ok(((w * k).max(named), h * k))
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn image_skeleton(
    id: &str,
    (x, y, w, h): (f64, f64, f64, f64),
    custom: Map<String, Value>,
) -> Value {
    json!({
        "type": "image", "id": id, "x": round2(x), "y": round2(y), "width": round2(w), "height": round2(h),
        "scale": [1, 1], "strokeColor": "transparent", "backgroundColor": "transparent",
        "customData": custom,
    })
}

/// 脚下的名字：跟着人走。空字符串 = 去掉。
fn set_label(scene: &mut Scene, id: &str, text: &str) {
    let label = format!("{id}__name");
    if scene.shape(&label).is_some() {
        let _ = super::scene::delete_one(scene, &label);
    }
    let Some((cx, base, _)) = scene.shape(id).and_then(stand_of) else {
        return;
    };
    // 同一组：用户在画布上拖人，名字一起走。没名字就不成组，一个图形的组没有意义。
    let group = format!("{id}-g");
    let named = !text.trim().is_empty();
    join_group(scene, id, &group, named);
    if !named {
        return;
    }
    // 人和名字是一起删、一起重画的：人记着的下限，名字也要压过。
    let floor = scene
        .shape(id)
        .and_then(|e| e.pointer("/customData/dockMinVersion"))
        .and_then(Value::as_u64);
    let font = if scene.stage.is_some() { 34.0 } else { 20.0 };
    let part = charts::raw_text(
        charts::TextPart {
            id: label,
            text,
            cx,
            top: base + font * 0.35,
            font,
            stroke: "#495057",
            align: "center",
        },
        &group,
        id,
    );
    push_reborn(scene, part, floor);
}

/// 把图形放进 / 拿出一个组；别的组不动。
fn join_group(scene: &mut Scene, id: &str, group: &str, join: bool) {
    let write = |e: &mut Value| {
        let mut groups = e
            .get("groupIds")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if groups.iter().any(|g| g.as_str() == Some(group)) == join {
            return false;
        }
        if join {
            // 最里层的组排最前（Excalidraw 的约定）。
            groups.insert(0, json!(group));
        } else {
            groups.retain(|g| g.as_str() != Some(group));
        }
        e["groupIds"] = json!(groups);
        true
    };
    if let Some(i) = scene.pending_index(id) {
        write(&mut scene.pending[i]);
    } else if let Some(i) = scene.index_of(id) {
        if write(&mut scene.elements[i]) {
            bump(&mut scene.elements[i]);
        }
    }
}

/// 模型给的 `x` / `y`（站的位置）换成元素的左上角；内部的挪动（对齐、排布）直接给左上角，不走这里。
pub fn to_corner(scene: &Scene, id: &str, patch: &Value) -> Value {
    let mut out = patch.clone();
    let Some(e) = scene.shape(id) else {
        return out;
    };
    let Some((cx, base, _)) = stand_of(e) else {
        return out;
    };
    if let Some(x) = opt_num(patch, "x") {
        out["x"] = json!(x - (cx - num(e, "x")));
    }
    if let Some(y) = opt_num(patch, "y") {
        out["y"] = json!(y - (base - num(e, "y")));
    }
    out
}

/// 改人物 / 物件：姿势、情绪、手里拿的、状态、大小、位置。`Ok(false)` = 不是人物也不是物件。
pub fn update_figure(scene: &mut Scene, id: &str, patch: &Value) -> Result<bool, String> {
    let Some(cur) = scene.shape(id).cloned() else {
        return Ok(false);
    };
    let actor = actor_meta(&cur).is_some();
    let Some(old) = actor_meta(&cur).or_else(|| prop_meta(&cur)) else {
        return Ok(false);
    };
    let mut meta = old.as_object().cloned().unwrap_or_default();
    // 改样子时写 actor / prop / type 的简写也认。
    let patch = &{
        let mut p = patch.clone();
        for (from, to) in [("actor", "role"), ("prop", "kind")] {
            if p.get(to).is_none() {
                if let Some(v) = p.get(from).filter(|v| v.is_string()).cloned() {
                    p[to] = v;
                }
            }
        }
        p
    };
    dress(&mut meta, patch, actor)?;
    let meta = Value::Object(meta);
    let (cx0, base0, k0) = stand_of(&cur).unwrap_or_default();
    let mut k = k0;
    if let Some(s) = size_of(patch)? {
        k = s * base_scale(scene);
    } else if let Some(h) = opt_num(patch, "height").filter(|h| *h > 4.0) {
        k = k0 * h / num(&cur, "height").abs().max(1.0);
    } else if let Some(w) = opt_num(patch, "width").filter(|w| *w > 4.0) {
        k = k0 * w / num(&cur, "width").abs().max(1.0);
    }
    let (mut cx, mut base) = (cx0, base0);
    if let Some(x) = opt_num(patch, "x") {
        cx = x + (cx0 - num(&cur, "x"));
    }
    if let Some(y) = opt_num(patch, "y") {
        base = y + (base0 - num(&cur, "y"));
    }
    if ["pos", "beside", "above", "below", "on"]
        .iter()
        .any(|key| patch.get(*key).is_some_and(|v| !v.is_null()))
    {
        let (bw, bh) = body_of(&meta, actor);
        let mut at = patch.clone();
        for key in ["x", "y"] {
            if let Some(m) = at.as_object_mut() {
                m.remove(key);
            }
        }
        (cx, base) = place(scene, &at, id, actor, bw * k, bh * k)?;
    }
    let (x, y, w, h) = frame_at(&meta, actor, cx, base, k);
    let opacity = opt_num(patch, "opacity").map(|o| o.clamp(0.0, 100.0));
    let key = if actor { "dockActor" } else { "dockProp" };
    let write = |e: &mut Value| {
        e["x"] = json!(round2(x));
        e["y"] = json!(round2(y));
        e["width"] = json!(round2(w));
        e["height"] = json!(round2(h));
        if let Some(o) = opacity {
            e["opacity"] = json!(o);
        }
        if let Some(m) = e.get_mut("customData").and_then(Value::as_object_mut) {
            m.insert(key.into(), meta.clone());
        }
    };
    if let Some(i) = scene.pending_index(id) {
        write(&mut scene.pending[i]);
    } else if let Some(i) = scene.index_of(id) {
        // 已经画出来的：就地改（图层不动），界面按新样子换图。
        write(&mut scene.elements[i]);
        bump(&mut scene.elements[i]);
    }
    shift_stamp_parts(scene, id, cx - cx0, base - base0);
    if let Some(l) = text_field(patch, "label")? {
        set_label(scene, id, l);
    }
    Ok(true)
}

// ---- 一场戏的布景 ----

pub fn backdrop_id(stage: &str) -> String {
    format!("scene:{stage}")
}

pub fn add_backdrop(scene: &mut Scene, stage: &Stage) {
    let mut custom = Map::new();
    custom.insert("dockBackdrop".into(), json!(stage.backdrop));
    let mut s = json!({ "id": stage.id });
    if let Some(t) = &stage.title {
        s["title"] = json!(t);
    }
    custom.insert("dockScene".into(), s);
    let mut e = image_skeleton(
        &backdrop_id(&stage.id),
        (stage.x, stage.y, STAGE_W, STAGE_H),
        custom,
    );
    e["locked"] = json!(true);
    push_reborn(scene, e, None);
}

/// 放进待画的骨架。同一个 id 上一遍用过又删了：删除记录让位，新的记下要压过它的版本
/// （界面合并时版本高的赢）。`floor`：别处已经清掉的删除记录算出来的下限。
fn push_reborn(scene: &mut Scene, mut e: Value, floor: Option<u64>) {
    let mut min = floor;
    if let Some(i) = id_of(&e).and_then(|id| scene.index_of(id)) {
        let old = scene.elements.remove(i);
        min = min.max(Some(num(&old, "version") as u64 + 1));
    }
    if let Some(v) = min {
        e["customData"]["dockMinVersion"] = json!(v);
    }
    scene.pending.push(e);
}

/// 画板上已有的场景（按元素上的记录）。
pub fn stage_on_board(scene: &Scene, id: &str) -> Option<Stage> {
    scene
        .live()
        .chain(scene.pending.iter())
        .find(|e| {
            e.pointer("/customData/dockScene/id")
                .and_then(Value::as_str)
                == Some(id)
        })
        .map(|e| {
            let backdrop = backdrop_meta(e).unwrap_or(PAPER).to_string();
            Stage {
                id: id.to_string(),
                title: e
                    .pointer("/customData/dockScene/title")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                floor: floor_of(&backdrop),
                backdrop,
                x: num(e, "x"),
                y: num(e, "y"),
            }
        })
}

/// 新的一场放在画板哪里：三个一行，像连环画；第一场放在现有内容的右边。
pub fn next_panel(scene: &Scene) -> (f64, f64) {
    const DX: f64 = 1800.0;
    const DY: f64 = 1100.0;
    let first = scene
        .live()
        .chain(scene.pending.iter())
        .find(|e| backdrop_meta(e).is_some())
        .map(|e| (num(e, "x"), num(e, "y")));
    let (x0, y0) = first.unwrap_or_else(|| match scene.bounds() {
        Some((_, top, right, _)) => ((right + 240.0).round(), top.round()),
        None => (0.0, 0.0),
    });
    let taken = |x: f64, y: f64| {
        scene.live().chain(scene.pending.iter()).any(|e| {
            let (ex, ey) = (num(e, "x"), num(e, "y"));
            let (ew, eh) = (num(e, "width").abs(), num(e, "height").abs());
            x - 40.0 < ex + ew
                && x + STAGE_W + 40.0 > ex
                && y - 40.0 < ey + eh
                && y + STAGE_H + 40.0 > ey
        })
    };
    for i in 0..400 {
        let (x, y) = (x0 + (i % 3) as f64 * DX, y0 + (i / 3) as f64 * DY);
        if !taken(x, y) {
            return (x, y);
        }
    }
    (x0, y0 + 134.0 * DY)
}

// ---- 手写标题、手画记号 ----

struct Ink<'a> {
    color: &'a str,
    width: f64,
    opacity: f64,
}

fn raw_freedraw(id: &str, pts: &[(f64, f64)], ink: &Ink<'_>, custom: Value) -> Value {
    let (x0, y0) = pts.first().copied().unwrap_or_default();
    let rel: Vec<Value> = pts
        .iter()
        .map(|(x, y)| json!([round2(x - x0), round2(y - y0)]))
        .collect();
    let span = |f: fn(&(f64, f64)) -> f64| {
        let (lo, hi) = pts
            .iter()
            .map(f)
            .fold((f64::MAX, f64::MIN), |a, v| (a.0.min(v), a.1.max(v)));
        round2(hi - lo)
    };
    json!({
        "type": "freedraw", "id": id, "x": round2(x0), "y": round2(y0),
        "width": span(|p| p.0), "height": span(|p| p.1), "angle": 0,
        "strokeColor": ink.color, "backgroundColor": "transparent", "fillStyle": "solid",
        "strokeWidth": ink.width, "strokeStyle": "solid", "roughness": 1, "opacity": ink.opacity,
        "groupIds": [], "frameId": null, "roundness": null, "seed": nonce() % 2_000_000_000,
        "version": 1, "versionNonce": nonce() % 2_000_000_000, "isDeleted": false,
        "boundElements": null, "updated": now_ms(), "link": null, "locked": false,
        "points": rel, "pressures": [], "simulatePressure": true, "lastCommittedPoint": null,
        "customData": custom,
    })
}

/// 没人占着的 id。删掉的不算占着（放进去时用 [`push_reborn`]）。
fn free_id(scene: &Scene, base: &str) -> String {
    if scene.shape(base).is_none() {
        return base.to_string();
    }
    (2..)
        .map(|n| format!("{base}-{n}"))
        .find(|i| scene.shape(i).is_none())
        .expect("unbounded")
}

/// 一条略带抖动的手画横线。
fn wavy(x0: f64, x1: f64, y: f64, amp: f64) -> Vec<(f64, f64)> {
    let n = 26;
    (0..=n)
        .map(|i| {
            let u = i as f64 / n as f64;
            (
                x0 + (x1 - x0) * u,
                y + (u * 7.0 + 0.6).sin() * amp - u * amp * 0.8,
            )
        })
        .collect()
}

pub const MARKS: &[&str] = &[
    "circle",
    "underline",
    "cross",
    "check",
    "highlight",
    "box",
    "strike",
];

/// 在某个东西上手画一个记号。回记号的 id。
pub fn add_mark(scene: &mut Scene, payload: &Value) -> Result<Vec<String>, String> {
    let targets: Vec<String> = match payload
        .get("mark")
        .filter(|v| !v.is_null())
        .or_else(|| payload.get("ids"))
        .or_else(|| payload.get("target"))
    {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    };
    if targets.is_empty() {
        return Err("mark 要写画在谁身上：{ \"mark\": \"图形 id\", \"how\": \"circle\" }".into());
    }
    let how = text_field(payload, "how")?.unwrap_or("circle");
    let how = match normal(how).as_str() {
        "x" | "no" | "wrong" | "cross-out" => "cross".into(),
        "tick" | "ok" | "yes" | "correct" => "check".into(),
        "rect" | "rectangle" | "frame" => "box".into(),
        "strikethrough" | "strike-through" => "strike".into(),
        "ring" | "ellipse" => "circle".to_string(),
        "marker" => "highlight".to_string(),
        o => o.to_string(),
    };
    if !MARKS.contains(&how.as_str()) {
        return Err(format!(
            "mark 的 how「{how}」不认识（可用 {}）",
            MARKS.join(" / ")
        ));
    }
    let color = match text_field(payload, "color")? {
        Some(c) => match resolve_palette(c) {
            Some((s, _)) => s.to_string(),
            None => super::scene::color(c)?,
        },
        None => match how.as_str() {
            "check" => "#2f9e44".into(),
            "highlight" => "#ffd43b".into(),
            _ => "#e03131".into(),
        },
    };
    let staged = scene.stage.is_some();
    let width = opt_num(payload, "strokeWidth")
        .unwrap_or(if staged { 1.9 } else { 1.2 })
        .clamp(0.3, 12.0);
    let mut made = Vec::new();
    for target in targets {
        let e = scene
            .shape(&target)
            .ok_or_else(|| format!("mark 引用的「{target}」不存在"))?;
        let (x, y, w, h) = if kind_of(e) == "text" && num(e, "width") < 1.0 {
            let (tw, th) = charts::text_size(
                e.get("text").and_then(Value::as_str).unwrap_or(""),
                opt_num(e, "fontSize").unwrap_or(20.0),
            );
            (num(e, "x"), num(e, "y"), tw, th)
        } else {
            solid_box(e)
        };
        let id = match text_field(payload, "id")? {
            Some(i) if made.is_empty() && i != target => free_id(scene, i),
            _ => free_id(scene, &format!("mark-{target}")),
        };
        let custom = json!({ "dockMark": target });
        let ink = Ink {
            color: &color,
            width,
            opacity: 100.0,
        };
        let pad = if staged { 22.0 } else { 14.0 };
        let (cx, cy) = (x + w / 2.0, y + h / 2.0);
        let mut strokes: Vec<Vec<(f64, f64)>> = Vec::new();
        let mut own = ink;
        match how.as_str() {
            "circle" => {
                // 外切椭圆，多描一小段，收笔时往外甩。
                let (rx, ry) = (
                    (w / 2.0 * 1.16 + pad).max(26.0),
                    (h / 2.0 * 1.16 + pad).max(26.0),
                );
                let n = 64;
                strokes.push(
                    (0..=n)
                        .map(|i| {
                            let u = i as f64 / n as f64;
                            let a = -2.1 + u * std::f64::consts::TAU * 1.13;
                            let r = 0.96 + 0.07 * u + 0.018 * (a * 3.0).sin();
                            (cx + a.cos() * rx * r, cy + a.sin() * ry * r)
                        })
                        .collect(),
                );
            }
            "box" => {
                let (l, t, r, b) = (x - pad, y - pad, x + w + pad, y + h + pad);
                let mut p = Vec::new();
                for (from, to) in [
                    ((l, t), (r, t)),
                    ((r, t), (r, b)),
                    ((r, b), (l, b)),
                    ((l, b), (l + 2.0, t - 8.0)),
                ] {
                    for i in 0..12 {
                        let u = i as f64 / 12.0;
                        let wob = (u * std::f64::consts::PI).sin() * 3.0;
                        p.push((
                            from.0 + (to.0 - from.0) * u + wob,
                            from.1 + (to.1 - from.1) * u + wob,
                        ));
                    }
                }
                strokes.push(p);
            }
            "underline" => strokes.push(wavy(x - 6.0, x + w + 6.0, y + h + pad * 0.4, 4.0)),
            "strike" => strokes.push(wavy(x - 10.0, x + w + 10.0, cy + 2.0, 4.0)),
            "highlight" => {
                own.opacity = 38.0;
                own.width = (h * 0.72 / 4.25).clamp(2.0, 40.0);
                strokes.push(wavy(x - 4.0, x + w + 4.0, cy, 2.0));
            }
            "check" => {
                let s = (w.min(h) * 0.42).clamp(30.0, 90.0);
                let (px, py) = (x + w - s * 0.2, y + s * 0.2);
                strokes.push(vec![
                    (px - s * 0.5, py),
                    (px - s * 0.38, py + s * 0.18),
                    (px - s * 0.2, py + s * 0.45),
                    (px + s * 0.1, py - s * 0.05),
                    (px + s * 0.55, py - s * 0.6),
                ]);
                own.width *= 1.7;
            }
            _ => {
                let s = (w.min(h) * 0.5).clamp(26.0, 130.0);
                let stroke = |a: (f64, f64), b: (f64, f64)| -> Vec<(f64, f64)> {
                    (0..=10)
                        .map(|i| {
                            let u = i as f64 / 10.0;
                            let bend = (u * std::f64::consts::PI).sin() * s * 0.06;
                            (a.0 + (b.0 - a.0) * u + bend, a.1 + (b.1 - a.1) * u)
                        })
                        .collect()
                };
                strokes.push(stroke((cx - s, cy - s), (cx + s, cy + s)));
                strokes.push(stroke((cx + s, cy - s * 0.95), (cx - s, cy + s)));
                own.width *= 1.7;
            }
        }
        for (i, pts) in strokes.iter().enumerate() {
            let e = if i == 0 {
                raw_freedraw(&id, pts, &own, custom.clone())
            } else {
                raw_freedraw(
                    &format!("{id}__p{i}"),
                    pts,
                    &own,
                    json!({ "dockMark": target, "dockStampPart": id }),
                )
            };
            push_reborn(scene, e, None);
        }
        made.push(id);
    }
    Ok(made)
}

/// 大标题：一行大字 + 手画下划线，可带一行小字。
pub fn add_title(scene: &mut Scene, payload: &Value) -> Result<String, String> {
    let text = text_field(payload, "title")?
        .or(text_field(payload, "text")?)
        .filter(|t| !t.is_empty())
        .ok_or("title 要写标题的字")?
        .to_string();
    let sub = text_field(payload, "sub")?
        .or(text_field(payload, "subtitle")?)
        .filter(|t| !t.is_empty())
        .map(str::to_string);
    let staged = scene.stage.is_some();
    let units = charts::text_size(&text, 1.0).0;
    let font = opt_num(payload, "fontSize")
        .unwrap_or(if staged { 88.0 } else { 56.0 })
        .min(1360.0 / units.max(1.0))
        .clamp(20.0, 200.0)
        .round();
    let (w, h) = charts::text_size(&text, font);
    let sub_font = (font * 0.46).round();
    let total = h + sub.as_ref().map_or(0.0, |_| sub_font * 1.9);
    let (cx, top) = match (
        opt_num(payload, "x"),
        opt_num(payload, "y"),
        center_for(scene, payload, w, total)?,
    ) {
        (_, _, Some((x, y))) => (x, y - total / 2.0),
        (Some(x), Some(y), None) => (x, y),
        _ if staged => {
            let (ox, oy) = origin(scene);
            (ox + STAGE_W / 2.0, oy + 92.0)
        }
        _ => {
            let (x, y) = free_slot(scene, w, total);
            (x + w / 2.0, y)
        }
    };
    let stroke = match text_field(payload, "color")? {
        Some(c) => match resolve_palette(c) {
            Some((s, _)) => s.to_string(),
            None => super::scene::color(c)?,
        },
        None => "#1e1e1e".into(),
    };
    let (id, floor) = match text_field(payload, "id")? {
        Some(i) if !i.is_empty() => {
            claim_id_and_clear_tombstones(scene, &json!({ "id": i }), "title", 0)?
        }
        _ => (
            free_id(
                scene,
                &match &scene.stage {
                    Some(s) => format!("title-{}", s.id),
                    None => "title".into(),
                },
            ),
            None,
        ),
    };
    let group = format!("{id}-g");
    let main = json!({
        "type": "text", "id": id, "x": round2(cx - w / 2.0), "y": round2(top), "text": text, "fontSize": font,
        "fontFamily": 5, "textAlign": "center", "strokeColor": stroke,
        "customData": { "dockAnchor": { "x": cx, "align": "center" } },
    });
    push_reborn(scene, main, floor);
    if payload.get("underline").and_then(super::scene::bool_arg) != Some(false) {
        let y = top + h + font * 0.04;
        let line = raw_freedraw(
            &format!("{id}__p1"),
            &wavy(cx - w * 0.46, cx + w * 0.46, y, font * 0.05),
            &Ink {
                color: "#ffa94d",
                width: font * 0.028,
                opacity: 100.0,
            },
            json!({ "dockStampPart": id }),
        );
        push_reborn(scene, line, floor);
    }
    if let Some(sub) = sub {
        let part = charts::raw_text(
            charts::TextPart {
                id: format!("{id}__p2"),
                text: &sub,
                cx,
                top: top + h + sub_font * 0.62,
                font: sub_font,
                stroke: "#5c6370",
                align: "center",
            },
            &group,
            &id,
        );
        push_reborn(scene, part, floor);
    }
    Ok(id)
}

// ---- 名单给模型看 ----

/// `canvas_library {category:"props"}` 之类：一行一个，名字 + 说明。
pub fn list_text(list: List) -> String {
    let names = list.names();
    let mut out = format!("{} {} 个：\n", list.title(), names.len());
    for n in names {
        match list.note(n) {
            Some(t) => out.push_str(&format!("- {n}：{t}\n")),
            None => out.push_str(&format!("- {n}\n")),
        }
    }
    out
}

pub fn list_named(raw: &str) -> Option<List> {
    Some(match normal(raw).as_str() {
        "roles" | "role" | "actors" | "actor" | "people" | "person" | "characters" => List::Roles,
        "poses" | "pose" => List::Poses,
        "moods" | "mood" | "emotions" => List::Moods,
        "emotes" | "emote" => List::Emotes,
        "props" | "prop" | "objects" => List::Props,
        "states" | "state" => List::States,
        "backdrops" | "backdrop" | "scenes" | "backgrounds" => List::Backdrops,
        "fx" | "effects" | "effect" => List::Fx,
        "motions" | "motion" => List::Motions,
        _ => return None,
    })
}

/// 按关键词找物件 / 角色（别名、说明都算）。
pub fn search(terms: &[String]) -> Vec<(&'static str, String, &'static str)> {
    let mut out = Vec::new();
    for (list, kind) in [(List::Roles, "actor"), (List::Props, "prop")] {
        for n in list.names() {
            let alias = list
                .aliases()
                .iter()
                .find(|(to, _)| *to == n)
                .map(|(_, a)| *a)
                .unwrap_or("");
            let note = list.note(n).unwrap_or("");
            if terms.iter().any(|t| {
                n == t
                    || (t.len() >= 3 && n.contains(t.as_str()))
                    || alias.split(' ').any(|a| a == t)
                    || (t.len() >= 3 && note.contains(t.as_str()))
            }) {
                out.push((kind, n.to_string(), note));
            }
        }
    }
    out
}

#[cfg(test)]
#[path = "figures_tests.rs"]
mod tests;
