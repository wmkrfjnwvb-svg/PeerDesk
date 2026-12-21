"""Compare only the same keys and the same phases at a fixed unchanged gate."""
import sys
from pathlib import Path
sys.path.insert(0,str(Path(__file__).resolve().parent))
import feedback_bits as f
ARMS={"F1":f.ARMS["F1"],"M":("effective-24","3f935939bd95b4d1259e2665c6744048d2385448")}
if __name__=='__main__':
    if '--repeat-only' not in sys.argv:
        f.run(ARMS,"fit")
    f.run(ARMS,"fit-repeat",f.q.ROOT/'fit-repeat-pair')
    if '--repeat-only' not in sys.argv:
        import more_markers as more
        more.run(ARMS,"fit-extra","coalesce-32")
