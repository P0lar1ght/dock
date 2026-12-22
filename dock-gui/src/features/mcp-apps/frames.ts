// 把主窗口的动画帧借给 MCP App 界面。
//
// WebKit 对「和页面不同源、用户又没点过」的 iframe 把 requestAnimationFrame 减半
// （2026-12-23 在真窗口里量的：主窗口 120 帧，画布只有 47 帧，间隔 16 / 25 毫秒来回跳）。
// 画布演一段讲解时，看的人正好不会去点它。没有公开或私有的开关能关掉这条。
//
// 做法：界面要一帧时跟主窗口要一声（ASK），主窗口下一帧把帧时刻发回去（TICK），登记的都在这时跑。
// 借得到就只认借来的，不然同一刻会画两遍；宿主没答（窗口藏着、界面滚出视口）过一会儿照系统的节奏。
// 用户点过这个界面后系统不再减半：改回系统自己的帧，拖东西少一帧延迟。

const ASK = "dock:frame?";
const TICK = "dock:frame";

/** 塞进界面文档最前面：在界面自己的脚本之前换掉 requestAnimationFrame。 */
export const FRAME_SHIM = `<script>(() => {
  const raf = window.requestAnimationFrame.bind(window);
  const waiting = new Map();
  let seq = 0, armed = false, asked = false, lentAt = -Infinity, last = 0;
  const free = () => !!navigator.userActivation?.hasBeenActive;
  const run = (now) => {
    last = Math.max(last, now);
    for (const [id, cb] of [...waiting]) {
      if (!waiting.delete(id)) continue;
      try { cb(last); } catch (err) { setTimeout(() => { throw err; }); }
    }
  };
  const arm = () => {
    if (armed || !waiting.size) return;
    armed = true;
    raf((t) => {
      armed = false;
      if (free() || performance.now() - lentAt > 100) run(t);
      arm();
    });
  };
  window.requestAnimationFrame = (cb) => {
    waiting.set(++seq, cb);
    arm();
    if (!asked && !free()) { asked = true; window.parent.postMessage("${ASK}", "*"); }
    return seq;
  };
  window.cancelAnimationFrame = (id) => void waiting.delete(id);
  window.addEventListener("message", (e) => {
    if (e.source !== window.parent || !e.data || typeof e.data["${TICK}"] !== "number") return;
    e.stopImmediatePropagation();
    asked = false;
    if (free()) return;
    lentAt = performance.now();
    run(Math.min(lentAt, e.data["${TICK}"] - performance.timeOrigin));
  }, true);
})();</script>`;

/** 界面要帧就给：看得见时才给，欠着的等它露出来再给。返回收尾。 */
export function lendFrames(frame: HTMLIFrameElement): () => void {
  let seen = true;
  let owed = false;
  let raf = 0;
  const pay = () => {
    if (!owed || !seen || raf) return;
    raf = requestAnimationFrame((t) => {
      raf = 0;
      owed = false;
      frame.contentWindow?.postMessage({ [TICK]: performance.timeOrigin + t }, "*");
    });
  };
  const onAsk = (e: MessageEvent) => {
    if (e.data !== ASK || !e.source || e.source !== frame.contentWindow) return;
    // 别让 AppBridge 每帧都去解析一条不是给它的消息。
    e.stopImmediatePropagation();
    owed = true;
    pay();
  };
  const eye = new IntersectionObserver((entries) => {
    seen = entries[entries.length - 1].isIntersecting;
    pay();
  });
  window.addEventListener("message", onAsk, true);
  eye.observe(frame);
  return () => {
    window.removeEventListener("message", onAsk, true);
    eye.disconnect();
    cancelAnimationFrame(raf);
  };
}
