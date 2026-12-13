"""Generate the separate startup-400 lane. No raw dataset or NumPy required."""
import argparse
import csv
import hashlib
from pathlib import Path
import subprocess
import sys

HERE = Path(__file__).resolve().parent
BANK = HERE.parent / 'crates/e2e/traces/mmsys24'
SELECTION = 'cb6cbf992e1944d3528298ba371e3b96bf99a11adee222a2f76d4bafdbcdeeda'
WORLD_DIGEST = '58bc279b48e59d8d61e8c3f4b176a7a9a168f81772f1944000a17bd374a8a370'


def read_ids(path):
    data = path.read_text(encoding='ascii')
    if hashlib.sha256(data.encode()).hexdigest() != SELECTION:
        raise ValueError('unexpected startup selection')
    return [row['case'] for row in csv.DictReader(data.splitlines())]


def verify(folder):
    digest = hashlib.sha256()
    for file in sorted(folder.glob('*.world')) + [folder / 'manifest.csv']:
        digest.update(file.name.encode() + b'\0' + hashlib.sha256(file.read_bytes()).digest())
    if digest.hexdigest() != WORLD_DIGEST:
        raise ValueError('startup world digest mismatch')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('out', type=Path, help='new directory')
    out = parser.parse_args().out
    ids = read_ids(BANK / 'start400.csv')
    subprocess.run([sys.executable, '-I', HERE / 'mmsys_worlds.py',
                    '--catalog', BANK / 'dev', '--out', out, '--cases', ','.join(ids),
                    '--workload', 'startup', '--rtt-ms', '180', '--sizes', '1440x900',
                    '--seconds', '10', '--fps', '30', '--encode-us', '150000'], check=True)
    verify(out)


if __name__ == '__main__':
    main()
