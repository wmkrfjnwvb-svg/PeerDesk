"""Private, local-only import. Python 3.12. Never extract paths supplied by an archive."""
import csv, gzip, hashlib, io, os, re, stat, tarfile, zipfile
from collections import Counter
from datetime import datetime, timezone
from pathlib import Path
ROOT=Path(os.environ["PEER_REPLAY_DIR"]).resolve()
SRC=Path(os.environ["PEER_REPLAY_INPUT"]).resolve()
M=1024**2
def require(ok):
    if not ok: raise ValueError("archive limits or unexpected member")
def archives():
    files=sorted(f for f in [*SRC.glob('*'), *SRC.glob('*/*')] if f.name.endswith(('.zip','.tar.gz')))
    require(0<len(files)<=128)
    for i,f in enumerate(files,1):
        require(f.resolve().is_relative_to(SRC) and not f.is_symlink() and f.stat().st_size<64*M)
        yield f'A{i:02}',f
def members(f):
    iszip=f.suffix=='.zip'
    layered=0
    with (zipfile.ZipFile(f) if iszip else tarfile.open(f,'r|gz')) as a:
        for j,m in enumerate(a.infolist() if iszip else a,1):
            require(j<5000)
            if iszip:
                if m.is_dir():continue
                require(stat.S_IFMT(m.external_attr>>16) in (0,stat.S_IFREG))
                name,size=m.filename,m.file_size
            else:
                if m.isdir():continue
                require(m.isfile() and not m.issparse())
                name,size=m.name,m.size
            layered+=size
            require(0<=size<=32*M and layered<=128*M and len(name)<=240 and not name.startswith('/') and '..' not in name.split('/') and '\\' not in name)
            if name.endswith('.DS_Store'):continue
            require(name.endswith(('.pdsr','.log','.log.gz','.pdsr.gz','.pdsr.part')))
            with (a.open(m) if iszip else a.extractfile(m)) as s:
                if name.endswith('.gz'):
                    with gzip.GzipFile(fileobj=s) as g:data=g.read(32*M+1)
                else:data=s.read(32*M+1)
            require(len(data)<=32*M)
            yield j,name.split('/')[-1].removesuffix('.gz'),data
def metadata(name,data,devices):
    match=re.fullmatch(r'(?:([a-f0-9]{16})-(?:lag-)?)?(\d{8}T\d{6}Z)-(?:[0-9a-f]{8}-)?(host|controller)(?:-\d+)?\..*',name)
    if match:
        key,t,role=match.groups()
        dev=devices.setdefault(key,f'D{len(devices)+1:02}') if key else ''
        dt=datetime.strptime(t,'%Y%m%dT%H%M%SZ')
    else:
        require(name in ['peerdesk.1.log','peerdesk.log','terminal-audit.log'])
        dev,role='',''
        dt=datetime.fromtimestamp(int(data[:13])/1000,timezone.utc) if data[:13].isdigit() else datetime.strptime(data[:19].decode(),'%Y-%m-%d %H:%M:%S')
    return dt.date().isoformat(),dt.strftime('%Y-%m-%dT%H:%M:%SZ'),dev,role
def table(file,rows):
    with (ROOT/(file+'.tmp')).open('w',newline='') as out:
        w=csv.DictWriter(out,fieldnames=rows[0].keys())
        w.writeheader();w.writerows(rows)
    (ROOT/(file+'.tmp')).replace(ROOT/file)
def main():
    os.umask(0o077)
    (ROOT/'pdsr').mkdir(exist_ok=True)
    rows=[];sources=[];devices={};seen={};counts=Counter();total=written=0
    for archive,f in archives():
        with f.open('rb') as s:h=hashlib.file_digest(s,'sha256').hexdigest()
        sources.append(dict(archive=archive,sha256=h,source=str(f.relative_to(SRC))))
        for member,name,data in members(f):
            total+=len(data);require(total<2048*M)
            kind=name.split('.')[-1]
            date,utc,device,role=metadata(name,data,devices)
            sha256=hashlib.sha256(data).hexdigest()
            key=kind,sha256
            first=int(key not in seen)
            if first:
                counts[kind]+=1
                seen[key]=dict(log='L',pdsr='P',part='T')[kind]+f'{counts[kind]:04}'
            ident=seen[key]
            path=f'pdsr/{ident}.pdsr' if kind=='pdsr' else ''
            if first and path:
                written+=len(data);require(written<=1024*M)
                p=ROOT/path
                if p.exists():require(p.is_file() and not p.is_symlink() and p.read_bytes()==data)
                else:
                    with p.open('xb') as sink:sink.write(data)
            rows.append(dict(kind=kind,id=ident,date=date,utc=utc,device=device,role=role,sha256=sha256,bytes=len(data),archive=archive,member=member,first=first,path=path))
    table('sources.csv',sources);table('index.csv',rows)
    print(len(sources),Counter(r['kind'] for r in rows),counts,written)
def logs():
    with (ROOT/'index.csv').open() as src:
        loc={(r['archive'],int(r['member'])):r for r in csv.DictReader(src) if r['kind']=='log' and r['first']=='1'}
    for aid,f in archives():
        for j,name,data in members(f):
            if (aid,j) in loc:
                row=loc.pop((aid,j))
                require(hashlib.sha256(data).hexdigest()==row['sha256'])
                yield row,data
    require(not loc)
if __name__=='__main__':main()
