//! 智能授权：权限的第三档（询问 / **智能授权** / 始终允许）。
//!
//! 引擎（规则、判断模型的请求与解读、按页记住的结论）在 `dock-guardrail` 的
//! `approval`；这里是 Dock 的接法：
//! 1. 规则：只读命令、项目里的编辑直接放行；硬清单上的一定问人。
//! 2. 判断模型（[`LlmJudge`]，走 `"llm"`；`[approval] model`，没配用这一页的模型）：
//!    规则拿不准的交给它，它说安全才放行，理由挂在那次工具调用上
//!    （[`dock_base::types::approval_notice`]）；它说有风险、或者没判成，就问人。
//! 3. 人。「始终允许 / 始终拒绝」过的照旧算数。
//!
//! 判断模型是一颗插件（[`approval_judge`]，named `"approvalJudge"`）：没挂它时第二层
//! 一律交给人。权限门在 `tools::registry` 里 live-lookup 它。

pub mod judge;

use std::sync::Arc;

use cordis::{plugin, Context, Inject, Plugin};

pub use dock_guardrail::approval::{classify, Judge, JudgeRequest, Judged, Rule};
pub use judge::{ConfiguredJudge, LlmJudge, SystemOneJudge};

use crate::names::APPROVAL_JUDGE;

/// Named `"approvalJudge"`：判断模型 + 按页记住的结论。执行上下文是发起调用的 ctx。
pub type ApprovalJudge = dock_guardrail::approval::ApprovalJudge<Context>;

/// 挂判断模型。没挂时智能授权的第二层一律交给人。
pub fn approval_judge() -> Plugin {
    plugin("approval-judge", Inject::new(), |ctx, _: &()| {
        Ok(Some(ctx.provide(
            APPROVAL_JUDGE,
            ApprovalJudge::with(Arc::new(ConfiguredJudge)),
        )?))
    })
}

/// 智能授权档下这次调用怎么办。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Smart {
    /// 放行。`note` 是判断模型给的理由（规则放行的没有），要挂到工具卡上。
    Allow { note: Option<String> },
    /// 问人；这句写进审批框，说明为什么要问。
    Ask(String),
}

/// 按三层走一遍（「始终允许 / 拒绝」由调用方先查）。`exec` 是发起调用的 ctx（子代理是
/// 它自己的），`key` 是权限键。
pub async fn smart_verdict(exec: &Context, tool: &str, key: &str, arguments: &str) -> Smart {
    let cwd = crate::session::cwd::session_cwd(exec);
    match classify(tool, key, arguments, &cwd) {
        Rule::Allow(_) => Smart::Allow { note: None },
        Rule::Hard(why) => Smart::Ask(format!("高风险（{why}）")),
        Rule::Unsure => {
            let Some(judge) = exec.get::<ApprovalJudge>(APPROVAL_JUDGE) else {
                return Smart::Ask("没有判断模型".into());
            };
            // 「用户要做什么」取这一页（不是子代理自己）最近一条用户消息：子代理收到的
            // 任务是模型写的，可能掺了它读到的不可信内容。
            let page = crate::session::page::page_sessions(exec);
            // 最近三条：最后一条是这次的要求，前两条只在它很短（「继续」）时给判断模型看。
            let mut recent = page
                .as_ref()
                .map(|s| s.recent_user_texts(3))
                .unwrap_or_default();
            let request = recent.pop().unwrap_or_default();
            let goal = exec
                .get::<crate::tools::goal::Goal>(crate::names::GOAL)
                .filter(|g| g.present())
                .map(|g| g.title())
                .filter(|t| !t.trim().is_empty());
            let identity = page
                .as_ref()
                .map(|s| s.identity().to_string())
                .unwrap_or_default();
            let verdict = judge
                .judge(
                    exec,
                    &identity,
                    JudgeRequest {
                        tool: tool.to_string(),
                        action: arguments.to_string(),
                        cwd,
                        request,
                        earlier: recent,
                        goal,
                    },
                )
                .await;
            match verdict {
                Judged::Allow(reason) => Smart::Allow { note: Some(reason) },
                Judged::Ask(reason) | Judged::Failed(reason) => Smart::Ask(reason),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::names::{GOAL, SESSIONS};
    use crate::session::log::Sessions;
    use dock_base::types::{LogEvent, UserMessage};

    /// 回归：用户只说「提交吧」时，判断模型以前只看得到这三个字，常把「意图不明确」当成
    /// 「高风险」。现在补上之前两句用户的话和当前目标；话够长时不补。
    #[tokio::test]
    async fn a_brief_request_reaches_the_judge_with_earlier_messages_and_the_goal() {
        let ctx = Context::new();
        let _sessions = ctx.provide(SESSIONS, Sessions::new(ctx.clone())).unwrap();
        let _goal = ctx.plugin(crate::tools::goal::goal_service(), ()).unwrap();
        let seen = Arc::new(std::sync::Mutex::new(Vec::<JudgeRequest>::new()));
        let _judge = ctx
            .provide(APPROVAL_JUDGE, {
                let seen = seen.clone();
                ApprovalJudge::scripted(move |req| {
                    seen.lock().unwrap().push(req.clone());
                    Judged::Allow("ok".into())
                })
            })
            .unwrap();
        let sessions = ctx.get::<Sessions>(SESSIONS).unwrap();
        for text in ["先看看登录页", "把登录页的 bug 修了", "提交吧"] {
            sessions.append(LogEvent::User(UserMessage::new(text)));
        }
        let goal = loop {
            if let Some(goal) = ctx.get::<crate::tools::goal::Goal>(GOAL) {
                break goal;
            }
            tokio::task::yield_now().await;
        };
        goal.start("修好登录页").unwrap();

        let args = r#"{"command":"git commit -am fix"}"#;
        let verdict = smart_verdict(&ctx, "bash", "bash", args).await;
        assert_eq!(
            verdict,
            Smart::Allow {
                note: Some("ok".into())
            }
        );
        let req = seen.lock().unwrap().pop().expect("交给了判断模型");
        assert_eq!(req.request, "提交吧");
        assert_eq!(req.earlier, vec!["先看看登录页", "把登录页的 bug 修了"]);
        assert_eq!(req.goal.as_deref(), Some("修好登录页"));
    }
}
