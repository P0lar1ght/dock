//! 工作流的 agent 流程，给界面画流程图。
//!
//! 只留 agent 流程里看得见的步骤：阶段、子代理、并行、暂停 / 等用户、结束、读写 scratch 文件。
//! 只整理数据的 if / for / switch / try 和辅助函数不进图：块里没有这些步骤就整块不画，
//! 有就留下这一块。`log` 不算步骤，只在留下的块里当旁注。
//!
//! 跟变量：
//! - `jobs.push(#{ label, prompt, … })` 记在 `jobs` 名下，`parallel(jobs)` 时连回来；
//!   push 时所在的循环（`for q in questions`）就是「每个什么」。
//! - 提示词、`label`、`output_schema` 是变量时，按 `let` / `=` / `+=` 跟回字面量。
//!   运行时才知道的值写成 `{表达式}`：界面拿它当占位，也拿它对上运行时子代理的名字。
//!
//! 给人看的说明从脚本里读，不猜：
//! - `// @flow 说明`：写在 `if` / `for` / `while` / `switch` / `catch` / `complete` 那一行行尾，或紧挨着的上一行。
//!   别的注释不读，免得把写给开发者看的话露到界面上。
//! - `agent(…, #{ title })`：这个子代理在做什么；`output_schema` 顶层和字段的 `title`：交回的是什么。
//! - 都没写时界面用通用说法，[`hints`] 列出缺在哪。
//!
//! 按名字调用的函数、能对上的闭包 `.call()` 在调用处展开（递归会停住）。函数里的 `return`
//! 只是回到调用处，不算结束。入口没走到、但里面有 agent 流程的函数和闭包附在最后。

use std::collections::{HashMap, HashSet};

use rhai::ASTFlags;
use rhai::{Expr, Expr as E, FnCallExpr, Ident, Stmt, AST};
use serde_json::{json, Value};

use super::{clip, const_string, expr_text, op_name};

/// 提示词最多留这么多字。code-review 审查员的整段提示词约 5k。
const MAX_PROMPT: usize = 12_000;
/// 变量最多跟几层：够跟到 `p += rule` 里的 `rule`，`a = a + a` 也不会指数膨胀。
const MAX_DEPTH: usize = 4;

#[derive(Clone, Default)]
struct AgentSpec {
    label: String,
    /// 在做什么（`title`）。
    title: Option<String>,
    /// 交回的是什么（`output_schema` 顶层的 `title`）。
    output: Option<String>,
    mode: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    phase: Option<String>,
    /// `agent_type`：用预设里的哪个角色。
    role: Option<String>,
    prompt: String,
    schema: Vec<Field>,
    /// 并行任务是在哪几层循环里 push 进表的（外层在前，只算任务表声明之后进的循环）。
    /// 直接 `agent()` 的不填：它外面的循环本身就是一个节点。
    over: Vec<Lap>,
    line: Option<usize>,
}

/// 一层循环：原文，和它的 `// @flow` 说明。
#[derive(Clone)]
struct Lap {
    hint: String,
    note: Option<String>,
}

#[derive(Clone)]
struct Field {
    name: String,
    /// 给人看的名字（JSON Schema 的 `title`）。
    title: Option<String>,
    /// `string` / `integer` / `string[]` / `object[]`…
    ty: String,
    required: bool,
    description: String,
    /// `enum` 的取值。
    values: Vec<String>,
    /// 对象（或对象数组的元素）有哪些字段。
    fields: Vec<String>,
}

#[derive(Clone)]
struct Node {
    line: Option<usize>,
    /// `// @flow` 说明。
    note: Option<String>,
    kind: Kind,
}

impl Node {
    fn new(line: Option<usize>, kind: Kind) -> Self {
        Self {
            line,
            note: None,
            kind,
        }
    }

    fn noted(mut self, note: Option<String>) -> Self {
        self.note = note;
        self
    }
}

#[derive(Clone)]
enum Kind {
    Phase(String),
    Agent(Box<AgentSpec>),
    Parallel {
        source: String,
        agents: Vec<AgentSpec>,
    },
    Gate {
        pause: bool,
        kind: String,
        message: String,
    },
    Finish {
        /// `status` 键可能的取值（字面量，或变量各处赋过的字面量）。
        status: Vec<String>,
        /// 交回的 map 有哪些键。
        keys: Vec<String>,
        /// 交回的不是 map 时，它的文字。
        text: String,
    },
    /// 脚本顶层的 `return`、任何地方的 `throw`、`exit()`。
    Stop {
        how: &'static str,
        text: String,
    },
    File {
        write: bool,
        name: String,
    },
    Log(String),
    Branch {
        cond: String,
        yes: Vec<Node>,
        no: Vec<Node>,
    },
    Switch {
        subject: String,
        arms: Vec<(String, Vec<Node>)>,
    },
    Loop {
        hint: String,
        body: Vec<Node>,
    },
    Try {
        body: Vec<Node>,
        catch: Vec<Node>,
    },
    Group {
        title: String,
        body: Vec<Node>,
    },
}

/// 里面有没有 agent 流程的步骤（`log` 不算）。块只在有的时候才进图。
fn matters(nodes: &[Node]) -> bool {
    nodes.iter().any(|n| !matches!(n.kind, Kind::Log(_)))
}

/// `// @flow 说明`：先看 `line` 这一行行尾，再看上一行（整行只有这条注释才算）。
fn note_at(lines: &[&str], line: Option<usize>) -> Option<String> {
    const MARK: &str = "// @flow";
    let at = line?.checked_sub(1)?;
    let own = lines
        .get(at)
        .and_then(|l| l.rfind(MARK).map(|i| &l[i + MARK.len()..]));
    let above = || {
        lines
            .get(at.checked_sub(1)?)
            .and_then(|l| l.trim_start().strip_prefix(MARK))
    };
    let text = own
        .or_else(above)?
        .trim_start_matches([':', '：'])
        .trim()
        .to_string();
    (!text.is_empty()).then(|| clip(&text, 120))
}

/// 写在一行里的 `if x { complete(…); } // @flow 说明`：说明是给外层的，里面那几个不重复带。
fn outer_note(line: Option<usize>, mut body: Vec<Node>) -> Vec<Node> {
    for node in &mut body {
        if node.line == line {
            node.note = None;
        }
    }
    body
}

struct FnDef {
    name: String,
    params: Vec<String>,
    body: rhai::StmtBlock,
}

struct Cx<'a> {
    fns: &'a [FnDef],
    stack: HashSet<String>,
    /// 已经展开过函数体的名字。入口没走到的，最后再看要不要附上。
    seen: HashSet<String>,
    /// 变量 → 脚本函数名（含闭包的 anon$）。`.call()` 靠它展开。按块截断。
    binds: Vec<(String, String)>,
    /// 变量 → 拼成它的表达式（`let` / `=` 换成一段，`+=` 接一段）。按块截断。
    vars: Vec<(String, Vec<Expr>)>,
    /// 变量 → 各处赋过的值（`let` 重置）。`status` 这种分支里改写的，取值靠它。
    assigned: HashMap<String, Vec<Expr>>,
    /// 任务表变量 → push 进去的子代理。不按块截断：循环里 push 的，循环外才 parallel。
    jobs: HashMap<String, Vec<AgentSpec>>,
    /// 任务表声明时外面已经套了几层循环。push 时比它多出来的那几层才是「每个什么」。
    job_depth: HashMap<String, usize>,
    /// `opts.model = …` / `opts["label"] = …`：map 变量后补的键（`let` 重置）。
    patches: HashMap<String, Vec<(String, Expr)>>,
    /// 外面套着的循环，里层在后。
    loops: Vec<Lap>,
    /// 脚本原文按行。拿来读 switch 分支的取值（语法树里只剩哈希）和 `// @flow` 说明（注释不进语法树）。
    lines: Vec<&'a str>,
    /// 正在展开的函数层数。大于 0 时 `return` 只是回到调用处。
    depth: usize,
}

/// 脚本顶层 `let meta = #{ … }` 里的名字、介绍和声明的阶段。没有就是 `null`。
pub(super) fn meta_json(ast: &AST) -> Value {
    for stmt in ast.statements() {
        let Stmt::Var(boxed, _, _) = stmt else {
            continue;
        };
        if boxed.0.as_str() != "meta" {
            continue;
        }
        let E::Map(map, _) = &boxed.1 else {
            return Value::Null;
        };
        let get = |key: &str| entry(&map.0, key).and_then(const_string);
        let phases: Vec<Value> = match entry(&map.0, "phases") {
            Some(E::Array(items, _)) => items
                .iter()
                .filter_map(|item| {
                    let E::Map(phase, _) = item else {
                        return None;
                    };
                    let title = entry(&phase.0, "title").and_then(const_string)?;
                    let detail = entry(&phase.0, "detail")
                        .and_then(const_string)
                        .unwrap_or_default();
                    Some(json!({ "title": title, "detail": detail }))
                })
                .collect(),
            _ => Vec::new(),
        };
        let examples: Vec<String> = match entry(&map.0, "examples") {
            Some(E::Array(items, _)) => items.iter().filter_map(const_string).collect(),
            _ => Vec::new(),
        };
        return json!({
            "name": get("name"),
            "title": get("title"),
            "examples": examples,
            "description": get("description"),
            "whenToUse": get("when_to_use"),
            "phases": phases,
        });
    }
    Value::Null
}

pub(super) fn flow_json(ast: &AST, script: &str) -> Value {
    nodes_json(&flow_of(ast, script))
}

fn flow_of(ast: &AST, script: &str) -> Vec<Node> {
    let fns: Vec<FnDef> = ast
        .iter_fn_def()
        .map(|f| FnDef {
            name: f.name.to_string(),
            params: f.params.iter().map(|p| p.to_string()).collect(),
            body: f.body.clone(),
        })
        .collect();
    let mut cx = Cx {
        fns: &fns,
        stack: HashSet::new(),
        seen: HashSet::new(),
        binds: Vec::new(),
        vars: Vec::new(),
        assigned: HashMap::new(),
        jobs: HashMap::new(),
        job_depth: HashMap::new(),
        patches: HashMap::new(),
        loops: Vec::new(),
        lines: script.lines().collect(),
        depth: 0,
    };
    let mut nodes = walk_stmts(ast.statements(), &mut cx);
    for def in &fns {
        if cx.seen.contains(&def.name) {
            continue;
        }
        let body = expand(&def.name, &[], &mut cx);
        if !matters(&body) {
            continue;
        }
        let title = if def.name.starts_with("anon$") {
            "闭包（入口没有调用）".to_string()
        } else {
            format!("函数 {}（入口没有调用）", def.name)
        };
        nodes.push(Node::new(
            def.body.position().line(),
            Kind::Group { title, body },
        ));
    }
    nodes
}

fn walk_stmts(stmts: &[Stmt], cx: &mut Cx<'_>) -> Vec<Node> {
    let mut out = Vec::new();
    for stmt in stmts {
        out.extend(walk_stmt(stmt, cx));
    }
    out
}

fn walk_block(block: &rhai::StmtBlock, cx: &mut Cx<'_>) -> Vec<Node> {
    let (binds, vars) = (cx.binds.len(), cx.vars.len());
    let nodes = walk_stmts(block.statements(), cx);
    cx.binds.truncate(binds);
    cx.vars.truncate(vars);
    nodes
}

fn in_loop(lap: &Lap, cx: &mut Cx<'_>, walk: impl FnOnce(&mut Cx<'_>) -> Vec<Node>) -> Vec<Node> {
    cx.loops.push(lap.clone());
    let body = walk(cx);
    cx.loops.pop();
    body
}

fn looped(line: Option<usize>, lap: Lap, body: Vec<Node>) -> Option<Node> {
    if !matters(&body) {
        return None;
    }
    let body = outer_note(line, body);
    let Lap { hint, note } = lap;
    Some(Node::new(line, Kind::Loop { hint, body }).noted(note))
}

fn walk_stmt(stmt: &Stmt, cx: &mut Cx<'_>) -> Vec<Node> {
    let line = stmt.position().line();
    match stmt {
        Stmt::Block(block) => walk_block(block, cx),
        Stmt::If(flow, _) => {
            let mut out = walk_expr(&flow.expr, cx);
            let yes = walk_block(&flow.body, cx);
            let no = walk_block(&flow.branch, cx);
            if matters(&yes) || matters(&no) {
                // 条件折成几行写的，说明在最后那行的 `{` 后面。
                let note = note_at(&cx.lines, line)
                    .or_else(|| note_at(&cx.lines, flow.body.position().line()));
                out.push(
                    Node::new(
                        line,
                        Kind::Branch {
                            cond: expr_text(&flow.expr),
                            yes: outer_note(line, yes),
                            no: outer_note(line, no),
                        },
                    )
                    .noted(note),
                );
            }
            out
        }
        Stmt::While(flow, _) => {
            let hint = if matches!(flow.expr, E::Unit(_)) {
                "loop".to_string()
            } else {
                format!("while {}", expr_text(&flow.expr))
            };
            let note = note_at(&cx.lines, line);
            let lap = Lap { hint, note };
            let body = in_loop(&lap, cx, |cx| {
                let mut body = walk_expr(&flow.expr, cx);
                body.extend(walk_block(&flow.body, cx));
                body
            });
            looped(line, lap, body).into_iter().collect()
        }
        Stmt::Do(flow, options, _) => {
            let word = if options.contains(ASTFlags::NEGATED) {
                "until"
            } else {
                "do while"
            };
            let hint = format!("{word} {}", expr_text(&flow.expr));
            let note = note_at(&cx.lines, line);
            let lap = Lap { hint, note };
            let body = in_loop(&lap, cx, |cx| {
                let mut body = walk_block(&flow.body, cx);
                body.extend(walk_expr(&flow.expr, cx));
                body
            });
            looped(line, lap, body).into_iter().collect()
        }
        Stmt::For(boxed, _) => {
            let (var, _, flow) = boxed.as_ref();
            let mut out = walk_expr(&flow.expr, cx);
            let hint = format!("for {} in {}", var.as_str(), expr_text(&flow.expr));
            let note = note_at(&cx.lines, line);
            let lap = Lap { hint, note };
            let body = in_loop(&lap, cx, |cx| walk_block(&flow.body, cx));
            out.extend(looped(line, lap, body));
            out
        }
        Stmt::TryCatch(flow, _) => {
            let body = walk_block(&flow.body, cx);
            let catch = walk_block(&flow.branch, cx);
            if matters(&body) || matters(&catch) {
                // 说的是「出错时怎么办」，写在 `catch` 那一行；写在 `try` 上也认。
                let caught = flow.branch.position().line();
                let note = note_at(&cx.lines, caught).or_else(|| note_at(&cx.lines, line));
                let (body, catch) = (outer_note(line, body), outer_note(caught, catch));
                vec![Node::new(line, Kind::Try { body, catch }).noted(note)]
            } else {
                Vec::new()
            }
        }
        Stmt::Switch(boxed, _) => {
            let (expr, cases) = boxed.as_ref();
            let mut out = walk_expr(expr, cx);
            let mut arms = Vec::new();
            for (index, pair) in cases.expressions.iter().enumerate() {
                let mut body = walk_expr(&pair.lhs, cx);
                body.extend(walk_expr(&pair.rhs, cx));
                let label = arm_label(index, pair, cases, &cx.lines);
                arms.push((label, outer_note(line, body)));
            }
            if arms.iter().any(|(_, body)| matters(body)) {
                let subject = expr_text(expr);
                let note = note_at(&cx.lines, line);
                out.push(Node::new(line, Kind::Switch { subject, arms }).noted(note));
            }
            out
        }
        Stmt::Var(boxed, _, _) => {
            let (name, value) = (boxed.0.as_str(), &boxed.1);
            let target = fn_target(value, &cx.binds);
            let nodes = walk_expr(value, cx);
            if let Some(target) = target {
                cx.binds.push((name.to_string(), target));
            }
            cx.vars.push((name.to_string(), vec![value.clone()]));
            cx.assigned.insert(name.to_string(), vec![value.clone()]);
            cx.patches.remove(name);
            seed_jobs(name, value, cx);
            nodes
        }
        Stmt::Assignment(boxed) => {
            let (op, bin) = boxed.as_ref();
            let mut nodes = walk_expr(&bin.lhs, cx);
            nodes.extend(walk_expr(&bin.rhs, cx));
            if let Some((name, key)) = patched_key(&bin.lhs) {
                // `opts.model = …`：记在 map 变量名下，取选项时先看它。
                cx.patches
                    .entry(name.to_string())
                    .or_default()
                    .push((key, bin.rhs.clone()));
            } else if let Some(name) = var_name(&bin.lhs) {
                if op.is_op_assignment() {
                    // `p += …`：接在原来的后面。
                    match cx.vars.iter_mut().rev().find(|(n, _)| n == name) {
                        Some(slot) => slot.1.push(bin.rhs.clone()),
                        None => cx.vars.push((name.to_string(), vec![bin.rhs.clone()])),
                    }
                    // `jobs += #{ … }` / `jobs += [ … ]`：同 push / append。
                    if cx.jobs.contains_key(name) {
                        add_jobs(name, &bin.rhs, line, cx);
                    }
                } else {
                    let target = fn_target(&bin.rhs, &cx.binds);
                    rebind(cx, name, target);
                    match cx.vars.iter_mut().rev().find(|(n, _)| n == name) {
                        Some(slot) => slot.1 = vec![bin.rhs.clone()],
                        None => cx.vars.push((name.to_string(), vec![bin.rhs.clone()])),
                    }
                    cx.assigned
                        .entry(name.to_string())
                        .or_default()
                        .push(bin.rhs.clone());
                    seed_jobs(name, &bin.rhs, cx);
                }
            }
            nodes
        }
        Stmt::FnCall(call, pos) => call_nodes(call, None, pos.line(), cx),
        Stmt::Expr(expr) => walk_expr(expr, cx),
        Stmt::Return(expr, options, _) => {
            let mut nodes = expr.as_ref().map(|e| walk_expr(e, cx)).unwrap_or_default();
            let throwing = options.contains(ASTFlags::BREAK);
            if throwing || cx.depth == 0 {
                let kind = Kind::Stop {
                    how: if throwing { "throw" } else { "return" },
                    text: expr
                        .as_ref()
                        .map(|e| clip(&tpl(e, cx, 0), 400))
                        .unwrap_or_default(),
                };
                nodes.push(Node::new(line, kind).noted(note_at(&cx.lines, line)));
            }
            nodes
        }
        Stmt::BreakLoop(expr, _, _) => expr.as_ref().map(|e| walk_expr(e, cx)).unwrap_or_default(),
        Stmt::Import(boxed, _) => walk_expr(&boxed.0, cx),
        _ => Vec::new(),
    }
}

fn arm_label(
    index: usize,
    pair: &rhai::BinaryExpr,
    cases: &rhai::SwitchCasesCollection,
    lines: &[&str],
) -> String {
    let mut label = if cases.def_case == Some(index) {
        "默认".to_string()
    } else {
        range_label(cases, index)
            .or_else(|| case_text(&pair.rhs, lines))
            .unwrap_or_else(|| format!("第 {} 支", index + 1))
    };
    if !matches!(pair.lhs, E::BoolConstant(true, _)) {
        let guard = expr_text(&pair.lhs);
        if !guard.is_empty() && guard != "true" {
            label = format!("{label}，若 {guard}");
        }
    }
    label
}

/// 一支的取值（`"bug"`、`1 | 2`）。语法树里只留了它的哈希，只能回原文里读：
/// 这一支的语句前面、同一行（或上一行行尾）的 `=>` 左边那段。读不出来就不写。
fn case_text(body: &Expr, lines: &[&str]) -> Option<String> {
    let pos = body.position();
    let line = lines.get(pos.line()?.checked_sub(1)?)?;
    let before: String = line
        .chars()
        .take(pos.position()?.saturating_sub(1))
        .collect();
    let head = match before.rfind("=>") {
        Some(at) => before[..at].to_string(),
        None => {
            let prev = lines.get(pos.line()?.checked_sub(2)?)?.trim_end();
            prev.strip_suffix("=>")?.to_string()
        }
    };
    // `"a" if ready =>` 的守卫另外写，这里只要取值。
    let value = head.split(" if ").next()?.trim();
    (!value.is_empty() && value.chars().count() <= 60 && !value.contains("=>"))
        .then(|| value.to_string())
}

fn range_label(cases: &rhai::SwitchCasesCollection, index: usize) -> Option<String> {
    let parts: Vec<String> = cases
        .ranges
        .iter()
        .filter_map(|range| match range {
            rhai::RangeCase::ExclusiveInt(span, at) if *at == index => {
                Some(format!("{}..{}", span.start, span.end))
            }
            rhai::RangeCase::InclusiveInt(span, at) if *at == index => {
                Some(format!("{}..={}", span.start(), span.end()))
            }
            _ => None,
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join(" | "))
}

fn walk_expr(expr: &Expr, cx: &mut Cx<'_>) -> Vec<Node> {
    match expr {
        E::FnCall(call, pos) | E::MethodCall(call, pos) => call_nodes(call, None, pos.line(), cx),
        E::Stmt(block) => walk_block(block, cx),
        E::Array(items, _) | E::InterpolatedString(items, _) => {
            items.iter().flat_map(|e| walk_expr(e, cx)).collect()
        }
        E::Map(map, _) => map.0.iter().flat_map(|(_, e)| walk_expr(e, cx)).collect(),
        E::And(items, _) | E::Or(items, _) | E::Coalesce(items, _) => {
            items.iter().flat_map(|e| walk_expr(e, cx)).collect()
        }
        // 方法调用的接收者在点号左边，不在参数里：`jobs.push(x)` 是 Dot(jobs, MethodCall(push, [x]))。
        E::Dot(bin, _, _) => match &bin.rhs {
            E::MethodCall(call, pos) => call_nodes(call, Some(&bin.lhs), pos.line(), cx),
            _ => {
                let mut nodes = walk_expr(&bin.lhs, cx);
                nodes.extend(walk_expr(&bin.rhs, cx));
                nodes
            }
        },
        E::Index(bin, _, _) => {
            let mut nodes = walk_expr(&bin.lhs, cx);
            nodes.extend(walk_expr(&bin.rhs, cx));
            nodes
        }
        E::Custom(custom, _) => custom
            .inputs
            .iter()
            .flat_map(|e| walk_expr(e, cx))
            .collect(),
        _ => Vec::new(),
    }
}

fn call_nodes(
    call: &FnCallExpr,
    receiver: Option<&Expr>,
    line: Option<usize>,
    cx: &mut Cx<'_>,
) -> Vec<Node> {
    let mut out = Vec::new();
    if let Some(receiver) = receiver {
        out.extend(walk_expr(receiver, cx));
    }
    for arg in call.args.iter() {
        out.extend(walk_expr(arg, cx));
    }
    if call.is_operator_call() {
        return out;
    }
    let name = call.name.as_str();
    let args: Vec<&Expr> = call.args.iter().collect();
    if receiver.is_some() && name == "call" {
        if let Some(target) = receiver.and_then(|expr| fn_target(expr, &cx.binds)) {
            out.extend(expand(&target, &args, cx));
        }
        return out;
    }
    if !name.starts_with("anon$") && cx.fns.iter().any(|f| f.name == name) {
        out.extend(expand(name, &args, cx));
        return out;
    }
    let first = args.first().copied();
    let text = |expr: Option<&Expr>, cx: &Cx<'_>| expr.map(|e| tpl(e, cx, 0)).unwrap_or_default();
    let kind = match name {
        "push" | "append" => {
            // `jobs.push(job)` / `push(jobs, job)`；`jobs.append([ … ])` 一次接一批。
            let (list, item) = match receiver {
                Some(list) => (Some(list), first),
                None => (first, args.get(1).copied()),
            };
            if let (Some(list), Some(item)) = (list.and_then(var_name), item) {
                add_jobs(list, item, line, cx);
            }
            None
        }
        "phase" => first.map(|e| Kind::Phase(tpl(e, cx, 0))),
        "agent" => first
            .map(|prompt| agent_spec(Some(prompt), args.get(1).copied(), line, cx))
            .map(|spec| Kind::Agent(Box::new(spec))),
        "parallel" => first.map(|jobs| Kind::Parallel {
            source: expr_text(jobs),
            agents: jobs_of(jobs, cx),
        }),
        "pause" | "await_user" => Some(Kind::Gate {
            pause: name == "pause",
            kind: text(first, cx),
            message: clip(&text(args.get(1).copied(), cx), 400),
        }),
        "complete" => Some(finish(first, cx)),
        "exit" => Some(Kind::Stop {
            how: "exit",
            text: String::new(),
        }),
        "log" => first.map(|e| Kind::Log(clip(&tpl(e, cx, 0), 400))),
        "write_scratch_file" | "read_scratch_file" => first.map(|e| Kind::File {
            write: name == "write_scratch_file",
            name: tpl(e, cx, 0),
        }),
        _ => None,
    };
    out.extend(kind.map(|kind| {
        // 收尾的那几种才带说明：别的步骤各有自己的字段（`title`、`detail`）。
        let ends = matches!(
            kind,
            Kind::Finish { .. } | Kind::Gate { .. } | Kind::Stop { .. }
        );
        let note = ends.then(|| note_at(&cx.lines, line)).flatten();
        Node::new(line, kind).noted(note)
    }));
    out
}

/// 展开脚本函数 `name`：参数绑上调用处的实参，函数里看得见调用处的变量（只为跟回字面量）。
fn expand(name: &str, args: &[&Expr], cx: &mut Cx<'_>) -> Vec<Node> {
    let fns = cx.fns;
    let Some(def) = fns.iter().find(|f| f.name == name) else {
        return Vec::new();
    };
    if !cx.stack.insert(name.to_string()) {
        return Vec::new();
    }
    cx.seen.insert(name.to_string());
    let mark = cx.vars.len();
    // 闭包的参数表里捕获的外层变量排在前面，`.call()` 只给后面那几个：实参从后面对齐，
    // 捕获的不绑（调用处同名变量本来就看得见）。入口没调用的（没有实参）全遮住。
    let captured = if name.starts_with("anon$") && !args.is_empty() {
        def.params.len().saturating_sub(args.len())
    } else {
        0
    };
    bind_params(&def.params[captured..], args, cx);
    // 具名函数看不到外面的闭包变量；闭包捕获外层，看得到。
    let saved = (!name.starts_with("anon$")).then(|| std::mem::take(&mut cx.binds));
    cx.depth += 1;
    let nodes = walk_block(&def.body, cx);
    cx.depth -= 1;
    if let Some(saved) = saved {
        cx.binds = saved;
    }
    cx.vars.truncate(mark);
    cx.stack.remove(name);
    nodes
}

fn var_name(expr: &Expr) -> Option<&str> {
    match expr {
        E::Variable(v, ..) => Some(v.1.as_str()),
        _ => None,
    }
}

fn pieces_of<'c>(cx: &'c Cx<'_>, name: &str) -> Option<&'c Vec<Expr>> {
    cx.vars
        .iter()
        .rev()
        .find(|(n, _)| n == name)
        .map(|(_, pieces)| pieces)
}

fn rebind(cx: &mut Cx<'_>, name: &str, target: Option<String>) {
    if let Some(target) = target {
        if let Some(slot) = cx.binds.iter_mut().rev().find(|(n, _)| n == name) {
            slot.1 = target;
        } else {
            cx.binds.push((name.to_string(), target));
        }
    } else if let Some(at) = cx.binds.iter().rposition(|(n, _)| n == name) {
        cx.binds.remove(at);
    }
}

/// 这个表达式在编译期就能对上哪一个脚本函数（闭包或 `Fn("名字")`）。对不上就是运行时才知道。
fn fn_target(expr: &Expr, binds: &[(String, String)]) -> Option<String> {
    match expr {
        E::Variable(v, ..) => binds
            .iter()
            .rev()
            .find(|(n, _)| n == v.1.as_str())
            .map(|(_, target)| target.clone()),
        _ => closure_of(expr).map(|(name, _)| name),
    }
}

/// 闭包字面量对应的 anon 函数名，和它捕获了几个外层变量。
/// 捕获了变量的闭包编译成 `{ Share; curry(FnPtr, 捕获的变量…) }`，函数的参数表里捕获的排在前面。
fn closure_of(expr: &Expr) -> Option<(String, usize)> {
    match expr {
        E::DynamicConstant(value, _) => value
            .clone()
            .try_cast::<rhai::FnPtr>()
            .map(|ptr| (ptr.fn_name().to_string(), 0)),
        E::FnCall(call, _) if call.name.as_str() == "Fn" => call
            .args
            .first()
            .and_then(const_string)
            .map(|name| (name, 0)),
        E::FnCall(call, _) if call.name.as_str() == "curry" => {
            let (name, _) = closure_of(call.args.first()?)?;
            Some((name, call.args.len() - 1))
        }
        E::Stmt(block) => match block.statements().last()? {
            Stmt::Expr(inner) => closure_of(inner),
            _ => None,
        },
        _ => None,
    }
}

/// 形参绑上实参，好跟回字面量。实参就是同名变量的不绑：调用处那份本来就看得见，绑了反而自己指自己。
fn bind_params(params: &[String], args: &[&Expr], cx: &mut Cx<'_>) {
    for (i, param) in params.iter().enumerate() {
        match args.get(i) {
            Some(arg) if var_name(arg) == Some(param.as_str()) => {}
            Some(arg) => cx.vars.push((param.clone(), vec![(*arg).clone()])),
            // 没有实参（`.map` 的元素、入口没调用的函数）：遮住外层同名变量，写成 `{形参}`。
            None => cx.vars.push((param.clone(), Vec::new())),
        }
    }
}

/// `x.key = …` / `x["key"] = …` 的变量名和键。
fn patched_key(lhs: &Expr) -> Option<(&str, String)> {
    match lhs {
        E::Dot(bin, _, _) => match &bin.rhs {
            E::Property(prop, _) => Some((var_name(&bin.lhs)?, prop.2.to_string())),
            _ => None,
        },
        E::Index(bin, _, _) => Some((var_name(&bin.lhs)?, const_string(&bin.rhs)?)),
        _ => None,
    }
}

// ---- 子代理 ----

fn agent_spec(
    prompt: Option<&Expr>,
    opts: Option<&Expr>,
    line: Option<usize>,
    cx: &Cx<'_>,
) -> AgentSpec {
    let map = opts.and_then(|e| resolve_map(e, cx, 0));
    let patches = opts
        .and_then(var_name)
        .and_then(|name| cx.patches.get(name));
    // 后补的键盖掉字面量里的（`opts.model = …` 写在 `let opts = #{ … }` 之后）。
    let get = |key: &str| {
        patches
            .and_then(|list| list.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v))
            .or_else(|| map.and_then(|m| entry(m, key)))
    };
    let text = |key: &str| get(key).map(|e| tpl(e, cx, 0)).filter(|s| !s.is_empty());
    AgentSpec {
        label: text("label").map(|s| clip(&s, 120)).unwrap_or_default(),
        title: text("title").map(|s| clip(&s, 200)),
        output: get("output_schema")
            .and_then(|e| resolve_map(e, cx, 0))
            .and_then(|m| entry(m, "title"))
            .and_then(const_string),
        mode: text("capability_mode"),
        model: text("model"),
        effort: text("effort"),
        phase: text("phase"),
        role: text("agent_type"),
        prompt: prompt
            .or_else(|| get("prompt"))
            .map(|e| clip(&tpl(e, cx, 0), MAX_PROMPT))
            .unwrap_or_default(),
        schema: get("output_schema")
            .map(|e| schema_of(e, cx, 0))
            .unwrap_or_default(),
        over: Vec::new(),
        line,
    }
}

/// 一项并行任务：`#{ prompt, label, … }`、绑着它的变量，或返回这样一张表的脚本函数（`job("a", p)`）。
/// 不像任务的（没有 prompt 也没有 label）不算。
fn job_spec(item: &Expr, line: Option<usize>, cx: &mut Cx<'_>) -> Option<AgentSpec> {
    let line = line.or(item.position().line());
    if let E::FnCall(call, _) = item {
        let fns = cx.fns;
        if let Some(def) = fns.iter().find(|f| f.name == call.name.as_str()) {
            let args: Vec<&Expr> = call.args.iter().collect();
            return built_job(def, &args, line, cx);
        }
    }
    let map = resolve_map(item, cx, 0)?;
    if entry(map, "prompt").is_none() && entry(map, "label").is_none() {
        return None;
    }
    Some(agent_spec(None, Some(item), line, cx))
}

/// 脚本函数（或 `.map` 的闭包）最后交回的那张任务表，形参绑上实参再读。
fn built_job(
    def: &FnDef,
    args: &[&Expr],
    line: Option<usize>,
    cx: &mut Cx<'_>,
) -> Option<AgentSpec> {
    let map = returned_map(&def.body)?;
    if entry(map_entries(map)?, "prompt").is_none() && entry(map_entries(map)?, "label").is_none() {
        return None;
    }
    let mark = cx.vars.len();
    bind_params(&def.params, args, cx);
    let spec = agent_spec(None, Some(map), line, cx);
    cx.vars.truncate(mark);
    Some(spec)
}

/// 函数体最后交回的 map 字面量：`#{ … }`、`return #{ … }`，或最后写的变量名、它在函数里 `let` 的那张表。
fn returned_map(body: &rhai::StmtBlock) -> Option<&Expr> {
    let last: &Expr = match body.statements().last()? {
        Stmt::Expr(expr) => expr,
        Stmt::Return(Some(expr), options, _) if !options.contains(ASTFlags::BREAK) => expr,
        _ => return None,
    };
    match last {
        E::Map(..) => Some(last),
        E::Variable(..) => {
            let name = var_name(last)?;
            body.statements().iter().rev().find_map(|stmt| match stmt {
                Stmt::Var(boxed, _, _)
                    if boxed.0.as_str() == name && matches!(boxed.1, E::Map(..)) =>
                {
                    Some(&boxed.1)
                }
                _ => None,
            })
        }
        _ => None,
    }
}

/// 方法链末尾的那次调用和它的接收者：`args.files.map(f)` 在语法树里是右结合的
/// `Dot(args, Dot(files, map(f)))`，接收者要一路拼回 `args.files`。
fn tail_call(expr: &Expr) -> Option<(String, &FnCallExpr, rhai::Position)> {
    let E::Dot(bin, _, _) = expr else {
        return None;
    };
    match &bin.rhs {
        E::MethodCall(call, pos) => Some((expr_text(&bin.lhs), call, *pos)),
        E::Dot(..) => {
            let (rest, call, pos) = tail_call(&bin.rhs)?;
            Some((format!("{}.{rest}", expr_text(&bin.lhs)), call, pos))
        }
        _ => None,
    }
}

fn map_entries(expr: &Expr) -> Option<&[(Ident, Expr)]> {
    match expr {
        E::Map(map, _) => Some(&map.0[..]),
        _ => None,
    }
}

fn jobs_of(expr: &Expr, cx: &mut Cx<'_>) -> Vec<AgentSpec> {
    match expr {
        E::Array(items, _) => items
            .iter()
            .filter_map(|item| job_spec(item, item.position().line(), cx))
            .collect(),
        // `files.map(|f| #{ … })`：闭包就是那层循环。
        E::Dot(..) => match tail_call(expr) {
            Some((receiver, call, pos)) if call.name.as_str() == "map" => {
                let Some((name, captured)) = call.args.first().and_then(closure_of) else {
                    return Vec::new();
                };
                let fns = cx.fns;
                let Some(def) = fns.iter().find(|f| f.name == name) else {
                    return Vec::new();
                };
                // 捕获的变量排在形参前面：它们在调用处同名可见，不用绑。
                let Some(element) = def.params.get(captured) else {
                    return Vec::new();
                };
                let over = Lap {
                    hint: format!("for {element} in {receiver}"),
                    note: note_at(&cx.lines, pos.line()),
                };
                let args: Vec<&Expr> = Vec::new();
                let sub = FnDef {
                    name: def.name.clone(),
                    params: def.params[captured..].to_vec(),
                    body: def.body.clone(),
                };
                built_job(&sub, &args, pos.line(), cx)
                    .map(|mut spec| {
                        spec.over = vec![over];
                        vec![spec]
                    })
                    .unwrap_or_default()
            }
            _ => Vec::new(),
        },
        _ => var_name(expr)
            .and_then(|name| cx.jobs.get(name))
            .cloned()
            .unwrap_or_default(),
    }
}

/// `let jobs = [ … ]` / `jobs = other` / `jobs = files.map(…)`：任务表从这里重新算。
fn seed_jobs(name: &str, value: &Expr, cx: &mut Cx<'_>) {
    let specs = match value {
        E::Array(..) | E::Dot(..) => Some(jobs_of(value, cx))
            .filter(|specs| matches!(value, E::Array(..)) || !specs.is_empty()),
        E::Variable(..) => var_name(value).and_then(|other| cx.jobs.get(other).cloned()),
        _ => None,
    };
    match specs {
        Some(specs) => {
            cx.jobs.insert(name.to_string(), specs);
            cx.job_depth.insert(name.to_string(), cx.loops.len());
        }
        None => {
            cx.jobs.remove(name);
        }
    }
}

/// 往任务表 `list` 里加：一项任务，或一批（数组字面量 / 另一张任务表）。
fn add_jobs(list: &str, item: &Expr, line: Option<usize>, cx: &mut Cx<'_>) {
    let mut specs = match item {
        E::Array(..) => jobs_of(item, cx),
        E::Variable(..) if var_name(item).is_some_and(|name| cx.jobs.contains_key(name)) => {
            jobs_of(item, cx)
        }
        _ => job_spec(item, line, cx).into_iter().collect(),
    };
    if specs.is_empty() {
        return;
    }
    let depth = cx
        .job_depth
        .get(list)
        .copied()
        .unwrap_or(0)
        .min(cx.loops.len());
    for spec in &mut specs {
        let mut over = cx.loops[depth..].to_vec();
        over.append(&mut spec.over);
        spec.over = over;
    }
    cx.jobs.entry(list.to_string()).or_default().extend(specs);
}

fn finish(value: Option<&Expr>, cx: &Cx<'_>) -> Kind {
    let Some(value) = value else {
        return Kind::Finish {
            status: Vec::new(),
            keys: Vec::new(),
            text: String::new(),
        };
    };
    if let Some(map) = resolve_map(value, cx, 0) {
        return Kind::Finish {
            status: entry(map, "status")
                .map(|e| alternatives(e, cx))
                .unwrap_or_default(),
            keys: map.iter().map(|(k, _)| k.as_str().to_string()).collect(),
            text: String::new(),
        };
    }
    Kind::Finish {
        status: Vec::new(),
        keys: Vec::new(),
        text: clip(&tpl(value, cx, 0), 400),
    }
}

// ---- output_schema ----

fn schema_of(expr: &Expr, cx: &Cx<'_>, depth: usize) -> Vec<Field> {
    let Some(map) = resolve_map(expr, cx, depth) else {
        return Vec::new();
    };
    let required = strings_in(entry(map, "required"));
    let Some(props) = entry(map, "properties").and_then(|e| resolve_map(e, cx, depth)) else {
        return Vec::new();
    };
    props
        .iter()
        .map(|(key, value)| {
            let name = key.as_str();
            field_of(name, value, required.iter().any(|r| r == name), cx, depth)
        })
        .collect()
}

fn field_of(name: &str, expr: &Expr, required: bool, cx: &Cx<'_>, depth: usize) -> Field {
    let map = resolve_map(expr, cx, depth);
    let get = |key: &str| map.and_then(|m| entry(m, key));
    let mut ty = get("type")
        .and_then(const_string)
        .unwrap_or_else(|| "any".into());
    let mut fields = Vec::new();
    if ty == "array" {
        if let Some(items) = get("items").and_then(|e| resolve_map(e, cx, depth + 1)) {
            let item = entry(items, "type")
                .and_then(const_string)
                .unwrap_or_else(|| "any".into());
            fields = prop_names(items, cx, depth + 1);
            ty = format!("{item}[]");
        }
    } else if ty == "object" {
        if let Some(map) = map {
            fields = prop_names(map, cx, depth + 1);
        }
    }
    Field {
        name: name.to_string(),
        title: get("title").and_then(const_string),
        ty,
        required,
        description: get("description")
            .and_then(const_string)
            .unwrap_or_default(),
        values: strings_in(get("enum")),
        fields,
    }
}

fn prop_names(map: &[(Ident, Expr)], cx: &Cx<'_>, depth: usize) -> Vec<String> {
    entry(map, "properties")
        .and_then(|e| resolve_map(e, cx, depth))
        .map(|props| props.iter().map(|(k, _)| k.as_str().to_string()).collect())
        .unwrap_or_default()
}

fn strings_in(expr: Option<&Expr>) -> Vec<String> {
    match expr {
        Some(E::Array(items, _)) => items.iter().filter_map(const_string).collect(),
        _ => Vec::new(),
    }
}

fn entry<'m>(map: &'m [(Ident, Expr)], key: &str) -> Option<&'m Expr> {
    map.iter().find(|(k, _)| k.as_str() == key).map(|(_, v)| v)
}

/// map 字面量，或最后一次绑着 map 字面量的变量。
fn resolve_map<'e>(expr: &'e Expr, cx: &'e Cx<'_>, depth: usize) -> Option<&'e [(Ident, Expr)]> {
    match expr {
        E::Map(map, _) => Some(&map.0[..]),
        E::Variable(..) if depth < MAX_DEPTH => {
            let pieces = pieces_of(cx, var_name(expr)?)?;
            resolve_map(pieces.last()?, cx, depth + 1)
        }
        _ => None,
    }
}

// ---- 拼字符串 ----

/// 把拼字符串的表达式写回文字：字面量照抄，运行时才有的值写成 `{表达式}`。
/// 变量是拼出来的字符串时跟进去（`p += …` 每一段都算，分支里接的也算）。
fn tpl(expr: &Expr, cx: &Cx<'_>, depth: usize) -> String {
    match expr {
        E::StringConstant(s, _) => s.to_string(),
        E::InterpolatedString(parts, _) => parts
            .iter()
            .map(|part| match part {
                E::StringConstant(s, _) => s.to_string(),
                other => hole(other),
            })
            .collect(),
        E::FnCall(call, _)
            if is_concat(call)
                && (stringy(&call.args[0], cx, depth) || stringy(&call.args[1], cx, depth)) =>
        {
            format!(
                "{}{}",
                tpl(&call.args[0], cx, depth),
                tpl(&call.args[1], cx, depth)
            )
        }
        E::Variable(..) if depth < MAX_DEPTH => {
            match var_name(expr).and_then(|name| pieces_of(cx, name)) {
                Some(pieces) if pieces.first().is_some_and(|p| stringy(p, cx, depth + 1)) => {
                    pieces.iter().map(|p| tpl(p, cx, depth + 1)).collect()
                }
                // 只绑着另一个变量 / 字段的（多半是函数参数）：写那个表达式，比写形参名有用。
                Some(pieces) if pieces.len() == 1 && is_path(&pieces[0]) => {
                    tpl(&pieces[0], cx, depth + 1)
                }
                _ => hole(expr),
            }
        }
        E::Stmt(_) => {
            let alts = alternatives(expr, cx);
            if alts.len() >= 2 {
                alts.join(" / ")
            } else {
                hole(expr)
            }
        }
        _ => hole(expr),
    }
}

fn is_concat(call: &FnCallExpr) -> bool {
    call.is_operator_call() && call.args.len() == 2 && op_name(call) == "+"
}

fn stringy(expr: &Expr, cx: &Cx<'_>, depth: usize) -> bool {
    match expr {
        E::StringConstant(..) | E::InterpolatedString(..) => true,
        E::FnCall(call, _) if is_concat(call) => {
            stringy(&call.args[0], cx, depth) || stringy(&call.args[1], cx, depth)
        }
        E::Variable(..) if depth < MAX_DEPTH => var_name(expr)
            .and_then(|name| pieces_of(cx, name))
            .and_then(|pieces| pieces.first())
            .is_some_and(|p| stringy(p, cx, depth + 1)),
        _ => false,
    }
}

fn is_path(expr: &Expr) -> bool {
    matches!(
        expr,
        E::Variable(..) | E::Property(..) | E::Dot(..) | E::Index(..)
    )
}

/// `{表达式}`。末尾的 `.to_string()` 只是为了拼字符串，不写。
fn hole(expr: &Expr) -> String {
    let text = expr_text(expr);
    let inner = text.strip_suffix(".to_string()").unwrap_or(&text);
    format!("{{{inner}}}")
}

/// 表达式可能是哪几个字符串字面量：字面量本身、`if` 表达式的各支、变量各处赋过的值。
fn alternatives(expr: &Expr, cx: &Cx<'_>) -> Vec<String> {
    let mut out = Vec::new();
    collect_alts(expr, cx, 0, &mut out);
    out
}

fn collect_alts(expr: &Expr, cx: &Cx<'_>, depth: usize, out: &mut Vec<String>) {
    match expr {
        E::StringConstant(s, _) => {
            if !out.iter().any(|o| o == s.as_str()) {
                out.push(s.to_string());
            }
        }
        E::Stmt(block) => block
            .statements()
            .iter()
            .for_each(|stmt| stmt_alts(stmt, cx, depth, out)),
        E::Variable(..) if depth < MAX_DEPTH => {
            if let Some(values) = var_name(expr).and_then(|name| cx.assigned.get(name)) {
                for value in values {
                    collect_alts(value, cx, depth + 1, out);
                }
            }
        }
        _ => {}
    }
}

fn stmt_alts(stmt: &Stmt, cx: &Cx<'_>, depth: usize, out: &mut Vec<String>) {
    match stmt {
        Stmt::Expr(expr) => collect_alts(expr, cx, depth, out),
        Stmt::If(flow, _) => {
            for stmt in flow
                .body
                .statements()
                .iter()
                .chain(flow.branch.statements())
            {
                stmt_alts(stmt, cx, depth, out);
            }
        }
        Stmt::Block(block) => block
            .statements()
            .iter()
            .for_each(|stmt| stmt_alts(stmt, cx, depth, out)),
        _ => {}
    }
}

// ---- JSON ----

fn nodes_json(nodes: &[Node]) -> Value {
    Value::Array(nodes.iter().map(node_json).collect())
}

fn node_json(node: &Node) -> Value {
    let mut value = match &node.kind {
        Kind::Phase(title) => json!({ "type": "phase", "title": title }),
        Kind::Agent(spec) => json!({ "type": "agent", "agent": spec_json(spec) }),
        Kind::Parallel { source, agents } => json!({
            "type": "parallel",
            "source": source,
            "agents": agents.iter().map(spec_json).collect::<Vec<_>>(),
        }),
        Kind::Gate {
            pause,
            kind,
            message,
        } => json!({
            "type": "gate",
            "gate": if *pause { "pause" } else { "await" },
            "kind": kind,
            "message": message,
        }),
        Kind::Finish { status, keys, text } => {
            json!({ "type": "finish", "status": status, "keys": keys, "text": text })
        }
        Kind::Stop { how, text } => json!({ "type": "stop", "how": how, "text": text }),
        Kind::File { write, name } => json!({
            "type": "file",
            "op": if *write { "write" } else { "read" },
            "name": name,
        }),
        Kind::Log(text) => json!({ "type": "log", "text": text }),
        Kind::Branch { cond, yes, no } => json!({
            "type": "branch",
            "cond": cond,
            "yes": nodes_json(yes),
            "no": nodes_json(no),
        }),
        Kind::Switch { subject, arms } => json!({
            "type": "switch",
            "subject": subject,
            "arms": arms
                .iter()
                .map(|(label, body)| json!({ "label": label, "body": nodes_json(body) }))
                .collect::<Vec<_>>(),
        }),
        Kind::Loop { hint, body } => {
            json!({ "type": "loop", "hint": hint, "body": nodes_json(body) })
        }
        Kind::Try { body, catch } => json!({
            "type": "try",
            "body": nodes_json(body),
            "catch": nodes_json(catch),
        }),
        Kind::Group { title, body } => {
            json!({ "type": "group", "title": title, "body": nodes_json(body) })
        }
    };
    value["line"] = json!(node.line);
    value["note"] = json!(node.note);
    value
}

fn spec_json(spec: &AgentSpec) -> Value {
    json!({
        "label": spec.label,
        "title": spec.title,
        "output": spec.output,
        "mode": spec.mode,
        "model": spec.model,
        "effort": spec.effort,
        "phase": spec.phase,
        "role": spec.role,
        "prompt": spec.prompt,
        "schema": spec.schema.iter().map(|f| json!({
            "name": f.name,
            "title": f.title,
            "type": f.ty,
            "required": f.required,
            "description": f.description,
            "values": f.values,
            "fields": f.fields,
        })).collect::<Vec<_>>(),
        "over": spec.over.iter().map(|l| &l.hint).collect::<Vec<_>>(),
        "overNotes": spec.over.iter().map(|l| &l.note).collect::<Vec<_>>(),
        "line": spec.line,
    })
}

// ---- 缺哪些说明 ----

/// 最多列这么多条，再多就只报个数。
const MAX_HINTS: usize = 16;

/// 界面要给人看、脚本里却没写的说明。不影响运行：缺了就显示通用说法或变量名。
pub(super) fn hints(ast: &AST, script: &str) -> Vec<String> {
    let nodes = flow_of(ast, script);
    let meta = meta_json(ast);
    let mut out = Vec::new();
    if meta["title"].as_str().is_none_or(|t| t.trim().is_empty()) {
        out.push("meta 没写 title（给人看的名字，如「代码审查」）：界面只能显示 name".to_string());
    }
    let mut seen = Seen::default();
    collect_hints(&nodes, &mut seen, &mut out);
    let declared: Vec<(&str, &str)> = meta["phases"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| Some((p["title"].as_str()?, p["detail"].as_str()?)))
        .collect();
    for (title, detail) in &declared {
        if !seen.phases.iter().any(|(t, _)| t == title) && !seen.templated {
            out.push(format!(
                "meta.phases 声明了「{title}」，脚本里没有 phase(\"{title}\")：这一步会一直显示成没走到"
            ));
        } else if detail.trim().is_empty() {
            out.push(format!("阶段「{title}」没写 detail（这一步做什么）"));
        }
    }
    for (title, line) in &seen.phases {
        if !declared.iter().any(|(t, _)| t == title) {
            out.push(format!(
                "{}phase(\"{title}\") 不在 meta.phases 里：起跑前看不到这一步",
                at_line(*line)
            ));
        }
    }
    if seen.phases.is_empty() && !seen.templated && seen.agents > 1 {
        out.push("没有 phase()：几个子代理会混在一起，看不出分几步".to_string());
    }
    if out.len() > MAX_HINTS {
        let more = out.len() - MAX_HINTS;
        out.truncate(MAX_HINTS);
        out.push(format!("还有 {more} 处"));
    }
    out
}

#[derive(Default)]
struct Seen {
    /// `phase()` 的标题和行号，按出现顺序，不重复。
    phases: Vec<(String, Option<usize>)>,
    /// 有标题是运行时才拼出来的 `phase()`：对不对得上声明说不准，不报。
    templated: bool,
    agents: usize,
    /// 报过的循环（一张任务表里几项共用同一层）。
    laps: HashSet<String>,
}

fn at_line(line: Option<usize>) -> String {
    line.map(|n| format!("第 {n} 行：")).unwrap_or_default()
}

fn collect_hints(nodes: &[Node], seen: &mut Seen, out: &mut Vec<String>) {
    for node in nodes {
        let at = at_line(node.line);
        let bare = node.note.is_none();
        match &node.kind {
            Kind::Phase(title) if title.contains('{') => seen.templated = true,
            Kind::Phase(title) => {
                if !seen.phases.iter().any(|(t, _)| t == title) {
                    seen.phases.push((title.clone(), node.line));
                }
            }
            Kind::Agent(spec) => agent_hints(std::slice::from_ref(&**spec), seen, out),
            Kind::Parallel { agents, .. } => agent_hints(agents, seen, out),
            Kind::Branch { cond, yes, no } => {
                // 停下时给用户看的那句话已经说清了原因。
                let told = [yes, no].iter().any(|side| {
                    matches!(side.last().map(|n| &n.kind), Some(Kind::Gate { message, .. }) if !message.is_empty())
                });
                if bare && !told {
                    out.push(format!(
                        "{at}if {} 没有 `// @flow` 说明：流程图上只会写「特定情况下」",
                        clip(cond, 60)
                    ));
                }
                collect_hints(yes, seen, out);
                collect_hints(no, seen, out);
            }
            Kind::Switch { subject, arms } => {
                if bare {
                    out.push(format!(
                        "{at}switch {} 没有 `// @flow` 说明（按什么分）",
                        clip(subject, 60)
                    ));
                }
                for (_, body) in arms {
                    collect_hints(body, seen, out);
                }
            }
            Kind::Loop { hint, body } => {
                if bare {
                    out.push(format!(
                        "{at}{} 没有 `// @flow` 说明（重复做什么）",
                        clip(hint, 60)
                    ));
                }
                collect_hints(body, seen, out);
            }
            Kind::Try { body, catch } => {
                if bare && !matters(catch) {
                    out.push(format!(
                        "{at}try 的 catch 没有 `// @flow` 说明（出错时怎么办）"
                    ));
                }
                collect_hints(body, seen, out);
                collect_hints(catch, seen, out);
            }
            Kind::Group { body, .. } => collect_hints(body, seen, out),
            _ => {}
        }
    }
}

fn agent_hints(specs: &[AgentSpec], seen: &mut Seen, out: &mut Vec<String>) {
    for spec in specs {
        seen.agents += 1;
        let at = at_line(spec.line);
        let mut missing = Vec::new();
        if spec.label.is_empty() {
            missing.push("label（它是谁）");
        }
        if spec.title.is_none() {
            missing.push("title（它在做什么）");
        }
        if !spec.schema.is_empty() && spec.output.is_none() {
            missing.push("output_schema 顶层的 title（交回的是什么）");
        }
        if !missing.is_empty() {
            let who = if spec.label.is_empty() {
                "子代理".to_string()
            } else {
                format!("子代理 {}", spec.label)
            };
            out.push(format!("{at}{who} 没写 {}", missing.join("、")));
        }
        for lap in spec.over.iter().filter(|l| l.note.is_none()) {
            if seen.laps.insert(lap.hint.clone()) {
                out.push(format!(
                    "{} 没有 `// @flow` 说明（每个什么派一个）",
                    clip(&lap.hint, 60)
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::outline_script;
    use serde_json::{json, Value};

    fn outline(script: &str) -> Value {
        outline_script(script).unwrap_or_else(|e| panic!("{e}"))
    }

    /// 一层节点的类型，按顺序。
    fn types(nodes: &Value) -> Vec<String> {
        nodes
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["type"].as_str().unwrap().to_string())
            .collect()
    }

    fn count(nodes: &Value) -> usize {
        nodes.as_array().map_or(0, |rows| {
            rows.iter()
                .map(|n| {
                    1 + ["yes", "no", "body", "catch"]
                        .iter()
                        .map(|k| count(&n[*k]))
                        .sum::<usize>()
                        + n["arms"]
                            .as_array()
                            .map_or(0, |arms| arms.iter().map(|a| count(&a["body"])).sum())
                })
                .sum()
        })
    }

    fn find<'v>(nodes: &'v Value, kind: &str, out: &mut Vec<&'v Value>) {
        for n in nodes.as_array().into_iter().flatten() {
            if n["type"] == kind {
                out.push(n);
            }
            for key in ["yes", "no", "body", "catch"] {
                find(&n[key], kind, out);
            }
            for arm in n["arms"].as_array().into_iter().flatten() {
                find(&arm["body"], kind, out);
            }
        }
    }

    fn all<'v>(value: &'v Value, kind: &str) -> Vec<&'v Value> {
        let mut out = Vec::new();
        find(&value["nodes"], kind, &mut out);
        out
    }

    #[test]
    fn data_shuffling_and_helpers_stay_out_of_the_graph() {
        let value = outline(
            r#"
            fn trimmed(s) {
                if type_of(s) == "string" { s.trim(); s } else { "" }
            }
            let items = [];
            for x in args.items {
                let t = trimmed(x);
                if t != "" { items.push(t); }
            }
            if items.len() > 3 { log("many"); }
            log("items: " + items.len().to_string());
            phase("Work");
            let r = agent("do it", #{ label: "worker" });
            while r == () { break; }
            complete(#{ status: "ok" });
            "#,
        );
        assert_eq!(
            types(&value["nodes"]),
            ["log", "phase", "agent", "finish"],
            "{}",
            value["nodes"]
        );
        assert_eq!(value["nodes"][0]["text"], "items: {items.len()}");
        assert_eq!(value["nodes"][2]["agent"]["label"], "worker");
        assert_eq!(value["nodes"][3]["status"][0], "ok");
    }

    #[test]
    fn parallel_links_back_to_jobs_pushed_in_a_loop() {
        let value = outline(
            r#"
            let schema = #{
                "type": "object",
                "properties": #{
                    "claims": #{
                        "type": "array",
                        "items": #{ "type": "object", "properties": #{ "claim": #{}, "source": #{} } },
                    },
                    "note": #{ "type": "string", "description": "free text" },
                },
                "required": ["claims"],
            };
            let jobs = [];
            let i = 0;
            for q in questions {
                let prompt = "Investigate " + json_encode(q) + " carefully.";
                jobs.push(#{
                    prompt: prompt,
                    label: "researcher-" + i.to_string(),
                    capability_mode: "read-only",
                    output_schema: schema,
                    phase: "Research",
                });
                i += 1;
            }
            let results = parallel(jobs);
            parallel([#{ prompt: "a", label: "left" }, #{ prompt: "b", label: "right" }]);
            "#,
        );
        assert_eq!(types(&value["nodes"]), ["parallel", "parallel"]);
        let job = &value["nodes"][0]["agents"][0];
        assert_eq!(value["nodes"][0]["source"], "jobs");
        assert_eq!(job["label"], "researcher-{i}");
        assert_eq!(job["over"], json!(["for q in questions"]));
        assert_eq!(job["prompt"], "Investigate {json_encode(q)} carefully.");
        assert_eq!(job["mode"], "read-only");
        assert_eq!(job["phase"], "Research");
        assert_eq!(job["schema"][0]["name"], "claims");
        assert_eq!(job["schema"][0]["type"], "object[]");
        assert_eq!(job["schema"][0]["required"], true);
        assert_eq!(job["schema"][0]["fields"][1], "source");
        assert_eq!(job["schema"][1]["description"], "free text");
        assert_eq!(job["schema"][1]["required"], false);
        let literal = &value["nodes"][1]["agents"];
        assert_eq!(literal[0]["label"], "left");
        assert_eq!(literal[1]["label"], "right");
        assert_eq!(literal[0]["over"], json!([]));
    }

    #[test]
    fn prompt_follows_every_plus_assign_and_nested_variables() {
        let value = outline(
            r#"
            let rule = "Read only. ";
            rule += "No writes.";
            let p = "Review " + json_encode(request) + ". ";
            if focus != "" {
                p += "Focus: " + focus + ". ";
            }
            p += rule;
            agent(p, #{ label: "reviewer", model: "fast" });
            "#,
        );
        let spec = &value["nodes"][0]["agent"];
        assert_eq!(
            spec["prompt"],
            "Review {json_encode(request)}. Focus: {focus}. Read only. No writes."
        );
        assert_eq!(spec["model"], "fast");
    }

    #[test]
    fn early_exits_keep_their_branch_and_status_values() {
        let value = outline(
            r#"
            if args == () {
                pause("verification", "missing query");
            }
            let found = agent("look", #{ label: "scout" });
            if found == () {
                let path = write_scratch_file("report.md", "none");
                complete(#{ path: path, status: "partial" });
            }
            let status = if found.ok { "verified" } else { "partial" };
            if found.late { status = "late"; }
            complete(#{ status: status, report: found });
            "#,
        );
        assert_eq!(
            types(&value["nodes"]),
            ["branch", "agent", "branch", "finish"]
        );
        let gate = &value["nodes"][0]["yes"][0];
        assert_eq!(gate["type"], "gate");
        assert_eq!(gate["gate"], "pause");
        assert_eq!(gate["kind"], "verification");
        assert_eq!(gate["message"], "missing query");
        let exit = &value["nodes"][2]["yes"];
        assert_eq!(types(exit), ["file", "finish"]);
        assert_eq!(exit[0]["name"], "report.md");
        let status: Vec<&str> = value["nodes"][3]["status"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s.as_str().unwrap())
            .collect();
        assert_eq!(status, ["verified", "partial", "late"]);
        assert_eq!(value["nodes"][3]["keys"][1], "report");
    }

    #[test]
    fn a_return_inside_a_function_is_not_an_exit() {
        let value = outline(
            r#"
            fn pick(v) {
                if v == "" { return "none"; }
                agent("use " + v, #{ label: "picker-" + v });
                v
            }
            pick(args.target);
            if args.stop { return; }
            throw "boom";
            "#,
        );
        assert_eq!(types(&value["nodes"]), ["agent", "branch", "stop"]);
        assert_eq!(value["nodes"][0]["agent"]["label"], "picker-{args.target}");
        assert_eq!(value["nodes"][1]["yes"][0]["how"], "return");
        assert_eq!(value["nodes"][2]["how"], "throw");
        assert_eq!(value["nodes"][2]["text"], "boom");
    }

    #[test]
    fn closures_switches_loops_and_uncalled_functions() {
        let value = outline(
            r#"
            fn later(target) { agent("later", #{ label: "late" }); }
            fn unused_helper(x) { x + 1 }
            let step = |target| { phase("Prep " + target); };
            step.call("a");
            (|t| { phase("Direct"); }).call(1);
            for q in qs { agent(q, #{ label: "one-by-one" }); }
            switch n {
                0..=2 => { phase("Low"); },
                _ => { log("nothing"); },
            }
            try { agent("x", #{ label: "guarded" }); } catch (e) { log("failed: " + e); }
            "#,
        );
        assert_eq!(
            types(&value["nodes"]),
            ["phase", "phase", "loop", "switch", "try", "group"],
            "{}",
            value["nodes"]
        );
        assert_eq!(value["nodes"][0]["title"], "Prep a");
        assert_eq!(value["nodes"][2]["hint"], "for q in qs");
        assert_eq!(value["nodes"][3]["arms"][0]["label"], "0..=2");
        assert_eq!(value["nodes"][4]["catch"][0]["text"], "failed: {e}");
        assert!(value["nodes"][5]["title"]
            .as_str()
            .unwrap()
            .contains("later"));
        assert!(!value.to_string().contains("unused_helper"));
    }

    /// 用户自己写的工作流常见的几种造任务法：函数造任务、`.map` 闭包（带捕获）、
    /// `append` / `+=`、两层循环投票、后补选项。都要连回 parallel，带上「每个什么」。
    #[test]
    fn user_written_job_builders_still_link_to_parallel() {
        let value = outline(
            r#"
            fn job(label, prompt) {
                let j = #{ label: label, prompt: prompt, capability_mode: "read-only" };
                j
            }
            let target = args.target;
            let checks = [];
            for f in args.files {
                checks.push(job("check:" + f, "检查 " + f));
            }
            parallel(checks);

            let reviews = args.files.map(|f| #{ prompt: "对照 " + target + " 审 " + f, label: "review:" + f });
            parallel(reviews);

            let votes = [];
            for item in items {
                for v in 0..3 {
                    votes += #{ prompt: "投票 " + item, label: "vote-" + item + "-" + v };
                }
            }
            votes.append([#{ prompt: "兜底", label: "tiebreak" }]);
            parallel(votes);

            let opts = #{ label: "fixer", capability_mode: "read-write" };
            if args.model != () { opts.model = args.model; }
            opts["agent_type"] = "explore";
            agent("修", opts);
            "#,
        );
        let nodes = &value["nodes"];
        assert_eq!(
            types(nodes),
            ["parallel", "parallel", "parallel", "agent"],
            "{nodes}"
        );
        let check = &nodes[0]["agents"][0];
        assert_eq!(check["label"], "check:{f}");
        assert_eq!(check["prompt"], "检查 {f}");
        assert_eq!(check["mode"], "read-only");
        assert_eq!(check["over"], json!(["for f in args.files"]));
        let review = &nodes[1]["agents"][0];
        assert_eq!(review["label"], "review:{f}");
        assert_eq!(review["prompt"], "对照 {args.target} 审 {f}");
        assert_eq!(review["over"], json!(["for f in args.files"]));
        let votes = &nodes[2]["agents"];
        assert_eq!(votes[0]["label"], "vote-{item}-{v}");
        assert_eq!(
            votes[0]["over"],
            json!(["for item in items", "for v in 0 .. 3"])
        );
        assert_eq!(votes[1]["label"], "tiebreak");
        assert_eq!(votes[1]["over"], json!([]));
        let fixer = &nodes[3]["agent"];
        assert_eq!(fixer["model"], "{args.model}");
        assert_eq!(fixer["role"], "explore");
        assert_eq!(fixer["mode"], "read-write");
    }

    /// switch 的取值语法树里只剩哈希：从原文读回来；捕获了外层变量的闭包 `.call()` 照样展开。
    #[test]
    fn switch_values_and_capturing_closures() {
        let value = outline(
            r#"
            let topic = args.topic;
            let draft = |style| { agent("按 " + style + " 写 " + topic, #{ label: "writer-" + style }); };
            switch args.mode {
                "bug" | "crash" => { agent("复现", #{ label: "reproducer" }); },
                "feature" if args.big => { draft.call("长文"); },
                "feature" =>
                    agent("草稿", #{ label: "designer" }),
                _ => { pause("user", "mode 不对"); }
            }
            "#,
        );
        let arms = &value["nodes"][0]["arms"];
        let labels: Vec<&str> = arms
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["label"].as_str().unwrap())
            .collect();
        assert_eq!(
            labels,
            [
                "\"bug\" | \"crash\"",
                "\"feature\"，若 args.big",
                "\"feature\"",
                "默认"
            ],
            "{arms}"
        );
        let writer = &arms[1]["body"][0]["agent"];
        assert_eq!(writer["label"], "writer-长文", "{arms}");
        assert_eq!(writer["prompt"], "按 长文 写 {args.topic}");
    }

    #[test]
    fn meta_carries_declared_phases() {
        let value = outline(
            r#"
            let meta = #{
                name: "demo",
                description: "d",
                phases: [#{ title: "Scan", detail: "look around" }, #{ title: "Fix" }],
            };
            phase("Scan");
            "#,
        );
        assert_eq!(value["meta"]["name"], "demo");
        assert_eq!(value["meta"]["phases"][0]["detail"], "look around");
        assert_eq!(value["meta"]["phases"][1]["title"], "Fix");
        assert_eq!(value["meta"]["phases"][1]["detail"], "");
        assert!(outline("phase(\"x\");")["meta"].is_null());
    }

    /// 给人看的说明都从脚本里读：`// @flow`（行尾或上一行）、`title`、schema 的 `title`。
    #[test]
    fn display_notes_come_from_the_script() {
        let value = outline(
            r#"
            let meta = #{ name: "demo", title: "演示", description: "d", examples: ["/demo a"] };
            let schema = #{ "title": "清单", "type": "object",
                "properties": #{ "items": #{ "title": "条目", "type": "array" } } };
            // 写给开发者看的话，不该出现在图上。
            if args == () { pause("user", "x"); }
            // @flow 没有要做的
            if args.items.len() == 0 { complete("空"); }
            if args.a == 1
                && args.b == 2 { // @flow: 两个条件都满足
                agent("a", #{ label: "甲", title: "先看一遍", output_schema: schema });
            } else if args.c { // @flow 另一种情况
                agent("b", #{ label: "乙" });
            }
            let jobs = [];
            for f in args.files { // @flow 每个文件
                jobs.push(#{ prompt: f, label: "看-" + f, title: "看 " + f });
            }
            parallel(jobs);
            for round in 0..3 { // @flow 最多三轮
                agent("again", #{ label: "丙" });
            }
            try {
                agent("c", #{ label: "丁" });
            } catch (e) { // @flow 跳过，接着往下
                log("失败：" + e);
            }
            complete(#{ status: "ok" }); // @flow 都做完了
            "#,
        );
        assert_eq!(value["meta"]["title"], "演示");
        assert_eq!(value["meta"]["examples"], json!(["/demo a"]));
        let nodes = &value["nodes"];
        assert_eq!(
            types(nodes),
            ["branch", "branch", "branch", "parallel", "loop", "try", "finish"]
        );
        assert!(nodes[0]["note"].is_null(), "普通注释不读：{}", nodes[0]);
        assert_eq!(nodes[1]["note"], "没有要做的");
        assert!(
            nodes[1]["yes"][0]["note"].is_null(),
            "同一行的说明只给外层：{}",
            nodes[1]
        );
        assert_eq!(nodes[2]["note"], "两个条件都满足", "条件折行也认");
        let first = &nodes[2]["yes"][0]["agent"];
        assert_eq!(first["title"], "先看一遍");
        assert_eq!(first["output"], "清单");
        assert_eq!(first["schema"][0]["title"], "条目");
        assert_eq!(nodes[2]["no"][0]["note"], "另一种情况");
        let job = &nodes[3]["agents"][0];
        assert_eq!(job["title"], "看 {f}");
        assert_eq!(job["over"], json!(["for f in args.files"]));
        assert_eq!(job["overNotes"], json!(["每个文件"]));
        assert_eq!(nodes[4]["note"], "最多三轮");
        assert_eq!(nodes[5]["note"], "跳过，接着往下");
        assert_eq!(nodes[6]["note"], "都做完了");
    }

    /// 回归：整块写在一行里，行尾那句说明只给外层。`switch` 漏过，臂里的 complete 跟着带上，
    /// 图上这一步的结局就写成了「按档位分」。四种块一起守。
    #[test]
    fn a_one_line_block_keeps_its_note_to_itself() {
        for (script, kind, side) in [
            (r#"if a { complete("x"); } // @flow 说明"#, "branch", "yes"),
            (
                r#"for x in xs { complete(x); } // @flow 说明"#,
                "loop",
                "body",
            ),
            (
                r#"try { complete("x"); } catch { complete("y"); } // @flow 说明"#,
                "try",
                "body",
            ),
            (
                r#"switch a { 1 => complete("x"), _ => pause("user", "y") } // @flow 说明"#,
                "switch",
                "arms",
            ),
        ] {
            let node = &outline(script)["nodes"][0];
            assert_eq!(node["type"], kind, "{node}");
            assert_eq!(node["note"], "说明", "{node}");
            let inner: Vec<&Value> = if side == "arms" {
                let arms = node["arms"].as_array().unwrap();
                assert_eq!(arms.len(), 2, "{node}");
                arms.iter().map(|arm| &arm["body"][0]).collect()
            } else {
                vec![&node[side][0]]
            };
            for step in inner {
                assert!(step["type"].is_string(), "{node}");
                assert!(step["note"].is_null(), "{kind} 里面那步不该带：{step}");
            }
        }
    }

    /// 没写说明的列出来、说清在哪一行；写齐了就一条都没有。
    #[test]
    fn hints_point_at_what_is_missing() {
        let bare = super::super::display_hints(
            r#"let meta = #{ name: "x", description: "d", phases: [#{ title: "Scan" }, #{ title: "Gone", detail: "d" }] };
phase("Scan");
let r = agent("a", #{ output_schema: #{ "type": "object", "properties": #{ "n": #{} } } });
if r == () { complete("none"); }
let jobs = [];
for f in r.files { jobs.push(#{ prompt: f, label: "看-" + f, title: f }); }
parallel(jobs);
phase("Fix");
complete("ok");"#,
        )
        .unwrap();
        let has = |line: &str, word: &str| {
            assert!(
                bare.iter().any(|h| h.contains(line) && h.contains(word)),
                "没提到 {line} / {word}：{bare:#?}"
            );
        };
        has("meta", "title");
        has("Scan", "detail");
        has("Gone", "没走到");
        has("第 8 行", "不在 meta.phases");
        has("第 3 行", "output_schema 顶层的 title");
        has("第 4 行", "@flow");
        has("for f in r.files", "@flow");
        assert_eq!(bare.len(), 7, "{bare:#?}");

        let told = super::super::display_hints(
            r#"let meta = #{ name: "x", title: "例子", description: "d", phases: [#{ title: "看", detail: "看一遍" }] };
if args == () { pause("user", "请给参数"); }
phase("看");
let r = agent("a", #{ label: "甲", title: "看一遍" });
if r == () { // @flow 没结果
    complete("none");
}
complete("ok");"#,
        )
        .unwrap();
        assert!(told.is_empty(), "{told:#?}");
    }

    /// 内置的两份是样板：说明必须写齐。
    #[test]
    fn builtin_workflows_need_no_hints() {
        for script in [
            include_str!("../../dock-spine/src/tools/workflow/workflows/deep_research.rhai"),
            include_str!("../../dock-spine/src/tools/workflow/workflows/code_review.rhai"),
        ] {
            let hints = super::super::display_hints(script).unwrap();
            assert!(hints.is_empty(), "{hints:#?}");
        }
    }

    /// 手册教别人写，自己的例子先得写对：能解析、说明一条不缺。
    #[test]
    fn the_authoring_guide_practises_what_it_preaches() {
        let guide = include_str!(
            "../../dock-spine/src/tools/skills/builtin/dock-harness/references/workflows.md"
        );
        let examples: Vec<&str> = guide
            .split("```rhai\n")
            .skip(1)
            .filter_map(|rest| rest.split("\n```").next())
            .filter(|code| code.starts_with("let meta"))
            .collect();
        assert_eq!(examples.len(), 2, "手册里的完整例子");
        for example in examples {
            let hints =
                super::super::display_hints(example).unwrap_or_else(|e| panic!("{e}\n{example}"));
            assert!(hints.is_empty(), "{hints:#?}");
        }
    }

    /// 调试构建的默认深度盖不住内置脚本，这里直接编那两份。图要小、agent 流程要全。
    /// 样本就是 dock-spine 随产品发的内置工作流（跨 crate 读源文件，只在测试里）。
    /// `OUTLINE_DIR` 有值时把两份大纲写到那个目录，给界面的无头检查用。
    #[test]
    fn builtin_workflows_outline() {
        let deep = outline(include_str!(
            "../../dock-spine/src/tools/workflow/workflows/deep_research.rhai"
        ));
        let phases: Vec<&Value> = all(&deep, "phase");
        let titles: Vec<&str> = phases
            .iter()
            .map(|p| p["title"].as_str().unwrap())
            .collect();
        assert_eq!(titles, ["拆问题", "调研", "核实", "报告"]);
        assert!(count(&deep["nodes"]) < 40, "节点太多：{}", deep["nodes"]);

        let agents = all(&deep, "agent");
        let labels: Vec<&str> = agents
            .iter()
            .map(|a| a["agent"]["label"].as_str().unwrap())
            .collect();
        assert_eq!(labels, ["规划员", "撰稿员"]);
        assert!(agents[0]["agent"]["prompt"]
            .as_str()
            .unwrap()
            .contains("independent questions"));
        assert_eq!(agents[0]["agent"]["schema"][0]["type"], "string[]");

        let fanouts = all(&deep, "parallel");
        let fanned: Vec<(&str, &str)> = fanouts
            .iter()
            .map(|p| {
                let job = &p["agents"][0];
                (
                    job["label"].as_str().unwrap(),
                    job["over"][0].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            fanned,
            [
                ("调研员-{i + 1}", "for q in questions"),
                (
                    "核实员-{verifier_idx + 1}",
                    "for shard_claims in verifier_claims"
                ),
            ]
        );
        assert_eq!(fanouts[0]["agents"][0]["schema"][0]["name"], "claims");

        // 没问题可查要暂停；没有候选结论 / 一条都没核实要提前结束。
        assert_eq!(all(&deep, "gate").len(), 2);
        let finishes = all(&deep, "finish");
        assert_eq!(finishes.len(), 3);
        let last = finishes.last().unwrap()["status"].to_string();
        assert!(
            last.contains("partial") && last.contains("verified"),
            "{last}"
        );
        assert!(!deep["nodes"].to_string().contains("type_of(s)"));
        assert_eq!(deep["meta"]["phases"][0]["title"], "拆问题");

        let review = outline(include_str!(
            "../../dock-spine/src/tools/workflow/workflows/code_review.rhai"
        ));
        let review_agents: Vec<&str> = all(&review, "agent")
            .iter()
            .map(|a| a["agent"]["label"].as_str().unwrap())
            .collect();
        assert_eq!(review_agents, ["审查员", "核实员"]);
        let reviewer = &all(&review, "agent")[0]["agent"];
        assert!(reviewer["prompt"]
            .as_str()
            .unwrap()
            .contains("Use read-only commands only"));
        let findings = reviewer["schema"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["name"] == "findings")
            .expect("findings 字段");
        assert_eq!(findings["type"], "object[]");
        assert!(
            count(&review["nodes"]) < 30,
            "节点太多：{}",
            review["nodes"]
        );

        if let Ok(dir) = std::env::var("OUTLINE_DIR") {
            for (name, value) in [("deep-research", &deep), ("code-review", &review)] {
                let path = std::path::Path::new(&dir).join(format!("{name}.json"));
                std::fs::write(&path, serde_json::to_vec_pretty(value).expect("序列化"))
                    .unwrap_or_else(|e| panic!("写 {}：{e}", path.display()));
            }
        }
    }
}
