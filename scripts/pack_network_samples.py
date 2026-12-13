"""Verify the local observation pack, or reproduce it from pinned public inputs.

This tool never generates simulated link capacities. Times and units differ by source.
"""
import argparse
import csv
from datetime import datetime, time
from decimal import Decimal
import gzip
import hashlib
import io
from pathlib import Path
import re
import tarfile
import zipfile

BANK = Path(__file__).resolve().parent.parent / 'crates/e2e/traces/measurements'


def digest(file):
    sha = hashlib.sha256()
    for chunk in iter(lambda: file.read(1 << 20), b''):
        sha.update(chunk)
    return sha.hexdigest()


def check_input(path, size, sha):
    with path.open('rb') as f:
        if path.stat().st_size != int(size) or digest(f) != sha:
            raise ValueError(f'changed source: {path.name}')


def read_sources(directory):
    with (BANK / 'sources.csv').open(encoding='utf-8') as f:
        inputs = list(csv.DictReader(f))
    for item in inputs:
        check_input(directory / item['local_name'], item['bytes'], item['sha256'])
    return [directory / item['local_name'] for item in inputs]


def archive_rows(archive, name):
    with archive.open(name) as stream, io.TextIOWrapper(stream, encoding='utf-8-sig') as text:
        yield from csv.DictReader(text)


def numbered(mapping, key):
    return mapping.setdefault(key, len(mapping) + 1)


def target_x(path):
    interval = re.compile(r']\s+([\d.]+)-\s*([\d.]+)\s+sec.*?\s([\d.]+) ([KMG]?)bits/sec')
    scales = {'': -6, 'K': -3, 'M': 0, 'G': 3}
    with zipfile.ZipFile(path) as archive:
        for name in sorted(archive.namelist()):
            if name.endswith('.txt'):
                direction = 'UL' if 'uplink' in Path(name).name else 'DL'
                for line in archive.read(name).decode().splitlines():
                    match = interval.search(line)
                    if match and not line.endswith(('sender', 'receiver')):
                        start, end, value, unit = match.groups()
                        yield Path(name).stem, direction, start, end, Decimal(value).scaleb(scales[unit])


def smart_ez(paths):
    for path in paths:
        cases, tests = {}, {}
        with zipfile.ZipFile(path) as archive:
            for r in archive_rows(archive, 'data.csv'):
                yield (path.name[9:17], numbered(cases, r['case_id']), numbered(tests, r['test_id']),
                       r['tag'], r['direction'], r['iperf_protocol'], r['iperf_num_threads'],
                       r['relative_time'], r['metric_value'], r.get('iperf_lost_percent', ''))


def transition(previous, key, value):
    if value in ('', '?'):
        return ''
    changed = int(previous[key] != value) if key in previous else ''
    previous[key] = value
    return changed


def time_ms(value):
    t = time.fromisoformat(value)
    return (t.hour * 3600 + t.minute * 60 + t.second) * 1000 + t.microsecond // 1000


def rome(paths):
    progress = 'QoS_Tester_QP_Interactivity_Progress_Cur._'
    for run, path in enumerate(paths, 1):
        previous = {}
        with path.open(encoding='utf-8-sig') as f:
            for i, r in enumerate(csv.DictReader(f, delimiter=';')):
                timestamp = time_ms(r['Time'])
                if not i:
                    start = timestamp
                lte = transition(previous, 'lte', r['LTE_UE_Serving_Cell_PCI'])
                nr = transition(previous, 'nr', r['5G_NR_UE_5G_NR_Carriers_PSCell_PCI'])
                latency = r[progress + 'Round_Trip_Latency_Median_[s]']
                lost = r[progress + 'Num._Lost_Packets']
                if any(v not in ('', '?') for v in (lte, nr, latency, lost)):
                    yield (run, '4G5G' if '4G5G' in path.name else '4G', timestamp - start, lte, nr,
                           '' if latency in ('', '?') else Decimal(latency) * 1000,
                           '' if lost == '?' else lost)


def athens(archive, name):
    # The same archive contains an earlier April run. Keep the May campaign only.
    for r in archive_rows(archive, name + '.csv'):
        if r['timestamp_utc'].startswith('2026-05-'):
            yield r


def athens_rtt(path):
    targets = {}
    with zipfile.ZipFile(path) as archive:
        jitter = {(r['timestamp_utc'], r['target']): r['jitter_ms'] for r in athens(archive, 'jitter')}
        for r in athens(archive, 'latency'):
            key = r['timestamp_utc'], r['target']
            yield (key[0], numbered(targets, key[1]), r['min_ms'], r['avg_ms'], r['max_ms'],
                   r['loss_pct'], jitter[key])


def athens_rates(path):
    with zipfile.ZipFile(path) as archive:
        down = {r['timestamp_utc']: r for r in athens(archive, 'throughput_Down')}
        for up in athens(archive, 'throughput_Up'):
            t = up['timestamp_utc']
            dl = down[t]
            yield (t, up['iperf3_ul_mbps'], dl['iperf3_dl_mbps'],
                   int(bool(up['iperf3_ul_error'])), int(bool(dl['iperf3_dl_error'])),
                   up['speedtest_ul_mbps'], dl['speedtest_dl_mbps'])


def texas(path):
    with path.open() as f:
        for i, r in enumerate(csv.DictReader(f)):
            ts = datetime.fromisoformat(r['timestamp_utc'])
            if not i:
                start = ts
            yield (int((ts - start).total_seconds()), r['latency_ms'], r['jitter_ms'],
                   r['packet_loss_pct'], r['download_mbps'], r['upload_mbps'])


def members(path):
    # Bounded HTTP prefixes. Only consume complete, identified members. No filesystem extraction.
    import zstandard
    with path.open('rb') as src, zstandard.ZstdDecompressor().stream_reader(src) as z:
        with tarfile.open(fileobj=z, mode='r|') as tar:
            for m in tar:
                if m.isfile():
                    yield m.name, tar.extractfile(m)


def victoria(path):
    import json
    rates, rtts = {}, []
    for name, stream in members(path):
        run = name[-24:-5]
        if '/iperf3-' in name:
            data = json.load(stream)
            rates[run] = [(run, item['sum']['start'], item['sum']['end'], item['sum']['bits_per_second'])
                          for item in data['intervals'] if not item['sum']['omitted']]
        elif '/irtt-' in name and run in rates:
            for probe in json.load(stream)['round_trips']:
                rtts.append((run, probe['seqno'], probe['timestamps']['client']['send']['wall'],
                             probe['lost'], probe['delay'].get('rtt', '')))
            if run == '2023-09-13-02-30-00':
                break
    return rtts, [item for name in sorted({row[0] for row in rtts}) for item in rates[name]]


def brisbane(path):
    # Relative receive times only. Sequence wrap, reordered replies and gaps are possible.
    reply = re.compile(rb'^\[([\d.]+)\].*?icmp_seq=(\d+).*?time=([\d.]+) ms')
    for name, stream in members(path):
        if '/brisbane/' in name and name.endswith('10ms-1h-2025-03-20-08-00-00.txt'):
            first = None
            for line in stream:
                match = reply.search(line)
                if match:
                    arrival, seq, rtt = (v.decode('ascii') for v in match.groups())
                    now = int(Decimal(arrival) * 1_000_000)
                    if first is None:
                        first = now
                    yield now - first, seq, rtt
            return


def series(inputs):
    def files(record):
        return [p for p in inputs if p.name.startswith(record)]

    yield 'target-x', 'flow direction start_s end_s mbps', target_x(files('17453716')[0])
    yield ('smart-ez', 'experiment config flow network direction protocol threads second mbps loss_pct',
           smart_ez(files('17737767')))
    yield 'rome', 'run radio elapsed_ms lte_change nr_change rtt_ms lost_count', rome(files('6759808'))
    greece = files('20796667')[0]
    yield 'athens-rtt', 'utc probe min_ms avg_ms max_ms loss_pct jitter_ms', athens_rtt(greece)
    yield ('athens-throughput', 'utc iperf_ul_mbps iperf_dl_mbps ul_error dl_error speedtest_ul_mbps speedtest_dl_mbps',
           athens_rates(greece))
    yield 'texas', 'elapsed_s latency_ms jitter_ms loss_pct dl_mbps ul_mbps', texas(files('texas')[0])
    probes, rates = victoria(files('10020034')[0])
    yield 'victoria-rtt', 'run seq send_unix_ns lost rtt_ns', probes
    yield 'victoria-dl', 'run start_s end_s dl_bps', rates
    yield 'by-sa/brisbane', 'arrival_us seq rtt_ms', brisbane(files('15331299')[0])


def pack(inputs, folder):
    folder.mkdir(parents=True, exist_ok=False)
    (folder / 'by-sa').mkdir()
    for name, header, rows in series(inputs):
        with (folder / (name + '.csv.gz')).open('xb') as out:
            with gzip.GzipFile(filename='', mode='wb', fileobj=out, mtime=0) as compressed:
                with io.TextIOWrapper(compressed, encoding='ascii', newline='') as text:
                    writer = csv.writer(text, lineterminator='\n')
                    writer.writerow(header.split())
                    writer.writerows(rows)


def verify(folder):
    with (BANK / 'catalog.csv').open() as f:
        expected = {r['series'] + '.csv.gz': r['sha256_csv'] for r in csv.DictReader(f)}
    if set(expected) != {p.relative_to(folder).as_posix() for p in folder.rglob('*.csv.gz')}:
        raise ValueError('measurement inventory mismatch')
    for name, sha in expected.items():
        with gzip.open(folder / name, 'rb') as f:
            if digest(f) != sha:
                raise ValueError(f'changed measurement table: {name}')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--rebuild', nargs=2, type=Path, metavar=('SOURCES', 'NEW_DIR'))
    args = parser.parse_args()
    folder = BANK / 'data'
    if args.rebuild:
        raw, folder = args.rebuild
        pack(read_sources(raw), folder)
    verify(folder)
    print('Verified all measurement CSVs against catalog.csv')


if __name__ == '__main__':
    main()
