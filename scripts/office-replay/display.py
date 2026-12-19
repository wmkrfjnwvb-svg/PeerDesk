"""Re-sample only locally shown frames. Never infer a panel refresh rate."""
from simulate import p95


def latest(ready_us, hz):
    """At each refresh take the most recent completion. Never count repeats."""
    if hz < 1:
        raise ValueError("invalid refresh")
    last = None
    count = 0
    slots = {}
    for t in ready_us:
        if t < 0 or (last is not None and t < last):
            raise ValueError("unordered completions")
        last = t
        slot = (t * hz + 999_999) // 1_000_000
        slots[slot] = t
        count += 1
    return dict(hz=hz, inputs=count, visible=len(slots), coalesced=count-len(slots),
                wait95_ms=p95((k*1_000_000/hz - t)/1000 for k, t in slots.items()))


def main():
    from pathlib import Path
    from simulate import recordings, table
    import sys
    root = Path(sys.argv[1])
    rows = []
    for meta, events in recordings(root/'events.csv.gz'):
        if meta[1] == 'Controller':
            times = [v[0] for k, v in events if k == 'V' and v[2]]
            for hz in (15, 25, 30, 60):
                rows.append(dict(seed=meta[0], **latest(times, hz)))
    table(root/'display.csv', rows)
    print('display scenarios', len(rows))


if __name__ == '__main__':
    main()
