//! 插件脚本里 `host.register_tool(#{ … })` 的登记：名字、介绍、参数表、字面量返回。

use rhai::ASTFlags;
use rhai::{Expr, Expr as E, FnCallExpr, Stmt, AST};
use serde_json::{json, Value};

use super::{const_string, expr_text, strip_quotes};

pub(super) struct ToolOut {
    name: String,
    description: String,
    params: Vec<ParamOut>,
    returns: Option<String>,
    has_view: bool,
    /// 登记的那份表不是字面量 map，字段是运行时才知道的。
    dynamic: bool,
}

pub(super) struct ParamOut {
    name: String,
    ty: String,
    description: String,
    required: bool,
    enum_values: Vec<String>,
}

pub(super) fn tools_of(ast: &AST) -> Vec<ToolOut> {
    let mut tools = Vec::new();
    let bodies: Vec<(String, rhai::StmtBlock)> = ast
        .iter_fn_def()
        .map(|f| (f.name.to_string(), f.body.clone()))
        .collect();
    harvest_stmts(ast.statements(), &bodies, &mut tools);
    for (_, body) in &bodies {
        harvest_stmts(body.statements(), &bodies, &mut tools);
    }
    tools
}

fn harvest_stmts(stmts: &[Stmt], bodies: &[(String, rhai::StmtBlock)], tools: &mut Vec<ToolOut>) {
    for stmt in stmts {
        harvest_stmt(stmt, bodies, tools);
    }
}

fn harvest_stmt(stmt: &Stmt, bodies: &[(String, rhai::StmtBlock)], tools: &mut Vec<ToolOut>) {
    match stmt {
        Stmt::Block(b) => harvest_stmts(b.statements(), bodies, tools),
        Stmt::If(flow, _)
        | Stmt::While(flow, _)
        | Stmt::Do(flow, _, _)
        | Stmt::TryCatch(flow, _) => {
            harvest_expr(&flow.expr, bodies, tools);
            harvest_stmts(flow.body.statements(), bodies, tools);
            harvest_stmts(flow.branch.statements(), bodies, tools);
        }
        Stmt::For(boxed, _) => {
            harvest_expr(&boxed.2.expr, bodies, tools);
            harvest_stmts(boxed.2.body.statements(), bodies, tools);
        }
        Stmt::Switch(boxed, _) => {
            harvest_expr(&boxed.0, bodies, tools);
            for pair in &boxed.1.expressions {
                harvest_expr(&pair.lhs, bodies, tools);
                harvest_expr(&pair.rhs, bodies, tools);
            }
        }
        Stmt::Var(boxed, _, _) => harvest_expr(&boxed.1, bodies, tools),
        Stmt::Assignment(boxed) => {
            harvest_expr(&boxed.1.lhs, bodies, tools);
            harvest_expr(&boxed.1.rhs, bodies, tools);
        }
        Stmt::FnCall(call, _) => harvest_call(call, bodies, tools),
        Stmt::Expr(expr) => harvest_expr(expr, bodies, tools),
        Stmt::Return(expr, _, _) | Stmt::BreakLoop(expr, _, _) => {
            if let Some(expr) = expr {
                harvest_expr(expr, bodies, tools);
            }
        }
        Stmt::Noop(_) | Stmt::Share(_) | Stmt::Import(..) | Stmt::Export(..) => {}
        _ => {}
    }
}

fn harvest_expr(expr: &Expr, bodies: &[(String, rhai::StmtBlock)], tools: &mut Vec<ToolOut>) {
    match expr {
        E::FnCall(call, _) | E::MethodCall(call, _) => harvest_call(call, bodies, tools),
        E::Stmt(block) => harvest_stmts(block.statements(), bodies, tools),
        E::Array(items, _) | E::InterpolatedString(items, _) => {
            items.iter().for_each(|e| harvest_expr(e, bodies, tools))
        }
        E::Map(map, _) => map
            .0
            .iter()
            .for_each(|(_, e)| harvest_expr(e, bodies, tools)),
        E::And(items, _) | E::Or(items, _) | E::Coalesce(items, _) => {
            items.iter().for_each(|e| harvest_expr(e, bodies, tools))
        }
        E::Dot(bin, _, _) | E::Index(bin, _, _) => {
            harvest_expr(&bin.lhs, bodies, tools);
            harvest_expr(&bin.rhs, bodies, tools);
        }
        E::Custom(custom, _) => custom
            .inputs
            .iter()
            .for_each(|e| harvest_expr(e, bodies, tools)),
        _ => {}
    }
}

fn harvest_call(call: &FnCallExpr, bodies: &[(String, rhai::StmtBlock)], tools: &mut Vec<ToolOut>) {
    for arg in &call.args {
        harvest_expr(arg, bodies, tools);
    }
    if call.name.as_str() != "register_tool" {
        return;
    }
    let map = call.args.iter().find(|e| matches!(e, E::Map(..)));
    let Some(E::Map(map, _)) = map else {
        tools.push(ToolOut {
            name: String::new(),
            description: String::new(),
            params: Vec::new(),
            returns: None,
            has_view: false,
            dynamic: true,
        });
        return;
    };
    let get = |key: &str| {
        map.0
            .iter()
            .find(|(k, _)| k.as_str() == key)
            .map(|(_, v)| v)
    };
    let name = get("name")
        .map(|e| strip_quotes(&expr_text(e)))
        .unwrap_or_default();
    let description = get("description")
        .map(|e| strip_quotes(&expr_text(e)))
        .unwrap_or_default();
    let has_view = get("view").is_some();
    let returns = get("execute").and_then(|expr| const_return(expr, bodies));
    let (params, dynamic) = match get("parameters") {
        Some(E::Map(params, _)) => (params_of(&params.0), false),
        Some(_) => (Vec::new(), true),
        None => (Vec::new(), false),
    };
    tools.push(ToolOut {
        name,
        description,
        params,
        returns,
        has_view,
        dynamic,
    });
}

fn params_of(entries: &[(rhai::Ident, Expr)]) -> Vec<ParamOut> {
    let get = |key: &str| {
        entries
            .iter()
            .find(|(k, _)| k.as_str() == key)
            .map(|(_, v)| v)
    };
    let required = match get("required") {
        Some(E::Array(items, _)) => items.iter().filter_map(const_string).collect::<Vec<_>>(),
        _ => Vec::new(),
    };
    let Some(E::Map(props, _)) = get("properties") else {
        return Vec::new();
    };
    props
        .0
        .iter()
        .map(|(key, expr)| {
            let (ty, description, enum_values) = if let E::Map(schema, _) = expr {
                let field = |name: &str| {
                    schema
                        .0
                        .iter()
                        .find(|(k, _)| k.as_str() == name)
                        .map(|(_, v)| v)
                };
                let ty = field("type")
                    .and_then(const_string)
                    .unwrap_or_else(|| "any".into());
                let description = field("description")
                    .and_then(const_string)
                    .unwrap_or_default();
                let enum_values = match field("enum") {
                    Some(E::Array(items, _)) => items.iter().filter_map(const_string).collect(),
                    _ => Vec::new(),
                };
                (ty, description, enum_values)
            } else {
                ("any".into(), String::new(), Vec::new())
            };
            ParamOut {
                name: key.as_str().to_string(),
                ty,
                description,
                required: required.iter().any(|r| r == key.as_str()),
                enum_values,
            }
        })
        .collect()
}

fn const_return(expr: &Expr, bodies: &[(String, rhai::StmtBlock)]) -> Option<String> {
    match expr {
        E::StringConstant(s, _) => Some(s.to_string()),
        E::DynamicConstant(value, _) => value.clone().try_cast::<rhai::FnPtr>().and_then(|ptr| {
            bodies
                .iter()
                .find(|(name, _)| name == ptr.fn_name())
                .and_then(|(_, body)| string_stmt(body.statements()))
        }),
        E::Stmt(block) => string_stmt(block.statements()),
        E::FnCall(call, _) | E::MethodCall(call, _) if call.name.starts_with("anon$") => bodies
            .iter()
            .find(|(name, _)| name == call.name.as_str())
            .and_then(|(_, body)| string_stmt(body.statements())),
        _ => None,
    }
}

fn string_stmt(stmts: &[Stmt]) -> Option<String> {
    if stmts.len() != 1 {
        return None;
    }
    match &stmts[0] {
        Stmt::Return(Some(e), options, _) if !options.contains(ASTFlags::BREAK) => const_string(e),
        Stmt::Expr(e) => const_string(e),
        _ => None,
    }
}

pub(super) fn tools_json(tools: &[ToolOut]) -> Value {
    Value::Array(
        tools
            .iter()
            .map(|t| {
                json!({
                    "name": t.name,
                    "description": t.description,
                    "dynamic": t.dynamic,
                    "returns": t.returns,
                    "hasView": t.has_view,
                    "params": t.params.iter().map(|p| json!({
                        "name": p.name,
                        "type": p.ty,
                        "description": p.description,
                        "required": p.required,
                        "enumValues": p.enum_values,
                    })).collect::<Vec<_>>(),
                })
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::super::outline_script;
    use serde_json::Value;

    fn outline(script: &str) -> Value {
        outline_script(script).unwrap_or_else(|e| panic!("{e}"))
    }

    #[test]
    fn register_tool_inside_a_closure_keeps_schema_and_literal_return() {
        let value = outline(
            r#"
            #{
                apply: |host| {
                    host.register_tool(#{
                        name: "memo_get",
                        description: "读便签",
                        parameters: #{
                            "type": "object",
                            properties: #{
                                q: #{ "type": "string", description: "问什么" },
                                n: #{ "type": "number", description: "条数" },
                            },
                            required: ["q"],
                        },
                        execute: |args| { "memo-ok" },
                    });
                }
            }
            "#,
        );
        let tools = &value["tools"];
        assert_eq!(tools[0]["name"], "memo_get", "{tools}");
        assert_eq!(tools[0]["description"], "读便签", "{tools}");
        assert_eq!(tools[0]["returns"], "memo-ok", "{tools}");
        assert_eq!(tools[0]["params"][0]["name"], "q", "{tools}");
        assert_eq!(tools[0]["params"][0]["required"], true, "{tools}");
        assert_eq!(tools[0]["params"][1]["required"], false, "{tools}");
    }
}
