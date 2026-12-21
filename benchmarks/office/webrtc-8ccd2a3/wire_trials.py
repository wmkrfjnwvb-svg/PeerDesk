"""Offline matched attribution. Compare sealed trials only, never add to baseline."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import transport_trials as t
from transport_trials import q

ARMS = {
    "R": ("wire-24", "db9336a8c6d973efd9c8c4cd6ed67392dcb1d153"),
    "S": ("protect-24", "0c576ca69b2c03b892ddcd283a69e4d73b9bfb56"),
    "T": ("share-24", "2ae68fd700e9ee5a8b26da413b592487d703995c"),
}

if __name__=="__main__":
    t.ARMS.update(ARMS)
    t.run(q.ROOT, "wire-trials.tsv", list(ARMS), *q.roster_and_seal())
