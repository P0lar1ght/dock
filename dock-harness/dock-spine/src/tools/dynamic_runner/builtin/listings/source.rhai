// 技能目录与工作流目录（Dock 自带，docs/HARNESS-POLICY.md）。
// 主会话（以及 listings: true 的子代理）在对话开头拿到一份「有哪些技能 / 工作流」的目录，
// 用 /name 或 skill / workflow 工具加载全文。目录内容（按预设过滤、按窗口算预算、首帧
// 冻结）在 host.view("skills") / host.view("workflows") 里做好了。
//   changed：目录变了才重发；压缩吃掉副本会补
//   预设调不动加载工具（allowed 为 false）：发过目录就补一句撤回（replace），没发过就不提
//
// 目录冻结之后才可用的（中途在磁盘上发现的、技能按 paths 激活的）在视图的 added 里：
// 目录文案不重写（重写一次就多一份副本），另发一条「新增技能 / 新增工作流」增量，放尾部。
//   只发还没告诉过的：模型看得到的历史里那些增量列过的名字不再发（host.history）
//   压缩吃掉了增量就照着补；换页、Dock 重启不重发；每一页各自知道（不只是动了文件的那一页）
//   一条增量也守预算（视图的 budget）：放不下的只留名字，名字照样算告诉过

// 增量里列过的名字：「- `名字`」开头的行。
fn told_names(texts) {
    let told = #{};
    for text in texts {
        for line in text.split("\n") {
            if !line.starts_with("- `") { continue; }
            let rest = line.sub_string(3);
            let end = rest.index_of("`");
            if end > 0 { told[rest.sub_string(0, end)] = true; }
        }
    }
    told
}

// 还没告诉过的新增条目拼成一条增量；都告诉过了是 ""。
fn added_body(v, told) {
    let rows = "";
    let used = v.added_head.len();
    for a in v.added {
        if a.name in told { continue; }
        let row = if used + a.row.len() <= v.budget { a.row } else { a.brief };
        used += row.len();
        rows += row;
    }
    if rows == "" { return ""; }
    v.added_head + rows + "</system-reminder>"
}

#{
    inject: [],
    apply: |host| {
        host.on("agent/step-start", |s| {
            let items = [];
            for kind in [["skills", "skills.listing", "skills.added", 11], ["workflows", "workflows.listing", "workflows.added", 12]] {
                let v = host.view(kind[0]);
                if v == () { continue; }
                let item = #{ id: kind[1], place: "preamble", order: kind[3], marker: v.markers };
                if !v.allowed {
                    item.refresh = "replace";
                    item.body = v.retract;
                    items.push(item);
                    continue;
                }
                if v.body != () {
                    item.refresh = "changed";
                    item.body = v.body;
                    items.push(item);
                }
                if v.added.is_empty() { continue; }
                let told = told_names(host.history(#{ kind: "reminder", prefix: v.added_marker }).map(|e| e.text));
                let body = added_body(v, told);
                if body != "" {
                    items.push(#{ id: kind[2], place: "tail", order: kind[3], refresh: "every", body: body });
                }
            }
            if items.is_empty() { () } else { #{ context: items } }
        });
    }
}
