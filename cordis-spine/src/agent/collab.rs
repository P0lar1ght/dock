//! 预设里声明的协作方式：分组（`teams`）与共享状态（`shared_state`）。
//!
//! 两样都写在 `agent.yml`，子代理继承所属预设的（[`super::presets::AgentPreset::inherit_scope`]）。
//! 运行时它们做两件事：
//! - 渲染成系统提示里的一段 `<collaboration>`（主代理看全貌，组员看自己在哪组、找谁），
//!   静态、跟着预设走，不随轮次变，前缀缓存不受影响；
//! - `task` 派一个声明过组的角色时自动进那一组（[`team_of`]），不用模型每次写 `team`。
//!
//! GUI 的协作图也按它画。

use serde::{Deserialize, Serialize};

/// 组名上限，和 `task` 的 `team` 参数同一个数。
pub const MAX_TEAM_NAME_CHARS: usize = 40;
/// `shared_state` 的 `owner` 写这个 = 主代理。
pub const MAIN_OWNER: &str = "main";

/// 一组子代理：同组的孩子之间能直接 `send_message`（见 `docs/tools/task.md`「组员互发」）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamDef {
    pub name: String,
    /// 角色 id（`agents/<id>.yml` 的文件名）。一个角色只能在一组里。
    #[serde(default)]
    pub members: Vec<String>,
    /// 枢纽：组员每一跳的结论直接发给它（它负责汇总、去重）。不写 = 没有枢纽。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub: Option<String>,
    /// 给模型看的一句话：这组怎么配合。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

/// 一份大家都看、按约定写的共享状态：工作区里的文件 / 目录，或工作区记忆里的一篇笔记。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedState {
    /// 工作区里的相对路径；目录以 `/` 结尾。和 `memory` 二选一。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// 工作区记忆里的一篇主题笔记（`topics/<memory>.md`，不带 `.md`）。记忆开着时每一步的
    /// 记忆索引都会带上它的最新标题，所以适合放「大家要及时知道」的关键结论。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<String>,
    /// 谁写：角色 id，或 `main`（主代理）。不写 = 谁都可以写。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

impl SharedState {
    /// 给人和模型看的名字：路径原样，记忆笔记写成 `[[name]]`。
    pub fn label(&self) -> String {
        match (&self.path, &self.memory) {
            (Some(p), _) => format!("`{p}`"),
            (None, Some(m)) => format!("记忆笔记 [[{m}]]"),
            (None, None) => String::new(),
        }
    }
}

/// `role` 在哪一组（声明里第一组；校验保证最多一组）。
pub fn team_of<'a>(teams: &'a [TeamDef], role: &str) -> Option<&'a TeamDef> {
    teams.iter().find(|t| t.members.iter().any(|m| m == role))
}

/// 写盘前的校验（GUI / `preset/update` 走这里）：`roles` 是这份预设的子代理 id。
/// 返回规整过的两份（去掉首尾空白、记忆笔记去掉 `.md`）。
pub fn check(
    teams: Vec<TeamDef>,
    shared: Vec<SharedState>,
    roles: &[String],
) -> Result<(Vec<TeamDef>, Vec<SharedState>), String> {
    let known = |id: &str| roles.iter().any(|r| r == id);
    let mut seen_names: Vec<String> = Vec::new();
    let mut placed: Vec<(String, String)> = Vec::new();
    let mut out_teams = Vec::with_capacity(teams.len());
    for mut team in teams {
        team.name = team.name.trim().to_string();
        team.note = team.note.trim().to_string();
        if team.name.is_empty() {
            return Err("组名不能为空".into());
        }
        if team.name.chars().count() > MAX_TEAM_NAME_CHARS {
            return Err(format!(
                "组名最长 {MAX_TEAM_NAME_CHARS} 个字：{}",
                team.name
            ));
        }
        if seen_names.contains(&team.name) {
            return Err(format!("组名重复：{}", team.name));
        }
        seen_names.push(team.name.clone());
        let mut members: Vec<String> = Vec::new();
        for m in team.members {
            let m = m.trim().to_string();
            if m.is_empty() || members.contains(&m) {
                continue;
            }
            if !known(&m) {
                return Err(format!("组「{}」里的 {m} 不是这个预设的子代理", team.name));
            }
            if let Some((_, other)) = placed.iter().find(|(r, _)| *r == m) {
                return Err(format!(
                    "{m} 同时在组「{other}」和「{}」里；一个角色只能在一组",
                    team.name
                ));
            }
            placed.push((m.clone(), team.name.clone()));
            members.push(m);
        }
        if members.len() < 2 {
            return Err(format!("组「{}」至少要两个成员", team.name));
        }
        team.members = members;
        team.hub = team
            .hub
            .map(|h| h.trim().to_string())
            .filter(|h| !h.is_empty());
        if let Some(hub) = &team.hub {
            if !team.members.contains(hub) {
                return Err(format!("组「{}」的枢纽 {hub} 不在组里", team.name));
            }
        }
        out_teams.push(team);
    }
    let mut out_shared = Vec::with_capacity(shared.len());
    for mut s in shared {
        let path = s
            .path
            .take()
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty());
        let memory = s
            .memory
            .take()
            .map(|m| m.trim().trim_end_matches(".md").to_string())
            .filter(|m| !m.is_empty());
        match (&path, &memory) {
            (Some(_), Some(_)) => return Err("共享状态一条只能是路径或记忆笔记之一".into()),
            (None, None) => return Err("共享状态要写路径或记忆笔记".into()),
            (Some(p), None) => {
                let rel = std::path::Path::new(p);
                if rel.is_absolute()
                    || p.starts_with('~')
                    || rel
                        .components()
                        .any(|c| matches!(c, std::path::Component::ParentDir))
                {
                    return Err(format!("共享状态的路径要写工作区里的相对路径：{p}"));
                }
            }
            (None, Some(m)) => {
                if m.contains(['/', '\\']) || m.chars().any(char::is_whitespace) {
                    return Err(format!("记忆笔记写文件名（不带 .md、不带目录和空白）：{m}"));
                }
            }
        }
        s.path = path;
        s.memory = memory;
        s.owner = s
            .owner
            .map(|o| o.trim().to_string())
            .filter(|o| !o.is_empty());
        if let Some(owner) = &s.owner {
            if owner != MAIN_OWNER && !known(owner) {
                return Err(format!(
                    "共享状态 {} 的写入人 {owner} 不是这个预设的子代理（主代理写 main）",
                    s.label()
                ));
            }
        }
        s.note = s.note.trim().to_string();
        out_shared.push(s);
    }
    Ok((out_teams, out_shared))
}

/// 系统提示里的 `<collaboration>` 段。`me` = 这段给谁看：`None` 是派活的主代理，
/// `Some(role)` 是那个子代理。没有可说的（没声明分组和共享状态）回 `None`。
///
/// 盘上手写的配置可能没过 [`check`]：认不出的成员、跟两组的角色照原样写出来，不在
/// 这里再判一次——渲染只是把声明讲给模型听，真正的拦截在 `task` 派活时。
pub fn render(teams: &[TeamDef], shared: &[SharedState], me: Option<&str>) -> Option<String> {
    let mine = me.and_then(|role| team_of(teams, role));
    let team_lines = |t: &TeamDef| -> String {
        let members: Vec<String> = t
            .members
            .iter()
            .map(|m| {
                if t.hub.as_deref() == Some(m.as_str()) {
                    format!("{m}（枢纽）")
                } else {
                    m.clone()
                }
            })
            .collect();
        let mut line = format!("- 组「{}」：{}", t.name, members.join("、"));
        if !t.note.is_empty() {
            line.push_str(&format!("。{}", t.note));
        }
        line
    };
    let mut parts: Vec<String> = Vec::new();
    match me {
        None if !teams.is_empty() => {
            let mut s = String::from(
                "## 分组\n用 task 派下面这些角色时会自动进对应的组（不用再传 team，传了别的组会被拒）。同组的孩子能直接 send_message 互相转交；组员回合结束仍会通知你。\n",
            );
            for t in teams {
                s.push_str(&team_lines(t));
                s.push('\n');
            }
            s.push_str("没列在组里的角色只和你说话。");
            parts.push(s);
        }
        Some(role) => {
            if let Some(t) = mine {
                let others: Vec<&str> = t
                    .members
                    .iter()
                    .map(String::as_str)
                    .filter(|m| *m != role)
                    .collect();
                let mut s = format!(
                    "## 你的组\n你在组「{}」，同组：{}。用 send_message 直接发给组员（agent_id 用 list_agents 里的 id）：对方在跑就在它下一步读到；对方闲着默认只收着、等它下一轮开头再看，要它马上处理加 wake: true。",
                    t.name,
                    others.join("、")
                );
                match t.hub.as_deref() {
                    Some(hub) if hub == role => s.push_str(
                        "\n你是这组的枢纽：组员会把每一跳的结论直接发给你，你负责去重、归并，有需要派活或要人拍板的事再回报派你的主代理。",
                    ),
                    Some(hub) => s.push_str(&format!(
                        "\n枢纽是{hub}：每一跳的结论（包括失败和「没有发现」）直接 send_message 给{hub}（wake: true），不必再经主代理转发；派活、改范围、要拍板的事仍找主代理。"
                    )),
                    None => {}
                }
                if !t.note.is_empty() {
                    s.push_str(&format!("\n{}", t.note));
                }
                parts.push(s);
            }
        }
        None => {}
    }
    if !shared.is_empty() {
        let mut s = String::from("## 共享状态\n");
        let mut has_memory = false;
        for item in shared {
            let label = item.label();
            if label.is_empty() {
                continue;
            }
            has_memory |= item.memory.is_some();
            let who = match item.owner.as_deref() {
                None => "谁都可以写".to_string(),
                Some(o) if Some(o) == me => "你来写，别人只读".to_string(),
                Some(MAIN_OWNER) if me.is_none() => "你来写，别人只读".to_string(),
                Some(MAIN_OWNER) => "主代理写，你只读".to_string(),
                Some(o) => format!("{o} 写，别人只读"),
            };
            s.push_str(&format!("- {label}（{who}）"));
            if !item.note.is_empty() {
                s.push_str(&format!("：{}", item.note));
            }
            s.push('\n');
        }
        if has_memory {
            s.push_str("记忆笔记在工作区记忆的 `topics/` 下（目录见「长期记忆」提醒）。记忆开着时，每一步开头的记忆索引会带上这些笔记的最新标题行：看到变了就用 memory_get 读全文。写的人把最关键的一句结论放在标题行。记忆没开就跳过记忆笔记，只用文件。");
        }
        parts.push(s.trim_end().to_string());
    }
    if parts.is_empty() {
        return None;
    }
    Some(format!(
        "<collaboration>\n# 协作方式（预设声明）\n{}\n</collaboration>",
        parts.join("\n\n")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roles() -> Vec<String> {
        ["观", "甲", "乙", "衡"].map(String::from).to_vec()
    }

    fn team(name: &str, members: &[&str], hub: Option<&str>) -> TeamDef {
        TeamDef {
            name: name.into(),
            members: members.iter().map(|m| m.to_string()).collect(),
            hub: hub.map(String::from),
            note: String::new(),
        }
    }

    #[test]
    fn check_rejects_what_task_could_not_honour() {
        let ok = check(
            vec![team("猎", &["观", "甲"], Some("观"))],
            vec![],
            &roles(),
        );
        assert!(ok.is_ok(), "{ok:?}");
        for (teams, want) in [
            (
                vec![team("猎", &["观", "无名"], None)],
                "不是这个预设的子代理",
            ),
            (
                vec![
                    team("a", &["观", "甲"], None),
                    team("b", &["甲", "乙"], None),
                ],
                "一个角色只能在一组",
            ),
            (vec![team("猎", &["观", "甲"], Some("乙"))], "不在组里"),
            (vec![team("猎", &["观"], None)], "至少要两个成员"),
            (vec![team(" ", &["观", "甲"], None)], "组名不能为空"),
        ] {
            let err = check(teams, vec![], &roles()).unwrap_err();
            assert!(err.contains(want), "{err}");
        }
    }

    #[test]
    fn check_keeps_shared_state_inside_the_workspace() {
        let s = |path: Option<&str>, memory: Option<&str>, owner: Option<&str>| SharedState {
            path: path.map(String::from),
            memory: memory.map(String::from),
            owner: owner.map(String::from),
            note: String::new(),
        };
        let (_, shared) = check(
            vec![],
            vec![
                s(Some(".dock/warden/STATE.md"), None, Some("观")),
                s(None, Some("warden-findings.md"), Some("main")),
            ],
            &roles(),
        )
        .unwrap();
        assert_eq!(shared[1].memory.as_deref(), Some("warden-findings"));
        for (item, want) in [
            (s(Some("/etc/passwd"), None, None), "相对路径"),
            (s(Some("../x"), None, None), "相对路径"),
            (s(None, Some("topics/x"), None), "不带目录"),
            (s(Some("a"), Some("b"), None), "之一"),
            (s(None, None, None), "要写路径或记忆笔记"),
            (s(Some("a"), None, Some("谁")), "不是这个预设的子代理"),
        ] {
            let err = check(vec![], vec![item], &roles()).unwrap_err();
            assert!(err.contains(want), "{err}");
        }
    }

    /// 主代理看全貌（自动入组），组员看自己的组、枢纽是谁、共享状态归谁写。
    #[test]
    fn render_speaks_to_whoever_reads_it() {
        let teams = vec![team("守望", &["观", "甲", "乙"], Some("观"))];
        let shared = vec![
            SharedState {
                path: Some(".dock/warden/STATE.md".into()),
                owner: Some("观".into()),
                note: "全局看板".into(),
                ..Default::default()
            },
            SharedState {
                memory: Some("warden-findings".into()),
                owner: Some("观".into()),
                ..Default::default()
            },
        ];
        let main = render(&teams, &shared, None).unwrap();
        assert!(
            main.contains("自动进对应的组") && main.contains("观（枢纽）"),
            "{main}"
        );
        assert!(
            main.contains("`.dock/warden/STATE.md`（观 写，别人只读）：全局看板"),
            "{main}"
        );
        assert!(
            main.contains("[[warden-findings]]") && main.contains("memory_get"),
            "{main}"
        );

        let hunter = render(&teams, &shared, Some("甲")).unwrap();
        assert!(hunter.contains("你在组「守望」，同组：观、乙"), "{hunter}");
        assert!(hunter.contains("枢纽是观"), "{hunter}");
        let hub = render(&teams, &shared, Some("观")).unwrap();
        assert!(hub.contains("你是这组的枢纽"), "{hub}");
        assert!(hub.contains("（你来写，别人只读）"), "{hub}");

        let outsider = render(&teams, &[], Some("衡"));
        assert!(outsider.is_none(), "不在组里、也没有共享状态就不写这一段");
        assert!(render(&[], &[], None).is_none());
    }
}
