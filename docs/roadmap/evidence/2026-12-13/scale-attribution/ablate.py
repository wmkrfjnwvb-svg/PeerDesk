"""只对实验导出副本删去一个决策入口。原断言和运行参数保持不变。"""
import sys
from hashlib import sha256

text = sys.stdin.read()
if sha256(text.encode()).hexdigest() != "8e86c0f1bfdb7baa1c28f0f5b9d1ee5c857209cd227d2625d645b760abc33188":
    raise ValueError("输入必须为 acafbeb 的 crates/core/src/media.rs")
if sys.argv[1] == "permit":
    old = """let scale_permille = self
            .scale_rate(now)
            .map_or(before, |rate| self.scale.decide(now, rate, key_pending));"""
    new = """let scale_permille = self.scale.decide(now, self.rate_bps(), key_pending);"""
elif sys.argv[1] == "cap":
    old = """            self.scale
                .confirm_pixels(bps, sent.plus(self.cfg.policy.rate_stale_after_us));"""
    new = """            if self.scale.permille() != 1000 {
                eprintln!("scale,grant,{},{},{},{},{}", now.micros(), self.last_frame,
                    self.last_key, bps, sent.micros());
            }"""
else:
    raise ValueError("实验只接受 permit 或 cap")
assert text.count(old) == 1
text = text.replace(old, new)

# cap 臂保留逐调用只读证据。输出只在导出的复验程序中存在，运行时不切换策略。
if sys.argv[1] == "cap":
    old = """        let scale_permille = self
            .scale_rate(now)
            .map_or(before, |rate| self.scale.decide(now, rate, key_pending));"""
    new = """        let budget = self.scale_rate(now);
        let scale_permille = budget.map_or(before, |rate| self.scale.decide(now, rate, key_pending));
        if before != 1000 {
            let sample = self.network.frame_observation();
            let service = self.network.delivered_on_frame(self.last_key, now, self.cfg.policy.rate_stale_after_us);
            eprintln!("scale,start,{},{},{},{},{},{},{},{},{},{:?},{},{},{}", now.micros(),
                self.last_frame, self.last_key, key_pending, self.rate_bps(), budget.unwrap_or(0),
                sample.map_or(0, |r| r.frame), sample.map_or(0, |r| r.sent_at.micros()),
                sample.map_or(0, |r| r.bps), sample.map(|r| r.kind), service.unwrap_or(0),
                before, scale_permille);
        }"""
    assert text.count(old) == 1
    text = text.replace(old, new)
    old = """            self.refresh.restore = true;
            self.event("编码分辨率升回原尺寸：画面停下了，后台送原尺寸关键帧".to_owned());"""
    new = """            eprintln!("scale,idle,{},{},{},{}", now.micros(), self.last_frame, self.last_key, self.rate_bps());
""" + old
    assert text.count(old) == 1
    text = text.replace(old, new)

sys.stdout.write(text)
