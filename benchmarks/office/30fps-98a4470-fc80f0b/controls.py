"""Generate the paired 1080p office control matrix. Uses only actions both commits support."""
import sys
from pathlib import Path

# Sequence in seconds, with one foreground change after continuous motion.
PHASES = [('idle', 1), ('scrolling', 2), ('dragging', 2),
          ("switching", .5), ("idle", 2.5)]
# (at us, Mbps or unlimited, base RTT us, one-way jitter us, loss per mille)
CLEAN = [(0, None, 0, 0, 0)]
LAN = [(0, 100, 6400, 800, 0)]
CROSS = [(0, 25, 36000, 3000, 0)]
CASES = {
    'instant': (CLEAN, 0, 0),
    'unlimited': (CLEAN, 7000, 0),
    'gigabit': ([(0, 1000, 1000, 0, 0)], 7000, 0),
    'lan': (LAN, 7000, 0),
    'rtt': ([(0, 100, 36000, 800, 0)], 7000, 0),
    'rate': ([(0, 25, 6400, 800, 0)], 7000, 0),
    'cross': (CROSS, 7000, 0),
    'loss': ([(0, 25, 36000, 3000, 10)], 7000, 0),
    'slow-encode': (LAN, 45000, 0),
    'slow-decode': (LAN, 7000, 45000),
    'step': ([(t, rate, 18000, 1500, 0)
              for t, rate in [(0, 40), (1500000, 6), (3500000, 40)]], 7000, 0),
    'switch': ([(0, 100, 6400, 800, 0), (1500000, 6, 60000, 5000, 10),
                (3500000, 100, 6400, 800, 0)], 7000, 0),
}


def generate(directory):
    directory.mkdir(parents=True, exist_ok=False)
    for fps in (30, 60):
        for case, (links, enc, dec) in CASES.items():
            name = f'office-{fps}-{case}'
            rows = ['world 1', f'name {name}', 'width 1920', 'height 1080',
                    f'fps {fps}', 'codec h264', 'byte_model default']
            if enc:
                rows += [f'encode_time openh264-office/{enc}']
            if dec:
                rows += [f'decode_time fixed/{dec}']
            rows += ['rng_layout 1', 'seed 97', 'estimator frame-v1', 'profile stable',
                     'policy office', 'start_bps 1000000', 'max_bps 30000000', 'pacing 0',
                     'fec rs', 'start_probe 1', 'probe_ids 1', f'phases {len(PHASES)}']
            rows += [f'phase.{i} action={act} frames={int(seconds * fps)}'
                     for i, (act, seconds) in enumerate(PHASES)]
            rows += [f'links {len(links)}']
            for i, (t, rate, rtt, jitter, loss) in enumerate(links):
                bps = '-' if rate is None else str(rate * 1000000)
                rows += [f'link.{i} at={t} delay_us={rtt // 2} jitter_us={jitter} '
                         f'fifo_jitter=1 batch_us=0 loss_permille={loss} rate_bps={bps} '
                         'max_queue_us=200000 up=1 spikes=- doze=- busy=-']
            (directory / (name + '.world')).write_text('\n'.join(rows) + '\n', encoding='utf-8')


if __name__ == '__main__':
    generate(Path(sys.argv[1]))
