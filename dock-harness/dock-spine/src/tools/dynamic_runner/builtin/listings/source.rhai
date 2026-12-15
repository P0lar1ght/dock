// 技能目录与工作流目录（Dock 自带，docs/HARNESS-POLICY.md）。
// 主会话（以及 listings: true 的子代理）在对话开头拿到一份「有哪些技能 / 工作流」的目录，
// 用 /name 或 skill / workflow 工具加载全文。目录内容（按预设过滤、按窗口算预算、首帧
// 冻结）在 host.view("skills") / host.view("workflows") 里做好了。
//   changed：目录变了才重发；压缩吃掉副本会补
//   预设调不动加载工具（allowed 为 false）：发过目录就补一句撤回（replace），没发过就不提
#{
    inject: [],
    apply: |host| {
        host.on("agent/step-start", |s| {
            let items = [];
            for pair in [["skills", "skills.listing", 11], ["workflows", "workflows.listing", 12]] {
                let v = host.view(pair[0]);
                if v == () { continue; }
                let item = #{ id: pair[1], place: "preamble", order: pair[2], marker: v.markers };
                if !v.allowed {
                    item.refresh = "replace";
                    item.body = v.retract;
                } else if v.body != () {
                    item.refresh = "changed";
                    item.body = v.body;
                } else {
                    continue;
                }
                items.push(item);
            }
            if items.is_empty() { () } else { #{ context: items } }
        });
    }
}
