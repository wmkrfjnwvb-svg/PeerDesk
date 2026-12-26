"""对比两份 desktop_metrics --decode-log 的首处时序变化。

只检查同一世界、同一帧序列、相同解码下限。这里算的是解码就绪间隔，
实显时刻、画质和逐帧交付仍需用 replay_suite.py 核对。
"""
import argparse
import csv
import sys
from pathlib import Path


def read(path):
    with path.open(newline='') as f:
        return list(csv.DictReader(f))


def validate(rows, floor):
    if floor <= 0 or not rows:
        raise ValueError('需要正的解码下限和非空记录')
    previous = 0
    seen = set()
    for r in rows:
        frame = r['frame_id']
        queued, started, wall, charged, ready = (
            int(r[k + '_us']) for k in ('enqueued', 'started', 'wall', 'charged', 'ready'))
        if (not frame or frame in seen or not r['world_hash'] or
                not 0 <= queued <= started or started < previous or wall < 0 or
                charged != max(floor, wall) or ready != started + charged or
                r['completed'] not in ('true', 'false') or r['shown'] not in ('true', 'false') or
                (r['shown'] == 'true' and r['completed'] != 'true')):
            raise ValueError(f'帧 {frame} 的解码时钟或状态不一致')
        previous = ready
        seen.add(frame)


def verify_shown(trace, frames):
    expected = [(r['frame_id'], int(r['ready_us'])) for r in trace if r['shown'] == 'true']
    actual = [(r['frame_id'], int(r['at_us'])) for r in frames if r['event'] == 'shown']
    if expected != actual:
        raise ValueError('解码就绪与实际显示的帧号、次序或时间不一致')


def largest_gap(rows):
    visible = [r for r in rows if r['shown'] == 'true']
    return max(((int(b['ready_us']) - int(a['ready_us']), a['frame_id'] + '-' + b['frame_id'])
                for a, b in zip(visible, visible[1:])), default=(None, None), key=lambda x: x[0])


def compare(before, after, floor):
    for side in (before, after):
        validate(side, floor)
    if len({r['world_hash'] for side in (before, after) for r in side}) != 1:
        raise ValueError('不是同一个世界')
    if [r['frame_id'] for r in before] != [r['frame_id'] for r in after]:
        raise ValueError('解码序列不同，请先核对帧的来源和交付')
    # 低于下限的墙钟变化不会改变仿真时钟。仍保留原始 wall_us。
    fields = ('enqueued_us', 'started_us', 'charged_us', 'completed', 'shown')
    first = next(((a['frame_id'], k, a[k], b[k])
                  for a, b in zip(before, after) for k in fields if a[k] != b[k]),
                 (None, 'same', None, None))
    result = dict(zip(('first_frame', 'first_field', 'before_value', 'after_value'), first))
    for name, rows in [('before', before), ('after', after)]:
        gap, frames = largest_gap(rows)
        result[name + '_max_gap_us'] = gap
        result[name + '_gap_frames'] = frames
        result[name + '_over_floor'] = sum(int(r['wall_us']) > floor for r in rows)
        result[name + '_shown'] = sum(r['shown'] == 'true' for r in rows)
    return result


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('before', type=Path)
    parser.add_argument('after', type=Path)
    parser.add_argument('--floor-us', type=int, required=True)
    parser.add_argument('--frames', nargs=2, type=Path, metavar=('BEFORE', 'AFTER'),
                        help='同时核对两份 frames.csv 的逐幅显示时间和次序')
    args = parser.parse_args()
    traces = read(args.before), read(args.after)
    row = compare(*traces, args.floor_us)
    if args.frames:
        for trace, events in zip(traces, args.frames, strict=True):
            verify_shown(trace, read(events))
    writer = csv.DictWriter(sys.stdout, list(row), lineterminator='\n')
    writer.writeheader()
    writer.writerow(row)
