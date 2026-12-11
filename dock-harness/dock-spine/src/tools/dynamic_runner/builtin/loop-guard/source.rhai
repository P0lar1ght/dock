// 循环守卫（Dock 自带，docs/HARNESS-POLICY.md）。
// 循环在每一步收尾后（agent/step-end）只数事实；这里决定提醒什么、到几次停下。
//
// 空采样（只有推理，没有正文也没有工具调用）：前两次提醒「把工具调用发出来」，第 3 次停下。
// 重采前一定要落一条提醒：有的接口会把空的一步回放成空正文的 assistant 消息，原样重采
// 请求就以它结尾。
//
// 原地打转（连着几步参数一模一样）：
//   tight（全是 read_file / todo_write，原样重复几乎不会有进展）：第 4 次提醒、第 8 次停
//   normal：第 8 次提醒、第 12 次停
//   noop（只有一颗 bash true 的空转）：第 4 次直接停
// 同一串重复只提醒一次（重复数每步加一，「等于门槛」那一步正好提醒）。
//
// 停下的说明记成这一轮的失败原因，不进模型历史。循环另有压不掉的兜底上限
// （空采样 10 次、相同 32 步），这里写错了也不会无限空转。
const MAX_EMPTY = 3;
const EMPTY_REMINDER = "<system-reminder>\n上一步只有推理，没有正文也没有工具调用，什么都没有交出来。接着做你打算做的下一步：要调用工具就用工具调用发出来（不要写在推理里）；已经做完了就直接回复。\n</system-reminder>";

#{
    inject: [],
    apply: |host| {
        host.on("agent/step-end", |e| {
            if e.kind == "empty" {
                if e.empty_streak >= MAX_EMPTY {
                    return #{ stop: #{
                        id: "loop.empty",
                        order: 10,
                        reason: "模型连续 " + e.empty_streak + " 次只给了推理，没有正文也没有工具调用，已停下。发一条新消息可继续。",
                    } };
                }
                return #{ context: [#{ id: "loop.empty", order: 10, body: EMPTY_REMINDER }] };
            }
            let limits = switch e.repeat_class {
                "noop" => [(), 4],
                "tight" => [4, 8],
                _ => [8, 12],
            };
            let run = e.repeat_run;
            let tool = e.repeat_tool;
            if run >= limits[1] {
                return #{ stop: #{
                    id: "loop.stationary",
                    order: 10,
                    reason: "连续 " + run + " 步用完全相同的参数调用 `" + tool + "`，看起来卡住了，已停下。发一条新消息可继续。",
                } };
            }
            if limits[0] != () && run == limits[0] {
                return #{ context: [#{
                    id: "loop.stationary",
                    order: 10,
                    body: "<system-reminder>\n你已经连着 " + run + " 步用完全相同的参数调用 `" + tool + "`，看起来卡在了循环里。别再重复这一步。在等后台命令或任务的话，它跑完会自动通知你，不用反复查。没法推进就停下，告诉用户你在等什么。同样的调用再重复下去，这一轮会被自动停下。\n</system-reminder>",
                }] };
            }
            ()
        });
    }
}
