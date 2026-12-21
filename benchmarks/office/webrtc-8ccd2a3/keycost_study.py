"""Same office actions, two upgrade strategies, including the next 32 marker tasks."""
from pathlib import Path
import sys
sys.path.insert(0,str(Path(__file__).resolve().parent))
import feedback_bits as f
import more_markers as more
ARMS={'F1':f.ARMS['F1'],'K':("keycost-24","677f03cc46c6b9b965f01fcdcee37834ff75b285")}
if __name__=="__main__":
    if "--extension" not in sys.argv:
        f.run(ARMS,"keycost")
    more.run(ARMS,"keycost-extra","coalesce-32")
