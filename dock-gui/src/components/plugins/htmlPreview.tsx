// 插件页里看 HTML 的大致效果。和真正的 web 面板同一道沙箱：iframe 只给 allow-scripts，
// 文档里注入 CSP，不许联网。这里不接 window.dock，所以只看页面自己画出来的样子。

import { useMemo } from "react";

const CSP =
  "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; media-src data: blob:";

const BASE_CSS = `
:root {
  --dock-bg: #fafafa; --dock-surface: #ffffff; --dock-fill: #f0f0f2; --dock-hover: #ededf0; --dock-selected: #e8e8ec;
  --dock-line: #e5e5ea; --dock-line-soft: #ececf0;
  --dock-ink: #1c1c1e; --dock-ink-2: #3a3a3c; --dock-ink-3: #636366; --dock-ink-4: #8e8e93; --dock-ink-5: #c7c7cc;
  --dock-accent: #0a84ff; --dock-success: #248a3d; --dock-warning: #c93400; --dock-danger: #d70015;
  --dock-font: -apple-system, BlinkMacSystemFont, "SF Pro Text", "PingFang SC", "Helvetica Neue", sans-serif;
  --dock-mono: ui-monospace, "SF Mono", SFMono-Regular, Menlo, monospace;
}
html, body { margin: 0; background: var(--dock-bg); color: var(--dock-ink); font: 13px/1.5 var(--dock-font); }
`;

const STUB_JS = `
window.dock = {
  activeThread: null,
  call() { return Promise.reject(new Error("预览里没有插件宿主")); },
  on() { return function () {}; },
};
`;

/** 把 CSP、设计 token 和空的 dock 塞进文档。片段没有 html 骨架时补一层。 */
export function pluginHtmlDoc(html: string): string {
  const head = `<meta http-equiv="Content-Security-Policy" content="${CSP}"><meta charset="utf-8"><style>${BASE_CSS}</style><script>${STUB_JS}</script>`;
  const open = /<head[^>]*>/i.exec(html);
  if (open) return html.slice(0, open.index + open[0].length) + head + html.slice(open.index + open[0].length);
  if (/<html[\s>]/i.test(html)) return html.replace(/<html[^>]*>/i, (tag) => `${tag}<head>${head}</head>`);
  return `<!doctype html><html><head>${head}</head><body>${html}</body></html>`;
}

export function HtmlPreview({ html }: { html: string }) {
  const doc = useMemo(() => pluginHtmlDoc(html), [html]);
  return (
    <div className="flex min-h-0 flex-1 flex-col bg-[#fafafa]">
      <div className="relative min-h-0 flex-1">
        <iframe title="HTML 预览" sandbox="allow-scripts" srcDoc={doc} className="absolute inset-0 h-full w-full border-0 bg-white" />
      </div>
      <p className="shrink-0 border-t border-line-soft px-3 py-1.5 text-[11px] text-ink-4">
        沙箱预览，只看页面本身。不连插件宿主，外链图片和 window.dock 不会真的工作。
      </p>
    </div>
  );
}
