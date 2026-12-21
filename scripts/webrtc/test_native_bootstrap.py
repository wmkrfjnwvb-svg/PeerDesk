"""Offline checks for the pinned desktop SDK builder. No network or compiler."""
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import build
import test_resume


class NativeBootstrap(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.depot = Path(work.name) / "pinned tools"
        self.depot.mkdir()

    def install(self, name):
        relative = Path("bootstrap-version_bin/python3/bin")
        (self.depot / "python3_bin_reldir.txt").write_bytes(str(relative).encode() + b"\r\n")
        binary = self.depot / relative / name
        binary.parent.mkdir(parents=True, exist_ok=True)
        binary.touch()
        return binary

    def test_unix_cold_warm_and_incomplete_install(self):
        for platform in ("darwin", "linux"):
            with patch.object(sys, "platform", platform), patch.object(build, "invoke") as run:
                run.side_effect = lambda *_: self.install("python3")
                build.bootstrap(self.depot)
                build.bootstrap(self.depot)
                run.assert_called_once_with(self.depot, "bash", "ensure_bootstrap")
                build.depot_python(self.depot).unlink()
                run.side_effect = None
                with self.assertRaisesRegex(SystemExit, "bootstrap incomplete"):
                    build.bootstrap(self.depot)

    def test_windows_bootstrap_and_native_argv(self):
        vpython = self.depot / ".cipd_bin/vpython3.exe"

        def setup(cwd, *args):
            self.assertEqual(cwd, self.depot)
            if args[-1] == "cipd_bin_setup.bat":
                vpython.parent.mkdir()
                vpython.touch()
            elif args[-1] == r"bootstrap\win_tools.bat":
                self.install("python3.exe")

        with patch.object(sys, "platform", "win32"), patch.dict(
                os.environ, DEPOT_TOOLS_DIR=str(self.depot)):
            with patch.object(build, "invoke", side_effect=setup) as run:
                build.bootstrap(self.depot)
                build.bootstrap(self.depot)
                self.assertEqual(run.call_count, 2)
            with patch.object(build.shutil, "which", side_effect=lambda name: name), \
                    patch.object(build.subprocess, "run") as run:
                for tool, arg in [("gclient", "sync"), ("gn", '--args=target_cpu="x64" is_debug=false'),
                                  ("autoninja", "peerdesk:peerdesk_rtc")]:
                    build.invoke(self.depot, tool, arg)
                    interpreter = vpython if tool == "gclient" else build.depot_python(self.depot)
                    run.assert_called_with([str(interpreter), str(self.depot / (tool + ".py")), arg],
                                           cwd=self.depot, check=True)
                build.invoke(self.depot, "git", "rev-parse", "HEAD^{tree}")
                run.assert_called_with(["git.exe", "rev-parse", "HEAD^{tree}"],
                                       cwd=self.depot, check=True)

    def test_windows_incomplete_cipd_cannot_start_gclient(self):
        with patch.object(sys, "platform", "win32"), patch.object(build, "invoke") as run:
            with self.assertRaisesRegex(SystemExit, "CIPD bootstrap incomplete"):
                build.bootstrap(self.depot)
            run.assert_called_once_with(self.depot, "cmd.exe", "/d", "/c", "cipd_bin_setup.bat")

    def test_gn_uses_the_cpp_configuration_for_both_sdk_flavors(self):
        for target, (platform, cpu, _) in build.TARGETS.items():
            for simulated in (False, True):
                with patch.object(sys, "platform", platform), patch.object(build, "SIM", simulated), \
                        patch.object(build, "overlay"), \
                        patch.object(build, "invoke", side_effect=RuntimeError("stop at GN")) as run:
                    with self.assertRaisesRegex(RuntimeError, "stop at GN"):
                        build.build(self.depot, self.depot, target, None)
                    args = run.call_args.args
                    self.assertEqual(args[1:3], ("gn", "gen"))
                    flags = args[-1].removeprefix("--args=").split()
                    self.assertIn(f'target_cpu="{cpu}"', flags)
                    self.assertIn("enable_rust=false", flags)
                    self.assertIn("rtc_rust=false", flags)
                    self.assertEqual("peerdesk_simulation=true" in flags, simulated)

    def test_checkout_rejects_a_wrong_pin_before_bootstrap(self):
        with patch.object(build, "invoke", return_value="foreign"), \
                patch.object(build, "bootstrap") as bootstrap:
            with self.assertRaisesRegex(SystemExit, "revision mismatch"):
                build.checkout(self.depot)
            bootstrap.assert_not_called()

    def test_resume_and_patched_builds_cannot_share_a_running_gn_tree(self):
        src = self.depot / "src"
        src.mkdir()
        out = Path("out/local")

        def while_resuming(source, directory):
            self.assertEqual((source, directory), (src, out))
            with self.assertRaisesRegex(SystemExit, "already in use"):
                with build.receiver_experiment(src):
                    self.fail("SDK staging entered during an adapter test")
            raise RuntimeError("simulated GN failure")

        with patch.object(test_resume, "_run_locked", side_effect=while_resuming) as check:
            with build.native_build_lock(src):
                with self.assertRaisesRegex(SystemExit, "already in use"):
                    test_resume.run(src, out)
                check.assert_not_called()
            with self.assertRaisesRegex(RuntimeError, "simulated GN failure"):
                test_resume.run(src, out)
            check.assert_called_once_with(src, out)
        # A failed inner acquisition must not release the outer lock, and
        # an exception in the owner must release it for the next build.
        with build.native_build_lock(src):
            self.assertEqual(list(src.iterdir()), [])

    def test_crlf_staging_preserves_originals_and_checks_postimage(self):
        src = self.depot / "src"
        names = ("video/video_receive_stream2.cc", "modules/rtp_rtcp/source/rtp_rtcp_impl2.cc",
                 "modules/pacing/pacing_controller.cc", "modules/pacing/pacing_controller.h")
        for name in names:
            (src / name).parent.mkdir(parents=True, exist_ok=True)
            (src / name).write_bytes(b"before\r\n")
        patches = [self.depot / name for name in build.RECEIVER_PATCHES]
        for path in patches:
            path.write_bytes(b"patch\r\n")

        def stage(base, *args):
            for name in args[-len(patches):]:
                self.assertEqual(Path(name).read_bytes(), b"patch\n")
            for name in names:
                staged = base / name
                self.assertEqual(staged.read_bytes(), b"before\n")
                staged.write_bytes(b"after\n")

        hashes = {name: [build.hashlib.sha256(data).hexdigest() for data in (b"before\n", b"after\n")]
                  for name in names}
        with patch.object(build, "invoke", side_effect=stage), patch.object(build, "NATIVE", self.depot), \
                patch.object(build, "REORDER", hashes):
            with build.receiver_experiment(src):
                for name in names:
                    self.assertEqual((src / name).read_bytes(), b"after\n")
            for name in names:
                with self.subTest(path=name), patch.dict(hashes, {name: [hashes[name][0], "wrong"]}):
                    with self.assertRaises(SystemExit) as error:
                        with build.receiver_experiment(src):
                            self.fail("invalid postimage installed")
                    self.assertEqual(str(error.exception), f"unexpected WebRTC patch output {name}")
                    for original in names:
                        self.assertEqual((src / original).read_bytes(), b"before\r\n")

            replace = build.replace_source

            def fail_install(path, data):
                if path == src / names[-1] and data == b"after\n":
                    self.assertEqual((src / names[-2]).read_bytes(), b"after\n")
                    raise OSError("simulated header install failure")
                replace(path, data)

            with patch.object(build, "replace_source", side_effect=fail_install):
                with self.assertRaisesRegex(OSError, "simulated header install failure"):
                    with build.receiver_experiment(src):
                        self.fail("partially staged sources accepted")
            with build.native_build_lock(src):
                for name in names:
                    self.assertEqual((src / name).read_bytes(), b"before\r\n")
        for path in patches:
            self.assertEqual(path.read_bytes(), b"patch\r\n")


if __name__ == "__main__":
    unittest.main()
