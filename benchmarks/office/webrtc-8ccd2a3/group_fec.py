"""Compare repair span with F1, keeping identical rate and feedback policy."""
from pathlib import Path
import sys
sys.path.insert(0,str(Path(__file__).resolve().parent))
import warm_fec as w
ARMS={"F1":w.ARMS["F1"],"G1":("augroup-24","1d2e23812b007aeb4496196071a316ce55c1d9d2")}
if __name__=='__main__':
    if '--repeat-only' not in sys.argv:
        w.run(ARMS,'gspan')
    if '--first' not in sys.argv:
        w.run(ARMS,'gspan-repeat',w.q.ROOT/'gspan-repeat-pair')
