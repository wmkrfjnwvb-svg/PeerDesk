"""Generate an offline 10x interaction-event timeline from the verified marker ledger."""
from pathlib import Path
import csv,json,sys
def encode(folder):
    keys='action_id kind issued_us injected_us accepted_us decoded_us picked_us visible_us frame scale qp au_bytes budget_bytes status'.split()
    buf={}
    with (folder/'action-chain.tsv').open() as stream:
        for r in csv.DictReader(stream,delimiter='\t'):
            if r['trial']!='primary' or r['mode']!='marker':continue
            label='.'.join(r[k] for k in ['version','family','route','phase'])
            a=buf.setdefault(label,dict(budget=int(r['deadline_us']),key=r['key'][:8],rows=[]))
            row=[None if r[k]=='NA' else r[k] if k in ('kind','status') else int(r[k]) for k in keys]
            if len(a['rows'])+1!=row[0] or (row[7] is None)!=(row[13] not in ('timely','late')):
                raise ValueError(label)
            a['rows'].append(row)
    if len(buf)!=512:raise ValueError(len(buf))
    return json.dumps(buf,ensure_ascii=True,separators=(',',':'))
if __name__=='__main__':
    source=Path(__file__).with_name('slow_view.html')
    Path(sys.argv[2]).write_text(source.read_text().replace('/*DATA*/',encode(Path(sys.argv[1]))))
