// 构建产物放进 crate：`include_str!("../../assets/canvas.html")`。
import { copyFileSync, statSync } from "node:fs";
const to = new URL("../../../assets/canvas.html", import.meta.url);
copyFileSync(new URL("../dist/index.html", import.meta.url), to);
console.log(`canvas.html ${(statSync(to).size / 1024 / 1024).toFixed(2)} MB`);
