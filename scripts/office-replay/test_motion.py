import unittest
from motion import distribution, presentations, Frame, paired, segments, timing, windows


class Evaluation(unittest.TestCase):
    def test_window_boundaries(self):
        self.assertIsNone(windows([], 0, 999960)['win_min'])
        self.assertEqual(windows([], 0, 1000000)['win_lt25_pct'], 100)
        # Starts 0,1,2,3 contain 25,24,24,25 events.
        w = windows(list(range(0, 25000, 1000)) + [1000002], 0, 1000003)
        self.assertEqual((w['win_min'], w['win_max'], w['win25_30_pct']), (24,25,50))

    def test_deadline_and_gaps(self):
        frames = {s: Frame(t, 40., 1, 10.) for s,t in
                  [(0,10), (20,31), (50,60), (90,100)]}
        fresh, stats = timing(frames, 0, 100, 10)
        self.assertEqual(list(fresh), [0,50])
        self.assertEqual(stats['max_gap_ms'], .05)
        self.assertEqual(stats['in_segment'], 3)
        self.assertEqual(timing({}, 0, 100, 10)[1]['max_gap_ms'], .1)

    def test_late_but_visible_changes_fill_a_gap_without_counting_as_timely(self):
        frames = {i * 40_000: Frame(i * 40_000 + 20_000, 35., 1, 1.)
                  for i in range(25)}
        frames[400_000] = Frame(435_000, 35., 1, 1.)
        _, stats = timing(frames, 0, 1_000_000, 20_000)
        self.assertEqual((stats['win_min'], stats['visible_win_min']), (24, 25))
        self.assertEqual((stats['max_gap_ms'], stats['visible_max_gap_ms']), (80, 55))
        self.assertEqual(stats['visible_win25_30_pct'], 100)
        self.assertEqual(stats['visible_fps'], 25)
        self.assertIsNone(timing({}, 0, 500_000, 20_000)[1]['visible_win_min'])

    def test_pair(self):
        a = {0: Frame(4, 8., 4, 100.), 1: Frame(5, 30., 8, 10.)}
        b = {1: Frame(6, 35., 0, None)}
        result = paired(a,b,3)
        self.assertEqual(result['a_db_mean'], 30)
        self.assertAlmostEqual(result['common_pct'], 100/3)
        self.assertIsNone(result['a_edge_mse90'])
        with self.assertRaises(ValueError):
            paired(a, {1:a[0]}, 3)

    def test_action_groups(self):
        labels = ['Scrolling', 'Dragging', 'Idle', 'Dragging', 'Maximizing', 'Minimizing']
        runs = [r[1] for r in segments([(x,i,i+1) for i,x in enumerate(labels)]) if r[0]=='run']
        self.assertEqual(runs, ['1-2','4-4','5-6'])

    def test_same_refresh_only_shows_last_ready_frame(self):
        rows = [(10, 0, 1, 28.), (16666, 1, 2, 29.), (16667, 2, 3, 30.)]
        self.assertEqual(list(presentations(rows, 60)),
                         [(16667, 1, 2, 29.), (33334, 2, 3, 30.)])
        self.assertEqual(list(presentations(rows, 0)), rows)

    def test_display_phase_changes_collisions_and_keeps_exact_boundaries(self):
        rows = [(4_999, 0, 1, 20.), (5_000, 2, 2, 30.), (5_001, 3, 3, 35.)]
        self.assertEqual(list(presentations(rows, 100)), [(10_000, 3, 3, 35.)])
        self.assertEqual(list(presentations(rows, 100, 1, 2)),
                         [(5_000, 2, 2, 30.), (15_000, 3, 3, 35.)])
        self.assertEqual(list(presentations(rows, 60, 0, 16)), list(presentations(rows, 60)))
        self.assertEqual(list(presentations(rows, 60, 1, 2)), [(8_334, 3, 3, 35.)])
        with self.assertRaises(ValueError):
            list(presentations(rows, 0, 1, 2))

    def test_unpaired_tail_is_visible_even_with_perfect_common_frames(self):
        a = {1: Frame(10, 40., 3, .1)}
        b = {1: a[1], 2: Frame(120_000, 16., 2, 100.), 3: Frame(130_000, 17., 0, None)}
        self.assertEqual(paired(a, b, 3)['b_db10'], 40.)
        self.assertEqual(distribution(b), dict(db10=16., db50=17., edge_count=2, edge_mse90=100.))
        self.assertIsNone(distribution({})['db50'])

    def test_duplicate_times_and_exact_vsync(self):
        rows = [(0, 0, 1, 28.), (50000, 1, 2, 29.), (50000, 2, 10, 30.)]
        self.assertEqual(list(presentations(rows, 60)), [rows[0], rows[2]])
        self.assertEqual(list(presentations(rows, 0)), [rows[0], rows[2]])

    def test_rolling_window_with_nonzero_start_and_late_end(self):
        start, end = 100, 1000108
        ticks = [100, 103, 104, 1000100, 1000102, 1000107]
        counts = [sum(t <= x < t + 1000000 for x in ticks)
                  for t in range(start, end - 1000000 + 1)]
        got = windows(ticks, start, end)
        self.assertEqual((got['win_min'], got['win_max']), (min(counts), max(counts)))
