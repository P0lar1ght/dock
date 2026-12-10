// 长期记忆（Dock 自带，docs/HARNESS-POLICY.md）。
// 记忆开着时，各范围 MEMORY.md 的索引放进对话里的 <system-reminder>，排在规约之后。
// 不进系统提示：记忆会变，放系统提示里一变就让整段前缀缓存作废。
// 渲染（路径说明、超长截断、中和标签）在 host.view("memory") 里做好了。
#{
    inject: [],
    apply: |host| {
        host.on("agent/step-start", |s| {
            let v = host.view("memory");
            if v == () || !v.enabled || v.body == () { return (); }
            #{ context: [#{
                id: "memory",
                place: "preamble",
                order: 7,
                refresh: "changed",
                marker: v.marker,
                body: v.body,
            }] }
        });
    }
}
