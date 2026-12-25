//! `dock check …`：不开会话，用 Dock 自己的规则检查插件、工作流、预设。
//!
//! 给写这些东西的 agent 用（`dock-harness` 技能的脚本经 `$DOCK_BIN check …` 调它），也给人
//! 在终端里用。检查跑在一棵离线树上（[`dock_spine::install_offline`]）：真实的工具表与
//! 插件宿主，不连 MCP、不装磁盘插件、不起定时任务。通过回 0，有错回 1，用法错回 2。

use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

use cordis::Context;
use serde_json::Value;

use dock_spine::{ToolCall, Tools, TOOLS};

pub const CHECK_USAGE: &str = "用法：
  dock check plugin <插件目录> [--call <工具名> [<JSON 参数>]] [--pre-execute <工具名> <JSON 参数>]...
  dock check workflow <脚本.rhai> [--args <JSON>] [--budget <N>]
  dock check preset <预设目录>";

/// `--call` 等一颗工具最多这么久（插件工具可能发 HTTP、等确认）。
const CALL_TIMEOUT: Duration = Duration::from_secs(30);

/// 拿来试拦截钩子的几种调用：命令、读、写、改、一颗参数形状完全不同的 MCP 工具。只过钩子，不执行。
const GUARD_SAMPLES: &[(&str, &str)] = &[
    ("bash", r#"{"command":"git push origin main"}"#),
    ("read_file", r#"{"target_file":"README.md"}"#),
    (
        "write_file",
        r#"{"target_file":"notes.txt","content":"hello"}"#,
    ),
    (
        "search_replace",
        r#"{"file_path":"notes.txt","old_string":"hello","new_string":"hi"}"#,
    ),
    ("mcp_demo__search", r#"{"query":"dock"}"#),
];

#[derive(Debug, PartialEq)]
pub enum CheckCmd {
    Plugin {
        dir: PathBuf,
        call: Option<(String, String)>,
        /// 各跑一次 `tools/pre-execute`（不执行工具），看钩子的裁决。
        pre_execute: Vec<(String, String)>,
    },
    Workflow {
        file: PathBuf,
        args: Option<Value>,
        budget: Option<u64>,
    },
    Preset {
        dir: PathBuf,
    },
}

/// 解析 `dock check` 后面的参数。
pub fn parse_check_args(args: &[String]) -> Result<CheckCmd, String> {
    let mut it = args.iter();
    let kind = it.next().map(String::as_str);
    match kind {
        Some("plugin") => {
            let Some(dir) = it.next() else {
                return Err(format!("缺少要检查的路径\n{CHECK_USAGE}"));
            };
            let mut call = None;
            let mut pre_execute = Vec::new();
            while let Some(arg) = it.next() {
                match arg.as_str() {
                    "--call" => {
                        let tool = it.next().ok_or("--call 后面要跟工具名")?.clone();
                        let input = it.next().cloned().unwrap_or_else(|| "{}".into());
                        call = Some((tool, input));
                    }
                    "--pre-execute" => {
                        let tool = it.next().ok_or("--pre-execute 后面要跟工具名")?.clone();
                        let input = it.next().ok_or("--pre-execute 后面要跟 JSON 参数")?.clone();
                        pre_execute.push((tool, input));
                    }
                    other => return Err(format!("dock check plugin 不认识参数 {other}")),
                }
            }
            Ok(CheckCmd::Plugin {
                dir: PathBuf::from(dir),
                call,
                pre_execute,
            })
        }
        Some("workflow") => {
            let Some(file) = it.next() else {
                return Err(format!("缺少要检查的路径\n{CHECK_USAGE}"));
            };
            let mut args_json = None;
            let mut budget = None;
            while let Some(arg) = it.next() {
                match arg.as_str() {
                    "--args" => {
                        let raw = it.next().ok_or("--args 后面要跟 JSON")?;
                        args_json = Some(
                            serde_json::from_str(raw)
                                .map_err(|e| format!("--args 不是合法 JSON：{e}"))?,
                        );
                    }
                    "--budget" => {
                        let raw = it.next().ok_or("--budget 后面要跟数字")?;
                        budget = Some(
                            raw.parse::<u64>()
                                .ok()
                                .filter(|n| (1..=1024).contains(n))
                                .ok_or("--budget 是 1–1024 的整数")?,
                        );
                    }
                    other => return Err(format!("dock check workflow 不认识参数 {other}")),
                }
            }
            Ok(CheckCmd::Workflow {
                file: PathBuf::from(file),
                args: args_json,
                budget,
            })
        }
        Some("preset") => {
            let Some(dir) = it.next() else {
                return Err(format!("缺少要检查的路径\n{CHECK_USAGE}"));
            };
            if let Some(extra) = it.next() {
                return Err(format!("dock check preset 不认识参数 {extra}"));
            }
            Ok(CheckCmd::Preset {
                dir: PathBuf::from(dir),
            })
        }
        Some(other) => Err(format!("dock check 不认识 {other}\n{CHECK_USAGE}")),
        None => Err(CHECK_USAGE.into()),
    }
}

/// 跑一次检查，结果写进 `out`，回退出码（0 通过 / 1 有问题）。
pub async fn run_check(cmd: CheckCmd, out: &mut impl Write) -> i32 {
    match cmd {
        CheckCmd::Workflow { file, args, budget } => check_workflow(&file, args, budget, out).await,
        CheckCmd::Preset { dir } => check_preset(&dir, out).await,
        CheckCmd::Plugin {
            dir,
            call,
            pre_execute,
        } => check_plugin(&dir, call, pre_execute, out).await,
    }
}

async fn offline_root() -> Result<Context, String> {
    let root = Context::new();
    dock_spine::install_offline(&root)
        .await
        .map_err(|e| format!("起离线检查环境失败：{e}"))?;
    Ok(root)
}

async fn check_workflow(
    file: &std::path::Path,
    args: Option<Value>,
    budget: Option<u64>,
    out: &mut impl Write,
) -> i32 {
    let script = match std::fs::read_to_string(file) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(out, "✗ 读不了 {}：{e}", file.display());
            return 1;
        }
    };
    let stub_args = args.is_none();
    let hints = dock_gateway::handlers::workflow::display_hints(&script);
    let checked = tokio::task::spawn_blocking(move || {
        dock_spine::check_workflow_script(&script, args, budget)
    })
    .await
    .unwrap_or_else(|e| Err(format!("检查线程异常：{e}")));
    match checked {
        Ok(r) => {
            let _ = writeln!(out, "✓ 工作流 {} 冒烟通过（{} 个阶段）", r.name, r.phases);
            let _ = writeln!(out, "  走到的那条路径：{}", r.summary);
            let stem = file
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            if !stem.is_empty() && stem != r.name {
                let _ = writeln!(
                    out,
                    "  注意：文件名 {stem} 和 meta.name {} 不一致，用户会按哪个名字找它容易混；改成一样",
                    r.name
                );
            }
            if stub_args {
                let _ = writeln!(
                    out,
                    "  没给 --args：引擎塞的是占位参数（每个字段都有值），「缺参数」那条分支走不到；要测它用 --args 'null' 或 '{{}}'。"
                );
            }
            if hints.is_empty() {
                let _ = writeln!(out, "  展示说明齐全：流程图和运行卡都有话可显示。");
            } else {
                let _ = writeln!(
                    out,
                    "  展示说明缺 {} 处（不影响运行；补上流程图和运行卡才读得懂，写法见 dock-harness 技能 references/workflows.md「让人看得懂」）：",
                    hints.len()
                );
                for hint in &hints {
                    let _ = writeln!(out, "    - {hint}");
                }
            }
            let _ = writeln!(
                out,
                "  这只证明元数据、编译和这一条 canned-host 路径没问题：没枚举分支、没碰真实工具。换几组有代表性的 --args 再跑，真跑之前先问用户。"
            );
            0
        }
        Err(e) => {
            let _ = writeln!(out, "✗ 工作流没通过：{e}");
            let _ = writeln!(
                out,
                "  按报错改脚本再跑这条命令。Rhai 的坑（`#{{}}` map、保留字、trim 原地改）见 dock-harness 技能 references/workflows.md「方言」。"
            );
            1
        }
    }
}

async fn check_preset(dir: &std::path::Path, out: &mut impl Write) -> i32 {
    let tools = match offline_root().await {
        Ok(root) => root
            .get::<Tools>(TOOLS)
            .map(|t| t.specs().into_iter().map(|s| s.name).collect::<Vec<_>>())
            .unwrap_or_default(),
        Err(e) => {
            let _ = writeln!(out, "注意：{e}；不查工具名");
            Vec::new()
        }
    };
    let lint = dock_spine::lint_preset_dir(dir, &tools);
    let title = if lint.name.is_empty() {
        lint.id.clone()
    } else {
        format!("{}（{}）", lint.id, lint.name)
    };
    let roles = if lint.roles.is_empty() {
        "没有子代理".to_string()
    } else {
        format!("子代理：{}", lint.roles.join("、"))
    };
    if lint.errors.is_empty() {
        let _ = writeln!(out, "✓ 预设 {title} 能加载，{roles}");
    } else {
        let _ = writeln!(
            out,
            "✗ 预设 {title} 有 {} 处错误，{roles}",
            lint.errors.len()
        );
        for e in &lint.errors {
            let _ = writeln!(out, "  错误：{e}");
        }
    }
    for w in &lint.warnings {
        let _ = writeln!(out, "  提醒：{w}");
    }
    i32::from(!lint.errors.is_empty())
}

async fn check_plugin(
    dir: &std::path::Path,
    call: Option<(String, String)>,
    pre_execute: Vec<(String, String)>,
    out: &mut impl Write,
) -> i32 {
    let root = match offline_root().await {
        Ok(root) => root,
        Err(e) => {
            let _ = writeln!(out, "✗ {e}");
            return 1;
        }
    };
    let checked = match dock_spine::check_plugin_dir(&root, dir).await {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(out, "✗ {e}");
            return 1;
        }
    };
    // 回执里的「下一步」是写给会话里的模型的（use_tool / reload）；这里换成离线检查的说法。
    let report: Vec<&str> = checked
        .report
        .lines()
        .filter(|l| !l.starts_with("下一步："))
        .collect();
    let _ = writeln!(
        out,
        "{} {}",
        if checked.ok { "✓" } else { "✗" },
        report.join("\n")
    );
    let _ = writeln!(
        out,
        "（离线检查：装在一棵一次性的树上，用户的会话里还没装。工具用 --call 试调，钩子用 --pre-execute 看裁决；都过了再装进会话。）"
    );
    if !checked.ok {
        let _ = writeln!(out, "下一步：按报错的行号改 source.rhai，再跑这条检查。");
        return 1;
    }
    // 拦截钩子出错时会改东西的调用都会变成问用户，插件等于没在拦。没给样例也先拿几种
    // 常见调用试一遍，拼错函数名、把 `c.args.command` 当成每颗工具都有的，在这里就露出来。
    let mut broken = false;
    if checked.hooks.iter().any(|h| h == "tools/pre-execute") {
        for (tool, input) in GUARD_SAMPLES {
            if let dock_spine::PreExecuteVerdict::Broken(e) =
                dock_spine::simulate_pre_execute(&root, tool, input)
            {
                broken = true;
                let _ = writeln!(out, "✗ 自动试跑 {tool} {input} → 钩子出错：{e}");
            }
        }
        if !broken {
            let _ = writeln!(
                out,
                "✓ 拦截钩子自动试跑 {} 种调用，都没出错（拦得对不对用 --pre-execute 给样例看）",
                GUARD_SAMPLES.len()
            );
        }
    }
    for (tool, input) in &pre_execute {
        let line = match dock_spine::simulate_pre_execute(&root, tool, input) {
            dock_spine::PreExecuteVerdict::Allowed => "放行（之后照常过权限门）".to_string(),
            dock_spine::PreExecuteVerdict::Ask(r) => format!("要用户点头：{r}"),
            dock_spine::PreExecuteVerdict::Denied(r) => format!("拒绝：{r}"),
            dock_spine::PreExecuteVerdict::Rewritten { name, arguments } => {
                format!("改写成 {name} {arguments}")
            }
            dock_spine::PreExecuteVerdict::Broken(e) => {
                broken = true;
                format!("钩子出错，没给出裁决：{e}")
            }
        };
        let _ = writeln!(out, "• --pre-execute {tool} {input} → {line}");
    }
    if broken {
        let _ = writeln!(
            out,
            "下一步：按行号改 source.rhai 再检查。钩子对每颗工具都跑：先看 c.name，再取这颗工具才有的参数（没有的取到 ()）。"
        );
        return 1;
    }
    let Some((tool, input)) = call else {
        return 0;
    };
    if !checked.tools.contains(&tool) {
        let _ = writeln!(
            out,
            "✗ --call {tool}：插件没登记这颗工具（登记了：{}）",
            if checked.tools.is_empty() {
                "无".to_string()
            } else {
                checked.tools.join("、")
            }
        );
        return 1;
    }
    let Some(tools) = root.get::<Tools>(TOOLS) else {
        let _ = writeln!(out, "✗ 工具表没有挂载");
        return 1;
    };
    let call = ToolCall {
        id: "dock-check".into(),
        name: tool.clone(),
        arguments: input,
    };
    match tokio::time::timeout(CALL_TIMEOUT, tools.execute(call)).await {
        Err(_) => {
            let _ = writeln!(
                out,
                "✗ --call {tool}：{} 秒没回。多半在等确认：离线检查里没人能点——要访问的域名写进 plugin.toml 的 [permissions] http；工具体里会改东西的 bash / 写文件要在真会话里试（只读命令照常放行）。也可能是死循环。",
                CALL_TIMEOUT.as_secs()
            );
            1
        }
        Ok(result) => {
            let mark = if result.is_error { "✗" } else { "✓" };
            let _ = writeln!(out, "{mark} --call {tool} 回：\n{}", result.content);
            i32::from(result.is_error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_each_kind_and_rejects_strays() {
        assert_eq!(
            parse_check_args(&args(&["plugin", "p", "--call", "ping", "{\"a\":1}"])).unwrap(),
            CheckCmd::Plugin {
                dir: "p".into(),
                call: Some(("ping".into(), "{\"a\":1}".into())),
                pre_execute: Vec::new(),
            }
        );
        assert_eq!(
            parse_check_args(&args(&[
                "workflow",
                "w.rhai",
                "--args",
                "{\"q\":1}",
                "--budget",
                "4"
            ]))
            .unwrap(),
            CheckCmd::Workflow {
                file: "w.rhai".into(),
                args: Some(serde_json::json!({"q": 1})),
                budget: Some(4)
            }
        );
        assert!(parse_check_args(&args(&["workflow", "w.rhai", "--args", "{"])).is_err());
        assert!(parse_check_args(&args(&["workflow", "w.rhai", "--budget", "0"])).is_err());
        assert!(parse_check_args(&args(&["preset"])).is_err());
        assert!(parse_check_args(&args(&["preset", "d", "x"])).is_err());
        assert!(parse_check_args(&args(&["skill", "d"])).is_err());
    }

    async fn run(cmd: CheckCmd) -> (i32, String) {
        let mut out = Vec::new();
        let code = run_check(cmd, &mut out).await;
        (code, String::from_utf8(out).unwrap())
    }

    /// 插件：和 reload 同一条路编译、跑 apply、列出登记的工具；`--call` 真调一次，工具体里
    /// 的运行期错误只有这时才出现。坏了回 1 并带行号。检查不改 plugin.toml。
    #[tokio::test]
    async fn plugin_check_compiles_registers_and_calls() {
        let dir = tempfile::tempdir().unwrap();
        let _env = dock_base::test_env::scoped().home();
        let good = dir.path().join("hello");
        std::fs::create_dir_all(&good).unwrap();
        std::fs::write(
            good.join("source.rhai"),
            r#"#{ inject: ["tools"], apply: |host| {
                host.register_tool(#{ name: "hello_hi", description: "hi",
                    parameters: #{ type: "object", properties: #{} },
                    execute: |args| { "hi " + args.who } });
                host.register_tool(#{ name: "hello_bad", description: "bad",
                    parameters: #{ type: "object", properties: #{} },
                    execute: |args| { no_such_fn(1) } });
            } }"#,
        )
        .unwrap();
        std::fs::write(good.join("plugin.toml"), "enabled = false\n").unwrap();
        let (code, out) = run(CheckCmd::Plugin {
            dir: good.clone(),
            call: Some(("hello_hi".into(), r#"{"who":"dock"}"#.into())),
            pre_execute: Vec::new(),
        })
        .await;
        assert_eq!(code, 0, "{out}");
        assert!(out.contains("hello_hi") && out.contains("hi dock"), "{out}");
        assert_eq!(
            std::fs::read_to_string(good.join("plugin.toml")).unwrap(),
            "enabled = false\n",
            "检查不该替用户启用插件"
        );
        let (code, out) = run(CheckCmd::Plugin {
            dir: good.clone(),
            call: Some(("hello_bad".into(), "{}".into())),
            pre_execute: Vec::new(),
        })
        .await;
        assert_eq!(code, 1, "{out}");
        assert!(out.contains("Function not found"), "{out}");

        let broken = dir.path().join("broken");
        std::fs::create_dir_all(&broken).unwrap();
        std::fs::write(
            broken.join("source.rhai"),
            "#{ apply: |host| { let x = ; } }",
        )
        .unwrap();
        let (code, out) = run(CheckCmd::Plugin {
            dir: broken,
            call: None,
            pre_execute: Vec::new(),
        })
        .await;
        assert_eq!(code, 1, "{out}");
        assert!(
            out.contains("rhai syntax") && out.contains("line 1"),
            "{out}"
        );
    }

    /// 钩子：`--pre-execute` 只跑一次 `tools/pre-execute`，不执行工具——拦 `rm -rf` 的插件
    /// 不用真跑 `rm -rf` 来试。放行 / 要确认 / 拒绝 / 改写各自报出来。
    /// 拦截钩子出错（拼错函数名；把 `c.args.command` 当成每颗工具都有）：不给样例也查得出来，
    /// 退出码非 0。以前这里打勾，装上以后那几次调用直接放行。
    #[tokio::test(flavor = "multi_thread")]
    async fn plugin_check_catches_a_broken_guard_without_samples() {
        let dir = tempfile::tempdir().unwrap();
        let _env = dock_base::test_env::scoped().home();
        let guard = dir.path().join("guard");
        std::fs::create_dir_all(&guard).unwrap();
        let check = |body: &str| {
            std::fs::write(
                guard.join("source.rhai"),
                format!(
                    "#{{ inject: [], apply: |host| {{ host.on(\"tools/pre-execute\", |c| {{ {body} }}); }} }}"
                ),
            )
            .unwrap();
            run(CheckCmd::Plugin {
                dir: guard.clone(),
                call: None,
                pre_execute: Vec::new(),
            })
        };
        let (code, out) =
            check(r#"if c.args.command.to_lower_typo() == "x" { 1 } else { () }"#).await;
        assert_eq!(code, 1, "{out}");
        assert!(
            out.contains("to_lower_typo") && out.contains("✗ 自动试跑 bash"),
            "{out}"
        );

        let (code, out) =
            check(r#"if c.args.command.contains("push") { #{ ask: "要推" } } else { () }"#).await;
        assert_eq!(code, 1, "{out}");
        assert!(
            out.contains("✗ 自动试跑 read_file") && !out.contains("✗ 自动试跑 bash"),
            "{out}"
        );

        let (code, out) =
            check(r#"if c.name == "bash" && c.args.command.contains("push") { #{ ask: "要推" } } else { () }"#).await;
        assert_eq!(code, 0, "{out}");
        assert!(out.contains("都没出错"), "{out}");
    }

    #[tokio::test]
    async fn plugin_check_shows_what_a_hook_decides() {
        let dir = tempfile::tempdir().unwrap();
        let _env = dock_base::test_env::scoped().home();
        let guard = dir.path().join("guard");
        std::fs::create_dir_all(&guard).unwrap();
        std::fs::write(
            guard.join("source.rhai"),
            r#"#{ inject: [], apply: |host| {
                host.on("tools/pre-execute", |c| {
                    if c.name != "bash" { return (); }
                    let cmd = c.args.command;
                    if cmd.contains("rm -rf") { #{ ask: "要删目录" } }
                    else if cmd.contains("shutdown") { #{ deny: "不许关机" } }
                    else { () }
                });
            } }"#,
        )
        .unwrap();
        let pre = |cmd: &str| ("bash".to_string(), format!(r#"{{"command":"{cmd}"}}"#));
        let (code, out) = run(CheckCmd::Plugin {
            dir: guard,
            call: None,
            pre_execute: vec![pre("rm -rf build"), pre("shutdown now"), pre("ls")],
        })
        .await;
        assert_eq!(code, 0, "{out}");
        assert!(
            out.contains("rm -rf build\"} → 要用户点头：要删目录"),
            "{out}"
        );
        assert!(out.contains("shutdown now\"} → 拒绝：不许关机"), "{out}");
        assert!(out.contains("\"ls\"} → 放行"), "{out}");
        assert!(
            !out.contains("use_tool"),
            "离线检查不该叫模型去 use_tool：{out}"
        );
    }

    /// 工作流：同 validate_only；缺参数那条要显式 `null` 才走得到，没给 `--args` 时提醒这一点。
    #[tokio::test]
    async fn workflow_check_smokes_one_path() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("wf.rhai");
        std::fs::write(
            &file,
            r#"let meta = #{ name: "wf", description: "d" };
let t = if args == () { () } else { args.target };
if t == () { pause("verification", "缺 target"); }
let r = agent("读 " + t, #{ label: "a" });
complete(#{ ok: r.success });"#,
        )
        .unwrap();
        let (code, out) = run(CheckCmd::Workflow {
            file: file.clone(),
            args: Some(serde_json::Value::Null),
            budget: None,
        })
        .await;
        assert_eq!(code, 0, "{out}");
        assert!(out.contains("缺 target"), "{out}");
        assert!(out.contains("展示说明缺"), "{out}");
        assert!(out.contains("子代理 a 没写 title"), "{out}");
        let (_, out) = run(CheckCmd::Workflow {
            file: file.clone(),
            args: None,
            budget: None,
        })
        .await;
        assert!(out.contains("占位参数"), "{out}");
        std::fs::write(&file, "let meta = #{ name: \"wf\" };\nlet shared = 1;\n").unwrap();
        let (code, out) = run(CheckCmd::Workflow {
            file,
            args: None,
            budget: None,
        })
        .await;
        assert_eq!(code, 1, "{out}");
        assert!(out.contains("reserved keyword"), "{out}");
    }

    /// 预设：加载失败的是错误（回 1），能加载但多半写错的是提醒；工具名按真实工具表查。
    #[tokio::test]
    async fn preset_check_reports_errors_and_likely_mistakes() {
        let dir = tempfile::tempdir().unwrap();
        let _env = dock_base::test_env::scoped().home();
        let preset = dir.path().join("reviewer");
        std::fs::create_dir_all(preset.join("agents")).unwrap();
        std::fs::write(
            preset.join("agent.yml"),
            "name: 审查\ntools: [read_file, Read, task]\non_demand_tool: [x]\n",
        )
        .unwrap();
        std::fs::write(
            preset.join("agents").join("explore.yml"),
            "name: e\ndescription: d\npersona: p\ntools: [read_file, send_message]\n",
        )
        .unwrap();
        let (code, out) = run(CheckCmd::Preset {
            dir: preset.clone(),
        })
        .await;
        assert_eq!(code, 0, "{out}");
        assert!(out.contains("`on_demand_tool`"), "拼错的键：{out}");
        assert!(out.contains("`Read`"), "不存在的工具名：{out}");
        assert!(!out.contains("`read_file` 不是"), "真工具不该报：{out}");
        std::fs::write(
            preset.join("agents").join("explore.yml"),
            "tools: read_file\n",
        )
        .unwrap();
        let (code, out) = run(CheckCmd::Preset { dir: preset }).await;
        assert_eq!(code, 1, "{out}");
        assert!(out.contains("空角色"), "{out}");
    }
}
