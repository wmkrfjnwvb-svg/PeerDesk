//! Reed-Solomon 纠删码（GF(2^8) 上的系统 Cauchy 码）：k 个数据分片加 m 个校验分片，
//! 收到其中任意 k 个就能还原全部数据分片。
//!
//! 为什么要它：异或纠错每组只能补一个丢包，10% 以上丢包时一组里常丢两个以上，补不回来，
//! 只能等重传或重发关键帧（仿真里 10% 丢包冻结 9 次、关键帧 17 个，见 `docs/research/README.md` 3.7.5）。
//!
//! 做法（经典教科书构造，自己实现，不依赖外部库）：
//! - 域：GF(256)，本原多项式 x^8 + x^4 + x^3 + x^2 + 1（0x11d），乘积和逆元在编译时确定；
//! - 校验矩阵 C[j][i] = 1 / (x_j + y_i)，x_j = j（j < m），y_i = m + i（i < k）。所有 x、y 互不相同，
//!   所以 C 的任意方子阵都可逆（Cauchy 矩阵的性质），丢了任意 ≤ m 个数据分片都解得出来；
//! - 要求 k + m ≤ 256。
//!
//! 分片长度可以不同：编码时按最长的补零，解出来后由调用方截回原长。

use crate::error::Error;

struct Field {
    rows: [[u8; 256]; 256],
    inverse: [u8; 256],
}

const ZERO_ROW: [u8; 256] = [0; 256];
static FIELD: Field = field();

/// GF(256) 乘法。最高位溢出时，按本原多项式 0x11d 约去 x^8。
const fn mul(mut a: u8, mut b: u8) -> u8 {
    let mut value = 0;
    while b != 0 {
        if b & 1 != 0 {
            value ^= a;
        }
        a = (a << 1) ^ if a & 0x80 != 0 { 0x1d } else { 0 };
        b >>= 1;
    }
    value
}

/// 编译时按系数展开，第一帧和首次补片无需初始化。每个非零系数所在行恰有一个 1。
const fn field() -> Field {
    let mut f = Field {
        rows: [ZERO_ROW; 256],
        inverse: ZERO_ROW,
    };
    // 系数为零的整行及零的占位逆元保留为零。
    let [_, rest @ ..] = &mut f.rows;
    let mut rows = rest.as_mut_slice();
    let [_, inverses @ ..] = &mut f.inverse;
    let mut inverses = inverses.as_mut_slice();
    let mut x = 1u8;
    while let (Some((row, tail)), Some((inv, rest))) =
        (rows.split_first_mut(), inverses.split_first_mut())
    {
        let mut cells = row.as_mut_slice();
        let mut y = 0u8;
        while let Some((value, next)) = cells.split_first_mut() {
            *value = mul(x, y);
            if *value == 1 {
                *inv = y;
            }
            cells = next;
            y = y.wrapping_add(1);
        }
        rows = tail;
        inverses = rest;
        x = x.wrapping_add(1);
    }
    f
}

fn products(c: u8) -> &'static [u8; 256] {
    FIELD.rows.get(usize::from(c)).unwrap_or(&ZERO_ROW)
}

fn inv(a: impl Into<usize>) -> u8 {
    FIELD.inverse.get(a.into()).copied().unwrap_or_default()
}

/// 校验矩阵的元素：第 j 个校验分片里第 i 个数据分片的系数。
fn coef(j: usize, i: usize, m: usize) -> u8 {
    // 入口已验证 j < m 且 m + i < 256。
    inv(j ^ (m + i))
}

/// `acc += c * src`（逐字节，GF(256)）。
fn mul_add(acc: &mut [u8], src: &[u8], c: u8) {
    let row = products(c);
    let product = |v: u8| row.get(usize::from(v)).copied().unwrap_or_default();
    // 两片长度可以不同。仅处理共有前缀，每八个字节合为一次异或。
    // 两边都使用本机字节序，结果写回原字节位置，不要求对齐。
    let len = src.len().min(acc.len());
    let (words, tail) = acc.get_mut(..len).unwrap_or_default().as_chunks_mut::<8>();
    let (bytes, rest) = src.get(..len).unwrap_or_default().as_chunks::<8>();
    for (out, &[a, b, c, d, e, f, g, h]) in words.iter_mut().zip(bytes) {
        let values = [
            product(a),
            product(b),
            product(c),
            product(d),
            product(e),
            product(f),
            product(g),
            product(h),
        ];
        *out = (u64::from_ne_bytes(*out) ^ u64::from_ne_bytes(values)).to_ne_bytes();
    }
    for (a, &s) in tail.iter_mut().zip(rest) {
        *a ^= product(s);
    }
}

/// 生成 `m` 个校验分片，每个长度等于最长的数据分片。
///
/// # Errors
/// 没有数据分片，或 k + m 超过 256。
pub fn encode(data: &[&[u8]], m: usize) -> Result<Vec<Vec<u8>>, Error> {
    const INVALID: Error = Error::InvalidArgument("RS：分片数不合法（要求 1 ≤ k，k + m ≤ 256）");
    if data.len().saturating_add(m) > 256 {
        return Err(INVALID);
    }
    let len = data.iter().map(|d| d.len()).max().ok_or(INVALID)?;
    Ok((0..m)
        .map(|j| {
            let mut p = vec![0u8; len];
            for (i, d) in data.iter().enumerate() {
                mul_add(&mut p, d, coef(j, i, m));
            }
            p
        })
        .collect())
}

/// 用收到的数据分片和校验分片还原缺失的数据分片（补零到同一长度，由调用方截回原长）。
///
/// `data[i]` 为 `None` 表示第 i 个数据分片丢了；`parity[j]` 同理。`m` 是这一帧校验分片的总数。
/// 返回还原出来的分片（序号, 内容）；丢的比收到的校验分片多时返回 `None`。
#[must_use]
pub fn reconstruct(
    data: &[Option<&[u8]>],
    parity: &[Option<&[u8]>],
    m: usize,
) -> Option<Vec<(usize, Vec<u8>)>> {
    let missing: Vec<usize> = data
        .iter()
        .enumerate()
        .filter_map(|(i, part)| part.is_none().then_some(i))
        .collect();
    if missing.is_empty() {
        return Some(Vec::new());
    }
    if data.len().saturating_add(m) > 256 || parity.len() > m {
        return None;
    }
    let rows: Vec<(usize, &[u8])> = parity
        .iter()
        .enumerate()
        .filter_map(|(j, p)| p.map(|p| (j, p)))
        .take(missing.len())
        .collect();
    if rows.len() < missing.len() {
        return None;
    }
    let len = rows.iter().map(|(_, p)| p.len()).max()?;
    // 对缺失的分片建立方程。右边先从校验中消去所有已知分片。
    let mut equations: Vec<_> = rows
        .iter()
        .map(|&(j, p)| Equation::new(j, m, p, len, data, &missing))
        .collect();
    solve(&mut equations)?;
    Some(
        missing
            .into_iter()
            .zip(equations.into_iter().map(|e| e.bytes))
            .collect(),
    )
}

struct Equation {
    factors: Vec<u8>,
    bytes: Vec<u8>,
}

impl Equation {
    fn new(
        j: usize,
        m: usize,
        parity: &[u8],
        len: usize,
        data: &[Option<&[u8]>],
        missing: &[usize],
    ) -> Self {
        let factors = missing.iter().map(|&i| coef(j, i, m)).collect();
        let mut bytes = parity.to_vec();
        bytes.resize(len, 0);
        for (i, d) in data.iter().enumerate() {
            if let Some(d) = d {
                mul_add(&mut bytes, d, coef(j, i, m));
            }
        }
        Self { factors, bytes }
    }

    fn normalize(&mut self, column: usize) -> Option<()> {
        let value = std::num::NonZeroU8::new(*self.factors.get(column)?)?.get();
        let row = products(inv(value));
        for v in self.factors.iter_mut().chain(&mut self.bytes) {
            *v = row.get(usize::from(*v)).copied().unwrap_or_default();
        }
        Some(())
    }

    fn eliminate(&mut self, column: usize, pivot: &Self) -> Option<()> {
        let factor = *self.factors.get(column)?;
        mul_add(&mut self.factors, &pivot.factors, factor);
        mul_add(&mut self.bytes, &pivot.bytes, factor);
        Some(())
    }
}

fn solve(equations: &mut [Equation]) -> Option<()> {
    for col in 0..equations.len() {
        // Cauchy 的每个前导方阵都可逆。按顺序选主元，不必复制整条校验片。
        let (before, from) = equations.split_at_mut_checked(col)?;
        let (pivot, after) = from.split_first_mut()?;
        pivot.normalize(col)?;
        for eq in before.iter_mut().chain(after) {
            eq.eliminate(col, pivot)?;
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(k: usize, len: usize) -> Vec<Vec<u8>> {
        (0..k)
            .map(|i| {
                (0..len - i % 3)
                    .map(|b| u8::try_from((i * 31 + b * 7) % 251).unwrap())
                    .collect()
            })
            .collect()
    }

    #[test]
    fn every_byte_product_accumulates_without_touching_padding() {
        // 独立用 16 位无进位乘法和多项式长除核对所有字节组合。
        fn expected(x: u8, y: u8) -> u8 {
            let mut v = 0u16;
            for i in 0..8 {
                if y & (1 << i) != 0 {
                    v ^= u16::from(x) << i;
                }
            }
            for i in (0..7).rev() {
                if v & (0x100 << i) != 0 {
                    v ^= 0x11d << i;
                }
            }
            u8::try_from(v).unwrap()
        }
        let generated = field();
        let input: Vec<_> = (0..=255u8).collect();
        for coefficient in 0..=255 {
            let i = usize::from(coefficient);
            assert_eq!(generated.inverse[i], inv(coefficient));
            assert_eq!(&generated.rows[i], products(coefficient));
            let mut row = [0x5a; 257];
            mul_add(&mut row, &input, coefficient);
            for &v in &input {
                assert_eq!(row[usize::from(v)], 0x5a ^ expected(coefficient, v));
            }
            assert_eq!(row[256], 0x5a);
        }
    }

    #[test]
    fn unequal_symbol_widths_only_accumulate_the_common_prefix() {
        let data: Vec<u8> = (1..=18).map(|x| x * 13).collect();
        for source in 0..=17 {
            for dest in 0..=17 {
                let mut bytes = vec![0x9b; dest];
                mul_add(&mut bytes, &data[1..=source], 249);
                for (i, &byte) in bytes.iter().enumerate() {
                    let value = if i < source { mul(249, data[i + 1]) } else { 0 };
                    assert_eq!(byte, 0x9b ^ value, "{source} -> {dest}, {i}");
                }
            }
        }
    }

    #[test]
    fn field_arithmetic() {
        for a in 1..=255u8 {
            assert_eq!(mul(a, inv(a)), 1, "{a}");
            assert_eq!(mul(a, 1), a);
            assert_eq!(mul(a, 0), 0);
        }
        assert_eq!(inv(0u8), 0);
        // 交换律、结合律抽查
        assert_eq!(mul(7, 200), mul(200, 7));
        assert_eq!(mul(mul(3, 9), 77), mul(3, mul(9, 77)));
    }

    #[test]
    fn any_k_of_k_plus_m_rebuild_the_data() {
        let (k, m) = (10, 4);
        let data = frames(k, 50);
        let refs: Vec<&[u8]> = data.iter().map(Vec::as_slice).collect();
        let parity = encode(&refs, m).unwrap();
        assert_eq!(parity.len(), m);
        // 丢掉不同组合的数据分片（最多 m 个），用不同的校验分片还原
        for lost in [vec![0], vec![3, 7], vec![0, 1, 2, 9], vec![5, 6, 8]] {
            for parity_lost in [vec![], vec![0], vec![1, 3]] {
                if lost.len() + parity_lost.len() > m {
                    continue;
                }
                let have: Vec<Option<&[u8]>> = (0..k)
                    .map(|i| (!lost.contains(&i)).then(|| refs[i]))
                    .collect();
                let ps: Vec<Option<&[u8]>> = (0..m)
                    .map(|j| (!parity_lost.contains(&j)).then(|| parity[j].as_slice()))
                    .collect();
                let back = reconstruct(&have, &ps, m).unwrap();
                assert_eq!(back.len(), lost.len());
                for (i, bytes) in back {
                    assert_eq!(&bytes[..data[i].len()], data[i].as_slice(), "分片 {i}");
                    assert!(bytes[data[i].len()..].iter().all(|b| *b == 0));
                }
            }
        }
        // 丢得比校验分片多：还原不了
        let have: Vec<Option<&[u8]>> = (0..k).map(|i| (i >= 5).then(|| refs[i])).collect();
        let ps: Vec<Option<&[u8]>> = parity.iter().map(|p| Some(p.as_slice())).collect();
        assert!(reconstruct(&have, &ps, m).is_none());
        // 什么都没丢：不用还原
        let all: Vec<Option<&[u8]>> = refs.iter().map(|r| Some(*r)).collect();
        assert_eq!(reconstruct(&all, &[], m), Some(Vec::new()));
    }

    #[test]
    fn zero_coefficient_adds_nothing() {
        let mut acc = vec![5u8, 6];
        mul_add(&mut acc, &[7, 8], 0);
        assert_eq!(acc, [5, 6]);
    }

    #[test]
    fn rejects_counts_outside_the_field_before_finding_coefficients() {
        let fragment: &[u8] = &[123];
        assert!(reconstruct(&[None], &[None, Some(fragment)], 1).is_none());
        assert!(reconstruct(&[None], &[Some(fragment)], usize::MAX).is_none());
        assert!(encode(&[fragment], usize::MAX).is_err());
    }

    #[test]
    fn a_missing_last_fragment_at_the_field_boundary_uses_the_last_parity_row() {
        let data = frames(200, 30);
        let refs: Vec<_> = data.iter().map(Vec::as_slice).collect();
        let parity = encode(&refs, 56).unwrap();
        let mut have = refs.iter().copied().map(Some).collect::<Vec<_>>();
        let mut received = vec![None; 56];
        received[55] = Some(parity[55].as_slice());
        have[199] = None;
        let fixed = reconstruct(&have, &received, 56).unwrap();
        assert_eq!(fixed.len(), 1);
        assert_eq!(fixed[0].0, 199);
        assert_eq!(&fixed[0].1[..data[199].len()], data[199]);
    }

    #[test]
    fn impossible_layouts_are_rejected_even_when_the_first_row_is_usable() {
        let part: &[u8] = &[1];
        assert!(reconstruct(&[None], &[Some(part), None], 1).is_none());
        assert!(reconstruct(&[None, Some(part), Some(part)], &[Some(part)], 254).is_none());
    }

    #[test]
    fn omitted_zero_suffix_of_a_parity_row_stays_zero() {
        let packets: [Option<&[u8]>; 2] = [Some(&[0]), Some(&[0, 0])];
        let rebuilt = reconstruct(&[None, None], &packets, 2).unwrap();
        assert_eq!(rebuilt, vec![(0, vec![0, 0]), (1, vec![0, 0])]);
    }

    #[test]
    fn limits() {
        assert!(encode(&[], 2).is_err());
        let one = [&[1u8, 2][..]];
        assert!(encode(&one, 256).is_err());
        assert_eq!(encode(&one, 0).unwrap().len(), 0);
        // 大帧：200 个数据分片、56 个校验分片
        let data = frames(200, 30);
        let refs: Vec<&[u8]> = data.iter().map(Vec::as_slice).collect();
        let parity = encode(&refs, 56).unwrap();
        let have: Vec<Option<&[u8]>> = (0..200).map(|i| (i % 4 != 0).then(|| refs[i])).collect();
        let ps: Vec<Option<&[u8]>> = parity.iter().map(|p| Some(p.as_slice())).collect();
        let back = reconstruct(&have, &ps, 56).unwrap();
        assert_eq!(back.len(), 50);
        for (i, bytes) in back {
            assert_eq!(&bytes[..data[i].len()], data[i].as_slice());
        }
    }
}
