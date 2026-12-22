// Esc 一次只退一层。菜单、浮卡、对话框、设置页打开时在这里叠一层，Esc 只给最上面（最后打开）那层，
// 并标记这个按键用掉了（preventDefault）；底下那些按 `defaultPrevented` 跳过。
// 各自往 window 上挂监听就分不出先后：关个菜单，连 Spatial 的 1D、设置页也一起退了。
//
// 输入框里自己处理 Esc 的（取消改名、清空地址栏）在元素上 preventDefault，轮不到这里。

import { useEffect, useRef } from "react";

const layers: { run: () => void }[] = [];

/** 叠一层；返回撤掉它的函数。 */
export function pushEscape(run: () => void): () => void {
  const layer = { run };
  layers.push(layer);
  return () => {
    const at = layers.indexOf(layer);
    if (at >= 0) layers.splice(at, 1);
  };
}

/** 退最上面一层；一层都没有回 `false`。 */
export function popEscape(): boolean {
  const top = layers[layers.length - 1];
  top?.run();
  return !!top;
}

// 模块一加载就挂上：排在组件挂的 window 监听前面，它们看得到「已经用掉」。
if (typeof window !== "undefined")
  window.addEventListener("keydown", (e) => {
    // 输入法组字时的 Esc 是收起候选。
    if (e.key !== "Escape" || e.defaultPrevented || e.isComposing || e.keyCode === 229) return;
    if (popEscape()) e.preventDefault();
  });

/** `on` 的时候占一层，Esc 调 `run`（总是最新的那个）。 */
export function useEscape(on: boolean, run: () => void) {
  const latest = useRef(run);
  latest.current = run;
  useEffect(() => (on ? pushEscape(() => latest.current()) : undefined), [on]);
}
