"""Offline tests for the Debian uploader. Run python3 -I scripts/test_upload_mmsys.py."""
import hashlib
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().with_name("upload_mmsys.sh")
TOKEN = "local-test-token"
REPO = "owner/private"
GH = r'''#!/bin/bash
set -eu
[[ $GH_TOKEN == local-test-token && $1 == api && $2 == --hostname && $3 == github.com ]]
echo "$*" >> calls
case "$4" in
    user) [[ $MODE != invalid ]] || exit 1; echo owner ;;
    repos/owner/private)
        [[ $MODE != hidden ]] || exit 1
        private=true; push=true; archived=false
        if [[ $MODE == public ]]; then private=false; fi
        if [[ $MODE == read ]]; then push=false; fi
        if [[ $MODE == archived ]]; then archived=true; fi
        printf 'owner/private\t%s\t%s\t%s\n' "$private" "$archived" "$push" ;;
    repos/owner/private/releases\?per_page=100)
        [[ $MODE != denied ]] || exit 1
        if [[ $MODE == published ]]; then printf '7\tfalse\n'
        elif [[ $MODE == ambiguous ]]; then printf '7\ttrue\n8\ttrue\n'
        elif [[ -f draft ]]; then printf '7\ttrue\n'; fi ;;
    repos/owner/private/releases)
        [[ "$*" == *"--method POST"* && "$*" == *"draft=true"* && ! -f draft ]]
        [[ $MODE != post404 ]] || { echo 'HTTP 404' >&2; exit 1; }
        touch draft; echo 7 ;;
    repos/owner/private/releases/7)
        [[ -f draft ]]
        if [[ $MODE == closed ]]; then echo closed; exit; fi
        for file in mmsys-sample.zip mmsys-part-001.zip SHA256SUMS.txt; do
            if [[ "$*" == *"\"$file\""* && -f "remote-$file" ]]; then
                cat "remote-$file"; exit
            fi
        done
        echo absent ;;
    *) exit 1 ;;
esac
'''
CURL = r'''#!/bin/bash
set -eu
read -r header
[[ $header == "Authorization: Bearer local-test-token" && "$*" != *local-test-token* ]]
[[ "$*" == *"--header @-"* && "$*" == *"--request POST"* ]]
url=${!#}
[[ $url == https://uploads.github.com/repos/owner/private/releases/7/assets\?name=* ]]
file=${url##*=}
[[ "$*" == *"--upload-file $file "* && ! -f remote-$file ]]
if [[ $MODE == interrupt && $file == mmsys-part-001.zip ]]; then exit 56; fi
if [[ $MODE == forbidden ]]; then echo 403; exit; fi
sum=$(sha256sum "$file")
echo "sha256:${sum%% *}" > "remote-$file"
echo 201
'''


class UploaderTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        for name, content in [("gh", GH), ("curl", CURL)]:
            path = self.root / name
            path.write_text(content)
            path.chmod(0o700)
        self.sample = self.root / "mmsys-sample.zip"
        self.sample.write_bytes(b"sample")
        (self.root / "mmsys-part-001.zip").write_bytes(b"full")
        (self.root / "mmsys-extra.zip").write_bytes(b"unlisted")
        self.manifest = self.root / "SHA256SUMS.txt"
        self.manifest.write_text("".join(
            f"{hashlib.sha256(data).hexdigest()}  {name}\n"
            for name, data in [(self.sample.name, b"sample"), ("mmsys-part-001.zip", b"full")]))

    def invoke(self, mode="", check=False, ok=False):
        result = subprocess.run(
            ["bash", SCRIPT, *(["--check"] if check else []), REPO, self.root],
            env={"PATH": f"{self.root}:{os.defpath}", "GH_TOKEN": TOKEN, "MODE": mode},
            text=True, capture_output=True, timeout=10)
        output = result.stdout + result.stderr
        self.assertNotIn(TOKEN, output)
        self.assertEqual(result.returncode == 0, ok, output)
        return output

    def test_read_only_check_never_creates_a_release(self):
        self.assertIn("not tested", self.invoke(check=True, ok=True))
        self.assertNotIn("POST", (self.root / "calls").read_text())
        self.assertFalse((self.root / "draft").exists())

    def test_distinguishes_account_repo_release_and_write_access(self):
        for mode, message in [("invalid", "authenticate"), ("hidden", "selected repositories"),
                              ("public", "private repository"), ("archived", "archived"),
                              ("read", "write access"), ("denied", "list releases"),
                              ("published", "published"), ("ambiguous", "Multiple releases"),
                              ("post404", "Read and write")]:
            with self.subTest(mode=mode):
                self.assertIn(message, self.invoke(mode))
                self.assertFalse((self.root / "draft").exists())

    def test_resume_verifies_assets_and_never_uploads_extra_files(self):
        self.assertIn("interrupted", self.invoke("interrupt"))
        self.assertIn("Already uploaded and verified", self.invoke(ok=True))
        self.assertEqual(len(list(self.root.glob("remote-*"))), 3)
        self.assertEqual(self.invoke(ok=True).count("Already uploaded and verified"), 3)
        (self.root / "remote-mmsys-sample.zip").write_text("sha256:bad")
        self.assertIn("No files overwritten", self.invoke())

    def test_no_upload_after_publication_or_error(self):
        self.assertIn("HTTP 403", self.invoke("forbidden"))
        self.assertIn("expected draft", self.invoke("closed"))
        self.assertFalse(list(self.root.glob("remote-*")))

    def test_bad_manifest_or_changed_payload_blocks_creation(self):
        self.sample.write_bytes(b"changed")
        self.assertIn("FAILED", self.invoke())
        self.manifest.write_text("0" * 64 + "  ../mmsys-sample.zip\n")
        self.assertIn("Invalid entry", self.invoke())
        self.manifest.write_text("")
        self.assertIn("Empty checksum list", self.invoke())
        self.assertFalse((self.root / "draft").exists())


if __name__ == "__main__":
    unittest.main()
