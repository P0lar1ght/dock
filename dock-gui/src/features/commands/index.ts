// 桌面端自己的命令（敲「/」列出来的那些）。别的功能的命令在它自己的目录里登记（行为轨迹、审查）。
// 规矩：做桌面端的动作，不去跑终端的命令；终端有、这里没有的，敲了会说明那是终端里的。

import { effortStops } from "../../dock/effort";
import type { ComposerSettings } from "../../model";
import { registerCommand, askApp, type CommandHost } from "../registry";

/** 和输入框里的滑杆同一份档位（带「默认」）。 */
const stopsOf = (s: ComposerSettings) => effortStops(s.reasoningOptions, s.reasoning, s.reasoningDefault);

const ONLY_MAIN = "这个窗口里做不了，回主窗口再用。";

const openContext = (host: CommandHost) => (host.settings.context ? host.openContext() : host.say("还没有数据，发过一句话再看。"));

/** 已经有目标时，`/goal 暂停` 这几个词是在管它，不是新目标。 */
const GOAL_WORDS: Record<string, "pause" | "resume" | "clear"> = { pause: "pause", 暂停: "pause", resume: "resume", 继续: "resume", clear: "clear", 清除: "clear" };

registerCommand(
  {
    name: "new",
    description: "开一个新对话，这里的留着",
    run: (host) => {
      if (host.draft) host.say("这里就是新对话，直接说吧。");
      else if (!askApp("dock:new-chat")) host.say(ONLY_MAIN);
    },
  },
  {
    name: "resume",
    aliases: ["sessions"],
    description: "找以前的会话接着聊",
    run: (host) => {
      if (!askApp("dock:find-session")) host.say(ONLY_MAIN);
    },
  },
  {
    name: "goal",
    description: "设一个目标，一直做到完成",
    run: async (host, args) => {
      const word = host.settings.goal ? GOAL_WORDS[args.toLowerCase()] : undefined;
      if (word === "pause") await host.store.pauseGoal(host.threadId);
      else if (word === "resume") await host.store.resumeGoal(host.threadId);
      else if (word === "clear") await host.store.clearGoal(host.threadId);
      else if (!args) host.armGoal();
      // 没发出去：字放回输入框，改改再发。
      else if (!(await host.startGoal(args))) host.fill(`/goal ${args}`);
    },
  },
  {
    name: "schedule",
    aliases: ["loop", "cron"],
    description: "定时或循环做一件事",
    run: (host, args) => {
      // `/loop 10m 看看 CI`：开头的间隔直接填好。
      const every = /^(\d+)\s*(m|min|h|d|分钟|分|小时|天)\s+/.exec(args);
      const unit = every ? (/^m|分/.test(every[2]) ? 60 : /^h|小时/.test(every[2]) ? 3600 : 86_400) : 0;
      const seed = { prompt: every ? args.slice(every[0].length) : args, everySecs: every ? Number(every[1]) * unit : null, threadId: host.draft ? null : host.threadId };
      if (!askApp("dock:new-schedule", seed)) host.say(ONLY_MAIN);
    },
  },
  {
    name: "context",
    aliases: ["usage"],
    description: "看上下文占用和这个会话的用量",
    run: openContext,
  },
  {
    name: "compact",
    description: "压缩上下文，腾出地方",
    needsSession: true,
    run: (host) => (host.store.getThread(host.threadId).turns.length ? host.compact() : host.say("还没有可压缩的内容。")),
  },
  {
    name: "model",
    description: "换模型",
    options: ({ settings }) => settings.models.map((m) => ({ value: m.id, label: m.label, note: m.id === settings.modelId ? "当前" : m.id === m.label ? "" : m.id })),
    run: (host, args) => {
      if (!args) return host.fill("/model ");
      const q = args.toLowerCase();
      const model = host.settings.models.find((m) => m.id.toLowerCase() === q || m.label.toLowerCase() === q);
      if (!model) return host.say(`没有叫「${args}」的模型。敲 /model 加空格看有哪些。`);
      host.setModel(model.id);
      host.say(`已切换到 ${model.label}`);
    },
  },
  {
    name: "effort",
    description: "调推理强度",
    options: ({ settings }) =>
      stopsOf(settings).map(({ id, name }) => ({ value: id, label: name, note: [id === name ? "" : id, id === settings.reasoning ? "当前" : ""].filter(Boolean).join(" · ") })),
    run: (host, args) => {
      if (!args) return host.fill("/effort ");
      const stop = stopsOf(host.settings).find((s) => s.id === args.toLowerCase() || s.name === args);
      if (!stop) return host.say(`这个模型没有「${args}」这一档。敲 /effort 加空格看有哪些。`);
      host.setReasoning(stop.id);
      host.say(`推理强度：${stop.name}`);
    },
  },
  { name: "browser", description: "打开浏览器面板", needsSession: true, run: (host) => host.openPanel("browser") },
  { name: "computer", aliases: ["desktop"], description: "打开桌面面板", needsSession: true, run: (host) => host.openPanel("desktop") },
  {
    name: "skills",
    description: "看有哪些技能",
    run: (host) => {
      if (!askApp("dock:open-settings", "skills")) host.say(ONLY_MAIN);
    },
  },
  // 菜单本身就是帮助。
  { name: "help", aliases: ["?"], description: "看有哪些命令", hidden: true, run: (host) => host.fill("/") },
);
