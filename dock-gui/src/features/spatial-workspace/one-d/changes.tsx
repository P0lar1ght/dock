// 改了哪些文件：一轮说完那张手绘卡「改了 N 个文件」，和每次调用自己那几个文件（命令卡、子代理卡、依据卡里）。
// 数据是 Dock 的每轮改动（编辑工具改的 + 命令跑的时候盘上变了的）；取 diff、撤销在 features/turn-changes。

import { useLayoutEffect, useMemo, useRef, useState } from "react";
import { changesOfAgent, changesOfCall, type CallChanges, type DiffFile, type TurnFileChange } from "dock-core";
import type { FileDiff, TurnChangesView } from "../../registry";
import { changesTitle, gitMoveText, viaText } from "../../turn-changes/words";
import { useThreadSelector, useTurnChanges } from "../../../dock/store";
import { CARD_BG, INK, TONES, TYPE, ex } from "../theme";
import { shortNames } from "./acts";
import { useStage } from "./context";
import { SketchBox, useSize } from "./sketch";

/** 主对话里这次调用改了什么。 */
export function useCallChanges(threadId: string, itemId: string): CallChanges | null {
  const all = useTurnChanges(threadId);
  return useMemo(() => changesOfCall(all, itemId), [all, itemId]);
}
export function useAgentChanges(threadId: string, agentId: string | null): CallChanges | null {
  const all = useTurnChanges(threadId);
  return useMemo(() => (agentId ? changesOfAgent(all, agentId) : null), [all, agentId]);
}

/** `+8 −3`：绿加红减，没有的那半不写。 */
export function Counts({ added, removed, both = false }: { added: number; removed: number; both?: boolean }) {
  return (
    <span className="shrink-0 tabular-nums">
      {(both || added > 0) && <span style={{ color: TONES.done.text }}>+{added}</span>}
      {(both || (added > 0 && removed > 0)) && " "}
      {(both || removed > 0) && <span style={{ color: TONES.failed.text }}>−{removed}</span>}
    </span>
  );
}

/** 一次调用改了的几个文件，一行一个，多了只说还有几个。 */
export function Touched({ changes, max = 3 }: { changes: CallChanges; max?: number }) {
  const names = shortNames(changes.files.map((f) => f.file.path));
  const rest = changes.files.length - max;
  return (
    <div data-od-touched className="flex flex-col gap-[3px]">
      {changes.files.slice(0, max).map(({ file, added, removed }, i) => (
        <div key={file.absPath} title={file.path} className="flex min-w-0 items-baseline gap-2">
          <span className="sw-hand shrink-0 text-[13.5px] leading-none text-ink-3">{verbFor(file)}</span>
          <span className={`${TYPE.mono} min-w-0 truncate ${file.status === "deleted" ? "line-through" : "!text-ink"}`}>{names[i]}</span>
          <span className={`${TYPE.mono} ml-auto`}>{file.skipped ? <span className="text-ink-4">{file.skipped}</span> : <Counts added={added} removed={removed} />}</span>
        </div>
      ))}
      {rest > 0 && <div className={TYPE.meta}>还有 {rest} 个文件</div>}
      {changes.git.map((g, i) => (
        <div key={i} className={TYPE.meta}>
          {gitMoveText(g)}
        </div>
      ))}
    </div>
  );
}

const verbFor = (file: TurnFileChange) => (file.renamedFrom ? "挪了" : file.status === "added" ? "新建" : file.status === "deleted" ? "删了" : "改了");

/** 收起的卡上那一句：一个文件报名字，几个报个数。 */
export function TouchedLine({ changes, lead }: { changes: CallChanges; lead?: string }) {
  const [only] = changes.files;
  const head = lead ? <span className="text-ink-3">{lead} · </span> : null;
  if (!only) return <>{head}{gitMoveText(changes.git[0])}</>;
  return (
    <>
      {head}
      {changes.files.length === 1 ? (
        <>
          {verbFor(only.file)} <span className="font-mono text-[12px]">{shortNames([only.file.path])[0]}</span>
        </>
      ) : (
        `动了 ${changes.files.length} 个文件`
      )}{" "}
      <span className="font-mono text-[12px]">
        <Counts added={changes.added} removed={changes.removed} />
      </span>
    </>
  );
}

// ---- 一轮说完的那张卡 ----

/** 先列这么多行，再多的点开看。 */
const ROWS = 8;
/** 刚说完的：框当场画出来，一行行写上去。翻历史翻出来的直接在那儿。 */
const FRESH_MS = 4000;

export function StageChanges({ threadId, turnId, changes, diffOf, loadDiff, revert, confirming, busy, note }: TurnChangesView) {
  const { director } = useStage();
  const box = useRef<HTMLDivElement>(null);
  const { w, h } = useSize(box);
  const endedAt = useThreadSelector(threadId, (t) => t.turns.find((x) => x.id === turnId)?.endedAt ?? 0) ?? 0;
  const [fresh] = useState(() => Date.now() - endedAt < FRESH_MS);
  const [all, setAll] = useState(false);
  const [open, setOpen] = useState<string | null>(null);
  // 展开、收起会把下面的东西推动：右边的卡和小人跟着重摆。
  useLayoutEffect(() => director.invalidate(), [director, h]);

  const { files, reverted } = changes;
  const names = shortNames(files.map((f) => f.path));
  const shown = all ? files : files.slice(0, ROWS);
  const more = files.length - shown.length;
  return (
    <div ref={box} data-od-changes className={`relative w-max min-w-[272px] max-w-full self-start rounded-[9px] ${fresh ? "enter-fade" : ""}`} style={{ background: CARD_BG }}>
      <SketchBox w={w} h={h} seed={47} tone={reverted ? TONES.idle.stroke : ex("#868e96")} draw={fresh} />
      <div className="relative flex h-10 items-center gap-4 pl-4 pr-3.5">
        <span className="sw-hand text-[17px] leading-none" style={{ color: reverted ? TONES.idle.text : INK }}>
          {reverted ? `撤回了 ${files.length} 个文件的改动` : changesTitle(changes, "改了")}
        </span>
        {!reverted && files.length > 0 && (
          <button type="button" disabled={busy} onClick={revert} title="把这一轮改过的文件恢复成这一轮之前的样子（之后又被改过的不动）" className="sw-hand ml-auto rounded px-1 text-[14px] leading-none text-ink-4 hover:text-ink disabled:opacity-50" style={confirming ? { color: TONES.failed.text } : undefined}>
            {busy ? "在撤…" : confirming ? "真的撤回？" : "撤回"}
          </button>
        )}
      </div>
      <div className="relative flex flex-col px-2 pb-2.5">
        {shown.map((file, i) => (
          <Row
            key={file.absPath}
            file={file}
            name={names[i]}
            struck={reverted || file.status === "deleted"}
            delay={fresh ? 260 + i * 70 : null}
            open={open === file.path}
            diff={open === file.path ? diffOf(file.path) : null}
            onToggle={() => {
              if (open !== file.path) loadDiff();
              setOpen(open === file.path ? null : file.path);
            }}
          />
        ))}
        {(more > 0 || changes.omitted > 0 || changes.git.length > 0) && (
          <div className={`${TYPE.meta} flex flex-col gap-0.5 px-2 pt-1`}>
            {more > 0 && (
              <button type="button" onClick={() => setAll(true)} className="self-start hover:text-ink">
                还有 {more} 个，全列出来
              </button>
            )}
            {changes.omitted > 0 && <span>改得太多，另有 {changes.omitted} 个没记下来</span>}
            {changes.git.map((g, i) => (
              <span key={i}>{gitMoveText(g)}</span>
            ))}
          </div>
        )}
        {note && (
          <div className={`${TYPE.body} max-w-[460px] px-2 pt-1.5`} style={{ color: TONES.waiting.text }}>
            {note}
          </div>
        )}
      </div>
    </div>
  );
}

function Row({ file, name, struck, delay, open, diff, onToggle }: { file: TurnFileChange; name: string; struck: boolean; delay: number | null; open: boolean; diff: FileDiff | null; onToggle: () => void }) {
  const via = viaText(file);
  const from = file.renamedFrom ? shortNames([file.renamedFrom, file.path])[0] : null;
  return (
    <div className={delay === null ? "" : "enter-up"} style={delay === null ? undefined : { animationDelay: `${delay}ms`, animationFillMode: "backwards" }}>
      <button type="button" onClick={onToggle} title={file.renamedFrom ? `${file.renamedFrom} → ${file.path}` : file.path} aria-expanded={open} className="flex h-7 w-full items-center gap-6 rounded-[5px] px-2 text-left hover:bg-hover">
        <span className={`min-w-0 truncate font-mono text-[13.5px] ${struck ? "text-ink-4 line-through" : "text-ink"}`}>
          {from && <span className="text-ink-4">{from} → </span>}
          {name}
        </span>
        <span className="ml-auto flex shrink-0 items-baseline gap-2.5">
          {via && <span className="sw-hand text-[13px] leading-none text-ink-4">{via}</span>}
          <span className="font-mono text-[13.5px]">{file.skipped ? <span className={TYPE.meta}>{file.skipped}</span> : file.added + file.removed > 0 && <Counts added={file.added} removed={file.removed} both />}</span>
        </span>
      </button>
      {open && <Diff diff={diff} skipped={file.skipped} />}
    </div>
  );
}

function Diff({ diff, skipped }: { diff: FileDiff | null; skipped: string | null }) {
  const say = (text: string) => <div className={`${TYPE.meta} px-2 pb-1.5 pt-0.5`}>{text}</div>;
  if (skipped) return say(`${skipped}，没有存内容，看不了改了哪几行`);
  if (!diff || diff.kind === "loading") return say("在取…");
  if (diff.kind === "error") return say(`取不到：${diff.message}`);
  if (!diff.file) return say("改完又改回去了");
  if (diff.file.hunks.length === 0) return say("只换了地方，内容没动");
  return <Hunks file={diff.file} />;
}

/** 改动的几行，画法同右边的卡：行号、绿底加、红底删。 */
function Hunks({ file }: { file: DiffFile }) {
  return (
    <div className="od-code thin-scroll mx-2 mb-1.5 mt-0.5 max-h-[280px] max-w-[560px] overflow-auto">
      {file.hunks.map((hunk, i) => (
        <div key={i} className={`w-max min-w-full ${i > 0 ? "mt-2" : ""}`}>
          {hunk.lines.map((line, j) => (
            <span key={j} className={`od-row !overflow-visible ${line.kind === "add" ? "od-add" : line.kind === "del" ? "od-del" : ""}`}>
              <i className="od-n">{line.newNo ?? line.oldNo ?? ""}</i>
              {line.text || " "}
            </span>
          ))}
        </div>
      ))}
    </div>
  );
}
