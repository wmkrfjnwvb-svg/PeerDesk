"""只使用受控替身，不在测试机创建容器或打开图形会话。"""

import json
import subprocess
import unittest
from unittest.mock import patch

import virtual_desktop_probe as probe

IMAGE = "registry.example/peerdesk/lab@sha256:" + "a" * 64
CID = "b" * 64


class Lifecycle(unittest.TestCase):
    def setUp(self):
        self.steps = []
        self.host = {"security": {"rootless": True, "seccompEnabled": True},
                     "cgroupVersion": "v2"}
        self.spec = {"Id": CID, "Mounts": [], "Config": {"User": "1000:1000"},
                     "HostConfig": {"Privileged": False, "ReadonlyRootfs": True,
                                    "NetworkMode": "none", "Binds": None, "Devices": []}}
        self.responses = {"info": {"host": self.host}, "create": CID,
                          "inspect": [self.spec], "start": "desktop_ready", "rm": CID}
        self.addCleanup(patch.stopall)
        patch("os.readlink", side_effect=lambda path: str(path).split("/")[-1] + ":[1]").start()
        patch.object(probe, "prerequisites", return_value=[]).start()
        patch.object(subprocess, "run", side_effect=self.podman).start()

    def podman(self, argv, **kwargs):
        self.assertEqual(argv[:2], ["/usr/bin/podman", "--remote=false"])
        self.assertIs(kwargs["stdin"], subprocess.DEVNULL)
        self.assertNotIn("DISPLAY", kwargs["env"])
        self.assertNotIn("CONTAINER_HOST", kwargs["env"])
        self.assertGreater(kwargs["timeout"], 0)
        self.steps.append(argv[2:])
        data = self.responses[argv[2]]
        if isinstance(data, Exception):
            raise data
        return subprocess.CompletedProcess(argv, 0, data if isinstance(data, str) else json.dumps(data))

    def test_private_ephemeral_desktop(self):
        self.assertEqual(probe.check(IMAGE), [])
        self.assertEqual([s[0] for s in self.steps], ["info", "create", "inspect", "start", "rm"])
        options = self.steps[1]
        for arg in ("--network=none", "--userns=auto:size=65536", "--cap-drop=ALL",
                    "--read-only", "--timeout=30", "--pull=never", "--image-volume=ignore",
                    "--security-opt=no-new-privileges", "--unsetenv-all", IMAGE):
            self.assertIn(arg, options)
        self.assertFalse(any(x.startswith(("--mount", "--volume", "--device")) for x in options))
        self.assertEqual(self.steps[-1][-1], CID)

    def test_no_unpinned_or_transport_reference(self):
        for image in ("latest", "test:1", "--privileged", "oci:/tmp/bad@" + IMAGE.split("@")[1],
                      "docker://" + IMAGE, IMAGE + "\n"):
            self.assertEqual(probe.check(image), ["image_reference"])
        self.assertFalse(self.steps)

    def test_no_rootful_fallback(self):
        self.host["security"]["rootless"] = False
        self.assertEqual(probe.check(IMAGE), ["runtime_policy"])
        self.assertEqual(len(self.steps), 1)

    def test_refuse_bind_before_start(self):
        self.spec["Mounts"].append({"Type": "bind", "Destination": "/home"})
        self.assertEqual(probe.check(IMAGE), ["container_policy"])
        self.assertEqual([s[0] for s in self.steps][-2:], ["inspect", "rm"])

    def test_timeout_and_cleanup_failure(self):
        self.responses["start"] = subprocess.TimeoutExpired("start", 35)
        self.responses["rm"] = subprocess.CalledProcessError(1, "rm")
        self.assertEqual(probe.check(IMAGE), ["start_timeout", "cleanup_failed"])

    def test_missing_handshake(self):
        self.responses["start"] = ""
        self.assertEqual(probe.check(IMAGE), ["desktop_not_ready"])
        self.assertEqual(self.steps[-1][-1], CID)

    def test_malformed_inspect(self):
        self.responses["inspect"] = "[null]"
        self.assertEqual(probe.check(IMAGE), ["container_policy"])
        self.assertEqual(self.steps[-1][-1], CID)

    def test_no_device_or_credentials(self):
        for key, value in [("Devices", [{"PathOnHost": "/dev/dri"}]), ("Binds", ["/tmp"]),
                           ("NetworkMode", "host"), ("Privileged", True)]:
            with patch.dict(self.spec["HostConfig"], {key: value}):
                self.assertEqual(probe.check(IMAGE), ["container_policy"])
        self.spec["Config"]["Secrets"] = [{"Name": "test"}]
        self.assertEqual(probe.check(IMAGE), ["container_policy"])
        self.assertNotIn("start", [s[0] for s in self.steps])

    def test_unknown_id_never_removes_other_containers(self):
        self.responses["create"] = "--all"
        self.assertEqual(probe.check(IMAGE), ["unknown_container_id"])
        self.assertEqual(self.steps[-1][0], "create")

    def test_no_start_without_prerequisites(self):
        probe.prerequisites.return_value = ["podman_missing"]
        self.assertEqual(probe.check(IMAGE), ["podman_missing"])
        self.assertFalse(self.steps)

    def test_guest_syntax_and_no_host_dns(self):
        compile(probe.GUEST, "<guest>", "exec")
        self.assertEqual(probe.check(IMAGE), [])
        self.assertIn("--dns=none", self.steps[1])


class GuestPolicy(unittest.TestCase):
    """仅执行只读前置检查，替代全部系统读操作，不执行 Xvfb 或终端。"""

    def setUp(self):
        self.mounts = ("1 0 0:1 / /tmp rw,nosuid,nodev,noexec - tmpfs tmpfs rw\n"
                       "2 0 0:2 / /dev/shm rw,nosuid,nodev,noexec - tmpfs tmpfs rw")
        self.files = {
            "/proc/self/status": "NoNewPrivs: 1\nSeccomp: 2\nCapEff: 0\nCapPrm: 0\nCapBnd: 0\nCapAmb: 0\nCapInh: 0",
            "/sys/fs/cgroup/memory.max": "536870912",
            "/sys/fs/cgroup/memory.swap.max": "0",
            "/sys/fs/cgroup/pids.max": "64",
            "/sys/fs/cgroup/cpu.max": "100000 100000",
        }
        self.host_ns = [f"{key}:[1]" for key in probe.NAMESPACES.values()]

    def verify(self, size=64, inodes=4096, preset="python", ttl=900):
        from types import SimpleNamespace
        self.files["/proc/self/mountinfo"] = self.mounts
        argv = ["-c", preset, str(size), str(ttl), *self.host_ns]
        with patch("sys.argv", argv), patch("os.getpid", return_value=1), \
             patch("os.getuid", return_value=1000), patch("os.getgid", return_value=1000), \
             patch("os.readlink", side_effect=lambda path: path.split("/")[-1] + ":[2]"), \
             patch("os.listdir", return_value=["lo"]), patch("pathlib.Path.exists", return_value=False), \
             patch("pathlib.Path.read_text", autospec=True, side_effect=lambda path: self.files[str(path)]), \
             patch("os.statvfs", side_effect=lambda path: SimpleNamespace(
                 f_flag=1, f_files=inodes, f_blocks=64 if path == "/tmp" else 32, f_frsize=1024**2)):
            exec(probe.GUEST_PREFLIGHT, {})

    def test_correct_limits(self):
        self.verify()
        with self.assertRaises(SystemExit):
            self.verify(size=32)

    def test_workspace_rejects_unlimited_or_oversized_inode_pool(self):
        for count in (0, 4097):
            with self.subTest(count=count), self.assertRaises(SystemExit):
                self.verify(inodes=count)

    def test_guest_rechecks_program_and_deadline(self):
        self.verify(preset="nano", ttl=60)
        for preset, ttl in (("python", 901), ("shell", 0), ("probe", 900), ("/bin/sh", 60)):
            with self.subTest(preset=preset, ttl=ttl), self.assertRaises(SystemExit):
                self.verify(preset=preset, ttl=ttl)

    def test_shared_namespace(self):
        self.host_ns[-1] = "cgroup:[2]"
        with self.assertRaises(SystemExit):
            self.verify()

    def test_unexpected_socket_mount(self):
        self.mounts += "\n3 0 0:3 / /dev/host-socket rw - tmpfs tmpfs rw"
        with self.assertRaises(SystemExit):
            self.verify()

    def test_swap_not_limited(self):
        self.files["/sys/fs/cgroup/memory.swap.max"] = "1024"
        with self.assertRaises(SystemExit):
            self.verify()
