import unittest

from service_replay import phase


def picture(captured, shown, db):
    return {"captured_us": str(captured), "shown_us": str(shown),
            "luma_psnr_db": str(db)}


def attempt(at, change, reason):
    return {"at_us": str(at), "source_changed": str(change).lower(),
            "decision": reason}


class ServiceReplay(unittest.TestCase):
    def test_late_old_refinement_is_not_a_response_to_dragging(self):
        slots = [attempt(100, True, "in_flight"), attempt(130, True, "start")]
        pictures = [picture(99, 105, 42), picture(130, 164, 31)]
        result = phase(100, 200, slots, pictures)
        self.assertEqual(result["first_capture_us"], 130)
        self.assertEqual(result["response_us"], 64)
        self.assertEqual(result["first36_us"], "NA")

    def test_a_current_picture_at_the_end_belongs_to_the_next_phase(self):
        result = phase(0, 100, [attempt(0, True, "start")],
                       [picture(0, 100, 39), picture(40, "NA", "NA")])
        self.assertEqual(result["response_us"], "NA")
        self.assertEqual(result["first36_us"], "NA")

    def test_start_and_display_order_are_independent(self):
        slots = [attempt(100, True, "start"), attempt(130, False, "refine_service"),
                 attempt(160, False, "encoding")]
        result = phase(100, 200, slots, [picture(100, 180, 38), picture(130, 155, 36)])
        self.assertEqual(result["response_us"], 55)
        self.assertEqual(result["first36_us"], 155)
        self.assertEqual(result["first38_us"], 180)
        self.assertEqual(result["service_blocks"], 1)

    def test_missing_inputs_and_missing_scores_are_not_free_passes(self):
        result = phase(10, 70, [attempt(20, False, "start")], [picture(20, 50, 39)])
        self.assertEqual(result["response_us"], "NA")
        with self.assertRaises(ValueError):
            phase(0, 100, [attempt(0, True, "start")], [picture(0, 55, "nan")])
