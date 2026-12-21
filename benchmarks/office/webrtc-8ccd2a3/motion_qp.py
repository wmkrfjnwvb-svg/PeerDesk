"""Three software H.264 plans on one RTC build. Compare each trial to the matching F1."""
from pathlib import Path
import sys
sys.path.insert(0, str(Path(__file__).resolve().parent))
import feedback_bits as f
import more_markers as more

ARMS={'F1': f.ARMS['F1'], 'D': ('detail-24', '73ea7c7558281b11bcf5306a5913cddcef3c272d'),
      'E': ('damped-24', 'ef8a80726516059b308d6493bd6fb08ba004bc87')}

if __name__ == "__main__":
    f.run(ARMS, "motion-qp")
    repeated={k:v for k,v in ARMS.items() if k!='D'}
    f.run(repeated,"motion-qp-repeat",f.q.ROOT/"damped-repeat-pair")
    more.run(repeated,"motion-qp-extra","coalesce-32")
