//! 发送端离线试验。只从本次原稿和本条链上一张本地回解读取像素。
use super::Result;
use peerdesk_core::frame::Nv12;

#[derive(Clone, Copy, Debug)]
pub(super) enum Strategy {
    One,
    Sparse,
}

fn is_edge(y: &[u8], i: usize, w: usize, value: u8) -> bool {
    let x = i % w;
    let unlike = |n: usize| y.get(n).is_some_and(|&p| value.abs_diff(p) >= 64);
    (x > 0 && unlike(i - 1))
        || (x + 1 < w && unlike(i + 1))
        || (i >= w && unlike(i - w))
        || unlike(i + w)
}

pub(super) fn adjust(
    y: &mut [u8],
    u: &[u8],
    v: &[u8],
    previous: &Nv12,
    strategy: Strategy,
) -> Result<usize> {
    let w = usize::from(previous.width());
    let h = usize::from(previous.height());
    if y.len() != w * h || u.len() != w * h / 4 || v.len() != u.len() {
        return Err("输入与本地回解尺寸不符".into());
    }
    // 单点试验每个宏块最多改 1 点 1 级，稀疏组每个 8×8 最多改 1 点 2 级。
    let (span, limit): (usize, u8) = match strategy {
        Strategy::One => (16, 1),
        Strategy::Sparse => (8, 2),
    };
    let columns = w.div_ceil(span);
    let mut best = vec![None; columns * h.div_ceil(span)];
    let (last, _) = previous.planes();
    for (i, (&target, &old)) in y.iter().zip(last).enumerate() {
        let residual = target.abs_diff(old);
        if residual < 2 || !is_edge(y, i, w, target) {
            continue;
        }
        let (row, col) = (i / w, i % w);
        let c = (row / 2) * (w / 2) + col / 2;
        let neutral = |plane: &[u8]| plane.get(c).is_some_and(|x| x.abs_diff(128) <= 4);
        if !neutral(u) || !neutral(v) {
            continue;
        }
        let delta = limit.min(residual / 2);
        let adjusted = if target > old {
            target.saturating_add(delta).min(235)
        } else {
            target.saturating_sub(delta).max(16)
        };
        let chosen = best
            .get_mut(row / span * columns + col / span)
            .ok_or("取样格越界")?;
        if adjusted != target && chosen.is_none_or(|(d, _, _)| residual > d) {
            *chosen = Some((residual, i, adjusted));
        }
    }
    // 统一写回，避免修改后的亮度影响相邻点的筛选。
    let mut count = 0;
    for (_, i, value) in best.into_iter().flatten() {
        *y.get_mut(i).ok_or("补偿点越界")? = value;
        count += 1;
    }
    Ok(count)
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
