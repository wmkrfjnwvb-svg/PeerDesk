"""Linux 客户端构建检查。只用临时 ar 文件，不需要编译桌面客户端。"""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


class LinuxBuild(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.out = Path(directory.name)
        self.binary = self.out / "peerdesk"
        self.binary.touch()
        self.build = {
            "reason": "build-script-executed",
            "package_id": "registry+https://example.invalid/#openh264-sys2@0.9.10",
            "out_dir": str(self.out),
        }
        self.client = {
            "reason": "compiler-artifact",
            "target": {"name": "peerdesk"},
            "profile": {"opt_level": "3"},
            "executable": str(self.binary),
        }
        for library, member in (
            ("common", "mc_luma.o"),
            ("encoder", "quant.o"),
            ("decoder", "intra_pred.o"),
            ("processing", "downsample_bilinear.o"),
        ):
            (self.out / member).touch()
            subprocess.run(
                ["ar", "rc", f"libopenh264_{library}.a", member], cwd=self.out, check=True
            )

    def check_events(self, *events):
        return subprocess.run(
            [sys.executable, "-I", Path(__file__).with_name("check-linux-openh264.py")],
            input="\n".join(map(json.dumps, events)),
            text=True,
            capture_output=True,
            check=False,
        )

    def test_uses_this_binary_and_rejects_an_old_archive(self):
        result = self.check_events(self.build, self.client)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), str(self.binary))
        subprocess.run(["ar", "d", "libopenh264_encoder.a", "quant.o"], cwd=self.out, check=True)
        failed = self.check_events(self.build, self.client)
        self.assertNotEqual(failed.returncode, 0)
        self.assertIn("quant.o", failed.stderr)

    def test_requires_the_optimized_binary_and_an_unambiguous_build(self):
        other = dict(self.build, out_dir=str(self.out / "old"))
        for events in [(self.client,), (self.build,), (self.build, other, self.client)]:
            self.assertNotEqual(self.check_events(*events).returncode, 0)
        self.client["profile"]["opt_level"] = "z"
        self.assertNotEqual(self.check_events(self.build, self.client).returncode, 0)


if __name__ == "__main__":
    unittest.main()
