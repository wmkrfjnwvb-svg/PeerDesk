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
