"""Jitter and action-duration sensitivity of two short switch sequences."""
import argparse
from pathlib import Path

from worlds import MIXED, render


def write(out):
    out.mkdir(parents=True, exist_ok=False)
    for i in (1, 2, 3, 6, 7):
        width, height, service, link = MIXED[i-1]
        for j, duration in enumerate((12, 9, 15)):
            switch = [('maximizing', duration), ('minimizing', duration)]
            phases = [('idle', 120), ('scrolling', 60), ('dragging', 30), *switch,
                      ('idle', 30), ('typing', 30), ('scrolling', 30), ('dragging', 30), *switch, ('idle', 240)]
            name = f'mix{i}-{duration}'
            (out/f'{name}.world').write_text(render(name, 5717 + j*41 + i, service, link, width, height, phases))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('out', type=Path)
    write(parser.parse_args().out)
