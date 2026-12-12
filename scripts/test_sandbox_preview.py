"""私有 Xvfb 只读预览。默认纯离线，不打开显示或运行容器。"""

import os
from pathlib import Path
import struct
import tempfile
import unittest
from unittest.mock import patch

import sandbox_preview as preview


def frame():
    # 小端 Xvfb 24 位真彩、每像素 32 位。窗口名称和调色板不是像素。
    fields = (160, 7, 2, 24, 1280, 720, 0, 0, 32, 0, 32, 32, 5120, 4,
              0xff0000, 0xff00, 0xff, 8, 256, 256, 1280, 720, 0, 0, 0)
    return (struct.pack(">25I", *fields) + b"\x1b" * (60 + 256 * 12)
            + b"\x33\x22\x11\xff" * (1280 * 720 - 1) + b"\x03\x02\x01\n")


class Frame(unittest.TestCase):
    def test_fixed_format(self):
        self.assertEqual(preview.ppm(frame()), b"P6\n1280 720\n255\n"
                         + b"\x11\x22\x33" * (1280 * 720 - 1) + b"\x01\x02\x03")

    def test_corrupt_or_variable_length(self):
        data = bytearray(frame())
        for bad in (data[:-1], data + b"\x00", b"", b"P6\n1024 768\n"):
            with self.assertRaises(ValueError):
                preview.ppm(bad)
        for i in range(25):
            data[i * 4] ^= 1
            with self.subTest(field=i), self.assertRaises(ValueError):
                preview.ppm(data)
            data[i * 4] ^= 1


class File(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.guest = {}
        exec(preview.PIN + preview.READ, cls.guest)

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.path = Path(folder.name) / "Xvfb_screen0"
        self.path.write_bytes(frame())

    def test_pin_unlinks_and_ignores_path_replacement(self):
        with self.guest["pin"](self.path) as source:
            self.assertFalse(self.path.exists())
            self.path.symlink_to("other")
            self.assertEqual(self.guest["stable_frame"](source), frame())

    def test_unsafe_path(self):
        original = self.path.rename(self.path.with_name("original"))
        for method in (lambda: self.path.symlink_to(original), lambda: os.mkfifo(self.path),
                       lambda: self.path.hardlink_to(original), lambda: self.path.touch()):
            method()
            with self.assertRaises((ValueError, OSError)):
                self.guest["pin"](self.path)
            self.path.unlink()
            self.assertEqual(original.read_bytes(), frame())

    def test_unstable_frame(self):
        data = frame()
        with self.guest["pin"](self.path) as source:
            with patch("os.pread", side_effect=[data, data[:-1] + b"x"]):
                with self.assertRaises(ValueError):
                    self.guest["stable_frame"](source)
            with patch("os.pread", return_value=data[:-1]):
                with self.assertRaises(ValueError):
                    self.guest["stable_frame"](source)


    def test_capture_rejects_replaced_descriptor_before_reading(self):
        import io
        from types import SimpleNamespace
        output = io.BytesIO()
        scope = {"require": self.assertTrue, "sys": SimpleNamespace(stdout=SimpleNamespace(buffer=output))}
        marker = SimpleNamespace(st_mode=0o100600, st_size=0, st_uid=os.getuid())
        with self.guest["pin"](self.path) as source, patch("resource.setrlimit"), patch("signal.alarm"), \
                patch("os.lstat", return_value=marker), patch("os.getpid", return_value=3), \
                patch("os.readlink", return_value="/tmp/guest/other (deleted)") as target, \
                patch("os.environ", {}), patch("builtins.open", return_value=source) as opened:
            with self.assertRaises(AssertionError):
                exec(preview.CAPTURE, scope)
            self.assertFalse(output.getvalue())
            opened.assert_not_called()
            target.return_value = "/tmp/guest/Xvfb_screen0 (deleted)"
            exec(preview.CAPTURE, scope)
            opened.assert_called_once_with("/proc/1/fd/42", "rb")
            self.assertEqual(output.getvalue(), frame())


class Bounded(unittest.TestCase):
    def test_binary_output_and_hard_limits(self):
        import subprocess
        import sys
        def read(script, limit=4, timeout=2):
            return preview.bounded([sys.executable, "-I", "-c", script], limit, timeout)

        self.assertEqual(read("print('abc')"), b"abc\n")
        with self.assertRaises(ValueError):
            read("print('x' * 1000000)")
        with self.assertRaises(subprocess.CalledProcessError):
            read("exit(2)")
        with self.assertRaises(subprocess.TimeoutExpired):
            read("import time; time.sleep(2)", timeout=0.1)
        with patch("os.killpg", side_effect=ProcessLookupError), self.assertRaises(subprocess.TimeoutExpired):
            read("import time; time.sleep(0.05)", timeout=0.01)

    def test_no_external_or_unverified_display(self):
        for display in ["", "localhost:1", "tcp/other:0", ":42.1", ":333333", ":2\n"]:
            with patch.dict(os.environ, DISPLAY=display), self.assertRaises(ValueError):
                preview.local_display()
        with patch.dict(os.environ, DISPLAY=":999"), patch("os.lstat") as info:
            info.return_value.st_mode = 0o100600
            with self.assertRaises(ValueError):
                preview.local_display()

    def test_peer_and_display_identity(self):
        import socket
        with patch("socket.socket") as mock:
            client = mock.return_value.__enter__.return_value
            for pid, uid in [(0, 0), (42, 123456)]:
                client.getsockopt.return_value = struct.pack("iII", pid, uid, 42)
                with self.assertRaises(ValueError):
                    preview.peer("unused")
            client.getsockopt.return_value = struct.pack("iII", 42, 0, 42)
            self.assertEqual(preview.peer("unused"), (42, 0))
            mock.assert_called_with(socket.AF_UNIX, socket.SOCK_STREAM)
            client.settimeout.assert_called_with(1)
        with patch.dict(os.environ, DISPLAY=":23"), patch("os.lstat") as info, \
                patch.object(preview, "peer", side_effect=[(42, 0), (44, 0)]) as peer:
            info.return_value.st_mode = 0o140777
            info.return_value.st_uid = 0
            with self.assertRaises(ValueError):
                preview.local_display()
            self.assertEqual([c.args[0] for c in peer.call_args_list],
                             ["/tmp/.X11-unix/X23", "\0/tmp/.X11-unix/X23"])

    def test_only_local_window_inherits_verified_display_auth(self):
        with tempfile.TemporaryDirectory() as folder, patch.dict(os.environ, DISPLAY=":41", HOME="/bad",
                PYTHONPATH="/bad", TCL_LIBRARY="/bad", CONTAINER_HOST="https://bad"):
            auth = Path(folder) / ".Xauthority"
            auth.write_bytes(b"dummy")
            auth.chmod(0o600)
            self.assertNotIn("DISPLAY", preview.environment())
            self.assertNotIn("XAUTHORITY", preview.environment())
            self.assertNotIn("/bad", preview.environment().values())
            with patch.object(preview, "environment", return_value={"HOME": folder, "XDG_RUNTIME_DIR": folder}), \
                    patch.dict(os.environ, XAUTHORITY=str(auth)), patch("subprocess.run") as launch, \
                    patch.object(preview, "local_display", return_value=(":41", (42, 0))):
                display = preview.local_display()
                preview.show(display, "a" * 64, b"rgb")
                params = launch.call_args
                self.assertIn("-I", params.args[0])
                self.assertTrue(params.kwargs["check"])
                self.assertEqual(params.kwargs["env"]["XAUTHORITY"], str(auth))
                self.assertEqual(params.kwargs["env"]["DISPLAY"], ":41")
                self.assertNotIn("TCL_LIBRARY", params.kwargs["env"])
                self.assertEqual(params.kwargs["input"], b"rgb")
                with self.assertRaises(ValueError):
                    preview.show((":41", (70, 0)), "a" * 64, b"rgb")
                auth.chmod(0o644)
                with self.assertRaises(ValueError):
                    preview.show(display, "a" * 64, b"rgb")
                with patch.dict(os.environ, XAUTHORITY="/tmp/other"), self.assertRaises(ValueError):
                    preview.show(display, "a" * 64, b"rgb")
                launch.assert_called_once()

    def test_display_and_default_authority(self):
        with patch.dict(os.environ, DISPLAY=":23"), patch("os.lstat") as info, \
                patch.object(preview, "peer", return_value=(42, 0)):
            info.return_value.st_mode = 0o140777
            info.return_value.st_uid = 0
            self.assertEqual(preview.local_display(), (":23", (42, 0)))
        with tempfile.TemporaryDirectory() as folder, patch.dict(os.environ, {}, clear=True), \
                patch.object(preview, "environment", return_value={"HOME": folder, "XDG_RUNTIME_DIR": folder}):
            self.assertNotIn("XAUTHORITY", preview.window_environment(":23"))
            path = Path(folder) / "test"
            os.environ["XAUTHORITY"] = str(path)
            with self.assertRaises(FileNotFoundError):
                preview.window_environment(":23")
            path.symlink_to("other")
            with self.assertRaises(ValueError):
                preview.window_environment(":23")
            path.unlink()
            path.write_bytes(b"x")
            path.chmod(0o600)
            self.assertEqual(preview.window_environment(":23")["XAUTHORITY"], str(path))
            path.with_name("hardlink").hardlink_to(path)
            with self.assertRaises(ValueError):
                preview.window_environment(":23")
