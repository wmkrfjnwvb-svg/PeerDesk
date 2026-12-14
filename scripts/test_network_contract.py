"""网络职责表的冲突和越权必须阻断评审。"""
import unittest
from dataclasses import replace

from network_contract import read_contract, validate


class NetworkContractTests(unittest.TestCase):
    def setUp(self):
        self.rows = read_contract()

    def rewrite(self, name, **changes):
        return [replace(r, **changes) if r.name == name else r for r in self.rows]

    def test_repository_contract(self):
        validate(self.rows)

    def test_ack_can_cancel_a_queued_repair_before_dispatch(self):
        roles = {r.name: r for r in self.rows}
        self.assertIn('settlement', roles['Arbiter'].current)
        self.assertIn('order', roles['Pacer'].current)
        self.assertNotIn('settlement', roles['Pacer'].current)

    def test_outstanding_bytes_are_available_to_the_allocator(self):
        allocator = next(r for r in self.rows if r.name == 'Allocator')
        self.assertIn('attempts', allocator.current)
        self.assertIn('queue', allocator.previous)

    def test_receiver_processing_cost_cannot_set_the_network_rate(self):
        roles = {r.name: r for r in self.rows}
        self.assertIn('stages', roles['FrameRate'].current)
        with self.assertRaisesRegex(ValueError, '授权'):
            validate(self.rewrite('RateControl', current=('stages',)))

    def test_two_owners_cannot_publish_the_same_rate(self):
        with self.assertRaisesRegex(ValueError, '重复发布'):
            validate(self.rewrite('Repair', outputs=('target',)))

    def test_receiver_cannot_peek_at_local_pacer(self):
        with self.assertRaisesRegex(ValueError, '跨端'):
            validate(self.rewrite('Reassembly', previous=('queue',)))

    def test_scheduler_cannot_bypass_the_budget(self):
        with self.assertRaisesRegex(ValueError, '授权'):
            validate(self.rewrite('Pacer', current=('target',)))

    def test_network_cannot_turn_a_missing_fragment_into_a_capacity_sample(self):
        with self.assertRaisesRegex(ValueError, '授权'):
            validate(self.rewrite('Estimator', current=('gaps',)))

    def test_no_current_event_cycle(self):
        with self.assertRaisesRegex(ValueError, '同轮'):
            validate(self.rewrite('Allocator', current=('encoded',)))

    def test_diagnostics_cannot_become_an_input(self):
        with self.assertRaisesRegex(ValueError, '观测'):
            validate(self.rewrite('RateControl', previous=('quality',)))

    def test_reference_output_is_a_fixed_contract(self):
        with self.assertRaisesRegex(ValueError, '职责'):
            validate(self.rewrite('Reference', outputs=('another',)))

    def test_a_missing_input_cannot_be_silently_invented(self):
        with self.assertRaisesRegex(ValueError, '未定义'):
            validate(self.rewrite('Estimator', previous=('future_rate',)))
