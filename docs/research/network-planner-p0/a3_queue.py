"""Audit queue estimates against simulated backlog after each report.

Read only feature snapshots. Never feed simulated ground truth to a sender.
"""
import csv
from pathlib import Path
import sys


def audit(samples):
    result = dict(reports=0, high=0, apparent_low=0, low_but_high=0,
                  empty_low=0, empty_low_but_high=0, pair_low=0, pair_low_but_high=0)
    last_low = False
    for sample in samples:
        empty = int(sample['recv_Bps']) == 0
        low = int(sample['queue_us']) <= 16_666
        high = int(sample['true_queue_us']) >= 60_000
        result['reports'] += 1
        result['high'] += high
        result['apparent_low'] += low
        result['low_but_high'] += low and high
        result['empty_low'] += low and empty
        result['empty_low_but_high'] += low and empty and high
        pair = last_low and low and not empty
        result['pair_low'] += pair
        result['pair_low_but_high'] += pair and high
        last_low = low and not empty
    return result


def main(root, index):
    with index.open() as src:
        names = {r['world_hash']: r['cell'] for r in csv.DictReader(src)}
    writer = csv.DictWriter(sys.stdout, fieldnames=['world_hash', 'cell', *audit([])],
                            lineterminator='\n')
    writer.writeheader()
    for path in sorted(root.glob('*/features.csv')):
        world = path.parent.name
        with path.open() as stream:
            writer.writerow(dict(world_hash=world, cell=names[world],
                                 **audit(csv.DictReader(stream))))


if __name__ == '__main__':
    main(Path(sys.argv[1]), Path(sys.argv[2]))
