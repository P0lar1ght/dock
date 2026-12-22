// 表格（CSV / TSV）画开头几行；别的文件画一张卡，点了在文件面板里打开（PDF、Office 那边有预览）。

import { useEffect, useRef, useState } from "react";
import { useDockClient } from "../../dock/store";
import { fileType } from "../../components/fileType";
import { formatSize } from "../file-preview/bytes";
import { DelimitedParser, numericColumns, sniffEncoding, sniffSeparator } from "../file-preview/csv";
import { errorText, isMissing, readHead, statOf, useHoldScroll, useNear } from "./load";
import { Broken, Waiting } from "./parts";

interface Props {
  threadId: string;
  path: string;
  name: string;
  alt: string;
  onOpen: () => void;
}

const HEAD = 256 * 1024;
const ROWS = 8;
const COLS = 8;

type Sheet = { rows: string[][]; cols: number; numeric: boolean[]; /** 数据行数；没读完是 `null`。 */ count: number | null };
type Load<T> = { kind: "loading" } | { kind: "ok"; value: T } | { kind: "error"; message: string };

function parse(bytes: Uint8Array, eof: boolean, tsv: boolean): Sheet {
  const text = new TextDecoder(sniffEncoding(bytes)).decode(bytes, { stream: !eof });
  const parser = new DelimitedParser(tsv ? "\t" : sniffSeparator(text));
  const rows = parser.push(text);
  if (eof) rows.push(...parser.end());
  const data = rows.filter((r) => r.some((c) => c.trim()));
  const cols = Math.max(0, ...data.slice(0, ROWS + 1).map((r) => r.length));
  return { rows: data.slice(0, ROWS + 1), cols, numeric: numericColumns(data.slice(1), cols), count: eof ? Math.max(0, data.length - 1) : null };
}

/** 滚到附近才读；`round` 加一就重读。 */
function useLoad<T>(near: boolean, read: () => Promise<T>, deps: unknown[]) {
  const [state, setState] = useState<Load<T>>({ kind: "loading" });
  const [round, setRound] = useState(0);
  useEffect(() => {
    if (!near) return;
    let alive = true;
    setState({ kind: "loading" });
    read().then(
      (value) => alive && setState({ kind: "ok", value }),
      (e) => alive && setState({ kind: "error", message: errorText(e) }),
    );
    return () => {
      alive = false;
    };
  }, [near, round, ...deps]);
  return { state, reload: () => setRound((n) => n + 1) };
}

function Head({ name, note, onOpen }: { name: string; note: string; onOpen: () => void }) {
  const { icon: Icon, color } = fileType(name);
  return (
    <div className="flex min-w-0 items-center gap-2.5 px-3.5 py-2 text-[13px] leading-normal">
      <Icon size={16} className="shrink-0" style={{ color }} />
      <span className="min-w-0 truncate font-medium text-ink">{name}</span>
      <span className="min-w-0 flex-1 truncate text-[12px] text-ink-4">{note}</span>
      <button type="button" onClick={onOpen} className="shrink-0 text-[12.5px] text-accent hover:underline">
        在面板打开
      </button>
    </div>
  );
}

const CARD = "md-surface my-4 overflow-hidden rounded-xl border border-line first:mt-0 last:mb-0";

export function TableCard({ threadId, path, name, alt, onOpen }: Props) {
  const client = useDockClient();
  const ref = useRef<HTMLDivElement>(null);
  const near = useNear(ref);
  useHoldScroll(ref);
  const { state, reload } = useLoad<Sheet>(
    near,
    async () => {
      const head = await readHead(client, threadId, path, HEAD);
      return parse(head.bytes, head.eof, name.toLowerCase().endsWith(".tsv"));
    },
    [client, threadId, path, name],
  );
  if (state.kind !== "ok") {
    return (
      <div ref={ref} className="my-4 first:mt-0 last:mb-0">
        {state.kind === "error" ? (
          <Broken noun="table" missing={isMissing(state.message)} detail={isMissing(state.message) ? name : `${name} · ${state.message}`} onRetry={reload} />
        ) : (
          <Waiting state={{ kind: "idle" }} noun="table" name={name} reload={reload} box="h-[180px] w-full" />
        )}
      </div>
    );
  }
  const { rows, cols, numeric, count } = state.value;
  const shown = Math.min(cols, COLS);
  const body = rows.slice(1);
  const cell = "max-w-[220px] truncate px-3.5 py-1.5";
  const note = [alt, count === null ? "只看开头" : `${count.toLocaleString("en-US")} 行`, cols > COLS && `${cols} 列`].filter(Boolean).join(" · ");
  const hidden = count === null ? null : count - body.length;
  return (
    <div ref={ref} className={CARD}>
      <Head name={name} note={note} onOpen={onOpen} />
      {rows.length > 0 && (
        <div className="thin-scroll overflow-x-auto border-t border-line">
          <table className="w-full border-collapse text-[13px] leading-normal tabular-nums">
            <thead className="md-surface-head bg-[#f5f5f7]">
              <tr>
                {Array.from({ length: shown }, (_, c) => (
                  <th key={c} className={`${cell} font-semibold text-ink-2 ${numeric[c] ? "text-right" : "text-left"}`}>
                    {rows[0][c] ?? ""}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {body.map((row, r) => (
                <tr key={r} className="border-t border-line-soft">
                  {Array.from({ length: shown }, (_, c) => (
                    <td key={c} title={row[c]} className={`${cell} ${numeric[c] ? "text-right" : "text-left"}`}>
                      {row[c] ?? ""}
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
      {(hidden === null || hidden > 0) && (
        <button type="button" onClick={onOpen} className="motion-colors block w-full border-t border-line-soft px-3.5 py-1.5 text-left text-[12px] text-ink-4 hover:bg-hover hover:text-ink-2">
          {hidden === null ? "后面还有，在面板里看全部" : `还有 ${hidden.toLocaleString("en-US")} 行，在面板里看全部`}
        </button>
      )}
    </div>
  );
}

export function FileCard({ threadId, path, name, alt, onOpen }: Props) {
  const client = useDockClient();
  const ref = useRef<HTMLDivElement>(null);
  const near = useNear(ref);
  const { state, reload } = useLoad(near, async () => (await statOf(client, threadId, path)).size, [client, threadId, path]);
  return (
    <div ref={ref} className={state.kind === "error" ? "my-4 first:mt-0 last:mb-0" : CARD}>
      {state.kind === "error" ? (
        <Broken noun="file" missing={isMissing(state.message)} detail={isMissing(state.message) ? name : `${name} · ${state.message}`} onRetry={reload} />
      ) : (
        <Head name={name} note={[alt, state.kind === "ok" && formatSize(state.value)].filter(Boolean).join(" · ")} onOpen={onOpen} />
      )}
    </div>
  );
}
