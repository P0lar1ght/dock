// 卡片页面给自己截图：在页面里把看得见的那一屏画到 canvas 上。
//
// 卡片 iframe 只开 allow-scripts（不同源），html2canvas 这类「先把文档克隆进子 iframe」的库在里面用不了
// （子 iframe 也是另一个不透明源，读不到它的 document）。这里直接按活文档画一张近似图：
// 背景色、边框、圆角、文字（按字 / 词量出位置）、<canvas>（Chart.js 之类，原样拷）、data: / blob: 图片、
// 内联 <svg>。渐变、阴影、伪元素、外站图片不画（外站图片会污染画布，画成灰块）。
//
// `dockSnap` 整个函数会被 toString() 送进卡片页面执行：不能引用外面的任何东西。

/* eslint-disable @typescript-eslint/no-explicit-any */

export function dockSnap(): Promise<HTMLCanvasElement> {
  const W = window.innerWidth;
  const H = window.innerHeight;
  const scale = Math.min(2, window.devicePixelRatio || 1);
  const canvas = document.createElement("canvas");
  canvas.width = Math.max(1, Math.round(W * scale));
  canvas.height = Math.max(1, Math.round(H * scale));
  const ctx = canvas.getContext("2d") as CanvasRenderingContext2D;
  ctx.scale(scale, scale);
  const jobs: Promise<void>[] = [];

  const solid = (c: string | null | undefined) => !!c && c !== "transparent" && !/rgba?\([^)]*,\s*0\)$/.test(c);
  const px = (v: string) => parseFloat(v) || 0;

  const rounded = (x: number, y: number, w: number, h: number, r: number) => {
    ctx.beginPath();
    const rad = Math.max(0, Math.min(r, w / 2, h / 2));
    if (rad > 0 && (ctx as any).roundRect) (ctx as any).roundRect(x, y, w, h, rad);
    else ctx.rect(x, y, w, h);
  };

  const box = (st: CSSStyleDeclaration, r: DOMRect) => {
    if (r.width <= 0 || r.height <= 0) return;
    const rad = px(st.borderTopLeftRadius);
    if (solid(st.backgroundColor)) {
      ctx.fillStyle = st.backgroundColor;
      rounded(r.left, r.top, r.width, r.height, rad);
      ctx.fill();
    }
    const bw = px(st.borderTopWidth);
    const same = bw > 0 && st.borderTopWidth === st.borderRightWidth && st.borderTopWidth === st.borderBottomWidth && st.borderTopWidth === st.borderLeftWidth;
    if (same && st.borderTopStyle !== "none" && solid(st.borderTopColor) && r.width > bw && r.height > bw) {
      ctx.strokeStyle = st.borderTopColor;
      ctx.lineWidth = bw;
      rounded(r.left + bw / 2, r.top + bw / 2, r.width - bw, r.height - bw, rad);
      ctx.stroke();
      return;
    }
    // 只画了某几条边（表格的分隔线、下划线式的标题）。
    const edge = (w: string, s: string, c: string, x: number, y: number, ew: number, eh: number) => {
      if (px(w) > 0 && s !== "none" && solid(c)) {
        ctx.fillStyle = c;
        ctx.fillRect(x, y, ew, eh);
      }
    };
    edge(st.borderTopWidth, st.borderTopStyle, st.borderTopColor, r.left, r.top, r.width, px(st.borderTopWidth));
    edge(st.borderBottomWidth, st.borderBottomStyle, st.borderBottomColor, r.left, r.bottom - px(st.borderBottomWidth), r.width, px(st.borderBottomWidth));
    edge(st.borderLeftWidth, st.borderLeftStyle, st.borderLeftColor, r.left, r.top, px(st.borderLeftWidth), r.height);
    edge(st.borderRightWidth, st.borderRightStyle, st.borderRightColor, r.right - px(st.borderRightWidth), r.top, px(st.borderRightWidth), r.height);
  };

  const font = (st: CSSStyleDeclaration) => `${st.fontStyle} ${st.fontWeight} ${st.fontSize} ${st.fontFamily}`;

  const text = (node: Text, st: CSSStyleDeclaration) => {
    let t = node.textContent || "";
    if (!t.trim()) return;
    if (st.textTransform === "uppercase") t = t.toUpperCase();
    else if (st.textTransform === "lowercase") t = t.toLowerCase();
    ctx.fillStyle = st.color;
    ctx.font = font(st);
    ctx.textBaseline = "middle";
    ctx.textAlign = "left";
    const range = document.createRange();
    // 拉丁按词、其余按字：折行时每一段都量得到自己的位置。
    const re = /[A-Za-z0-9_'’.,:;!?%$€£¥+\-/()#@&*=]+|\S/g;
    let m: RegExpExecArray | null;
    const raw = node.textContent || "";
    while ((m = re.exec(raw))) {
      range.setStart(node, m.index);
      range.setEnd(node, m.index + m[0].length);
      const rects = range.getClientRects();
      if (!rects.length) continue;
      const rr = rects[0];
      if (rr.bottom < 0 || rr.top > H || rr.right < 0 || rr.left > W) continue;
      ctx.fillText(t.slice(m.index, m.index + m[0].length), rr.left, rr.top + rr.height / 2, rects.length === 1 ? rr.width + 2 : undefined);
    }
  };

  const grayBox = (r: DOMRect) => {
    ctx.fillStyle = "#e9ecef";
    ctx.fillRect(r.left, r.top, r.width, r.height);
  };

  const walk = (el: Element) => {
    const st = getComputedStyle(el);
    if (st.display === "none" || st.visibility === "hidden") return;
    const alpha = px(st.opacity || "1");
    if (st.opacity !== "" && alpha === 0) return;
    const r = el.getBoundingClientRect();
    const clips = st.overflow !== "visible" && el !== document.documentElement && el !== document.body;
    if (clips && (r.bottom < 0 || r.right < 0 || r.top > H || r.left > W)) return;
    ctx.save();
    try {
      draw(el, st, r, alpha, clips);
    } catch {
      /* 一个元素画不了不连累整张 */
    }
    ctx.restore();
  };

  const draw = (el: Element, st: CSSStyleDeclaration, r: DOMRect, alpha: number, clips: boolean) => {
    if (st.opacity !== "") ctx.globalAlpha *= alpha;
    if (el !== document.documentElement && el !== document.body) box(st, r);
    const tag = el.tagName.toLowerCase();
    if (tag === "canvas") {
      try {
        ctx.drawImage(el as HTMLCanvasElement, r.left, r.top, r.width, r.height);
      } catch {
        grayBox(r);
      }
    } else if (tag === "img") {
      const img = el as HTMLImageElement;
      if (/^(data|blob):/.test(img.currentSrc || img.src) && img.complete && img.naturalWidth) ctx.drawImage(img, r.left, r.top, r.width, r.height);
      else grayBox(r);
    } else if (tag === "svg") {
      const alphaNow = ctx.globalAlpha;
      const svg = new XMLSerializer().serializeToString(el);
      const src = `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg.includes("xmlns=") ? svg : svg.replace("<svg", '<svg xmlns="http://www.w3.org/2000/svg"'))}`;
      jobs.push(
        new Promise<void>((done) => {
          const im = new Image();
          im.onload = () => {
            ctx.save();
            ctx.setTransform(scale, 0, 0, scale, 0, 0);
            ctx.globalAlpha = alphaNow;
            try {
              ctx.drawImage(im, r.left, r.top, r.width, r.height);
            } catch {
              /* 画不了就算了 */
            }
            ctx.restore();
            done();
          };
          im.onerror = () => done();
          im.src = src;
        }),
      );
    } else if (tag === "input" && /^(checkbox|radio)$/.test((el as HTMLInputElement).type)) {
      const on = (el as HTMLInputElement).checked;
      const size = Math.min(r.width, r.height);
      ctx.strokeStyle = "#868e96";
      ctx.lineWidth = 1;
      ctx.fillStyle = on ? "#1971c2" : "#ffffff";
      rounded(r.left, r.top, size, size, (el as HTMLInputElement).type === "radio" ? size / 2 : 3);
      ctx.fill();
      if (!on) ctx.stroke();
      if (on) {
        ctx.strokeStyle = "#ffffff";
        ctx.lineWidth = 2;
        ctx.beginPath();
        ctx.moveTo(r.left + size * 0.25, r.top + size * 0.52);
        ctx.lineTo(r.left + size * 0.43, r.top + size * 0.7);
        ctx.lineTo(r.left + size * 0.76, r.top + size * 0.32);
        ctx.stroke();
      }
    } else if (tag === "input" || tag === "textarea" || tag === "select") {
      const v = tag === "select" ? ((el as HTMLSelectElement).selectedOptions[0]?.text ?? "") : (el as HTMLInputElement).type === "password" ? "••••••" : (el as HTMLInputElement).value || (el as HTMLInputElement).placeholder || "";
      if (v) {
        ctx.fillStyle = (el as HTMLInputElement).value ? st.color : "#adb5bd";
        ctx.font = font(st);
        ctx.textBaseline = "middle";
        ctx.fillText(v, r.left + px(st.paddingLeft) + px(st.borderLeftWidth), r.top + r.height / 2, Math.max(1, r.width - px(st.paddingLeft) - px(st.paddingRight)));
      }
    } else if (tag !== "script" && tag !== "style" && tag !== "head" && tag !== "noscript" && tag !== "template") {
      if (clips) {
        ctx.beginPath();
        ctx.rect(r.left, r.top, r.width, r.height);
        ctx.clip();
      }
      for (const child of Array.from(el.childNodes)) {
        if (child.nodeType === 3) text(child as Text, st);
        else if (child.nodeType === 1) walk(child as Element);
      }
    }
  };

  const root = document.documentElement;
  const rootBg = getComputedStyle(document.body || root).backgroundColor;
  const htmlBg = getComputedStyle(root).backgroundColor;
  ctx.fillStyle = solid(rootBg) ? rootBg : solid(htmlBg) ? htmlBg : "#ffffff";
  ctx.fillRect(0, 0, W, H);
  walk(document.body || root);
  return Promise.all(jobs).then(() => canvas);
}

/** 送进卡片页面的脚本：定义 `window.__dockSnap`。 */
export const SNAP_SCRIPT = `window.__dockSnap=${dockSnap.toString()};`;
