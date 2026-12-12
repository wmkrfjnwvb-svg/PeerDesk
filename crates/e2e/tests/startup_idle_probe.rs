//! 真实首图在慢启动后加速时，静止计时器不可额外抢占带宽。
#![cfg(feature = "clear-start")]

use peerdesk_core::record::Recording;
use peerdesk_e2e::{run_recorded, world::World, SHARP_DB};
use std::path::Path;

#[test]
fn a_pending_first_picture_is_not_an_idle_link() -> Result<(), Box<dyn std::error::Error>> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("bench/mmsys-startup/fixtures/8786b24ac08f10d7.world");
    let world = World::load(&path)?;
    assert_eq!(world.hash, "8786b24ac08f10d7");
    let (result, data) = run_recorded(&world.scenario)?;
    let record = Recording::parse(&data)?;
    let (ack, feedback) = record
        .feedbacks()
        .find(|(_, f)| f.floor >= 1)
        .ok_or("未收到首图 ACK")?;
    assert_eq!(feedback.floor, 1);
    for (at, measure) in record.measures().filter(|(_, m)| m.probe) {
        if let Some(ago) = measure.first_send_ago_us {
            let sent = at.checked_sub(ago).ok_or("探测时间早于会话起点")?;
            assert!(sent >= ack, "首图确认 {ack} μs 前出现探测 {sent} μs");
        }
    }
    let first = result.first_picture_ms.ok_or("首图未显示")?;
    assert!(
        first * 1000.0 <= f64::from(u32::try_from(ack)?),
        "首图交付不能晚于确认"
    );
    let quality = result.first_shown_psnr.ok_or("首图亮度未知")?;
    assert_eq!(result.bad, 0);
    assert!(quality.is_finite() && quality >= SHARP_DB);
    assert!((0.0..=3000.0).contains(&first), "首图 {first} ms");
    assert_eq!(result.phases.first().and_then(|p| p.sharp_ms), Some(first));
    Ok(())
}
