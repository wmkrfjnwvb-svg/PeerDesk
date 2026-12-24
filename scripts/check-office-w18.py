#!/usr/bin/env python3
"""Check the W18 full-session quality reference with an existing desktop_metrics binary."""
import argparse
import csv
from math import ceil, isfinite
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory

from frame_quality import evaluate

WORLD = Path(__file__).resolve().parents[1] / 'crates/e2e/bench/office-1223/W18.world'
WORLD_HASH = '77b10bdb21244e02'


def verify(phases, stream):
    _, same_source_dips, responses = evaluate(csv.DictReader(stream))
    if len(responses) != 1:
        raise ValueError('Expected one W18 screen and session')
    response = responses[0]
    stream.seek(0)
    events = list(csv.DictReader(stream))
    if (len(phases) != 28 or not events or events[-1]['event'] != 'end'
            or any(r['world_hash'] != WORLD_HASH for r in phases + events)
            or sum(int(r['duration_us']) for r in phases) != int(events[-1]['at_us'])):
        raise ValueError('Unexpected W18 input or incomplete timeline')
    shown = [r for r in events if r['event'] == 'shown']
    if len(shown) != sum(int(r['frames_shown']) for r in phases) or not shown:
        raise ValueError('Missing display samples')
    psnr = sorted(float(r['luma_psnr_db']) for r in shown)
    if not all(isfinite(v) for v in psnr):
        raise ValueError('Missing or invalid luma PSNR')
    delay = sorted(int(r['at_us']) - int(r['captured_us']) for r in shown)
    clear = next((int(r['at_us']) for r in shown if float(r['luma_psnr_db']) >= 38), None)
    clear_current = next((int(r['at_us']) for r in shown
                          if r['source'] == r['captured_source']
                          and float(r['luma_psnr_db']) >= 38), None)
    dips = clear is not None and any(
        int(r['at_us']) > clear and float(r['luma_psnr_db']) < 36 for r in shown)
    p10 = psnr[ceil(.10 * len(shown)) - 1]
    p50 = psnr[ceil(.50 * len(shown)) - 1]
    p95_us = delay[ceil(.95 * len(shown)) - 1]
    freezes = sum(int(r['freezes']) for r in phases)
    print(f'W18 shown={len(shown)} p10_db={p10:.6f} p50_db={p50:.6f} '
          f'first38_us={clear} current38_us={clear_current} capture_p95_us={p95_us} '
          f'freezes={freezes} dips={dips} response={response}')
    return (len(shown) >= 2431 and p10 >= 43.093155296637526
            and p50 >= 47.32829181023743 and clear is not None and clear <= 780346
            and clear_current is not None and clear_current <= 996982
            and not dips and not same_source_dips
            and response['changes'] == 2434 and response['pending'] == 0
            and response['p95_us'] <= 42635 and response['p99_us'] <= 51382
            and response['max_us'] <= 167814
            and p95_us <= 42412 and freezes == 0 and not any(int(r['session_bad']) for r in phases))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', type=Path)
    args = parser.parse_args()
    with TemporaryDirectory() as directory:
        path = Path(directory) / 'frames.csv'
        output = subprocess.check_output(
            [args.binary.resolve(), '--temporal', '--frames', path, WORLD], text=True)
        with path.open(newline='') as f:
            if not verify(list(csv.DictReader(output.splitlines())), f):
                raise SystemExit('W18 regression against 249bf7a')


if __name__ == '__main__':
    main()
