"""Matched complete-IDR experiment. Compare H26x policies with identical frame/seal inputs."""
import sys
from pathlib import Path
sys.path.insert(0,str(Path(__file__).resolve().parent))
import feedback_bits as f
ARMS={"F1":f.ARMS["F1"],"U1":("history-24","135309a1249741ca83c0dca910678d2a328c88af"),"K1":("complete-24","a13088b5532dd9ade5889befbb18407cf0cc6eac")}
if __name__=="__main__":
    f.run(ARMS,"boundary")
