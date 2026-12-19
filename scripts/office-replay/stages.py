"""Align a host's two local streams using the recording's own capture clock."""
import re
import csv
import statistics
from collections import defaultdict
from ingest import ROOT, logs, require
from simulate import recordings


def key(row):
    return tuple(row[k] for k in ('archive','device','utc','role'))


def main():
    index=defaultdict(set)
    with (ROOT/'index.csv').open() as f:
        for row in csv.DictReader(f):
            if row['kind']=='pdsr':
                index[key(row)].add(row['id'])
    pairs={}
    for row,data in logs():
        if row['role']!='host' or b'peer_stages_us=' not in data:
            continue
        group=index[key(row)]
        if len(group)!=1 or data.count(b'session_stream role=host')!=1:
            continue
        data=data.split(b"session_stream role=host",1)[1]
        names={}
        for kind in ('host','peer'):
            tokens=re.findall(kind.encode()+rb'_stages_us=([0-9a-z,/-]+)',data)
            names[kind]=[item.split(b'/') for token in tokens for item in token.split(b',')]
        pairs[next(iter(group))]=names
    count=0
    with (ROOT/'remote.csv').open('w',newline='') as out:
        writer=csv.writer(out,lineterminator='\n')
        writer.writerow(['seed','at_us','id','age_us','queue_us','service_us','assembly_us'])
        for meta,events in recordings(ROOT/'events.csv.gz'):
            name=meta[0]
            if name not in pairs:
                continue
            rows=pairs[name]
            capture={v[1]:v[0]-v[8] for k,v in events if k=='F' and v[8]}
            offsets=[int(x[2])-capture[int(x[0])] for x in rows['host']
                     if x[1]!=b'n' and int(x[0]) in capture]
            if len(offsets)<3 or max(offsets)-min(offsets)>20:
                continue
            offset=int(statistics.median(offsets))
            for x in rows['peer']:
                require(len(x)==7)
                def value(i):
                    return int(x[i]) if x[i].isdigit() else 4294967295
                writer.writerow([name,int(x[2])-offset,int(x[0]),value(6),value(4),
                                 value(5) if x[1]==b'p' else 0,value(3)])
                count+=1
    print('potential pairs',len(pairs),'aligned observations',count)


if __name__=='__main__':
    main()
