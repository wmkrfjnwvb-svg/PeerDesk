"""Negative controls for the W18 regression check, without having to run the codec."""
import contextlib
import io
import runpy
import unittest
from pathlib import Path

gate = runpy.run_path(str(Path(__file__).with_name("check-office-w18.py")))
world = gate["WORLD_HASH"]


def trace(*, late=False, dip=False, picture=48):
    count = 2435
    out = io.StringIO()
    print("world_hash,seed,session,screen,source,event,at_us,frame_id,"
          "captured_source,captured_us,luma_psnr_db", file=out)
    frame = 0
    for i in range(count):
        time = i * 33333
        prefix = f"{world},18,1,1,{i+1}"
        print(f"{prefix},source,{time},NA,NA,NA,NA", file=out)
        if late and 100 <= i < 105:
            continue
        quality = 35.99 if dip and i == 600 else picture
        if late and i == 110:
            # One additional refinement to retain the minimum display count.
            frame += 1
            print(f"{prefix},shown,{time+500},{frame},{i+1},{time},{quality}", file=out)
        delay = 2000 if late and i == 105 else 1000
        frame += 1
        print(f"{prefix},shown,{time+delay},{frame},{i+1},{time},{quality}", file=out)
    print(f"{prefix},end,{count*33333},NA,NA,NA,NA", file=out)
    out.seek(0)
    return out


class GateTests(unittest.TestCase):
    def check(self, *, freezes=0, **kwargs):
        count = 2435
        phases = [dict(world_hash=world, duration_us=33333, frames_shown=1,
                       freezes=0, session_bad=0) for _ in range(28)]
        phases[-1].update(duration_us=(count - 27)*33333,
                          frames_shown=count - 27 - (4 if kwargs.get("late") else 0),
                          freezes=freezes)
        with contextlib.redirect_stdout(io.StringIO()):
            return gate["verify"](phases, trace(**kwargs))

    def test_good_control_and_visual_regressions(self):
        self.assertTrue(self.check())
        self.assertFalse(self.check(dip=True))
        self.assertFalse(self.check(picture=47.32))
        self.assertFalse(self.check(freezes=1))

    def test_one_long_wait_fails_even_with_fast_captures(self):
        self.assertFalse(self.check(late=True))

    def test_missing_pixels_are_not_success(self):
        with self.assertRaises(ValueError):
            self.check(picture="NaN")


if __name__ == "__main__":
    unittest.main()
