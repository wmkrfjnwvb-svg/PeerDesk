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
