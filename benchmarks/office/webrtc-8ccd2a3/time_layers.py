"""Real marker and text measurements. Separate comparison from population results."""
import sys
from pathlib import Path
sys.path.insert(0,str(Path(__file__).resolve().parent))
import feedback_bits as f
ARMS={"F1":f.ARMS["F1"],"T0":("ddfresh-24","4e7a7e3e2719c5d1e2243937295b377d94f03cef"),"T01":("temporal-24","18d107188b21c84562e051c1183cbc61677db35a")}
if __name__=="__main__":
    f.run(ARMS,"layers")
