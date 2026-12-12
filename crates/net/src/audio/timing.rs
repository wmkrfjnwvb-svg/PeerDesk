//! 与 tests/audio.rs 同一音源和能量门槛。手动推进 10 ms 节拍，不用墙钟、线程调度或设备。
#![allow(clippy::unwrap_used)]

use super::*;

const TICKS: u32 = 150;

struct Replay {
    stats: AudioStats,
    energy: Vec<f64>,
    // 第 30 拍恢复交包后，消费前的队列时长。只量接收侧，不代表声卡延迟。
    resume_ms: Vec<u64>,
}

fn replay(mut input: impl FnMut(usize) -> Vec<i16>) -> Replay {
    let output = Arc::new(Recorder::default());
    let mut receiver = Receiver::new(PlaybackHandle(output.clone())).unwrap();
    let mut encoder = AudioEncoder::new(DEFAULT_BPS).unwrap();
    let mut resume_ms = Vec::new();
    let mut packets = Vec::new();
    for seq in 0..TICKS {
        let now = u64::from(seq) * 10_000;
        let frame = encoder
            .encode(&input(usize::try_from(seq).unwrap() * FRAME))
            .unwrap();
        packets.push(
            AudioPacket {
                seq,
                capture_us: now,
                frame,
                redundant: vec![],
            }
            .encode()
            .unwrap(),
        );
        // 第 20..29 包延后，第 30 拍按原序一次交付。无网络丢包，播放时钟不停。
        if !(20..30).contains(&seq) {
            for packet in packets.drain(..) {
                receiver.on_datagram(now, &packet);
            }
        }
        if seq >= 30 && seq % 10 == 0 {
            resume_ms.push(receiver.jitter.level_ms());
        }
        receiver.tick();
    }
    assert_eq!(receiver.bad(), 0);
    let energy = output
        .frames()
        .iter()
        .map(|pcm| {
            assert_eq!(pcm.len(), FRAME_SAMPLES);
            pcm.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>() / FRAME_SAMPLES as f64
        })
        .collect::<Vec<_>>();
    assert_eq!(energy.len(), usize::try_from(TICKS).unwrap());
    Replay {
        stats: receiver.stats(),
        energy,
        resume_ms,
    }
}

#[test]
fn stalled_delivery_preserves_the_raw_deficit_and_catch_up_measurements() {
    let r = replay(tone_frame);
    let first = r.energy.iter().position(|&x| x > 1e5).unwrap();
    assert_eq!(first, 1);
    // 输出能量与原始断供分开量：补偿不能把欠载统计清零。
    assert_eq!(r.stats.underruns, 1);
    assert_eq!(r.stats.refill_waits, 8);
    assert_eq!((r.stats.late, r.stats.concealed), (1, 1));
    assert_eq!((r.stats.normal, r.stats.accelerated), (135, 5));
    assert_eq!(
        r.resume_ms,
        [100, 100, 100, 100, 90, 90, 80, 80, 70, 70, 60, 60]
    );
}

#[test]
fn digital_silence_stays_silent_across_the_stall() {
    let replay = replay(|_| vec![0; FRAME_SAMPLES]);
    assert!(replay.energy.iter().all(|&x| x < 1.0));
}

#[test]
fn a_real_mute_after_the_gap_takes_effect_without_replaying_old_audio() {
    let replay = replay(|n| {
        if n < 20 * FRAME {
            tone_frame(n)
        } else {
            vec![0; FRAME_SAMPLES]
        }
    });
    // 第 30 拍收到的静音仍带 Opus 转换重叠。下一帧起不得继续外推原来的音调。
    assert!(replay.energy.iter().skip(31).all(|&x| x < 1e5));
}

#[test]
fn marker_captured_at_recovery_is_not_advanced_or_delayed_by_concealment() {
    let replay = replay(|n| {
        if n < 30 * FRAME {
            vec![0; FRAME_SAMPLES]
        } else {
            tone_frame(n)
        }
    });
    // 第 30 拍的标记前仍排着 21..29。第 20 包已迟到，不能再消费。
    assert_eq!(replay.energy.iter().position(|&x| x > 1e5), Some(39));
}
