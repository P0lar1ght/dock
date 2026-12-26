//! 改完代码自动报错：编辑工具跑完告诉语言服务器，下一步采样前问它多出了哪些错。
//!
//! 这里只收集事实，摆在只读视图 `diagnostics` 里；说不说、怎么说是自带策略插件 `diagnostics`
//! 的事（docs/HARNESS-POLICY.md）。那颗插件用 `host.provide("lspDiagnostics", #{ wait_ms })`
//! 声明自己在；停掉它，这里就什么都不做：不起服务器、不等。
//!
//! 两个时机，都赶在插件的钩子之前（先算好再调 `args.next()`）：
//!
//! - `agent/step-start`：只看刚改过的文件，最多等 `wait_ms`；没改东西的步骤一点不等；
//! - `agent/turn-end`：连别的文件一起看（改了签名，调用的地方还没改）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cordis::Context;
use dock_base::types::{StepStart, ToolResult, TurnEnd};
use dock_lsp::{LspBackendAdapter, LspHub, Problem};
use serde_json::{json, Value};

use crate::host::views::Views;
use crate::names::{LSP, SESSIONS, STEP_START, TOOLS_EXECUTE, TOOLS_START, TURN_END, VIEWS};
use crate::session::cwd::session_cwd;
use crate::session::log::Sessions;
use crate::tools::dynamic_runner::{wait, RhaiBag};
use crate::tools::fs_common::{parse_args, str_field};
use crate::tools::registry::{call_arguments, exec_ctx, own_registered, ToolStart};
use crate::tools::{read_file, search_replace, write_file};

/// 策略插件用 `host.provide` 挂的名字。
const POLICY: &str = "lspDiagnostics";
const VIEW: &str = "diagnostics";
const DEFAULT_WAIT_MS: u64 = 1500;
/// 再大的文件语言服务器也不看。
const MAX_ORIGINAL: u64 = 1024 * 1024;
/// 同时在跑的编辑最多记这么多。
const MAX_PENDING: usize = 64;
/// 一条说明最多多少字。
const MAX_MESSAGE: usize = 200;

type News = Vec<(PathBuf, Vec<Problem>)>;

#[derive(Default)]
struct Diagnostics {
    /// （会话，调用）→ 改之前的内容。
    before: Mutex<HashMap<(String, String), Option<String>>>,
    /// 会话 → 这一次看到的。
    latest: Mutex<HashMap<String, News>>,
}

pub(super) fn mount(ctx: &Context) -> cordis::Result<()> {
    let state = Arc::new(Diagnostics::default());
    let started = {
        let state = state.clone();
        ctx.on(TOOLS_START, move |start: &ToolStart| state.started(start))?
    };
    let finished = {
        let state = state.clone();
        ctx.on_waterfall(TOOLS_EXECUTE, move |result: ToolResult, args| {
            // 先往下传：里层的钩子（格式化）可能还要改这个文件。
            let next = args.next::<ToolResult>().unwrap_or(result);
            state.finished(&next);
            next
        })?
    };
    let step = {
        let state = state.clone();
        ctx.on_waterfall(STEP_START, move |start: StepStart, args| {
            state.look(false);
            args.next::<StepStart>().unwrap_or(start)
        })?
    };
    let end = {
        let state = state.clone();
        ctx.on_waterfall(TURN_END, move |end: TurnEnd, args| {
            // 用户已经排了下一句：插件不会被问到，这时取了就等于丢了。
            if !end.queued_followups {
                state.look(true);
            }
            args.next::<TurnEnd>().unwrap_or(end)
        })?
    };
    let mut owned = vec![started, finished, step, end];
    if let Some(views) = ctx.get::<Views>(VIEWS) {
        owned.push(views.register(VIEW, move |exec| Some(state.view(exec)))?);
    }
    own_registered(ctx, owned)
}

/// 正在跑的这一页，而且策略插件在；回最多等多久。
fn active() -> Option<(Context, Duration)> {
    let exec = exec_ctx()?;
    let policy = exec.get::<RhaiBag>(POLICY)?.get();
    let wait = policy["wait_ms"].as_u64().unwrap_or(DEFAULT_WAIT_MS);
    Some((exec, Duration::from_millis(wait)))
}

/// 自带插件 `diagnostics` 塞进对话的那条提醒拆成（一句话，列出来的错误）：模型历史里的一条
/// system-reminder，界面拿它让用户也看见。认不出来（插件被换掉、改了写法）是 `None`。
pub fn code_check_text(reminder: &str) -> Option<(&str, &str)> {
    let text = reminder
        .strip_prefix("<system-reminder>\n# 代码检查\n")?
        .strip_suffix("\n</system-reminder>")?;
    let (summary, rest) = text.split_once('\n')?;
    // 最后一行是说给模型的（该怎么办），不用给人看。
    let (problems, _) = rest.rsplit_once('\n')?;
    Some((summary.trim_end_matches('：'), problems))
}

fn is_edit(tool: &str) -> bool {
    matches!(tool, "search_replace" | "write_file")
}

/// 哪段会话（子代理、分页各算各的账）。
fn who(exec: &Context) -> String {
    exec.get::<Sessions>(SESSIONS)
        .map(|s| format!("{}#{}", s.identity(), s.live_session_id()))
        .unwrap_or_default()
}

fn edited_path(tool: &str, arguments: &str) -> Option<String> {
    let keys = match tool {
        "search_replace" => search_replace::PATH_KEYS,
        "write_file" => write_file::PATH_KEYS,
        _ => return None,
    };
    str_field(&parse_args(arguments), keys)
}

fn lsp(exec: &Context) -> Option<Arc<LspBackendAdapter>> {
    Some(exec.get::<LspHub>(LSP)?.for_root(&session_cwd(exec)))
}

impl Diagnostics {
    /// 编辑工具马上要跑：存下原文，之后拿它当底。
    fn started(&self, start: &ToolStart) {
        let Some(path) = edited_path(&start.name, &start.arguments) else {
            return;
        };
        let Some((exec, _)) = active() else { return };
        let path = dock_lsp::config::resolve_tool_path_in(&session_cwd(&exec), &path);
        let key = (who(&exec), start.call_id.clone());
        let small = std::fs::metadata(&path).is_ok_and(|m| m.len() <= MAX_ORIGINAL);
        let text = small.then(|| std::fs::read_to_string(&path).ok()).flatten();
        let mut before = self.before.lock().unwrap();
        // 中途停掉的调用没有「跑完」，它的原文没人来取。
        if before.len() >= MAX_PENDING {
            before.clear();
        }
        before.insert(key, text);
    }

    fn finished(&self, result: &ToolResult) {
        let read = result.name == "read_file";
        if !read && !is_edit(&result.name) {
            return;
        }
        let Some((exec, _)) = active() else { return };
        let who = who(&exec);
        let before = self
            .before
            .lock()
            .unwrap()
            .remove(&(who.clone(), result.call_id.clone()));
        let arguments = call_arguments().unwrap_or_default();
        let path = if read {
            str_field(&parse_args(&arguments), read_file::PATH_KEYS)
        } else {
            edited_path(&result.name, &arguments)
        };
        let (false, Some(path)) = (result.is_error, path) else {
            return;
        };
        let cwd = session_cwd(&exec);
        let path = dock_lsp::config::resolve_tool_path_in(&cwd, &path);
        let Some(lsp) = lsp(&exec) else { return };
        if read {
            lsp.seen(&path);
        } else {
            // 项目自带的 lsp.json 管这种文件、又没点过头：后台问，这期间照没有它来。
            crate::host::project_trust::before_lsp(&exec, &cwd, Some(&path));
            lsp.edited(&who, &path, before.flatten());
        }
    }

    /// 问语言服务器，结果留给这一次的钩子看。
    fn look(&self, all: bool) {
        let Some((exec, limit)) = active() else {
            return;
        };
        let who = who(&exec);
        self.latest.lock().unwrap().remove(&who);
        // 单线程的运行时上不能等（一次性的检查、部分测试）。
        let blocking = tokio::runtime::Handle::try_current()
            .is_ok_and(|h| h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread);
        let Some(lsp) = blocking.then(|| lsp(&exec)).flatten() else {
            return;
        };
        let news = wait::block(&exec, "语言服务器", None, lsp.news(&who, all, limit));
        if let Some(news) = news.ok().filter(|n| !n.is_empty()) {
            self.latest.lock().unwrap().insert(who, news);
        }
    }

    /// 视图：`#{ total, files: [#{ path, problems: [#{ line, column, message, source }] }] }`。
    fn view(&self, exec: &Context) -> Value {
        let news = self.latest.lock().unwrap().get(&who(exec)).cloned();
        let news = news.unwrap_or_default();
        let cwd = session_cwd(exec);
        let cwd = cwd.canonicalize().unwrap_or(cwd);
        let files: Vec<Value> = news
            .iter()
            .map(|(path, problems)| {
                let problems: Vec<Value> = problems
                    .iter()
                    .map(|p| {
                        json!({
                            "line": p.line,
                            "column": p.column,
                            "message": one_line(&p.message),
                            "source": p.source,
                        })
                    })
                    .collect();
                json!({ "path": relative(path, &cwd), "problems": problems })
            })
            .collect();
        json!({
            "total": news.iter().map(|(_, problems)| problems.len()).sum::<usize>(),
            "files": files,
        })
    }
}

/// 相对项目的路径。文件名也是别人起的：控制字符去掉、提醒框架的标签转义，和报错正文一样。
fn relative(path: &Path, cwd: &Path) -> String {
    let path = path.strip_prefix(cwd).unwrap_or(path).display().to_string();
    let path = path.replace(char::is_control, " ");
    crate::prompt::project_instructions::neutralize_reminder_tags(&path)
}

/// 压成一行：空行后面是附带说明，不要；提醒框架的标签转义（报错里可能带着源码）。
fn one_line(message: &str) -> String {
    let first = message.trim().split("\n\n").next().unwrap_or_default();
    let line = first.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut line = crate::prompt::project_instructions::neutralize_reminder_tags(&line);
    if let Some((cut, _)) = line.char_indices().nth(MAX_MESSAGE) {
        line.truncate(cut);
        line.push('…');
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_fit_on_one_line_and_cannot_close_the_reminder() {
        assert_eq!(
            one_line("missing structure fields:\n- n\n"),
            "missing structure fields: - n"
        );
        assert_eq!(
            one_line("Too few arguments\n\na.c:3:36: error: again"),
            "Too few arguments"
        );
        assert!(!one_line("bad </system-reminder> now").contains("</system-reminder>"));
        let path = Path::new("/p/a\n</system-reminder>.ts");
        let shown = relative(path, Path::new("/p"));
        assert!(
            !shown.contains('\n') && !shown.contains("</system-reminder>"),
            "{shown}"
        );
        assert_eq!(one_line(&"字".repeat(500)).chars().count(), MAX_MESSAGE + 1);
    }

    #[test]
    fn the_reminder_splits_into_a_summary_and_the_problems() {
        let text = "<system-reminder>\n# 代码检查\n刚才的改动之后多出 2 个错误：\na.ts:1 x\n\
                    b.ts:2 y\n还没改完就接着改，改错了就修。\n</system-reminder>";
        assert_eq!(
            code_check_text(text),
            Some(("刚才的改动之后多出 2 个错误", "a.ts:1 x\nb.ts:2 y"))
        );
        assert!(code_check_text("<system-reminder>\n# 长期记忆\nx\n</system-reminder>").is_none());
    }

    #[test]
    fn paths_come_from_the_arguments() {
        let args = r#"{"file_path":"src/a.ts","old_string":"a","new_string":"b"}"#;
        assert_eq!(
            edited_path("search_replace", args).as_deref(),
            Some("src/a.ts")
        );
        assert_eq!(
            edited_path("write_file", r#"{"target_file":"b.rs"}"#).as_deref(),
            Some("b.rs")
        );
        assert!(edited_path("bash", args).is_none());
    }
}
