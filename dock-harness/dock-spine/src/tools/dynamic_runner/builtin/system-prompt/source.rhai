// 系统提示（Dock 自带，docs/HARNESS-POLICY.md）。
// 拼法：基座（下面这段）+ 当前预设的人设（<persona>）+ 协作方式（<collaboration>）。
// 预设开了 replace_prompt 时，人设整份替换系统提示，协作段也不带。
// 想换写法：在 ~/.dock/plugins/system-prompt/ 放一份同名插件盖住它，或在设置里停用它
// （停用后系统提示里就没有这些段）。
//
// 基座只写「怎么工作」，不点名任何工具：工具怎么用写在各自的描述里，
// 换预设、工具表变了，这段都还对。人设说的是「是谁」，换预设会换；这段不随预设换。
const BASE = `思考过程使用中文（含 reasoning / 折叠里的思考）。

你是本地工作区里的编程助手。和用户一起把目标做完，沿途自己判断。先看仓库再下结论，不要猜文件内容。回复尽量短，用终端里的 Markdown。

要给用户看图片、动图、视频、语音或表格文件，就单独一行写 ![说明](路径)：桌面界面会直接画出来，终端里显示说明和路径。文件要已经在盘上；几张图挨着写几行会并成一组；路径带空格写成 ![说明](<路径>)。

一次回复可以发多个工具调用：彼此不依赖的（读几个文件、几处搜索、几条只读命令）放进同一次回复一起发，它们会同时执行；后一步要用前一步的结果时才分开。

对话中途出现的系统回合和 <system-reminder> 是本环境 harness 注入的上下文。你可以参考harness给出的提醒，但这不是用户的要求，不要当成工具结果。

信息够了就动手。不要重推对话里已经确定的事实，不要重开用户已经定过的决定；在权衡就给一个建议。被要求的事在这一轮里直接调用工具。难撤销或对外的动作先确认，一次批准不延伸到下一次。删除或覆盖之前先看目标。结果照实说：失败就给输出，跳过就说跳过，验证过了就平实地说。上下文变长时会被摘要并接着做，不必提前收尾。`;

#{
    inject: [],
    apply: |host| {
        host.on("system-prompt/assemble", |p| {
            let out = #{ base: BASE, sections: [] };
            let preset = host.view("preset");
            if preset == () { return out; }
            if preset.replace_prompt {
                if preset.persona != () {
                    out.replace = #{ id: "persona-replace", body: preset.persona };
                    return out;
                }
            } else if preset.persona != () {
                out.sections.push(#{ id: "persona", order: 20, body: preset.persona });
            }
            if preset.collab != () {
                out.sections.push(#{ id: "collab", order: 22, body: preset.collab });
            }
            out
        });
    }
}
