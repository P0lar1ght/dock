// 工作区工程规约（Dock 自带，docs/HARNESS-POLICY.md）。
// ~/.dock/AGENTS.md（用户层）、~/.dock/USER.md（关于用户）、项目的 AGENTS.md 放进对话里的
// <system-reminder>，不进系统提示：AGENTS.md 是仓库内容，不是 harness 自己的声音。
// 读文件、中和伪造的标签、按窗口截断在 host.view("instructions") 里做好了；这里只定
// 放哪、怎么重发：
//   preamble：新会话排在第一条用户消息之前（请求头逐字节相同，跨会话命中前缀缓存）
//   changed：文件改了才追加新版；压缩吃掉副本、/resume 回放旧版都会补
// 想换写法：拿 view 里的 layers 自己拼，放一份同名插件盖住它。
#{
    inject: [],
    apply: |host| {
        host.on("agent/step-start", |s| {
            let v = host.view("instructions");
            if v == () || v.body == () { return (); }
            #{ context: [#{
                id: "instructions",
                place: "preamble",
                order: 5,
                refresh: "changed",
                marker: v.marker,
                body: v.body,
            }] }
        });
    }
}
