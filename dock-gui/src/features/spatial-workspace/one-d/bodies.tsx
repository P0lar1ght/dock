// 右边那张卡正在演的样子：搜索（放大镜扫过）、读文件（目光扫下去）、改 / 写文件（划掉旧的、写上新的）、
// 跑命令（输出实时滚、测试一格格打勾）。演完定住；点开看全文走经典工具卡的正文（ToolBody）。

import { useLayoutEffect, useMemo, useRef } from "react";
import type { ToolOutputStream } from "dock-core";
import { diffLines, type DiffRow } from "../../../components/tools/specs";
import type { Drawing } from "../../../dock/drawing";
import { INK, TONES, TYPE, ex } from "../theme";
import { baseName, called, filePath, grepHits, newText, parseTests, pattern, patternRe, readRows, readWindow, shellOutput, termLines, type ToolItem } from "./acts";
import { boilAt, clamp, ring, stroke, wobble } from "./ink";
import { PencilTip, TestDots, useScene } from "./sketch";

/** 一行代码的高度（和 one-d.css 的 .od-row 一致）。 */
const ROW = 19;
const str = (v: unknown) => (typeof v === "string" ? v : "");
const HIGHLIGHT = ex("#ffec99");

function Waiting({ text }: { text: string }) {
  return <div className={`${TYPE.meta} py-1`}>{text}</div>;
}

// ---- 搜索 ----

const HITS = 6;
export function SearchBody({ item, play }: { item: ToolItem; play: boolean }) {
  const { args } = called(item);
  const re = useMemo(() => patternRe(pattern(args)), [args]);
  const all = useMemo(() => grepHits(item.output), [item.output]);
  const hits = all.slice(0, HITS);
  const list = useRef<HTMLDivElement>(null);
  const lens = useRef<SVGSVGElement>(null);
  useScene(
    (p, t) => {
      const rows = [...(list.current?.querySelectorAll<HTMLElement>(".od-row") ?? [])];
      const at = p * rows.length;
      rows.forEach((r, i) => {
        r.style.opacity = p >= 1 ? "" : String(clamp(t * 5 - i * 0.5) * (at > i ? 1 : 0.45));
        const m = r.querySelector("em");
        if (m) m.style.background = p >= 1 || at > i + 0.45 ? "" : "transparent";
      });
      const svg = lens.current;
      if (!svg) return;
      if (p <= 0 || p >= 1 || !rows.length) {
        svg.innerHTML = "";
        return;
      }
      const i = Math.min(rows.length - 1, Math.floor(at));
      const f = at - i;
      const m = rows[i].querySelector("em");
      const x = m ? m.offsetLeft + m.offsetWidth * (0.1 + 0.8 * f) : 40 + f * 200;
      svg.innerHTML = `<g transform="translate(${x} ${i * ROW + 10})">${stroke(ring(0, 0, 14, boilAt(t * 1000)), 1, { color: INK, width: 2, fill: ex("#a5d8ff33") })}${stroke("M 10 10 L 21 21", 1, { color: INK, width: 3.4 })}</g>`;
    },
    500 + hits.length * 170,
    play && hits.length > 0,
    item.output,
  );
  if (item.status === "running") return <Waiting text={str(args.path) ? `在 ${str(args.path)} 里找…` : "在找…"} />;
  if (!hits.length) return null;
  return (
    <div ref={list} className="od-code">
      {hits.map((h, i) => {
        const text = h.text.trim();
        const m = re?.exec(text);
        // 命中的词离行首远：从它前面一点露起，不然在卡片外面看不见。
        const from = m && m.index > 22 ? m.index - 14 : 0;
        return (
          <span key={i} className="od-row" title={`${h.file}:${h.line}`}>
            <span style={{ color: TONES.running.text }}>{baseName(h.file)}</span>:{h.line}
            {"  "}
            {from > 0 && "…"}
            {m && m[0] ? (
              <>
                {text.slice(from, m.index)}
                <em>{m[0]}</em>
                {text.slice(m.index + m[0].length)}
              </>
            ) : (
              text
            )}
          </span>
        );
      })}
      <svg ref={lens} aria-hidden width={1} height={1} className="od-over" />
      {all.length > hits.length && <span className="od-row text-ink-4">还有 {all.length - hits.length} 处</span>}
    </div>
  );
}

// ---- 读文件 ----

const LINES = 9;
export function ReadBody({ item, play, lookFor }: { item: ToolItem; play: boolean; lookFor: string }) {
  const { args } = called(item);
  const { rows, hot } = useMemo(() => {
    const all = readRows(item.output, Number(args.offset) || 1);
    return readWindow(all, patternRe(lookFor), LINES);
  }, [item.output, args, lookFor]);
  const list = useRef<HTMLDivElement>(null);
  const bar = useRef<HTMLDivElement>(null);
  const marker = useRef<SVGSVGElement>(null);
  useScene(
    (p) => {
      const at = p * rows.length;
      [...(list.current?.querySelectorAll<HTMLElement>(".od-row") ?? [])].forEach((r, i) => (r.style.opacity = p >= 1 || at > i ? "" : "0.35"));
      if (bar.current) {
        bar.current.style.transform = `translateY(${Math.min(rows.length - 1, at) * ROW}px)`;
        bar.current.style.opacity = p > 0 && p < 1 ? "1" : "0";
      }
      if (marker.current) {
        marker.current.innerHTML = rows
          .map((r, i) => {
            if (!hot.has(r.n)) return "";
            const w = Math.min((list.current?.clientWidth ?? 320) - 12, r.text.trimEnd().length * 6.65 + 34);
            return stroke(wobble([[32, i * ROW + 10], [(32 + w) / 2, i * ROW + 9], [w, i * ROW + 10.5]], i + 3, 1.4), clamp((at - i - 0.4) / 1.1), { color: HIGHLIGHT, width: 15 });
          })
          .join("");
      }
    },
    300 + rows.length * 120,
    play && rows.length > 0,
    item.output,
  );
  if (item.status === "running") return <Waiting text="在读…" />;
  if (!rows.length) return null;
  return (
    <div ref={list} className="od-code">
      <svg ref={marker} aria-hidden width={1} height={1} className="od-under" />
      {rows.map((r) => (
        <span key={r.n} className={`od-row ${hot.has(r.n) ? "text-ink" : ""}`}>
          <i className="od-n">{r.n}</i>
          {r.text || " "}
        </span>
      ))}
      <div ref={bar} aria-hidden className="od-bar" />
    </div>
  );
}

// ---- 改 / 写文件 ----

const DIFF_ROWS = 11;
/** 一眼看得懂的那几行：只留改了的，连着没改的收成一行「⋯」。 */
function squeeze(rows: DiffRow[]): (DiffRow | null)[] {
  const out: (DiffRow | null)[] = [];
  rows.forEach((r, i) => {
    if (r.kind !== "same") return void out.push(r);
    const near = rows[i - 1]?.kind === "add" || rows[i + 1]?.kind === "del" || rows[i + 1]?.kind === "add";
    if (near) out.push(r);
    else if (out.length && out[out.length - 1] !== null) out.push(null);
  });
  while (out.length && out[out.length - 1] === null) out.pop();
  return out;
}

/**
 * 模型还在写参数时就画：先是要换掉的旧代码（红），新代码开始写了就把旧的划掉、
 * 铅笔跟着新写的字走。写完换成真正的 diff（没变的行不算改）。
 */
export function DiffBody({ item, writing }: { item: ToolItem; writing: boolean }) {
  const { args } = called(item);
  const before = str(args.old_string);
  const after = newText(args);
  const hasAfter = "new_string" in args || "contents" in args || "content" in args;
  const rows = useMemo<(DiffRow | null)[]>(() => {
    if (writing) {
      // 还在写：旧的整段红，新的整段绿，不来回重算对齐（写一个字行就跳）。
      const del = before ? before.split("\n").map((text): DiffRow => ({ kind: "del", text })) : [];
      const add = hasAfter ? after.split("\n").map((text): DiffRow => ({ kind: "add", text })) : [];
      return [...del, ...add];
    }
    return squeeze(diffLines(before ? before.split("\n") : [], after.replace(/\n$/, "") ? after.replace(/\n$/, "").split("\n") : []));
  }, [before, after, writing, hasAfter]);
  const box = useRef<HTMLDivElement>(null);
  // 写着的时候一直看得见正在写的那一行。
  useLayoutEffect(() => {
    if (writing && box.current) box.current.scrollTop = box.current.scrollHeight;
  }, [writing, rows]);
  if (!rows.length) return <Waiting text={filePath(args) ? "想好了就下笔…" : "在挑改哪个文件…"} />;
  const shown = writing ? rows : rows.slice(0, DIFF_ROWS);
  return (
    <div ref={box} className="od-code od-clip" style={{ maxHeight: DIFF_ROWS * ROW }}>
      {shown.map((r, i) =>
        r === null ? (
          <span key={i} className="od-row text-ink-5">
            ⋯
          </span>
        ) : (
          <span key={i} className={`od-row ${r.kind === "del" ? "od-del" : r.kind === "add" ? "od-add" : ""} ${r.kind === "del" && r.text.trim() && (hasAfter || !writing) ? "od-struck" : ""}`}>
            {r.kind === "del" ? "- " : r.kind === "add" ? "+ " : "  "}
            {r.text}
            {writing && i === shown.length - 1 && <PencilTip />}
          </span>
        ),
      )}
      {!writing && rows.length > shown.length && <span className="od-row text-ink-4">还有 {rows.length - shown.length} 行</span>}
    </div>
  );
}

// ---- 跑命令 ----

const TAIL = 7;
/**
 * 命令 + 正在滚的输出（`live` 是网关推来的；跑完用工具结果）。认出是测试就一格格打勾，
 * 下面写正在跑到哪一条；挂了写挂的是哪几条。
 */
export function ShellBody({ item, live }: { item: ToolItem; live: ToolOutputStream | null }) {
  const { args } = called(item);
  const command = str(args.command).trim();
  const running = item.status === "running";
  const text = running ? (live?.text ?? "") : item.output;
  const tests = useMemo(() => parseTests(text), [text]);
  const lines = useMemo(() => {
    const all = (running ? termLines(text) : shellOutput(text)).filter((l, i, rows) => l !== "" || (i > 0 && rows[i - 1] !== ""));
    while (all.length && all[all.length - 1] === "") all.pop();
    return all;
  }, [running, text]);
  const failed = tests?.cases.filter((c) => !c.ok) ?? [];
  return (
    <div className="flex flex-col gap-1.5">
      <div className={`${TYPE.mono} line-clamp-3 whitespace-pre-wrap [overflow-wrap:anywhere]`} title={command}>
        <span className="select-none" style={{ color: TONES.done.stroke }}>
          ${" "}
        </span>
        {command}
      </div>
      {tests ? (
        <>
          <TestDots cases={tests.cases.length ? tests.cases : Array.from({ length: Math.min(15, tests.pass + tests.fail) }, (_, i) => ({ ok: i < Math.min(15, tests.pass + tests.fail) - Math.min(tests.fail, 14), name: "" }))} running={running && !tests.done} />
          <div className="od-code">
            {tests.done || !running ? (
              tests.fail > 0 ? (
                (failed.length ? failed.slice(0, 3) : [{ ok: false, name: `${tests.fail} 个没过` }]).map((c) => (
                  <span key={c.name} className="od-row" style={{ color: TONES.failed.text }} title={c.name}>
                    ✗ {c.name}
                  </span>
                ))
              ) : (
                <span className="od-row" style={{ color: TONES.done.text }}>
                  {tests.pass} 个全过
                </span>
              )
            ) : (
              <span className="od-row">
                {tests.pass + tests.fail} 个跑完了 · {tests.cases[tests.cases.length - 1]?.name}
              </span>
            )}
          </div>
        </>
      ) : lines.length ? (
        <div className="od-code">
          {lines.slice(-TAIL).map((l, i) => (
            <span key={lines.length - Math.min(TAIL, lines.length) + i} className="od-row">
              {l || " "}
            </span>
          ))}
        </div>
      ) : (
        running && <Waiting text="还没有输出" />
      )}
    </div>
  );
}

// ---- 画布：边画边讲 ----

const SAID = 5;
/**
 * 一步一句，正写着的那句在最下面、颜色最深（字还在往外冒）；换场写在那句前面，像分镜本。
 * 一次画完的写画了什么。参数和坐标不给人看。
 */
export function DrawingBody({ drawing, writing }: { drawing: Drawing; writing: boolean }) {
  const { steps, things } = drawing;
  const shown = steps.slice(-SAID);
  const last = steps[steps.length - 1];
  if (!steps.length) return <div className={`${TYPE.body} sw-hand !leading-[22px]`}>{things.length ? things.join("、") : writing ? "想好了，正要落笔…" : "画好了"}</div>;
  return (
    <ol className="sw-hand flex flex-col gap-1">
      {steps.length > shown.length && <li className={`${TYPE.meta} pl-6`}>前面 {steps.length - shown.length} 步</li>}
      {shown.map((s) => (
        <li key={s.n} className="flex min-w-0 gap-2 text-[14px] leading-[21px]">
          <span className="w-4 shrink-0 text-right tabular-nums" style={{ color: TONES.running.stroke }}>
            {s.n}
          </span>
          <span className={`line-clamp-2 min-w-0 ${writing && s === last ? "text-ink" : "text-ink-3"}`}>
            {s.scene && <span style={{ color: TONES.running.text }}>【{s.scene}】</span>}
            {s.say || s.things.join("、") || (writing && s === last ? "…" : "只画不说")}
          </span>
        </li>
      ))}
    </ol>
  );
}
