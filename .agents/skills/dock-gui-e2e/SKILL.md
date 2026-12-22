---
name: dock-gui-e2e
description: >-
  Run dock-gui end to end without touching the user's open GUI or ~/.dock: one
  command starts an isolated Dock, a scripted fake model, vite and headless
  Chrome, runs a Python test against the real UI, saves screenshots and logs,
  and cleans up. Use when verifying or debugging a dock-gui change (chat,
  tool cards, approvals, panels, themes, Spatial) or a gateway change that
  shows in the GUI. Not for native-only behaviour: glass, window dragging,
  dictation, terminal.
---

# dock-gui 无头端到端

```bash
S=.agents/skills/dock-gui-e2e/scripts/e2e.py
python3 $S smoke                 # 自检：发消息 → 审批 → 工具 → 截图，约 5 秒
python3 $S run /tmp/my_test.py   # 跑自己的测试，可以给多个文件
```

结束时打印截图和日志目录（`*.png`、`dock.log`、`vite.log`、`model.log`），环境本身删掉。失败自动截 `<名字>-failed.png`。
**看截图再下结论**：断言通过不等于画面对。

用的是 `target/debug/dock`（`DOCK_BIN` 可换）。改过 Rust 先 `cargo build -p dock-cli`，不然测的是旧的。
要 `pip install playwright` 和系统的 Chrome；`dock-gui` 要先 `npm ci`。

## 写测试

一个文件一个 `run(g)`，一次性的放 `/tmp`，不进仓库：

```python
GUI = {"prefs": {"theme": "dark", "approval": "auto"}, "size": (1100, 760)}  # 可省

def run(g):
    t = g.new_thread()                    # 开在样例项目里；chat=True 是不带项目的聊天
    g.send(t, 'CALL bash {"command":"ls"}', "SAY 跑完了")
    g.reply("跑完了")                      # 等界面上出现这段回复
    g.page.get_by_role("button", name="审查").click()   # g.page 是 Playwright 的 Page
    g.shot("review")
```

- `g.send(..., wait=False)`：不等这一轮跑完（要点审批、看进行中的样子时用），之后 `g.wait_idle(t)`。
- `g.send(..., say="帮我修一下这个测试")`：气泡里显示这句人话，剧本走旁路。截图给人看、录演示时用；并行的测试各用各的话。
- `g.one_d(t)`：把会话摆上 Spatial 画布、双击进它的 1D 视图（会重载页面）。
- `g.store("return store.getApp().presets.map((p) => p.id)")`：直接读写 GUI 的 store（字段见 `src/dock/store.ts` 的 `AppState`）。
- `g.env.proj` 是样例项目目录，先往里写文件就能测编辑、diff。
- 页面有未捕获异常会算失败（`g.errors`）。
- 要测输入框本身（粘贴、快捷键、补全）就用 `g.page` 真打字，别用 `g.send`，它绕过输入框。

## 剧本

假模型照用户消息里的剧本走，一行一条：

| 行 | 作用 |
|---|---|
| `SAY 文字` | 流一段正文，`\n` 换行，能写 Markdown |
| `THINK 文字` | 流一段思考 |
| `CALL 工具 {json}` | 调一次工具，拿到结果再走下一行 |
| `WAIT 秒` | 停一会儿，让这一轮一直在跑 |
| `PACE 毫秒` | 之后流得慢一点（默认每小段 10 毫秒），看流式动画用 |
| `ERROR 500 说明` | 这次请求回 HTTP 错误；同一步里前面的 `WAIT` 照等，`SAY` 不出 |

子代理也认：`CALL task {"prompt":"SAY 我是子代理", …}`。工具名和参数见 `docs/tools/`。

## 反复调

```bash
E=$(python3 $S up | head -1)        # 起一套留着
python3 $S run --env $E /tmp/a.py   # 改了前端直接再跑，截图在 $E/out
python3 $S down $E                  # 用完一定关
```

改了 Rust 要重编再重新 `up`。`--headed` 开出窗口看（会抢前台，用户在用电脑时别用）。

## 坑

- 剧本原文会显示在用户消息和会话标题里：找回复用 `g.reply`（精确匹配），别用模糊的 `get_by_text`。
- 原生命令没有真的后端：假桥只接了连接，其他一律回 null，名字记在 `window.__e2eInvokes`。终端是空的、玻璃不画。这些去真窗口验。
- 端口是随机的，几套可以并行。别为了腾端口去关进程，1420 是用户自己的 vite。
- 需要真模型或旧会话时，别把 `~/.dock` 的密钥和会话拷进来，先问用户。
