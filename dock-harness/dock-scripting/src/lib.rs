//! 用 Rhai 自己的语法树看一份脚本，不靠对几个函数名做文本扫描，也不执行脚本。
//!
//! - `flow`：工作流的 agent 流程（阶段、子代理、并行、暂停、结束），界面画流程图用。
//! - `tools`：插件 `host.register_tool` 的登记，插件页画「作用」用。
//!
//! 优化关掉，避免编译器把分支折掉。`import` 解析成空模块，好让后面的语句还能看见。

mod flow;
mod tools;

use rhai::ASTFlags;
use rhai::{Engine, Expr, Expr as E, FnCallExpr, OptimizationLevel};
use serde_json::{json, Value};

const MAX_SCRIPT: usize = 1024 * 1024;

/// 编译 `script`，抽出工作流的 `meta`、流程图节点和 `host.register_tool` 登记。
/// 编译失败时返回 Rhai 的错误原文。
pub fn outline_script(script: &str) -> Result<Value, String> {
    let ast = compile(script)?;
    Ok(json!({
        "meta": flow::meta_json(&ast),
        "nodes": flow::flow_json(&ast, script),
        "tools": tools::tools_json(&tools::tools_of(&ast)),
    }))
}

/// 工作流脚本里缺的展示说明（阶段说明、子代理的 `title`、`// @flow`），一条一句。
/// 只影响流程图和运行卡好不好读，不影响运行。空的就是都写齐了。
pub fn display_hints(script: &str) -> Result<Vec<String>, String> {
    Ok(flow::hints(&compile(script)?, script))
}

fn compile(script: &str) -> Result<rhai::AST, String> {
    if script.len() > MAX_SCRIPT {
        return Err(format!("脚本超过 {MAX_SCRIPT} 字节"));
    }
    let mut engine = Engine::new();
    engine.set_optimization_level(OptimizationLevel::None);
    // 调试构建的默认深度只有 32/16。内置 deep-research 的长字符串拼接会在这一层被拒，
    // 页面上就是 “Expression exceeds maximum complexity”。
    // 这里取工作流引擎和插件引擎里更宽的那一档，Dock 能跑的脚本就能画：
    // dock-orchestration/dock-workflow/src/engine.rs 与 dynamic_runner/rhai_host.rs 的 sandboxed_engine。
    engine.set_max_expr_depths(128, 64);
    engine.set_max_string_size(16 * 1024 * 1024);
    engine.set_max_array_size(16 * 1024 * 1024);
    engine.set_max_map_size(65_536);
    // 空模块：import 不读磁盘，编译也不因此整份失败，后面的语句照样进图。
    engine.set_module_resolver(EmptyModules);
    engine.compile(script).map_err(|e| e.to_string())
}

/// `import` 不读盘。大纲不执行脚本，模块里有什么要等真跑才知道。
#[derive(Clone, Copy)]
struct EmptyModules;

impl rhai::ModuleResolver for EmptyModules {
    fn resolve(
        &self,
        _: &Engine,
        _: Option<&str>,
        _: &str,
        _: rhai::Position,
    ) -> Result<rhai::Shared<rhai::Module>, Box<rhai::EvalAltResult>> {
        Ok(rhai::Shared::new(rhai::Module::new()))
    }
}

fn expr_text(expr: &Expr) -> String {
    let raw = match expr {
        E::StringConstant(s, _) => format!("\"{s}\""),
        E::IntegerConstant(n, _) => n.to_string(),
        E::FloatConstant(n, _) => n.to_string(),
        E::BoolConstant(b, _) => b.to_string(),
        E::CharConstant(c, _) => format!("'{c}'"),
        E::Unit(_) => "()".into(),
        E::Variable(v, ..) => v.1.to_string(),
        E::ThisPtr(_) => "this".into(),
        E::Property(prop, _) => prop.2.to_string(),
        E::InterpolatedString(parts, _) => {
            parts.iter().map(expr_text).collect::<Vec<_>>().join(" + ")
        }
        E::FnCall(call, _) if call.is_operator_call() && call.args.len() == 1 => {
            prefixed(&op_name(call), &call.args[0])
        }
        E::FnCall(call, _) if call.is_operator_call() && call.args.len() == 2 => {
            format!(
                "{} {} {}",
                expr_text(&call.args[0]),
                op_name(call),
                expr_text(&call.args[1])
            )
        }
        E::FnCall(call, _) => format!(
            "{}({})",
            call.name,
            call.args
                .iter()
                .map(expr_text)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        E::MethodCall(call, _) => format!(
            "{}({})",
            call.name,
            call.args
                .iter()
                .map(expr_text)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        E::Array(items, _) => format!(
            "[{}]",
            items.iter().map(expr_text).collect::<Vec<_>>().join(", ")
        ),
        E::Map(map, _) => format!(
            "#{{ {} }}",
            map.0
                .iter()
                .map(|(k, v)| format!("{}: {}", k.as_str(), expr_text(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        E::And(items, _) => items.iter().map(expr_text).collect::<Vec<_>>().join(" && "),
        E::Or(items, _) => items.iter().map(expr_text).collect::<Vec<_>>().join(" || "),
        E::Coalesce(items, _) => items.iter().map(expr_text).collect::<Vec<_>>().join(" ?? "),
        E::Dot(bin, options, _) => {
            let op = if options.contains(ASTFlags::NEGATED) {
                "?."
            } else {
                "."
            };
            format!("{}{op}{}", expr_text(&bin.lhs), expr_text(&bin.rhs))
        }
        E::Index(bin, options, _) => {
            let open = if options.contains(ASTFlags::NEGATED) {
                "?["
            } else {
                "["
            };
            format!("{}{open}{}]", expr_text(&bin.lhs), expr_text(&bin.rhs))
        }
        E::DynamicConstant(value, _) if value.clone().try_cast::<rhai::FnPtr>().is_some() => {
            "闭包".into()
        }
        E::Custom(custom, _) => custom
            .tokens
            .iter()
            .map(|t| t.as_str())
            .collect::<Vec<_>>()
            .join(" "),
        E::Stmt(_) => "{ … }".into(),
        _ => "…".into(),
    };
    clip(&raw, 160)
}

fn prefixed(op: &str, expr: &Expr) -> String {
    let text = expr_text(expr);
    if text.contains(' ') {
        format!("{op}({text})")
    } else {
        format!("{op}{text}")
    }
}

fn op_name(call: &FnCallExpr) -> String {
    call.op_token
        .as_ref()
        .filter(|t| t.is_literal())
        .map(|t| t.literal_syntax().to_string())
        .unwrap_or_else(|| call.name.to_string())
}

fn strip_quotes(text: &str) -> String {
    let t = text.trim();
    if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        t[1..t.len() - 1].to_string()
    } else {
        t.to_string()
    }
}

fn clip(text: &str, max: usize) -> String {
    let mut out = String::new();
    for (i, ch) in text.chars().enumerate() {
        if i >= max {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

fn const_string(expr: &Expr) -> Option<String> {
    match expr {
        E::StringConstant(s, _) => Some(s.to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_script_that_does_not_compile_is_an_error() {
        let err = outline_script("this is not { rhai").unwrap_err();
        assert!(!err.is_empty());
    }
}
