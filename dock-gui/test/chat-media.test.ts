// 回复里的 `![说明](路径)`：认类型、认来源、怎么排（components/markdown/media.ts、pathLink.ts 的 locatePath）。
// 原缺陷：本地路径塞进 <img src> 加载不出来；外部图片不拦，回复一画出来就把地址（可能带着数据）发出去了。

import assert from "node:assert/strict";
import { test } from "node:test";
import remarkGfm from "remark-gfm";
import remarkParse from "remark-parse";
import { unified } from "unified";
import { holdBackMedia, mimeOf, parseMedia, remarkMedia } from "../src/components/markdown/media.ts";
import { mayLoadExternal } from "../src/components/markdown/mermaidGuard.ts";
import { locatePath } from "../src/components/markdown/pathLink.ts";

/** 画成一行好比对的样子：文字段原样，媒体写成 `[布局: 地址, 地址]`。 */
function layout(md: string): string[] {
  const p = unified().use(remarkParse).use(remarkGfm).use(remarkMedia);
  const show = (n: any): string => {
    if (n.type === "dockMedia") {
      const { items, layout } = n.data.hProperties;
      return `[${layout}: ${JSON.parse(items).map((i: { src: string }) => i.src).join(", ")}]`;
    }
    if (n.type === "text") return n.value;
    if (n.type === "break") return "\n";
    if (n.type === "image") throw new Error("漏下一个原生图片节点");
    return (n.children ?? []).map(show).join("");
  };
  return (p.runSync(p.parse(md)) as any).children.map(show);
}

test("独占一行的抬成块，挨着的几行并成一组，隔空行的各是各的", () => {
  assert.deepEqual(layout("![a](a.png)"), ["[block: a.png]"]);
  assert.deepEqual(layout("改好了：\n![a](a.png)\n![b](b.png)\n看看行不行"), ["改好了：", "[block: a.png, b.png]", "看看行不行"]);
  assert.deepEqual(layout("![a](a.png)\n\n![b](b.png)"), ["[block: a.png]", "[block: b.png]"]);
});

test("收在一行末尾的也抬成块，字留在前面；夹在句子中间的留在行内", () => {
  assert.deepEqual(layout("如下：![a](a.png)"), ["如下：", "[block: a.png]"]);
  assert.deepEqual(layout("图标 ![a](a.png) 换了"), ["图标 [inline: a.png] 换了"]);
  assert.deepEqual(layout("[![徽章](https://x.dev/b.svg)](https://x.dev)"), ["[inline: https://x.dev/b.svg]"]);
});

test("列表项里、表格里也认", () => {
  assert.deepEqual(layout("- 第一步\n  ![a](a.png)"), ["第一步[block: a.png]"]);
  assert.deepEqual(layout("| 前 | 后 |\n|---|---|\n| ![a](a.png) | 见 ![b](b.png) |"), ["前后[cell: a.png]见 [inline: b.png]"]);
});

test("没有图的段落原样不动；代码里的不算", () => {
  assert.deepEqual(layout("第一行\n第二行"), ["第一行\n第二行"]);
  assert.deepEqual(layout("写成 `![a](a.png)`"), ["写成 "]);
});

test("按扩展名认类型，外部地址、data、别的协议分开", () => {
  assert.equal(parseMedia("out/a.PNG").kind, "image");
  assert.equal(parseMedia("demo.mp4#t=20").kind, "video");
  assert.deepEqual(parseMedia("demo.mp4#t=20").source, { at: "local", path: "demo.mp4" });
  assert.equal(parseMedia("q3.csv").kind, "table");
  assert.equal(parseMedia("报告.pdf").kind, "file");
  assert.deepEqual(parseMedia("%E6%88%AA%E5%9B%BE%201.png").source, { at: "local", path: "截图 1.png" });
  assert.deepEqual(parseMedia("file:///tmp/a.png").source, { at: "local", path: "/tmp/a.png" });
  assert.deepEqual(parseMedia("100%.png").source, { at: "local", path: "100%.png" });
  const remote = parseMedia("https://evil.example/p?d=secret");
  assert.equal(remote.kind, "image");
  assert.deepEqual(remote.source, { at: "remote", url: "https://evil.example/p?d=secret", host: "evil.example" });
  assert.equal(parseMedia("data:image/png;base64,AAAA").source.at, "data");
  for (const src of ["javascript:alert(1)", "//evil.example/a.png", "data:text/html,<b>", "blob:x", ""]) {
    assert.equal(parseMedia(src).source.at, "blocked", src);
  }
  assert.equal(mimeOf("a.jpg"), "image/jpeg");
  assert.equal(mimeOf("a.webp"), "image/webp");
});

test("路径换成能读的：目录里给相对，外面给绝对，文档从自己的目录算", () => {
  const cwd = "/Users/me/app";
  assert.equal(locatePath("out/a.png", cwd), "out/a.png");
  assert.equal(locatePath("./out/../a.png", cwd), "a.png");
  assert.equal(locatePath("/Users/me/app/out/a.png", cwd), "out/a.png");
  assert.equal(locatePath("/tmp/a.png", cwd), "/tmp/a.png");
  assert.equal(locatePath("../b/a.png", cwd), "/Users/me/b/a.png");
  assert.equal(locatePath("~/Desktop/a.png", cwd), "/Users/me/Desktop/a.png");
  assert.equal(locatePath("../assets/a.png", cwd, "docs/x"), "docs/assets/a.png");
  assert.equal(locatePath("a.png", cwd, "/tmp/doc"), "/tmp/doc/a.png");
  assert.equal(locatePath("a.png", null), "a.png");
  assert.equal(locatePath("../a.png", null), null);
});

test("流式时写到一半的先不露出来", () => {
  for (const half of ["![", "![说明", "![说明]", "![说明](", "![说明](out/a.p"]) assert.equal(holdBackMedia(`好了 ${half}`), "好了 ", half);
  assert.equal(holdBackMedia("好了 ![说明](a.png)"), "好了 ![说明](a.png)");
  assert.equal(holdBackMedia("真不错!"), "真不错!");
});

test("Mermaid 图里引了外部资源的先不画；普通的图、只带链接的照画", () => {
  const held = [
    'flowchart LR\n  A@{ img: "https://evil.example/p.png?d=secret", w: 60 } --> B',
    'flowchart LR\n  A@{ label: "}", img: "//evil.example/p.png" }',
    'flowchart LR\n  A@{ img: "ht\ttps:/\t/evil.example/p.png" }',
    'flowchart LR\n  A@{ "\\x69mg": "\\x68ttps:\\x2f\\x2fevil.example" }',
    'sequenceDiagram\n  participant A\n  properties A: {"icon": "https://evil.example/i.png"}',
    'flowchart LR\n  A["<img src=https://evil.example/p.png>"]',
    '%%{init: {"themeCSS": ".node{background:url(https://evil.example/p)}"}}%%\nflowchart LR\n  A-->B',
    '%%{init: {"themeCSS": ".node{background:\\u0075rl(x)}"}}%%\nflowchart LR\n  A-->B',
    "flowchart LR\n  A-->B\n  style A fill:url(https:evil.example/p)",
    "flowchart LR\n  A-->B\n  style A fill:url(#104;ttps:evil.example/p)",
  ];
  for (const code of held) assert.equal(mayLoadExternal(code), true, code);
  const fine = [
    'flowchart LR\n  A["第一行\\n第二行"] --> B\n  style A fill:#333;\n  classDef x fill:#f9f,stroke:#333;',
    'flowchart LR\n  A --> B\n  click A "https://dock.example/docs"',
    "sequenceDiagram\n  A->>B: GET /api/image\n  B-->>A: 200",
    'classDiagram\n  class List~T~ {\n    +url String\n  }',
  ];
  for (const code of fine) assert.equal(mayLoadExternal(code), false, code);
});
