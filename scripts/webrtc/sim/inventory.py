"""Freeze the source roster before running the candidate. No old media engine is started."""

from collections import Counter, defaultdict
import csv
import gzip
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
SCRIPTS = ROOT / "scripts"
E2E = ROOT / "crates/e2e"
LOCK = ROOT / "crates/rtc/WEBRTC.lock"
sys.path.insert(0, str(SCRIPTS / "office30"))
import networks
import recovery
from real import replay
import run as office30
import supplement

V1 = "98a4470c342ea6c07c428c08ea153a5b886dea65"
BASE = "a96e048cc40df116fff6169a3b83eb5e5d4b522c"
PUBLISHED = "e4dcfe06d20d0c4b3fe60da2e4d588160799bd18"
OFFICE = "benchmarks/office/office30-replay"
REPORTS = "benchmarks/office/office30-networks/reports"
PAIRED = "benchmarks/office/30fps-98a4470-fc80f0b"
SUITES = {"e2e": 18, "l0": 5, "record": 5, "encode-clock": 1, "loss-sweep": 12,
          "lan-replica": 24, "a3-ci": 39, "a3": 430, "a3-stress": 84, "pop94": 94}
RFC = {"rfc8867-ci": 17, "rfc8867": 17 * 12, "rfc8867-720": 4 * 12}
PINNED = {"ms144": 144, "pop94": 94, "office20": 20, "ideal": 24, "decode": 2}
MODES = ("replay", "marker", "text")
ROUTES = ("direct", "relay")


def check(ok, message):
    if not ok:
        raise ValueError(message)


def canonical(data):
    return json.dumps(data, sort_keys=True, ensure_ascii=False, separators=(",", ":"))


def digest(data):
    return hashlib.sha256(canonical(data).encode()).hexdigest()


def sha(path):
    check(path.is_file() and not path.is_symlink(), f"missing regular file: {path}")
    return replay.sha(path)


def read(path, sep=","):
    with path.open(encoding="utf-8", newline="") as f:
        yield from csv.DictReader(f, delimiter=sep)


def write(path, data):
    with path.open("x", encoding="utf-8", newline="\n") as f:
        f.write(canonical(data) + "\n")


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT, text=True).strip()


def environment():
    return {key: value for key, value in os.environ.items()
            if not key.startswith("PEERDESK_") or key.startswith("PEERDESK_RTC_")}


def invoke(*argv, stdin=None):
    subprocess.run(argv, cwd=ROOT, env=environment(), check=True, stdin=stdin)


def historical(root, revision, paths):
    """Read only selected tracked files from the exact data commit, including in sparse trees."""
    root.mkdir()
    cmd = ["git", "archive", "--format=tar", revision, "--", *paths]
    with subprocess.Popen(cmd, cwd=ROOT, stdout=subprocess.PIPE) as process:
        with tarfile.open(fileobj=process.stdout, mode="r|") as archive:
            for entry in archive:
                if entry.isdir():
                    continue
                name = Path(entry.name)
                check(entry.isfile() and not name.is_absolute() and ".." not in name.parts,
                      f"bad archive member {name}")
                dest = root / name
                dest.parent.mkdir(parents=True, exist_ok=True)
                with archive.extractfile(entry) as src, dest.open("xb") as out:
                    shutil.copyfileobj(src, out)
        # git archive can have additional padding after tar's end marker.
        while process.stdout.read(65536):
            pass
        check(process.wait() == 0, f"missing historical data at {revision}")


def historical_inputs(out):
    frozen = out / "frozen"
    frozen.mkdir()
    control = frozen / "control"
    historical(control, BASE, [OFFICE, REPORTS])
    published = frozen / "published"
    wanted = ["SHA256SUMS", "controls.py", "inputs", "results", "REVISIONS.tsv"]
    wanted.extend(f"logs/{suite}.{table}.csv" for suite in PINNED for table in ["runs", "index"])
    historical(published, PUBLISHED, [f"{PAIRED}/{p}" for p in wanted])
    release = published / PAIRED
    networks.release(release)
    checksums = networks.hashes(release / "SHA256SUMS")
    for path in release.rglob("*"):
        if path.is_file() and path.name != "SHA256SUMS":
            check(sha(path) == checksums[path.relative_to(release).as_posix()], f"v1 changed: {path}")
    check(next(read(release / "REVISIONS.tsv", "\t"))["commit"] == V1, "v1 commit mismatch")
    data = control / OFFICE
    for rel, expected in networks.hashes(data / "PARTS.sha256").items():
        check(sha(data / rel) == expected, f"historical part changed: {rel}")
    # Restore numeric event tables only. The 68 prior software runs stay compressed.
    raw = replay.restore(data, frozen)
    replay.verify(data, raw)
    check(len(replay.files(data)) == 11 and len(replay.files(data, "sim")) == 1054,
          "incorrect history archive size")
    return release, data


def evidence(out, data):
    """One row per occurrence, not a join on frame ID across recordings."""
    rows = []
    seen = set()

    def add(space, source, **fields):
        key = (space, source)
        check(key not in seen, f"duplicate evidence: {key}")
        seen.add(key)
        rows.append(dict(namespace=space, source=source, **fields))

    send = list(read(data / "real/sender.csv"))
    recv = list(read(data / "real/receiver/sessions.csv"))
    check(len(send) == 392 and sum(int(r["frames"]) for r in send) == 837381,
          "sender recording set")
    check(len(recv) == 238 and sum(int(r["complete"]) for r in recv) == 237,
          "receiver recording set")
    for r in send:
        add("recorded/send", r["source"], frames=int(r["frames"]))
    for r in recv:
        add("recorded/receive" if r["complete"] == "1" else "partial/receive", r["seed"],
            events=int(r["events"]))
    for r in read(data / "real/partial/sender.csv"):
        add("partial/send", r["source"], frames=int(r["frames"]))
    check(("partial/send", "U0001") in seen and ("partial/receive", "U0002") in seen,
          "incomplete recordings missing")
    for index, length in [("index", 1167), ("extra", 16), ("legacy", 36)]:
        source = list(read(SCRIPTS / f"office30/seeds/{index}.csv"))
        check(len(source) == length, f"lost seed rows: {index}")
        for r in source:
            add(f"seeds/{index}", r["source"], row=r)
    timeline = list(read(data / "real/text/issues.csv"))
    check(len(timeline) == 12108, "historical symptom segments")
    for i, r in enumerate(timeline):
        add("recorded/text", f"{r['source']}/{i}", row=r)
    with (out / "evidence.jsonl").open("x", encoding="utf-8") as f:
        for r in rows:
            f.write(canonical(r) + "\n")


def family(name):
    n = name.lower()
    if "ucc4g" in n or "ucc-4g" in n:
        return "4G"
    if "5gophers" in n or "lumos5g" in n or "5g-jitter" in n:
        return "5G"
    if any(k in n for k in ["ms-", "ms24-", "ms144", "mmsys", "office20", "supplement"]):
        return "Microsoft"
    return "other"


def fields(path):
    lines = [l for l in path.read_text(encoding="utf-8").splitlines() if l and not l.startswith("#")]
    check(lines and lines[0] == "world 1", f"invalid world: {path}")
    values = dict(line.split(" ", 1) for line in lines)
    check(int(values["fps"]) > 0 and int(values["rng_layout"]) in (1, 2), f"world schema: {path}")
    return values


class Inventory:
    """A case has an immutable origin, an exact input, and independent acceptance obligations."""

    def __init__(self, out):
        self.out = out
        self.worlds = out / "worlds"
        self.worlds.mkdir()
        self.rows = {}
        self.missing = {}
        self.known = {}

    def add(self, namespace, name, path, *, key="", shared="", parent="", reference=""):
        identity = canonical([namespace, name])
        check(identity not in self.rows, f"duplicate origin {identity}")
        source = fields(path)
        raw = sha(path)
        copied = self.worlds / (raw + ".world")
        if not copied.exists():
            shutil.copyfile(path, copied)
        if key:
            check(self.known.setdefault(key, raw) == raw, f"world hash collision: {key}")
        self.rows[identity] = dict(namespace=namespace, case=name, world_hash=key,
                                   sha256=raw, seed=int(source["seed"]), layout=int(source["rng_layout"]),
                                   fps=int(source["fps"]), name=source["name"], shared=shared,
                                   family=family("/".join([namespace, name, source["name"]])),
                                   parent=parent, reference=reference)
        return source

    def block(self, namespace, name, reason):
        key = canonical([namespace, name])
        check(key not in self.missing, f"duplicate uncovered role {key}")
        self.missing[key] = dict(namespace=namespace, case=name, reason=reason)

    def exported(self, binary):
        folder = self.out / "export"
        invoke(binary, folder)
        counts = Counter()
        groups = defaultdict(dict)
        paths = set()
        for row in read(folder / "index.tsv", "\t"):
            suite = row["suite"]
            key = row["hash"]
            check(suite in SUITES or suite in RFC, f"unknown suite: {suite}")
            check(re.fullmatch(r"[0-9a-f]{16}", key), f"invalid export filename: {key}")
            path = folder / suite / (key + ".world")
            paths.add(path)
            group = row["shared"]
            if suite in RFC:
                case, seed, total, start, rev, delay, duration = group.split("|")
                check(int(start) < int(duration) and rev in ("true", "false") and int(delay) >= 0,
                      f"invalid RFC timing: {group}")
                case_id = f"{case}/{seed}"
                pairs = groups[suite].setdefault((case_id, int(total)), set())
                pairs.add(row["case"])
            else:
                check(group == "-", f"unexpected shared flow: {group}")
                counts[suite] += 1
            data = self.add("rust/" + suite, row["case"], path, key=key,
                            shared=group if suite in RFC else "")
            check(int(data["seed"]) == int(row["seed"]), "seed mismatch")
        check(paths == set(folder.rglob("*.world")), "orphan Rust world")
        check(counts == SUITES, f"Rust roster differs: {counts}")
        check({s: len(cases) for s, cases in groups.items()} == RFC, "RFC group count")
        for suite, groups_by_id in groups.items():
            for (group, size), cases in groups_by_id.items():
                check(cases == {f"{group}/pair-{i}" for i in range(size)}, f"RFC routing: {group}")
                self.block("rust/" + suite, group, "shared network seed, starts and flows need Multi")

    def generated(self):
        worlds = self.out / "generated"
        worlds.mkdir()
        python = [sys.executable, "-IB"]
        invoke(*python, SCRIPTS / "mmsys_suite.py", worlds / "mmsys")
        invoke(*python, SCRIPTS / "mmsys_start400.py", worlds / "start400")
        catalog = E2E / "traces/mmsys24/dev"
        with gzip.open(catalog / "cases.csv.gz", "rt", encoding="ascii") as f:
            dev = [r["case"] for r in csv.DictReader(f)]
        check(len(dev) == len(set(dev)) == 6716, "MMSys development catalog")
        # Respect both generator limits (4096 worlds and 500,000 link events).
        for first in range(0, len(dev), 512):
            invoke(*python, SCRIPTS / "mmsys_worlds.py", "--out", worlds / f"dev/{first}",
                   "--catalog", catalog, "--cases", ",".join(dev[first:first + 512]),
                   "--seconds", "40", "--workload", "office")
        with (SCRIPTS / "office-replay/worlds.json").open("rb") as stream:
            invoke(*python, SCRIPTS / "office-replay/generate.py", worlds / "mixed", stdin=stream)
        for folder, count in [("mmsys/wan", 75), ("mmsys/office", 20), ("mmsys/fps", 35),
                              ("start400", 400), ("dev", 6716), ("mixed", 9)]:
            files = sorted((worlds / folder).rglob("*.world"))
            check(len(files) == count, f"incomplete generated inputs: {folder}")
            for file in files:
                space = "office-replay" if folder == "mixed" else "Microsoft/mmsys24"
                self.add(space + "/" + folder, file.name, file)
        for suite, count in [("history", 26), ("stress", 8)]:
            dest = worlds / suite
            _, cases = office30.generate(dest, suite, False)
            check(len(cases) == count, f"incomplete history: {suite}")
            for key, (name, _, path) in cases.items():
                self.add("office30/" + suite, name, path, key=key, reference="office30/" + suite)
        for path in git("ls-files", "--", "*.world").splitlines():
            source = ROOT / path
            if not source.is_file() and path.startswith(OFFICE + "/"):
                source = self.out / "frozen/control" / path
                check(git("hash-object", str(source)) == git("rev-parse", "HEAD:" + path),
                      f"missing tracked input changed: {path}")
            self.add("tracked/" + Path(path).parent.as_posix(), Path(path).name, source)
        check(len(list((E2E / "bench/ms144/worlds").glob("*.world"))) == 144, "ms144 changed")
        check(len(list((E2E / "bench/user-startup-2026-12-10/worlds").glob("*.world"))) == 4,
              "user startup inputs changed")
        check(len(list((ROOT / "docs/research/data/repro-5g-jitter").glob("*.world"))) == 4,
              "5G jitter repro inputs changed")
        return worlds

    def published(self, release, generated):
        # controls.py is authenticated by the pinned published manifest before use.
        invoke(sys.executable, "-IB", release / "controls.py", generated / "ideal")
        checksums = networks.hashes(release / "inputs/worlds.sha256")
        ms = networks.hashes(release / "inputs/ms144.sha256")
        paths = {}
        for name, digest in checksums.items():
            actual = (self.out / "export/pop94" / Path(name).name if name.startswith("pop/")
                      else generated / name)
            check(sha(actual) == digest, f"frozen input mismatch: {name}")
            paths[fields(actual)["name"]] = actual
        for path, digest in ms.items():
            check(sha(ROOT / path) == digest, f"ms144 input mismatch: {path}")
        for suite, expected in PINNED.items():
            runs = list(read(release / f"logs/{suite}.runs.csv"))
            before = {r["world_hash"]: r for r in runs if r["version"] == "v1"}
            after = {r["world_hash"] for r in runs if r["version"] == "current"}
            check(len(before) == expected and len(runs) == 2 * expected and before.keys() == after,
                  f"paired roster: {suite}")
            by_id = {Path(name).stem: ROOT / name for name in ms}
            for key, row in before.items():
                path = by_id[key] if suite == "ms144" else paths[row["name"]]
                self.add("published/" + suite, key, path, key=key, reference=suite)
        args = (release, generated, generated / "switch")
        supplement.generate(*args)
        for row in read(generated / "switch/manifest.csv"):
            key = row["world_hash"]
            self.add("office30/supplement", key, generated / f"switch/worlds/{key}.world",
                     key=key, parent=row["parent_hash"])
        recovery.inputs(self.out / f"export/pop94/{recovery.PARENT}.world", generated / "recovery", True)
        self.add("office30/recovery/ucc4g", recovery.WORLD,
                 generated / f"recovery/worlds/{recovery.WORLD}.world",
                 key=recovery.WORLD, parent=recovery.PARENT)
        # Decode timing controls in the historical archive are separate occurrences.
        legacy = self.out / "frozen/control" / OFFICE
        virtual = json.loads((legacy / "virtual/run.json").read_text())
        for key in virtual["baseline"]["results"]:
            original = next(row for row in self.rows.values()
                            if row["namespace"] == "office30/history" and row["world_hash"] == key)
            self.add("office30/virtual", key, self.worlds / (original["sha256"] + ".world"),
                     key=key, reference="virtual")
        prior = list(read(self.out / "frozen/control" / REPORTS / "worlds.csv"))
        check(len(prior) == 258 and Counter(r["suite"] for r in prior) ==
              {"ms144": 144, "pop94": 94, "office20": 20}, "R2 roster")
        for row in prior:
            source = self.rows[canonical(["published/" + row["suite"], row["world"]])]
            check(source["seed"] == int(row["seed"]), "R2 seed mismatch")
            self.add("R2/" + row["suite"], row["world"], self.worlds / (source["sha256"] + ".world"),
                     key=row["world"], reference="R2")

    def entrypoints(self):
        """Track providers as well as concrete worlds; adding a test cannot shrink the release gate."""
        tests = {"e2e", "l0", "loss_sweep", "record", "lan_replica", "encode_completion_clock",
                 "ms_traces", "population", "startup_blur_gate", "rfc8867"}
        examples = {"population", "rfc8867", "rtc_export", "batch", "desktop_metrics"}
        original = git("ls-tree", "-r", "--name-only", BASE, "--", "crates", "scripts",
                       ".github", "docs/research/data").splitlines()
        current = git("ls-files", "--", "crates", "scripts", ".github", "docs/research/data").splitlines()
        rows = []
        for path in sorted(set(original) | set(current)):
            p = Path(path)
            integration = bool(re.fullmatch(r"crates/[^/]+/tests/[^/]+\.rs", path))
            example = p.parent.as_posix() == "crates/e2e/examples" and p.suffix == ".rs"
            script = (path.startswith("scripts/") and p.suffix in (".py", ".sh", ".rs"))
            source = (path.startswith("crates/") and p.suffix == ".rs"
                      and ("sim" in p.name or p.stem in {"scenario", "bench", "rfc8867", "population"}
                           or "/tests/" in path or "/src/bin/" in path))
            data = (path.startswith(("crates/e2e/bench/", "crates/e2e/traces/", "crates/e2e/population/",
                                     "docs/research/data/", ".github/workflows/")))
            if not (integration or example or script or source or data):
                continue
            in_tree = path in current
            file = ROOT / path
            detail = dict(path=path, historical=path in original, current=in_tree,
                          kind="data" if data else "source")
            if not in_tree:
                self.block("removed", path, "historical provider removed; reconcile its scenarios")
            elif integration or example or source:
                body = file.read_text(encoding="utf-8")
                detail["tests"] = re.findall(
                    r"(?m)^\s*#\[(?:tokio::)?test(?:\([^\]]*\))?\]\s*"
                    r"(?:(?:#\[[^\]]+\]|//[^\n]*)\s*)*(?:async\s+)?fn\s+(\w+)", body)
                detail["ignored"] = len(re.findall(r"(?m)^\s*#\[ignore\b", body))
            if in_tree and path.startswith("crates/e2e/tests/") and integration:
                if p.stem not in tests:
                    for test in detail["tests"] or ["file"]:
                        self.block("native-test", path + "::" + test, "no same-condition RTC adapter")
                if p.stem == "e2e":
                    check(set(detail["tests"]) == {r["case"] for r in self.rows.values()
                                                  if r["namespace"] == "rust/e2e"}, "private e2e tests changed")
            if example and p.stem not in examples:
                detail["kind"] = "offline" if p.stem in {
                    "office_regzip", "pdsr_frames", "pdsr_report", "office_trace"
                } else "requires-review"
                if detail["kind"] == "requires-review":
                    self.block("example", path, "verify example workload and RTC result mapping")
            rows.append(detail)
        write(self.out / "providers.json", rows)
        for role, reason in [
            ("recorded-events", "historical timing/size only; original source pixels and ACKs missing"),
            ("recorded-incomplete", "three unindexed attachments, T0001 and two incomplete recordings"),
            ("paired-v1", "frozen v1 actions retained; native paired source-quality gate required"),
            ("v1-text", "v1 lacks the new fixed text source; no comparable CER receipt"),
            ("hardware", "Windows MFT, macOS VideoToolbox, Linux VAAPI need hardware evidence"),
            ("nat", "UDP mapping, route switch, STUN and real signaling require live integration"),
            ("coexistence", "audio, file transfer, clipboard and permissions need full-session evidence"),
            ("transport", "control connection, service load and NAT harness gates are independent"),
            ("rfc8867", "shared timing, TCP fairness, cross traffic and reverse flows pending"),
            ("network-contract", "network contract and trace provenance require separate evidence"),
        ]:
            self.block("other", role, reason)

    def freeze(self, binary, exporter):
        self.entrypoints()
        meta = dict(schema=1, revision=git("rev-parse", "HEAD"), lock=sha(LOCK),
                    binary=sha(binary), exporter=sha(exporter), v1=V1, frozen=BASE, published=PUBLISHED)
        rows = list(self.rows.values())
        for row in rows:
            if row["fps"] > 60:
                self.block(row["namespace"], row["case"],
                           "original >60 Hz not evaluated; 60 Hz derivative is separate")
        write(self.out / "cases.json", rows)
        write(self.out / "uncovered.json", list(self.missing.values()))
        # Freeze independent, reproducible counts. A report generated only from successes
        # would silently lose entire families or the same hash in another namespace.
        meta["counts"] = dict(Counter(r["namespace"] for r in rows))
        meta["inputs"] = {name: sha(self.out / name) for name in
                          ["cases.json", "uncovered.json", "evidence.jsonl", "providers.json"]}
        check(all(not p.is_symlink() for p in (self.out / "frozen").rglob("*")), "symlink in archive")
        meta["historical"] = {p.relative_to(self.out).as_posix(): sha(p)
                              for p in (self.out / "frozen").rglob("*") if p.is_file()}
        write(self.out / "manifest.json", meta)
        write(self.out / "seal.json", dict(sha256=sha(self.out / "manifest.json")))


def prepare(out, binary, exporter):
    check(not out.exists(), f"choose a new directory: {out}")
    check(not git("status", "--porcelain", "--untracked-files=all", "--", "Cargo.toml",
                  "Cargo.lock", "crates", "scripts", ".github", "docs/research/data"),
          "commit sources before freezing")
    out.mkdir(parents=True)
    inventory = Inventory(out)
    start = git("rev-parse", "HEAD")
    release, data = historical_inputs(out)
    evidence(out, data)
    inventory.exported(exporter)
    generated = inventory.generated()
    inventory.published(release, generated)
    check(git("rev-parse", "HEAD") == start, "source changed during preparation")
    inventory.freeze(binary, exporter)
