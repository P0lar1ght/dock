// 一轮说完：回复里说到的文件、命令、测试，旁边挂上刚才那次调用当依据；它自己说没验证的，挂一张虚线的提醒。
// 对法见 evidence.ts（只按字面对）；这里管把字的位置量出来、画成右边的卡。

import { useEffect, useRef, useState, type ReactNode } from "react";
import { changesOfCall, type CallChanges, type Turn } from "dock-core";
import { hasToolBody, ToolBody } from "../../../components/ToolCard";
import { diffLines } from "../../../components/tools/specs";
import { useTurnChanges } from "../../../dock/store";
import { TONES, TYPE, ex } from "../theme";
import { stampForTool } from "../stamps";
import { called, kindOf, newText, parseTests, patternRe, pattern, readRows, readWindow, shortResult, targetOf, verbOf, type ToolItem } from "./acts";
import { StageCard } from "./card";
import type { Mark, Spot } from "./director";
import { evidenceOf, type Evidence } from "./evidence";
import { Touched, useCallChanges } from "./changes";
import { useStage } from "./context";
import { CardHead, TestsOf } from "./row";

/** 过程收进「用时」那一行要一会儿：收完再把依据摆出来。 */
const AFTER_FOLD_MS = 620;
const UNVERIFIED = { tone: ex("#e8590c"), bg: ex("#fff9db") };

type Flat = { text: string; nodes: { node: Text; from: number }[] };

/** 回复里看得见的字拼成一段纯文本（一块一行，代码块不要），记下每个文字节点从哪开始。 */
function flatten(root: HTMLElement): Flat {
  const nodes: Flat["nodes"] = [];
  let text = "";
  let block: Element | null = null;
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT, (n) => (n.parentElement?.closest("pre, svg, button, .katex") ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_ACCEPT));
  while (walker.nextNode()) {
    const node = walker.currentNode as Text;
    const own = node.parentElement?.closest("p, li, h1, h2, h3, h4, td, th, blockquote, div") ?? null;
    if (own !== block && text) text += "\n";
    block = own;
    nodes.push({ node, from: text.length });
    text += node.data;
  }
  return { text, nodes };
}

export function StageReply({ turn, threadId, children }: { turn: Turn; threadId: string; children: ReactNode }) {
  const { layout } = useStage();
  const root = useRef<HTMLDivElement>(null);
  const flat = useRef<Flat | null>(null);
  const done = turn.status !== "running";
  const [watched] = useState(!done);
  const [found, setFound] = useState<Evidence[]>([]);
  const wide = layout.mode !== "inline";
  const changes = useTurnChanges(threadId);
  useEffect(() => {
    if (!done || !wide) {
      setFound([]);
      return;
    }
    const t = window.setTimeout(
      () => {
        if (!root.current) return;
        flat.current = flatten(root.current);
        setFound(evidenceOf(flat.current.text, turn.items, (id) => changesOfCall(changes, id)?.files.map((f) => f.file.path) ?? []));
      },
      watched ? AFTER_FOLD_MS : 0,
    );
    return () => window.clearTimeout(t);
  }, [done, wide, turn, watched, changes]);

  /** 这几个字现在在哪：重排、换主题重画过就重新拼一次。 */
  const spot = (e: Evidence): Spot | null => {
    const el = root.current;
    // 过程展开着：那几次调用就在上面，不用再挂一遍；「没依据」的照挂。
    if (!el || (e.item && el.parentElement?.querySelector(':scope > .fold[data-open="true"]'))) return null;
    if (!flat.current || flat.current.nodes.some((n) => !n.node.isConnected)) flat.current = flatten(el);
    const { nodes } = flat.current;
    const a = nodes.filter((n) => n.from <= e.start).pop();
    const b = nodes.filter((n) => n.from < e.end).pop();
    if (!a || !b) return null;
    const range = document.createRange();
    range.setStart(a.node, Math.min(a.node.data.length, e.start - a.from));
    range.setEnd(b.node, Math.min(b.node.data.length, e.end - b.from));
    // 开场的放大动画会把视口坐标一起缩放：换算回内容自己的尺寸。
    const content = el.closest<HTMLElement>("[data-od-content]");
    if (!content || !content.offsetWidth) return null;
    const base = content.getBoundingClientRect();
    const k = base.width / content.offsetWidth || 1;
    const marks: Mark[] = [];
    for (const r of range.getClientRects()) {
      if (r.width < 1) continue;
      const y = (r.bottom - base.top) / k;
      const x0 = (r.left - base.left) / k;
      const x1 = (r.right - base.left) / k;
      const line = marks.find((m) => Math.abs(m.y - y) < 6);
      if (line) {
        line.x0 = Math.min(line.x0, x0);
        line.x1 = Math.max(line.x1, x1);
      } else marks.push({ x0, x1, y });
    }
    const last = marks[marks.length - 1];
    return last ? { y: last.y - 9, folded: false, marks } : null;
  };

  return (
    <div ref={root} className="flex flex-col gap-3">
      {children}
      {found.map((e) => (
        <EvidenceCard key={`${e.item?.id ?? "?"}:${e.start}`} id={`why:${turn.id}:${e.item?.id ?? e.start}`} evidence={e} spot={() => spot(e)} fresh={watched} threadId={threadId} />
      ))}
    </div>
  );
}

function EvidenceCard({ id, evidence, spot, fresh, threadId }: { id: string; evidence: Evidence; spot: () => Spot | null; fresh: boolean; threadId: string }) {
  const [open, setOpen] = useState(false);
  const { item } = evidence;
  const changed = useCallChanges(threadId, item?.id ?? "");
  if (!item) {
    return (
      <StageCard id={id} spot={spot} fresh={fresh} tone={UNVERIFIED.tone} dashed bg={UNVERIFIED.bg}>
        <div className="flex flex-col gap-0.5 px-3 py-2">
          <span className="sw-hand text-[15px] leading-[1.35]" style={{ color: UNVERIFIED.tone }}>
            这句还没有依据
          </span>
          <span className={TYPE.body}>它自己说没验证过，要紧的话让它验一遍。</span>
        </div>
      </StageCard>
    );
  }
  const { name } = called(item);
  const kind = kindOf(name);
  const bad = item.status === "failed";
  const openable = hasToolBody({ tool: item.name, args: item.arguments, output: item.output, status: item.status, threadId, itemId: item.id, images: item.images });
  const target = targetOf(item).text;
  const title = kind === "shell" ? target : `${verbOf(item) ?? ""} ${target}`.trim();
  return (
    <StageCard id={id} spot={spot} fresh={fresh} tone={bad ? TONES.failed.stroke : kind === "read" || kind === "search" || kind === "web" ? TONES.running.stroke : TONES.done.stroke} onClick={openable && !open ? () => setOpen(true) : undefined} title={open ? undefined : "点开看那次调用的全文"}>
      <CardHead stamp={stampForTool(name)} title={title} meta={bad && kind !== "shell" ? "没成" : shortResult(item, changed)} onClose={open ? () => setOpen(false) : undefined} />
      {open ? (
        <div className="od-full thin-scroll">
          <ToolBody tool={item.name} args={item.arguments} output={item.output} status={item.status} threadId={threadId} itemId={item.id} images={item.images} approval={item.approval} />
        </div>
      ) : (
        <Excerpt item={item} changed={changed} />
      )}
    </StageCard>
  );
}

/** 依据里最要紧的两三行。 */
function Excerpt({ item, changed }: { item: ToolItem; changed: CallChanges | null }) {
  const { args } = called(item);
  const kind = kindOf(called(item).name);
  if (kind === "shell" && parseTests(item.output)?.cases.length) return <div className="px-3 pb-2.5"><TestsOf item={item} /></div>;
  if (kind !== "edit" && kind !== "write" && changed) {
    return (
      <div className="px-3 pb-2.5">
        <Touched changes={changed} />
      </div>
    );
  }
  if (kind === "shell") return null;
  if (item.status === "failed") return <div className={`${TYPE.mono} line-clamp-2 px-3 pb-2.5 [overflow-wrap:anywhere]`} style={{ color: TONES.failed.text }}>{item.output.replace(/^Error:\s*/, "").trim()}</div>;
  if (kind === "edit" || kind === "write") {
    const before = typeof args.old_string === "string" ? args.old_string : "";
    const added = diffLines(before ? before.split("\n") : [], newText(args).split("\n")).filter((r) => r.kind === "add" && r.text.trim().length > 2);
    if (!added.length) return null;
    return (
      <div className="od-code px-3 pb-2.5">
        {added.slice(0, 2).map((r, i) => (
          <span key={i} className="od-row od-add">
            + {r.text.trim()}
          </span>
        ))}
      </div>
    );
  }
  if (kind === "read") {
    const rows = readWindow(readRows(item.output, Number(args.offset) || 1), patternRe(pattern(args)), 2).rows.filter((r) => r.text.trim());
    if (!rows.length) return null;
    return (
      <div className="od-code px-3 pb-2.5">
        {rows.map((r) => (
          <span key={r.n} className="od-row">
            <i className="od-n">{r.n}</i>
            {r.text}
          </span>
        ))}
      </div>
    );
  }
  return null;
}
