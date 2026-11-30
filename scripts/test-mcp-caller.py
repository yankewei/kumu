#!/usr/bin/env python3
"""Check which pane a `tools/call` is attributed to when the server inherited a
`KUMU_PANE` from another project's pane.

Run after `cargo build`: python3 scripts/test-mcp-caller.py

OpenCode's shared background service keeps the environment of the pane that
first started it, so the `kumu mcp` it spawns for a second project still sees
the first pane's `KUMU_PANE`. These tests drive the real server over stdio with
that variable set, against a control socket that answers `Request::Panes`, and
read back where the artifact landed and which pane it names.
"""
import json
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import threading
import time
import unittest

BINARY = Path(__file__).resolve().parents[1] / "target/debug/kumu"
INHERITED_PANE = 7


def pane(pane_id, project, session):
    return {
        "id": pane_id,
        "project": 1,
        "projectName": project.name,
        "title": "opencode",
        "command": "opencode",
        "cwd": str(project),
        "agent": "opencode",
        "focused": False,
        "selected": True,
        "projectPath": str(project),
        "agentSessionId": session,
        "tabName": "t",
        "cols": 80,
        "rows": 24,
        "exited": False,
    }


class McpCallerTest(unittest.TestCase):
    def setUp(self):
        self.assertTrue(BINARY.exists(), "run cargo build before this script")
        self._tmp = tempfile.TemporaryDirectory(prefix="kumu-mcp-caller-")
        root = Path(self._tmp.name)
        self.project_a = root / "project-a"
        self.project_b = root / "project-b"
        for project in (self.project_a, self.project_b):
            (project / ".git").mkdir(parents=True)
        self.socket_path = root / "control.sock"
        self.panes = []
        self._stop = threading.Event()
        self._server = threading.Thread(target=self._serve, daemon=True)
        self._server.start()
        for _ in range(200):
            if self.socket_path.exists():
                break
            time.sleep(0.01)

    def tearDown(self):
        self._stop.set()
        self._server.join(timeout=2)
        self._tmp.cleanup()

    def _serve(self):
        server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        server.bind(str(self.socket_path))
        server.listen(8)
        server.settimeout(0.1)
        while not self._stop.is_set():
            try:
                conn, _ = server.accept()
            except socket.timeout:
                continue
            with conn:
                conn.settimeout(2)
                try:
                    data = b""
                    while b"\n" not in data:
                        chunk = conn.recv(65536)
                        if not chunk:
                            break
                        data += chunk
                    reply = {"pid": os.getpid(), "ok": True,
                             "result": {"panes": self.panes}}
                    conn.sendall((json.dumps(reply) + "\n").encode())
                except OSError:
                    pass
        server.close()

    def call_tool(self, name, arguments, session=None):
        params = {"name": name, "arguments": arguments}
        if session is not None:
            params["_meta"] = {"ai.opencode/sessionID": session}
        request = {"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                   "params": params}
        env = dict(os.environ, KUMU_TERMINAL="1",
                   KUMU_PANE=str(INHERITED_PANE),
                   KUMU_CONTROL_SOCKET=str(self.socket_path))
        env.pop("KUMU_APP_PID", None)
        done = subprocess.run([BINARY, "mcp"], input=json.dumps(request) + "\n",
                              text=True, capture_output=True,
                              cwd=self.project_b, env=env, timeout=30)
        self.assertEqual(done.returncode, 0, done.stderr)
        return json.loads(done.stdout.splitlines()[0])["result"]["structuredContent"]

    def assert_under_project_b(self, path):
        self.assertTrue(
            Path(path).resolve().is_relative_to(self.project_b.resolve()),
            f"{path} is not under {self.project_b}",
        )

    def test_an_inherited_pane_does_not_choose_another_project(self):
        self.panes = [pane(INHERITED_PANE, self.project_a, "ses_pane_a")]

        published = self.call_tool("artifact_publish",
                                   {"content": "# pane B\n", "title": "B"})
        listed = self.call_tool("artifact_list", {})

        self.assert_under_project_b(published["dir"])
        self.assertEqual(Path(listed["projectRoot"]).resolve(),
                         self.project_b.resolve())

    def test_a_request_session_names_its_own_pane(self):
        self.panes = [pane(INHERITED_PANE, self.project_a, "ses_pane_a"),
                      pane(8, self.project_b, "ses_pane_b")]

        published = self.call_tool("artifact_publish",
                                   {"content": "# pane B\n", "title": "B"},
                                   session="ses_pane_b")

        self.assert_under_project_b(published["dir"])
        self.assertEqual(published["session"]["pane"], 8)


if __name__ == "__main__":
    unittest.main()
