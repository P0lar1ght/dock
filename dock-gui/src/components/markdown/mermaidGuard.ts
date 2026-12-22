// Mermaid 图里也能引外部图片：`A@{ img: "https://…" }`、时序图 `properties` 的 icon、标签里的
// `<img>`、样式里的 `url(…)`。它的 securityLevel strict 只清脚本，这些照样一画就加载——和回复里的
// 外部图片是同一个口子（地址是模型写的，可能带着会话里的东西）。画之前先看源码，像的就等用户点。
//
// 宁可多问一次：同时出现「外部地址」和「会去加载的写法」就算；用转义藏字的两样都算有。

/** `\n` 和 `\"` 在标签里很常见，藏不住地址；别的反斜杠转义、拼得出 `https:/` 的字符实体算藏字。 */
const HIDDEN = /\\(?![n"])|&#|#(?:47|58|92|72|80|83|84|104|112|115|116|sol|bsol|colon);/i;
const ADDRESS = /\/\/|https?:/i;
const LOADS = /img|image|icon|url|import|src|poster|background/i;

export function mayLoadExternal(code: string): boolean {
  if (HIDDEN.test(code)) return true;
  // 浏览器解析地址时会丢掉制表符和换行：`ht⇥tps:` 也是 https。
  return LOADS.test(code) && ADDRESS.test(code.replace(/[\t\r\n]/g, ""));
}
