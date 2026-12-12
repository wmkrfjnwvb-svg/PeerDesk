"""运行 python3 -B -m unittest discover -s scripts -p test_virtual_desktop.py。"""

import io
import json
import unittest
from unittest.mock import patch

import virtual_desktop as vd


def fixture():
    # 只覆盖被检查的 OCI 字段，不能拿它启动容器。
    return {
        "root": {"readonly": True, "path": "rootfs"},
        "process": {
            "user": {"uid": 1000, "gid": 1000},
            "noNewPrivileges": True,
            "capabilities": {},
        },
        "linux": {
            "namespaces": [{"type": name} for name in
                           "user pid mount network ipc uts cgroup".split()],
            "uidMappings": [{"containerID": 0, "hostID": 100000, "size": 65536}],
            "gidMappings": [{"containerID": 0, "hostID": 100000, "size": 65536}],
            "resources": {
                "memory": {"limit": 536870912},
                "cpu": {"quota": 50000, "period": 100000},
                "pids": {"limit": 128},
                "devices": [{"allow": False, "access": "rwm"}],
            },
            "rootfsPropagation": "private",
            "seccomp": {"defaultAction": "SCMP_ACT_ERRNO"},
        },
    }


class Preflight(unittest.TestCase):
    def check(self, source, host=()):
        out = io.StringIO()
        with patch.object(vd, "host_issues", return_value=list(host)):
            self.assertNotEqual(vd.run(None if source is None else io.BytesIO(source), out), 0)
        result = json.loads(out.getvalue())
        self.assertIs(result["launch_allowed"], False)
        return result["issues"]

    def test_no_launcher_even_when_no_findings(self):
        self.assertEqual(self.check(json.dumps(fixture()).encode()), [])
        self.assertEqual(self.check(None), [])

    def test_invalid_and_ambiguous_input(self):
        for raw in [b'', b'{"root":{}, "root":{}}', b'[]', b'{"linux":null}',
                    b'{"a":NaN}', b'\xff', b' ' * 1048576 + b'{}']:
            with self.subTest(raw=raw[:20]):
                self.assertIn("invalid_config", self.check(raw))

    def test_boundary(self):
        for path, value, reason in [
            ("root.path", "../secret", "root"),
            ("root.readonly", 1, "root"),
            ("process.user.uid", 0, "identity"),
            ("process.noNewPrivileges", False, "privileges"),
            ("process.capabilities", {"ambient": ["CAP_SYS_ADMIN"]}, "privileges"),
            ("linux.namespaces", [], "namespaces"),
            ("linux.uidMappings", [], "id_mapping"),
            ("linux.gidMappings", [{"containerID": 0, "hostID": 0, "size": 65536}], "id_mapping"),
            ("linux.resources.unified", {"memory.max": "max"}, "unified"),
            ("linux.rootfsPropagation", "shared", "mounts"),
            ("linux.devices", [{"path": "/dev/dri/renderD128"}], "devices"),
            ("linux.resources.devices", [{"allow": True}], "devices"),
            ("linux.resources.memory.limit", -1, "memory"),
            ("linux.resources.cpu.period", True, "cpu"),
            ("linux.resources.pids.limit", 0, "pids"),
            ("linux.seccomp.defaultAction", "SCMP_ACT_ALLOW", "seccomp"),
            ("hooks", {"prestart": [{}]}, "hooks"),
            ("mounts", [{"type": "bind", "source": "/secret"}], "mounts"),
        ]:
            with self.subTest(path=path):
                cfg = obj = fixture()
                *keys, field = path.split(".")
                for key in keys:
                    obj = obj[key]
                obj[field] = value
                self.assertIn(reason, self.check(json.dumps(cfg).encode()))

    def test_joined_namespace_and_host_failures(self):
        cfg = fixture()
        cfg["linux"]["namespaces"][0]["path"] = "/proc/1/ns/user"
        self.assertCountEqual(self.check(json.dumps(cfg).encode(), ["host_seccomp"]),
                              ["namespaces", "host_seccomp"])

    def test_missing_kernel_files(self):
        with patch.object(vd.sys, "platform", "linux"), \
             patch.object(vd.Path, "read_text", side_effect=PermissionError), \
             patch.object(vd.Path, "is_symlink", return_value=False):
            self.assertCountEqual(vd.host_issues(), [
                "host_namespaces", "host_userns", "host_seccomp", "host_cgroup"])
