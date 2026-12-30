"""拆分单轮 office_latency --features input-trace 的逐笔输入和回传首包。

python3 -B input_packets.py run.log > packets.csv
操作号从 1 开始，回环 Text 输入序号从 0 开始。终点为读取解码像素的
deliver 入口。首包为这幅图最早收到的视频片，可能不同于最先提交的一片。
只比较同进程单调时钟。各段分别取整，注入前后允许 1 微秒取整差。
"""

import argparse
import csv
from collections import defaultdict
from pathlib import Path
import sys

# 取图按操作号，其余按实际解码帧号。回传首包必须按视频序号（不能混用输入序号）。
FRAME_STEPS = ('dispatched', 'encode_start', 'encode_end', 'encoded_rx', 'packed')
COSTS = ('read_us', 'plan_us', 'encode_queue_us', 'encode_us', 'return_us',
         'packetize_us', 'pace_us')


def host(row, points):
    if row['video_status'] != 'matched':
        return 'missing_video'
    origin = row['offset_us']
    times = [origin + row['to_pixel_us'] - row['post_us']]
    keys = [('read', row['op'])] + [(step, row['frame']) for step in FRAME_STEPS]
    for key in keys:
        hits = points[key]
        if len(hits) != 1:
            return ('missing_' if not hits else 'ambiguous_') + key[0]
        times.append(hits[0][0])
    times.append(origin + row['to_submit_us'])
    spans = [b - a for a, b in zip(times, times[1:])]
    if spans[0] < -2 or min(spans[1:]) < 0:
        return 'host_clock'
    row.update(zip(COSTS, spans, strict=True))
    return 'matched'


def uplink(row, points):
    seq, origin = row['input_seq'], row['offset_us']
    parts = []
    for event in ('dequeued', 'submitted', 'received'):
        candidates = points['input_' + event, seq]
        if len(candidates) != 1:
            return ('missing_' if not candidates else 'ambiguous_') + event
        parts.append(candidates[0])
    (dequeued, _), (submitted, tx), (received, rx) = parts
    row.update(input_tx_seq=tx, input_rx_seq=rx)
    if tx != rx:
        return 'different_packet'
    inject = origin + row['up_us'] - received
    if not origin <= dequeued <= submitted <= received or inject < -1:
        return 'input_clock'
    row.update(dequeue_us=dequeued - origin, send_us=submitted - dequeued,
               uplink_us=received - submitted, inject_us=inject)
    return 'matched'


def video(row, points, packets):
    frame, origin = row['frame'], row['offset_us']
    if frame is None:
        return 'missing_mapping'
    submitted = points['submit', frame]
    assembled = points['assembled', frame]
    if not submitted:
        return 'missing_submit'
    if len(assembled) != 1:
        return 'ambiguous_assembly' if assembled else 'missing_assembly'
    end = assembled[0][0]
    first = min(submitted)[0]
    arrived = []
    for t, seq in submitted:
        if len(packets[seq]) != 1 or len(points['receive', seq]) > 1:
            return 'ambiguous_video_seq'
        for at, _ in points['receive', seq]:
            if at < t:
                return 'video_clock'
            if at <= end:
                arrived.append((at, seq))
    if not arrived:
        return 'missing_receive'
    arrival, seq = min(arrived)
    if not origin <= first <= arrival <= end <= origin + row['to_pixel_us'] + 1:
        return 'video_clock'
    row.update(first_video_seq=seq, to_submit_us=first - origin,
               to_packet_us=arrival - origin, to_assembled_us=end - origin,
               down_us=arrival - first, assembly_us=end - arrival,
               after_assembly_us=origin + row['to_pixel_us'] - end)
    return 'matched'


def operations(lines, count=72):
    samples, frames = {}, {}
    points, packets = defaultdict(list), defaultdict(list)
    for line in lines:
        label, _, data = line.strip().partition('=')
        if label == 'point':
            t, event, ident, value, *_ = data.split(',')
            if event in FRAME_STEPS or event in (
                    'input_dequeued', 'input_submitted', 'input_received',
                    'read', 'submit', 'assembled', 'receive'):
                key = int(value if event == 'receive' else ident)
                points[event, key].append((int(t), int(value)))
                if event == 'submit':
                    packets[int(value)].append(key)
        if label in ('mapping', 'sample'):
            raw, *fields = data.split(',')
            op = int(raw)
            target = samples if label == 'sample' else frames
            if not 1 <= op <= count or op in target:
                raise ValueError(f'操作超界或重复 {label} {op}')
            if label == 'mapping':
                frame, = map(int, fields)
                if frame in frames.values():
                    raise ValueError(f'重复像素映射 {frame}')
                frames[op] = frame
            else:
                start, up, draw, pickup, post, total = map(int, fields[:-1])
                if min(start, up, draw, pickup, post) < 0 or total - up - draw - pickup - post not in range(4):
                    raise ValueError(f'时间未闭合 {op}')
                samples[op] = dict(offset_us=start, up_us=up, draw_us=draw, pickup_us=pickup,
                                   post_us=post, to_pixel_us=total,
                                   psnr_db=fields[-1])
    for op in range(1, count + 1):
        row = dict(op=op, input_seq=op - 1, frame=frames.get(op),
                   offset_us=None, up_us=None, input_status='missing_pixel',
                   input_tx_seq=None, input_rx_seq=None, dequeue_us=None, send_us=None,
                   uplink_us=None, inject_us=None, draw_us=None, pickup_us=None, post_us=None,
                   host_status='missing_pixel', **dict.fromkeys(COSTS), video_status='missing_pixel',
                   first_video_seq=None, to_submit_us=None, to_packet_us=None,
                   to_assembled_us=None, to_pixel_us=None, psnr_db=None,
                   down_us=None, assembly_us=None, after_assembly_us=None)
        if op in samples:
            row.update(samples[op])
            row['input_status'] = uplink(row, points)
            row['video_status'] = video(row, points, packets)
            row['host_status'] = host(row, points)
        yield row


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('log', type=Path)
    args = parser.parse_args()
    rows = list(operations(args.log.read_text(encoding='utf8').splitlines()))
    out = csv.DictWriter(sys.stdout, rows[0].keys(), lineterminator='\n')
    out.writeheader()
    out.writerows(rows)
