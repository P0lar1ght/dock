// ```mermaid 代码块画成图。Mermaid 很大，第一次用到才加载；渲染串行（它内部共用临时节点）。
// 流式时代码没写完、语法暂时不对：保留上一张画好的图；一张都没画出来就先显示源码。
// securityLevel strict：图里的脚本会被清掉，点击回调不生效；外部图片它不拦，见 mermaidGuard。

import { useEffect, useMemo, useState } from "react";
import { Code2, Globe, Workflow } from "lucide-react";
import { useDarkTheme } from "../../dock/prefs";
import { CodeBlock, HeaderButton, type CodeSize } from "./CodeBlock";
import { mayLoadExternal } from "./mermaidGuard";

type MermaidApi = (typeof import("mermaid"))["default"];

let api: Promise<MermaidApi> | null = null;
let queue: Promise<unknown> = Promise.resolve();
let seq = 0;
/** 上次 initialize 用的配色：换了主题再 initialize 一次（便宜，只是改配置）。 */
let configured: boolean | null = null;

function mermaid(dark: boolean): Promise<MermaidApi> {
  api ??= import("mermaid").then(({ default: m }) => m);
  return api.then((m) => {
    if (configured === dark) return m;
    configured = dark;
    m.initialize({
      startOnLoad: false,
      securityLevel: "strict",
      // 深色界面用 Mermaid 自带的 dark 配色。
      theme: dark ? "dark" : "neutral",
      // 默认 16px 比正文大，图显得笨重。
      themeVariables: { fontSize: "13px" },
      fontFamily: getComputedStyle(document.documentElement).getPropertyValue("--font-chat").trim() || undefined,
    });
    return m;
  });
}

/** 画成 SVG；语法不对返回 `null`（不抛，流式时这很常见）。 */
function render(code: string, dark: boolean): Promise<string | null> {
  const run = queue.then(async () => {
    const m = await mermaid(dark);
    if (!(await m.parse(code, { suppressErrors: true }))) return null;
    const { svg } = await m.render(`dock-mermaid-${++seq}`, code);
    return svg;
  });
  queue = run.catch(() => {});
  return run;
}

export function Mermaid({ code, size }: { code: string; size: CodeSize }) {
  const dark = useDarkTheme();
  const [svg, setSvg] = useState<string | null>(null);
  const [broken, setBroken] = useState(false);
  const [source, setSource] = useState(false);
  // 用户点过「画图」的那份源码；改了就要重新点。
  const [approved, setApproved] = useState<string | null>(null);
  const held = useMemo(() => mayLoadExternal(code), [code]) && approved !== code;

  useEffect(() => {
    if (held) return setSvg(null);
    let alive = true;
    // 流式时攒一下再画；语法错先不报，停下来 1.5 秒还错才提示。
    const timer = window.setTimeout(() => {
      render(code, dark)
        .then((out) => {
          if (!alive) return;
          if (out) {
            setSvg(out);
            setBroken(false);
          } else {
            window.setTimeout(() => alive && setBroken(true), 1500);
          }
        })
        .catch((e) => {
          console.warn("Mermaid 渲染失败", e);
          if (alive) setBroken(true);
        });
    }, 250);
    return () => {
      alive = false;
      window.clearTimeout(timer);
    };
  }, [code, dark, held]);

  const showDiagram = svg !== null && !source;
  return (
    <CodeBlock
      code={code}
      lang="mermaid"
      size={size}
      actions={
        <>
          {held && (
            <HeaderButton title="图里引了外部地址，画出来会去加载它" onClick={() => setApproved(code)}>
              <Globe size={13} />
              <span>有外部地址，点了再画</span>
            </HeaderButton>
          )}
          {!held && broken && <span className="mr-1 text-[#c0392b]">{svg ? "最新版本有语法错误，显示的是上一版" : "语法有误，没画出图"}</span>}
          {svg !== null && (
            <HeaderButton title={source ? "看图" : "看源码"} onClick={() => setSource((s) => !s)}>
              {source ? <Workflow size={13} /> : <Code2 size={13} />}
              <span>{source ? "图" : "源码"}</span>
            </HeaderButton>
          )}
        </>
      }
    >
      {showDiagram ? (
        <div
          className="md-mermaid md-surface-fill thin-scroll flex justify-center overflow-x-auto bg-white px-4 py-4"
          // Mermaid 的输出在 strict 模式下已经过 DOMPurify。
          dangerouslySetInnerHTML={{ __html: svg }}
        />
      ) : undefined}
    </CodeBlock>
  );
}
