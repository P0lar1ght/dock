import assert from "node:assert/strict";
import { test } from "node:test";
import { parseWebSearch, plainSnippet, postAuthor, searchFailure, searchLimits, searchResult } from "../src/components/tools/webSearch.ts";
import { sourceRows, sourcesValue } from "../src/components/settings/searchSources.ts";

test("搜索结果：标题、日期、摘要、来源", () => {
  const { hits, source } = parseWebSearch(
    [
      'Search results for "rust" (source: Exa（免 key）):',
      "1. https://a.dev/?q=x%26y",
      "   Rust · 笔记 · 2025-06-26",
      "   第一段 1. 不是新的一条",
      "2. https://b.dev/",
      "   只有标题",
      "3. https://c.dev/",
      "4. https://d.dev/",
      "   2024-01-02",
      "",
    ],
  );
  assert.equal(source, "Exa", "括号里的话不上界面");
  assert.deepEqual(
    hits.map((h) => [h.url.href, h.title, h.date, h.snippet]),
    [
      ["https://a.dev/?q=x%26y", "Rust · 笔记", "2025-06-26", "第一段 1. 不是新的一条"],
      ["https://b.dev/", "只有标题", "", ""],
      ["https://c.dev/", "", "", ""],
      ["https://d.dev/", "", "2024-01-02", ""],
    ],
  );
});

test("以前会话里的结果照样认：编码过的跳转地址", () => {
  const { hits, source } = parseWebSearch(['Search results for "rust":', "1. https%3A%2F%2Fblog.rust%2Dlang.org%2F2025%2F&rut=eb24be86", "2. javascript:alert(1)"]);
  assert.equal(source, "");
  assert.deepEqual(hits.map((h) => h.url.href), ["https://blog.rust-lang.org/2025/"]);
});

test("没有结果、报错：不当成结果", () => {
  assert.deepEqual(parseWebSearch(['No results for "x" (source: Kimi).']), { hits: [], source: "Kimi" });
  assert.equal(parseWebSearch(["搜索没做成，这不代表没有结果。各来源的情况：", "- Kimi：限流"]).hits.length, 0);
});

test("搜索来源：顺序、关掉的排后面、默认值不写进配置", () => {
  assert.deepEqual(sourceRows(null).map((r) => r.id + r.on), ["kimitrue", "minimaxtrue", "exatrue", "groktrue"]);
  assert.deepEqual(sourceRows(["exa", "Kimi", "bing", "exa"]).map((r) => r.id + r.on), ["exatrue", "kimitrue", "minimaxfalse", "grokfalse"]);
  assert.ok(sourceRows([]).every((r) => !r.on));
  assert.equal(sourcesValue(["kimi", "minimax", "exa", "grok"]), null);
  assert.deepEqual(sourcesValue([]), []);
  assert.deepEqual(sourcesValue(["exa", "kimi"]), ["exa", "kimi"]);
});

test("限定条件写成人话：不含的那天退一天，今年不写年份", () => {
  const limits = (args: Record<string, unknown>) => searchLimits(args, 2026);
  assert.deepEqual(limits({ query: "x" }), []);
  assert.deepEqual(limits({ allowed_x_handles: ["@SpaceX", "xai"], from_date: "2026-12-01" }), ["@SpaceX @xai", "12-01 起"]);
  assert.deepEqual(limits({ excluded_x_handles: ["bot"], from_date: "2026-12-01", to_date: "2026-12-15" }), ["不看 @bot", "12-01 到 12-14"]);
  assert.deepEqual(limits({ from_date: "2026-12-01", to_date: "2026-12-02" }), ["12-01"]);
  assert.deepEqual(limits({ to_date: "2026-01-01" }), ["2025-12-31 为止"]);
  assert.deepEqual(limits({ allowed_domains: ["docs.rs"], from_date: "昨天" }), ["docs.rs"]);
});

test("帖子的作者：名字和账号分开，账号以地址为准", () => {
  const author = (url: string, title: string) => postAuthor({ url: new URL(url), title, date: "", snippet: "" });
  assert.deepEqual(author("https://x.com/SpaceX/status/1", "SpaceX @SpaceX"), { name: "SpaceX", handle: "SpaceX" });
  assert.deepEqual(author("https://x.com/gergomoricz/status/1", "Gergő Móricz - @gergomoricz"), { name: "Gergő Móricz", handle: "gergomoricz" });
  assert.deepEqual(author("https://x.com/xqliu/status/1", "Larry说 🍀 (@xqliu)"), { name: "Larry说 🍀", handle: "xqliu" });
  assert.deepEqual(author("https://x.com/i/status/1", "Rust @rustlang"), { name: "Rust", handle: "rustlang" });
  assert.deepEqual(author("https://x.com/a_b/status/1", ""), { name: "a_b", handle: "a_b" });
});

test("网页摘要去掉 Markdown 符号，正文里的 # 和 | 不动", () => {
  assert.equal(plainSnippet("## FTS5 vs BM25 They aren't [alternatives](https://a.dev/x). `MATCH` **is**"), "FTS5 vs BM25 They aren't alternatives. MATCH is");
  assert.equal(plainSnippet("completes. | Method | Safe | |---|---| | recv | yes |"), "completes. · Method · Safe · recv · yes");
  assert.equal(plainSnippet("```rust fn a() ``` 之后"), "fn a() 之后");
  assert.equal(plainSnippet("C# 和 #[cfg(test)]，a | b"), "C# 和 #[cfg(test)]，a | b");
});

test("失败和一句话结果", () => {
  const out = "Error: 搜索没做成，这不代表没有结果。各来源的情况：\n- Kimi：太久没有回应\n- Exa（免 key）：限流，约 42 秒后恢复";
  assert.deepEqual(searchFailure(out), {
    message: "没搜成，不代表没有结果",
    sources: [{ name: "Kimi", why: "太久没有回应" }, { name: "Exa", why: "限流，约 42 秒后恢复" }],
  });
  assert.deepEqual(searchFailure("Error: from_date 要写成 YYYY-MM-DD"), { message: "from_date 要写成 YYYY-MM-DD", sources: [] });
  assert.equal(searchResult('Search results for "a" (source: Exa（免 key）):\n1. https://a.dev/\n'), "1 条 · Exa");
  assert.equal(searchResult('No results for "a" (source: Grok).'), "没搜到");
  assert.equal(searchResult("SSRF blocked: a.dev\n"), "SSRF blocked: a.dev", "没做成的不能说成没搜到");
});
