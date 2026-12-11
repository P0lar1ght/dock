// 日常聊天的背景（Dock 自带，docs/HARNESS-POLICY.md）。
// 日常聊天页没有绑定项目：告诉模型要在某个项目里动手就用 project_task，并列出认识的项目。
// 不说的话它不知道有这颗按需工具，会拿 bash 跨目录去改别的项目（实测）。
// host.view("chat").body 只在适用时有（主会话、日常聊天页、叫得到 project_task）。
// once：这段会话发过一次就不再发。
#{
    inject: [],
    apply: |host| {
        host.on("agent/step-start", |s| {
            let v = host.view("chat");
            if v == () || v.body == () { return (); }
            #{ context: [#{
                id: "chat.projects",
                place: "preamble",
                order: 14,
                refresh: "once",
                marker: v.marker,
                body: v.body,
            }] }
        });
    }
}
