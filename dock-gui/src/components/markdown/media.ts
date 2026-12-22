// 回复里的 `![说明](路径)`：不只是图，按扩展名认出图 / 视频 / 语音 / 表格 / 别的文件。
// 这里只管「写的是什么、怎么排」，不碰 DOM 也不读文件；画法在 features/chat-media。
//
// 排法（remarkMedia）：独占一行（或收在一行末尾）的抬成块，挨着的几行并成一组；
// 夹在一句话中间的留在行内；表格里独占一格的按缩略图画。

import type { Parent, PhrasingContent, Root, RootContent } from "mdast";

export type MediaKind = "image" | "video" | "audio" | "table" | "file";

/** 模型写的那一条，原样。 */
export interface MediaItem {
  src: string;
  alt: string;
}

/** `block` 独占一块；`cell` 表格里独占一格；`inline` 夹在文字里。 */
export type MediaLayout = "block" | "cell" | "inline";

export type MediaSource =
  /** 盘上的文件：相对会话目录、绝对路径或 `~/`。 */
  | { at: "local"; path: string }
  /** 外部地址：加载等于告诉对方「有人打开了」，地址里还可能带着数据，要用户点了才加载。 */
  | { at: "remote"; url: string; host: string }
  /** `data:image/…`：内容就在地址里，不联网。 */
  | { at: "data"; url: string }
  /** 别的协议：不加载。 */
  | { at: "blocked"; reason: string };

export interface ParsedMedia {
  kind: MediaKind;
  source: MediaSource;
  /** 文件名（没有说明时拿它当标题）。 */
  name: string;
}

const KINDS: Record<Exclude<MediaKind, "file">, string> = {
  image: "png jpg jpeg gif webp svg avif bmp ico",
  video: "mp4 m4v mov webm",
  audio: "mp3 m4a wav aac ogg oga opus flac",
  table: "csv tsv",
};
const BY_EXT = new Map(Object.entries(KINDS).flatMap(([kind, exts]) => exts.split(" ").map((e) => [e, kind as MediaKind] as const)));

const MIME: Record<string, string> = {
  jpg: "image/jpeg",
  svg: "image/svg+xml",
  ico: "image/x-icon",
  mp4: "video/mp4",
  m4v: "video/mp4",
  mov: "video/quicktime",
  webm: "video/webm",
  mp3: "audio/mpeg",
  m4a: "audio/mp4",
  wav: "audio/wav",
  aac: "audio/aac",
  ogg: "audio/ogg",
  oga: "audio/ogg",
  opus: "audio/ogg",
  flac: "audio/flac",
};

export function extOf(name: string): string {
  const base = name.slice(name.lastIndexOf("/") + 1);
  const dot = base.lastIndexOf(".");
  return dot > 0 ? base.slice(dot + 1).toLowerCase() : "";
}

export const kindOf = (name: string): MediaKind => BY_EXT.get(extOf(name)) ?? "file";

export function mimeOf(name: string): string {
  const ext = extOf(name);
  return MIME[ext] ?? (kindOf(name) === "image" ? `image/${ext}` : "application/octet-stream");
}

function decode(s: string): string {
  try {
    return decodeURIComponent(s);
  } catch {
    return s; // 文件名里本来就有 %
  }
}

const baseName = (path: string) => path.replace(/\/+$/, "").split("/").pop() || path;

export function parseMedia(src: string): ParsedMedia {
  const raw = src.trim();
  if (/^data:image\/[\w.+-]+[;,]/i.test(raw)) return { kind: "image", source: { at: "data", url: raw }, name: "图片" };
  if (/^https?:\/\//i.test(raw)) {
    let url: URL;
    try {
      url = new URL(raw);
    } catch {
      return { kind: "file", source: { at: "blocked", reason: "地址写得不对" }, name: raw };
    }
    const path = decode(url.pathname);
    // 写成图片语法又看不出类型的（`/chart?id=3`）按图片算。
    const kind = extOf(path) ? kindOf(path) : "image";
    return { kind, source: { at: "remote", url: url.href, host: url.host }, name: baseName(path) || url.host };
  }
  let path = raw;
  if (/^file:\/\//i.test(raw)) path = raw.replace(/^file:\/\/(localhost)?/i, "");
  else if (/^[a-z][a-z0-9+.-]*:/i.test(raw) || raw.startsWith("//")) {
    return { kind: "file", source: { at: "blocked", reason: "不支持这种地址" }, name: raw };
  }
  // `#t=20`（视频的某一刻）/ `#xywh=…`（图上的一块）是给界面看的，不是文件名的一部分。
  path = decode(path.replace(/#(?:t|xywh)=[^#/]*$/, ""));
  if (!path) return { kind: "file", source: { at: "blocked", reason: "没写路径" }, name: "" };
  return { kind: kindOf(path), source: { at: "local", path }, name: baseName(path) };
}

// ---- 排版 ----

type Inline = PhrasingContent;

/** 渲染成 `<dock-media>`，由 Markdown.tsx 换成组件；条目走属性带过去。 */
function mediaNode(items: MediaItem[], layout: MediaLayout): RootContent {
  return {
    type: "dockMedia",
    children: [],
    data: { hName: "dock-media", hProperties: { items: JSON.stringify(items), layout } },
  } as unknown as RootContent;
}

type ImageNode = Extract<Inline, { type: "image" }>;
const itemOf = (n: ImageNode): MediaItem => ({ src: n.url, alt: n.alt ?? "" });
const isBlank = (n: Inline) => n.type === "text" && !n.value.trim();

/** 一段按换行（软换行、硬换行都算）拆成行；`sep` 是这一行前面的那个换行。 */
function linesOf(children: Inline[]): { sep: Inline | null; nodes: Inline[] }[] {
  const lines: { sep: Inline | null; nodes: Inline[] }[] = [{ sep: null, nodes: [] }];
  for (const node of children) {
    if (node.type === "break") lines.push({ sep: node, nodes: [] });
    else if (node.type === "text" && node.value.includes("\n")) {
      node.value.split("\n").forEach((value, i) => {
        if (i > 0) lines.push({ sep: { type: "text", value: "\n" }, nodes: [] });
        if (value) lines[lines.length - 1].nodes.push({ type: "text", value });
      });
    } else lines[lines.length - 1].nodes.push(node);
  }
  return lines;
}

/** 一段拆成「文字段 / 媒体块」交替；没有能抬出来的就原样返回。 */
function splitParagraph(p: Extract<RootContent, { type: "paragraph" }>): RootContent[] {
  if (!p.children.some((n) => n.type === "image")) return [p];
  const out: RootContent[] = [];
  let text: Inline[] = [];
  let media: MediaItem[] = [];
  const flushText = () => {
    if (text.some((n) => !isBlank(n))) out.push({ type: "paragraph", children: text });
    text = [];
  };
  const flushMedia = () => {
    if (media.length) out.push(mediaNode(media, "block"));
    media = [];
  };
  for (const { sep, nodes } of linesOf(p.children)) {
    // 从行尾往前数：末尾那几张图抬出来，前面的字留着。
    let cut = nodes.length;
    while (cut > 0 && (nodes[cut - 1].type === "image" || isBlank(nodes[cut - 1]))) cut--;
    const images = nodes.slice(cut).filter((n): n is ImageNode => n.type === "image");
    const words = images.length ? nodes.slice(0, cut) : nodes;
    if (words.length) {
      flushMedia();
      if (text.length && sep) text.push(sep);
      text.push(...words);
    }
    if (images.length) {
      flushText();
      media.push(...images.map(itemOf));
    }
  }
  flushText();
  flushMedia();
  return out;
}

/** 剩在文字里的图：换成行内的小件（也免得 `<img>` 自己去加载外部地址）。 */
function inlineImages(parent: Parent) {
  parent.children = parent.children.map((node) => {
    if (node.type === "image") return mediaNode([itemOf(node)], "inline");
    if ("children" in node) inlineImages(node);
    return node;
  }) as typeof parent.children;
}

function liftBlocks(parent: Parent) {
  parent.children = parent.children.flatMap((node): RootContent[] => {
    if (node.type === "paragraph") return splitParagraph(node);
    if (node.type === "tableCell") {
      const solid = node.children.filter((n) => !isBlank(n));
      if (solid.length > 0 && solid.every((n) => n.type === "image")) {
        node.children = [mediaNode((solid as ImageNode[]).map(itemOf), "cell") as unknown as Inline];
      }
    } else if ("children" in node) liftBlocks(node);
    return [node];
  }) as typeof parent.children;
}

export function remarkMedia() {
  return (tree: Root) => {
    liftBlocks(tree);
    inlineImages(tree);
  };
}

/** 流式时末尾写到一半的 `![说明](out/a…`：先别露出这截源码，收完整了再画。 */
export const holdBackMedia = (text: string) => text.replace(/!\[[^\]\n]*(?:\](?:\([^)\n]*)?)?$/, "");
