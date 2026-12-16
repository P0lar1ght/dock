// LaTeX → 图片：MathJax 把公式排成每个字形都是路径的 SVG，不要字体，能当图片放进画布。
// 用 TeX 字体（全部字形在程序里）+ liteAdaptor（不碰 DOM），同步排版——画骨架时就能直接出图。
// 做法参考 Drawcast 的 src/math/typeset.ts（MIT，Copyright (c) 2026 Jude Gao）。

import { MathJaxTexFont } from "@mathjax/mathjax-tex-font/js/svg.js";
import type { LiteElement } from "@mathjax/src/js/adaptors/lite/Element.js";
import { liteAdaptor } from "@mathjax/src/js/adaptors/liteAdaptor.js";
import { RegisterHTMLHandler } from "@mathjax/src/js/handlers/html.js";
import { TeX } from "@mathjax/src/js/input/tex.js";
import "@mathjax/src/js/input/tex/ams/AmsConfiguration.js";
import "@mathjax/src/js/input/tex/base/BaseConfiguration.js";
import "@mathjax/src/js/input/tex/boldsymbol/BoldsymbolConfiguration.js";
import "@mathjax/src/js/input/tex/cancel/CancelConfiguration.js";
import "@mathjax/src/js/input/tex/cases/CasesConfiguration.js";
import "@mathjax/src/js/input/tex/color/ColorConfiguration.js";
import "@mathjax/src/js/input/tex/enclose/EncloseConfiguration.js";
import "@mathjax/src/js/input/tex/mathtools/MathtoolsConfiguration.js";
import "@mathjax/src/js/input/tex/newcommand/NewcommandConfiguration.js";
import "@mathjax/src/js/input/tex/textmacros/TextMacrosConfiguration.js";
import { mathjax } from "@mathjax/src/js/mathjax.js";
import { SVG } from "@mathjax/src/js/output/svg.js";

const PACKAGES = ["base", "ams", "newcommand", "boldsymbol", "cancel", "cases", "color", "enclose", "mathtools", "textmacros"];
/** MathJax 的 SVG 以千分之一 em 为单位。 */
const UNITS_PER_EM = 1000;
/** 图片的固有分辨率是显示尺寸的几倍（Safari 按固有尺寸栅格化 SVG，放大时才不糊）。 */
const SHARPNESS = 3;

export interface Typeset {
  /** `data:image/svg+xml;base64,…` */
  dataURL: string;
  /** 画布上的尺寸（= em × fontSize）。 */
  width: number;
  height: number;
}

let adaptor: ReturnType<typeof liteAdaptor> | null = null;
let output: SVG<unknown, unknown, unknown> | null = null;

function start() {
  if (!adaptor) {
    adaptor = liteAdaptor();
    RegisterHTMLHandler(adaptor);
    output = new SVG({ fontData: MathJaxTexFont, fontCache: "local" });
  }
  return { adaptor, output: output! };
}

/** `$…$`、`\(…\)`、`\[…\]` 包着的去掉。 */
function bare(tex: string): string {
  const t = tex.trim();
  for (const [open, close] of [["$$", "$$"], ["$", "$"], ["\\(", "\\)"], ["\\[", "\\]"]]) {
    if (t.length > open.length + close.length && t.startsWith(open) && t.endsWith(close)) return t.slice(open.length, -close.length).trim();
  }
  return t;
}

function toBase64(s: string): string {
  const bytes = new TextEncoder().encode(s);
  let bin = "";
  for (let i = 0; i < bytes.length; i += 0x8000) bin += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(bin);
}

const cache = new Map<string, Typeset | Error>();

/** 排一个公式。LaTeX 有错时抛错，消息说哪里不对（"Undefined control sequence \foo"）。 */
export function typeset(tex: string, fontSize: number, color: string): Typeset {
  const key = `${fontSize}|${color}|${tex}`;
  let r = cache.get(key);
  if (!r) {
    try {
      const { adaptor: a, output: out } = start();
      const input = new TeX({
        packages: PACKAGES,
        formatError: (_jax: unknown, error: Error) => {
          throw error;
        },
      });
      const doc = mathjax.document("", { InputJax: input, OutputJax: out });
      const svg = a.firstChild(doc.convert(bare(tex), { display: true }) as LiteElement) as LiteElement;
      const box = (a.getAttribute(svg, "viewBox") ?? "").split(" ").map(Number);
      if (box.length !== 4 || !box.every(Number.isFinite)) throw new Error("公式没有自己的尺寸（不支持 \\tag 和编号）");
      const wEm = box[2] / UNITS_PER_EM;
      const hEm = box[3] / UNITS_PER_EM;
      if (wEm < 0.05 || hEm < 0.05) throw new Error("公式什么也没画");
      const width = wEm * fontSize;
      const height = hEm * fontSize;
      a.removeAttribute(svg, "style");
      a.setAttribute(svg, "width", String(Math.round(width * SHARPNESS)));
      a.setAttribute(svg, "height", String(Math.round(height * SHARPNESS)));
      a.setAttribute(svg, "preserveAspectRatio", "none");
      a.setAttribute(svg, "color", color);
      a.setAttribute(svg, "style", `color:${color}`);
      const markup = a.outerHTML(svg);
      r = { dataURL: `data:image/svg+xml;base64,${toBase64(markup)}`, width, height };
    } catch (e) {
      const message = (e as { message?: unknown } | null)?.message;
      r = new Error(typeof message === "string" ? message : String(e));
    }
    cache.set(key, r);
  }
  if (r instanceof Error) throw r;
  return r;
}

/** 稳定的文件 id（同一公式同一样式只存一份）。 */
export function mathFileId(tex: string, fontSize: number, color: string): string {
  let h = 2166136261;
  const s = `${fontSize}|${color}|${tex}`;
  for (let i = 0; i < s.length; i++) {
    h ^= s.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  return `dock-math-${(h >>> 0).toString(16)}-${s.length}`;
}
