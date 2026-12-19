"""Deterministic animation inputs. No session identifiers, captures or recorded pixels."""
import argparse
from pathlib import Path

ORDERS = [
    (6, 9, 12, 15, 18),
    (18, 15, 12, 9, 6),
    (12, 6, 18, 9, 15),
    (9, 18, 6, 15, 12),
    (15, 9, 18, 12, 6),
    (6, 18, 9, 15, 12),
]
LAN = (100, 3200, 800, 0)
WAN = (25, 18000, 3000, 0)
SERVICE = (6986, 10984)
# Independent durations, task costs, bandwidth, propagation and jitter.
# The final entry of a link is random loss in thousandths.
EXTRA = [
    ((7, 11, 17, 13, 19), (10974, 1884), LAN),
    ((19, 14, 8, 11, 17), (9783, 11470), LAN),
    ((13, 16, 14, 10, 18), (11255, 2060), (50, 4000, 1200, 0)),
    ((10, 11, 16, 15, 19), SERVICE, (200, 4500, 700, 0)),
    ((11, 14, 17, 9, 16), (10687, 2074), WAN),
    ((17, 13, 11, 7, 18), (9783, 11470), WAN),
    ((8, 17, 13, 10, 16), (10974, 1884), (12, 22500, 4500, 7)),
    ((12, 8, 19, 14, 16), SERVICE, (40, 9500, 2300, 2)),
]

# Last independent check after choosing the budget gate. Two endpoint service
# profiles per link, with a different scene seed and different burst lengths.
VALIDATION = [
    ((9, 8, 14, 10, 11, 17), SERVICE, (95, 2800, 600, 0)),
    ((18, 16, 11, 7, 10), (11255, 2060), (95, 2800, 600, 0)),
    ((16, 20, 22, 17), (9800, 14400), (70, 5800, 900, 0)),
    ((20, 24, 17, 14), (10700, 26000), (70, 5800, 900, 0)),
    ((10, 17, 8, 19, 12), (11255, 2060), (22, 21500, 3600, 0)),
    ((9, 14, 11, 6, 16, 17), SERVICE, (22, 21500, 3600, 0)),
    ((15, 13, 19, 20), SERVICE, (35, 15000, 3700, 5)),
    ((14, 16, 17, 20), (11000, 2100), (13, 24000, 5100, 10)),
]


# Width, height, modeled encode/decode service in microseconds, link envelope.
MIXED = [
    (2240, 1400, (10974, 1884), (22, 22400, 3000, 0)),
    (2240, 1400, (11255, 2060), (25, 21735, 3000, 0)),
    (2240, 1400, (10687, 2074), (25, 24325, 3000, 0)),
    (2880, 1800, (4107, 2133), (100, 4525, 1000, 0)),
    (2880, 1800, (5186, 1945), (40, 15790, 2000, 0)),
    (2240, 1400, (9783, 11470), (25, 22150, 3000, 0)),
    (2240, 1400, (6986, 10984), (25, 17730, 3000, 0)),
]


def world(name, seed, order, service, link, warm=False):
    return render(name, seed, service, link, 1920, 1080, animation(order, warm))


def animation(order, warm):
    phases = [('idle', 120)]
    if warm:
        phases.extend([('scrolling', 162), ('idle', 60)])
    for n in order:
        phases.extend([('maximizing', n), ('minimizing', n)])
    phases.append(('idle', 180 if warm else 120))
    return phases


def render(name, seed, service, link, width, height, phases):
    mbps, delay, jitter, loss = link
    lines = [
        'world 1', f'name {name}', f'width {width}', f'height {height}', 'fps 60', 'codec h264',
        'byte_model default', f'encode_time openh264-office/{service[0]}',
        f'decode_time service/{service[1]}', 'rng_layout 1', f'seed {seed}',
        'estimator frame-v1', 'profile stable', 'policy office', 'start_bps 1000000',
        'max_bps 30000000', 'pacing 0', 'fec rs', 'start_probe 1', 'probe_ids 1',
        f'phases {len(phases)}',
    ]
    lines.extend(f'phase.{i} action={a} frames={n}' for i, (a, n) in enumerate(phases))
    lines += ['links 1', f'link.0 at=0 delay_us={delay} jitter_us={jitter} fifo_jitter=1 batch_us=0 '
              f'loss_permille={loss} rate_bps={mbps * 1000000} max_queue_us=200000 up=1 spikes=- doze=- busy=-']
    return '\n'.join(lines) + '\n'


def write(root):
    for group in ('hd', 'warm', 'cross', 'extra', 'validation', 'mixed'):
        (root / group).mkdir(parents=True, exist_ok=False)
    for i, order in enumerate(ORDERS):
        name = f'bl1-{i+1}'
        for group, path in [('hd', LAN), ('cross', WAN)]:
            (root / group / f'{name}.world').write_text(world(name, 97, order, SERVICE, path))
        (root / 'warm' / f'{name}.world').write_text(
            world(name, 133 + i * 4, (10, 12, 16, 22), SERVICE, LAN, True))
    for i, (order, service, link) in enumerate(EXTRA):
        name = f'check-{i+1}'
        (root / 'extra' / f'{name}.world').write_text(world(name, 3119 + i * 37, order, service, link))

    for i, (order, service, link) in enumerate(VALIDATION):
        name = f'hold-{i+1}'
        (root / 'validation' / f'{name}.world').write_text(world(name, 7793 + i * 101, order, service, link))

    pair = [('maximizing', 12), ('minimizing', 12)]
    phases = [('idle', 120), ('scrolling', 60), ('dragging', 30), *pair,
              ('idle', 30), ('typing', 30), ('scrolling', 30), ('dragging', 30), *pair, ('idle', 240)]
    for i, (width, height, service, link) in enumerate(MIXED, 1):
        name = f's{i}'
        (root / 'mixed' / f'{name}.world').write_text(render(name, 1, service, link, width, height, phases))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('output', type=Path)
    write(parser.parse_args().output)
