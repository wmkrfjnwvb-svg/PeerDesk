import io
import unittest
from office_events import events, FIELDS, write


class OfficeEvents(unittest.TestCase):
    def test_multiple_events_ignore_unknown_fields_and_content(self):
        data = ('2026-11-28 01:02:03.456Z info peerdesk::stats: 决定 office_delivery_pace '
                'frame=59 dispatch_bps=12500000 flight_bytes=0 address=private\n'
                '2026-11-28 01:02:03.458Z info peerdesk::stats: office_hw_output '
                'frame=60 input_frame=59 input_at_us=Some(10312) key=false '
                'planned=49 asked=42 slice_qp=None bytes=6932\n'
                '2026-11-28 01:02:03.460Z info peerdesk::stats: other free text\n').encode()
        a, b = list(events(data))
        self.assertEqual((a['frame'], b['input_frame'], b['frame']), (59, 59, 60))
        self.assertEqual((a['elapsed_ms'], b['elapsed_ms'], b['incomplete']), (0, 2, 0))
        self.assertEqual((b['input_at_us'], b['key'], b['slice_qp']), (10312, 0, ''))
        out = io.StringIO()
        write([({'id': 'L0001'}, data)], out)
        for s in ('address', 'private', 'free text', '2026-11'):
            self.assertNotIn(s, out.getvalue())

    def test_damaged_and_ambiguous_fields(self):
        data = b'info stats: office_motion_step frame=10 frame=20 bytes=oops fit=999999999999999999999\n'
        r, = events(data)
        self.assertEqual((r['frame'], r['bytes'], r['fit'], r['elapsed_ms'], r['incomplete']),
                         ('', '', '', '', 1))

    def test_all_current_event_schemas(self):
        for name, fields in FIELDS.items():
            msg = '2026-11-28 01:02:03.456Z stats: ' + name + ' '
            msg += ' '.join(f'{key}=42' for key in fields.split())
            r, = events(msg.encode())
            self.assertEqual((r['event'], r['incomplete']), (name, 0))
