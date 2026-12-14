"""种子 5 切窗首轮干预后的第二处分歧。丢包验证与单包实验相同。"""
from pathlib import Path
import sys

from line_waits import current, read, save, waits
from one_datagram import verify


def inspect(folder, key, spec):
    base = folder / 's5-cut'
    replay = folder / key
    received = verify(base, replay, key, spec)
    wire, shown, _, _ = current(replay)
    before, _, _, _ = current(base)
    if spec != '-':
        at = int(spec.split(',')[2])
        if [p for p in before if p[1] <= at] != [p for p in wire if p[1] <= at]:
            raise ValueError('干预之前的出队顺序不符')
    frames = {r['frame_id']: r for r in read(replay / 'frames.csv')}
    actions = [int(x['at_us']) for x in read(replay / 'opportunities.csv')
               if x['source_changed'] == 'true']
    peak, start, capture, display, frame = max(waits(actions, shown))
    return dict(restored=key, arrived_us=received,
                f383_wait_us=int(frames['383']['shown_us']) - int(frames['383']['captured_us']),
                f384=frames['384']['verdict'], f385=frames['385']['verdict'],
                settled_us=frames['385']['settled_us'],
                keyframes=' '.join(i for i, r in frames.items() if r['key'] == 'true'),
                max_us=peak, start_us=start, capture_us=capture, display_us=display, frame=frame,
                sent_B=sum(p[3] for p in wire), retries=sum(p[2] == 'rtx' for p in wire))


if __name__ == '__main__':
    trials = [('empty', '-'), ('f542', '1,0,23620000,56'), ('r3827', '0,1,23466328,1092')]
    save(Path(sys.argv[2]), [inspect(Path(sys.argv[1]), k, spec) for k, spec in trials])
