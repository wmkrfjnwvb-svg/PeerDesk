"""Numeric samples per deduplicated, timestamped session log. Side 0 sends, 1 receives.
Measured rates reflect application demand, not available link capacity. No smoothing.
No session identifiers, topology, absolute timestamps, or original strings in series.csv.gz.
"""
import csv, gzip, io, os, re
from collections import Counter
from datetime import datetime
from ingest import logs, ROOT, table, require
TX=re.compile(r'发送 帧 (\d+) 关键帧 \d+ 画面 (\d+) kbps 线上 (\d+) kbps 目标 (\d+) kbps 帧率上限 \d+ 编码 (\d+) ms.*? RTT (\d+) ms')
RX=re.compile(r'接收 帧 (\d+) 画面 (\d+) kbps 最长间隔 (\d+) ms .*? RTT (\d+) ms')
def main():
    os.umask(0o077)
    ids=[];seen=set();stats=Counter()
    tmp=ROOT/'series.tmp'
    with gzip.GzipFile(filename='',fileobj=tmp.open('wb'),mode='wb',mtime=0) as gz, io.TextIOWrapper(gz,newline='') as f:
        out=csv.writer(f,lineterminator='\n')
        out.writerow('series,elapsed_ms,side,frames,video_kbps,wire_kbps,target_kbps,encode_ms,rtt_ms,gap_ms'.split(','))
        for row,data in logs():
            if not row['role']:stats['mixed']+=1;continue
            key=row['device'],row['utc'],row['role']
            require(key not in seen);seen.add(key)
            side=int(row['role']=='controller')
            start=last=None
            count=0
            for line in data.splitlines():
                if b'stats: ' not in line:continue
                text=line.decode('utf8','replace')
                value=text.split('stats: ',1)[1]
                if not value.startswith(('发送 帧 ','接收 帧 ')):continue
                if value.startswith('接收')!=bool(side):stats['opposite']+=1;continue
                m=(RX if side else TX).match(value)
                require(m and re.fullmatch(r'\d{4}-\d\d-\d\d \d\d:\d\d:\d\d\.\d{3}Z',text[:24]))
                ts=datetime.strptime(text[:24],'%Y-%m-%d %H:%M:%S.%fZ')
                if start is None:start=ts
                elapsed=round((ts-start).total_seconds()*1000)
                vals=list(map(int,m.groups()))
                if side:
                    frames,video,gap,rtt=vals
                    vals=[frames,video,'','','',rtt,gap]
                else:vals.append('')
                if last is not None and elapsed<=last:stats['non_increasing']+=1;continue
                last=elapsed
                out.writerow([len(ids)+1,elapsed,side,*vals])
                count+=1
            if count:
                ids.append(dict(series=len(ids)+1,log=row['id'],side=side,n=count,elapsed_ms=last))
                stats['samples',side]+=count;stats['series',side]+=1
            else:stats['empty']+=1
    tmp.replace(ROOT/'series.csv.gz')
    table('series_private.csv',ids)
    print(stats)
if __name__=='__main__':main()
