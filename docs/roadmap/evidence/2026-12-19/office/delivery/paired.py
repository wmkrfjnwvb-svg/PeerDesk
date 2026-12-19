"""Compare only identical fixed-payload replays. Write aggregate, identifier-free results."""
import argparse
import csv
from pathlib import Path
from statistics import fmean


def read(path):
    with path.open(encoding='utf-8', newline='') as f:
        return list(csv.DictReader(f))


def service(folder, case):
    # Only compare frames processed in both variants. A change in admission
    # can merge several inputs, so decode row numbers need not match.
    by_origin = {}
    frames = read(folder / f's{case}.frames')
    stages = read(folder / f's{case}.stage.csv')
    for f, stage in zip(frames, stages, strict=True):
        if f['id'] != stage['id'] or f['orig'] in by_origin:
            raise ValueError('ambiguous frame identity')
        if stage['decode_done_us']:
            elapsed = int(stage['decode_done_us']) - int(stage['decode_start_us'])
            by_origin[f['orig']] = (f['size'], f['task'], elapsed)
    return by_origin


def compare(root, baseline, candidate):
    for group, links, runs, size in [
            ('latest', 'fast local mobile slow spike reorder', [None], 7),
            ('repeat', 'fast local mobile slow spike reorder', [701, 123, 457, 1109, 1721, 2129], 7),
            ('older', 'envelope mobile', [None], 38)]:
        for link in links.split():
            pairs = []
            for seed in runs:
                def source(tag):
                    if group == 'latest':
                        return root / (tag+'select') / f'live-{link}-batch'
                    if group == 'repeat':
                        return root / 'replicas' / f'held{seed}-{link}-{tag}'
                    return root / 'prior' / f'{link}-{tag}'

                old, new = [read(source(tag)/'summary.csv') for tag in (baseline, candidate)]
                fields = ('case', 'mode', 'src_sha', 'seed', 'fps', 'fifo', 'total', 'active', 'link',
                          'rate_bps', 'delay_us', 'jitter_us', 'loss_permille', 'max_queue_us')
                if len(old) != size or len(new) != size:
                    raise ValueError(f'{group} {link}: incomplete run')
                for run in (old, new):
                    if (len({r['src_sha'] for r in run}) != size or
                            {int(r['case']) for r in run} != set(range(1, size+1)) or
                            any(r['mode'] != 'live' for r in run)):
                        raise ValueError(f'{group} {link}: duplicate or incorrect replay mode')
                for a, b in zip(old, new):
                    if any(a[key] != b[key] for key in fields) or a['link'] != link:
                        raise ValueError(f'{group} {link}: unmatched inputs')
                    if seed is not None and int(a['seed']) != seed:
                        raise ValueError(f'{group} {link}: wrong seed')
                    left, right = [service(source(tag), int(a['case'])) for tag in (baseline, candidate)]
                    common = left.keys() & right.keys()
                    if not common or any(left[i] != right[i] for i in common):
                        raise ValueError(f'{group} {link}: service or payload differs')
                    pairs.append((a, b))

            out = dict(group=group, link=link, pairs=len(pairs),
                       input_frames=sum(int(a['total']) for a, _ in pairs))
            for key in ('unreleased', 'unshown', 'present', 'timely', 'late', 'wire', 'retrans'):
                for name, idx in [('burst', 0), ('candidate', 1)]:
                    out[f'{name}_{key}'] = sum(int(pair[idx][key]) for pair in pairs)
            for key in ('request95', 'request99', 'gate95', 'flight95'):
                delta = [float(b[key])-float(a[key]) for a, b in pairs]
                out[key+'_mean_delta_ms'] = round(fmean(delta), 4)
                out[key+'_worst_delta_ms'] = round(max(delta), 4)
                out[key+'_slower'] = sum(x > 0 for x in delta)
            yield out


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('root', type=Path)
    parser.add_argument('baseline')
    parser.add_argument('candidate')
    parser.add_argument('out', type=Path)
    args = parser.parse_args()
    comparisons = list(compare(args.root, args.baseline, args.candidate))
    with args.out.open('x', newline='', encoding='utf-8') as f:
        writer = csv.DictWriter(f, fieldnames=list(comparisons[0]), lineterminator='\n')
        writer.writeheader()
        writer.writerows(comparisons)
