// 自己画的图标：lucide 里没有合适的才画。和 lucide 同一套规矩（24 网格、圆头线条、2px 线宽），
// 用 createLucideIcon 包，`size` / `strokeWidth` / `className` 用法一样。
import { createLucideIcon } from "lucide-react";

/**
 * 插件：一块拼图，只留顶上和右边两个凸起。lucide 的 Puzzle 凸起凹口共四个，
 * 侧栏那种 15px 的尺寸会糊成一团。
 */
export const PluginIcon = createLucideIcon("dock-plugin", [
  [
    "path",
    {
      d: "M5.5 7h2.6a.6.6 0 0 0 .5-.9 2.75 2.75 0 1 1 4.8 0 .6.6 0 0 0 .5.9h1.6a2 2 0 0 1 2 2v1.6a.6.6 0 0 0 .9.5 2.75 2.75 0 1 1 0 4.8.6.6 0 0 0-.9.5V19a2 2 0 0 1-2 2h-10a2 2 0 0 1-2-2V9a2 2 0 0 1 2-2Z",
      key: "piece",
    },
  ],
]);

/** X（推特）的标志。lucide 不收商标；这是 Tabler 的 brand-x（MIT），同样是 24 网格、2px 线宽。 */
export const XIcon = createLucideIcon("dock-x", [
  ["path", { d: "M4 4l11.733 16h4.267l-11.733 -16z", key: "body" }],
  ["path", { d: "M4 20l6.768 -6.768m2.46 -2.46l6.772 -6.772", key: "stroke" }],
]);
