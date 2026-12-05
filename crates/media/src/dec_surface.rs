//! 解码输出缓冲池的记账和 NV12 读回的换算（不碰系统接口，Linux 上也编、也测）。
//!
//! D3D11 后端（`d3d11dec.rs`，只在 Windows 上编）用这里的东西：
//! - [`SlotPool`]：哪几个输出缓冲在用。一个缓冲被 DPB、调用方手里的帧、正在解的图各持有一份 [`Slot`]，
//!   最后一份放掉时缓冲才回到空闲。和 Chromium `D3DPictureBuffer` 的 `in_client_use`、`in_picture_use`
//!   两个标记等价，只是用引用计数代替手工标记，不会漏还。
//! - [`pool_size`]：缓冲池要多大。
//! - [`nv12_from_mapped`]：把映射出来的 NV12 暂存纹理（每行有对齐，色度紧接在亮度之后）裁成画面大小的 [`Nv12`]。

use std::cell::Cell;
use std::rc::Rc;

use peerdesk_core::frame::Nv12;

// `h264_dec` 只在 Windows（D3D11 解码）和 Linux（测试）上编，归类函数跟着它
#[cfg(any(windows, target_os = "linux"))]
use crate::h264_dec::{DecodeError, KeyframeReason};

/// 显卡解出的 NV12 怎么读回内存（`PEERDESK_MF_READBACK` 选，默认暂存纹理）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReadbackMode {
    /// 在显卡上拷进自己的暂存纹理（`D3D11_USAGE_STAGING`），映射后拷出。默认。
    #[default]
    Staging,
    /// 先在显卡上拷进一张普通（非数组）的默认用法纹理，再拷进暂存纹理（某些驱动拷数组纹理的切片很慢，测量用）。
    ViaDefault,
    /// 旧路径：Media Foundation 的 `Lock2D` 直接读显存映射（实测在 Intel Iris Xe 上约 360 MB/s）。
    Lock2d,
}

impl ReadbackMode {
    /// 解析环境变量的值（`None` 或空是默认）。
    ///
    /// # Errors
    /// 不认识的值（调用方记一条日志，用默认）。
    pub fn parse(value: Option<&str>) -> Result<Self, String> {
        match value.map(str::trim) {
            None | Some("" | "staging") => Ok(Self::Staging),
            Some("via-default") => Ok(Self::ViaDefault),
            Some("lock2d") => Ok(Self::Lock2d),
            Some(other) => Err(format!(
                "PEERDESK_MF_READBACK={other} 不认识（可以是 staging、via-default、lock2d），用默认的 staging"
            )),
        }
    }
}

/// 输出缓冲下标在 DXVA 结构里只有 7 位（`DXVA_PicEntry_H264::Index7Bits`）。
pub const MAX_SLOTS: usize = 128;

/// 缓冲池要多大，也就是同时要有几个输出缓冲。
///
/// = DPB 大小（参考帧）+ 1（正在解的这一帧）+ `held_by_caller`（调用方还没还的帧）。
/// Chromium 按 `DPB + kMaxVideoFrames(4) + 1 + 1` 留（给显示管线里排队的帧和覆盖层）；我们的调用方读回之后马上还，
/// 不排队，所以只留调用方实际会拿着的数量。显卡要求的最少渲染目标数（`ConfigMinRenderTargetBuffCount`）更多时取它。
///
/// # Errors
/// 超过 [`MAX_SLOTS`]（DXVA 的下标装不下）。
pub fn pool_size(
    dpb_size: usize,
    held_by_caller: usize,
    driver_minimum: usize,
) -> Result<usize, String> {
    let wanted = dpb_size.saturating_add(1).saturating_add(held_by_caller);
    let n = wanted.max(driver_minimum);
    if n > MAX_SLOTS {
        return Err(format!(
            "需要 {n} 个输出缓冲（参考帧 {dpb_size}、调用方拿着 {held_by_caller}、显卡要求至少 {driver_minimum}），\
             超过 DXVA 下标能表示的 {MAX_SLOTS} 个"
        ));
    }
    Ok(n)
}

/// 一个输出缓冲的占用凭证。最后一份克隆放掉时缓冲回到空闲。
#[derive(Debug)]
pub struct Slot {
    index: u8,
    generation: u64,
    used: Rc<Vec<Cell<bool>>>,
}

impl Slot {
    /// 缓冲在池里的下标（也是 DXVA 里的 `Index7Bits`）。
    #[must_use]
    pub fn index(&self) -> u8 {
        self.index
    }

    /// 它属于第几代池（换序列重建会话后，旧的帧不能再拿去读）。
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        if let Some(flag) = self.used.get(usize::from(self.index)) {
            flag.set(false);
        }
    }
}

/// 输出缓冲池的占用表。
#[derive(Debug)]
pub struct SlotPool {
    used: Rc<Vec<Cell<bool>>>,
    generation: u64,
}

impl SlotPool {
    /// 建 `n` 个缓冲（`n` 不超过 [`MAX_SLOTS`]，由 [`pool_size`] 保证），属于第 `generation` 代。
    #[must_use]
    pub fn new(n: usize, generation: u64) -> Self {
        Self {
            used: Rc::new((0..n).map(|_| Cell::new(false)).collect()),
            generation,
        }
    }

    /// 缓冲个数。
    #[must_use]
    pub fn len(&self) -> usize {
        self.used.len()
    }

    /// 没有缓冲。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.used.is_empty()
    }

    /// 正在被占用的缓冲个数。
    #[must_use]
    pub fn in_use(&self) -> usize {
        self.used.iter().filter(|c| c.get()).count()
    }

    /// 占一个空闲缓冲；没有空闲的返回 `None`（上层按“没有输出缓冲”处理，等调用方还帧）。
    #[must_use]
    pub fn acquire(&self) -> Option<Rc<Slot>> {
        let (i, flag) = self.used.iter().enumerate().find(|(_, c)| !c.get())?;
        let index = u8::try_from(i).ok()?;
        flag.set(true);
        Some(Rc::new(Slot {
            index,
            generation: self.generation,
            used: Rc::clone(&self.used),
        }))
    }
}

/// 显卡列出的一种解码配置（`D3D11_VIDEO_DECODER_CONFIG`）里我们关心的字段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConfigInfo {
    /// `ConfigBitstreamRaw`：1 是原始码流加完整的宏块控制，2 是 `DXVA_Slice_H264_Short`（只给 slice 的位置，片头由驱动自己读）。
    pub bitstream_raw: u32,
    /// `ConfigDecoderSpecific`（第 14 位见 [`single_texture_wanted`]）。
    pub decoder_specific: u16,
    /// `ConfigMinRenderTargetBuffCount`：显卡要求至少这么多输出缓冲。
    pub min_render_targets: u16,
}

/// H.264 要选 `ConfigBitstreamRaw == 2`（`DXVA_Slice_H264_Short`，和 Chromium `d3d11_video_decoder_wrapper.cc` 一样），
/// 取第一个符合的。
///
/// # Errors
/// 一个都没有（说明驱动只给长格式，我们不做；原因里列出显卡给的）。
pub fn choose_config(configs: &[ConfigInfo]) -> Result<usize, String> {
    configs
        .iter()
        .position(|c| c.bitstream_raw == 2)
        .ok_or_else(|| {
            let seen: Vec<String> = configs
                .iter()
                .map(|c| c.bitstream_raw.to_string())
                .collect();
            format!(
                "显卡的 H.264 解码配置里没有短格式（ConfigBitstreamRaw == 2）；它给的是 [{}]；改用系统解码器",
                seen.join("、")
            )
        })
}

/// `ConfigDecoderSpecific` 的第 14 位：1 是每帧一张单独的纹理，0 是一张带多个切片的纹理数组
/// （DXVA H.264 规范；Chromium `D3DDecoderConfigurator` 的 `UseSingleTexture`）。
#[must_use]
pub const fn single_texture_wanted(decoder_specific: u16) -> bool {
    decoder_specific & (1 << 14) != 0
}

/// `DecoderBeginFrame` 返回这两个值说明显卡还忙，再调一次（`E_PENDING`、`D3DERR_WASSTILLDRAWING`）。
#[must_use]
pub const fn is_busy_hresult(hresult: i32) -> bool {
    hresult == 0x8000_000Au32.cast_signed() || hresult == 0x8876_021Cu32.cast_signed()
}

/// `PEERDESK_D3D11_DECODE` 的值：默认用我们自己的 D3D11 解码器，只有 `0` 关掉、改回系统解码器。
/// 预览版默认打开，让产品负责人在 NVIDIA、AMD 机器上实测；打不开或出错时降级链会自己换回系统解码器。
#[must_use]
pub fn d3d11_decode_enabled(value: Option<&str>) -> bool {
    value.map(str::trim) != Some("0")
}

/// 同一个解码器连续这么多帧没解成（`Transient`）就算显卡有问题，换解码器。
pub const HARDWARE_FAULT_LIMIT: u32 = 3;

/// 解码出错该怎么办（[`classify`] 的结论）。每种错都落在这四类里，没有第五种，见 `docs/research/P-win-d3d11-decoder.md` 的状态表。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// 码流的问题（丢帧、帧号缺口、解析失败、这一帧没解成）：留着解码器，请求关键帧，等到为止。
    AskKeyframe(String),
    /// 已经请求过关键帧，这一帧丢掉，什么都不用做。
    Wait,
    /// 输出缓冲暂时用完：还帧后用没处理的部分重试一次。
    Retry,
    /// 真的是这个解码器用不了（设备丢了、连续多帧解不出来、码流用了它不支持的东西）：换解码器，带原因。
    FallBack(String),
}

/// 连续解不出帧的计数（`Transient`）：解出一帧就清零，到 [`HARDWARE_FAULT_LIMIT`] 升级成换解码器。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct FaultCounter {
    consecutive: u32,
}

impl FaultCounter {
    /// 解出了一帧。
    pub fn frame_ok(&mut self) {
        self.consecutive = 0;
    }

    /// 连续没解成的帧数。
    #[must_use]
    pub const fn consecutive(&self) -> u32 {
        self.consecutive
    }
}

/// 把解码器的错误归类：码流问题请求关键帧，硬件问题换解码器。
///
/// | 错误 | 结论 |
/// |---|---|
/// | 要关键帧（开头、帧号缺口、解析失败、参考找不到、序列变了、DPB 溢出、标记失败） | 请求关键帧 |
/// | 要关键帧：显卡这一帧没解成 | 请求关键帧；连续 [`HARDWARE_FAULT_LIMIT`] 次升级成换解码器 |
/// | 还在等关键帧 | 等 |
/// | 输出缓冲暂时用完 | 重试 |
/// | 不支持（隔行、FMO、4:4:4…）、B 帧、输出顺序倒退 | 换解码器 |
/// | 输出缓冲一直不够（我们自己的泄漏）、后端失败（设备丢了、建会话失败） | 换解码器 |
#[cfg(any(windows, target_os = "linux"))]
pub fn classify(err: &DecodeError, faults: &mut FaultCounter) -> Verdict {
    match err {
        DecodeError::KeyframeNeeded(KeyframeReason::BackendFrameFailed(why)) => {
            faults.consecutive += 1;
            if faults.consecutive >= HARDWARE_FAULT_LIMIT {
                Verdict::FallBack(format!(
                    "显卡连续 {} 帧没解成（最近一次：{why}）",
                    faults.consecutive
                ))
            } else {
                Verdict::AskKeyframe(err.to_string())
            }
        }
        DecodeError::KeyframeNeeded(_) => Verdict::AskKeyframe(err.to_string()),
        DecodeError::WaitingForKeyframe { .. } => Verdict::Wait,
        DecodeError::NoSurface => Verdict::Retry,
        DecodeError::Unsupported(_)
        | DecodeError::UnexpectedBSlice
        | DecodeError::ReorderNeeded { .. }
        | DecodeError::SurfaceStarvation { .. }
        | DecodeError::Backend(_) => Verdict::FallBack(err.to_string()),
    }
}

/// 映射出来的 NV12（暂存纹理）裁成画面大小的 [`Nv12`]，只拷贝，不转颜色。
///
/// `mapped` 是整块映射内存：亮度 `coded_height` 行、每行 `pitch` 字节，色度紧接着（`coded_height / 2` 行，行距相同）——
/// 和 FFmpeg 读回 D3D11 NV12 纹理的做法一样（色度起点 = `pitch × 纹理高度`）。`shown` 是去掉裁剪的画面尺寸，取偶数。
///
/// # Errors
/// 映射内存比声明的尺寸短，或画面尺寸不合法。
pub fn nv12_from_mapped(
    mapped: &[u8],
    pitch: usize,
    coded_height: usize,
    shown: (usize, usize),
) -> Result<Nv12, String> {
    let luma = pitch.saturating_mul(coded_height);
    let chroma = pitch.saturating_mul(coded_height / 2);
    if mapped.len() < luma.saturating_add(chroma) {
        return Err(format!(
            "映射出的 NV12 只有 {} 字节，行距 {pitch}、高 {coded_height} 要 {}",
            mapped.len(),
            luma.saturating_add(chroma)
        ));
    }
    let too_big = || format!("画面 {}×{} 太大", shown.0, shown.1);
    let (w16, h16) = (
        u16::try_from(shown.0).map_err(|_| too_big())? & !1,
        u16::try_from(shown.1).map_err(|_| too_big())? & !1,
    );
    if shown.0 > pitch || shown.1 > coded_height {
        return Err(format!(
            "画面 {}×{} 比映射出的 {pitch}×{coded_height} 大",
            shown.0, shown.1
        ));
    }
    let (w, h) = (usize::from(w16), usize::from(h16));
    if w == 0 || h == 0 {
        return Err(format!("画面 {}×{} 取偶数后是空的", shown.0, shown.1));
    }
    let mut data = vec![0u8; w * h * 3 / 2];
    let (dst_y, dst_uv) = data.split_at_mut(w * h);
    let (src_y, src_uv) = mapped.split_at(luma);
    // 每行只拷画面宽度那么多（行距里多出来的对齐部分不要）；色度行是交错的 UV，字节数和亮度行一样
    for (dst, src) in dst_y.chunks_exact_mut(w).zip(src_y.chunks(pitch)) {
        copy_row(dst, src);
    }
    for (dst, src) in dst_uv.chunks_exact_mut(w).zip(src_uv.chunks(pitch)) {
        copy_row(dst, src);
    }
    Nv12::new(w16, h16, data).map_err(|e| format!("画面尺寸不对：{e}"))
}

/// 拷一行：`src` 至少有 `dst` 那么长（上面已核对过行距和尺寸），不够的话保持 `dst` 为 0，不越界。
fn copy_row(dst: &mut [u8], src: &[u8]) {
    if let Some(from) = src.get(..dst.len()) {
        dst.copy_from_slice(from);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readback_mode_parses_the_switch() {
        assert_eq!(ReadbackMode::parse(None), Ok(ReadbackMode::Staging));
        assert_eq!(ReadbackMode::parse(Some("")), Ok(ReadbackMode::Staging));
        assert_eq!(
            ReadbackMode::parse(Some(" lock2d ")),
            Ok(ReadbackMode::Lock2d)
        );
        assert_eq!(
            ReadbackMode::parse(Some("via-default")),
            Ok(ReadbackMode::ViaDefault)
        );
        assert_eq!(
            ReadbackMode::parse(Some("staging")),
            Ok(ReadbackMode::Staging)
        );
        let err = ReadbackMode::parse(Some("fast")).unwrap_err();
        assert!(err.contains("fast") && err.contains("lock2d"), "{err}");
        assert_eq!(ReadbackMode::default(), ReadbackMode::Staging);
    }

    #[test]
    fn pool_size_is_dpb_plus_one_plus_held() {
        // 参考帧 4、调用方拿 2：4 + 1 + 2
        assert_eq!(pool_size(4, 2, 0), Ok(7));
        assert_eq!(pool_size(1, 0, 0), Ok(2));
        // 显卡要得更多时取显卡的
        assert_eq!(pool_size(1, 1, 8), Ok(8));
        // DXVA 下标只有 7 位
        assert_eq!(pool_size(MAX_SLOTS - 2, 1, 0), Ok(MAX_SLOTS));
        let err = pool_size(MAX_SLOTS - 1, 1, 0).unwrap_err();
        assert!(err.contains("128"), "{err}");
        assert!(pool_size(0, 0, 0).is_ok());
    }

    #[test]
    fn a_slot_is_free_only_after_every_holder_lets_go() {
        let pool = SlotPool::new(3, 7);
        assert_eq!((pool.len(), pool.is_empty(), pool.in_use()), (3, false, 0));
        let a = pool.acquire().unwrap();
        let b = pool.acquire().unwrap();
        assert_eq!((a.index(), b.index(), a.generation()), (0, 1, 7));
        // DPB 和调用方各拿一份：克隆
        let dpb_copy = Rc::clone(&a);
        drop(a);
        assert_eq!(pool.in_use(), 2, "还有一份没放，不能回到空闲");
        let c = pool.acquire().unwrap();
        assert_eq!(c.index(), 2);
        assert!(pool.acquire().is_none(), "三个都在用");
        drop(dpb_copy);
        assert_eq!(pool.in_use(), 2);
        // 空出来的是下标最小的那个
        let again = pool.acquire().unwrap();
        assert_eq!(again.index(), 0);
        drop((b, c, again));
        assert_eq!(pool.in_use(), 0);
    }

    #[test]
    fn slots_may_outlive_the_pool_without_harm() {
        let pool = SlotPool::new(1, 1);
        let s = pool.acquire().unwrap();
        drop(pool);
        drop(s);
        assert!(SlotPool::new(0, 0).acquire().is_none());
    }

    /// 暂存纹理：行距 8（比宽度 6 多出对齐），高 4，画面 6×4 里取 6×2（裁掉下面两行）。
    /// 预期值手算：亮度第 r 行第 c 列 = 10·r + c；色度第 r 行第 c 列 = 100 + 10·r + c；
    /// 裁成 6×2：亮度取第 0、1 行的前 6 个，色度取第 0 行的前 6 个（2 行亮度对应 1 行色度）。
    #[test]
    fn nv12_rows_are_unpadded_and_chroma_follows_the_whole_texture() {
        let (pitch, coded_h) = (8usize, 4usize);
        let mut mapped = Vec::new();
        for r in 0..coded_h {
            for c in 0..pitch {
                mapped.push(u8::try_from(10 * r + c).unwrap());
            }
        }
        for r in 0..coded_h / 2 {
            for c in 0..pitch {
                mapped.push(u8::try_from(100 + 10 * r + c).unwrap());
            }
        }
        let nv12 = nv12_from_mapped(&mapped, pitch, coded_h, (6, 2)).unwrap();
        assert_eq!((nv12.width(), nv12.height()), (6, 2));
        assert_eq!(
            nv12.data(),
            &[0, 1, 2, 3, 4, 5, 10, 11, 12, 13, 14, 15, 100, 101, 102, 103, 104, 105]
        );
        // 奇数画面尺寸取偶数
        let odd = nv12_from_mapped(&mapped, pitch, coded_h, (5, 3)).unwrap();
        assert_eq!((odd.width(), odd.height()), (4, 2));
    }

    /// 和 `Nv12::from_planes`（旧写法）逐字节相同（行距不是 16 的倍数，宽度也不整齐）。
    #[test]
    fn mapped_copy_matches_from_planes() {
        let (pitch, coded_h) = (200usize, 36usize);
        let mapped: Vec<u8> = (0..pitch * coded_h * 3 / 2)
            .map(|i| u8::try_from((i * 7 + i / 13) % 251).unwrap())
            .collect();
        let plain = nv12_from_mapped(&mapped, pitch, coded_h, (178, 34)).unwrap();
        // 和 Nv12::from_planes（旧写法）也一样
        let (y, uv) = mapped.split_at(pitch * coded_h);
        let old = Nv12::from_planes(178, 34, y, pitch, uv, pitch).unwrap();
        assert_eq!(plain, old);
    }

    #[test]
    fn config_choice_takes_the_short_slice_format() {
        let cfg = |raw, spec| ConfigInfo {
            bitstream_raw: raw,
            decoder_specific: spec,
            min_render_targets: 0,
        };
        assert_eq!(choose_config(&[cfg(1, 0), cfg(2, 0), cfg(2, 1)]), Ok(1));
        let why = choose_config(&[cfg(1, 0), cfg(1, 0)]).unwrap_err();
        assert!(
            why.contains("[1、1]") && why.contains("系统解码器"),
            "{why}"
        );
        assert!(choose_config(&[]).unwrap_err().contains("[]"));
    }

    #[test]
    fn texture_layout_bit_is_bit_14() {
        assert!(!single_texture_wanted(0));
        assert!(!single_texture_wanted(!(1 << 14)));
        assert!(single_texture_wanted(1 << 14));
        assert!(single_texture_wanted(u16::MAX));
    }

    #[test]
    fn busy_hresults_are_pending_and_still_drawing() {
        // E_PENDING = 0x8000000A，D3DERR_WASSTILLDRAWING = 0x8876021C
        assert!(is_busy_hresult(0x8000_000Au32.cast_signed()));
        assert!(is_busy_hresult(0x8876_021Cu32.cast_signed()));
        assert!(!is_busy_hresult(0));
        assert!(!is_busy_hresult(0x8007_000Eu32.cast_signed())); // E_OUTOFMEMORY
    }

    #[test]
    fn d3d11_switch_is_off_unless_one() {
        assert!(d3d11_decode_enabled(Some("1")));
        assert!(d3d11_decode_enabled(None));
        assert!(d3d11_decode_enabled(Some("")));
        assert!(d3d11_decode_enabled(Some("true")));
        assert!(!d3d11_decode_enabled(Some("0")));
        assert!(!d3d11_decode_enabled(Some(" 0 ")));
    }

    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn stream_problems_ask_for_a_keyframe_and_never_fall_back() {
        let mut faults = FaultCounter::default();
        for reason in [
            KeyframeReason::NoKeyframeYet,
            KeyframeReason::FrameNumGap {
                expected: 2,
                got: 3,
            },
            KeyframeReason::MissingReference,
            KeyframeReason::BadBitstream("x".into()),
            KeyframeReason::SequenceChange,
            KeyframeReason::DpbOverflow,
        ] {
            let v = classify(&DecodeError::KeyframeNeeded(reason), &mut faults);
            assert!(matches!(v, Verdict::AskKeyframe(_)), "{v:?}");
        }
        // 流的问题不累计硬件故障
        assert_eq!(faults.consecutive(), 0);
        assert_eq!(
            classify(&DecodeError::WaitingForKeyframe { dropped: 5 }, &mut faults),
            Verdict::Wait
        );
        assert_eq!(
            classify(&DecodeError::NoSurface, &mut faults),
            Verdict::Retry
        );
    }

    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn repeated_frame_failures_become_a_hardware_fault_and_a_good_frame_resets() {
        let fail = DecodeError::KeyframeNeeded(KeyframeReason::BackendFrameFailed("忙超时".into()));
        let mut faults = FaultCounter::default();
        for _ in 0..HARDWARE_FAULT_LIMIT - 1 {
            assert!(matches!(
                classify(&fail, &mut faults),
                Verdict::AskKeyframe(_)
            ));
        }
        faults.frame_ok();
        assert_eq!(faults.consecutive(), 0);
        for _ in 0..HARDWARE_FAULT_LIMIT - 1 {
            assert!(matches!(
                classify(&fail, &mut faults),
                Verdict::AskKeyframe(_)
            ));
        }
        let verdict = classify(&fail, &mut faults);
        assert!(
            matches!(&verdict, Verdict::FallBack(why) if why.contains("连续 3 帧") && why.contains("忙超时")),
            "{verdict:?}"
        );
    }

    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn unusable_hardware_and_unsupported_streams_fall_back_with_a_reason() {
        let mut faults = FaultCounter::default();
        for err in [
            DecodeError::Unsupported("隔行".into()),
            DecodeError::UnexpectedBSlice,
            DecodeError::ReorderNeeded {
                poc: 1,
                previous: 2,
            },
            DecodeError::SurfaceStarvation { retries: 9 },
            DecodeError::Backend("设备丢了".into()),
        ] {
            let verdict = classify(&err, &mut faults);
            assert!(
                matches!(&verdict, Verdict::FallBack(why) if !why.is_empty()),
                "{err:?} -> {verdict:?}"
            );
        }
    }

    #[test]
    fn nv12_rejects_short_or_inconsistent_mappings() {
        let short = nv12_from_mapped(&[0; 10], 8, 4, (4, 4)).unwrap_err();
        assert!(short.contains("10"), "{short}");
        let big = nv12_from_mapped(&[0; 48], 8, 4, (9, 4)).unwrap_err();
        assert!(big.contains("比"), "{big}");
        assert!(nv12_from_mapped(&[0; 48], 8, 4, (8, 5)).is_err());
        assert!(nv12_from_mapped(&[0; 48], 8, 4, (70_000, 4)).is_err());
        assert!(nv12_from_mapped(&[0; 48], 8, 4, (0, 0)).is_err());
    }
}
