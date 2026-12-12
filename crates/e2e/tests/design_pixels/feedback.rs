//! 发送端离线试验。只从本次原稿和本条链上一张本地回解读取像素。
use super::Result;
use peerdesk_core::frame::Nv12;

#[derive(Clone, Copy, Debug)]
enum Strategy {
    One,
    Sparse,
}

fn adjust(_: &mut [u8], _: &[u8], _: &[u8], _: &Nv12, _: Strategy) -> Result<usize> {
    Ok(0)
}

#[test]
fn feedback_respects_edges_direction_saturation_and_color() -> Result<()> {
    let mut target = vec![32; 16 * 16];
    for row in target.chunks_exact_mut(16) {
        row.split_at_mut(8).1.fill(220);
    }
    let u = vec![128; 64];
    for mode in [Strategy::One, Strategy::Sparse] {
        let mut y = target.clone();
        let mut data = vec![128; 16 * 24];
        data.get_mut(..y.len())
            .ok_or("缺少亮度")?
            .copy_from_slice(&target);
        *data.get_mut(7).ok_or("缺少暗边")? = 44;
        *data.get_mut(8).ok_or("缺少亮边")? = 213;
        *data.get_mut(0).ok_or("缺少平坦点")? = 100;
        let previous = Nv12::new(16, 16, data)?;
        let changed = adjust(&mut y, &u, &u, &previous, mode)?;
        let mut expected = target.clone();
        let (n, dark, light) = match mode {
            Strategy::One => (1, 31, 220),
            Strategy::Sparse => (2, 30, 222),
        };
        *expected.get_mut(7).ok_or("缺少暗边")? = dark;
        *expected.get_mut(8).ok_or("缺少亮边")? = light;
        assert_eq!(changed, n);
        assert_eq!(y, expected);
        let mut colored = target.clone();
        assert_eq!(adjust(&mut colored, &[96; 64], &u, &previous, mode)?, 0);
        assert_eq!(colored, target);
        let mut clipped: Vec<u8> = target
            .iter()
            .map(|&p| if p == 32 { 16 } else { 235 })
            .collect();
        let original = clipped.clone();
        assert_eq!(adjust(&mut clipped, &u, &u, &previous, mode)?, 0);
        assert_eq!(clipped, original);
    }
    Ok(())
}
