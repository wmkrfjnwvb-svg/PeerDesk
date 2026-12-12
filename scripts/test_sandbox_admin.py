"""离线测试真实命令行和 Podman 参数，不执行桌面程序。"""

import contextlib
import io
import json
import subprocess
import unittest
from unittest.mock import patch

import sandbox_admin as admin
from test_virtual_desktop_probe import CID, IMAGE


class Admin(unittest.TestCase):
    def setUp(self):
        self.steps = []
        self.spec = {"Id": CID, "Mounts": [], "Config": {"User": "1000:1000"},
                     "HostConfig": {"Privileged": False, "ReadonlyRootfs": True,
                                    "NetworkMode": "none", "Binds": [], "Devices": []},
                     "State": {"Status": "running"}}
        self.host = {"security": {"rootless": True, "seccompEnabled": True}, "cgroupVersion": "v2"}
        self.responses = {"info": {"host": self.host}, "create": CID, "inspect": [self.spec],
                          "start": CID, "exec": "ready", "ps": CID, "rm": CID}
        self.addCleanup(patch.stopall)
        patch("os.readlink", side_effect=lambda path: str(path).split("/")[-1] + ":[1]").start()
        patch.object(admin.probe, "prerequisites", return_value=[]).start()
        patch.object(subprocess, "run", side_effect=self.engine).start()

    def engine(self, argv, **kwargs):
        self.assertEqual(argv[:2], ["/usr/bin/podman", "--remote=false"])
        self.steps.append(argv[2:])
        op = argv[2]
        if op == "create":
            labels = {}
            for arg in argv:
                if arg.startswith("--label="):
                    name, value = arg[8:].split("=", 1)
                    labels[name] = value
                if arg.startswith("--name="):
                    self.spec["Name"] = arg[7:]
            self.spec["Config"]["Labels"] = labels
        result = self.responses[op]
        if isinstance(result, Exception):
            raise result
        return subprocess.CompletedProcess(argv, 0, result if isinstance(result, str) else json.dumps(result))

    def cli(self, *args, code=0):
        stream = io.StringIO()
        with contextlib.redirect_stdout(stream):
            self.assertEqual(admin.main(args), code, stream.getvalue())
        result = json.loads(stream.getvalue())
        self.assertFalse(result["remote_allowed"])
        return result

    def test_lifecycle(self):
        created = self.cli("create", "--image", IMAGE, "--preset", "python", "--workspace-mib", "32")
        self.assertEqual(created["id"], CID)
        options = self.steps[1]
        self.assertIn("--timeout=900", options)
        self.assertIn("--rm", options)
        self.assertTrue(any(s.startswith("--tmpfs=/tmp:") and "nr_inodes=4096," in s for s in options))
        self.assertIn("--network=none", options)
        self.assertIn("--pull=never", options)
        self.assertTrue(any(s.startswith("--tmpfs=/tmp:") and "size=32m," in s for s in options))
        self.assertEqual([s[0] for s in self.steps], ["info", "create", "inspect", "start", "exec"])
        self.assertEqual(self.cli("list")["items"], [
            {"id": CID, "preset": "python", "workspace_mib": 32, "state": "running"}])
        self.cli("delete", CID)
        self.assertEqual(self.steps[-1], ["rm", "--force", "--ignore", CID])

    def test_foreign_container(self):
        self.assertEqual(self.cli("list")["items"], [])
        self.cli("delete", CID, code=2)
        self.assertNotIn("rm", [s[0] for s in self.steps])

    def test_invalid_refs(self):
        self.cli("create", "--image", "untrusted:latest", code=2)
        self.cli("delete", CID[:12], code=2)
        self.assertFalse(self.steps)

    def test_bad_mount_cleanup(self):
        self.spec["Mounts"].append({"Type": "bind"})
        self.cli("create", "--image", IMAGE, code=2)
        self.assertNotIn("start", [s[0] for s in self.steps])
        self.assertEqual(self.steps[-1][-1], CID)
        self.assertEqual(self.steps[-1][0], "rm")

    def test_never_publish_partial_desktop(self):
        for result in ["", subprocess.TimeoutExpired("exec", 25)]:
            self.responses["exec"] = result
            self.cli("create", "--image", IMAGE, code=2)
            self.assertEqual(self.steps[-1][0], "rm")

    def test_reject_rootful(self):
        self.host["security"]["rootless"] = False
        self.cli("create", "--image", IMAGE, code=2)
        self.assertEqual(len(self.steps), 1)

    def test_confused_identity(self):
        self.cli("create", "--image", IMAGE)
        self.spec["Id"] = "c" * 64
        self.cli("delete", CID, code=2)
        self.assertNotIn("rm", [s[0] for s in self.steps])
