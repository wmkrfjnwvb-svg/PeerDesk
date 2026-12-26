import unittest
from pathlib import Path

import pixels

def fixture(late=0):
    body = ['ab_group=B host_ack=1', 'rtt_us=42000 delivered=76 expired=0 bad=0 bytes=13509']
    for op in range(1,73):
        add = int(op <= late or op == 72) * 10001 if late else 0
        body.append(f'sample={op},{(op-1)*173000},21000,5000,4000,{20000+add},{50000+add},99.000000')
    body.extend([f'fixture_reordered=0 max_first_response_gap_us={183001 if late else 173000}', 'test result: ok. 1 passed;'])
    return '\n'.join(body)

class Gate(unittest.TestCase):
    def test_four_over(self):
        self.assertEqual(pixels.parse(fixture(2))['p95'],50000)
        self.assertEqual(pixels.parse(fixture(3))['p95'],60001)

    def test_both_negotiate_b(self):
        for bad in ['ab_group=A host_ack=1','ab_group=B host_ack=0','']:
            with self.assertRaises(ValueError):
                pixels.parse(fixture().replace('ab_group=B host_ack=1',bad))

    def test_incomplete(self):
        for key, replacement in [('sample=2,','sample=1,'),('50000','50010'),('99.000000','nan'),('reordered=0','reordered=1'),('expired=0','expired=1'),('173000,21000','1,21000')]:
            with self.subTest(key=key),self.assertRaises(ValueError):
                pixels.parse(fixture().replace(key,replacement,1))

    def test_no_regression(self):
        a=pixels.parse(fixture())
        for source,target,reason in [('delivered=76','delivered=75','delivery'),('99.000000','98.000000','quality'),('42000','45001','rtt')]:
            self.assertIn(reason,pixels.check(a,pixels.parse(fixture().replace(source,target,1))))
        self.assertIn('gap',pixels.check(a,pixels.parse(fixture(2))))
        self.assertIn('p95',pixels.check(a,pixels.parse(fixture(3))))

    def test_branch_marks(self):
        log = 'point=10,encode_start,4,1,20\npoint=13,inline_miss,4,0,23\npoint=23,encode_start,4,0,32\npoint=30,decode_start,4,1,45'
        self.assertEqual(pixels.marks(log)[4],dict(rgb=0,tile=1,miss=1))
        with self.assertRaises(ValueError):
            pixels.marks(log.replace('inline_miss','foo'))

    def test_reverse_is_one_pair(self):
        self.assertEqual(pixels.order_for('reverse'),['c1','a1'])
        self.assertEqual(pixels.order_for('trace'),['a1','c1'])

    def test_historical_d29(self):
        import csv,gzip
        with gzip.open(pixels.RESEARCH/'evidence/t30-handoff/d29.csv.gz','rt') as fp:
            rows=list(csv.DictReader(fp))
        for name, target in [('a1',(61719,7,184817)),('c1',(61869,11,186394))]:
            run=[r for r in rows if r['run']==name]
            result=pixels.metrics(run)
            self.assertEqual((result['p95'],result['over60'],result['gap']),target)

if __name__=='__main__':
    unittest.main()
