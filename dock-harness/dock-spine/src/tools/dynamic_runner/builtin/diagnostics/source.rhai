// 改完代码自动报错（Dock 自带，docs/HARNESS-POLICY.md）。
// 哪些是新错误由 Rust 算好（host.view("diagnostics")，docs/tools/lsp.md）：改之前就有的不算、
// 说过的不再说、没有就是空的。这里只定说多少、怎么说：
//
//   改完的下一步 → 列刚改的文件里新冒出来的错误，最多 5 条，其余只报数
//   要收尾时     → 别的文件被牵连出了错，让它接着干；一轮最多拦两次，不死磕
//
// 都放在对话末尾，不进系统提示：那样一变就让整段前缀缓存作废。没有错误时一个字都不说。
//
// 停掉这个插件就是整个关掉：Rust 看不到 lspDiagnostics，不起语言服务器，也不等。
const WAIT_MS = 1500;
const MAX_LINES = 5;
const MAX_ROUNDS = 2;

fn listing(v, max) {
    let out = "";
    let shown = 0;
    for file in v.files {
        for p in file.problems {
            if shown == max { break; }
            out += file.path + ":" + p.line + " " + p.message + "\n";
            shown += 1;
        }
    }
    if v.total > shown {
        out += "另有 " + (v.total - shown) + " 个没列。\n";
    }
    out
}

#{
    inject: [],
    apply: |host| {
        // wait_ms：下一步开始前最多等语言服务器多久。没改代码的步骤不等。
        host.provide("lspDiagnostics", #{ wait_ms: WAIT_MS });

        host.on("agent/step-start", |s| {
            let v = host.view("diagnostics");
            if v == () || v.total == 0 { return (); }
            #{ context: [#{
                id: "diagnostics",
                place: "tail",
                order: 9,
                body: "<system-reminder>\n# 代码检查\n刚才的改动之后多出 " + v.total + " 个错误：\n"
                    + listing(v, MAX_LINES)
                    + "还没改完就接着改，改错了就修。\n</system-reminder>",
            }] }
        });

        host.on("agent/turn-end", |e| {
            if e.rounds >= MAX_ROUNDS { return (); }
            let v = host.view("diagnostics");
            if v == () || v.total == 0 { return (); }
            #{ keep_working: #{
                id: "diagnostics",
                order: 15,
                reason: "<system-reminder>\n# 代码检查\n收尾前又看了一遍，多出 " + v.total + " 个错误，多半是这次改动牵连的：\n"
                    + listing(v, MAX_LINES)
                    + "该修的修掉；不用管的，在回复里说一句为什么。\n</system-reminder>",
            } }
        });
    }
}
