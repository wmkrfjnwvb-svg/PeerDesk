"""RTP probe padding and repeated packet delivery, matched to the F1 roster."""
import sys
from pathlib import Path
sys.path.insert(0,str(Path(__file__).resolve().parent))
import feedback_bits as f
ARMS={"F1":f.ARMS["F1"],"I0":("idle-24","2920761794a007af56c8707cfe634b56a58bec31"),"U0":("unique-24","4eb07c3f91db28b0a28cad3aa9f831fa1ffa620a")}
ARMS["U1"]=("history-24","135309a1249741ca83c0dca910678d2a328c88af")
if __name__=="__main__":
    f.run(ARMS,"continuity")
