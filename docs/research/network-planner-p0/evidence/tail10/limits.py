"""仅做固定覆盖帧和其余时间戳下的离线分解。不能预测调度策略的因果收益。"""
import csv
import gzip
from pathlib import Path
from collections import Counter
with gzip.open(Path(__file__).with_name('tails.csv.gz'), 'rt') as f:
    rows = list(csv.DictReader(f))
assert len(rows)==4021
for name, group in [('all', rows)]+[(g,[r for r in rows if r['group']==g]) for g in sorted({r['group'] for r in rows})]:
    limits = Counter()
    covers = Counter()
    for r in group:
        src,cap,send,arr,shown = (int(r[k+'_us']) for k in ('source','captured','send','arrival','shown'))
        assert src<=cap<=send<=arr<=shown and shown-src==int(r['wait_us'])
        covers[(r['case'],r['frame'])]+=1
        for reason,cost in [('pre_capture',cap-src),('to_send',send-src),('to_arrival',arr-src),('post_capture',shown-cap)]:
            if cost>1000000:
                limits[reason]+=1
        if cap-src>1000000:
            limits['prior' if int(r['prior_attempts']) else 'none']+=1
            if int(r['timeouts']):
                limits['timeout']+=1
    print(name,len(group),len(covers),dict(limits),sum(n for _,n in covers.most_common(10)))
