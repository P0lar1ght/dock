# 白板

> 属于 [TOOLS.md](../../TOOLS.md) 的一部分。改这一块只需要读本文件。

## 内置 MCP App `whiteboard`

- **进程**：`dock mcp whiteboard`（由 Dock 内置 `[mcp_servers.whiteboard]` 拉起）或独立二进制 `dock-whiteboard-mcp [--data-dir <DIR>] [--cwd <WORKSPACE>]`（不依赖 Dock 内核，可在任意 MCP Harness 中直接运行，crate `dock-mcp-apps`）；
  `DOCK_WHITEBOARD_MCP=off` 不注入。配置文件里同名行整条盖掉内置行。
- **模型工具**（按需，经 `search_tool` / `use_tool`）：`mcp_whiteboard__whiteboard_read`、`whiteboard_edit`、`whiteboard_run_steps`、`whiteboard_pages`、`whiteboard_library`、`whiteboard_guide` 等（均支持可选 `page` 参数锁定指定页）。
- **内置资源**：`ui://whiteboard/board.html`（Excalidraw 界面）、`skill://whiteboard-mcp/SKILL.md` 及 `references/{steps,palette,library}.md`（模型可按需读取完整绘图与素材指南）。
- **源码**：服务 `dock-integrations/dock-mcp-apps/src/whiteboard/`；界面 `dock-integrations/dock-mcp-apps/web/whiteboard/`，构建产物 `dock-integrations/dock-mcp-apps/assets/whiteboard.html`；开源素材与图鉴 `dock-integrations/dock-mcp-apps/assets/{stamps.json,catalog_*.png}`

项目白板：支持**真正的多页 / Tab**（按项目目录隔离，每个页独立场景、独立撤销栈与跨页隔离的流式草稿）。
桌面端里 Agent 一开始写白板工具的参数，右侧常驻面板就打开（或切过去），边写边画草稿；
之后这个项目里的调用都送进那个面板，工具卡只留一行入口。终端里没有界面，工具照样能用。

| 工具 | 作用 |
|---|---|
| `whiteboard_read { page? }` | 每个图形一行：id、类型（`stamp` 折叠为 `stamp[<id>]`）、标签、位置、尺寸、颜色、箭头两端；另给 `structuredContent.shapes` 与可复用的 `patches`（可直接拷进 edit 的 update/add）。`overview` 只给总数与画板范围，`ids` 只给这几个，`related` 给某个图形和它的容器/标签/箭头两端/指向它的箭头/同组 |
| `whiteboard_run_steps { steps, page? }` | 原生分步施工协议（`steps: [{ say, do }]`）：服务端原子执行 `edit`/`graph`/`style`/`layer`/`align`/`distribute`/`layout`/`place`/`fit_text`/`duplicate`/`group` 并记录每步快照与非破坏性导演提示（`focus`/`pulse`/`point`/`send`），界面实时高亮播报、结束后折叠胶囊可手动重播 |
| `whiteboard_pages { action?, page?, id?, title?, switch? }` | 管理多页 Tab（`list` / `create` / `switch` / `rename` / `delete`），支持通过名称或 `id` 定位页面（至少保留 1 页） |
| `whiteboard_library { query?, category?, preview? }` | 检索内置 57 个开源精选手绘组件（系统架构 `sys/*`、软件 Logo `logo/*`、架构图形 `arch/*`、火柴人 `person/*`）；传 `preview: true` 返回带 `id` 标注的多模态图鉴 PNG |
| `whiteboard_guide {}` | 返回简洁的白板语义色板、暗色适配与排版指南（只读，无 UI） |
| `whiteboard_edit { clear?, delete?, update?, add?, page? }` | 先清空，再删、改、加；任何一条不合法整次不改 |
| `whiteboard_group { ids, ungroup?, page? }` | 把 ≥2 个图形合成一组，或 `ungroup: true` 取消分组 |
| `whiteboard_align { ids, align, page? }` | 对齐：`left` / `right` / `top` / `bottom` / `center_x` / `center_y` |
| `whiteboard_style { ids, color?, stroke?, fill?, strokeStyle?, strokeWidth?, opacity?, roundness?, startArrowhead?, endArrowhead?, page? }` | 批量改语义配色、描边/填充、线型、透明度与圆角 |
| `whiteboard_layer { ids, to, page? }` | 调 z 序：`front` / `back` / `forward` / `backward`（同时支持 pending 与已绘制元素，及 `stamp` 整组联动） |
| `whiteboard_fit_text { ids, page? }` | 按文字估算把框调到够用的大小（菱形 height 只抬下限） |
| `whiteboard_distribute { ids, direction, page? }` | ≥3 个图形两端固定、中间均分；`direction` ∈ `horizontal` / `vertical` |
| `whiteboard_layout { ids, columns, gap_x?, gap_y?, page? }` | 按网格重排现有图形（保留各自身高宽；默认间距 60/80） |
| `whiteboard_place { id, ref, where, gap?, page? }` | 把已有图形放到参照旁；`where` ∈ `left` / `right` / `above` / `below`（默认 gap 40） |
| `whiteboard_find { queries, limit?, page? }` | 按文字（整段相等、前缀、包含）、类型（含 `stamp`）、颜色、距离排序，不是向量语义。`near` 必须是板上已有的 id，参照自己不算；找不到就整次失败。每个查询先收齐再排序截断 |
| `whiteboard_duplicate { ids, count?, texts?, place?, dx?, dy?, page? }` | 复制给出的图形（含 `stamp` 全套手绘子元素、组及内嵌/外挂字幕）；两端都在这批 id 里的箭头一并复制（只连一端的留在原件上）。`place` 按选区真实外框平移。副本用新的 z 序键。`texts` 第 k 份用第 k 条（循环），只改请求里的图形（会自动居中并按框宽自适应字号；无字纯图标也会自动补挂底部字幕），自动带上的箭头保留原标签；副本不再挂着没复制的外连箭头。回新 id：先是请求的，再是自动带上的箭头（标签不在里面） |
| `whiteboard_graph { nodes, edges?, layout?, page?, … }` | 用 nodes+edges 画流程图，自动算坐标；节点支持 `type` 或 `stamp` 混合排布；`layout` ∈ `layered`（自上而下）/ `layered_lr`（自左向右）/ `row` / `column` / `grid`（默认 layered，带标签边默认行距 108/列距 88，`layered_lr` 默认列距 128）；新图排在现有内容右边 |

- 图形 `type`：`rectangle` `ellipse` `diamond` `text` `arrow` `line` `stamp`。
- 字段（写在工具 description 里；schema 的 `items` 只声明 `object` + `additionalProperties: true`，避免嵌套 properties 触发模型把数组包成 `{"item":...}`）：
  `stamp?`（如 `"logo/kubernetes"`，传入后自动作 `type: "stamp"`）`id?` `x?` `y?` `width?` `height?`（`stamp` 单传其一按原比例缩放）`text?`（框内标签 / 替换或外挂 `stamp` 标题 / 箭头字 / 文字内容）`color?`（语义色板：`blue|violet|green|teal|orange|yellow|red|pink|gray|black`）`stroke?` `fill?`（`#rrggbb` 或 `transparent`）`strokeStyle?`（solid / dashed / dotted）`strokeWidth?` `opacity?` `roundness?` `startArrowhead?` `endArrowhead?` `from?` `to?`（箭头两端的图形或 `stamp` id）`fontSize?`。
- `add` / `update` / `delete` / `ids` 必须是扁平数组。若误传恰好单键 `{"item": [...]}`（甚至套多层），服务端会自动剥掉并在结果里写「已自动去掉 item 包装层」；
  单个元素被拍平成对象（`"add": {"type": "rectangle", ...}`）、单个 id 写成字符串，服务端也当数组收下。
- 坐标（`x` / `y` / `width` / `height`）写数字或数字字符串都行；写成别的会直接报错，不会默默挪到默认位置。
- 数量与开关（`columns` / `count` / `limit` / `gap` / `dx` / `dy` / `clear` / `overview` …）数字和布尔写成字符串也认（`"2"`、`"true"`）。
- 工具失败时结果里带一句「这次收到：xxx=number ids=array」：一眼看出哪个参数没到服务端。
- 图形对象里写了不认识的字段（比如把 `text` 写成 `label`），结果里会回一句「忽略了不认识的字段：…」，并列出可用字段名。
- 工具结果只讲这次改了什么（新增 / 修改 / 删除的 id 与新坐标）；全量清单用 `whiteboard_read` 拿。
- 没给位置：自动找一块空地（现有内容右边，横着排开，不叠在一起）。箭头给了两端、没给位置：从一端的边连到另一端的边。
- 删掉的图形留墓碑；清空后可以用同样的 id 重画。
- 挪了位置的图形：连在上面的箭头退回骨架重新连，**箭头 id 保持不变**（旧箭头留墓碑：界面把旧版本存回来时按版本比较，旧的赢不了，不会出现两个同 id 的箭头）。
- 只改了尺寸（`fit_text`）不重连箭头；只有位置变了才重连。
- `graph` 的节点默认 200×80（可给 `width`/`height`），横排、竖排、网格和分层都按各自真实宽高占位。分层顺着前进边取最长路，回边照样画但不改层。边的默认 id 是 `e-<from>-<to>`，同 from/to 的第二条边自动加序号。
- 间距类参数（`gap` / `gap_x` / `gap_y`）不能为负。

### 界面工具（面板开着时）

白板界面自己登记的工具（规范 `appCapabilities.tools`），只在右侧面板那份里给（内联那份是只读快照）。
面板开着时打开它的会话经 `use_tool` 调；面板关了就没了。源码 `dock-integrations/dock-mcp-apps/web/whiteboard/src/viewTools.ts`。

| 工具 | 作用 |
|---|---|
| `app_whiteboard__get_selection {}` | 用户当前选中的图形：id、类型、标签、位置尺寸 |
| `app_whiteboard__get_viewport {}` | 用户看着的画布区域、缩放，和视野里的图形 |
| `app_whiteboard__focus { ids, select? }` | 把用户的视图移到这些图形（可顺带选中）；只动视图，不改内容 |
| `app_whiteboard__snapshot { ids?, mode? }` | 截 PNG 看实际效果：`mode` = `thumbnail`（默认，长边最多 1600）/ `full`（原尺寸，看细节）；不给 `ids` 截全部 |

### 只给界面用的工具

`whiteboard_load { page?, sinceRev?, sincePage?, sinceManifestRev? }`、`whiteboard_save { page?, elements, consumed, appState, files, order? }`（`visibility: ["app"]`，不进模型工具表）。

### 落盘

```text
<DATA_ROOT>/<项目目录名>-<哈希>/
  scene.lock                   项目级排他锁
  pages.json                   多页索引（active、rev、pages: [{ id, title }]）
  scene.json                   默认页 `main` 的场景（向后兼容历史单页文件）
  pages/<page_id>.json         其余分页的场景文件
  scene: { type: "dock-whiteboard", rev, elements: [Excalidraw 元素…], pending: [骨架…], appState, files, trace }
```

- 根目录优先级：`WHITEBOARD_DATA_DIR` > `$DOCK_HOME/apps/whiteboard` > `~/.dock/apps/whiteboard`。
- 项目目录优先读 `_meta["dock/cwd"]`、兼容通用 `_meta["cwd"]`/`_meta["workspaceFolder"]`、`WHITEBOARD_CWD` 或 `--cwd`；没带的归 `default`。
- 目录名 = 安全单段目录名 + 完整路径的 8 位哈希（不再依赖 `dock-base`），同一项目多个并发客户端共用同一把 `scene.lock`。
- 文件坏了（解析不了）：原文件改名成 `scene.json.corrupt-<毫秒>` 留着，从空白板开始，工具结果里说一句；
  读不了（权限、IO）直接报错，不当空白板写回去。
- `pending`：Agent 加的图形先存成 Excalidraw 骨架；界面打开时画成完整元素（箭头路径、标签排版）存回来。
  没开过界面时 `whiteboard_read` 标「待画」。
- 合并按元素 `version`（大的赢，同版本 `versionNonce` 小的赢，同 Excalidraw）；每次有变化 `rev + 1`。
- 整个文件上限 24 MB（含粘贴的图片）；写临时文件（带进程号）再改名。
- 图片（`files`）每次存都回收：只留还在的图片元素、一天内删掉的图片元素引用的。
- 界面存回来的元素至少要有 `id`、`type`、数字 `version`，缺了的不收。

### 界面

- 内联只看；面板里完整编辑。用户改的按版本存回去，并经 `ui/update-model-context` 把「改了什么、选中了什么」
  交给模型（下一步的 system-reminder，只留最新一份）。
- Agent 改了（收到 tool-result，或轮询发现 `rev` 变了）就重载、合并进画布。
- Agent 还在写参数时（`tool-input-partial`）先画半透明草稿（`web/whiteboard/src/live.ts`）：
  - 位置照服务器算（`add_one` / `free_slot` / `graph_positions`），结果到了同一帧换成真的；
  - 改 / 删 / 排版类的目标高亮成 Agent 选中的样子；
  - 画布上有个「Agent」光标停在它正在画的地方，不在视野里就挪过去；
  - 草稿 id 带 `dock-live:`，不存回服务器、不交给模型。
- 资源 CSP 只在 `resourceDomains` 放开 `https://esm.sh`（字体走 `@font-face`，不开 `connect-src`）：
  Excalidraw 的手写字体从那里取，离线退回系统字体。
- 改界面：`cd dock-integrations/dock-mcp-apps/web/whiteboard && npm ci && npm run build`（产物拷进 `dock-integrations/dock-mcp-apps/assets/`，随源码提交）。
  单文件打包时 mermaid（文字转图表）和多语言换成空模块，只留简体中文。
