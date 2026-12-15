// 子代理名册（Dock 自带，docs/HARNESS-POLICY.md）。
// 叫得动 task 的会话在对话开头拿到「这个预设能派哪些子代理」的名册（preamble，变了才重发）。
// 组里的子代理每一步拿到同组成员（tail）：组里有别人时变了才重发；组里没别人了，
// 发过名册才补一句（replace）。名册只列身份不列状态，免得状态一变就重发。
#{
    inject: [],
    apply: |host| {
        host.on("agent/step-start", |s| {
            let items = [];
            let roster = host.view("roster");
            if roster != () && roster.body != () {
                items.push(#{
                    id: "subagents.roster",
                    place: "preamble",
                    order: 13,
                    refresh: "changed",
                    marker: roster.marker,
                    body: roster.body,
                });
            }
            let team = host.view("team");
            if team != () && team.body != () {
                items.push(#{
                    id: "subagents.team",
                    place: "tail",
                    order: 13,
                    refresh: if team.alone { "replace" } else { "changed" },
                    marker: team.marker,
                    body: team.body,
                });
            }
            if items.is_empty() { () } else { #{ context: items } }
        });
    }
}
