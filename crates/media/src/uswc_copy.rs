//! 从可能是“写合并（USWC）”的内存里快速拷出（读回显卡画面用）。
//!
//! 背景（2026-12-05 办公室实机，Intel Iris Xe）：暂存纹理映射出来的 4.7 MB 画面拷出要 8 ms（约 590 MB/s）。
//! 显存或写合并内存不进 CPU 缓存，普通的读指令一次只读一小块、每次都要绕过缓存去取，很慢。
//! Intel 的办法（白皮书 *Fast Memcpy from USWC memory*，SSE4.1 的 `MOVNTDQA`，即 `_mm_stream_load_si128`）：
//! 用“流式读”一次把一整条缓存行（64 字节，连续四条 16 字节的读）装进内部的流式读缓冲，再存到一块小的、在缓存里的
//! 中转缓冲，然后从中转缓冲拷到目的地。
//!
//! 这个文件是照 Intel 文档和 Rust 的内部函数手册（`core::arch`）自己写的，没有拷任何现成实现的代码
//! （VLC 的同类函数是 LGPL，不能拷）。
//!
//! - 运行时用 `is_x86_feature_detected!("sse4.1")` 判断，没有就退回普通拷贝（[`copy_plain`]）；
//! - 不是 x86-64 的平台一律普通拷贝；
//! - `MOVNTDQA` 要求读的地址 16 字节对齐：开头不对齐的几个字节先普通拷，结尾不足 16 字节的也普通拷。
//!
//! 不碰系统接口，但用了 `unsafe` 的内部函数，所以单独放一个文件，每处 `unsafe` 写 `// SAFETY:`。

#![allow(unsafe_code)]

/// 中转缓冲的大小（放得进 L1 缓存）。
const BLOCK: usize = 4096;

/// 普通拷贝：拷 `min(dst, src)` 个字节。
pub fn copy_plain(dst: &mut [u8], src: &[u8]) {
    let n = dst.len().min(src.len());
    if let (Some(d), Some(s)) = (dst.get_mut(..n), src.get(..n)) {
        d.copy_from_slice(s);
    }
}

/// 这台机器能不能用流式读（x86-64 且有 SSE4.1）。
#[must_use]
pub fn streaming_available() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        std::is_x86_feature_detected!("sse4.1")
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        false
    }
}

/// 流式读拷贝：能用时走 `MOVNTDQA`，不能用时等同 [`copy_plain`]。拷 `min(dst, src)` 个字节。
pub fn copy_streaming(dst: &mut [u8], src: &[u8]) {
    copy_streaming_if(streaming_available(), dst, src);
}

/// `available` 只能来自 [`streaming_available`]；单独拆出来是为了测试能走到“没有 SSE4.1”的退路。
fn copy_streaming_if(available: bool, dst: &mut [u8], src: &[u8]) {
    #[cfg(target_arch = "x86_64")]
    if available {
        // SAFETY: `available` 为真说明 CPU 支持 SSE4.1（调用者只传 `streaming_available()` 的结果）。
        unsafe { x86::copy_sse41(dst, src) };
        return;
    }
    #[cfg(not(target_arch = "x86_64"))]
    let _ = available;
    copy_plain(dst, src);
}

#[cfg(target_arch = "x86_64")]
mod x86 {
    use super::BLOCK;
    use std::arch::x86_64::{__m128i, _mm_mfence, _mm_store_si128, _mm_stream_load_si128};

    /// 16 字节对齐的中转缓冲（`MOVNTDQA` 的目的和中转存取都按对齐的 16 字节做）。
    #[repr(C, align(16))]
    struct Block([u8; BLOCK]);

    /// # Safety
    /// 调用者保证 CPU 支持 SSE4.1。
    #[target_feature(enable = "sse4.1")]
    pub(super) unsafe fn copy_sse41(dst: &mut [u8], src: &[u8]) {
        let n = dst.len().min(src.len());
        let s = src.as_ptr();
        let d = dst.as_mut_ptr();
        let mut block = Block([0; BLOCK]);
        let b = block.0.as_mut_ptr();
        // 先加一道 MFENCE：流式读可能用到处理器里之前装进流式读缓冲的旧数据（Intel 手册 MOVNTDQA 一节），
        // 而读回每帧都映射同一张暂存纹理、同一段地址，上一帧的数据可能还在缓冲里。屏障保证这次读到的是新数据。
        _mm_mfence();

        // 开头：把源地址补到 16 字节对齐（最多 15 个字节，普通拷）
        let head = ((16 - (s as usize & 15)) & 15).min(n);
        // SAFETY: head <= n <= 两个切片的长度，源和目的是不同的切片（&mut 和 & 不会重叠）。
        unsafe { std::ptr::copy_nonoverlapping(s, d, head) };
        let mut done = head;

        // 中间：按块，每块先流式读进中转缓冲，再拷到目的地
        while n - done >= 16 {
            let chunk = ((n - done) & !15).min(BLOCK);
            let mut i = 0;
            // 先一次四条（一整条 64 字节缓存行，Intel 推荐的粒度）
            while chunk - i >= 64 {
                // SAFETY: done + i + 64 <= n，源地址 done + i 是 16 的倍数加上已对齐的 s + head，所以 16 字节对齐；
                // 中转缓冲对齐 16 且 i + 64 <= chunk <= BLOCK。
                unsafe {
                    let p = s.add(done + i).cast::<__m128i>();
                    let q = b.add(i).cast::<__m128i>();
                    let v0 = _mm_stream_load_si128(p);
                    let v1 = _mm_stream_load_si128(p.add(1));
                    let v2 = _mm_stream_load_si128(p.add(2));
                    let v3 = _mm_stream_load_si128(p.add(3));
                    _mm_store_si128(q, v0);
                    _mm_store_si128(q.add(1), v1);
                    _mm_store_si128(q.add(2), v2);
                    _mm_store_si128(q.add(3), v3);
                }
                i += 64;
            }
            while chunk - i >= 16 {
                // SAFETY: 同上，一次一条。
                unsafe {
                    let v = _mm_stream_load_si128(s.add(done + i).cast::<__m128i>());
                    _mm_store_si128(b.add(i).cast::<__m128i>(), v);
                }
                i += 16;
            }
            // SAFETY: done + chunk <= n；中转缓冲里有 chunk 个字节；和目的地不重叠。
            unsafe { std::ptr::copy_nonoverlapping(b, d.add(done), chunk) };
            done += chunk;
        }

        // 结尾：不足 16 字节，普通拷
        // SAFETY: done <= n。
        unsafe { std::ptr::copy_nonoverlapping(s.add(done), d.add(done), n - done) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 伪随机数据（固定种子，结果可重复）。
    fn data(len: usize, seed: u32) -> Vec<u8> {
        let mut x = seed;
        (0..len)
            .map(|_| {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                u8::try_from(x >> 24).unwrap()
            })
            .collect()
    }

    /// 各种长度（0、不足 16、整 16、整 64、跨中转块、不整除）× 各种源起始偏移（对齐和不对齐）：
    /// 流式拷贝的结果必须和源逐字节相同，目的地多出来的部分不动。
    #[test]
    fn streaming_copy_matches_the_source_for_every_alignment_and_length() {
        let big = data(3 * BLOCK + 200, 7);
        let lens = [
            0,
            1,
            15,
            16,
            17,
            31,
            63,
            64,
            65,
            100,
            4095,
            4096,
            4097,
            8192,
            9000,
            3 * BLOCK + 130,
        ];
        for offset in 0..20 {
            for &len in &lens {
                let src = big.get(offset..offset + len).unwrap();
                let mut dst = vec![0xEEu8; len + 3];
                copy_streaming(&mut dst[..len], src);
                assert_eq!(&dst[..len], src, "偏移 {offset} 长度 {len}");
                assert_eq!(&dst[len..], &[0xEE; 3], "不能写过头");
                let mut plain = vec![0u8; len];
                copy_plain(&mut plain, src);
                assert_eq!(plain, src);
            }
        }
    }

    #[test]
    fn copies_the_shorter_of_the_two() {
        let src = data(100, 1);
        let mut dst = vec![9u8; 40];
        copy_streaming(&mut dst, &src);
        assert_eq!(dst, src[..40]);
        let mut long = vec![9u8; 150];
        copy_streaming(&mut long, &src);
        assert_eq!(&long[..100], &src[..]);
        assert!(long[100..].iter().all(|&b| b == 9));
        let mut none: [u8; 0] = [];
        copy_streaming(&mut none, &src);
        copy_plain(&mut none, &src);
    }

    /// 没有 SSE4.1 的退路：结果和普通拷贝一样。
    #[test]
    fn fallback_without_sse41_is_a_plain_copy() {
        let src = data(300, 3);
        let mut dst = vec![0u8; 300];
        copy_streaming_if(false, &mut dst, &src);
        assert_eq!(dst, src);
    }

    #[test]
    fn availability_is_consistent_with_the_cpu() {
        #[cfg(target_arch = "x86_64")]
        assert_eq!(
            streaming_available(),
            std::is_x86_feature_detected!("sse4.1")
        );
        #[cfg(not(target_arch = "x86_64"))]
        assert!(!streaming_available());
    }
}
