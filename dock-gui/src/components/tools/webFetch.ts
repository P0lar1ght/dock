// `web_fetch` 的结果：第一行「HTTP 200 <最终地址>」，空一行，再是正文。
// 长网页只带开头，末尾一段说全文存在哪；PDF、图片这些没有正文，只有一句存在哪。
// 两句都是写给模型的英文，界面拆出来画成一行文件。写法见 dock-web 的 fetch.rs。

export interface FetchedPage {
  code: number | null;
  /** 给人看的正文（不带那句提示）；存成文件的没有正文。 */
  text: string;
  saved: { path: string; note: string } | null;
}

const TRUNCATED = /\n\n\[page truncated: showing the first (\d+) of (\d+) bytes [^\n]*?Full page written to: (.+?)\. (?:Read the rest|It has very long lines)[^\n]*\]\s*$/;
const FILE = /\[([^\n]+?), ([\d.]+ [KM]B)\. Saved to: (.+?)\. (?:Open it with|read_file cannot)[^\n]*\]\s*$/;

const kb = (bytes: string) => {
  const n = Number(bytes) / 1024;
  return n < 1024 ? `${Math.max(1, Math.round(n))} KB` : `${(n / 1024).toFixed(1)} MB`;
};

export function parseFetched(output: string): FetchedPage {
  const head = output.match(/^HTTP (\d+)[^\n]*\n?\n?/);
  const code = head ? Number(head[1]) : null;
  const text = head ? output.slice(head[0].length) : output;
  const cut = text.match(TRUNCATED);
  if (cut) return { code, text: text.slice(0, cut.index), saved: { path: cut[3], note: `全文 ${kb(cut[2])}，先看了前 ${kb(cut[1])}` } };
  const file = text.match(FILE);
  if (file) return { code, text: text.slice(0, file.index), saved: { path: file[3], note: file[2] } };
  return { code, text, saved: null };
}
