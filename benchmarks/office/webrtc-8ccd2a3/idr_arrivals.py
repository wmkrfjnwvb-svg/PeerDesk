"""Audit single-stream PeerDesk H.264 input to the decoder, without running a peer.

python3 -IB idr_arrivals.py coalesce-24 history-24 complete-24
python3 -IB idr_arrivals.py --table events coalesce-logs coalesce-extend-logs

Accepts sealed raw directories and their multipart export directories (cat, zstd).
Only reads evidence. All event times are in native simulation world microseconds,
including the handshake. Never mix these with elapsed times from accepted.tsv.
A late first observed sequence is not proof of a network loss or NAL contents.
PacketInfos describe decoder input, not pixel delivery. An output is a decoded
callback, never a claim of presentation. The single-stream sender is PT96,
non-interleaved with no B frames. PT97 and repeated restored observations are
NOT additional original packets. Do not sum a replicate into a baseline.
Frame IDs are exact on decoded callbacks only. In a gap, bracket_inference
requires every intervening accepted frame to have one transmitted timestamp.
Bounds count timestamps on both sides. A sole candidate Key inside a wider
range does not establish that it was sent. Unmapped keys are not negatives.
"""
import argparse
from collections import Counter, defaultdict
import csv
import hashlib
import io
import json
from pathlib import Path
import re
import subprocess
import sys
import tarfile

USED = ('WEBRTC.lock', 'input.world', 'accepted.tsv', 'wire.tsv', 'playout.tsv', 'rtc.tsv')
SHA = re.compile('[0-9a-f]{64}')


def require(ok, why):
    if not ok:
        raise ValueError(why)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def read_export(root, index):
    # Verify compressed parts before streaming. Do not extract any member to disk.
    paths = []
    total = hashlib.sha256()
    for i, part in enumerate(index['parts'], 1):
        name = f'logs.tar.zst.part{i:06d}'
        require(part['name'] == name, 'unexpected part name')
        path = root / name
        data = path.read_bytes()
        require(len(data) == part['bytes'] and digest(data) == part['sha256'], name)
        total.update(data)
        paths.append(path)
    require(paths and total.hexdigest() == index['sha256'] ==
            (root / 'READY').read_text().strip(), 'unsealed export')
    # Each part is a segment of one stream, not an independent zstd frame.
    files = {}
    with subprocess.Popen(['cat', *(p.resolve() for p in paths)], stdout=subprocess.PIPE) as pack, \
         subprocess.Popen(['zstd', '-dc'], stdin=pack.stdout, stdout=subprocess.PIPE) as unpack:
        pack.stdout.close()
        with tarfile.open(fileobj=unpack.stdout, mode='r|') as archive:
            for member in archive:
                bits = Path(member.name).parts
                if not member.isfile() or not bits:
                    continue
                top = len(bits) <= 2 and bits[-1] in ('manifest.json', 'seal.json')
                run = (len(bits) in (3, 4) and bits[-3] == 'runs' and
                       bits[-1] in (*USED, 'receipt.json'))
                if top or run:
                    require(bits not in files, 'duplicated tar member')
                    files[bits] = archive.extractfile(member).read()
        while unpack.stdout.read(1 << 20):
            pass
        require(unpack.wait() == pack.wait() == 0, 'archive decompression failed')
    # Some exports include the trial folder, others start directly at ./runs.
    prefix, = [k[:-1] for k in files if k[-1] == 'seal.json']
    return lambda path: files[(*prefix, *path.split('/'))]


def table(data):
    return csv.DictReader(io.StringIO(data.decode('utf-8')), delimiter='\t')


def evidence(root):
    index = json.loads((root / 'manifest.json').read_bytes())
    if 'parts' in index:
        read = read_export(root, index)
    else:
        read = lambda path: (root / path).read_bytes()
    raw = read('manifest.json')
    seal = digest(raw)
    require(json.loads(read('seal.json'))['sha256'] == seal, 'manifest seal')
    manifest = json.loads(raw)
    keys = manifest['keys']
    require(keys and len(keys) == len(set(keys)) and all(SHA.fullmatch(k) for k in keys),
            'manifest task IDs')
    identity = dict(revision=manifest['revision'], binary=manifest['binary'], seal=seal)
    for key in keys:
        prefix = f'runs/{key}/'
        raw = read(prefix + 'receipt.json')
        receipt = json.loads(raw)
        task = receipt['task']
        argv = receipt['argv']
        run = Path(argv[argv.index('--out') + 1]).parents[2].name
        canonical = json.dumps(task, sort_keys=True, ensure_ascii=False, separators=(',', ':'))
        require(digest(canonical.encode()) == key and receipt['seal'] == seal
                and receipt['exit'] == 0 and not receipt['error'], f'{key}: receipt')
        data = {file: read(prefix + file) for file in USED}
        for file, blob in data.items():
            require(digest(blob) == receipt['files'][file], f'{key}: altered {file}')
        require(manifest['lock'] == digest(data['WEBRTC.lock']) and
                task['world'] == digest(data['input.world']), f'{key}: world or SDK')
        world = re.search(rb'^name (.+)$', data['input.world'], re.M).group(1).decode()
        yield dict(run=run, **identity, key=key, mode=task['mode'], route=task['route'],
                   world=world, receipt_sha256=digest(raw)), data


def fields(value):
    return dict(item.split('=', 1) for item in value.split() if '=' in item)


def wire(data):
    # A wire-log PT96/seq observation can come from a restored RTX. Associate
    # RTX separately by OSN + timestamp; never assign OSN to unseen copies.
    sent, first, rtx, nacks = {}, {}, {}, defaultdict(list)
    groups = defaultdict(list)
    stream = set()
    for row in table(data):
        value = row['value']
        if not value.startswith(('sim_wire=tx ', 'sim_wire=rx ', 'sim_wire=nack_tx ')):
            continue
        w = fields(value)
        at = int(row['world_us'])
        tx = w['sim_wire'] == 'tx'
        require(at == int(w['observed_us']) and row['host'] == ('true' if tx else 'false'),
                'wire event clock or direction')
        ssrc = int(w['ssrc'])
        if w['sim_wire'] == 'nack_tx':
            for seq in w['ids'].split(','):
                nacks[ssrc, int(seq)].append(at)
            continue
        if int(w['payload']) == 0 or int(w['pad']):
            continue
        seq, stamp = int(w['seq']), int(w['rtp'])
        if w['pt'] == '97' and not tx and w['osn'] != '-':
            key = stamp, int(w['osn'])
            require(key in sent and sent[key][0] <= at and
                    sent[key][1] + 2 == int(w['payload']), 'unmatched RTX payload')
            rtx[key] = min(rtx.get(key, at), at)
        if w['pt'] != '96':
            continue
        stream.add(ssrc)
        key = stamp, seq
        if tx:
            require(key not in sent, 'reused media RTP timestamp and sequence')
            sent[key] = (at, int(w['payload']), int(w['marker']))
            groups[stamp].append(seq)
        else:
            require(key in sent and sent[key][0] <= at and
                    sent[key][1:] == (int(w['payload']), int(w['marker'])),
                    'receive precedes send or payload/marker mismatch')
            first[key] = min(first.get(key, at), at)
    require(len(stream) == 1 and first.keys() <= sent.keys(), 'expected one PT96 stream')
    ssrc, = stream
    return ssrc, sent, first, rtx, nacks, groups


def decoder(data):
    calls, offsets, outputs = {}, set(), {}
    rejected = 0
    for r in table(data['playout.tsv']):
        if r['event'] != 'decode':
            continue
        p = fields(r['value'])
        ts = int(p['sim_playout'])
        require(ts not in calls, 'ambiguous decoder call')
        offset = int(p['decode_in_us']) - int(r['world_us'])
        offsets.add(offset)
        packets = int(p['packet_infos'])
        lo = hi = None
        if packets and packets == int(p['packet_valid']):
            lo, hi = int(p['rx_first_us']) - offset, int(p['rx_last_us']) - offset
            require(lo <= hi <= int(r['world_us']), 'decoder clock')
        calls[ts] = int(r['world_us']), int(p['decode_status']), packets, lo, hi
    for r in table(data['rtc.tsv']):
        if r['event'] == 'stats' and r['value'] == 'sim_decode_rejected=1':
            rejected += 1
        if r['event'] != 'decoded':
            continue
        x = fields(r['value'])
        ts, fid = int(x['rtp']), int(x['frame'])
        at = int(r['world_us'])
        require(ts in calls and calls[ts][1] == 0 and calls[ts][0] <= at and
                ts not in outputs and r['host'] == 'false', 'output mapping')
        outputs[ts] = (fid, at)
    require(len(offsets) == 1 and rejected == sum(c[1] < 0 for c in calls.values()),
            'inconsistent rejection count or decoder clock')
    return calls, outputs


def map_frames(stamps, outputs, accepted):
    # Do not shift all IDs after a skipped sender packet. For an unrendered
    # timestamp use two known neighbours only when both gaps are the same size.
    marks = [(i, outputs[t][0]) for i, t in enumerate(stamps) if t in outputs]
    require(len(marks) == len(outputs) and all(fid in accepted for _, fid in marks)
            and all(a[1] < b[1] for a, b in zip(marks, marks[1:])), 'ambiguous frame order')
    result = {stamps[i]: (fid, 'callback', fid, fid) for i, fid in marks}
    for (i, left), (j, right) in zip(marks, marks[1:]):
        require(j - i <= right - left, 'extra transmitted timestamps inside callback gap')
        for h in range(i + 1, j):
            low, high = left + h - i, right - (j - h)
            result[stamps[h]] = ((low, 'bracket_inference', low, high) if low == high
                                 else (None, 'bounded_only', low, high))
    return result


def inspect(info, data):
    accepted = {}
    for r in table(data['accepted.tsv']):
        require(int(r['frame']) == len(accepted) + 1, 'accepted frame order')
        accepted[int(r['frame'])] = r
    ssrc, sent, first, rtx, nacks, groups = wire(data['wire.tsv'])
    calls, outputs = decoder(data)
    stamps = list(groups)
    require(calls.keys() <= groups.keys(), 'decoder input without transmitted RTP')
    ids = map_frames(stamps, outputs, accepted)
    events = []
    for i, stamp in enumerate(stamps):
        fid, mapping, lower, upper = ids.get(stamp, (None, 'unmapped', None, None))
        ac = accepted.get(fid, {})
        at, status, count, lo, hi = calls.get(stamp, (None,) * 5)
        failed = status is not None and status < 0
        if ac.get('class') != 'Key' and not failed:
            continue
        seqs = groups[stamp]
        head, last = seqs[0], seqs[-1]
        start = sent[stamp, head][0]
        previous = stamps[i - 1] if i else None
        before = groups[previous][-1] if i else None
        prev_at = first.get((previous, before))
        prev_ok = (bool(i) and sent[previous, before][2] == 1 and (before + 1) % 65536 == head
                   and prev_at is not None and at is not None and prev_at < at)
        complete_tx = (len(seqs) > 1 and all(seq == (head + j) % 65536
                       and sent[stamp, seq][2] == (j == len(seqs) - 1)
                       for j, seq in enumerate(seqs)))
        # The receiver can log the same PT96 packet twice. Only first observations
        # matter, and a wire-visible RTX copy must not predate the claimed gap.
        head_rx = first.get((stamp, head))
        copy_rx = rtx.get((stamp, head))
        others = [first.get((stamp, s)) for s in seqs[1:]]
        ready = max(others) if others and None not in others else None
        proof = (complete_tx and ready is not None and
                 head_rx is not None and (copy_rx is None or copy_rx >= head_rx))
        late_head = proof and head_rx > ready
        early = (late_head and failed and prev_ok and ready <= at < head_rx and
                 count == len(seqs) - 1 and (lo, hi) == (min(others), ready))
        waited = (late_head and status == 0 and at >= head_rx and
                  count == len(seqs) and (lo, hi) == (min(others), head_rx))
        if early:
            event = 'rejected_before_head'
        elif failed:
            event = 'other_rejection'
        elif waited and stamp in outputs:
            event = 'late_head_complete_output'
        elif late_head:
            event = 'late_head_other'
        elif at is None:
            event = 'no_decode_call'
        elif not prev_ok and i:
            event = 'check_previous_tail'
        else:
            event = 'other_key'
        prior = next((outputs[t] for t in reversed(stamps[:i]) if t in outputs), None)
        later = next((outputs[t] for t in stamps[i+1:] if t in outputs), None)
        after = outputs.get(stamp, later)
        prev_id, prev_out = prior or (None, None)
        next_id, next_out = after or (None, None)
        if failed:
            require((not prior or prev_out <= at) and (not after or at <= next_out),
                    'callback order does not bracket rejection')
        gap = next_out - prev_out if prior and after else None
        candidates = None if lower is None else ','.join(
            str(k) for k in range(lower, upper + 1) if accepted[k]['class'] == 'Key')
        events.append(dict(**info, event=event, frame=fid, frame_basis=mapping,
                           min_frame=lower, max_frame=upper, candidate_keys=candidates,
                           frame_class=ac.get('class'), size=ac.get('size'),
                           au_bytes=ac.get('au_bytes'), ssrc=ssrc, rtp=stamp,
                           previous_tail_seq=before, previous_tail_rx_us=prev_at,
                           previous_tail_confirmed=int(prev_ok),
                           head_seq=head, last_seq=last, original_packets=len(seqs),
                           contiguous_with_marker=int(complete_tx), head_bytes=sent[stamp, head][1],
                           head_tx_us=start, head_rx_us=head_rx, head_rtx_rx_us=copy_rx,
                           first_head_nack_us=next((n for n in nacks[ssrc, head] if start <= n), None),
                           rest_ready_us=ready, decode_entry_us=at, decode_status=status,
                           packet_infos=count, input_first_us=lo, input_last_us=hi,
                           head_minus_decode_us=head_rx-at if at is not None and head_rx is not None else None,
                           prior_output_frame=prev_id, prior_output_us=prev_out,
                           output_at_or_after_frame=next_id, output_at_or_after_us=next_out,
                           output_class=accepted.get(next_id, {}).get('class'),
                           output_gap_us=gap, skipped_ids=next_id-prev_id-1 if gap is not None else None))
    counts = Counter(r['event'] for r in events)
    keys = sum(a['class'] == 'Key' for a in accepted.values())
    mapped = sum(r['frame_class'] == 'Key' for r in events)
    return dict(tasks=1, accepted_keys=keys, mapped_keys=mapped, unmapped_keys=keys-mapped,
                decode_calls=len(calls), negative_calls=sum(c[1] < 0 for c in calls.values()),
                rejected_before_head=counts['rejected_before_head'],
                other_rejections=counts['other_rejection'],
                late_head_complete_output=counts['late_head_complete_output'],
                late_head_other=counts['late_head_other']), events


def main():
    cli = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    cli.add_argument('dirs', nargs='+', type=Path, help='raw trial or multipart export directory')
    cli.add_argument('--table', choices=('summary', 'tasks', 'events', 'keys'), default='summary',
                     help='events shows rejections and last-to-arrive heads; keys includes all mapped keys')
    args = cli.parse_args()
    results, seals, schema = [], set(), None
    for root in args.dirs:
        totals = Counter()
        for info, data in evidence(root):
            try:
                stats, events = inspect(info, data)
            except (ValueError, KeyError) as e:
                raise ValueError(f"{root}/{info['key']}: {e}") from e
            totals.update(stats)
            if args.table == 'tasks':
                results.append(dict(**info, **stats))
            elif args.table in ('events', 'keys'):
                if events:
                    schema = events[0]
                results.extend(r for r in events if args.table == 'keys' or
                               r['event'].startswith(('rejected_', 'other_rejection', 'late_head_')))
        require(info['seal'] not in seals, 'duplicate trial seal')
        seals.add(info['seal'])
        if args.table == 'summary':
            results.append(dict(run=info['run'], revision=info['revision'], seal=info['seal'], **totals))
    if results or schema:
        writer = csv.DictWriter(sys.stdout, fieldnames=results[0] if results else schema,
                                delimiter='\t', lineterminator='\n')
        writer.writeheader()
        for row in results:
            writer.writerow({k: 'NA' if v is None else v for k, v in row.items()})


if __name__ == '__main__':
    main()
