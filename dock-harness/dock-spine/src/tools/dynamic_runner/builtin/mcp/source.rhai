// MCP 工具清单与服务器 instructions（Dock 自带，docs/HARNESS-POLICY.md、docs/tools/mcp.md）。
// 原料在 host.view("mcp")：servers = 已启用、已连上、这一页的预设准用的服务器（按配置先后），
// 各带启用的工具公名（排好序）；instructions = 给了 instructions 的服务器，各带正文（标签已
// 转义）和 searched（这一页模型看得到的 search_tool 结果命中过它）。
//
// 工具清单（只给主会话：第 1 页和各分页；子代理要用 MCP 自己 search_tool）只发变了的部分：
//   历史里还没有完整的一份（新会话、压缩之后、撤回到它之前）→ 发完整的 <mcp_servers>（前导）
//   有了 → 拿「最近一份完整的 + 之后的增量」还原模型眼里的清单，和现在的比，只发一条
//           <mcp_servers_update>：新连上的服务器（列全部工具）、工具增删、不在了的服务器
//   增量不比完整的一份短（清单本来就小、整批换掉）→ 在尾部追加完整的一份，它盖住之前的
//   全部断开也发增量：模型不会再拿着过期的清单去调
//
// instructions（任何会话，子代理也搜）：清单只列名字，全文等 search_tool 命中那台服务器才给。
// 命中过、模型看得到的历史里还没有那台的 <mcp-server-instructions> 就补，放尾部——这一步的
// 工具结果之后、下一次采样之前；同一步命中几台合成一条。压缩掉了，下次命中再补。
//
// 还原只看模型看得到的历史（host.history）：压缩、/resume、撤回之后跟着变，插件自己不记状态。
const FULL_OPEN = "<system-reminder>\n<mcp_servers>";
const DELTA_OPEN = "<system-reminder>\n<mcp_servers_update>";
const DELTA_LEAD = "MCP tools changed since the last list; only the changes are shown, everything else is unchanged.";

// `## 名字 (…)` → #{ name, tag }（tag 是括号里那段）；别的行是 ()。
fn heading(line) {
    if !line.starts_with("## ") || !line.ends_with(")") {
        return ();
    }
    let open = -1;
    let at = line.index_of(" (");
    while at >= 0 {
        open = at;
        at = line.index_of(" (", at + 1);
    }
    if open <= 3 {
        return ();
    }
    #{
        name: line.sub_string(3, open - 3),
        tag: line.sub_string(open + 2, line.len() - open - 3),
    }
}

// 「- 工具公名」那一行里的名字；别的行是 ""。
fn item(line) {
    if !line.starts_with("- ") {
        return "";
    }
    let name = line.sub_string(2);
    name.trim();
    name
}

// 一份完整的清单 → #{ 服务器名: [工具公名…] }。
fn parse_full(text) {
    let state = #{};
    let current = "";
    for line in text.split("\n") {
        let h = heading(line);
        if h != () {
            current = h.name;
            state[current] = [];
            continue;
        }
        let tool = item(line);
        if current != "" && tool != "" {
            let list = state[current];
            list.push(tool);
            state[current] = list;
        }
    }
    state
}

// 把一条增量叠到还原出来的清单上：「## 名字 (unavailable)」整台去掉，
// 别的小节下面「Added:」「Removed:」后面的工具加上 / 去掉。
fn apply_delta(state, text) {
    let current = "";
    let mode = "";
    for line in text.split("\n") {
        let h = heading(line);
        if h != () {
            mode = "";
            if h.tag == "unavailable" {
                state.remove(h.name);
                current = "";
            } else {
                current = h.name;
                if !(current in state) {
                    state[current] = [];
                }
            }
            continue;
        }
        if line == "Added:" {
            mode = "add";
            continue;
        }
        if line == "Removed:" {
            mode = "del";
            continue;
        }
        let tool = item(line);
        if current == "" || tool == "" {
            continue;
        }
        let list = state[current];
        if mode == "add" && !(tool in list) {
            list.push(tool);
        } else if mode == "del" {
            list = list.filter(|t| t != tool);
        }
        state[current] = list;
    }
    state
}

// 还原出来的清单和现在的比，变了的服务器写成增量正文；没变是 ""。
fn delta_lines(known, servers) {
    let out = "";
    let present = [];
    for s in servers {
        present.push(s.name);
        let fresh = !(s.name in known);
        let before = if fresh { [] } else { known[s.name] };
        let cur = s.tools;
        let added = cur.filter(|t| !(t in before));
        let removed = before.filter(|t| !(t in cur));
        if !fresh && added.is_empty() && removed.is_empty() {
            continue;
        }
        out += "\n## " + s.name + " (" + cur.len() + " tools)\n";
        if !added.is_empty() {
            out += "Added:\n";
            for t in added {
                out += "- " + t + "\n";
            }
        }
        if !removed.is_empty() {
            out += "Removed:\n";
            for t in removed {
                out += "- " + t + "\n";
            }
        }
    }
    for name in known.keys() {
        if !(name in present) {
            out += "\n## " + name + " (unavailable)\nAll tools from this server are gone.\n";
        }
    }
    out
}

// 完整的一份：每台服务器一个小节，逐行列出全部工具公名。
fn render_full(servers) {
    let out = "<system-reminder>\n<mcp_servers>\n";
    for s in servers {
        out += "\n## " + s.name + " (" + s.tools.len() + " tools)\n\nAvailable tools:\n";
        for t in s.tools {
            out += "- " + t + "\n";
        }
    }
    out + "\n</mcp_servers>\n</system-reminder>"
}

fn catalog(place, body) {
    #{ id: "mcp.catalog", place: place, order: 15, refresh: "every", body: body }
}

// 这一页的工具清单该发的那一条；不用发是 ()。`history` 是模型看得到的清单（完整的和增量）。
// 脚本函数看不到顶层常量，标记作参数传进来。
fn catalog_item(servers, full_open, delta_open, lead, history) {
    let last = -1;
    for (text, i) in history {
        if text.starts_with(full_open) { last = i; }
    }
    // 还没有完整的一份：发一份，放前导（新会话排在第一条用户消息之前，跨会话命中前缀缓存）。
    if last < 0 {
        if servers.is_empty() { return (); }
        return catalog("preamble", render_full(servers));
    }
    let known = parse_full(history[last]);
    for i in (last + 1)..history.len() {
        if history[i].starts_with(delta_open) {
            known = apply_delta(known, history[i]);
        }
    }
    let changed = delta_lines(known, servers);
    if changed == "" { return (); }
    let delta = delta_open + "\n" + lead + "\n" + changed + "</mcp_servers_update>\n</system-reminder>";
    // 换一份完整的也追加在尾部：插到前面会排到之前的增量前头，还原就错了。
    if !servers.is_empty() {
        let full = render_full(servers);
        if full.len() <= delta.len() { return catalog("tail", full); }
    }
    catalog("tail", delta)
}

// 历史里已经给过全文的服务器：`<mcp-server-instructions server="…">` 里的名字。
fn given_servers(texts) {
    let open = "<mcp-server-instructions server=\"";
    let given = #{};
    for text in texts {
        let at = text.index_of(open);
        while at >= 0 {
            let from = at + open.len();
            let end = text.index_of("\"", from);
            if end < 0 { break; }
            let name = text.sub_string(from, end - from);
            name.replace("&quot;", "\"");
            name.replace("&lt;", "<");
            name.replace("&amp;", "&");
            given[name] = true;
            at = text.index_of(open, end);
        }
    }
    given
}

// 一台服务器的 instructions 块；服务器名按属性值转义。
fn wrap_instructions(server, body) {
    let name = server;
    name.replace("&", "&amp;");
    name.replace("\"", "&quot;");
    name.replace("<", "&lt;");
    "<mcp-server-instructions server=\"" + name + "\">\n" + body + "\n</mcp-server-instructions>"
}

// search_tool 命中过、还没给过全文的服务器，合成一条尾部提醒；没有是 ()。
fn instructions_item(instructions, history) {
    let given = given_servers(history);
    let body = "";
    for i in instructions {
        if i.searched && !(i.server in given) {
            body += wrap_instructions(i.server, i.body) + "\n";
        }
    }
    if body == "" { return (); }
    #{
        id: "mcp.instructions",
        place: "tail",
        order: 16,
        refresh: "every",
        body: "<system-reminder>\n" + body + "</system-reminder>",
    }
}

#{
    inject: [],
    apply: |host| {
        host.on("agent/step-start", |s| {
            let v = host.view("mcp");
            if v == () { return (); }
            let items = [];
            let session = host.view("session");
            if session != () && session.main {
                let item = catalog_item(v.servers, FULL_OPEN, DELTA_OPEN, DELTA_LEAD,
                    host.history(#{ kind: "reminder", prefix: "<system-reminder>\n<mcp_servers" })
                        .map(|e| e.text));
                if item != () { items.push(item); }
            }
            if v.instructions.some(|i| i.searched) {
                let history = host.history(#{ kind: "reminder", prefix: "<system-reminder>\n<mcp-server-instructions" })
                    .map(|e| e.text);
                let item = instructions_item(v.instructions, history);
                if item != () { items.push(item); }
            }
            if items.is_empty() { () } else { #{ context: items } }
        });
    }
}
