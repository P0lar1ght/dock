// 会话节点上的小人：按预设 / 来历认角色（一眼认出是谁），表情跟着状态走。
// 只在 GUI 里按名字对应，不往预设里加键：认不出的就是最简火柴人。

import type { Lineage } from "dock-core";
import type { CardStatus } from "./hosts";
import type { StampId } from "./stamps";

/** 角色 → 小人：编码戴平顶帽、审查是绅士、浏览 / 调研背手机、定时任务拄拐杖、模型派出来的是小孩。 */
const ROLES: { test: RegExp; stamp: StampId }[] = [
  { test: /review|审查|审阅|warden|守望/i, stamp: "person/gentleman" },
  { test: /brows|research|search|调研|浏览|研究|搜索/i, stamp: "person/girl" },
  { test: /cron|schedul|loop|watch|定时|巡检/i, stamp: "person/elder" },
  { test: /code|coding|dev|cordis|编码|开发|编程/i, stamp: "person/guy" },
];

/** 不看状态的角色小人。 */
export function roleFigure(preset: string, presetId: string | null, lineage: Pick<Lineage, "by"> | null): StampId {
  // 模型 / 工作流 / 插件分出来的会话（子代理升格、独立会话）：小一号的小孩。
  if (lineage && lineage.by !== "user") return "person/child";
  const name = `${presetId ?? ""} ${preset}`;
  return ROLES.find((r) => r.test.test(name))?.stamp ?? "person/user";
}

/** 画在节点上的小人：完成换笑脸、出错换 ಠ_ಠ，别的状态是角色本身。 */
export function figureFor(status: CardStatus, role: StampId): StampId {
  if (status === "done") return "person/happy";
  if (status === "failed") return "person/sad";
  return role;
}
