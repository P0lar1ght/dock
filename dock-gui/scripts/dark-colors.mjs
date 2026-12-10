// 深色主题下手写色值的换色表（Vite 插件，虚拟模块 `virtual:dark-colors.css`）。
//
// 组件里除了主题变量（text-ink、bg-fill…，styles.css 里有深色值）还有大量手写色：bg-white、
// bg-[#f5f5f7]、text-[#c0392b]、border-[#fecaca]……逐个组件补 `dark:` 类太多，也容易漏。
// 这里扫 src/ 里真用到的这些类，按用途（底色 / 填充 / 线 / 字）在 OKLCH 里换成深色版，
// 生成一份 CSS；新写的色值下次构建（开发时改完文件）自动带上，不用手动登记。
//
// 规则：
// - 中性色按 styles.css 的深色色板定标：浅色里是哪一级，深色里就是同一级（卡片白 → 深色卡片）。
// - 浅色底（各种浅红、浅蓝、浅黄…）→ 同色相的深色底；深色的字 → 同色相的浅色字。
// - 饱和色（强调蓝、红、绿的按钮和点）不动；带透明度的彩色（#0a84ff14 这种）不动。
// - bg-ink / bg-ink-2（深色块：主按钮、提示条、深色代码块、日志）：主题变量 ink 在深色里是浅色字，
//   底要另给一个「反相的面」（styles.css 的 --color-inverse），不然块变浅、上面的浅色字
//   （text-white、text-white/90、text-[#e5e5ea]…）看不见。
// - 深色块里面的手写色值不换：那些颜色本来就是照着深底配的（白色停止方块、浅灰说明字、白色圆点），
//   换了会压成深色、和块撞色。块自身的字色、边框同理不换；块自身的底照换（bg-ink 换成反相的面，
//   disabled:bg-[#f2f2f7] 这种状态底色也照常换）。
// - 黑色的浅叠层（hover、细线）→ 白色的浅叠层；厚的白色半透底（bg-white/95）→ 深色卡片半透底。
// - `.theme-keep` 和它里面的不换：内容本身就是浅色的（网页画面、PDF 页、HTML 画布、主题示意图、开关圆钮）。
//
// 生成的规则放在 Tailwind 的 utilities 层、用 :where() 包住前缀：和原来的类一样具体，
// 写在后面所以压过它；组件里别的状态类（hover:bg-accent 这种更具体的）照样生效。

import fs from "node:fs";
import path from "node:path";

const VIRTUAL_ID = "virtual:dark-colors.css";
const RESOLVED_ID = "\0" + VIRTUAL_ID;

// ---- 颜色 ----

const srgbToLinear = (c) => {
  c /= 255;
  return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
};
const linearToSrgb = (c) => {
  const v = c <= 0.0031308 ? 12.92 * c : 1.055 * c ** (1 / 2.4) - 0.055;
  return Math.round(Math.min(1, Math.max(0, v)) * 255);
};

/** "#rgb" / "#rgba" / "#rrggbb" / "#rrggbbaa" → { r, g, b, a }。 */
export function parseHex(hex) {
  let h = hex.replace("#", "");
  if (h.length === 3 || h.length === 4) h = [...h].map((c) => c + c).join("");
  const n = (i) => parseInt(h.slice(i, i + 2), 16);
  return { r: n(0), g: n(2), b: n(4), a: h.length === 8 ? n(6) / 255 : 1 };
}

function toOklch({ r, g, b }) {
  const [lr, lg, lb] = [r, g, b].map(srgbToLinear);
  const l = Math.cbrt(0.4122214708 * lr + 0.5363325363 * lg + 0.0514459929 * lb);
  const m = Math.cbrt(0.2119034982 * lr + 0.6806995451 * lg + 0.1073969566 * lb);
  const s = Math.cbrt(0.0883024619 * lr + 0.2817188376 * lg + 0.6299787005 * lb);
  const L = 0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s;
  const A = 1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s;
  const B = 0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s;
  return { L, C: Math.hypot(A, B), H: (Math.atan2(B, A) * 180) / Math.PI };
}

function oklabToLinear(L, A, B) {
  const l = (L + 0.3963377774 * A + 0.2158037573 * B) ** 3;
  const m = (L - 0.1055613458 * A - 0.0638541728 * B) ** 3;
  const s = (L - 0.0894841775 * A - 1.291485548 * B) ** 3;
  return [
    4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
    -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
    -0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s,
  ];
}

/** OKLCH → sRGB；超出色域就降饱和度（保色相）。 */
function fromOklch({ L, C, H }) {
  const h = (H * Math.PI) / 180;
  let c = C;
  for (let i = 0; i < 24; i++) {
    const lin = oklabToLinear(L, c * Math.cos(h), c * Math.sin(h));
    if (lin.every((v) => v >= -0.0005 && v <= 1.0005)) break;
    c *= 0.9;
  }
  const lin = oklabToLinear(L, c * Math.cos(h), c * Math.sin(h));
  const [r, g, b] = lin.map(linearToSrgb);
  return { r, g, b };
}

const hex2 = (n) => n.toString(16).padStart(2, "0");
function toHex({ r, g, b }, a = 1) {
  const base = `#${hex2(r)}${hex2(g)}${hex2(b)}`;
  return a >= 0.999 ? base : base + hex2(Math.round(Math.min(1, Math.max(0, a)) * 255));
}

// ---- 深色色板（和 styles.css 的 :root[data-theme="dark"] 一致） ----

/** 每种用途：浅色里的亮度 → 深色里的颜色（中性色按它插值）。 */
const ANCHORS = {
  // 底色：浅色里越白的越「浮」（卡片白 > 阅读面 > 侧栏 > 窗口），深色里同样越浮越亮。
  surface: [
    ["#f3f3f5", "#17171a"],
    ["#f5f5f7", "#19191b"],
    ["#f7f7f8", "#1e1e20"],
    ["#fafafa", "#202022"],
    ["#ffffff", "#28282b"],
  ],
  // 填充 / 悬停 / 选中（比底色深的那些）：深色里比卡片亮。
  fill: [
    ["#5a5a60", "#8a8a91"],
    ["#c7c7cc", "#4e4e53"],
    ["#d1d1d6", "#46464b"],
    ["#e5e5ea", "#3a3a3e"],
    ["#e8e8ec", "#36363a"],
    ["#ededf0", "#2f2f33"],
    ["#f0f0f2", "#2c2c30"],
  ],
  // 线。
  line: [
    ["#8e8e93", "#6e6e75"],
    ["#c7c7cc", "#4f4f55"],
    ["#d1d1d6", "#46464b"],
    ["#e5e5ea", "#3a3a3e"],
    ["#e8e8ec", "#333337"],
    ["#ececf0", "#2e2e31"],
    ["#f0f0f3", "#2c2c2f"],
    ["#ffffff", "#2a2a2d"],
  ],
  // 字：越黑越亮。
  text: [
    ["#000000", "#ffffff"],
    ["#1c1c1e", "#f2f2f5"],
    ["#3a3a3c", "#d6d6db"],
    ["#636366", "#a6a6ad"],
    ["#8e8e93", "#85858c"],
    ["#c7c7cc", "#58585e"],
    ["#e5e5ea", "#45454a"],
  ],
};

const anchorsL = Object.fromEntries(
  Object.entries(ANCHORS).map(([role, pairs]) => [
    role,
    pairs.map(([light, dark]) => [toOklch(parseHex(light)).L, toOklch(parseHex(dark)).L]).sort((x, y) => x[0] - y[0]),
  ]),
);

/** 按用途把浅色里的亮度换成深色里的亮度（锚点之间线性插值，两头外推截住）。 */
function mapL(role, L) {
  const pts = anchorsL[role];
  if (L <= pts[0][0]) return pts[0][1];
  if (L >= pts[pts.length - 1][0]) return pts[pts.length - 1][1];
  for (let i = 1; i < pts.length; i++) {
    const [x0, y0] = pts[i - 1];
    const [x1, y1] = pts[i];
    if (L <= x1) return y0 + ((L - x0) / (x1 - x0)) * (y1 - y0);
  }
  return L;
}

/** 底色的分界：比它亮的算「底」，暗的算「填充」（#f5f5f7 是窗口底，#f2f2f7 是填充）。 */
const SURFACE_MIN_L = toOklch(parseHex("#f4f4f6")).L;

/** 深色色板的中性灰带一点冷色（和 styles.css 的深色变量一致）。 */
const NEUTRAL = { C: 0.004, H: 286 };

/**
 * 一个颜色在深色里的样子。`role`：surface（底色、渐变）/ fill（悬停、按下这类状态底色：
 * 浅色里比卡片暗一点，深色里要比卡片亮一点）/ line（边框、分隔线、ring）/ text（字、图标）。
 * 不用换就回 `null`。
 */
export function darken(hex, role) {
  const rgba = parseHex(hex);
  const { L, C, H } = toOklch(rgba);
  const a = rgba.a;
  // 浅色的提示底本身就很淡（#fef2f2 的饱和度只有 0.014），中性灰的线要划得低。
  const neutral = C < 0.008;

  // 带透明度的：黑色浅叠层 → 白色浅叠层；白色半透底 → 深色卡片半透底；彩色的不动。
  if (a < 0.999) {
    if (neutral && L < 0.3) return a <= 0.35 ? toHex({ r: 255, g: 255, b: 255 }, Math.min(1, a * 1.25)) : null;
    // 白色半透：很淡的（bg-white/10）是叠在深色小块上提亮用的，照旧；厚的（bg-white/95）是磨砂的浅色面，换深色卡片。
    if (neutral && L > 0.95) return role === "surface" && a >= 0.5 ? toHex(parseHex("#28282b"), a) : null;
    if (L > 0.85 && C < 0.09) {
      const out = darken(toHex(rgba), role);
      return out ? out.slice(0, 7) + hex2(Math.round(a * 255)) : null;
    }
    return null;
  }

  if (role === "text") {
    if (neutral) return L > 0.9 ? null : toHex(fromOklch({ L: mapL("text", L), ...NEUTRAL }));
    // 彩色的字：深色字提亮到能在深底上读，色相不变。
    if (L >= 0.72) return null;
    const next = Math.min(0.8, 0.72 + (0.72 - L) * 0.2);
    return toHex(fromOklch({ L: next, C: Math.min(C, 0.16), H }));
  }

  if (role === "line") {
    if (neutral) return L < 0.5 ? null : toHex(fromOklch({ L: mapL("line", L), ...NEUTRAL }));
    if (L < 0.8 || C > 0.12) return null; // 饱和的彩色边（强调色、红色描边）不动
    return toHex(fromOklch({ L: mapL("line", L) + 0.03, C: Math.min(Math.max(C * 1.2, 0.03), 0.08), H }));
  }

  // surface / fill：状态底色（fill）一律按填充那一档换，比卡片亮。
  const scale = role === "fill" || L < SURFACE_MIN_L ? "fill" : "surface";
  if (neutral) {
    if (L < 0.4) return toHex(fromOklch({ L: 0.36, ...NEUTRAL })); // 深色小块（提示条、深色胶囊）：深色里抬高一点
    if (L < 0.55) return null;
    return toHex(fromOklch({ L: mapL(scale, L), ...NEUTRAL }));
  }
  if (L < 0.85 && C > 0.06) return null; // 饱和的彩色底（按钮、标记点）不动
  if (L < 0.6) return null;
  // 浅色的提示底（浅红、浅蓝、浅黄…）：和卡片差不多亮、带上色相，在卡片上看得出是一块。
  return toHex(fromOklch({ L: mapL(scale, L) + 0.06, C: Math.min(Math.max(C * 1.6, 0.03), 0.07), H }));
}

// ---- 扫类名 ----

/** 工具类前缀 → [用途, 生成的声明（`$` 换成颜色）, 选择器后缀]。 */
const UTILITIES = {
  bg: ["surface", "background-color: $"],
  from: ["surface", "--tw-gradient-from: $"],
  via: ["surface", "--tw-gradient-via: $"],
  to: ["surface", "--tw-gradient-to: $"],
  "ring-offset": ["surface", "--tw-ring-offset-color: $"],
  text: ["text", "color: $"],
  fill: ["text", "fill: $"],
  stroke: ["text", "stroke: $"],
  caret: ["text", "caret-color: $"],
  decoration: ["text", "text-decoration-color: $"],
  accent: ["text", "accent-color: $"],
  border: ["line", "border-color: $"],
  "border-t": ["line", "border-top-color: $"],
  "border-b": ["line", "border-bottom-color: $"],
  "border-l": ["line", "border-left-color: $"],
  "border-r": ["line", "border-right-color: $"],
  "border-x": ["line", "border-left-color: $; border-right-color: $"],
  "border-y": ["line", "border-top-color: $; border-bottom-color: $"],
  outline: ["line", "outline-color: $"],
  ring: ["line", "--tw-ring-color: $"],
  divide: ["line", "border-color: $", " > :not(:last-child)"],
};

/** 变体 → 选择器怎么拼。认不出的变体（响应式之类）不生成，构建时打一行提示。 */
/** `state`：悬停、按下、展开这类状态的底色按「填充」换（深色里比卡片亮，不是变暗）。 */
const VARIANTS = {
  hover: { suffix: ":hover", state: true },
  focus: { suffix: ":focus", state: true },
  "focus-visible": { suffix: ":focus-visible", state: true },
  "focus-within": { suffix: ":focus-within", state: true },
  active: { suffix: ":active", state: true },
  disabled: { suffix: ":disabled" },
  enabled: { suffix: ":enabled" },
  checked: { suffix: ":checked", state: true },
  first: { suffix: ":first-child" },
  last: { suffix: ":last-child" },
  "aria-expanded": { suffix: '[aria-expanded="true"]', state: true },
  "aria-selected": { suffix: '[aria-selected="true"]', state: true },
  "aria-checked": { suffix: '[aria-checked="true"]', state: true },
  "aria-pressed": { suffix: '[aria-pressed="true"]', state: true },
  "group-hover": { prefix: ".group:hover ", state: true },
  "group-focus-within": { prefix: ".group:focus-within ", state: true },
  placeholder: { pseudo: "::placeholder" },
  selection: { selection: true },
};

const UTILITY_RE = Object.keys(UTILITIES)
  .sort((a, b) => b.length - a.length)
  .join("|");
const CLASS_RE = new RegExp(
  String.raw`(?<![\w\-:\[])((?:[a-z][a-z-]*:)*)(${UTILITY_RE})-(\[#[0-9a-fA-F]{3,8}\]|white|black|ink-2|ink)(?:\/(\d{1,3}|\[0?\.\d+\]))?(?![\w\-\[])`,
  "g",
);

/** CSS 类名转义（Tailwind 的写法：非标识符字符前面加反斜杠）。 */
const escapeClass = (cls) => cls.replace(/[^a-zA-Z0-9_-]/g, (c) => "\\" + c);

const NAMED = { white: "#ffffff", black: "#000000" };

/** 深色块的底：深色里换成反相的面（styles.css 的 --color-inverse），不跟着 ink 变浅。 */
const INVERSE = { ink: "var(--color-inverse)", "ink-2": "var(--color-inverse-2)" };

/** 透明度后缀：`/90` → 0.9，`/[0.04]` → 0.04。 */
const alphaOf = (opacity) => (opacity.startsWith("[") ? Number(opacity.slice(1, -1)) : Number(opacity) / 100);

/** 扫 `dir` 下的 .ts / .tsx，生成深色换色 CSS。`warn` 收认不出的变体。 */
export function buildDarkCss(dir, warn = () => {}) {
  const found = new Map();
  const walk = (d) => {
    for (const entry of fs.readdirSync(d, { withFileTypes: true })) {
      const p = path.join(d, entry.name);
      if (entry.isDirectory()) walk(p);
      else if (/\.(tsx?|jsx?)$/.test(entry.name)) {
        const text = fs.readFileSync(p, "utf8");
        for (const m of text.matchAll(CLASS_RE)) found.set(m[0], m);
      }
    }
  };
  walk(dir);

  // 深色块（不带变体的 bg-ink、bg-ink-2、bg-ink/90…）：它和它里面的手写色值不换，见文件头。
  const inverseBlocks = [...found.entries()]
    .filter(([, m]) => !m[1] && m[2] === "bg" && m[3] in INVERSE)
    .map(([cls]) => `.${escapeClass(cls)}`)
    .sort();
  const blockSkip = inverseBlocks.flatMap((b) => [b, `${b} *`]).join(", ");
  const insideBlocks = inverseBlocks.map((b) => `${b} *`).join(", ");

  const rules = [];
  for (const [cls, m] of [...found.entries()].sort((x, y) => x[0].localeCompare(y[0]))) {
    const [, variantStr, utility, rawColor, opacity] = m;
    const [role, decl, after = ""] = UTILITIES[utility];
    // text-white 这类：白字落在彩色 / 深色底上，深色里照样是白字；黑底的遮罩照旧。
    if (rawColor === "white" && role !== "surface") continue;
    if (rawColor === "black" && !opacity) continue;
    const variants = variantStr.split(":").filter(Boolean);
    let dark;
    if (rawColor in INVERSE) {
      // 只有底色要换（text-ink、border-ink 走主题变量就对了）。
      if (utility !== "bg") continue;
      dark = opacity
        ? `color-mix(in oklab, ${INVERSE[rawColor]} ${Math.round(alphaOf(opacity) * 1000) / 10}%, transparent)`
        : INVERSE[rawColor];
    } else {
      let color = NAMED[rawColor] ?? rawColor.slice(1, -1);
      if (opacity) {
        const { r, g, b } = parseHex(color);
        color = toHex({ r, g, b }, alphaOf(opacity));
      }
      const isState = variants.some((v) => VARIANTS[v]?.state);
      dark = darken(color, role === "surface" && isState && utility === "bg" ? "fill" : role);
    }
    if (!dark) continue;

    let prefix = "";
    let suffix = "";
    let pseudo = "";
    let selection = false;
    let ok = true;
    for (const v of variants) {
      const spec = VARIANTS[v];
      if (!spec) {
        warn(`dark-colors：认不出变体「${v}:」，${cls} 在深色里不换色`);
        ok = false;
        break;
      }
      prefix += spec.prefix ?? "";
      suffix += spec.suffix ?? "";
      pseudo += spec.pseudo ?? "";
      selection ||= !!spec.selection;
    }
    if (!ok) continue;
    const self = `.${escapeClass(cls)}${suffix}`;
    // 不换 theme-keep 和它里面的；深色块里面的手写色不换，块自身只有底色类照换（见文件头）。
    // :where 不加具体度。
    const skip =
      rawColor in INVERSE || !blockSkip
        ? ".theme-keep, .theme-keep *"
        : utility === "bg"
          ? `.theme-keep, .theme-keep *, ${insideBlocks}`
          : `.theme-keep, .theme-keep *, ${blockSkip}`;
    const keep = `:not(:where(${skip}))`;
    const sel = selection
      ? `${prefix}${self}${keep} *::selection, ${prefix}${self}${keep}::selection`
      : `${prefix}${self}${keep}${after}${pseudo}`;
    rules.push(`  :where(:root[data-theme="dark"]) ${sel} { ${decl.replaceAll("$", dark)}; }`);
  }

  return [
    "/* 生成的（scripts/dark-colors.mjs）：深色主题下手写色值的换法。别手改。 */",
    "@layer utilities {",
    ...rules,
    "}",
    "",
  ].join("\n");
}

/** Vite 插件：`import "virtual:dark-colors.css"`；开发时改了组件，换色表跟着重算。 */
export function darkColors({ src = "src" } = {}) {
  let dir = "";
  let css = "";
  const warned = new Set();
  const warn = (msg) => {
    if (warned.has(msg)) return;
    warned.add(msg);
    console.warn(msg);
  };
  return {
    name: "dock-dark-colors",
    configResolved(config) {
      dir = path.resolve(config.root, src);
    },
    resolveId(id) {
      return id === VIRTUAL_ID ? RESOLVED_ID : null;
    },
    load(id) {
      if (id !== RESOLVED_ID) return null;
      css = buildDarkCss(dir, warn);
      return css;
    },
    handleHotUpdate({ file, server }) {
      if (!/\.(tsx?|jsx?)$/.test(file) || !file.startsWith(dir)) return;
      const next = buildDarkCss(dir, warn);
      if (next === css) return;
      const mod = server.moduleGraph.getModuleById(RESOLVED_ID);
      if (mod) {
        server.moduleGraph.invalidateModule(mod);
        server.reloadModule(mod);
      }
    },
  };
}
