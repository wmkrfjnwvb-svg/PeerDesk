"""Restore original uploads into a new private directory outside the checkout."""
import argparse
import csv
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
from verify import EXPECTED, HERE, require, sha, verify


def restore(folder, key_file=None):
    require(not folder.is_relative_to(HERE.parents[2]), 'choose a location outside the repo')
    require(not folder.exists(), 'output must be new')
    command = ['gpg', '--no-options', '--no-symkey-cache']
    if key_file is not None:
        command += ['--batch', '--pinentry-mode', 'loopback', '--passphrase-file', str(key_file)]
    with tempfile.TemporaryDirectory(dir=folder.parent) as tmp:
        work = Path(tmp)
        verify(work)
        plain = work / 'inputs.tar'
        root = work / 'restored'
        root.mkdir(mode=0o700)
        # Do not extract or use any plaintext until GnuPG authenticates the whole stream.
        with subprocess.Popen(command + ['--output', str(plain), '--decrypt'],
                              stdin=subprocess.PIPE) as proc:
            with proc.stdin:
                for part in sorted((HERE / 'raw').glob('inputs.tar.gpg.[0-9][0-9][0-9]')):
                    with part.open('rb') as f:
                        shutil.copyfileobj(f, proc.stdin)
            require(proc.wait() == 0, 'GPG failed')
        with tarfile.open(plain, 'r:') as archive:
            for entry in archive:
                require(entry.isdir() or entry.isfile(), 'links and devices disallowed')
                archive.extract(entry, root, filter='data')
        with (root / 'index/sources.csv').open(newline='') as f:
            sources = list(csv.DictReader(f))
        files = {p.relative_to(root / 'inputs').as_posix() for p in
                 (root / 'inputs').rglob('*') if p.is_file()}
        require(len(files) == len(sources) == EXPECTED['archives'], 'source count')
        require(files == {r['source'] for r in sources}, 'source list')
        for row in sources:
            require(sha(root / 'inputs' / row['source']) == row['sha256'], row['archive'])
        root.rename(folder)
        print(f'Restored and verified {len(files)} original uploads.')


if __name__ == '__main__':
    os.umask(0o077)
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('output', type=Path)
    cli.add_argument('--passphrase-file', type=Path, help='Local private file, never commit it')
    args = cli.parse_args()
    restore(args.output.resolve(), args.passphrase_file)
