// HTML 卡片的页面装配：模型写的 HTML → 卡片 iframe 的 srcdoc（纯函数，Node 里能测）。
//
// - 注入桥 `window.dock`（data / onData / setData / send）和报错回传；
// - `dock:lib/<名字>` 换成随包带的库（data: URL，离线可用），由调用方给 URL；
// - 桥脚本塞在第一行、不带换行，库走 src 不内联：页面报错的行号就是 vN.html 的行号。
// - 沙箱不同源，localStorage 一碰就抛错：桥换成内存版，页面照常跑（刷新即丢）。
//
// 隔离：卡片 iframe 只开 allow-scripts（不同源），碰不到外层画布界面（它握着宿主的 AppBridge）、
// 宿主和用户文件；能做的只有给外层 postMessage 这几种消息，外层按 `event.source` 认人、按类型白名单收。
// 页面要发给 Agent 的话（`dock.send`、报错修复）都要用户在外层点了才发。

/** 页面 → 外层的消息。 */
export type FromCard =
  | { type: "ready" }
  | { type: "setData"; data: unknown }
  | { type: "send"; text: string }
  | { type: "error"; message: string; line: number | null; col: number | null }
  /** 沙箱（CSP）拦下的资源：页面要的东西没拿到，多半会空着一块。 */
  | { type: "blocked"; uri: string; directive: string }
  /** 外层要的截图（`snap` 请求的回答）。 */
  | { type: "snap"; id: string; dataURL: string | null; width: number; height: number; error: string | null };

/** 截图最大多大（data URL 字符数）。 */
const SNAP_LIMIT = 12 * 1024 * 1024;

const LIB_RE = /(["'])dock:lib\/([\w.-]+)\1/g;

/** 页面里用到的 `dock:lib/` 库名。 */
export function libNames(html: string): string[] {
  const out = new Set<string>();
  for (const m of html.matchAll(LIB_RE)) out.add(m[2]);
  return [...out];
}

/** JSON 放进 <script> 里：挡住 `</script>` 和 U+2028/2029。 */
export function scriptJson(value: unknown): string {
  return JSON.stringify(value ?? null)
    .replace(/</g, "\\u003c")
    .replace(/\u2028/g, "\\u2028")
    .replace(/\u2029/g, "\\u2029");
}

function bridge(data: unknown): string {
  // 一行，别加换行（见文件头）。
  // WebKit（macOS 桌面端的 WKWebView）在不同源的沙箱 iframe 里把所有报错都抹成 "Script error."、不给行号：
  // 定时器、动画帧、事件监听的回调由桥包一层 try/catch，自己从 stack 里取行号（about:srcdoc:<行>:<列>）。
  const js = `(function(){var P=window.parent,L=[];function post(m){m.__dock=1;try{P.postMessage(m,"*")}catch(e){}}function emit(d){L.slice().forEach(function(f){try{f(d)}catch(e){report(e)}})}function at(e){var m=e&&e.stack&&/about:srcdoc:(\\d+):(\\d+)/.exec(String(e.stack));return m?[+m[1],+m[2]]:[null,null]}function report(e,line,col){if(line==null){var a=at(e);line=a[0];col=a[1]}var msg=e&&e.message?(e.name?e.name+": ":"")+e.message:String(e);post({type:"error",message:msg,line:line||null,col:col||null})}var dock={data:${scriptJson(data)},onData:function(f){L.push(f);return function(){L=L.filter(function(x){return x!==f})}},setData:function(d){dock.data=d;post({type:"setData",data:d});emit(d)},send:function(t){post({type:"send",text:String(t)})}};window.dock=dock;function snap(id,lib){var done=function(c){var u=null,er=null;try{u=c.toDataURL("image/png")}catch(x){er=String(x&&x.message||x)}post({type:"snap",id:id,dataURL:u,width:c.width,height:c.height,error:er})};var fail=function(x){post({type:"snap",id:id,dataURL:null,width:0,height:0,error:String(x&&x.message||x)})};var go=function(){try{window.__dockSnap().then(done,fail)}catch(x){fail(x)}};if(window.__dockSnap)return go();var s=document.createElement("script");s.src=lib;s.onload=go;s.onerror=function(){fail("截图库加载失败")};(document.head||document.documentElement).appendChild(s)}window.addEventListener("message",function(e){if(e.source!==P)return;var m=e.data;if(!m||!m.__dock)return;if(m.type==="data"){dock.data=m.data;emit(m.data)}else if(m.type==="snap"&&typeof m.id==="string"&&typeof m.lib==="string"){snap(m.id,m.lib)}});document.addEventListener("securitypolicyviolation",function(e){post({type:"blocked",uri:String(e.blockedURI||""),directive:String(e.effectiveDirective||e.violatedDirective||"")})});window.addEventListener("error",function(e){if(e.error||e.message)report(e.error||e.message,e.lineno,e.colno)});window.addEventListener("unhandledrejection",function(e){report(e.reason)});window.addEventListener("DOMContentLoaded",function(){post({type:"ready"})});var W=new WeakMap();function wrap(f){if(typeof f!=="function")return f;var w=W.get(f);if(w)return w;w=function(){try{return f.apply(this,arguments)}catch(e){report(e)}};W.set(f,w);return w}var T=EventTarget.prototype,ae=T.addEventListener,re=T.removeEventListener;T.addEventListener=function(t,f,o){return ae.call(this,t,wrap(f),o)};T.removeEventListener=function(t,f,o){return re.call(this,t,typeof f==="function"&&W.get(f)||f,o)};["setTimeout","setInterval","requestAnimationFrame"].forEach(function(n){var o=window[n];if(o)window[n]=function(f){var a=[].slice.call(arguments);a[0]=wrap(f);return o.apply(window,a)}});try{window.localStorage}catch(e){function M(){var s={};return{getItem:function(k){return Object.prototype.hasOwnProperty.call(s,k)?s[k]:null},setItem:function(k,v){s[k]=String(v)},removeItem:function(k){delete s[k]},clear:function(){s={}},key:function(i){var k=Object.keys(s)[i];return k===undefined?null:k},get length(){return Object.keys(s).length}}}try{Object.defineProperty(window,"localStorage",{value:M(),configurable:true});Object.defineProperty(window,"sessionStorage",{value:M(),configurable:true})}catch(e2){}}})();`;
  return `<script>${js}</script>`;
}

/**
 * 组装 srcdoc。也是「导出自包含 HTML」：库成了 data: URL、数据写在桥里，离线双击能开。
 * `libs`：库名 → data: URL；没给的库名原样留着（页面会报加载失败）。
 */
export function buildDoc(html: string, data: unknown, libs: ReadonlyMap<string, string>): string {
  const body = html.replace(LIB_RE, (whole, q: string, name: string) => {
    const url = libs.get(name);
    return url ? `${q}${url}${q}` : whole;
  });
  const tag = bridge(data);
  // 放进 <head> 开头（同一行）；没有 <head> 就放在 <html> 后或最前。
  const head = body.match(/<head[^>]*>/i);
  if (head?.index !== undefined) {
    const at = head.index + head[0].length;
    return body.slice(0, at) + tag + body.slice(at);
  }
  const root = body.match(/<html[^>]*>/i);
  if (root?.index !== undefined) {
    const at = root.index + root[0].length;
    return body.slice(0, at) + tag + body.slice(at);
  }
  const doctype = body.match(/^\s*<!doctype[^>]*>/i);
  if (doctype) return doctype[0] + tag + body.slice(doctype[0].length);
  return tag + body;
}

/** 外层只收这几种（`__dock` 标记 + 字段类型都对）；别的一律丢掉。 */
export function fromCard(raw: unknown): FromCard | null {
  if (!raw || typeof raw !== "object") return null;
  const m = raw as Record<string, unknown>;
  if (m.__dock !== 1) return null;
  switch (m.type) {
    case "ready":
      return { type: "ready" };
    case "setData":
      return { type: "setData", data: m.data ?? null };
    case "send":
      return typeof m.text === "string" && m.text.trim() ? { type: "send", text: m.text.slice(0, 4000) } : null;
    case "blocked":
      return { type: "blocked", uri: String(m.uri ?? "").slice(0, 500), directive: String(m.directive ?? "").slice(0, 80) };
    case "snap": {
      if (typeof m.id !== "string") return null;
      const url = typeof m.dataURL === "string" && m.dataURL.startsWith("data:image/png;base64,") && m.dataURL.length <= SNAP_LIMIT ? m.dataURL : null;
      const n = (v: unknown) => (typeof v === "number" && Number.isFinite(v) && v > 0 ? Math.round(v) : 0);
      return {
        type: "snap",
        id: m.id,
        dataURL: url,
        width: n(m.width),
        height: n(m.height),
        error: url ? null : typeof m.error === "string" ? m.error.slice(0, 300) : "截图没回来",
      };
    }
    case "error": {
      const n = (v: unknown) => (typeof v === "number" && Number.isFinite(v) ? v : null);
      // WebKit 抹掉细节的那种（页面一加载就出的错，桥包不到）：说清楚是什么情况。
      const raw = String(m.message ?? "").slice(0, 2000);
      const message = /^Script error\.?$/.test(raw.trim()) ? "页面脚本出错（浏览器内核没给细节；多半是加载时就出错，检查顶层脚本）" : raw;
      return { type: "error", message, line: n(m.line), col: n(m.col) };
    }
    default:
      return null;
  }
}

// ---- 交回 Agent 的话（用户在外层点了才发） ----

export function fixPrompt(title: string, id: string, err: { version: number; message: string; line: number | null }): string {
  const at = err.line ? `（v${err.version}.html 第 ${err.line} 行）` : `（v${err.version}）`;
  return `画布卡片「${title}」（${id}）运行出错${at}：\n${err.message}\n请用 canvas_html 修好。`;
}

export function sendPrompt(title: string, id: string, text: string): string {
  return `来自画布卡片「${title}」（${id}）：${text}`;
}

/** 导出文件名：去掉文件系统不认的字符。 */
export function fileName(title: string): string {
  const base = title.replace(/[\\/:*?"<>|\n\r\t]+/g, " ").trim().slice(0, 60) || "card";
  return `${base}.html`;
}
