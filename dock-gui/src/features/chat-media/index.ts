// 对话里的图、动图、视频、语音、表格：模型写 `![说明](路径)`，这里按类型画出来。
// 认类型、排版在 components/markdown/media.ts（纯函数，有单测）；外部地址点了才加载（ReplyMedia.tsx）。
// 文件面板里的视频 / 音频也由这里放。

import { createElement } from "react";
import { kindOf } from "../../components/markdown/media";
import { registerFilePreview, registerReplyMedia, type FilePreviewProps } from "../registry";
import { AudioCard, Video } from "./Player";
import { ReplyMedia } from "./ReplyMedia";

registerReplyMedia(ReplyMedia);

const nameOf = (path: string) => path.slice(path.lastIndexOf("/") + 1);

registerFilePreview({
  match: (name) => kindOf(name) === "video",
  binary: true,
  Viewer: ({ threadId, file }: FilePreviewProps) =>
    createElement(
      "div",
      { className: "flex min-h-0 flex-1 flex-col bg-[#f2f2f4] p-6" },
      createElement(Video, { target: { threadId, path: file.path, name: nameOf(file.path) }, alt: "", fill: true }),
    ),
});

registerFilePreview({
  match: (name) => kindOf(name) === "audio",
  binary: true,
  Viewer: ({ threadId, file }: FilePreviewProps) =>
    createElement(
      "div",
      { className: "flex min-h-0 flex-1 flex-col justify-center p-8" },
      createElement(AudioCard, { target: { threadId, path: file.path, name: nameOf(file.path) }, alt: "" }),
    ),
});
