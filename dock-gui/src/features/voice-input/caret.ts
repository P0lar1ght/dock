// 量「输入框写成 text 之后，第 index 个字落在哪」（视口坐标），给飞字定落点。
// 输入框是 textarea，量不了局部：照它的排版搭一个看不见的镜像，在 index 处放个记号量位置。
// 镜像挂在 body（不在整窗 CSS zoom 里），量出来是布局像素，按输入框的实际缩放折成视口像素。

export interface Landing {
  x: number;
  y: number;
  /** 落地时的字号、行高（视口像素）和字体：和输入框里一样。 */
  size: number;
  lineHeight: number;
  fontFamily: string;
}

const COPY = [
  "boxSizing",
  "width",
  "borderTopWidth",
  "borderRightWidth",
  "borderBottomWidth",
  "borderLeftWidth",
  "borderStyle",
  "paddingTop",
  "paddingRight",
  "paddingBottom",
  "paddingLeft",
  "fontStyle",
  "fontVariant",
  "fontWeight",
  "fontStretch",
  "fontSize",
  "lineHeight",
  "fontFamily",
  "textAlign",
  "textTransform",
  "textIndent",
  "letterSpacing",
  "wordSpacing",
  "tabSize",
] as const;

/** 输入框最多长到这么高（和 Composer 的 MAX_HEIGHT 一致），再多就滚动。 */
const MAX_HEIGHT = 200;

export function caretLanding(ta: HTMLTextAreaElement, text: string, index: number): Landing | null {
  const style = getComputedStyle(ta);
  const mirror = document.createElement("div");
  for (const key of COPY) mirror.style[key] = style[key];
  Object.assign(mirror.style, {
    position: "absolute",
    visibility: "hidden",
    left: "-99999px",
    top: "0",
    height: "auto",
    whiteSpace: "pre-wrap",
    overflowWrap: "break-word",
  });
  mirror.textContent = text.slice(0, index);
  const mark = document.createElement("span");
  mark.textContent = text.slice(index, index + 1) || "\u200b";
  mirror.appendChild(mark);
  const rest = document.createTextNode(text.slice(index + 1));
  mirror.appendChild(rest);
  document.body.appendChild(mirror);
  const left = mark.offsetLeft;
  const lineTop = mark.offsetTop;
  const fullHeight = mirror.offsetHeight;
  mirror.remove();

  const rect = ta.getBoundingClientRect();
  if (rect.width === 0 || ta.offsetWidth === 0) return null;
  const z = rect.width / ta.offsetWidth;
  const fontSize = parseFloat(style.fontSize) || 15;
  const lineHeight = parseFloat(style.lineHeight) || fontSize * 1.35;
  // 写进去以后输入框会长高（底部贴着窗口，往上长）：落点跟着往上挪。
  const grow = Math.max(0, Math.min(fullHeight, MAX_HEIGHT) - ta.offsetHeight);
  // 输入框到顶以后滚到底（新字总在最后）：超出可见范围的落在最下面一行。
  const scroll = fullHeight > MAX_HEIGHT ? fullHeight - MAX_HEIGHT : ta.scrollTop;
  const y = rect.top + (lineTop - scroll - grow) * z;
  const bottom = rect.bottom - lineHeight * z;
  return {
    x: rect.left + left * z,
    y: Math.min(Math.max(y, rect.top - grow * z), bottom),
    size: fontSize * z,
    lineHeight: lineHeight * z,
    fontFamily: style.fontFamily,
  };
}
