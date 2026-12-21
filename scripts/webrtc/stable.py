"""Resolve the common desktop Stable release. No code download or build on Cargo's path."""
from __future__ import annotations

import argparse
import base64
import hashlib
import json
from pathlib import Path
import re
from urllib.request import urlopen

ROOT = Path(__file__).resolve().parents[2]
LOCK = ROOT / "crates/rtc/WEBRTC.lock"
MATRIX = ROOT / "docs/webrtc/network-matrix.tsv"
WEBRTC = "https://webrtc.googlesource.com/src/"
DASH = "https://chromiumdash.appspot.com/fetch_releases?channel=Stable&num=1&platform="


def fetch(url: str) -> bytes:
    with urlopen(url, timeout=60) as response:
        return response.read()


def gitiles(path: str) -> dict:
    data = fetch(WEBRTC + path + "?format=JSON")
    return json.loads(data.removeprefix(b")]}'\n"))


def resolve() -> str:
    releases = {}
    pins = set()
    for platform in ("Linux", "Mac", "Windows"):
        report = json.loads(fetch(DASH + platform))[0]
        version = report["version"]
        if (report["channel"] != "Stable" or report["platform"] != platform
                or not re.fullmatch(r"\d+\.\d+\.\d+\.\d+", version)):
            raise SystemExit(f"unexpected release data for {platform}")
        releases[platform] = version
        pins.add((version.split(".")[0], version.split(".")[2], report["hashes"]["webrtc"]))
    if len(pins) != 1:
        raise SystemExit(f"desktop Stable rollout in progress, retain existing lock: {pins}")
    milestone, branch, revision = pins.pop()
    ref = "refs/branch-heads/" + branch
    if (not re.fullmatch("[a-f0-9]{40}", revision)
            or gitiles("+refs/branch-heads/" + branch)[ref]["value"] != revision):
        raise SystemExit("Stable release and branch head differ, retain existing lock")
    commit = gitiles("+/" + revision)
    if commit["commit"] != revision:
        raise SystemExit("incorrect WebRTC commit")
    deps = base64.b64decode(fetch(WEBRTC + "+/" + revision + "/DEPS?format=TEXT"))
    depot, = re.findall(rb"/chromium/tools/depot_tools\.git@([0-9a-f]{40})", deps)
    tree = json.loads(fetch(WEBRTC + "+/" + revision + "/?format=JSON&recursive=1")
                      .removeprefix(b")]}'\n"))
    if tree["id"] != commit["tree"]:
        raise SystemExit("incorrect WebRTC tree")
    paths = {entry["name"] for entry in tree["entries"]}
    required = {path for line in MATRIX.read_text(encoding="utf-8").splitlines()[1:]
                for path in line.split("\t")[3].split()}
    missing = [p for p in sorted(required)
               if not (any(f.startswith(p) for f in paths) if p.endswith("/") else p in paths)]
    if missing:
        raise SystemExit(f"review moved WebRTC sources before upgrade: {missing}")
    fields = dict(channel="Stable", milestone=milestone, branch=ref, revision=revision,
                  tree=commit["tree"], depot_tools=depot.decode(),
                  deps_sha256=hashlib.sha256(deps).hexdigest(), **releases)
    return "".join(f"{key}={value}\n" for key, value in fields.items())


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--update", action="store_true", help="replace the lock after all checks")
    args = parser.parse_args()
    candidate = resolve()
    print(candidate, end="")
    if args.update:
        LOCK.write_bytes(candidate.encode("ascii"))
