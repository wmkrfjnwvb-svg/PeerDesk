"""Shadow forecast at encoder completion. Read aligned *-frames.csv, never modify traffic.

The deadline here is capture to UI, not input to UI. Simulated feedback is
delayed an additional second after display. Missing output never trains a
forecast. The isolated baseline is elapsed time plus rolling remaining-time median, not a product policy.
"""
import argparse
from collections import deque
import csv
import heapq
from pathlib import Path
from statistics import median


class Pipeline:
    def __init__(self, feedback_us=1_000_000):
        self.feedback_us = feedback_us
        self.pending = []
        self.errors = deque(maxlen=128)
        self.last_forecasts = None
        self.history = deque(maxlen=64)
        self.encoder_clock = -1
        self.tx_free = self.rx_free = 0

    def predict(self, captured, encoded, size, rate):
        if captured < 0 or encoded < self.encoder_clock or captured > encoded or min(size, rate) <= 0:
            raise ValueError("invalid frame order, size or rate")
        self.encoder_clock = encoded
        while self.pending and self.pending[0][0] <= encoded:
            _, sample, errors = heapq.heappop(self.pending)
            self.history.append(sample)
            if errors:
                self.errors.append(errors)
        self.last_forecasts = None
        # Predicted serialization overlaps propagation. Do not add assembly
        # duration to serialization. Only the remaining decode work is serial.
        wire = (size * 8_000_000 + rate - 1) // rate
        start = max(self.tx_free, encoded)
        self.tx_free = start + wire
        if len(self.history) < 8:
            return None
        baseline, propagation, service, factor, typical = map(median, zip(*self.history))
        # Learn a robust transfer slope from pairs far enough apart in size.
        slopes = [(y - baseline) / (x - typical) for y, _, _, _, x in self.history
                  if x > typical * 2]
        basic = start + propagation + wire * factor + service
        if len(slopes) >= 8:
            factor = max(0, min(2, median(slopes)))
            propagation = max(0, baseline - service - typical * factor)
        delivery = start + propagation + wire * factor
        self.rx_free = max(delivery, self.rx_free) + service
        self.last_forecasts = (round(basic), round(self.rx_free))
        choice = 0
        if len(self.errors) >= 16:
            choice = int(sum(a - b for a, b in self.errors) > 0)
        return encoded - captured + round(baseline), self.last_forecasts[choice] - captured

    def observe(self, row):
        if row['result'] != 'shown':
            return None
        captured, encoded, shown, first, tx, assembly, decode, hand, present, size, rate = (
            int(row[k]) for k in ('captured_us', 'encoded_us', 'shown_us', 'first_packet_us',
                                  'first_send_us', 'assembly_us', 'decode_us', 'handoff_us',
                                  'present_us', 'bytes', 'link_bps'))
        if min(assembly, decode, hand, present) < 0 or shown < encoded or first < tx or first > shown or tx < encoded:
            return None
        wire = max(1, size * 8_000_000 / rate)
        # Small frames still consume bandwidth; don't infer infinite link speed
        # from a single datagram with zero first-to-last spacing.
        factor = assembly / wire if size >= 2400 else 1
        sample = (shown - encoded, first - tx, decode + hand + present, factor, wire)
        errors = tuple(abs(t - shown) for t in self.last_forecasts or ())
        heapq.heappush(self.pending, (shown + self.feedback_us, sample, errors))
        return shown - captured


def replay(rows, limit):
    model = Pipeline()
    counters = dict(total=0, missing=0, invalid=0, cold=0, scored=0, late=0,
                    median_hits=0, median_false=0, joint_hits=0, joint_false=0,
                    median_error=0, joint_error=0)
    for row in rows:
        counters['total'] += 1
        try:
            prediction = model.predict(*(int(row[k]) for k in
                                         ('captured_us', 'encoded_us', 'bytes', 'link_bps')))
            actual = model.observe(row)
        except (ValueError, TypeError):
            counters['invalid'] += 1
            continue
        if actual is None:
            counters['missing' if row['result'] != 'shown' else 'invalid'] += 1
        elif prediction is None:
            counters['cold'] += 1
        else:
            counters['scored'] += 1
            counters['late'] += actual > limit
            for mode, predicted in zip(('median', 'joint'), prediction):
                counters[mode + '_error'] += abs(predicted - actual)
                if predicted > limit:
                    counters[mode + ('_hits' if actual > limit else '_false')] += 1
    return counters


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('files', type=Path, nargs='+')
    parser.add_argument('--deadline-us', type=int, required=True)
    args = parser.parse_args()
    if args.deadline_us <= 0:
        parser.error('expected a positive deadline')
    for i, file in enumerate(args.files):
        with file.open(encoding='utf-8-sig') as f:
            result = replay(csv.DictReader(f), args.deadline_us)
        if i == 0:
            print('seed', *result, sep=',')
        print(file.stem, *result.values(), sep=',')
