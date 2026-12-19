"""Validate coverage before accepting a baseline. Optionally compare to a frozen run."""
import csv
import hashlib
import json
import sys
from collections import Counter
from pathlib import Path


def require(ok, what):
    if not ok:
        raise ValueError(what)


def check(root):
    def read(name):
        with (root / (name+'.csv')).open() as f:
            return list(csv.DictReader(f))

    index = [r for r in read('index') if r['first'] == '1']
    seeds = {r['id'] for r in index if r['kind'] == 'pdsr'}
    sessions, paths, display = map(read, ('sessions', 'paths', 'display'))
    hosts = {s['seed'] for s in sessions if s['role'] == 'Host'}
    peers = {s['seed'] for s in sessions if s['role'] == 'Controller'}
    require(hosts and peers and hosts | peers == seeds and len(sessions) == len(seeds),
            'missing role or recording')
    require(all(s['complete'] == '1' for s in sessions), 'partial recording')
    expected = [(h, p) for h in hosts for p in ('access', 'transit', 'slow_decode')]
    expected.extend((p, f'decode_{hz}') for p in peers for hz in (25, 30, 60))
    require(Counter((r['seed'], r['profile']) for r in paths) == Counter(expected),
            'path coverage differs')
    for r in paths:
        if r['seed'] in hosts:
            require(sum(int(r[k]) for k in ('decoded','access_drop','transit_drop','wait_key'))
                    == int(r['total']), 'unaccounted frame')
    require(Counter((r['seed'], int(r['hz'])) for r in display) ==
            Counter((p,hz) for p in peers for hz in (15,25,30,60)), 'display coverage differs')
    require(all(int(r['inputs']) == int(r['visible'])+int(r['coalesced']) for r in display),
            'display accounting')
    gov = read('gov')
    require(Counter((r['seed'],r['mode']) for r in gov) ==
            Counter((h,m) for h in hosts for m in ('old','raw','guard')), 'governor coverage')
    for name, origin in [('seconds','series_private'), ('isolated','mixed_private')]:
        require(Counter((r['series'], int(r['assumed_mbps'])) for r in read(name)) ==
                Counter((s['series'],mb) for s in read(origin) for mb in (8,25)), name)
    result = dict(archives=len(read('sources')), hosts=len(hosts), controllers=len(peers),
                  excluded_parts=sum(r['kind']=='part' for r in index),
                  frames=sum(int(r['frames']) for r in sessions),
                  views=sum(int(r['views']) for r in sessions),
                  stage_rows=len(read('remote')), paths=len(paths), display=len(display),
                  governors=len(gov), series=len(read('seconds'))//2, isolated=len(read('isolated'))//2)
    files = ['index','sources','sessions','paths','display','seconds','isolated','gov','remote']
    result['sha256'] = {k:hashlib.sha256((root/(k+'.csv')).read_bytes()).hexdigest() for k in files}
    return result


def main():
    root = Path(sys.argv[1])
    result = check(root)
    print({k:v for k,v in result.items() if k != 'sha256'})
    (root/'summary.json').write_text(json.dumps(result, indent=2, sort_keys=True)+'\n')
    if len(sys.argv) > 2:
        frozen = json.loads(Path(sys.argv[2]).read_text())
        changed = [k for k,v in result['sha256'].items() if frozen['sha256'].get(k) != v]
        require(frozen == result, f'baseline mismatch, inspect {changed}')
        print('baseline matched')


if __name__ == '__main__':
    main()
