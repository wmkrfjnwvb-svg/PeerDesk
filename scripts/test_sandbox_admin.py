"""离线测试真实命令行和 Podman 参数，不执行桌面程序。"""

import contextlib
from datetime import datetime, timezone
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
            {"id": CID, "preset": "python", "workspace_mib": 32, "state": "running", "ttl_seconds": 900}])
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

    def from_catalog(self, catalog, *args, code=0):
        raw = catalog if isinstance(catalog, bytes) else json.dumps(catalog).encode()
        with patch.object(admin.sys, "stdin", io.TextIOWrapper(io.BytesIO(raw))):
            return self.cli(*args, code=code)

    def test_template_drives_the_runtime_and_cannot_be_overridden(self):
        entry = {"image": IMAGE, "preset": "nano", "workspace_mib": 32, "ttl_seconds": 90}
        catalog = {"notes": entry}
        self.assertEqual(self.from_catalog(catalog, "templates")["templates"], catalog)
        self.assertFalse(self.steps)
        for option, value in [("--preset", "shell"), ("--workspace-mib", "128"),
                              ("--ttl-seconds", "900")]:
            self.from_catalog(catalog, "create", "--template", "notes", option, value, code=2)
        self.from_catalog(catalog, "create", "--template", "notes", "--local-preview", code=2)
        self.from_catalog(catalog, "create", "--template", "missing", code=2)
        self.assertFalse(self.steps)
        created = self.from_catalog(catalog, "create", "--template", "notes")
        self.assertEqual(created["ttl_seconds"], 90)
        options = self.steps[1]
        for flag in (IMAGE, "--timeout=90", "--network=none", "--read-only", "--pull=never",
                     "--label=org.peerdesk.preset=nano", "--label=org.peerdesk.workspace=32"):
            self.assertIn(flag, options)
        self.assertEqual(options[options.index(IMAGE) + 5:options.index(IMAGE) + 8], ["nano", "32", "90"])
        self.assertEqual(self.cli("list")["items"][0]["ttl_seconds"], 90)

    def test_reject_catalog_extensions_and_ambiguous_input_before_runtime(self):
        entry = {"image": IMAGE, "preset": "python", "workspace_mib": 64, "ttl_seconds": 60}
        for key, value in [("argv", ["sh"]), ("mounts", ["/home"]), ("network", "host"),
                           ("image", "example.org/lab:latest"), ("preset", "/bin/sh"),
                           ("workspace_mib", 64.0), ("workspace_mib", 256),
                           ("ttl_seconds", True), ("ttl_seconds", 59), ("ttl_seconds", 901)]:
            with self.subTest(key=key, value=value):
                bad = dict(entry, **{key: value})
                self.from_catalog({"ok": entry, "bad": bad}, "create", "--template", "ok", code=2)
        for malformed in [b'{"dup":{},"dup":{}}', b'{"x":NaN}', b'\xff', b'[]', b'{}',
                          b' '*65537, {"../bad": entry}, {"ok": {}}]:
            self.from_catalog(malformed, "templates", code=2)
        self.assertFalse(self.steps)

    def test_direct_ttl_can_only_be_shortened_from_fifteen_minutes(self):
        for seconds in ("0", "-1", "901"):
            self.cli("create", "--image", IMAGE, "--ttl-seconds", seconds, code=2)
        self.assertFalse(self.steps)
        self.cli("create", "--image", IMAGE, "--ttl-seconds", "60")
        self.assertIn("--timeout=60", self.steps[1])

    def expired_fixture(self):
        self.cli("create", "--image", IMAGE, "--ttl-seconds", "60")
        self.spec["Created"] = "2026-12-01T00:00:00.123456789Z"
        self.spec["State"] = {"Status": "exited", "Running": False, "Paused": False}
        self.steps.clear()

    def test_reap_preview_boundary_and_non_forcing_cleanup(self):
        self.expired_fixture()
        with patch.object(admin.time, "time", return_value=datetime(
                2026, 12, 1, 0, 0, 59, tzinfo=timezone.utc).timestamp()) as now:
            self.assertEqual(self.cli("reap", "--apply")["eligible"], [])
            now.return_value += 2
            self.assertEqual(self.cli("reap")["eligible"], [CID])
            self.assertNotIn("rm", [s[0] for s in self.steps])
            self.steps.clear()
            self.assertEqual(self.cli("reap", "--apply")["removed"], [CID])
            self.assertEqual([s[0] for s in self.steps], ["info", "ps", "inspect", "inspect", "rm"])
            self.assertEqual(self.steps[-1], ["rm", "--ignore", CID])

    @patch("time.time", return_value=1800000000)
    def test_skip_running_ambiguous_legacy_and_foreign(self, _now):
        self.expired_fixture()
        for fields in [{"Running": True}, {"Paused": True}, {"Status": "running"},
                       {"Status": "paused"}, {"Status": "unknown"}]:
            with patch.dict(self.spec["State"], fields):
                self.assertEqual(self.cli("reap", "--apply")["eligible"], [])
        for changes in [{"Created": "bad"}, {"Created": "2020-01-01"}, {"Name": "other"},
                        {"Id": "c" * 64}, {"Mounts": [{"Type": "bind"}]}]:
            with patch.dict(self.spec, changes):
                self.assertEqual(self.cli("reap", "--apply")["eligible"], [])
        self.spec["Config"]["Labels"].pop(admin.probe.TTL_LABEL)
        self.assertEqual(self.cli("reap", "--apply")["eligible"], [])
        self.assertEqual(self.cli("list")["items"][0]["id"], CID)
        self.assertNotIn("rm", [s[0] for s in self.steps])

    @patch("time.time", return_value=1800000000)
    def test_reap_rechecks_and_reports_partial_failure(self, _now):
        self.expired_fixture()
        snapshot = json.dumps([self.spec])
        self.spec["State"].update(Running=True, Status="running")
        with patch.object(admin, "inspect", side_effect=[snapshot, json.dumps([self.spec])]):
            report = self.cli("reap", "--apply")
            self.assertEqual(report["skipped"], [CID])
            self.assertFalse(report["removed"])
            self.assertNotIn("rm", [s[0] for s in self.steps])
        self.spec["State"].update(Running=False, Status="exited")
        self.responses["rm"] = subprocess.CalledProcessError(1, "rm")
        report = self.cli("reap", "--apply", code=2)
        self.assertEqual(report["failed"], [CID])
        self.assertFalse(report["removed"])

    def test_only_explicit_creation_enables_framebuffer(self):
        plain = self.cli("create", "--image", IMAGE)
        plain_argv = self.steps[1]
        self.assertNotIn("local_preview", plain)
        self.assertNotIn("--label=org.peerdesk.preview=xwd-v1", plain_argv)
        self.steps.clear()
        created = self.cli("create", "--image", IMAGE, "--local-preview")
        argv = self.steps[1]
        self.assertTrue(created["local_preview"])
        self.assertIn("--label=org.peerdesk.preview=xwd-v1", argv)
        self.assertEqual([s for s in argv if s.startswith("--") and not s.startswith(("--name", "--label"))],
                         [s for s in plain_argv if s.startswith("--") and not s.startswith(("--name", "--label"))])
        compile(argv[argv.index("-c") + 1], "<preview guest>", "exec")
        self.assertTrue(self.cli("list")["items"][0]["local_preview"])

    def preview_setup(self):
        from test_sandbox_preview import frame
        self.cli("create", "--image", IMAGE, "--local-preview")
        self.spec["Config"].update(Image=IMAGE, CreateCommand=[admin.probe.PODMAN, "--remote=false", *self.steps[1]])
        self.spec["State"].update(Running=True, Paused=False, StartedAt=datetime.now(timezone.utc).isoformat())
        self.steps.clear()
        self.responses["exec"] = frame()
        self.display = patch.object(admin.preview, "local_display", return_value=":123").start()
        self.show = patch.object(admin.preview, "show").start()

        def engine(argv, limit, timeout):
            if argv[2] == "exec" and isinstance(self.responses["exec"], bytes):
                self.steps.append(argv[2:])
                return self.responses["exec"]
            return self.engine(argv).stdout.encode()

        patch.object(admin.preview, "bounded", side_effect=engine).start()

    def test_preview_only_one_frame_of_selected_instance(self):
        self.preview_setup()
        self.assertEqual(self.cli("preview", CID)["id"], CID)
        self.assertEqual([s[0] for s in self.steps], ["info", "inspect", "exec", "inspect"])
        argv = self.steps[2]
        self.assertEqual(argv[:8], ["exec", "--user=1000:1000", CID, "/usr/bin/python3", "-I", "-B", "-S", "-c"])
        compile(argv[8], "<capture>", "exec")
        self.show.assert_called_once_with(":123", CID, admin.preview.ppm(self.responses["exec"]))

    def test_preview_refuses_ambiguous_identity_and_weak_policy(self):
        self.preview_setup()
        self.cli("preview", CID[:12], code=2)
        self.assertFalse(self.steps)
        for target, changes in [
                (self.host["security"], {"rootless": False}), (self.host["security"], {"seccompEnabled": False}),
                (self.spec, {"Id": "c" * 64}), (self.spec, {"Mounts": [{}]}),
                (self.spec["State"], {"Running": False}), (self.spec["State"], {"Paused": True}),
                (self.spec["State"], {"Status": "stopped"}), (self.spec["State"], {"StartedAt": ""}),
                (self.spec["Config"], {"CreateCommand": ["podman", "create"]}),
                (self.spec["Config"], {"Image": "test:latest"}),
                (self.spec["Config"]["Labels"], {"org.peerdesk.preview": ""}),
                (self.spec["Config"]["Labels"], {"org.peerdesk.ttl": "65"}),
                (self.spec["HostConfig"], {"NetworkMode": "host"})]:
            with self.subTest(changes=changes), patch.dict(target, changes):
                self.cli("preview", CID, code=2)
        with patch.object(admin.probe, "prerequisites", return_value=["host_namespaces"]):
            self.cli("preview", CID, code=2)
        self.assertNotIn("exec", [s[0] for s in self.steps])
        self.show.assert_not_called()

    def test_preview_rechecks_before_display(self):
        self.preview_setup()
        before = json.dumps([self.spec]).encode()
        self.spec["State"]["StartedAt"] = datetime.fromtimestamp(admin.time.time() - 5, timezone.utc).isoformat()
        with patch.object(admin.preview, "bounded", side_effect=[
                json.dumps(self.responses["info"]).encode(), before, self.responses["exec"],
                json.dumps([self.spec]).encode()]):
            self.cli("preview", CID, code=2)
        for result in (b"short frame", subprocess.TimeoutExpired("exec", 5)):
            self.responses["exec"] = result
            self.cli("preview", CID, code=2)
        self.show.assert_not_called()
        self.assertNotIn("rm", [s[0] for s in self.steps])

    def test_refuse_unavailable_local_display_and_failed_window(self):
        self.preview_setup()
        self.display.side_effect = ValueError
        self.assertEqual(self.cli("preview", CID, code=2)["issues"], ["local_display_required"])
        self.assertNotIn("exec", [s[0] for s in self.steps])
        self.display.side_effect = None
        self.show.side_effect = subprocess.TimeoutExpired("tk", 20)
        self.assertEqual(self.cli("preview", CID, code=2)["issues"], ["preview_window_failed"])

    def test_refuse_expired_or_bad_timestamps(self):
        self.preview_setup()
        for stamp in ("2000-01-01T00:00:00Z", "not-a-date", "2026-12-12T02:00:00", "2099-12-12T02:00:00Z"):
            self.spec["State"]["StartedAt"] = stamp
            self.cli("preview", CID, code=2)
        self.assertNotIn("exec", [s[0] for s in self.steps])
