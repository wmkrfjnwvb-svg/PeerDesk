"""Matched first NACK timing study. Reuse C without repeating it."""
from pathlib import Path
import sys
sys.path.insert(0,str(Path(__file__).resolve().parent))
import shared_path as s
ARMS={"C":s.ARMS["C"],"O":("order-24","ac9749e8fa9269460825f692e87ac95655f7cb40")}
if __name__=="__main__":
    s.run(ARMS,"order")
