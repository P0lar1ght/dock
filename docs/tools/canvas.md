# 画布

> 属于 [TOOLS.md](../../TOOLS.md) 的一部分。改这一块只需要读本文件。

## 内置 MCP App `canvas`

一块按项目存的无限画板，三类东西混排在上面：

- **表演**：手绘的人物和物件在一场场布景里把事情演出来，主持边走边画边讲（`canvas_run_steps`），`canvas_film` 出成带配音的 MP4；
- **结构图谱**：架构图、流程图、示意图（Excalidraw，`canvas_edit` / `canvas_graph`，也能放进表演里）；
- **交互网页**：HTML 卡片——看板、图表、表格、报告、小工具、界面原型（`canvas_html`）。卡片是画板上的元素，
  能和结构图连箭头、一起排版，也能一键铺满面板当看板 / 原型看。

它取代了原来内置的 `tool-canvas`（会话目录里的 `canvas_create` / `canvas_edit` / `canvas_data` / `canvas_read` 与网关 `canvas/*`、
桌面端独立的画布面板都已移除，旧数据不迁移）。桌面端的「画布」入口（⌘⇧C、顶栏）打开的就是这个 MCP App 的面板。

- **进程**：`dock mcp canvas`（由 Dock 内置 `[mcp_servers.canvas]` 拉起）或独立二进制 `dock-canvas-mcp [--data-dir <DIR>] [--cwd <WORKSPACE>]`（不依赖 Dock 内核，可在任意 MCP Harness 中直接运行，crate `dock-mcp-apps`）；
  `DOCK_CANVAS_MCP=off` 不注入。配置文件里同名行整条盖掉内置行。
- **模型工具**（按需，经 `search_tool` / `use_tool`）一共 9 颗：`mcp_canvas__canvas_read`、`canvas_edit`、`canvas_graph`、`canvas_run_steps`、`canvas_film`、`canvas_html`、`canvas_pages`、`canvas_library`、`canvas_guide`（读写类都认可选 `page` 锁定指定页）。
  一件事只有一条路：排版是 `canvas_edit` 的 `ops`，查找是 `canvas_read` 的 `find`，卡片的建 / 改 / 换数据 / 打开都是 `canvas_html`。
  描述里同时带结构图谱（diagram / architecture / flowchart / whiteboard / sketch）与交互网页（chart / dashboard / table / html / prototype / UI）两类词，`search_tool` 按这些词稳定命中（`tests/canvas.rs` 守着）。
- **内置资源**：`ui://canvas/board.html`（界面）、`skill://canvas-mcp/SKILL.md` 及 `references/{film,cast,cards,steps,elements,practice,patterns,layout,palette,library}.md`（`cast.md` 是全部名单，由 `web/canvas/scripts/cast.mjs` 从 `dock-core/src/sketch` 生成）（技能正文是仓库里的文件 `dock-integrations/dock-mcp-apps/skills/canvas-mcp/`，编进二进制；`canvas_guide { topics }` 按主题返回同样的内容）。
- **源码**：服务 `dock-integrations/dock-mcp-apps/src/canvas/`（`card.rs` HTML 卡片落盘与场景元素、`scene.rs` 场景与排版操作、`steps.rs` 分步施工与时间轴、`direct.rs` 演出提示、`acts.rs` 场景 / 走位 / 气泡 / 特效、`figures.rs` 人物 / 物件 / 布景与名字校验、`film.rs` 出片、`charts.rs` 图片 / 公式 / 函数图像 / 扇区 / 坐标轴、`lint.rs` 版面检查）；界面 `dock-integrations/dock-mcp-apps/web/canvas/`（`cards.tsx` 卡片、`cardDoc.ts` 卡片页面装配与桥、`cardSnap.ts` 卡片自截图、`timeline.ts` 回放时间轴、`stage.ts` / `show.ts` 舞台画法（播放、看板、出片同一份）、`host.ts` 主持、`companion.ts` 平时陪着的小搭档、`film.ts` 无头出片、`exportVideo.ts` 编码、`math.ts` 公式排版）；人物、物件、布景、特效怎么画在 `dock-core/src/sketch/`（桌面端的 Spatial 也用它），构建产物 `dock-integrations/dock-mcp-apps/assets/canvas.html`；开源素材与图鉴 `dock-integrations/dock-mcp-apps/assets/{stamps.json,catalog_*.png}`
- 分步讲解的写法、逐帧动画、版面检查参考 [Drawcast](https://github.com/drawcast-org/drawcast.me)（MIT），移植的代码在文件头注明出处。

项目画布：支持**真正的多页 / Tab**（按项目目录隔离，每个页独立场景、独立撤销栈与跨页隔离的流式草稿）。
桌面端里 Agent 一开始写画布工具的参数，右侧常驻面板就打开（或切过去），边写边画草稿；
之后这个项目里的调用都送进那个面板，工具卡只留一行入口。终端里没有界面，工具照样能用。

| 工具 | 作用 |
|---|---|
| `canvas_read { page?, overview?, ids?, related?, find?, limit?, card?, version? }` | 每个图形一行：id、类型（`stamp` 折叠为 `stamp[<id>]`，公式 / 函数图像 / 扇区 / 坐标轴 / 卡片显示成 `math` / `plot` / `slice` / `axes` / `html`）、标签、位置、尺寸、颜色、箭头两端；另给 `structuredContent.shapes` 与可复用的 `patches`（可直接拷进 edit 的 update/add）。`overview` 只给总数（`count`、待画 `pending`）与画板范围（`bounds`）；`ids` 只给这几个；`related` 给某个图形和它的容器 / 标签 / 箭头两端 / 指向它的箭头 / 同组；`find`（`[{ text?, type?, stroke?, fill?, near?, radius? }]`）按文字（整段相等、前缀、包含）、类型、颜色、距离排序找图形，回 `structuredContent.found`（`near` 必须是板上已有的 id，找不到整次失败）；`card` 给这张卡片的 HTML（默认最新，`version` 指定）、数据（含用户在页面里改的）和版本历史 |
| `canvas_edit { clear?, delete?, update?, add?, ops?, page? }` | 先清空，再删、改、加，最后按顺序做 `ops` 里的排版操作；任何一条不合法整次不改。`ops` 每项 `{ "op": …, … }`：`align { ids, align }`、`distribute { ids, direction }`（≥3 个，两端不动中间均分）、`layout { ids, columns, gap_x?, gap_y? }`（网格，默认间距 60/80）、`place { id, ref, where, gap? }`、`style { ids, color?, stroke?, fill?, strokeStyle?, strokeWidth?, opacity?, roundness?, startArrowhead?, endArrowhead? }`、`layer { ids, to }`（front / back / forward / backward，`stamp` 整组联动）、`group { ids, ungroup? }`、`fit_text { ids }`（按文字把框调到够用，菱形 height 只抬下限）、`duplicate { ids, count?, texts?, place?, dx?, dy? }`（连同 `stamp` 子元素、组、两端都在里面的箭头；`texts` 第 k 份用第 k 条；新 id 进 `added`）、`graph { nodes, edges?, layout?, … }`（同 `canvas_graph`）。卡片只能挪位置、改大小和样式，内容字段（`html` / `data` / `title` / `note`）报错让去用 `canvas_html`，`add` 不收 `type: "html"` |
| `canvas_graph { nodes, edges?, layout?, page?, … }` | 用 nodes+edges 画流程图，自动算坐标；节点支持 `type`、`stamp`、`actor`、`prop` 混合排布；`layout` ∈ `layered`（自上而下）/ `layered_lr`（自左向右）/ `row` / `column` / `grid`（默认 layered，带标签边默认行距 108/列距 88，`layered_lr` 默认列距 128）；新图排在现有内容右边 |
| `canvas_run_steps { steps, append?, page? }` | 边讲边演（`steps: [{ scene?, say?, who?, host?, do?, pause?, duration? }]`，最多 40 步；`append: true` 接着上一段往下演）：服务端原子执行，界面像动画短片一样播放。写法见下面「表演」。`at` 在 say 里找不到或顺序不对：不拦，接在上一个动作后面，结果里一句「提示」（`structuredContent.notes`）。沿用上一遍的 id 再讲一次会换掉上一遍；长的讲解附「演出提示」。结果里说界面大约播多久 |
| `canvas_film { preview?, steps?, title?, path?, music?, voice?, host?, width?, height? }` | 把这一页最近一次讲解做成成片：1080p MP4，配音（`[tts]`，角色各有嗓门）、字幕、音效、配乐（`bright` / `calm` / `curious` / `none`）。`preview: true` 只出分镜图（每步一格，几秒钟；带 `steps` 只看这几步、每步多格），看完改好再出片。存到 `~/Movies/Dock/<标题>.mp4`（或 `path`，相对项目），重名加序号不覆盖；结果带路径和封面。要本机有 Chrome / Edge / Chromium（环境变量 `CANVAS_BROWSER` 可指定）。一次调用最多等约 50 秒就回进度，同样的参数再调一次接着等，不会重新开始 |
| `canvas_html { id?, title?, html?, old_string?, new_string?, data?, note?, x?, y?, width?, height?, on?, open?, page? }` | HTML 卡片的唯一入口：没有这个 `id` 就新建（要 `html` + `title`，默认 720×480 放在空地）；有就改——`old_string` → `new_string`（在最新版里恰好一处）或整页 `html` 出新版，`data` 只换数据（不出新版，页面经 `dock.onData` 就地重绘），`title` / 位置顺带；只给 `{ id, open }` 是打开看（不存盘、不出新版）。`open: "full"` 铺满面板；结果带 `focus`，卡片不在视野里界面就把画面移过去 |
| `canvas_pages { action?, page?, id?, title?, switch? }` | 管理多页 Tab（`list` / `create` / `switch` / `rename` / `delete`），支持通过名称或 `id` 定位页面（至少保留 1 页） |
| `canvas_library { query?, category?, preview? }` | 检索内置 48 个开源精选手绘组件（系统架构 `sys/*`、软件 Logo `logo/*`、架构图形 `arch/*`）和人物 / 物件的名字；`category` 还可以是 `roles` / `poses` / `moods` / `props` / `states` / `backdrops` / `fx` / `motions` / `emotes`，列出全部名字和说明；`preview: true` 附带 `id` 标注的图鉴 PNG。原来的火柴人 `person/*` 写了照认，换成同样身份的人物 |
| `canvas_guide { topics? }` | 画布用法（只读，无 UI）：不给主题回快速上手（工具表、流程、怎么讲清楚、示例、主题表）；`topics` 取 `film` / `cast` / `cards` / `steps` / `elements` / `practice` / `patterns` / `layout` / `palette` / `library` / `full`，或单个示例 `story` / `dialogue` / `flow` / `architecture` / `timeline` / `comparison` / `before-after` / `chart` / `plot` / `derivation` / `algorithm` / `code-change`；不认识的主题报错并列出可用的 |

### 表演（`canvas_run_steps`）

- **一场** `scene`：布景名，或 `{ id?, title?, backdrop, transition? }`（`page` / `pan` / `wipe` / `iris` / `fade` / `cut`）。每场是画板上 1600×900 的一格，三格一行，像连环画；
  场里的坐标从这一格的左上角算。之后的步骤都在这场里，再写同一个 `id` 就回到那一场，人还站在原处。不写 `scene` 就在整块画板上讲。
- **谁在说** `who`：场上某个人（或有 `mood` 的物件）的 id——冒气泡、张嘴、用自己的嗓门；这一步才登场、说完就退场都行（退场后剩下的半句走字幕）；写成了别的场景里的人，这一场正好有一个同角色的就由他说，没有就走字幕；不写是主持说，出字幕。`host`：`false` 不出场，或指定姿势 / 情绪。
- **动作**：每个可带 `at`（say 里的一个词，或秒数）、`duration`、`enter`（draw / pop / drop / grow / fly / walk / fade / none）、`exit`（erase / pop / poof / fly / walk / fade）。
  - 上场：`{ actor }`、`{ prop }`、`{ title, sub? }`、`{ text, pos }`、任何图形、`{ nodes, edges }`、`{ op: "html" }`；位置写 `pos`（列 far-left…far-right + 行 floor / lower / middle / upper / top）、`beside` / `above` / `below` / `on` 或坐标。
  - 表演：`{ act, pose | mood | hold | emote | state | level … }`、`{ move, to | along | dx/dy, how }`（walk / run / jump / fly / slide / sneak）、`{ motion, id }`、`{ exit, how }`。
  - 指给人看：`{ send: { from, to }, as? }`（把东西抛过去，`as` 写物件名或 `{ prop, text, color, mood }`；`along` 是光点沿箭头跑）、`{ bubble, text | prop, style }`、`{ fx, id | pos }`、`{ mark, how }`（手画圈、叉、勾、下划线…）、`{ point }`、`{ pulse }`、`{ camera }`。
  - 改图形：`update` / `delete` / `clear`（只清这一场）和 `ops` 的那几种。
- **换色**：物件写 `color`（色名或 `#rrggbb`）就换掉它占地最大的那一块颜色，每样都有效（太阳写 `red` 就是夕阳），彩虹除外。
- **布景**：`night` / `space` 是真的黑，前面的字和线自动换浅色、人描一圈浅边；布景自带的太阳、月亮、地球，台上另外放了一个就让位；
  `sunset` 里没写颜色的太阳是红的；写在布景上的字外面垫一圈底色；`paper` 是带淡方格和桌边的白纸。
- **重讲**：不带 `append`、又沿用上一遍的 id，就当成改了剧本从头讲：上一遍画的先收走，再演新的，`notes` 里说一句。用户自己画的不动。
  上一遍界面还没画完也可以重讲：收走的骨架同样留删除记录（版本往上走），界面晚到的旧存盘不认，没把图形交回来的骨架不算画好。
- **演出提示**：六步以上、分了场的讲解，结果里另附几条量出来的「好不好看」（`structuredContent.direction`，最多 4 条，`direct.rs`）：
  全程没人开口、台上没有脸、东西只画箭头不真的递过去、画面停太久、表情从头到尾一个样。只提示，不拦。
- **主持走位**：边走边画，绕开字幕、人和字；赶路要路过谁，就从那人身后绕过去；梯子架在谁跟前，也站到他身后。
- **名字**：53 个角色、54 种姿势、28 种情绪、171 样物件、19 种布景、18 种特效、16 种动作；常见同义词和中文名都认，认不出报错并给最像的几个。
  名单在 `assets/cast.json`（从 `dock-core/src/sketch` 生成），全表见 `canvas_guide { topics: ["cast"] }`。
- **存成什么**：人物、物件、布景是画板上的 `image` 元素，`customData` 带 `dockActor` / `dockProp` / `dockBackdrop`，图片是静止的样子；播放、看板、出片时由 `stage.ts` 逐帧画活的。能选中、拖动、连箭头。
- **边写边演**：模型还在写参数时，界面把写完的几步发给 `canvas_draft` 试算并立刻开演；追上了，主持就原地琢磨、头上冒出正在写的那句；写完无缝接到存下来的那份（试算和真跑用同一颗随机种子，结果逐字节一样）。
- **看板**：演完退后一步，整页分镜正好放满（不按 10% 取整）；深浅色跟着宿主走，画板里存的旧主题不算数。
- 平时直接 `canvas_edit` / `canvas_graph` 改图：先出淡淡的草稿，结果到了由主持几秒内一笔笔描实；用户一动手立刻全部显示。
- 宿主可以在 `hostContext.dockActivity`（`{ kind, text? }`）里告诉画布 Agent 正在干什么（listen / think / plan / recall / search / got / read / browse / write / draw / run / delegate / talk / wait / oops / done / error；怎么演在 `dock-core/src/sketch/acting.ts`，和桌面端 Spatial 的小人同一份），小搭档跟着做动作，不认识的当它不在；桌面端会送。

- 图形 `type`：`rectangle` `ellipse` `diamond` `text` `arrow` `line` `stamp` `image` `math` `slice` `axes`，以及 `{ "actor": … }` / `{ "prop": … }`（HTML 卡片走 `canvas_html`，见下面「HTML 卡片」）。
  - `image`：`svg` 内联 `<svg>` 标记（≤ 200 KB，不许 `<script>` / `<foreignObject>`；写坏了的——标签没关、裸的 `&`——当场退回并说在哪，不然浏览器不声不响地不画），按 `viewBox` 保持比例；存进场景 `files`（`dock-svg-<哈希>`，骨架引用的文件不被回收）。
  - `math`：`tex`（LaTeX，不带 `$`）、`fontSize`（默认 28）、`color` / `stroke`、`textAlign`；服务端先按估算尺寸存成骨架，界面用 MathJax 排成 SVG 图片（`dock-math-*` 文件）再存回；排不了的显示成红字 TeX。改 `tex` / 字号 / 颜色时已画好的退回骨架重排（同 id）。
  - 函数图像：`line` 带 `fn`（`x^2/4`、`sin(x+p)`；函数 `sin cos tan … sigmoid relu`，常数 `pi` `e`）、`domain`、`range?`、`p?`、`samples?`（默认 96），框 `x/y/width/height`；出了 `range` 的点不画，断成几段时多出来的段是子元素。`update` 改 `p` / `fn` / `domain` / `range` 重新采样；界面按函数逐帧求值做补间。
  - `slice`：饼图扇区，`center` + `radius` 或 `after`（接在上一个扇区后面），`share`（百分比）、`start?`，`text` 是标签（子元素）。
  - `axes`：坐标轴（一个逻辑图形 + 轴 / 刻度 / 标签子元素，`roughness` 0），`domain`、`range`、`xTicks`、`yTicks`、`xLabel`、`yLabel`、`fontSize`；`opacity: 0` 只当比例尺用。
- 坐标引用（`on`、线的 `points`、箭头 `from`/`to`、`via`、`point`、`move.along`、`send.along`）：`[x, y]`；`["图形"]` 中心；`["曲线", x]` 函数图像上的点（同一条曲线相邻两个引用沿曲线走）；`["坐标轴", x, y]` 读数。
- 线 / 箭头的 `points`：给了 `x`/`y` 时是相对偏移（Excalidraw 写法），没给时是画布坐标（可用引用）。箭头 `from`/`to` 也可以是坐标；给 `via` 时按途经点连，不再自动绕行。
- 字段：schema 的 `add` / `update` 项只列常用的平字段（`type` 枚举、`id`、`x`、`y`、`width`、`height`、`text`、`fontSize`、`color` 枚举、`from`、`to`、`stamp`、`opacity`；`update` 另有 `dx` / `dy`，`id` 可以是数组），`additionalProperties: true` 照收其余字段（写在工具描述和 `canvas_guide` 里）；`ops` 项列 `op` 枚举和 `ids`。全部字段：
  `stamp?`（如 `"logo/kubernetes"`，传入后自动作 `type: "stamp"`；外挂说明的字号跟 `fontSize`，默认 16）`id?` `x?` `y?` `on?`（中心放到坐标引用上）`width?` `height?`（`stamp` 单传其一按原比例缩放）`text?`（框内标签 / 替换或外挂 `stamp` 标题 / 箭头字 / 文字内容）`fontSize?`（文字，或框 / 箭头的标签）`fontFamily?`（hand / normal / code）`textAlign?`（文字：center / right 时 `x` 是中点 / 右边，界面量出真宽度后照锚点摆）`color?`（语义色板：`blue|violet|green|teal|orange|yellow|red|pink|gray|black`）`stroke?` `fill?`（`#rrggbb` 或 `transparent`）`fillStyle?`（solid / hachure / cross-hatch / zigzag）`strokeStyle?`（solid / dashed / dotted）`strokeWidth?` `roughness?`（0..3）`opacity?` `roundness?` `angle?`（弧度）`startArrowhead?` `endArrowhead?` `from?` `to?`（箭头两端的图形 / `stamp` id 或坐标）`via?`。`update` 另认 `dx` / `dy`（相对挪），`id` 可以是数组（同样的改动用在几个图形上）。
- `add` / `update` / `delete` / `ids` 必须是扁平数组。若误传恰好单键 `{"item": [...]}`（甚至套多层），服务端会自动剥掉并在结果里写「已自动去掉 item 包装层」；
  单个元素被拍平成对象（`"add": {"type": "rectangle", ...}`）、单个 id 写成字符串，服务端也当数组收下。
- 坐标（`x` / `y` / `width` / `height`）写数字或数字字符串都行；写成别的会直接报错，不会默默挪到默认位置。
- 数量与开关（`columns` / `count` / `limit` / `gap` / `dx` / `dy` / `clear` / `overview` …）数字和布尔写成字符串也认（`"2"`、`"true"`）。
- 工具失败时结果里带一句「这次收到：xxx=number ids=array」：一眼看出哪个参数没到服务端。
- 图形对象里写了不认识的字段（比如把 `text` 写成 `label`），结果里会回一句「忽略了不认识的字段：…」，并列出可用字段名。
- 工具结果只讲这次改了什么（新增 / 修改 / 删除的 id 与新坐标）；全量清单用 `canvas_read` 拿。
- 版面提示：改完量一量这次动过的图形（和连着它们的箭头），能量出来的问题回成「版面提示」（正文）与 `structuredContent.warnings`（`[{ text, fix? }]`），不拦改动。
  量得出改法的带 `fix`——一份可以原样交给 `canvas_edit` 的参数：重叠 / 文字互盖 → 把这次动过的那个往挪得最少、又不跟别的图形部分重叠的方向挪开（`update` 的 `dx` / `dy`）；只隔不到 16 → 沿隔开的方向推到 40；标签放不下 → `ops: [{ op: "fit_text" }]`；文字里有多转义一层的 `\n` / `\t`（收到的是奇数个反斜杠加 n / t，会原样画出反斜杠和字母；偶数个是要画出来的反斜杠、`\nabla` `\theta` `\textbf` 这类 LaTeX 命令不算；查文字元素、图形 / 箭头的标签、图章说明，用绑定文字自己的 id 改的算到容器上；扇区、坐标轴的标签不查）→ `update` 只退这一层，换成真正的换行 / 制表（不替模型自动换：画代码片段时就是要这两个字符）。正文里写成「修：canvas_edit {…}」。检查项：文字里字面的反斜杠转义、部分重叠、文字互相盖住、并排只隔不到 16、标签放不下、箭头穿过不是它两端的图形、线 / 箭头压字、箭头交叉、箭头上的字比箭头还长。半透明（`opacity` ≤ 40）的背景区、坐标轴 / 函数图像、同心扇区不算重叠；普通线（时间轴、道路）上放标记不算穿过。最多 10 条，再多只报个数。
- 没给位置：自动找一块空地（现有内容右边，横着排开，不叠在一起）。箭头给了两端、没给位置：从一端的边连到另一端的边。
- 删掉的图形留墓碑；清空后可以用同样的 id 重画。
- 挪了位置的图形：连在上面的箭头退回骨架重新连，**箭头 id 保持不变**（旧箭头留墓碑：界面把旧版本存回来时按版本比较，旧的赢不了，不会出现两个同 id 的箭头）。
- 只改了尺寸（`fit_text`）不重连箭头；只有位置变了才重连。
- `graph` 的节点默认 200×80（可给 `width`/`height`），横排、竖排、网格和分层都按各自真实宽高占位。分层顺着前进边取最长路，回边照样画但不改层。边的默认 id 是 `e-<from>-<to>`，同 from/to 的第二条边自动加序号。
- 间距类参数（`gap` / `gap_x` / `gap_y`）不能为负。

### 界面工具（面板开着时）

画布界面自己登记的工具（规范 `appCapabilities.tools`），只在右侧面板那份里给（内联那份是只读快照）。
面板开着时打开它的会话经 `use_tool` 调；面板关了就没了。源码 `dock-integrations/dock-mcp-apps/web/canvas/src/viewTools.ts`。

| 工具 | 作用 |
|---|---|
| `app_canvas__get_selection {}` | 用户当前选中的图形：id、类型、标签、位置尺寸 |
| `app_canvas__get_viewport {}` | 用户看着的画布区域、缩放，和视野里的图形 |
| `app_canvas__focus { ids, select? }` | 把用户的视图移到这些图形（可顺带选中）；只动视图，不改内容 |
| `app_canvas__snapshot { ids?, mode? }` | 截 PNG 看实际效果：`mode` = `thumbnail`（默认，长边最多 1600）/ `full`（原尺寸，看细节）；不给 `ids` 截全部 |

### 只给界面用的工具

`canvas_load { page?, sinceRev?, sincePage?, sinceManifestRev? }`、`canvas_save { page?, elements, consumed, appState, files, order? }`、
`canvas_card { card, version? }`（卡片的页面、数据、版本表）、`canvas_card_data { card, data }`（页面里 `dock.setData` 存回来，不出新版）、
`canvas_card_rollback { card, version, page? }`（把旧版拷成新的最新版，历史不丢）/
`canvas_draft { steps, append?, page? }`（试算还没写完的讲解，不落盘）/
`canvas_speech { text? }`（一句旁白的 WAV；不带 `text` 问配了语音服务没有，写错了带 `error`）（都是 `visibility: ["app"]`，不进模型工具表）。

### HTML 卡片

模型写一页自包含 HTML，界面放进画板上的卡片里跑。用来放看板、图表、报告、表格、对比、小工具、界面原型。

- **元素**：Excalidraw 的 `embeddable`，`link = dock-card://<卡片 id>`，`customData.dockCard = { id, title, v, d }`（`v` 最新版、`d` 数据版）。
  界面用 `renderEmbeddable` 画自己的 iframe；`v` / `d` 变了才去取（`canvas_card`），只换数据时把新数据推给页面、不重载。
  能连箭头、对齐、排版、复制（副本指着同一张卡片），删了只删元素、卡片文件留着。
- **卡片 id**：默认就是元素 id，项目里（跨页）唯一，撞了加 `-2`；只认 `[A-Za-z0-9_-]`（防路径穿越）。
- **双层沙箱**：画布界面本身是宿主的 MCP App iframe（握着 AppBridge）；卡片页面是它里面的子 iframe，只开 `allow-scripts`（不同源），
  碰不到外层的 DOM、AppBridge、宿主和用户文件。外层只收这几种消息（按 `event.source` 认卡片、按类型白名单收）：`ready`、`setData`、`send`、`error`；
  冒充的 JSON-RPC（`tools/call`、`ui/message`）外层和宿主都不理。子 iframe 沿用界面的 CSP：库和资源只能从 `cdn.jsdelivr.net` / `unpkg.com` /
  `cdnjs.cloudflare.com` / `esm.sh` 取（`fetch` 同），别的站点不通（原来的内置画布能连任意站点，收紧了）。
- **桥 `window.dock`**（注入在页面第一行、不换行，报错行号就是 `vN.html` 的行号）：`dock.data`、`dock.onData(fn)`、`dock.setData(obj)`（停 400ms 存回 `data.json`，模型用 `canvas_read { card }` 看得到）、
  `dock.send(text)`（外层出一条「页面想发给 Agent」，用户点「发送」才经 `ui/message` 发）。`localStorage` 换成内存版。
- **离线库**：`<script src="dock:lib/chart.js"></script>`（Chart.js 4，全局 `Chart`），界面换成内联的 `data:` URL。
- **报错**：页面没接住的报错显示在卡片操作栏上（版本 + 行号），带「让 Agent 修复」（点了才发）和「忽略」。
- **反馈给模型（不发消息）**：卡片的报错、被沙箱（CSP）拦下的资源（桥听 `securitypolicyviolation`，每张卡片最多记 5 个）、用户在页面里 `setData` 改了数据，
  都写进画布界面的 `ui/update-model-context`（Dock 在下一步交给模型），一张卡片一句，带元素 id 与「`canvas_read { card }` 看」。Agent 再改这张卡片（`v` / `d` 变了）就不再提「改了数据」；
  报错在页面重载新版本时清掉，被拦下的资源条用户点「知道了」清掉。
- **截图与导出视频**：Excalidraw 导出时只会把卡片画成一个写着 `dock-card://…` 的框。`snapshot` 界面工具和导出 MP4 之前，画布先请每张显示着的卡片给自己画一张
  （`cardSnap.ts`：按活文档画背景色、边框、文字、`<canvas>`、`data:` / `blob:` 图片、内联 `<svg>`；渐变、阴影、伪元素、外站图片不画，是近似图），
  合成「标题栏 + 页面」图片换掉卡片元素。不在视野里的卡片（Excalidraw 只给看得见的卡片挂 iframe，挂过又滚出去的会被藏成 0×0）
  在屏幕外临时开一份同样大小的页面截完就关；实在截不到的画成写着卡片标题的占位图。视频里卡片是导出开始时那一刻的样子。
  （html2canvas 这类先把文档克隆进子 iframe 的库在不同源沙箱里用不了：子 iframe 也是另一个不透明源。）WebKit（macOS 桌面端的 WKWebView）在不同源的沙箱里把报错抹成
  `Script error.`：桥把定时器、动画帧、事件监听的回调包一层 try/catch，从 stack 里取行号；页面加载时顶层脚本的错包不到，照实说「浏览器内核没给细节」。
- **操作**：选中卡片（或卡片报错、页面想发话）时卡片下方浮一条操作栏：版本下拉（看旧版 → 回滚到这一版 / 回到最新）、⤢ 铺满面板、导出
  （自包含 HTML：库内联、数据写在桥里，离线双击能开，经 `ui/download-file`；复制源码）。铺满面板还有「页面 / 源码 / 数据」三页签（源码标出报错行），Esc 回画板。
  卡片右上角 ↗ 也是铺满打开。画板上的卡片先点一下选中、再点（或双击）才进得去页面（Excalidraw 的规矩）；选中卡片时属性面板和链接浮层不出。

### 落盘

```text
<DATA_ROOT>/<项目目录名>-<哈希>/
  scene.lock                   项目级排他锁
  pages.json                   多页索引（active、rev、pages: [{ id, title }]）
  scene.json                   默认页 `main` 的场景（向后兼容历史单页文件）
  pages/<page_id>.json         其余分页的场景文件
  cards/<card_id>/             HTML 卡片（不进场景文件）
    meta.json                  { id, title, createdMs, updatedMs, dataUpdatedMs, dataRev, versions: [{ n, note, createdMs, bytes }] }
    v1.html …                  每版一份完整 HTML（上限 2 MB）；回滚 = 把旧版拷成新版
    data.json                  数据一份，不分版本（上限 4 MB）
  scene: { type: "dock-canvas", rev, elements: [Excalidraw 元素…], pending: [骨架…], appState, files, trace: [最新一次分步施工的回放记录（v2）…] }
```

- 根目录优先级：`CANVAS_DATA_DIR` > `$DOCK_HOME/apps/canvas` > `~/.dock/apps/canvas`。
- 项目目录优先读 `_meta["dock/cwd"]`、兼容通用 `_meta["cwd"]`/`_meta["workspaceFolder"]`、`CANVAS_CWD` 或 `--cwd`；没带的归 `default`。
- 目录名 = 安全单段目录名 + 完整路径的 8 位哈希（不再依赖 `dock-base`），同一项目多个并发客户端共用同一把 `scene.lock`。
- 文件坏了（解析不了）：原文件改名成 `scene.json.corrupt-<毫秒>` 留着，从空画布开始，工具结果里说一句；
  读不了（权限、IO）直接报错，不当空画布写回去。
- `pending`：Agent 加的图形先存成 Excalidraw 骨架；界面打开时画成完整元素（箭头路径、标签排版）存回来。
  没开过界面时 `canvas_read` 标「待画」。
- 合并按元素 `version`（大的赢，同版本 `versionNonce` 小的赢，同 Excalidraw）；每次有变化 `rev + 1`。
- 整个文件上限 24 MB（含粘贴的图片）；写临时文件（带进程号）再改名。
- 卡片文件在存场景之前写（场景指着的版本得在磁盘上）；一次调用里有一条不合法，卡片文件和场景都不写。
- 图片（`files`）每次存都回收：只留还在的图片元素、还没画出来的骨架（内联 SVG）、一天内删掉的图片元素引用的。
- 界面存回来的元素至少要有 `id`、`type`、数字 `version`，缺了的不收。

### 界面

- 内联只看；面板里完整编辑。用户改的按版本存回去，并经 `ui/update-model-context` 把「改了什么、选中了什么」
  交给模型（下一步的 system-reminder，只留最新一份）。
- Agent 改了（收到 tool-result，或轮询发现 `rev` 变了）就重载、合并进画布。
- 分步回放（`web/canvas/src/timeline.ts`）：服务端的回放记录（`scene.trace`，只留最新一次 run）第 1 条带施工前的场景 `base` 和施工后的图层顺序 `order`，
  每步一条记录带 `say` / `pause` / `duration` 和 `beats`（`do` 里每个动作一拍：这一拍改了哪些元素 `set` / `setPending` / `drop`、`at`、`duration`、`enter`、提示 `cue`、`move` 的路径）。
  界面据此算任意时刻的画面：新元素画进来（框从角上拖出、线和箭头沿路径长出、文字逐字打出、框里的标签在框画完后打字、图章 / 图片淡入），
  变了的补间（位置、尺寸、颜色、透明度、点；函数图像的 `p` 按函数逐帧求值），删掉的淡出，`move` 沿路径走，子元素跟着父元素；
  同一个元素前一段还没演完又变了（比如正沿路径走时被连上箭头、改了颜色），新的一段只接管变了的属性，叠在上面演，不打断前一段；
  时间按配音的真实长度排，没有配音按字幕估算（每秒约 4.2 个音节、一个汉字一个音节），`at` 对齐到念那个词的时刻；镜头默认框住这一步画的东西（已经看得见就不动、整板放不下就只框这一步），
  `camera` / `focus` 指定；远距离换场景时镜头先拉远再推近，并多给一点时间。回放时画布只看（点画布先暂停），面板里能拖进度、点步骤跳过去、0.5×–2× 倍速、朗读字幕（见下「配音」，画面等声音读完）、
  导出 MP4、⏭ 回到可编辑的画布（清掉补间出来的半成品再载入最新场景）。旧格式（每步整板快照）的记录照样能放。
- 配音（crate `dock-tts`，界面 `web/canvas/src/narration.ts` / `voice.ts`）：用户级 `config.toml` 写了 `[tts]`（任何 OpenAI 兼容的 `/audio/speech`）就用它，没写用浏览器语音合成。
  - 一句一句合成，从正在看的那一步起排队；播到还没合成好的一步就停在开头等，进度条旁写「配音合成中…」。合成好一句，时间轴按真实长度重排，停在原来那一步的原处。
  - 合成失败重试一次，再失败整段换系统语音并说明原因（不会一半一个声音）；关掉再打开朗读就重新试。`[tts]` 写错了也说明原因，不当成没配。
  - 换了地址、模型或音色，打开朗读 / 导出时按新的重新合成，之前的不再用。
  - 导出 MP4 时先备齐每一句再逐帧画，音轨是 AAC（不支持时 Opus）。有一句合成不了，就导出无声的并说明。
  - 同一句话只合成一次，缓存在 `$DOCK_HOME/cache/tts/`。同名音色换了录音，Dock 不知道，要删掉这个目录才会重新合成。
  - 合成不占项目锁：等声音的时候画布照样能改。旁白文字会发给 `[tts]` 指的服务，所以只认用户级配置，项目里的不算。
- 导出视频（`web/canvas/src/exportVideo.ts`）：1920×1080、30 fps，逐帧用播放时同一套舞台（`Show.draw`）画，字幕画进画面，
  声音混成一条（配音 + 音效 + 配乐）按 BS.1770 拉到 -17 LUFS 左右，文件按片名起名（片头大字 > 第一场的名字 > 页名）。
  WebCodecs（mediabunny）在本机编码成 MP4（H.264，不支持时退到 VP9 / AV1），经 MCP Apps 的 `ui/download-file` 交给宿主存；宿主不支持时走浏览器下载。
  WebKit 报的颜色范围是错的（写的是有限范围，报全范围，播放时发灰），写进容器前一律改成有限范围。
  桌面端宿主（`dock-gui` 的 `AppFrame`）声明 `downloadFile`，弹「存储为」对话框写盘（Tauri 命令 `save_base64_file`，写到哪儿只由对话框决定）。
- Agent 还在写参数时（`tool-input-partial`）先画半透明草稿（`web/canvas/src/live.ts`）：
  - 位置照服务器算（`add_one` / `free_slot` / `graph_positions`），结果到了同一帧换成真的；
  - 改 / 删 / 排版类的目标高亮成 Agent 选中的样子；
  - 画布上有个「Agent」光标停在它正在画的地方，不在视野里就挪过去；
  - 草稿 id 带 `dock-live:`，不存回服务器、不交给模型。
- 资源 CSP 只在 `resourceDomains` 放开 `https://esm.sh`（字体走 `@font-face`，不开 `connect-src`）：
  Excalidraw 的手写字体从那里取，离线退回系统字体。
- 改界面：`cd dock-integrations/dock-mcp-apps/web/canvas && npm ci && npm run build`（产物拷进 `dock-integrations/dock-mcp-apps/assets/`，随源码提交）。
  单文件打包时 mermaid（文字转图表）和多语言换成空模块，只留简体中文。公式排版（MathJax + TeX 字体）与视频编码（mediabunny）打进单文件，离线可用，产物约 6.7 MB。
