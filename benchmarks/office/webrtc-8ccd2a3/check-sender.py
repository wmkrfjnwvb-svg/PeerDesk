"""Run isolated WebRTC sender tests in a prepared Linux simulation build."""
from pathlib import Path
import shutil,sys,os,subprocess,tempfile
sys.path.insert(0,'scripts/webrtc')
import build
v=Path(__file__).resolve().parent
src=Path(sys.argv[1]).resolve()
out=Path(sys.argv[2])
assert (src/out/'args.gn').is_file()
assert not out.is_absolute()
assert build.invoke(src,'git','rev-parse','HEAD',output=True)==build.REV
build.invoke(src,'git','diff','--exit-code','--quiet','HEAD','--','.')
def gen(label):
    build.invoke(src,'gn','gen',str(out),'--script-executable='+sys.executable,'--root-target='+label)
with build.receiver_experiment(src):
    with tempfile.TemporaryDirectory(prefix='pd_sender_',dir=src) as name:
        project=Path(name)
        for f in ['BUILD.gn','loss_test.cc','pacer_test.cc']:
            shutil.copyfile(v/'sender-check'/f,project/f)
        label='//'+project.name+':checks'
        try:
            gen(label)
            build.invoke(src,'ninja','-C',str(out),'-j2',label[2:])
            build.invoke(src,str(src/out/'checks'))
        finally:
            gen(build.GN_LABEL)
build.invoke(src,'git','diff','--exit-code','--quiet','HEAD','--','.')
