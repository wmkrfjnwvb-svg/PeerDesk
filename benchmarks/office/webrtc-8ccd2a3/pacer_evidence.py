"""Recompute paired desktop RTC telemetry after active-video-only padding."""
from pathlib import Path
import sys
sys.path.insert(0,str(Path(__file__).resolve().parent))
import feedback_bits as f
ARMS={"F1":f.ARMS["F1"],"U1":("history-24","135309a1249741ca83c0dca910678d2a328c88af"),"A1":("moving-24","4bb172f3dde82fb69d9c64a2b12452ebf8b28668")}
if __name__=="__main__":
    f.run(ARMS,"active")
