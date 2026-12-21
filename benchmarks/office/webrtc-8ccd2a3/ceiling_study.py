"""Keep a matched control for a single sender-side probe setting."""
import sys
from pathlib import Path
sys.path.insert(0,str(Path(__file__).resolve().parent))
import probe_gaps
from order_study import s, ARMS
CEILING=dict(O=ARMS['O'],Cap=('ceiling-24','04b64b44174b95cbed7f69563ad97006261237e8'))
if __name__=='__main__':
    s.run(CEILING,'ceiling')
    probe_gaps.run(CEILING,'ceiling-probes.tsv')
