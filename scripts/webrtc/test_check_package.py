"""Exercise package checks without loading platform binaries."""
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest import mock
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
import check_package as package


class PackageTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.archive = self.root / "desktop.zip"
        clean = mock.patch.dict(package.os.environ, {
            "PEERDESK_RTC_DIR": "sdk", "SYSTEMROOT": str(self.root),
            "PATH": "/sdk/bin", "DYLD_LIBRARY_PATH": "/sdk", "LD_LIBRARY_PATH": "/sdk",
        })
        clean.start()
        self.addCleanup(clean.stop)

    def runner(self, target, valid=True):
        def execute(command, *, cwd, env, check, stdout, timeout):
            self.assertEqual(command[-1], "rtc-check")
            self.assertTrue(check)
            self.assertEqual(stdout, subprocess.PIPE)
            self.assertGreater(timeout, 0)
            self.assertTrue(Path(command[-2]).is_file())
            self.assertNotIn("/sdk/bin", env["PATH"])
            self.assertFalse({"PEERDESK_RTC_DIR", "DYLD_LIBRARY_PATH", "LD_LIBRARY_PATH"} & env.keys())
            self.assertNotEqual(cwd, self.root)
            if "windows" in target:
                self.assertEqual((cwd / "peerdesk_rtc.dll").read_bytes(), b"library")
            identity = package.build.identity(target) if valid else "wrong"
            return subprocess.CompletedProcess(command, 0, ("rtc-check ok " + identity + "\n").encode())
        return mock.patch.object(subprocess, "run", side_effect=execute)

    def test_portable_zip(self):
        with zipfile.ZipFile(self.archive, "w") as z:
            z.writestr("desktop/peerdesk.exe", b"app")
            z.writestr("desktop/peerdesk_rtc.dll", b"library")
        with mock.patch.object(sys, "platform", "win32"):
            with self.runner("x86_64-pc-windows-msvc"):
                package.check(self.archive)
            with self.runner("x86_64-pc-windows-msvc", False), self.assertRaises(ValueError):
                package.check(self.archive)

    def test_missing_windows_library(self):
        with zipfile.ZipFile(self.archive, "w") as z:
            z.writestr("desktop/peerdesk.exe", b"app")
        with mock.patch.object(sys, "platform", "win32"), self.assertRaises(ValueError):
            package.check(self.archive)

    def test_mac_host_slice(self):
        with mock.patch.object(sys, "platform", "darwin"), mock.patch.object(
            package.platform, "machine", return_value="arm64"
        ), self.runner("aarch64-apple-darwin"):
            app = self.root / "PeerDesk.app"
            for path in ("MacOS/peerdesk", "Frameworks/libpeerdesk_rtc.dylib"):
                file = app / "Contents" / path
                file.parent.mkdir(exist_ok=True, parents=True)
                file.touch()
            package.check(app)


if __name__ == "__main__":
    unittest.main()
