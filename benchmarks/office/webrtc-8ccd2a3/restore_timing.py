"""Compare idle and renderer backlog decisions against matched receipts."""
from pathlib import Path
import sys
sys.path.insert(0,str(Path(__file__).resolve().parent))
import feedback_bits as f
ARMS={"F1":f.ARMS["F1"],"S0":("still-24","3485feb8c14a58d5e22cbae9d8319b71f1e9c7bf"),"R0":("resume-24","edf1002f6cc9c6cace5241b5eaa8d4ccf6f23698")}
if __name__=="__main__":
    f.run({k:v for k,v in ARMS.items() if k!="R0"} if "--idle" in sys.argv else ARMS,"still" if "--idle" in sys.argv else "restore")
