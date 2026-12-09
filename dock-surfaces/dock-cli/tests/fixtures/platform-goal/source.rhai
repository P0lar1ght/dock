// 测试用的插件 goal（docs/SUBAGENT-FORK.md 第 8 节，P6）——只在测试里，不随 Dock 分发。
//
// 只用 Rhai 挂在 agent 循环自己的环节上实现「目标」，不碰内置 /goal 的实现：
//   开始：pgoal_start 记下这一页的目标、占住这一页（内置 /goal 这时起不来）、followup 叫醒这一页开一轮；
//   每一轮开头（agent/step-start，step 0）：提醒目标和这是第几次验收；
//   一轮想结束时（agent/turn-end）：问平台验收——过了 → done，放行结束；没过、没到上限 → 把验收意见
//     返回给循环，循环接着跑（同一轮里续跑）；到了上限 → failed，放行结束；
//   收尾：done / failed 都放掉占用。
//   重启：插件重新跑起来时从落盘的状态接着管（重新占住还在跑的目标）。
// 平台是测试注册的 platform_check 工具。
#{
    inject: [],
    apply: |host| {
        let goals = host.load("goals");
        if goals != () {
            for page in goals.keys() {
                if goals[page].status == "running" {
                    host.goal_claim(page);
                }
            }
        }

        host.register_tool(#{
            name: "pgoal_start",
            description: "start a platform goal on this page",
            parameters: #{
                type: "object",
                properties: #{ objective: #{ type: "string" }, max_rounds: #{ type: "integer" } },
                required: ["objective"]
            },
            execute: |args| {
                let page = "main";
                host.goal_claim(page);
                let goals = host.load("goals");
                if goals == () { goals = #{}; }
                let max = if "max_rounds" in args { args.max_rounds } else { 3 };
                goals[page] = #{ objective: args.objective, round: 1, max: max, status: "running", feedback: [] };
                host.save("goals", goals);
                host.followup(page, args.objective);
                page
            }
        });

        host.register_tool(#{
            name: "pgoal_status",
            description: "the platform goal of a page",
            parameters: #{ type: "object", properties: #{ page: #{ type: "string" } }, required: ["page"] },
            execute: |args| {
                let goals = host.load("goals");
                if goals == () || !(args.page in goals) { return "none"; }
                let g = goals[args.page];
                `${g.status}|${g.round}|${g.feedback.len()}`
            }
        });

        host.on("agent/step-start", |e| {
            if e.step != 0 { return; }
            let goals = host.load("goals");
            if goals == () || !(e.identity in goals) { return; }
            let g = goals[e.identity];
            if g.status != "running" { return; }
            `平台目标：${g.objective}（第 ${g.round} 次验收，最多 ${g.max} 次）。做完再收尾，平台会验收。`
        });

        host.on("agent/turn-end", |e| {
            let goals = host.load("goals");
            if goals == () || !(e.identity in goals) { return; }
            let g = goals[e.identity];
            if g.status != "running" { return; }
            let verdict = host.call_tool_result("platform_check", #{ page: e.identity, round: g.round }).json;
            let keep = ();
            if verdict.pass {
                g.status = "done";
                host.goal_release(e.identity);
            } else if g.round >= g.max {
                g.status = "failed";
                host.goal_release(e.identity);
            } else {
                g.round += 1;
                g.feedback.push(verdict.feedback);
                keep = "验收没过：" + verdict.feedback + "。接着改。";
            }
            goals[e.identity] = g;
            host.save("goals", goals);
            keep
        });
    }
}
