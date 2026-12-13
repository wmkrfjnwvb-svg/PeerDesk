//! 只在同源恢复期间借用一帧的输入上试算。保护目标为单次发完即可解出的第 95 百分位。
//! 假设当前各包独立丢失。突发丢失和队列溢出时该假设不成立，须另用真实回放检验。
const TARGET: f64 = 0.95;

pub(super) fn input_redundancy(data: usize, loss_permille: u16, floor: u16) -> u16 {
    let Ok(k @ 1..=255) = u16::try_from(data) else {
        return floor;
    };
    if loss_permille == 0 {
        return floor;
    }
    // 与已有 RS 编码器相同，校验数不能超过原片数，原片和校验共用 256 个位置。
    let limit = k.min(256 - k);
    let loss = f64::from(loss_permille.min(1000)) / 1000.0;
    // 第 k 次成功前恰好丢 m 个包的概率。逐项累加得到发 k+m 个包后可解出的概率。
    let mut term = (1.0 - loss).powi(i32::from(k));
    let mut success = term;
    let mut m = 0;
    while success < TARGET && m < limit {
        term *= loss * f64::from(k + m) / f64::from(m + 1);
        success += term;
        m += 1;
    }
    // 现有编码器向上取整。k < 1000，向下换算千分比正好还原 m。
    let ratio = u32::from(m) * 1000 / u32::from(k);
    floor.max(u16::try_from(ratio).unwrap_or(1000))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parity(data: u16, loss: u16, default: u16) -> u32 {
        let rate = input_redundancy(usize::from(data), loss, default);
        (u32::from(rate) * u32::from(data)).div_ceil(1000)
    }

    #[test]
    fn two_fragments_cannot_recover_two_losses_with_one_repair() {
        // 三次发包收齐两片概率 84.375%，四次 94.92%，已到现有编码器的上限。
        assert_eq!(parity(2, 250, 333), 2);
        assert_eq!(parity(3, 250, 333), 3);
    }

    #[test]
    fn use_the_smallest_integral_protection_at_the_target_and_preserve_existing_floor() {
        // 四个原片丢包率 10%，加一片成功率 91.85%，加两片 98.415%。
        assert_eq!(parity(4, 100, 150), 2);
        assert_eq!(parity(4, 100, 750), 3);
        assert_eq!(parity(4, 0, 0), 0);
        assert_eq!(input_redundancy(0, 250, 150), 150);
        assert_eq!(input_redundancy(600, 250, 150), 150);
        assert_eq!(parity(250, 500, 0), 6);
        assert_eq!(parity(9, 1000, 0), 9);
    }
}
