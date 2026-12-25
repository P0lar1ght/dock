// 抓网页的卡片：写给模型的那句提示拆成一行文件，正文里不再露出来。
import assert from "node:assert/strict";
import { test } from "node:test";
import { parseFetched } from "../src/components/tools/webFetch.ts";

test("短网页：只有状态码和正文", () => {
  assert.deepEqual(parseFetched("HTTP 200 https://a.com/\n\n# 标题\n正文"), { code: 200, text: "# 标题\n正文", saved: null });
});

test("长网页：提示拆出来，正文干净", () => {
  const out =
    "HTTP 200 https://a.com/\n\n开头\n第二段\n\n[page truncated: showing the first 29933 of 350419 bytes (6233 lines in full). Full page written to: /Users/me/.dock/tool-output/ab-call_1.md. Read the rest with read_file offset=510; do not re-read the lines above. To find something specific, grep that file instead.]";
  assert.deepEqual(parseFetched(out), {
    code: 200,
    text: "开头\n第二段",
    saved: { path: "/Users/me/.dock/tool-output/ab-call_1.md", note: "全文 342 KB，先看了前 29 KB" },
  });
});

test("开头停在第一行中间的那种提示也认得", () => {
  const out =
    "HTTP 200 https://a.com/\n\n半行\n\n[page truncated: showing the first 198 of 913 bytes (2 lines in full). Full page written to: /tmp/tool-output/a.md. Read the rest with read_file offset=1 (the part above stops inside line 1, so start there again). To find something specific, grep that file instead.]";
  assert.deepEqual(parseFetched(out).saved, { path: "/tmp/tool-output/a.md", note: "全文 1 KB，先看了前 1 KB" });
});

test("文件：没有正文，只有存在哪", () => {
  const out = "HTTP 200 https://a.com/x\n\n[PDF document, 2.1 MB. Saved to: /tmp/tool-output/ab-1.pdf. Open it with read_file.]";
  assert.deepEqual(parseFetched(out), { code: 200, text: "", saved: { path: "/tmp/tool-output/ab-1.pdf", note: "2.1 MB" } });
  const zip = "HTTP 200 https://a.com/x\n\n[zip archive, 3 KB. Saved to: /tmp/a.zip. read_file cannot open this type; use bash if you need what is inside.]";
  assert.equal(parseFetched(zip).saved?.path, "/tmp/a.zip");
});

test("认不出的原样给：旧会话、报错、网页里自己写了类似的话", () => {
  assert.deepEqual(parseFetched("Error: cross-host redirect"), { code: null, text: "Error: cross-host redirect", saved: null });
  assert.equal(parseFetched("HTTP 200 https://a.com/\n\n很长\n\n[truncated]").text, "很长\n\n[truncated]");
  assert.equal(parseFetched("HTTP 200 https://a.com/\n\n[page truncated: 随便写的]\n后面还有").saved, null);
});
