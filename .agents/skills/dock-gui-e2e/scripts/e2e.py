#!/usr/bin/env python3
"""dock-gui 无头端到端：隔离的 Dock + 假模型 + vite + 无头 Chrome。用法见同目录上一级的 SKILL.md。

    e2e.py smoke                 跑一遍自检（起环境 → 发消息 → 审批 → 截图 → 清理）
    e2e.py run <测试.py>…        跑自己的测试（每个文件一个 `def run(g):`）
    e2e.py up                    起一套环境留着，打印目录；配 `run --env <目录>` 反复用
    e2e.py down <目录>           关掉并删掉那套环境
"""
import argparse
import contextlib
import hashlib
import importlib.util
import json
import os
import re
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
import traceback
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[3]
GUI = REPO / "dock-gui"
PREFIX = "dock-gui-e2e."

BRIDGE = """({ ws, token, storage }) => {
  if (window !== window.top) return;  // 会进所有 iframe，只在主页面塞假桥
  for (const [k, v] of Object.entries(storage))
    if (localStorage.getItem(k) === null) localStorage.setItem(k, typeof v === "string" ? v : JSON.stringify(v));
  let next = 1;
  window.__e2eInvokes = [];
  window.__TAURI_INTERNALS__ = {
    metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main", windowLabel: "main" } },
    transformCallback: (f) => { const id = next++; window[`_${id}`] = f; return id; },
    convertFileSrc: (p) => p,
    invoke: async (cmd) => {
      if (cmd === "dock_connection") return { ws, token };
      if (cmd === "remote_list") return { opened: [], foreground: null, remotes: [] };
      if (cmd.startsWith("plugin:event|")) return 1;
      window.__e2eInvokes.push(cmd);  // 没接的原生命令：回 null，记下来好查
      return null;
    },
  };
  window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
}"""


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def started_at(pid):
    """进程启动时间；用来确认这个 pid 还是当初那个，不是被系统复用的。"""
    return subprocess.run(["ps", "-o", "lstart=", "-p", str(pid)], capture_output=True, text=True).stdout.strip()


class Env:
    """一套隔离环境。目录里：home（DOCK_HOME）、proj（样例项目）、out（截图和日志）、env.json。"""

    def __init__(self, root):
        self.root = Path(root)
        self.home, self.proj, self.out = (self.root / n for n in ("home", "proj", "out"))

    @classmethod
    def up(cls):
        binary = Path(os.environ.get("DOCK_BIN", REPO / "target/debug/dock"))
        if not binary.exists():
            sys.exit(f"找不到 {binary}，先 cargo build -p dock-cli")
        if not (GUI / "node_modules/.bin/vite").exists():
            sys.exit("dock-gui 没装依赖，先 cd dock-gui && npm ci")
        env = cls(tempfile.mkdtemp(prefix=PREFIX, dir="/tmp"))  # mkdtemp 是 0700
        env.procs = []
        try:
            env._start(binary)
        except BaseException:
            env.down()
            raise
        return env

    def _start(self, binary):
        for d in (self.home, self.proj, self.out):
            d.mkdir()
        (self.proj / "hello.txt").write_text("hello\n")
        model, dock, self.web = free_port(), free_port(), free_port()
        self.ws = f"ws://127.0.0.1:{dock}/api/ws"
        (self.home / "config.toml").write_text(
            '[models]\ndefault = "fake"\n\n[model."fake"]\nname = "假模型"\n'
            f'api_base_url = "http://127.0.0.1:{model}/v1"\napi_backend = "chat_completions"\n'
            'api_key = "fake"\ncontext_window = 128000\n'
        )
        scoped = {**os.environ, "DOCK_HOME": str(self.home), "DOCK_AGENTS_HOME": str(self.home / ".agents")}
        added = subprocess.run([binary, "device", "add", "e2e"], env=scoped, capture_output=True, text=True)
        token = re.search(r"^\s*([A-Za-z0-9_-]{24,})\s*$", added.stdout + added.stderr, re.M)
        if not token:
            sys.exit(f"dock device add 没给出令牌（退出码 {added.returncode}）")
        self.token = token[1]
        fd = os.open(self.root / "token", os.O_WRONLY | os.O_CREAT, 0o600)
        with os.fdopen(fd, "w") as f:
            f.write(self.token)
        # 自己的端口和缓存，不碰用户开着的 vite（1420）；关掉热更新，改了代码重载页面就是新的。
        config = self.root / "vite.config.mjs"
        config.write_text(
            f"import base from {json.dumps(str(GUI / 'vite.config.ts'))};\n"
            "const b = typeof base === 'function' ? base({}) : base;\n"
            f"export default {{ ...b, root: {json.dumps(str(GUI))}, cacheDir: {json.dumps(str(self.root / 'vite-cache'))},\n"
            f"  server: {{ ...b.server, port: {self.web}, strictPort: true, host: '127.0.0.1', hmr: false }} }};\n"
        )
        self._spawn("model", [sys.executable, "-I", HERE / "fake_model.py", str(model), str(self.root / "scripts")], self.root, os.environ, model)
        self._spawn("dock", [binary, "serve", "--remote", "--bind", f"127.0.0.1:{dock}"], self.proj, scoped, dock)
        self._spawn("vite", [GUI / "node_modules/.bin/vite", "--config", config], GUI, os.environ, self.web)
        state = {"ws": self.ws, "web": self.web, "procs": self.procs}
        (self.root / "env.json").write_text(json.dumps(state))

    def _spawn(self, name, cmd, cwd, env, port):
        with open(self.out / f"{name}.log", "wb") as log:
            p = subprocess.Popen([str(c) for c in cmd], cwd=cwd, env=env, stdin=subprocess.DEVNULL,
                                 stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
        self.procs.append([p.pid, started_at(p.pid)])
        deadline = time.time() + 30
        while time.time() < deadline:
            if p.poll() is not None:
                break
            with contextlib.suppress(OSError), socket.create_connection(("127.0.0.1", port), 0.5):
                return
            time.sleep(0.1)
        raise RuntimeError(f"{name} 没起来：\n" + (self.out / f"{name}.log").read_text(errors="replace")[-2000:])

    @classmethod
    def attach(cls, root):
        env = cls(root)
        state = json.loads((env.root / "env.json").read_text())
        env.ws, env.web, env.procs = state["ws"], state["web"], state["procs"]
        env.token = (env.root / "token").read_text()
        return env

    def down(self, keep_out=False):
        """只关自己起的进程组（核对过启动时间），再删目录。"""
        mine = [pid for pid, at in self.procs if at and started_at(pid) == at]
        for sig in (signal.SIGTERM, signal.SIGKILL):
            for pid in mine:
                with contextlib.suppress(ProcessLookupError, PermissionError):
                    os.killpg(pid, sig)
            deadline = time.time() + 5
            while time.time() < deadline and any(self._alive(pid) for pid in mine):
                time.sleep(0.1)
        kept = None
        if keep_out and self.out.is_dir():
            kept = Path(tempfile.mkdtemp(prefix=PREFIX + "out.", dir="/tmp"))
            shutil.copytree(self.out, kept, dirs_exist_ok=True)
        shutil.rmtree(self.root, ignore_errors=True)
        return kept

    @staticmethod
    def _alive(pgid):
        with contextlib.suppress(ChildProcessError):
            os.waitpid(pgid, os.WNOHANG)
        try:
            os.killpg(pgid, 0)
            return True
        except (ProcessLookupError, PermissionError):
            return False


class Gui:
    """连着隔离 Dock 的一页 GUI。`page` 是 Playwright 的 Page，界面操作直接用它。"""

    def __init__(self, env, page, errors):
        self.env, self.page, self.errors = env, page, errors

    def store(self, body, arg=None):
        """在页面里跑一段 JS，里面能用 `store`（src/dock/store.ts 那一份）和 `arg`。"""
        return self.page.evaluate(
            "async (arg) => { const { store } = await import('/src/dock/store.ts'); " + body + " }", arg)

    def new_thread(self, chat=False):
        """开一个会话并切过去，回会话 id。默认开在样例项目里；chat=True 是不带项目的聊天。"""
        presets = self.store("return store.getApp().presets.map((p) => p.id)")
        preset = presets[0] if chat else next((p for p in presets if "cod" in p.lower()), presets[0])
        tid = self.store("return await store.startThread(arg.cwd, arg.preset)",
                         {"cwd": None if chat else str(self.env.proj), "preset": preset})
        if not tid:
            raise AssertionError("会话没开起来，看 out/dock.log")
        self.store("store.openThread(arg)", tid)
        return tid

    def send(self, tid, *script, wait=True, say=None):
        """发一条消息；每个参数是一行剧本（见 fake_model.py）。wait 等这一轮跑完。
        say：气泡里显示这句人话，剧本走旁路（截图、录演示用；同一句话只能配一份剧本）。"""
        text = "\n".join(script)
        if say:
            # 一句话一个文件：几个测试共用一套环境并行跑时，不会互相覆盖。
            side = self.env.root / "scripts" / f"{hashlib.sha256(say.strip().encode()).hexdigest()}.txt"
            side.parent.mkdir(exist_ok=True)
            if side.exists() and side.read_text() != text:
                print(f"注意：「{say}」换了剧本；并行的测试要各用各的话")
            part = side.with_suffix(f".{os.getpid()}")
            part.write_text(text)
            part.replace(side)
            text = say
        before = self.turns(tid)
        if not self.store("return await store.send(arg[0], arg[1], [], 'auto')", [tid, text]):
            raise AssertionError("消息没发出去，看 out/dock.log")
        self._until("t.turns.length > arg.n", tid, n=before)
        if wait:
            self.wait_idle(tid)

    def one_d(self, tid):
        """把会话摆上 Spatial 画布，双击进它的 1D 视图。会重载页面。"""
        self.page.evaluate("""(tid) => {
          const prefs = JSON.parse(localStorage.getItem("dock-gui.prefs") || "{}");
          localStorage.setItem("dock-gui.prefs", JSON.stringify({ ...prefs, workspaceMode: "spatial" }));
          localStorage.setItem("dock-gui.spatialWorkspace.members", JSON.stringify({ ["local\\n" + tid]: Date.now() }));
        }""", tid)
        self.page.reload()
        card = self.page.locator(".react-flow__node-session").first
        card.wait_for(timeout=20_000)
        self.page.wait_for_timeout(1500)  # 等卡片画完、镜头停下
        box = card.bounding_box()
        self.page.mouse.dblclick(box["x"] + 30, box["y"] + box["height"] * 0.6)
        self.page.locator(".sw-1d").wait_for()
        self.page.wait_for_timeout(600)

    def reply(self, text):
        """等界面上出现这段回复。整段精确匹配：剧本原文也显示在用户消息里，模糊找会找到它。"""
        self.page.get_by_text(text, exact=True).last.wait_for()

    def turns(self, tid):
        return self.store("return store.getThread(arg).turns.length", tid)

    def wait_idle(self, tid, timeout=30):
        self._until("!core.isRunning(t)", tid, timeout)

    def _until(self, cond, tid, timeout=30, **arg):
        deadline = time.time() + timeout
        while time.time() < deadline:
            if self.store("const core = await import('/@fs' + arg.core); const t = store.getThread(arg.tid); "
                          f"return Boolean({cond})", {**arg, "tid": tid, "core": str(REPO / "dock-core/src/index.ts")}):
                return
            self.page.wait_for_timeout(100)
        self.shot("timeout")
        raise AssertionError(f"{timeout} 秒没等到：{cond}（截图 timeout.png）")

    def shot(self, name):
        path = self.env.out / f"{name}.png"
        self.page.screenshot(path=str(path))
        return path


@contextlib.contextmanager
def open_gui(env, prefs=None, storage=None, size=(1440, 900), headed=False):
    """开一页 GUI。prefs 盖 dock-gui.prefs（如 {"theme": "dark", "approval": "auto"}），storage 是别的 localStorage 键。"""
    try:
        from playwright.sync_api import sync_playwright
    except ImportError:
        sys.exit("缺 playwright：pip install playwright（用系统的 Chrome，不用另外下浏览器）")
    storage = {"dock-gui.prefs": {"notifyTurnDone": False, "notifyNeedsInput": False, **(prefs or {})},
               "dock-gui.mcpAppSrcdoc": "1", **(storage or {})}  # 无头里没有 mcpapp:// 协议
    with sync_playwright() as p:
        browser = p.chromium.launch(channel="chrome", headless=not headed)
        page = browser.new_context(viewport={"width": size[0], "height": size[1]}).new_page()
        page.set_default_timeout(10_000)
        errors = []
        page.on("pageerror", lambda e: errors.append(str(e)))
        arg = json.dumps({"ws": env.ws, "token": env.token, "storage": storage})
        page.add_init_script(f"({BRIDGE})({arg})")
        g = Gui(env, page, errors)
        url = f"http://127.0.0.1:{env.web}/"
        # vite 第一次会现场预构建依赖、整页重载：连上之后再重载一次，后面就稳了。
        for _ in range(2):
            page.goto(url, wait_until="load")
            deadline = time.time() + 40
            while True:
                with contextlib.suppress(Exception):  # 重载途中 evaluate 会抛
                    if g.store("return store.getApp().connection") == "open" and g.store("return store.getApp().presets.length") > 0:
                        break
                if time.time() > deadline:
                    g.shot("connect-failed")
                    raise AssertionError("GUI 没连上 Dock（connect-failed.png、dock.log、vite.log）")
                time.sleep(0.2)
        errors.clear()
        try:
            yield g
        finally:
            browser.close()


def smoke(g):
    """自检：正文、工具、审批都走一遍，断言看界面上的字。"""
    page, tid = g.page, g.new_thread()
    g.send(tid, "SAY 你好，这是自检")
    g.reply("你好，这是自检")
    target = g.env.proj / "made.txt"
    g.send(tid, f'CALL bash {{"command":"echo ok > {target}"}}', "SAY 文件建好了", wait=False)
    allow = page.get_by_role("button", name=re.compile("允许")).first
    allow.wait_for(timeout=15000)
    assert not target.exists(), "还没批准就执行了"
    g.shot("approval")
    allow.click()
    g.wait_idle(tid)
    g.reply("文件建好了")
    assert target.read_text() == "ok\n"
    g.shot("done")


def load(path):
    if path.suffix != ".py" or not path.is_file():
        sys.exit(f"测试文件不存在或不是 .py：{path}")
    spec = importlib.util.spec_from_file_location(Path(path).stem, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def main():
    sys.dont_write_bytecode = True
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)
    for name in ("smoke", "run"):
        s = sub.add_parser(name)
        if name == "run":
            s.add_argument("tests", nargs="+", type=Path)
        s.add_argument("--env", type=Path, help="用 `up` 起好的环境，跑完不关")
        s.add_argument("--headed", action="store_true", help="开出窗口来看")
    sub.add_parser("up")
    sub.add_parser("down").add_argument("dir", type=Path)
    args = ap.parse_args()

    if args.cmd == "up":
        env = Env.up()
        print(f"{env.root}\n用完：{Path(__file__).name} down {env.root}")
        return 0
    if args.cmd == "down":
        if not args.dir.name.startswith(PREFIX) or not (args.dir / "env.json").is_file():
            sys.exit(f"{args.dir} 不是 e2e.py up 建的目录")
        Env.attach(args.dir).down()
        return 0

    tests = [(m.__name__, m.run, getattr(m, "GUI", {})) for m in map(load, args.tests)] if args.cmd == "run" else [("smoke", smoke, {})]
    env = Env.attach(args.env) if args.env else Env.up()
    failed = 0
    try:
        for name, run, options in tests:
            t = time.time()
            g = None
            try:
                with open_gui(env, headed=args.headed, **options) as g:
                    try:
                        run(g)
                        assert not g.errors, f"页面报错：{g.errors}"
                    except BaseException:
                        with contextlib.suppress(Exception):
                            g.shot(f"{name}-failed")
                        raise
                print(f"PASS {name}（{time.time() - t:.1f} 秒）")
            except Exception:
                failed += 1
                print(f"FAIL {name}（{time.time() - t:.1f} 秒）\n{traceback.format_exc()}")
    finally:
        out = env.out if args.env else env.down(keep_out=True)
        print(f"截图和日志：{out}")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
