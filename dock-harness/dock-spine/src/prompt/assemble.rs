use cordis::{plugin, Context, Inject, Plugin};

use crate::names::{CONTEXT, PROMPT_ASSEMBLE, SYSTEM_PROMPT};
use crate::prompt::context_book::ContextBook;

/// 系统提示的段落槽位。产品里的段都是自带插件 `system-prompt` 给的（基座、人设 20、
/// 协作方式 22，见 `dynamic_runner/builtin/system-prompt/source.rhai`）；同 order 按 id
/// 排，提示词字节稳定，与插件挂载先后无关。
///
/// 这张表里**没有任何一段跟着 cwd 变**：规约、记忆与两份目录都在消息流里（自带插件排的
/// 上下文条目），整份系统提示只由预设决定，`/cd` 不再让前缀作废，主会话与子代理共享的头
/// 也更长。
/// 磁盘插件的 `host.on("system-prompt/assemble")` 段。排在人设之后：这一段是
/// 插件自己加的上下文，晚一步。
pub const ORDER_HOOKS: i32 = 45;

/// Structured payload carried by the `system-prompt/assemble` waterfall.
///
/// Instead of each plugin blindly string-appending, it calls `args.next()` to
/// get the accumulated assembly, then adds its own ordered [`section`] (or, for
/// a `replace_prompt` preset, [`replace_base`]). [`render`] sorts by order and
/// joins with a blank line — so the final prompt does not depend on plugin
/// mount order, only on the section slots above.
///
/// [`section`]: PromptAssembly::section
/// [`replace_base`]: PromptAssembly::replace_base
/// [`render`]: PromptAssembly::render
/// 谁写的头部 / 段：`(是不是 Dock 自带的插件, 插件 id)`。比较时小的赢：别的插件（`false`）
/// 盖得住自带的（`true`），同类按插件 id。和插件挂载 / 重载的先后无关。
pub type PromptWriter = (bool, String);

/// `new` 能不能盖掉 `old` 写的：没人写过、或 `new` 不比它差（同一个写者可以改自己写的）。
fn writer_wins(new: &PromptWriter, old: Option<&PromptWriter>) -> bool {
    old.is_none_or(|o| new <= o)
}

#[derive(Clone, Default)]
pub struct PromptAssembly {
    base: String,
    replace: Option<String>,
    replace_id: Option<String>,
    /// 头部（基座或替换它的那份）最后是谁写的；`None` = 只有种子（`ContextBook`）写过。
    head_by: Option<PromptWriter>,
    sections: Vec<PromptSection>,
    /// [`PromptAssembly::suppress`] 记下的 id 写法，渲染时统一跳过。
    suppressed: Vec<String>,
}

/// One rendered slice of an assembled system prompt (`base` or a named section).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptPart {
    pub id: String,
    pub order: i32,
    pub body: String,
}

#[derive(Clone)]
struct PromptSection {
    order: i32,
    id: String,
    body: String,
    /// 插件写的段带写者；Rust 直接 [`PromptAssembly::section`] 写的是 `None`。
    by: Option<PromptWriter>,
}

impl PromptAssembly {
    pub fn new(base: impl Into<String>) -> Self {
        Self {
            base: base.into(),
            replace: None,
            replace_id: None,
            head_by: None,
            sections: Vec::new(),
            suppressed: Vec::new(),
        }
    }

    /// 压掉 id 对得上的段（全名或 `前缀*`），头部（`base` 或替换它的那一份）也按它的
    /// id 压。和段登记的先后无关：渲染时统一跳过（docs/HARNESS-POLICY.md 第 5 节）。
    pub fn suppress(&mut self, pattern: impl Into<String>) {
        self.suppressed.push(pattern.into());
    }

    fn is_suppressed(&self, id: &str) -> bool {
        self.suppressed
            .iter()
            .any(|p| dock_base::types::id_matches(p, id))
    }

    /// 头部的 id 和正文：替换过就是替换的那份。
    fn head(&self) -> (String, &str) {
        match self.replace.as_ref() {
            Some(body) => (
                self.replace_id.clone().unwrap_or_else(|| "base".into()),
                body.as_str(),
            ),
            None => ("base".into(), self.base.as_str()),
        }
    }

    /// 没被压的段，按渲染顺序（order，同 order 按 id）。
    fn live_sections(&self) -> Vec<&PromptSection> {
        let mut secs: Vec<&PromptSection> = self
            .sections
            .iter()
            .filter(|s| !self.is_suppressed(&s.id))
            .collect();
        secs.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.id.cmp(&b.id)));
        secs
    }

    /// Set the base text the assembly starts from (the `system-prompt.base`
    /// plugin). Overridden by [`replace_base`](Self::replace_base) at render.
    pub fn set_base(&mut self, base: impl Into<String>) {
        self.base = base.into();
    }

    /// Replace the base entirely — e.g. a `replace_prompt` preset whose persona
    /// *is* the whole prompt. Sections still apply on top of the replacement.
    pub fn replace_base(&mut self, body: impl Into<String>) {
        self.replace = Some(body.into());
        if self.replace_id.is_none() {
            self.replace_id = Some("base".into());
        }
    }

    /// Like [`replace_base`](Self::replace_base), tagging the head for occupancy.
    pub fn replace_base_named(&mut self, id: &str, body: impl Into<String>) {
        self.replace_id = Some(id.to_string());
        self.replace = Some(body.into());
    }

    /// 插件设基座：`by` 赢了才写（[`PromptWriter`]），写了就是整个头部（替换也一并作废）。
    pub fn set_base_by(&mut self, by: PromptWriter, base: impl Into<String>) {
        if !writer_wins(&by, self.head_by.as_ref()) {
            return;
        }
        self.base = base.into();
        self.replace = None;
        self.replace_id = None;
        self.head_by = Some(by);
    }

    /// 插件整份替换头部：`by` 赢了才写。`id` 是 inspect / `/context` 里这一段的名字。
    pub fn replace_base_by(&mut self, by: PromptWriter, id: &str, body: impl Into<String>) {
        if !writer_wins(&by, self.head_by.as_ref()) {
            return;
        }
        self.replace = Some(body.into());
        self.replace_id = Some(id.to_string());
        self.head_by = Some(by);
    }

    /// 插件加段：同 id 的段，`by` 赢了才换掉（种子 / Rust 写的同 id 段算谁都盖得住）。
    pub fn section_by(&mut self, by: PromptWriter, order: i32, id: &str, body: impl Into<String>) {
        match self.sections.iter_mut().find(|s| s.id == id) {
            Some(existing) => {
                if writer_wins(&by, existing.by.as_ref()) {
                    existing.order = order;
                    existing.body = body.into();
                    existing.by = Some(by);
                }
            }
            None => self.sections.push(PromptSection {
                order,
                id: id.to_string(),
                body: body.into(),
                by: Some(by),
            }),
        }
    }

    pub fn head_empty(&self) -> bool {
        self.replace.is_none() && self.base.trim().is_empty()
    }

    /// Head (base or replacement) plus each section, in render order.
    pub fn inspect(&self) -> Vec<PromptPart> {
        let mut parts = Vec::new();
        let (head_id, head) = self.head();
        if (self.replace.is_some() || !head.is_empty()) && !self.is_suppressed(&head_id) {
            parts.push(PromptPart {
                id: head_id,
                order: i32::MIN,
                body: head.to_string(),
            });
        }
        // 同 order 按登记先后（和以前一样）；`render` 才按 id 定序。
        let mut secs: Vec<&PromptSection> = self
            .sections
            .iter()
            .filter(|s| !self.is_suppressed(&s.id))
            .collect();
        secs.sort_by_key(|s| s.order);
        for s in secs {
            parts.push(PromptPart {
                id: s.id.clone(),
                order: s.order,
                body: s.body.clone(),
            });
        }
        parts
    }

    /// Whether the base has been replaced. Addon plugins skip their section when
    /// a replace preset owns the prompt.
    pub fn replaced(&self) -> bool {
        self.replace.is_some()
    }

    /// Add a section at `order` (see the `ORDER_*` slots). Idempotent by `id`:
    /// the first write wins, later same-`id` adds are ignored.
    pub fn section(&mut self, order: i32, id: &str, body: impl Into<String>) {
        if self.sections.iter().any(|s| s.id == id) {
            return;
        }
        self.sections.push(PromptSection {
            order,
            id: id.to_string(),
            body: body.into(),
            by: None,
        });
    }

    /// Base (or replacement) followed by each section in order, joined by a
    /// blank line.
    ///
    /// 同 `order` 的段按 `id` 排：多个插件各挂一段时，顺序由 id 决定，不由
    /// 插件挂载先后决定 —— 提示词要字节稳定（前缀缓存）。
    pub fn render(&self) -> String {
        let (head_id, head) = self.head();
        // 头部被压掉、或者没有（自带的 `system-prompt` 插件停用了）：剩下的段照样空一行
        // 连起来，开头不留空行。
        let head = if self.is_suppressed(&head_id) || (self.replace.is_none() && head.is_empty()) {
            None
        } else {
            Some(head)
        };
        let mut out = head.unwrap_or_default().to_string();
        for s in self.live_sections() {
            if head.is_some() || !out.is_empty() {
                out.push_str("\n\n");
            }
            out.push_str(&s.body);
        }
        out
    }
}

/// Abstract `systemPrompt`. Fake assemble returns a fixed string.
/// Grok caches this on `Agent`; DSH assembles per step via the registry.
#[derive(Clone)]
pub struct SystemPrompt {
    ctx: Context,
    text: String,
}

impl SystemPrompt {
    pub fn fake(ctx: Context) -> Self {
        Self {
            ctx,
            text: FAKE_BASE.into(),
        }
    }

    pub fn assemble(&self) -> String {
        self.assemble_on(&self.ctx)
    }

    /// Run the `system-prompt/assemble` waterfall and render. Content comes from
    /// `"context"` (`ContextBook`) and the waterfall — in the product, the bundled
    /// `system-prompt` plugin (docs/HARNESS-POLICY.md); this assembler owns no
    /// product copy. Missing `"context"` falls back to the fake seed used in tests.
    pub fn assemble_on(&self, exec: &Context) -> String {
        self.assemble_parts_on(exec).render()
    }

    /// 跑 waterfall 时把 `exec` 挂成执行页：插件读的视图（`host.view("preset")`…）要是
    /// **这一页**的——预设预览的临时页、子代理、别的分页拼出来的系统提示各不相同。
    pub fn assemble_parts_on(&self, exec: &Context) -> PromptAssembly {
        let seed = exec
            .get::<ContextBook>(CONTEXT)
            .map(|b| b.assemble_on(exec))
            .unwrap_or_else(|| PromptAssembly::new(self.text.clone()));
        crate::tools::registry::with_exec_ctx(exec, || {
            exec.waterfall(PROMPT_ASSEMBLE, seed.clone(), {
                let seed = seed.clone();
                move || seed
            })
        })
    }
}

/// 测试树（[`crate::install_without_llm`] 及基于它的假树）的占位基座：`SystemPrompt::fake`
/// 那句。产品树（[`crate::install_app`]）不挂它——基座是自带插件 `system-prompt` 给的，
/// 那颗被停用时系统提示里就真的没有基座，不会漏出这句占位。
pub fn fake_base() -> Plugin {
    plugin(
        "system-prompt.fake-base",
        Inject::from([CONTEXT]),
        |ctx, _: &()| {
            let book = ctx.require::<ContextBook>(CONTEXT)?;
            crate::prompt::context_book::own_sections(
                ctx,
                vec![book.set_base("base", |_| FAKE_BASE.to_string())?],
            )?;
            Ok(None)
        },
    )
}

const FAKE_BASE: &str = "You are a test agent.";

pub fn system_prompt() -> Plugin {
    plugin("system-prompt", Inject::new(), |ctx, _: &()| {
        Ok(Some(
            ctx.provide(SYSTEM_PROMPT, SystemPrompt::fake(ctx.clone()))?,
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::names::{GOAL, PRE_STEP, SESSIONS};
    use crate::session::log::Sessions;
    use crate::Goal;
    use dock_base::types::{LogEvent, PreStep};

    /// 头部和同 id 的段谁说了算只看写者：别的插件盖得住自带的，同类按 id，和先后无关。
    #[test]
    fn writes_are_ranked_by_writer_not_by_order() {
        let bundled = || (true, "system-prompt".to_string());
        let mine = || (false, "my-base".to_string());
        for bundled_first in [true, false] {
            let mut a = PromptAssembly::new("");
            if bundled_first {
                a.set_base_by(bundled(), "BUNDLED");
                a.set_base_by(mine(), "MINE");
            } else {
                a.set_base_by(mine(), "MINE");
                a.set_base_by(bundled(), "BUNDLED");
            }
            assert_eq!(a.render(), "MINE", "bundled_first={bundled_first}");
        }
        // 同一个写者可以改自己写的：基座之后再整份替换（replace_prompt 预设）。
        let mut a = PromptAssembly::new("");
        a.set_base_by(bundled(), "BASE");
        a.replace_base_by(bundled(), "persona-replace", "PERSONA");
        assert_eq!(a.render(), "PERSONA");
        // 同 id 的段同一条规则。
        let mut a = PromptAssembly::new("B");
        a.section_by(mine(), 20, "persona", "MINE");
        a.section_by(bundled(), 20, "persona", "BUNDLED");
        assert_eq!(a.render(), "B\n\nMINE");
    }

    /// 压掉的段不渲染、不进 inspect；压掉头部时剩下的段照样连起来。
    #[test]
    fn suppress_hides_sections_and_the_head() {
        let mut a = PromptAssembly::new("BASE");
        a.section(20, "persona", "PERSONA");
        a.section(22, "collab", "COLLAB");
        a.section(ORDER_HOOKS, "hook:x", "HOOK");
        a.suppress("collab");
        assert_eq!(a.render(), "BASE\n\nPERSONA\n\nHOOK");
        a.suppress("base");
        assert_eq!(a.render(), "PERSONA\n\nHOOK");
        let ids: Vec<String> = a.inspect().into_iter().map(|p| p.id).collect();
        assert_eq!(ids, ["persona", "hook:x"]);
        a.suppress("hook:*");
        assert_eq!(a.render(), "PERSONA");
    }

    #[tokio::test]
    async fn assemble_omits_goal_offer_when_idle() {
        let ctx = cordis::Context::new();
        crate::install_without_llm(&ctx).await.unwrap();
        ctx.plugin(crate::tool_goal(), ())
            .unwrap()
            .wait()
            .await
            .unwrap();
        let system = SystemPrompt::fake(ctx.clone());
        let assembled = system.assemble();
        assert!(!assembled.contains("update_goal(objective"), "{assembled}");
        assert!(!assembled.contains("已设定目标"), "{assembled}");
    }

    #[tokio::test]
    async fn assemble_omits_goal_when_active() {
        let ctx = cordis::Context::new();
        crate::install_without_llm(&ctx).await.unwrap();
        ctx.plugin(crate::tool_goal(), ())
            .unwrap()
            .wait()
            .await
            .unwrap();
        ctx.get::<Goal>(GOAL).unwrap().start("理解 TUI").unwrap();
        let system = SystemPrompt::fake(ctx.clone());
        let assembled = system.assemble();
        assert!(!assembled.contains("已设定目标：理解 TUI"), "{assembled}");
        assert!(!assembled.contains("update_goal(objective"), "{assembled}");
    }

    #[tokio::test]
    async fn pre_step_injects_goal_instruction() {
        let ctx = cordis::Context::new();
        crate::install_without_llm(&ctx).await.unwrap();
        ctx.plugin(crate::tool_goal(), ())
            .unwrap()
            .wait()
            .await
            .unwrap();
        ctx.get::<Goal>(GOAL).unwrap().start("理解 TUI").unwrap();
        ctx.waterfall(
            PRE_STEP,
            PreStep::new("理解 TUI", true, crate::session::log::ROOT_IDENTITY),
            || PreStep::new("理解 TUI", true, crate::session::log::ROOT_IDENTITY),
        );
        let events = ctx.get::<Sessions>(SESSIONS).unwrap().events();
        assert!(
            events.iter().any(
                |e| matches!(e, LogEvent::SystemReminder(t) if t.contains("已设定目标：理解 TUI"))
            ),
            "{events:?}"
        );
    }
}
