"""假模型：OpenAI chat_completions（流式）。剧本写在用户消息里，一行一条：

    THINK 先看看目录            先流一段思考
    SAY 我来跑一下              流一段正文（`\\n` = 换行）
    CALL bash {"command":"ls"}  调一次工具；拿到结果后从下一行接着走
    WAIT 3                      停 3 秒再继续（让这一轮一直在跑）
    PACE 40                     之后每小段之间停 40 毫秒（默认 10）：看流式动画、录演示用
    ERROR 500 炸了              这次请求回 HTTP 错误

剧本也可以走旁路：消息原文在 `scripts/` 里登记过的，照登记的走（`g.send(…, say=)`）。
没有剧本的消息回一句「好的。」。子代理同理：CALL task 的 prompt 里也能写剧本。
走到第几步看「这条消息之后有几条工具结果」，所以重试、重连都不会乱。
"""
import hashlib
import json
import re
import sys
import time
from contextlib import suppress
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

LINE = re.compile(r"^\s*(THINK|SAY|CALL|WAIT|PACE|ERROR)\s+(.*?)\s*$", re.M)


def text_of(message):
    content = message.get("content")
    if isinstance(content, list):
        content = "\n".join(p.get("text", "") for p in content if isinstance(p, dict))
    # Dock 会以 user 身份塞提醒，不算用户说的话。
    return re.sub(r"<system-reminder>.*?</system-reminder>", "", content or "", flags=re.S)


def script_of(text):
    """这条消息的剧本：先看有没有登记在旁路里，没有就是它自己。"""
    with suppress(OSError, ValueError, IndexError):
        return (Path(sys.argv[2]) / f"{hashlib.sha256(text.strip().encode()).hexdigest()}.txt").read_text()
    return text


def plan(messages):
    """这次请求该做的几行：[(动作, 参数)…]，最多以一个 CALL 结尾。"""
    at, lines, before = -1, [], None
    for i, m in enumerate(messages):
        if m.get("role") == "user" and text_of(m).strip():
            found = LINE.findall(script_of(text_of(m)))
            # 紧跟在工具结果后面、又没有剧本的，是 Dock 在步骤之间插的提醒：不能顶掉正在走的那一条。
            if found or before != "tool":
                at, lines = i, found
        if m.get("role") != "user":
            before = m.get("role")
    done = sum(1 for m in messages[at + 1:] if m.get("role") == "tool")
    step, out = 0, []
    for kind, arg in lines:
        if kind == "PACE" and step < done:
            out = [(kind, arg)]
        if step == done:
            out.append((kind, arg))
        if kind == "CALL":
            if step == done:
                break
            step += 1
    return out if any(kind != "PACE" for kind, _ in out) else [("SAY", "好的。")]


def is_side_request(messages, offered):
    """起标题、压缩这类旁路请求：不带工具，用户的话被包在别的提示词里。不带工具的预设不算——它最后一条就是剧本原文。"""
    last = next((text_of(m) for m in reversed(messages) if m.get("role") == "user" and text_of(m).strip()), "")
    return not offered and not LINE.match(script_of(last).lstrip())


def call_of(arg, offered):
    """`工具名 {json}` → (名字, 参数)。Dock 没直接给的工具经 use_tool 调。"""
    name, _, raw = arg.partition(" ")
    args = json.loads(raw or "{}")
    if name in offered or "use_tool" not in offered:
        return name, args
    return "use_tool", {"tool_name": name, "tool_input": args}


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, status, body):
        data = json.dumps(body, ensure_ascii=False).encode()
        self.send_response(status)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        self.reply(200, {"data": []})

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers.get("content-length") or 0)) or b"{}")
        offered = {t.get("function", {}).get("name") for t in body.get("tools") or []}
        messages = body.get("messages", [])
        todo = [("SAY", "假模型会话")] if is_side_request(messages, offered) else plan(messages)
        print(json.dumps({"tools": len(offered), "messages": len(body.get("messages", [])), "todo": todo},
                         ensure_ascii=False), flush=True)
        error = next((i for i, (kind, _) in enumerate(todo) if kind == "ERROR"), None)
        for kind, arg in todo[:error + 1] if error is not None else []:
            if kind == "WAIT":
                time.sleep(float(arg))
            elif kind == "ERROR":
                status, _, message = arg.partition(" ")
                return self.reply(int(status), {"error": {"message": message or "假模型报错"}})
        if not body.get("stream"):
            said = "".join(a.replace("\\n", "\n") for k, a in todo if k == "SAY")
            return self.reply(200, {"id": "fake", "object": "chat.completion", "model": "fake", "choices": [
                {"index": 0, "message": {"role": "assistant", "content": said}, "finish_reason": "stop"}]})
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.end_headers()
        finish, pace = "stop", 0.01
        for kind, arg in todo:
            if kind == "WAIT":
                time.sleep(float(arg))
            elif kind == "PACE":
                pace = float(arg) / 1000
            elif kind in ("SAY", "THINK"):
                key = "content" if kind == "SAY" else "reasoning_content"
                text = arg.replace("\\n", "\n")
                for i in range(0, len(text), 4):
                    self.chunk({key: text[i:i + 4]})
                    time.sleep(pace)
            elif kind == "CALL":
                name, args = call_of(arg, offered)
                n = sum(1 for m in body["messages"] if m.get("role") == "tool")
                raw = json.dumps(args, ensure_ascii=False)
                self.chunk({"tool_calls": [{"index": 0, "id": f"call_{len(body['messages'])}_{n}", "type": "function",
                                            "function": {"name": name, "arguments": ""}}]})
                # 参数也一小段一小段吐：界面有边写边画的（MCP App、Spatial 的 1D）。
                for i in range(0, len(raw), 16):
                    self.chunk({"tool_calls": [{"index": 0, "function": {"arguments": raw[i:i + 16]}}]})
                    time.sleep(pace)
                finish = "tool_calls"
        self.chunk({}, finish)
        self.wfile.write(b"data: [DONE]\n\n")

    def chunk(self, delta, finish=None):
        event = {"id": "fake", "object": "chat.completion.chunk", "model": "fake",
                 "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]}
        self.wfile.write(b"data: " + json.dumps(event, ensure_ascii=False).encode() + b"\n\n")
        self.wfile.flush()


if __name__ == "__main__":
    ThreadingHTTPServer(("127.0.0.1", int(sys.argv[1])), Handler).serve_forever()
