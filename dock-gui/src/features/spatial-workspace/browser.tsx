// 画布上的浏览器卡里面那块：实时画面 + 一条手绘风格的地址栏。机制和经典浏览器面板同一套
// （`useBrowserView`：开视图、收帧、输入、标签页），外壳按画布的样式标准画（STYLE.md / theme.ts）。
//
// 不复用经典面板的外壳：经典的标签栏是窗口拖手（data-tauri-drag-region），挂进画布卡片后
// 在那条上一拖就拖动整个窗口。这里不放任何窗口拖手——拖卡片走卡片头（AppHead），
// 画面和地址栏都是 nodrag / nopan / nowheel，指针、滚轮、键盘都留给网页。
// 连的是外面 `GatewayScope` 那台（别的主机上的会话也直接能操作）。

import { useState, type ReactNode } from "react";
import { ArrowLeft, ArrowRight, Lock, MousePointer2, CornerUpLeft, RotateCw } from "lucide-react";
import { hostOf, Screen, splitUrl, useBrowserView } from "../../components/BrowserPanel";
import { CARD_BG, HOVER, LINE_SOFT, PAPER, PRIMARY, PRIMARY_DARK, PRIMARY_LIGHT, TONES, TYPE } from "./theme";
import { withAlpha } from "../../dock/colors";
import { useOffer } from "./station/screens";

type View = ReturnType<typeof useBrowserView>;

export function CanvasBrowser({ host, sessionId }: { host: string; sessionId: string }) {
  const v = useBrowserView(sessionId);
  // 工位上那块画面用的就是这张：同一个会话只开一路。
  useOffer(host, sessionId, "web", v.img, v.live && v.hasFrame, true);
  const multiTab = v.live && v.tabs.length > 1;
  return (
    <div className="flex min-h-0 min-w-0 flex-1 flex-col gap-1.5">
      <Toolbar v={v} />
      {multiTab && (
        <div className="flex min-w-0 shrink-0 items-center gap-1 overflow-x-auto [scrollbar-width:none]">
          {v.tabs.map((t) => (
            <button
              key={t.targetId}
              type="button"
              title={t.url || t.title}
              disabled={!v.interactive}
              onClick={() => void v.tabAction({ action: "switch", targetId: t.targetId }).then(() => v.applyTabView(t.targetId))}
              className="motion-colors flex h-6 max-w-[160px] shrink-0 items-center rounded-[6px] border px-2 disabled:cursor-default"
              style={
                t.active
                  ? { borderColor: PRIMARY, background: PRIMARY_LIGHT, color: PRIMARY_DARK }
                  : { borderColor: LINE_SOFT, background: CARD_BG }
              }
            >
              <span className={`min-w-0 truncate ${TYPE.meta}`} style={t.active ? { color: PRIMARY_DARK } : undefined}>
                {t.title || hostOf(t.url) || "新标签页"}
              </span>
            </button>
          ))}
        </div>
      )}
      <div
        ref={v.area}
        className="relative flex min-h-0 flex-1 flex-col overflow-hidden rounded-[8px] border"
        // 页面按比例缩进卡片（默认笔记本大小），四周留纸色，看得出页面到哪为止。
        style={{ borderColor: v.interactive && v.agentBusy ? PRIMARY : LINE_SOFT, background: PAPER }}
      >
        {(v.live || (v.phase.kind === "exited" && v.seenFrame)) && (
          <Screen
            img={v.img}
            size={v.size}
            box={v.box}
            control={v.interactive}
            flush={v.follow}
            dimmed={v.phase.kind === "exited"}
            send={v.send}
            waiting={v.live && !v.hasFrame}
            picker={v.interactive ? v.picker : null}
            onPick={v.pick}
          />
        )}
        {(v.phase.kind === "connecting" || (v.live && !v.hasFrame)) && <Hint label="连接中" text="正在连这个会话的浏览器…" />}
        {v.phase.kind === "no_tab" && <Hint label="还没有网页" text="Agent 打开网页后画面出现在这里；也可以在上面输网址直接开。" />}
        {v.phase.kind === "exited" && (
          <Hint label="浏览器已退出" over={v.seenFrame} text={v.seenFrame ? "画面停在最后一帧。" : "Agent 再用浏览器时会重新打开。"}>
            <SmallButton onClick={() => v.setAttempt((n) => n + 1)}>重新连接</SmallButton>
          </Hint>
        )}
        {v.phase.kind === "idle" && <Hint label="等连接" text="等这台 Dock 连上…" />}
        {v.phase.kind === "elsewhere" && <Hint label="在别处" text="这个会话的浏览器画面正开在本窗口的另一处，那边关掉就回到这里。" />}
        {v.phase.kind === "unsupported" && <Hint label="不支持" text="这台 Dock 没有浏览器画面（缺 browser/view），更新后重启。" />}
        {v.phase.kind === "error" && (
          <Hint label="出错了" text={v.phase.message}>
            <SmallButton onClick={() => v.setAttempt((n) => n + 1)}>重试</SmallButton>
          </Hint>
        )}
        {v.agentAction && v.live && v.hasFrame && (
          <div className="sw-island enter-up pointer-events-none absolute bottom-2 left-1/2 flex max-w-[92%] -translate-x-1/2 items-center gap-1.5 rounded-[8px] bg-white px-2.5 py-1">
            <span className="size-1.5 shrink-0 animate-pulse rounded-full" style={{ background: TONES.running.stroke }} />
            <span className={`shrink-0 ${TYPE.bodyStrong}`}>Agent 在操作</span>
            <span className={`min-w-0 truncate ${TYPE.mono}`}>{v.agentAction}</span>
          </div>
        )}
      </div>
    </div>
  );
}

/** 地址栏一行：后退 / 前进 / 刷新、地址、状态、接手 / 交还。 */
function Toolbar({ v }: { v: View }) {
  const [draft, setDraft] = useState<string | null>(null);
  const url = v.live || v.phase.kind === "exited" ? (v.page.url === "about:blank" ? "" : v.page.url) : "";
  const { host, rest, secure } = splitUrl(url);
  const nav = (action: string) => () => v.navigate({ action });
  const go = (target: string) => (v.live ? v.navigate({ url: target }) : v.canOpen && v.openUrl(target));
  const editable = v.live || v.canOpen;
  return (
    <div className="flex h-7 min-w-0 shrink-0 items-center gap-1">
      <IconBtn label="后退" disabled={!v.live} onClick={nav("back")}>
        <ArrowLeft size={13} />
      </IconBtn>
      <IconBtn label="前进" disabled={!v.live} onClick={nav("forward")}>
        <ArrowRight size={13} />
      </IconBtn>
      <IconBtn label="刷新" disabled={!v.live} onClick={nav("reload")}>
        <RotateCw size={12} />
      </IconBtn>
      <label
        className="ml-0.5 flex h-7 min-w-0 flex-1 cursor-text items-center gap-1.5 overflow-hidden rounded-[8px] border px-2"
        style={{ borderColor: draft !== null ? PRIMARY : LINE_SOFT, background: draft !== null ? CARD_BG : PAPER }}
      >
        {secure && draft === null && <Lock size={11} className="shrink-0 text-ink-4" />}
        {draft === null && url ? (
          <button
            type="button"
            disabled={!editable}
            onClick={() => setDraft(url)}
            className={`flex min-w-0 flex-1 items-baseline overflow-hidden text-left ${TYPE.monoBare}`}
          >
            <span className="min-w-0 max-w-full shrink truncate text-ink-2">{host}</span>
            <span className="min-w-0 flex-1 truncate text-ink-4">{rest}</span>
          </button>
        ) : (
          <input
            autoFocus={draft !== null}
            disabled={!editable}
            value={draft ?? ""}
            placeholder={v.canOpen ? "输网址，在这个会话的浏览器里打开" : v.live ? "搜索或输入网址" : ""}
            spellCheck={false}
            onFocus={() => draft === null && setDraft("")}
            onChange={(e) => setDraft(e.target.value)}
            onBlur={() => setDraft(null)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && draft?.trim()) {
                go(draft.trim());
                setDraft(null);
                e.currentTarget.blur();
              } else if (e.key === "Escape") {
                e.preventDefault();
                setDraft(null);
                e.currentTarget.blur();
              }
            }}
            className={`min-w-0 flex-1 bg-transparent text-ink outline-none placeholder:font-sans placeholder:text-ink-5 ${TYPE.monoBare}`}
          />
        )}
      </label>
      <Status v={v} />
      {/* 接手时 Agent 这一轮还在跑：提醒（状态胶囊）和「停止」都在这一行，不盖在画面上挡住页面。 */}
      {v.sharing && (
        <SmallButton title="停止这一轮" disabled={v.stopping} onClick={() => v.sessionId && v.store.cancel(v.sessionId)}>
          {v.stopping ? "正在停止…" : "停止"}
        </SmallButton>
      )}
      {v.live && v.hasFrame && v.agentBusy && !v.control && (
        <SmallButton onClick={() => v.setControl(true)} icon={<MousePointer2 size={12} />}>
          接手
        </SmallButton>
      )}
      {v.control && v.agentBusy && (
        <SmallButton primary onClick={() => v.setControl(false)} icon={<CornerUpLeft size={12} />}>
          交还
        </SmallButton>
      )}
    </div>
  );
}

/** 状态胶囊：颜色和会话卡同一套（在跑蓝、等你橙、出错红、可操作绿、其余灰）。 */
function Status({ v }: { v: View }) {
  const tone =
    v.sharing
      ? { ...TONES.waiting, label: "Agent 也在跑", title: "你接手了，但 Agent 这一轮还在跑，可能和你同时操作这个页面" }
      : v.live && v.control
      ? { ...TONES.running, label: "你在操作" }
      : v.live && v.hasFrame && v.waitingForUser
        ? { ...TONES.waiting, label: "等你操作" }
        : v.live && v.hasFrame && v.agentBusy
          ? { ...TONES.running, label: "Agent 操作中" }
          : v.live && v.hasFrame
            ? { ...TONES.done, label: "可操作" }
            : v.phase.kind === "exited" || v.phase.kind === "error"
              ? { ...TONES.failed, label: v.phase.kind === "exited" ? "已断开" : "出错" }
              : v.phase.kind === "no_tab"
                ? { ...TONES.idle, label: "未打开网页" }
                : v.phase.kind === "connecting" || v.live
                  ? { ...TONES.idle, label: "连接中" }
                  : null;
  if (!tone) return null;
  return (
    <span
      title={"title" in tone ? tone.title : undefined}
      className="motion-colors flex h-6 shrink-0 items-center gap-1 rounded-full px-2"
      style={{ background: tone.pill }}
    >
      <span className="size-1.5 rounded-full" style={{ background: tone.stroke }} />
      <span className={TYPE.action} style={{ color: tone.text }}>
        {tone.label}
      </span>
    </span>
  );
}

function IconBtn({ label, disabled, onClick, children }: { label: string; disabled: boolean; onClick: () => void; children: ReactNode }) {
  return (
    <button
      type="button"
      title={label}
      aria-label={label}
      disabled={disabled}
      onClick={onClick}
      className={`motion-colors flex size-6 shrink-0 items-center justify-center rounded-[6px] text-ink-3 disabled:text-ink-5 disabled:hover:bg-transparent ${HOVER}`}
    >
      {children}
    </button>
  );
}

function SmallButton({
  onClick,
  children,
  icon,
  primary = false,
  title,
  disabled = false,
}: {
  onClick: () => void;
  children: ReactNode;
  icon?: ReactNode;
  primary?: boolean;
  title?: string;
  disabled?: boolean;
}) {
  return (
    <button
      type="button"
      title={title}
      disabled={disabled}
      onClick={onClick}
      className={`motion-colors flex h-6 shrink-0 items-center gap-1 rounded-[6px] border px-2 disabled:opacity-60 ${TYPE.action}`}
      style={primary ? { background: PRIMARY, borderColor: PRIMARY, color: CARD_BG } : { background: CARD_BG, borderColor: LINE_SOFT, color: PRIMARY_DARK }}
    >
      {icon}
      {children}
    </button>
  );
}

/**
 * 没画面时的说明：手写小标签 + 一句正文。`over`：底下还留着最后一帧（浏览器退出了），
 * 底色半透明，让压暗的画面看得见。
 */
function Hint({ label, text, over = false, children }: { label: string; text: string; over?: boolean; children?: ReactNode }) {
  return (
    <div
      className="absolute inset-0 flex flex-col items-center justify-center gap-2 px-6 text-center"
      style={{ background: over ? withAlpha(PAPER, "99") : PAPER }}
    >
      <span className={TYPE.handLabel}>{label}</span>
      <span className={`max-w-[320px] ${TYPE.body}`}>{text}</span>
      {children}
    </div>
  );
}
