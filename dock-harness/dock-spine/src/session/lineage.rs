//! 会话血缘（docs/SUBAGENT-FORK.md 第 4 节）：照 git 的思路，三种关系分开记。
//!
//! - **来源**（[`Lineage`]）：出生时写一次，永不修改。所有分出来的会话都有——子代理、`thread/fork`
//!   分出的独立会话；用户新开的对话是一棵树的根，没有来源。
//! - **主从**（`owner`）：子代理归派它的会话管（结果交回、跟着停）；独立会话没有 owner，
//!   但来源照记。
//! - **回流**（[`Merge`]）：结果交回、结论带回主线时记一笔，像 merge commit。
//!
//! 字段名都是单个单词，`meta.json`（snake_case）、`subagent.json` 和 dock.1（camelCase）里写出来一样。
//! 老会话没有这些字段：按「根会话、来源未知」处理，不迁移。

use serde::{Deserialize, Serialize};

/// 出生时带了什么上下文。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Seed {
    /// 父会话到分叉点为止的完整历史。
    Fork,
    /// 空白起步，只有任务。
    #[default]
    Empty,
}

/// 谁发起的。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    /// 模型调 `task`。
    #[default]
    Model,
    /// 用户在界面上分（`thread/fork`）。
    User,
    /// 工作流脚本派的。
    Workflow,
    /// 插件经多会话原语起的（`Orchestrator::start`，`task` 记插件 id）。
    Plugin,
}

/// 分叉点：父会话的第几条显示事件之后（`events`），以及那是第几条用户消息（`turn`，从 0 数；
/// 分叉时父会话还没有用户消息，或不是按用户消息切的，就没有）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForkPoint {
    pub events: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<usize>,
}

/// 来源：从哪个会话的哪一刻、以什么方式分出来的。写一次，永不修改。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lineage {
    /// 父会话的 id（落盘的会话 id）。
    pub parent: String,
    /// 整棵树的根会话 id：父会话是根就等于 `parent`。
    pub root: String,
    pub at: ForkPoint,
    /// 出生时带了什么上下文。
    pub context: Seed,
    /// `"self"`（沿用父会话自己的身份），或预设角色名。
    pub agent: String,
    pub by: Origin,
    /// 模型 / 工作流派的：那次 `task` 的工具调用 id，或工作流的 run id。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    /// 出生时刻（unix 毫秒）。
    pub time: u64,
    /// 升格（docs/SUBAGENT-FORK.md 第 3 节）：这个会话是从哪个子代理（agent id）接着来的。
    /// 来源的其余字段是那个子代理出生时的，原样保留。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// 升格的时刻（unix 毫秒）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub promoted: Option<u64>,
    /// 分出来时给它隔离了工作树（docs/SUBAGENT-FORK.md 7.4）：那棵树的基线提交（父会话当时的
    /// HEAD + 没提交的改动）。会话删掉时按它判断改动合回去了没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
}

impl Lineage {
    /// 父会话是 `parent`（它自己的来源是 `parent_lineage`）时，这棵树的根。
    pub fn root_of(parent: &str, parent_lineage: Option<&Lineage>) -> String {
        parent_lineage
            .map(|l| l.root.clone())
            .filter(|r| !r.is_empty())
            .unwrap_or_else(|| parent.to_string())
    }
}

/// 回流是什么。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MergeKind {
    /// 子代理的结果交回父会话。
    #[default]
    Result,
    /// 结论写成笔记带回主线。
    Note,
}

/// 一次回流：并进了哪个会话、并在它第几条显示事件处、什么时候、是什么。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Merge {
    pub session: String,
    pub events: usize,
    pub time: u64,
    pub kind: MergeKind,
}

/// 现在（unix 毫秒）。
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 落盘的样子：单词字段、小写枚举、没有的可选项不写；读回来一样。
    #[test]
    fn lineage_round_trips_in_a_stable_shape() {
        let l = Lineage {
            parent: "p1".into(),
            root: "r0".into(),
            at: ForkPoint {
                events: 12,
                turn: Some(3),
            },
            context: Seed::Fork,
            agent: "self".into(),
            by: Origin::User,
            task: None,
            time: 1_700_000_000_000,
            from: None,
            promoted: None,
            base: None,
        };
        let json = serde_json::to_value(&l).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "parent": "p1",
                "root": "r0",
                "at": { "events": 12, "turn": 3 },
                "context": "fork",
                "agent": "self",
                "by": "user",
                "time": 1_700_000_000_000u64,
            })
        );
        assert_eq!(serde_json::from_value::<Lineage>(json).unwrap(), l);
    }

    #[test]
    fn the_root_is_inherited_or_the_parent_itself() {
        assert_eq!(Lineage::root_of("p", None), "p");
        let parent = Lineage {
            root: "r".into(),
            ..Lineage::default()
        };
        assert_eq!(Lineage::root_of("p", Some(&parent)), "r");
    }
}
