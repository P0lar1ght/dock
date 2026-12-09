// 窗口右上角的模式开关「经典 | Spatial …」：经典界面里挨着「侧边面板」按钮（跟着 sideToggle 走），
// 工作区模式里画在同一个位置——切换时开关不挪，只有滑块滑过去。App 从它的位置做展开 / 收回动画。

import { useLayoutEffect, useRef, useState } from "react";
import { LayoutPanelLeft } from "lucide-react";
import { workspaceModeEntries } from "../features/registry";

export function ModeSwitch({ mode, from, onPick }: { mode: string; from?: string; onPick: (id: string) => void }) {
  const modes = workspaceModeEntries();
  // 刚挂上时先停在 `from`，下一帧滑到 `mode`（工作区模式那一份开关跟着展开动画一起滑）。
  const [shown, setShown] = useState(from ?? mode);
  const row = useRef<HTMLDivElement>(null);
  const [thumb, setThumb] = useState<{ x: number; w: number } | null>(null);
  // 跟着 `mode` 走（挂上时从 `from` 滑过来）；点了先滑过去，不等盖层动画放完。
  useLayoutEffect(() => {
    const f = requestAnimationFrame(() => setShown(mode));
    return () => cancelAnimationFrame(f);
  }, [mode]);
  useLayoutEffect(() => {
    const el = row.current?.querySelector<HTMLElement>(`[data-mode="${CSS.escape(shown)}"]`);
    if (el) setThumb({ x: el.offsetLeft, w: el.offsetWidth });
  }, [shown, modes.length]);
  if (!modes.length) return null;
  const items = [{ id: "", label: "经典", icon: LayoutPanelLeft }, ...modes.map((m) => ({ id: m.id, label: m.short ?? m.label, icon: m.icon }))];
  return (
    <div ref={row} data-mode-switch className="relative flex h-7 shrink-0 items-center rounded-full bg-fill p-0.5 text-[12px] font-medium">
      {thumb && (
        <span
          aria-hidden
          className="absolute top-0.5 h-6 rounded-full bg-white shadow-[0_1px_3px_rgba(0,0,0,0.12)] transition-[transform,width] duration-[420ms] ease-[cubic-bezier(0.2,0,0,1)]"
          style={{ width: thumb.w, transform: `translateX(${thumb.x}px)`, left: 0 }}
        />
      )}
      {items.map((m) => {
        const on = shown === m.id;
        const Icon = m.icon;
        return (
          <button
            key={m.id || "classic"}
            type="button"
            data-mode={m.id}
            title={m.id ? `切到 ${m.label}` : "切到经典界面"}
            onClick={() => {
              if (m.id === mode) return;
              setShown(m.id);
              onPick(m.id);
            }}
            className={`relative flex h-6 items-center gap-1 rounded-full px-2.5 transition-colors duration-300 ${on ? "text-ink" : "text-ink-4 hover:text-ink-2"}`}
          >
            <Icon size={12} strokeWidth={2.2} />
            {m.label}
          </button>
        );
      })}
    </div>
  );
}
