"""Compare bounded scanout with the matching F1 sources at the same refresh phases."""
from pathlib import Path
import sys
sys.path.insert(0, str(Path(__file__).resolve().parent))
import feedback_bits as f
import more_markers as more

ARMS = {'F1':f.ARMS['F1'], 'U':('duo-24', '818ce7808dc9435142781aabd0fc72078b866ac2')}

if __name__ == "__main__":
    f.run(ARMS, "duo")
    f.run(ARMS, "duo-repeat", f.q.ROOT/"duo-repeat-pair")
    more.run(ARMS, "duo-extra", "coalesce-32")
