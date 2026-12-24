"""Offline fixtures. Never invoke a real network probe."""
import csv
import io
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


HERE = Path(__file__).resolve().parent
PS = shutil.which("pwsh") or shutil.which("powershell")
HEADER = ["utc_ms", "sample", "rtt_ms", "status"]


def parse(text):
    reader = csv.DictReader(io.StringIO(text.lstrip("\ufeff")))
    assert reader.fieldnames == HEADER
    rows = list(reader)
    for index, row in enumerate(rows, 1):
        assert row["sample"] == str(index)
        assert len(row["utc_ms"]) == 13 and row["utc_ms"].isdigit()
    assert "192.0.2" not in text and "device-name" not in text
    return [(r["rtt_ms"], r["status"]) for r in rows]


@unittest.skipUnless(os.name == "posix", "requires a POSIX shell")
class ProbeTests(unittest.TestCase):
    def probe(self, *args, os_name="Linux", mode="ok"):
        with tempfile.TemporaryDirectory() as tmp:
            d = Path(tmp)
            commands = {
                "uname": 'echo "$OS_NAME"',
                "date": "echo 1798038766456",
                "perl": "echo 1798038766456",
                "route": 'echo "    gateway: 192.0.2.1"',
                "netstat": 'echo "default 192.0.2.2 UGSc en1"',
                "ip": """
                    echo "default via 192.0.2.2 dev a metric 500"
                    echo "default via 192.0.2.3 dev b metric 1 linkdown"
                    if [ "$MODE" != change ] || [ ! -e calls ]; then
                        echo "default via 192.0.2.1 dev c metric 10"
                    fi""",
                "ping": """
                    for addr do :; done
                    echo "$addr" >>calls
                    echo device-name >&2
                    case "$MODE" in
                        timeout) exit 1 ;;
                        mismatch) addr=192.0.2.9 ;;
                    esac
                    echo "40 bytes from $addr: icmp_seq=1 ttl=64 time=0.432 ms" """,
                "sleep": 'echo "$1" >>sleeps',
            }
            for cmd, body in commands.items():
                (d / cmd).write_text("#!/bin/sh\n" + body + "\n")
                (d / cmd).chmod(0o700)
            # Only fixtures and local formatting tools are reachable.
            (d / "awk").symlink_to(shutil.which("awk"))
            out = subprocess.run(
                ["/bin/sh", HERE / "peerdesk-path-probe.sh", *args],
                cwd=tmp, env={"PATH": tmp, "OS_NAME": os_name, "MODE": mode},
                text=True, capture_output=True, check=True, timeout=5,
            )
            self.assertEqual(out.stderr, "")
            if int(args[0]) > 1:
                self.assertEqual((d / "sleeps").read_text().splitlines(), ["1"] * (int(args[0]) - 1))
            calls = (d / "calls").read_text().splitlines() if (d / "calls").exists() else []
            return parse(out.stdout), calls

    def test_metric_and_explicit_selection(self):
        for system in ("Linux", "Darwin"):
            for args, expected in [((), "192.0.2.1"), (("192.0.2.2",), "192.0.2.2")]:
                rows, calls = self.probe("1", *args, os_name=system)
                self.assertEqual(rows, [("0.432", "ok")])
                self.assertEqual(calls, [expected])

    def test_never_probe_unlisted_target(self):
        for target in ("192.0.2.5", "device-name", "-c100", "127.0.0.1"):
            self.assertEqual(self.probe("1", target), ([("", "no_gateway")], []))

    def test_gateway_change_and_spacing(self):
        rows, calls = self.probe("2", mode="change")
        self.assertEqual(rows, [("0.432", "ok"), ("", "gateway_changed")])
        self.assertEqual(calls, ["192.0.2.1"])

    def test_missing_observations(self):
        self.assertEqual(self.probe("1", mode="timeout")[0], [("", "no_reply")])
        self.assertEqual(self.probe("1", mode="mismatch")[0], [("", "probe_error")])


@unittest.skipUnless(PS, "PowerShell runtime unavailable")
class WindowsProbeTests(unittest.TestCase):
    def test_windows_routes_and_zero_rtt(self):
        script = (HERE / "peerdesk-path-probe.ps1").read_text()
        # Run the production parser and sampling loop with no route or ICMP calls.
        script = script.replace(
            r'& "$env:SystemRoot\System32\route.exe" print -4 2>$null',
            "'0.0.0.0 0.0.0.0 192.0.2.9 192.0.2.5 55', "
            "'0.0.0.0 0.0.0.0 192.0.2.1 192.0.2.5 20', "
            "'0.0.0.0 0.0.0.0 192.0.2.2 1'\n    $LASTEXITCODE = 0",
        )
        script = script[:script.index("function Invoke-GatewayEcho")] + """
function Invoke-GatewayEcho {
    param($Target)
    if ($Target.ToString() -eq '192.0.2.1') { return 0 }
}
""" + script[script.index("'utc_ms,sample,"):]
        self.assertNotIn("route.exe", script)
        self.assertNotIn(".Send(", script)
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "fixture.ps1"
            path.write_text(script)
            for args, expected in [
                ([], ("0", "ok")), (["-Gateway", "192.0.2.9"], ("", "no_reply")),
                (["-Gateway", "192.0.2.2"], ("", "no_gateway")),
            ]:
                out = subprocess.run(
                    [PS, "-NoProfile", "-NonInteractive", "-File", path, "-Count", "1", *args],
                    text=True, capture_output=True, check=True, timeout=10,
                )
                self.assertEqual(parse(out.stdout), [expected])


if __name__ == "__main__":
    unittest.main()
