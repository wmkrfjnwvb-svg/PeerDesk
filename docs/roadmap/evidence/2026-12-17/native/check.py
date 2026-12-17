"""核对原预览路径与在尺寸切换时启用 Main 的两份记录。"""
from pathlib import Path
import csv
import gzip
import runpy
from bisect import bisect_left
ROOT = Path(__file__).resolve().parents[1]
PAIR = runpy.run_path(str(ROOT.parents[3] / 'scripts/paired_input.py'))
quant = runpy.run_path(str(ROOT / 'wake' / 'age.py'))['percentiles']

def data(name, file):
    p = ROOT / ('wake' if name == 'original' else 'native')
    if file == 'result':
        with (p / f'{name}.csv').open() as stream:
            return list(csv.DictReader(stream))
    with gzip.open(p / f'{name}-{file}.csv.gz', 'rt') as stream:
        return list(csv.DictReader(stream))

def screen(name):
    session, = data(name, 'result')
    key = (session['world_hash'], int(session['seed']), session['session'], 'single')
    f = data(name, 'frames')
    starts = [int(r['captured_us']) for r in f]
    shown = [int(r['shown_us']) for r in f]
    assert starts == sorted(set(starts)) and shown == sorted(set(shown))
    ticks = [int(r['at_us']) for r in data(name, 'opportunities') if r['source_changed'] == 'true']
    assert ticks == list(range(0, 2160 * 2777, 2777))
    waits = [shown[i] - t if i < len(starts) else None for t in ticks for i in [bisect_left(starts, t)]]
    print(name, '间隔', quant([y - x for x, y in zip(shown, shown[1:])]), '采集至显示', quant([x - y for x, y in zip(shown, starts, strict=True)]))
    tail = [r for r in f if int(r['captured_us']) >= 3000000]
    costs = [sum((int(r[k]) for r in tail)) for k in ['payload_bytes', 'budget_bytes', 'media_bytes', 'parity_bytes', 'retry_bytes']]
    print(name, len(f), len(tail), costs, round(costs[0] / costs[1], 6))
    return (key, f, waits)

def main():
    k, a, waits = screen('original')
    for v in ('base', 'renew'):
        key, b, new = screen(v)
        assert k == key and a[:7] == b[:7]
        print(PAIR['summarize'](key, list(zip(waits[1:], new[1:], strict=True))))
        for field in ('captured_us', 'qp', 'payload_bytes', 'shown_us', 'luma_psnr_db'):
            print(field, next(((x['frame_id'], x[field], y[field]) for x, y in zip(a, b) if x[field] != y[field]), None))
        match = {r['captured_us']: r for r in a}
        pairs = [(match[r['captured_us']], r) for r in b if r['captured_us'] in match]
        print(len(pairs), '同拍更晚', sum((int(r['shown_us']) < int(s['shown_us']) for r, s in pairs)), '同拍亮度下降', sum((float(r['luma_psnr_db']) > float(s['luma_psnr_db']) for r, s in pairs)))
if __name__ == '__main__':
    main()
