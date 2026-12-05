//! Linux 的 VA-API、GBM 库在运行时才加载（系统胶水）。
//!
//! # 为什么
//! `cros-libva`（build.rs 里 `rustc-link-lib=dylib=va`、`va-drm`）和 `gbm-sys`（`#[link(name = "gbm")]`）让
//! 可执行文件的 `DT_NEEDED` 里硬性写上 `libva.so.2`、`libva-drm.so.2`、`libgbm.so.1`。这几个库没装的机器
//! （最小安装的桌面、容器、精简的服务器）上，系统加载器在 `main` 之前就拒绝启动，只留一句英文报错，
//! 连“用软件编码”的退路都走不到（2026-12 用户报告：Linux 客户端在没装 libva、libgbm 的机器上起不来）。
//!
//! # 做法（“implib”技术：转发桩）
//! 1. 本文件用 `global_asm!` 为 cros-libva、cros-codecs、gbm-sys 会引用的每个 C 函数各定义一个同名的小跳板：
//!    `jmp *槽`（x86_64）或 `adrp/ldr/br`（aarch64），不碰参数、返回值，所以不需要知道函数的签名；
//!    槽放在 `pdstub` 段里，和函数名连成一条记录（名字指针、槽）。
//! 2. 链接时这些符号由本文件定义，`-lva`、`-lva-drm`、`-lgbm` 不再有未解析的符号可解，rustc 默认的
//!    `--as-needed` 会把它们丢掉，`DT_NEEDED` 里就没有了。（构建机器仍要装 libva-dev、libgbm-dev：`-l` 要找得到库，
//!    和之前一样。）
//! 3. [`ensure`] 用 `dlopen`、`dlsym` 把每个槽填成真正的函数地址。库没装就返回原因（缺哪个库、装哪个包），
//!    调用方（`vaapi.rs`）把它当作“硬件编码用不了”，退回软件编码并写日志。
//!
//! 槽在没填之前指向 [`unavailable`]：它报错并终止进程，而不是跳到空地址上崩溃。正常不会走到：
//! 所有进入 cros-codecs 的路径都先调 [`ensure`]。
//!
//! # 为什么不用别的办法
//! - 给 `cros-libva`、`gbm-sys` 打补丁（`[patch]`）去掉链接指令：还是要有人提供符号，转发桩省不掉，
//!   还多了两份要跟着上游更新的 fork。
//! - 链接选项 `--unresolved-symbols=ignore-all` / `-z lazy`：未解析的函数调用在运行时由谁来解？没有人，
//!   只能自己做转发，同样要桩。
//! - 把 VA-API 放进单独的辅助进程：架构改动太大，帧要跨进程拷贝。
//!
//! 只在 x86_64、aarch64 的 Linux 上做转发桩（其他架构保持原来的硬性链接，[`ensure`] 直接成功）。
//! 覆盖率统计不含这个文件（`unsafe` 和系统接口；判断和文字在 `va_libs.rs`，全部覆盖）。
//! 防回退：`tests/no_hard_link.rs` 读测试程序自己的 `DT_NEEDED`，出现 va、gbm 就失败；打包脚本里也有同样的检查。
#![allow(unsafe_code)]

use std::ffi::{c_char, c_void, CStr, CString, OsStr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

use crate::va_libs::{self, Lib};

/// 槽还没填、函数在系统的库里没有时，跳板跳到这里：说明白再终止，不跳到空地址上崩溃。
#[no_mangle]
extern "C" fn pd_va_unavailable() -> ! {
    log::error!(
        "内部错误：调用了没有加载的 VA-API、GBM 函数（硬件编码的入口应该先检查库有没有加载上）"
    );
    std::process::abort()
}

/// `pdstub` 段里的一条记录：函数名、槽。布局要和下面汇编里写的一致。
#[repr(C)]
struct Entry {
    name: *const c_char,
    slot: AtomicUsize,
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod stubs {
    use std::arch::global_asm;

    /// 一个函数的跳板、记录和名字。
    #[cfg(target_arch = "x86_64")]
    macro_rules! tramp {
        ($name:ident) => {
            concat!(
                ".pushsection .text.pdstub_",
                stringify!($name),
                ",\"ax\",@progbits\n",
                ".globl ",
                stringify!($name),
                "\n",
                ".hidden ",
                stringify!($name),
                "\n",
                ".type ",
                stringify!($name),
                ",@function\n",
                ".p2align 4\n",
                stringify!($name),
                ":\n",
                "  jmp qword ptr [rip + .Lpdslot_",
                stringify!($name),
                "]\n",
                ".size ",
                stringify!($name),
                ", .-",
                stringify!($name),
                "\n",
                ".popsection\n",
                ".pushsection pdstub,\"aw\",@progbits\n",
                ".p2align 3\n",
                ".quad .Lpdname_",
                stringify!($name),
                "\n",
                ".Lpdslot_",
                stringify!($name),
                ":\n",
                ".quad {unavailable}\n",
                ".popsection\n",
                ".pushsection .rodata.pdstub,\"a\",@progbits\n",
                ".Lpdname_",
                stringify!($name),
                ":\n",
                ".asciz \"",
                stringify!($name),
                "\"\n",
                ".popsection\n",
            )
        };
    }

    #[cfg(target_arch = "aarch64")]
    macro_rules! tramp {
        ($name:ident) => {
            concat!(
                ".pushsection .text.pdstub_",
                stringify!($name),
                ",\"ax\",%progbits\n",
                ".globl ",
                stringify!($name),
                "\n",
                ".hidden ",
                stringify!($name),
                "\n",
                ".type ",
                stringify!($name),
                ",%function\n",
                ".p2align 4\n",
                stringify!($name),
                ":\n",
                "  adrp x16, .Lpdslot_",
                stringify!($name),
                "\n",
                "  ldr x16, [x16, :lo12:.Lpdslot_",
                stringify!($name),
                "]\n",
                "  br x16\n",
                ".size ",
                stringify!($name),
                ", .-",
                stringify!($name),
                "\n",
                ".popsection\n",
                ".pushsection pdstub,\"aw\",%progbits\n",
                ".p2align 3\n",
                ".quad .Lpdname_",
                stringify!($name),
                "\n",
                ".Lpdslot_",
                stringify!($name),
                ":\n",
                ".quad {unavailable}\n",
                ".popsection\n",
                ".pushsection .rodata.pdstub,\"a\",%progbits\n",
                ".Lpdname_",
                stringify!($name),
                ":\n",
                ".asciz \"",
                stringify!($name),
                "\"\n",
                ".popsection\n",
            )
        };
    }

    macro_rules! stubs {
        ($($name:ident),* $(,)?) => {
            global_asm!(
                $(tramp!($name),)*
                unavailable = sym super::pd_va_unavailable,
            );
        };
    }

    // libva 头文件里的全部函数（cros-libva 生成的绑定里的那一份），以及 gbm-sys 声明的全部函数。
    // 比实际用到的多：链接时 cros-libva 的 rlib 里引用哪些要看优化和裁剪，列全了才不会有漏网的 DT_NEEDED。
    // 系统的库里没有的（库版本旧）留着指向 `pd_va_unavailable`，真被调用时才报。
    stubs!(
        vaAcquireBufferHandle,
        vaAssociateSubpicture,
        vaAttachProtectedSession,
        vaBeginPicture,
        vaBufferSetNumElements,
        vaCopy,
        vaCreateBuffer,
        vaCreateBuffer2,
        vaCreateConfig,
        vaCreateContext,
        vaCreateImage,
        vaCreateMFContext,
        vaCreateProtectedSession,
        vaCreateSubpicture,
        vaCreateSurfaces,
        vaDeassociateSubpicture,
        vaDeriveImage,
        vaDestroyBuffer,
        vaDestroyConfig,
        vaDestroyContext,
        vaDestroyImage,
        vaDestroyProtectedSession,
        vaDestroySubpicture,
        vaDestroySurfaces,
        vaDetachProtectedSession,
        vaDisplayIsValid,
        vaEndPicture,
        vaErrorStr,
        vaExportSurfaceHandle,
        vaGetConfigAttributes,
        vaGetDisplayAttributes,
        vaGetDisplayDRM,
        vaGetImage,
        vaGetLibFunc,
        vaInitialize,
        vaMFAddContext,
        vaMFReleaseContext,
        vaMFSubmit,
        vaMapBuffer,
        vaMaxNumConfigAttributes,
        vaMaxNumDisplayAttributes,
        vaMaxNumEntrypoints,
        vaMaxNumImageFormats,
        vaMaxNumProfiles,
        vaMaxNumSubpictureFormats,
        vaProtectedSessionExecute,
        vaPutImage,
        vaQueryConfigAttributes,
        vaQueryConfigEntrypoints,
        vaQueryConfigProfiles,
        vaQueryDisplayAttributes,
        vaQueryImageFormats,
        vaQueryProcessingRate,
        vaQuerySubpictureFormats,
        vaQuerySurfaceAttributes,
        vaQuerySurfaceError,
        vaQuerySurfaceStatus,
        vaQueryVendorString,
        vaQueryVideoProcFilterCaps,
        vaQueryVideoProcFilters,
        vaQueryVideoProcPipelineCaps,
        vaReleaseBufferHandle,
        vaRenderPicture,
        vaSetDisplayAttributes,
        vaSetDriverName,
        vaSetErrorCallback,
        vaSetImagePalette,
        vaSetInfoCallback,
        vaSetSubpictureChromakey,
        vaSetSubpictureGlobalAlpha,
        vaSetSubpictureImage,
        vaSyncBuffer,
        vaSyncSurface,
        vaSyncSurface2,
        vaTerminate,
        vaUnmapBuffer,
        gbm_bo_create,
        gbm_bo_create_with_modifiers,
        gbm_bo_create_with_modifiers2,
        gbm_bo_destroy,
        gbm_bo_get_bpp,
        gbm_bo_get_device,
        gbm_bo_get_fd,
        gbm_bo_get_fd_for_plane,
        gbm_bo_get_format,
        gbm_bo_get_handle,
        gbm_bo_get_handle_for_plane,
        gbm_bo_get_height,
        gbm_bo_get_modifier,
        gbm_bo_get_offset,
        gbm_bo_get_plane_count,
        gbm_bo_get_stride,
        gbm_bo_get_stride_for_plane,
        gbm_bo_get_user_data,
        gbm_bo_get_width,
        gbm_bo_import,
        gbm_bo_map,
        gbm_bo_set_user_data,
        gbm_bo_unmap,
        gbm_bo_write,
        gbm_create_device,
        gbm_device_destroy,
        gbm_device_get_backend_name,
        gbm_device_get_fd,
        gbm_device_get_format_modifier_plane_count,
        gbm_device_is_format_supported,
        gbm_format_get_name,
        gbm_surface_create,
        gbm_surface_create_with_modifiers,
        gbm_surface_create_with_modifiers2,
        gbm_surface_destroy,
        gbm_surface_has_free_buffers,
        gbm_surface_lock_front_buffer,
        gbm_surface_release_buffer,
    );
}

/// 加载结果：整个进程只加载一次。
static LOADED: OnceLock<Result<(), String>> = OnceLock::new();

/// 确保 VA-API、GBM 库已经加载、转发桩已经接上。**调用 cros-codecs 的任何东西之前必须先调用。**
/// 环境变量 `PEERDESK_LIBVA_DIR` 指定库所在的目录（装在非标准位置，或测试里模拟“没装”）。
///
/// # Errors
/// 库没装、或者缺函数：缺哪个库、装哪个包（给用户看的话）。
pub fn ensure() -> Result<(), String> {
    LOADED
        .get_or_init(|| load(std::env::var_os(va_libs::DIR_ENV).as_deref()))
        .clone()
}

#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
fn load(_dir: Option<&OsStr>) -> Result<(), String> {
    // 没有转发桩的架构：库是硬性链接的，能启动就说明库在
    Ok(())
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
extern "C" {
    static __start_pdstub: Entry;
    static __stop_pdstub: Entry;
}

/// 所有记录。
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
fn entries() -> &'static [Entry] {
    // SAFETY: `pdstub` 段由上面的 `global_asm!` 生成，里面只有 `Entry` 大小（16 字节）对齐 8 的记录；
    // 链接器给的 `__start_pdstub`、`__stop_pdstub` 是段的头和尾，段在程序的整个运行期间有效、只被本文件读写
    // （槽是原子类型）。两个地址在同一个段里，差是 16 的整数倍。
    unsafe {
        let start = std::ptr::addr_of!(__start_pdstub);
        let stop = std::ptr::addr_of!(__stop_pdstub);
        let len = usize::try_from(stop.offset_from(start)).unwrap_or(0);
        std::slice::from_raw_parts(start, len)
    }
}

/// 用 `dlopen` 打开一个库（立即解析，缺依赖在这里就报）。
fn open(lib: Lib, dir: Option<&OsStr>) -> Result<*mut c_void, String> {
    let name = va_libs::open_name(lib, dir);
    let c = CString::new(name.to_string_lossy().into_owned())
        .map_err(|_| "库路径里有空字符".to_owned())?;
    // SAFETY: `c` 是以 0 结尾的字符串，在调用期间有效；dlopen 对任意名字都是安全的（失败返回空指针）。
    let handle = unsafe { libc::dlopen(c.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
    if handle.is_null() {
        Err(last_error())
    } else {
        Ok(handle)
    }
}

/// `dlerror` 的文字（加载器自己的说明，写进日志给排查用）。
fn last_error() -> String {
    // SAFETY: dlerror 返回空指针或者指向以 0 结尾的字符串（到下一次 dl* 调用前有效），马上拷贝出来。
    unsafe {
        let p = libc::dlerror();
        if p.is_null() {
            "未知原因".to_owned()
        } else {
            CStr::from_ptr(p).to_string_lossy().into_owned()
        }
    }
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
fn load(dir: Option<&OsStr>) -> Result<(), String> {
    let mut failed: Vec<(Lib, String)> = Vec::new();
    let mut handles: Vec<(Lib, *mut c_void)> = Vec::new();
    for lib in va_libs::ALL {
        match open(lib, dir) {
            Ok(h) => handles.push((lib, h)),
            Err(why) => failed.push((lib, why)),
        }
    }
    if !failed.is_empty() {
        let text = va_libs::unavailable_message(&failed);
        log::warn!("{text}");
        return Err(text);
    }
    // 填槽。系统的库里没有的函数（库版本旧）保持指向 pd_va_unavailable：桩表是超集，不用的函数缺了不影响。
    let mut resolved: Vec<String> = Vec::new();
    for entry in entries() {
        // SAFETY: `name` 指向 `.rodata` 里以 0 结尾的函数名，永远有效。
        let name = unsafe { CStr::from_ptr(entry.name) };
        let text = name.to_string_lossy().into_owned();
        let lib = va_libs::lib_for_symbol(&text);
        let Some(handle) = handles.iter().find(|(l, _)| *l == lib).map(|(_, h)| *h) else {
            continue;
        };
        // SAFETY: handle 是 dlopen 返回的有效句柄（程序结束前不关闭），name 以 0 结尾。
        let address = unsafe { libc::dlsym(handle, name.as_ptr()) };
        if address.is_null() {
            log::debug!("{} 里没有 {text}", lib.soname);
            continue;
        }
        entry.slot.store(address as usize, Ordering::Release);
        resolved.push(text);
    }
    // 编码、解码一定要用的函数缺了，就是库太旧，不能用：现在说，不要等到调用时终止进程
    for needed in REQUIRED {
        if !resolved.iter().any(|r| r == needed) {
            let text = va_libs::too_old_message(va_libs::lib_for_symbol(needed), needed);
            log::warn!("{text}");
            return Err(text);
        }
    }
    Ok(())
}

/// 编码、解码一定要有的函数：缺了说明库太旧。
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
const REQUIRED: &[&str] = &[
    "vaInitialize",
    "vaTerminate",
    "vaGetDisplayDRM",
    "vaCreateConfig",
    "vaCreateContext",
    "vaCreateSurfaces",
    "vaCreateBuffer",
    "vaBeginPicture",
    "vaRenderPicture",
    "vaEndPicture",
    "vaSyncSurface",
    "gbm_create_device",
    "gbm_bo_create",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    #[test]
    fn every_stub_has_a_name_and_a_lib() {
        let all = entries();
        assert!(all.len() > 100, "{}", all.len());
        for e in all {
            // SAFETY: name 是 `.rodata` 里的有效字符串
            let n = unsafe { CStr::from_ptr(e.name) }.to_string_lossy();
            assert!(n.starts_with("va") || n.starts_with("gbm_"), "{n}");
        }
    }

    /// 指向不存在的目录：三个库都加载不上，原因写明缺哪个、装哪个包，不崩溃。
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    #[test]
    fn missing_libraries_give_a_reason_and_do_not_crash() {
        let err = load(Some(OsStr::new("/nonexistent-peerdesk-va"))).unwrap_err();
        assert!(
            err.contains("未找到 libva.so.2、libva-drm.so.2、libgbm.so.1"),
            "{err}"
        );
        assert!(err.contains("用软件编码"), "{err}");
        assert!(
            err.contains("sudo apt install libva2 libva-drm2 libgbm1"),
            "{err}"
        );
        assert!(
            err.contains("/nonexistent-peerdesk-va/libva.so.2"),
            "加载器的原话：{err}"
        );
    }

    /// 库在的机器上：转发桩真的把调用转到了系统的 libva（`vaErrorStr(0)` 是 "success"）。
    /// 库不在的机器（CI 之外的最小系统）上跳过，不算失败。
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    #[test]
    fn stubs_forward_to_the_real_library_when_it_is_installed() {
        extern "C" {
            fn vaErrorStr(status: i32) -> *const c_char;
        }
        if ensure().is_err() {
            return;
        }
        // SAFETY: vaErrorStr 对任意状态码返回静态字符串。
        let text = unsafe { CStr::from_ptr(vaErrorStr(0)) }
            .to_string_lossy()
            .into_owned();
        assert!(text.contains("success"), "{text}");
    }
}
