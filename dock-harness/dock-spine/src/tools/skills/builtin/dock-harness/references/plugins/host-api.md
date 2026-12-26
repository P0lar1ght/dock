# host：工具、数据、密钥、日志

签名以 `cordis_inspect what: "builtins"` 为准。
界面相关（斜杠、面板、设置卡、状态栏）见 `ui.md`；`host.on` 见 `hooks.md`；
HTTP 与编解码见 `http.md`。

| 调用 | 要 `inject` | 说明 |
| --- | --- | --- |
| `host.register_tool(#{ name, description, parameters, execute, view? })` | `tools` | 注册一颗模型工具，见下 |
| `host.call_tool(name, args)` | `tools` | 调一颗活着的工具，回文本；`args` 是 map 或 JSON 字符串。在发起这次调用的那一页上执行，bash 类工具照样弹权限 |
| `host.call_tool_result(name, args)` | `tools` | 同上，回 `#{ name, text, json, is_error, images }`，见下 |
| `host.provide(name, map)` | — | 把一张 map 挂成命名服务（RhaiBag）。重名失败；停包时撤掉 |
| `host.get(name)` | — | bag → map 的拷贝；活着的非 bag 服务 → `true`；没有 → `()` |
| `host.view(name)` | — | harness 状态的只读视图（`session` / `todos` / `goal` / `preset` / `instructions` / `memory` / `chat` / `skills` / `workflows` / `roster` / `team` / `mcp` / `diagnostics`，按这一页取），见 `hooks.md`「读状态」；没有这份视图抛错 |
| `host.history(filter?)` | — | 这一页模型看得到的历史（压缩、撤回之后是新的那份），见下 |
| `host.secret(name)` | — | 读密钥，见下 |
| `host.log(msg)` / `print(msg)` | — | 写日志，前缀 `[cordis:{pluginId}]` |

## `register_tool`

```rhai
host.register_tool(#{
    name: "memo_set",
    description: "Set the memo text",
    parameters: #{
        type: "object",
        properties: #{ text: #{ type: "string" } },
        required: ["text"]
    },
    execute: |args| { store.text = args.text; "ok" }
});
```

- `parameters` 是 **JSON Schema 的 map**，不是 JSON 字符串。
  根 `type` 为 `"object"`；`required` 里的名字必须在 `properties` 里。省略 = 空对象。
- `execute: |args|` 收到的是参数 map，返回字符串（别的类型会被转成字符串）。
  可选参数没传时取到的是 `()`，用 `args.x ?? 默认值`。
- 抛错 = 工具结果是一条 `Error: …`。给用户能照着做的提示时，**返回**字符串，别抛。
- `view: |tc| #{ … }`：自定义这颗工具在终端和 GUI 的卡片，同 `register_tool_view`（见 `ui.md`）。

### 插件工具的可见性

- 不进采样工具表：模型用 `search_tool` 找、`use_tool` 调；
  挂上卸下都不改工具表，不打掉前缀缓存。
- 绕过预设的工具允许名单（能力档位照查）。
- reload 之后同一轮就能验证：`use_tool { tool_name: "memo_set", tool_input: { text: "x" } }`。
- reload 换版 / disable 时一起撤掉；没有 `unregister_tool`。

## 用工具，别等新的 host 函数：`host.call_tool_result`

要读文件、跑命令、抓网页、操作浏览器、调某个 MCP 服务器，**调它的工具**：工具表里的每一颗
都能调，MCP 工具按 `mcp_<server>__<tool>` 的名字（`cordis_inspect what: "tools"` 列着）。
权限门照走，确认弹在发起调用的那一页。连着的 MCP 服务器若暴露了资源，可以用宿主工具
`list_resources` / `read_resource`（URI 不限 scheme，含 `skill://`）。
`server_name` 是配置里的服务名（例如 `sungods`），不是 `skill://` 的主机名。

```rhai
let listed = host.call_tool_result("list_resources", #{ server_name: "sungods" });
let skill = host.call_tool_result("read_resource", #{
    server_name: "sungods",
    uri: "skill://sungods-mcp/SKILL.md"
});
if skill.is_error { return skill.text; }
skill.text
```

```rhai
let r = host.call_tool_result("mcp_github__get_issue", #{ owner: "o", repo: "r", issue_number: 1 });
if r.is_error { return "没取到：" + r.text; }
let issue = r.json;          // 工具回的文本整段是 JSON 时已经解析好，不是就 ()
if issue == () { return r.text; }
issue.title
```

- `is_error`：注册表给的成败——被拒、被拦、报错、命令非零退出都是 `true`。别再按文本开头猜。
- `json`：文本**整段**是合法 JSON 时解析好的值，不是就 `()`。很多 MCP 工具回的是 JSON；
  `web_fetch` 不是（开头有一行 `HTTP 200 <url>`）——要调 JSON 接口用 `http_request`，再
  `parse_json(resp.body)`（`http.md`）。
- `name`：实际跑的那颗（被 `tools/pre-execute` 改道后是新名字）；`images`：回了几张图（像素拿不到）。
- 只要文本就用 `host.call_tool`，它没变。

## 读模型看得到的历史：`host.history`

下一次采样会看到的那份历史（压缩、`/resume`、撤回之后就是新的那份），从旧到新。
页的认法同 `host.view`。没有会话时回空数组。

```rhai
let all = host.history();
let notes = host.history(#{
    kind: "reminder",                                          // 字符串或数组：user / assistant / tool / reminder
    prefix: "<system-reminder>\n# 长期记忆",
    last: 5                                                    // 过滤之后只要最后几条
});
```

每条的形状同 `session/entry`，不带页身份：

| `kind` | 字段 |
| --- | --- |
| `user` | `text` |
| `assistant` | `text`、`tool_calls`（`[#{ name, arguments, args }]`） |
| `tool` | `name`、`call_id`、`arguments`、`args`、`content`、`is_error` |
| `reminder` | `text` |

过滤字段类型不对、`kind` 为空或写了别的值都会抛错。用来「只发变了的部分」或「这段对话里说过没有」——自己不记状态。
自带插件 `memory` 就是这样还原模型眼里的索引的，`mcp` 也这样还原模型眼里的 MCP 工具清单。

## `host.secret(name)`

- 查找顺序：`$DOCK_HOME/secrets.json`（扁平 `name → string`，`0600`）
  → 环境变量 `DOCK_SECRET_<NAME>`（大写，非字母数字换成 `_`）。
- 第一次用某个名字会弹 `secret {name}` 权限确认（不显示值）。
- 缺失或被拒都会**抛错**，不会返回空串。
- 名字：`[a-zA-Z][a-zA-Z0-9_-]{0,63}`。
- 只在运行期有：放进 `apply` / `execute`，不要写在顶层。
- 想让用户在设置页填，就声明设置卡里的 `secret` 字段（`ui.md`），
  它存在同一个 `secrets.json`、键名就是字段 `key`。

缺密钥时给出可操作的提示，而不是让模型反复撞同一个错：

```rhai
let token = ();
try { token = host.secret("github"); } catch (e) { }
if token == () {
    return "未配置 github 密钥：在设置页本插件的卡片里填，或 `/cordis set <插件 id> github <值>`";
}
```

## 主动找 agent：`host.followup`

```rhai
host.followup("CI 红了：main 上 build #812 失败，看一下日志");   // 返回 "woke" 或 "queued"
host.followup(identity, "…");                                    // 指定送到这棵会话树里的哪一页（钩子载荷里有 identity）
```

- 送进那一页的信箱（和后台任务跑完通知同一个）：那一页**在跑**就在下一步带上；
  **闲着**的主会话页就叫醒它开一轮——不用用户再发话。
- 一页 5 秒内最多叫醒一次，多出来的排着等下一轮（返回 `"queued"`）。
- 不带 identity：送给这段代码正在替它跑的那一页（工具 / 钩子 / 卡片按钮的那一页；
  `session/entry` 处理器里是那一条的页；定时器里是最近一次跑过钩子的页）。
- 带 identity：只能是那一页自己或它派出的子代理；别的会话、认不得的 id 会报错
  （`can only reach the session tree…`）。
- 不传 identity：发起这次脚本的那一页；定时器里调就是这颗插件最近打过交道的那一页。
- 模型看到的是「插件 X 送来的消息（不是用户发的消息）」。

## 驱动别的会话：`host.session_*`（多会话原语）

`followup` 只够得着这一页的会话树；要**另起会话**、并排跑几个、按自己的流程推进时用这组：

```rhai
let id = host.session_start(#{ prompt: "按工单 #42 修 bug", title: "工单 42" });
// 可选：from（从哪个会话分，默认这一页）、context: "fork"（带上那个会话的对话）| "empty"（默认）、
//       preset（只对 empty）、cwd
host.session_send(id, "验收没过：登录页还是 500，接着改");   // 在跑就排在后面，闲着就开一轮
for s in host.session_list() {                              // #{ id, title, parent, root, status, started_by, tokens }
    if s.started_by == "my-plugin" && s.tokens > 2000000 { host.session_stop(s.id, true); }
}
host.session_max_running(2);                                // 经这里起的会话同时最多跑几个（默认 4）
```

- 起出来的是平级的独立会话（新开一页），来源记 `by: plugin`、插件 id；照样过工作区策略（git 项目隔离进工作树）。
- `context: "fork"`：新会话沿用来源最近一次实际发出的系统提示和工具表（冻结，不重拼），
  前缀和来源一致、打得中缓存；来源还没采样过就只带对话。
- **不问用户**：插件装上（项目插件首次加载点过头）就是被信任的代码，起会话、建工作树、
  花 token 都不再弹确认——这和模型提议 `detach` 要过权限门不同。要用户点头的流程自己用卡片问。
- 超过并发上限的先开好页、第一条消息排着，前面的跑完一轮再送（`status: "queued"`）。
- `tokens` 只报不管：到多少停由插件自己定。`session_stop(id, true)` 连从它分出去的会话一起停，排着的消息丢掉，会话不关。
- 只认开着的会话。所有插件都能用。

## 自己的目标流程（插件 goal）：`host.goal_claim`

平台有自己的「什么算完成」时，不用内置 `/goal`，挂在循环的环节上自己推：

```rhai
host.goal_claim("main");                       // 占住这一页：内置 /goal 这时起不来（同时只能有一个目标）
host.on("agent/step-start", |e| { if e.step == 0 { "目标：……（第 N 次验收）" } });
host.on("agent/turn-end", |e| {
    let v = host.call_tool_result("platform_check", #{ page: e.identity }).json;
    if v.pass { host.goal_release(e.identity); return; }   // () = 放行结束
    "验收没过：" + v.feedback                              // 返回一段话 = 同一轮里接着跑
});
```

- 内置目标在跑 / 暂停着、或别的插件占着时 `goal_claim` 报错；插件停了占用自动放开，重启时从 `host.load` 的状态重新占。
- 状态用 `host.save` 落盘；完整样例在仓库 `dock-surfaces/dock-cli/tests/fixtures/platform-goal/`。

## 定时器：`host.every` / `host.after`

```rhai
host.every(60, || { let r = http_request(#{ url: host.setting("status_url") }); … });
host.after(10, || { host.followup("十秒到了"); });
```

- `every` 最少 5 秒，`after` 最少 1 秒；都支持小数秒，最多 2592000 秒（30 天，覆盖日 / 周级任务并避免无意义的超长等待）。超限返回脚本错误，不占定时器名额。一次运行最多 16 个。插件停了 / reload 换版就取消。
- 回调不在任何一轮里：要让 agent 做事就 `host.followup`，要让用户看见就 `host.card` / `set_status`。

## 问模型一句：`host.llm`

```rhai
let verdict = host.llm(#{ system: "只回 SAFE 或 RISKY", prompt: "这条命令危险吗：" + cmd });
```

- 用**这一页**的模型，不带工具，不进会话日志，不计入 `/usage`。请求失败会抛错。
- 阻塞调用方：在钩子里调就卡住这一轮，写短。适合复审、分类、摘要、起标题。
- 默认最多等 120 秒，`#{ prompt, timeout_secs: 30 }` 自己定（1–600）；在钩子里还受钩子的总时限管
  （`hooks.md`「全部钩子的规矩」）。超时抛错。

## 跨重启的小存储：`host.load` / `host.save` / `host.forget`

```rhai
let n = (host.load("runs") ?? 0) + 1;
host.save("runs", n);
```

- 值是 JSON 能表示的（字符串、数字、布尔、数组、map）。整份 ≤ 1 MiB。
- 存在 `$DOCK_HOME/plugin-state/<id>-<目录指纹>.json`：不同项目里的同名插件各存各的；
  不写进项目目录（不会被提交）。
- reload、重启都在；删插件目录不会删它。

## 边界

- 求值器不是安全边界，信任级别与 `bash` 相同；同步步骤有操作数上限。
- 脚本不能 `ctx.plugin`、不能加载磁盘模块、不能 `eval`。
- 不要在 `apply` 外面做进程级副作用。
