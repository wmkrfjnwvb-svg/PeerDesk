#!/usr/bin/env python3
"""直接测试编译后的客户端。用法：python3 scripts/mcp_process.py target/debug/peerdesk"""

import json
import os
import subprocess
import sys
import tempfile
import threading
import unittest
from contextlib import contextmanager
from pathlib import Path

ADDR = "127.0.0.1:1"
PIN = "ab" * 32
PASSWORD = "offline-mcp-test-only"
TARGET = [ADDR, "--pin", PIN]
SCREEN = ["--allow-screenshot", *TARGET]
VERSION = "2025-11-25"


class McpProcess(unittest.TestCase):
    @contextmanager
    def client(self, args, *, password=True, rejected=False):
        with tempfile.TemporaryDirectory(prefix="peerdesk-mcp-") as root:
            # 若任务开始执行，让身份保存必定失败。三条执行路径都先取得身份再绑定网络。
            (Path(root) / "identity.key").mkdir()
            env = {k: os.environ[k] for k in ("PATH", "SYSTEMROOT", "LD_LIBRARY_PATH")
                   if k in os.environ}
            env.update(PEERDESK_DATA_DIR=root, HOME=root, APPDATA=root,
                       USERPROFILE=root, XDG_CONFIG_HOME=root, TOKIO_WORKER_THREADS="1")
            if password:
                env["PEERDESK_PASSWORD"] = PASSWORD
            with subprocess.Popen(
                [BINARY, "mcp", *args], cwd=root, env=env, stdin=subprocess.PIPE,
                stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            ) as child:
                # readline 也必须有期限。超时先结束子进程，让阻塞的管道读写真正返回。
                timer = threading.Timer(10, child.kill)
                timer.start()
                try:
                    yield child
                    if not rejected:
                        child.stdin.close()
                    self.assertEqual(child.wait(timeout=10), 2 if rejected else 0)
                    self.assertEqual(child.stdout.read(), b"", "标准输出多出非预期内容")
                    stderr = child.stderr.read().decode("utf-8")
                    self.check_redaction(stderr)
                    if rejected:
                        self.assertIn("MCP", stderr)
                    self.assertFalse((Path(root) / "identity.crt").exists())
                finally:
                    timer.cancel()
                    if child.poll() is None:
                        child.kill()
                    child.wait()

    def check_redaction(self, text):
        for value in (ADDR, PIN, PASSWORD, "private-marker"):
            self.assertNotIn(value, text)

    def send(self, child, method, **fields):
        line = json.dumps({"jsonrpc": "2.0", "method": method, **fields}, ensure_ascii=False)
        child.stdin.write(line.encode("utf-8") + b"\n")
        child.stdin.flush()

    def receive(self, child, request_id, error=None):
        line = child.stdout.readline(65537)
        self.assertTrue(line.endswith(b"\n"), "没有收到完整的 JSON-RPC 响应行")
        reply = json.loads(line.decode("utf-8"))
        self.check_redaction(json.dumps(reply))
        key = "result" if error is None else "error"
        self.assertEqual(set(reply), {"jsonrpc", "id", key})
        self.assertEqual(reply["jsonrpc"], "2.0")
        self.assertEqual(reply["id"], request_id)
        if error is not None:
            self.assertEqual(reply["error"]["code"], error)
        return reply[key]

    def discover(self, child, name):
        self.send(child, "initialize", id="握手", params={
            "protocolVersion": VERSION, "capabilities": {},
            "clientInfo": {"name": "process-test", "version": "1"},
        })
        init = self.receive(child, "握手")
        self.assertEqual(init["protocolVersion"], VERSION)
        self.assertEqual(init["serverInfo"]["name"], "peerdesk")
        self.assertIn("tools", init["capabilities"])
        self.send(child, "tools/list", id=1)
        self.receive(child, 1, -32002)
        self.send(child, "notifications/initialized")
        self.send(child, "tools/list", id=2, params={})
        tools = self.receive(child, 2)["tools"]
        self.assertEqual([tool["name"] for tool in tools], [name])
        self.assertIs(tools[0]["annotations"]["readOnlyHint"], name == "screenshot")
        schema = tools[0]["inputSchema"]
        self.assertIs(schema["additionalProperties"], False)
        self.assertEqual(set(schema["properties"]), {"region"} if name == "screenshot" else set())

    def test_startup_refused_before_stdin(self):
        for args, password in [(TARGET, True), (SCREEN, False),
                               (["--allow-screenshot", ADDR], True),
                               ([*SCREEN, "--allow-upload"], True)]:
            with self.subTest(args=args), self.client(args, password=password, rejected=True):
                pass

    def test_screen_errors_and_single_use(self):
        with self.client(SCREEN) as child:
            child.stdin.write(b"{bad\n")
            child.stdin.flush()
            self.receive(child, None, -32700)
            self.discover(child, "screenshot")
            self.send(child, "tools/call", id=3, params={"name": "scroll_once"})
            self.receive(child, 3, -32602)
            # 参数错误仍可更正。真正受理后即使本地身份保存失败，授权也已消耗。
            for request_id, args, error in [
                (4, {"target": "private-marker"}, "invalid_region"),
                (5, {}, "session_failed"),
                (6, {}, "authorization_used"),
            ]:
                self.send(child, "tools/call", id=request_id,
                          params={"name": "screenshot", "arguments": args})
                result = self.receive(child, request_id)
                self.assertIs(result["isError"], True)
                self.assertEqual(result["structuredContent"]["error"], error)
                self.assertEqual([item["type"] for item in result["content"]], ["text"])
            self.send(child, "notifications/cancelled", params={"requestId": 5})
            self.send(child, "ping", id=7)
            self.assertEqual(self.receive(child, 7), {})

    def test_other_grants_only_advertise_the_bound_tool(self):
        grants = {"scroll_once": ["--allow-scroll", "down", "--connect", *TARGET,
                                  "--screen", "1280x720", "--region", "1,2,32,8"]}
        if sys.platform == "linux":
            for direction in ("upload", "download"):
                grants[direction + "_file"] = [
                    "--allow-" + direction, *TARGET, "--source", "/private-marker-src",
                    "--destination", "/private-marker-dst", "--max-bytes", "1",
                ]
        for name, args in grants.items():
            with self.subTest(tool=name), self.client(args) as child:
                self.discover(child, name)
                self.send(child, "tools/call", id=3, params={"name": "screenshot"})
                self.receive(child, 3, -32602)


if __name__ == "__main__":
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    BINARY = Path(sys.argv.pop(1)).resolve(strict=True)
    unittest.main(verbosity=2)
