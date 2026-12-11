// 长期记忆（Dock 自带，docs/HARNESS-POLICY.md）。
// 记忆开着时，各范围 MEMORY.md 的索引放进对话里的 <system-reminder>，排在规约之后。
// 不进系统提示：记忆会变，放系统提示里一变就让整段前缀缓存作废。
// 渲染（路径说明、超长截断、中和标签）在 host.view("memory") 里做好了。
//
// 只发变了的部分：
//   历史里还没有完整的一份（新会话、压缩之后）→ 发完整的一份（前导，新会话排在第一条用户消息之前）
//   有了 → 拿「最近一份完整的 + 之后的增量」还原模型眼里的索引，和现在的比，只发新增 / 删掉的条目
//   说明、路径这些外框变了（换了工作区…）→ 再发完整的一份
// 还原只看模型看得到的历史（host.history）：压缩、/resume、撤回之后跟着变，插件自己不记状态。
// 一条索引条目是以「- 」开头的一行；改过的条目算先删后加。条目顺序不算变化。

// 一份完整的记忆块：外框（除空行和索引条目以外的各行）+ 每个范围的索引条目。
fn parse_full(text) {
    let frame = [];
    let scopes = #{};
    let section = "";
    for line in text.split("\n") {
        if line.starts_with("## ") && line.ends_with("记忆索引") {
            section = line;
            scopes[section] = [];
            frame.push(line);
            continue;
        }
        if section != "" && line.starts_with("- ") {
            let list = scopes[section];
            list.push(line);
            scopes[section] = list;
            continue;
        }
        let bare = line;
        bare.trim();
        if bare.len() > 0 {
            frame.push(line);
        }
    }
    #{ frame: frame, scopes: scopes }
}

// 把一条增量叠到还原出来的索引上：「## …记忆索引」下面「删掉：」「新增：」后面的条目。
fn apply_delta(state, text) {
    let section = "";
    let mode = "";
    for line in text.split("\n") {
        if line.starts_with("## ") && line.ends_with("记忆索引") {
            section = line;
            mode = "";
            continue;
        }
        if line == "删掉：" {
            mode = "del";
            continue;
        }
        if line == "新增：" {
            mode = "add";
            continue;
        }
        if section == "" || !line.starts_with("- ") {
            continue;
        }
        let list = state.scopes[section] ?? [];
        if mode == "del" {
            list = list.filter(|x| x != line);
        } else if mode == "add" && !(line in list) {
            list.push(line);
        }
        state.scopes[section] = list;
    }
    state
}

// 两份索引之间变了的条目，按范围写成增量正文；没变是 ""。
fn delta_lines(before, now) {
    let out = "";
    for section in now.scopes.keys() {
        let prev = before.scopes[section] ?? [];
        let cur = now.scopes[section];
        let removed = prev.filter(|x| !(x in cur));
        let added = cur.filter(|x| !(x in prev));
        if removed.is_empty() && added.is_empty() {
            continue;
        }
        out += "\n" + section + "\n";
        if !removed.is_empty() {
            out += "删掉：\n";
            for line in removed {
                out += line + "\n";
            }
        }
        if !added.is_empty() {
            out += "新增：\n";
            for line in added {
                out += line + "\n";
            }
        }
    }
    out
}

#{
    inject: [],
    apply: |host| {
        host.on("agent/step-start", |s| {
            let v = host.view("memory");
            if v == () || !v.enabled || v.body == () { return (); }
            let full = #{
                id: "memory",
                place: "preamble",
                order: 7,
                refresh: "changed",
                marker: v.marker,
                body: v.body,
            };
            // 模型看得到的历史里的记忆提醒（完整的一份和之后的增量），按先后。
            let history = host.history(#{ kind: "reminder", prefix: "<system-reminder>\n# 长期记忆" })
                .map(|e| e.text);
            // 最近一份完整的。
            let last = -1;
            for (text, i) in history {
                if text.starts_with(v.marker) { last = i; }
            }
            if last < 0 { return #{ context: [full] }; }
            let seen = parse_full(history[last]);
            for i in (last + 1)..history.len() {
                seen = apply_delta(seen, history[i]);
            }
            let now = parse_full(v.body);
            if now.frame != seen.frame { return #{ context: [full] }; }
            let changed = delta_lines(seen, now);
            if changed == "" { return (); }
            #{ context: [#{
                id: "memory",
                place: "tail",
                order: 7,
                body: "<system-reminder>\n# 长期记忆 · 索引更新\n记忆索引变了：下面只列变了的条目，没列的照旧（改过的条目先删后加）。\n" + changed + "</system-reminder>",
            }] }
        });
    }
}
