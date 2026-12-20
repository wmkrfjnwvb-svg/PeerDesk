"""Build the clean HEAD office candidate once and record three fixed network suites."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
from tempfile import NamedTemporaryFile, TemporaryDirectory

sys.path.insert(0, str(Path(__file__).resolve().parent))
import networks as n  # noqa: E402


def head(repo):
    def git(*argv):
        return subprocess.check_output(["git", *argv], cwd=repo, text=True).strip()
    revision = git("rev-parse", "--verify", "HEAD")
    dirty = git("status", "--porcelain", "--untracked-files=all", "--",
                "crates", "third_party", "Cargo.toml", "Cargo.lock", "rust-toolchain.toml", ".cargo")
    n.require(not dirty, "commit product changes before running the fixed suites")
    return revision


def save(root, manifest):
    with NamedTemporaryFile(dir=root, mode="w", encoding="utf-8", delete=False) as tmp:
        tmp.write(json.dumps(manifest, indent=2, sort_keys=True)+"\n")
    Path(tmp.name).replace(root/"manifest.json")


def preflight(root, suite):
    names = ("worlds/"+suite, suite, suite+".csv", suite+".log")
    inputs = root/"worlds"
    n.require(not os.path.lexists(inputs) or (inputs.is_dir() and not inputs.is_symlink()),
              "expected a real worlds directory")
    for name in names:
        n.require(not os.path.lexists(root/name), f"refusing to overwrite {root/name}")
    return names


def publish(root, stage, suite):
    names = preflight(root, suite)
    for name in names:
        src = stage/name
        n.require(not src.is_symlink() and
                  (src.is_file() if name.endswith((".csv", ".log")) else src.is_dir()),
                  f"missing or invalid staged result: {name}")
    (root/"worlds").mkdir(exist_ok=True)
    for name in names:
        (stage/name).rename(root/name)


def execute(args):
    root = args.candidate
    n.require(args.jobs > 0, "jobs must be positive")
    n.release(args.published)
    revision = head(args.repo)
    args.revision = revision
    n.require(not any(p.is_symlink() for p in (*root.absolute().parents, root, root/"manifest.json")),
              "unexpected symlink in candidate destination")
    root.mkdir(parents=True, exist_ok=True)
    # Atomic lock directory prevents two resumptions from publishing competing inventories.
    lock = root/".network-run"
    lock.mkdir()
    try:
        env = {k: v for k, v in os.environ.items() if not k.startswith("PEERDESK_")}
        if (root/"manifest.json").exists():
            manifest = json.loads((root/"manifest.json").read_text())
            n.validate_identity(args, manifest, complete=False)
        else:
            n.require(set(root.iterdir()) == {lock}, "start with an empty directory")
            manifest = dict(schema=1, revision=revision, release=n.RELEASE, state="invalid",
                            build=n.BUILD, suites={})
            # A concurrent build in another checkout must not replace our executable
            # between Cargo returning and recording the hash.
            with TemporaryDirectory(dir=root) as target:
                subprocess.run(n.BUILD, cwd=args.repo, check=True, env=dict(env, CARGO_TARGET_DIR=target))
                n.require(head(args.repo) == revision, "HEAD changed during build")
                shutil.copy2(Path(target)/"release/examples/batch", root/"batch")
            manifest["binary_sha256"] = n.sha(root/"batch")
            save(root, manifest)

        suites = manifest["suites"]
        for suite in n.COUNTS:
            if suite not in suites and (not args.suite or args.suite == suite):
                preflight(root, suite)
        for suite in n.COUNTS:
            if suite not in suites and args.suite and args.suite != suite:
                continue
            sources = {}
            expected = n.inventory(args, suite, sources)
            if suite in suites:
                n.validate_suite(root, suite, suites[suite], expected, sources)
                continue
            # A failed or interrupted suite never becomes a completed entry.
            manifest["state"] = "invalid"
            save(root, manifest)
            with TemporaryDirectory(dir=root) as tmp:
                stage = Path(tmp)
                worlds = stage/"worlds"/suite
                worlds.mkdir(parents=True)
                for name, (src, digest) in sources.items():
                    shutil.copyfile(src, worlds/name)
                    n.require(n.sha(worlds/name) == digest, "input changed during copy")
                shutil.copy2(root/"batch", stage/"batch")
                n.require(n.sha(stage/"batch") == manifest["binary_sha256"], "changed binary")
                argv = n.command(suite, args.jobs)
                print("Running", *argv, flush=True)
                logfile = stage/(suite+".log")
                try:
                    with logfile.open("xb") as log:
                        subprocess.run(argv, cwd=stage, check=True, env=env, stdout=log,
                                       stderr=subprocess.STDOUT)
                except subprocess.CalledProcessError:
                    with NamedTemporaryFile(dir=root, prefix=suite+"-failed-", suffix=".log",
                                           delete=False) as failure:
                        failure.write(logfile.read_bytes())
                    print(f"Failed batch log: {failure.name}", file=sys.stderr)
                    raise
                n.require(head(args.repo) == revision, "product changed during batch")
                rows = n.strict.load_strict(stage/(suite+".csv"))
                n.require(rows.keys() == expected.keys(), "incomplete batch")
                for key in rows:
                    n.verify_candidate(stage/suite/key, rows[key])
                publish(root, stage, suite)
            files = n.candidate_files(root, suite, expected, sources)
            suites[suite] = dict(argv=argv, jobs=args.jobs, exit=0, files=files)
            save(root, manifest)
        n.validate_identity(args, manifest, complete=False)
        n.require(head(args.repo) == revision, "product changed during run")
        manifest["state"] = "complete" if suites.keys() == n.COUNTS.keys() else "invalid"
        save(root, manifest)
        print(f"Archive {manifest['state']}: {len(suites)}/{len(n.COUNTS)}. Run networks.py for acceptance.")
    finally:
        lock.rmdir()


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__)
    for name in ("published", "inputs", "baseline", "candidate"):
        cli.add_argument("--"+name, type=lambda p: Path(p).absolute(), required=True)
    cli.add_argument("--jobs", type=int, default=2)
    cli.add_argument("--suite", choices=n.COUNTS, help="omit to run all remaining suites")
    args = cli.parse_args(argv)
    args.repo = n.HERE.parents[1]
    try:
        execute(args)
    except (*n.ERRORS, subprocess.CalledProcessError) as exc:
        cli.error(str(exc))


if __name__ == "__main__":
    main()
