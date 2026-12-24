//! 用显卡显示 NV12 画面（OpenGL 系统胶水）：两张纹理（亮度 R8、交错色度 RG8），片元着色器按 BT.601
//! 有限范围转成 RGB，和编码端（采集按 BT.601 转 YUV）、CPU 上的 [`peerdesk_core::frame::nv12_to_rgb`] 一致。
//!
//! 为什么（2026-11-25）：控制端解码后在 CPU 上转 RGB、再转成界面的格式，1872×1170 每帧 30–50 ms；
//! 被控端改按原分辨率编码后像素多一倍多。业内（WebRTC、Chromium）解码出的 YUV 直接交给显卡转颜色。
//! 上传的数据也只有 RGBA 的 3/8。
//!
//! 只在有 OpenGL 上下文时能跑（界面里），覆盖率统计不含这个文件，由界面截图测试和实机验证。

#![allow(unsafe_code)]

use glow::HasContext as _;
use peerdesk_core::frame::{GpuFrame, Nv12};
use std::sync::Arc;

#[cfg(target_os = "macos")]
mod direct;
#[cfg(all(windows, feature = "soft"))]
pub(crate) mod dx;

/// 画一个铺满视口的矩形，顶点由 `gl_VertexID` 生成（不需要顶点缓冲）。
const VERTEX: &str = r"
out vec2 v_uv;
void main() {
    vec2 p = vec2(float((gl_VertexID & 1) * 2 - 1), float((gl_VertexID >> 1) * 2 - 1));
    v_uv = vec2((p.x + 1.0) * 0.5, (1.0 - p.y) * 0.5);
    gl_Position = vec4(p, 0.0, 1.0);
}
";

/// BT.601 有限范围：Y 16–235、UV 16–240。系数和 `nv12_to_rgb` 的整数系数一样（×256 取整前的值）。
///
/// 放大显示时（`u_sharp` 非 0）亮度用 Catmull-Rom 三次插值，不用双线性：双线性放大把字的边缘抹软，
/// 真实的代码页、中文网页、终端画面放大 1.09–1.5 倍，边缘陡度只剩 81–86%，Catmull-Rom 是 95–102%
/// （`docs/research/V1-display.md`）。mpv、浏览器的高质量缩放也是三次插值一类。色度本来只有一半分辨率，
/// 照旧双线性。写法是常见的 9 次取样：中间两个权重同号，合成一次双线性取样（纹理要线性过滤、边缘夹紧）。
/// 坐标要 highp：mediump 只有 10 位尾数，2000 多像素宽的纹理上会错位。
const FRAGMENT: &str = r"
#ifdef GL_ES
precision highp float;
#endif
#ifdef IOSURFACE
uniform sampler2DRect u_y;
uniform sampler2DRect u_uv;
#define SAMPLE(tex, coord) texture(tex, (coord) * vec2(textureSize(tex)))
#define LUMA_SIZE vec2(textureSize(u_y))
#else
uniform sampler2D u_y;
uniform sampler2D u_uv;
#define SAMPLE(tex, coord) texture(tex, coord)
#define LUMA_SIZE vec2(textureSize(u_y, 0))
#endif
uniform int u_sharp;
in vec2 v_uv;
out vec4 out_color;
float luma_catmull_rom(vec2 uv) {
    vec2 size = LUMA_SIZE;
    vec2 p = uv * size;
    vec2 t1 = floor(p - 0.5) + 0.5;
    vec2 f = p - t1;
    vec2 w0 = f * (-0.5 + f * (1.0 - 0.5 * f));
    vec2 w1 = 1.0 + f * f * (-2.5 + 1.5 * f);
    vec2 w2 = f * (0.5 + f * (2.0 - 1.5 * f));
    vec2 w3 = f * f * (-0.5 + 0.5 * f);
    vec2 w12 = w1 + w2;
    vec2 t0 = (t1 - 1.0) / size;
    vec2 t3 = (t1 + 2.0) / size;
    vec2 t12 = (t1 + w2 / w12) / size;
    return SAMPLE(u_y, vec2(t0.x, t0.y)).r * w0.x * w0.y
         + SAMPLE(u_y, vec2(t12.x, t0.y)).r * w12.x * w0.y
         + SAMPLE(u_y, vec2(t3.x, t0.y)).r * w3.x * w0.y
         + SAMPLE(u_y, vec2(t0.x, t12.y)).r * w0.x * w12.y
         + SAMPLE(u_y, vec2(t12.x, t12.y)).r * w12.x * w12.y
         + SAMPLE(u_y, vec2(t3.x, t12.y)).r * w3.x * w12.y
         + SAMPLE(u_y, vec2(t0.x, t3.y)).r * w0.x * w3.y
         + SAMPLE(u_y, vec2(t12.x, t3.y)).r * w12.x * w3.y
         + SAMPLE(u_y, vec2(t3.x, t3.y)).r * w3.x * w3.y;
}
void main() {
    float luma = u_sharp != 0 ? luma_catmull_rom(v_uv) : SAMPLE(u_y, v_uv).r;
    float y = 1.1640625 * (luma - 0.0627451);
    vec2 c = SAMPLE(u_uv, v_uv).rg - vec2(0.5019608);
    out_color = vec4(
        clamp(vec3(
            y + 1.59765625 * c.y,
            y - 0.390625 * c.x - 0.8125 * c.y,
            y + 2.015625 * c.x), 0.0, 1.0),
        1.0);
}
";

/// 当前 GL 上下文是哪块显卡、哪个驱动（`GL_VENDOR` / `GL_RENDERER` / `GL_VERSION`），写日志用：
/// 双显卡的 Mac 上界面画在哪块卡上，影响解码出的画面要不要跨卡拷贝（见 `docs/research/M-mac-decode.md`）。
/// 必须在 GL 上下文当前有效的线程上调用。
#[must_use]
pub fn describe(gl: &glow::Context) -> String {
    // SAFETY: 调用方保证上下文当前有效；只读三个字符串。
    unsafe {
        format!(
            "{} / {} / {}",
            gl.get_parameter_string(glow::VENDOR),
            gl.get_parameter_string(glow::RENDERER),
            gl.get_parameter_string(glow::VERSION)
        )
    }
}

/// 一个窗口的 NV12 显示：着色器程序和两张纹理。在界面的绘制回调里（GL 线程上）创建、上传、绘制、销毁。
#[derive(Debug)]
pub struct Nv12Renderer {
    program: glow::Program,
    vao: glow::VertexArray,
    y: glow::Texture,
    uv: glow::Texture,
    size: (i32, i32),
    #[cfg(target_os = "macos")]
    direct: direct::Direct,
    #[cfg(all(windows, feature = "soft"))]
    direct: dx::Direct,
}

impl Nv12Renderer {
    /// 创建。`version` 是着色器开头的版本声明（例如 `#version 140`），`new_interface` 表示支持
    /// `in`/`out` 和 `gl_VertexID`（GLSL 1.40、ES 3.00 起）；不支持时返回原因，调用方改在 CPU 上转颜色。
    ///
    /// # Errors
    /// 着色器版本太老、编译或链接失败、建不了纹理。
    pub fn new(gl: &glow::Context, version: &str, new_interface: bool) -> Result<Self, String> {
        if !new_interface {
            return Err(format!(
                "OpenGL 版本太老（{}），不能用显卡转颜色",
                version.trim()
            ));
        }
        // SAFETY: 所有调用都在调用方保证当前有效的 GL 上下文上进行；创建的对象由本结构持有，
        // 由 `destroy` 在同一个上下文上删除。
        unsafe {
            let program = compile(gl, version, false)?;
            let vao = gl.create_vertex_array()?;
            let y = texture(gl, glow::TEXTURE_2D)?;
            let uv = texture(gl, glow::TEXTURE_2D)?;
            Ok(Self {
                program,
                vao,
                y,
                uv,
                size: (0, 0),
                #[cfg(target_os = "macos")]
                direct: direct::Direct::new(version),
                #[cfg(all(windows, feature = "soft"))]
                direct: dx::Direct::new(program),
            })
        }
    }

    /// 窗口连常规 YUV 着色器也无法使用时，把后续读回移回解码线程。
    pub fn disable_direct(frame: &dyn GpuFrame) {
        #[cfg(target_os = "macos")]
        {
            let any: &dyn std::any::Any = frame;
            if let Some(image) = any.downcast_ref::<crate::vt::surface::Surface>() {
                image.disable();
            }
        }
        #[cfg(all(windows, feature = "soft"))]
        if let Some(image) = dx::snapshot(frame) {
            image.disable("窗口不支持 GL 着色器");
        }
        #[cfg(not(any(target_os = "macos", all(windows, feature = "soft"))))]
        let _ = frame;
    }

    /// 导入原生 NV12。直显返回解码起始时间。驱动不支持时立刻读回同一帧，不等待下一帧。
    ///
    /// # Errors
    /// 显卡拒绝且 CPU 也无法读取该帧。
    pub fn upload_gpu(
        &mut self,
        gl: &glow::Context,
        frame: Arc<dyn GpuFrame>,
    ) -> Result<Option<std::time::Instant>, peerdesk_core::error::Error> {
        #[cfg(any(target_os = "macos", all(windows, feature = "soft")))]
        if let Some(start) = self.direct.try_surface(gl, &frame) {
            return Ok(Some(start));
        }
        self.upload(gl, &frame.read_nv12()?);
        Ok(None)
    }

    /// 上传一帧（尺寸变了重新分配纹理）。
    pub fn upload(&mut self, gl: &glow::Context, frame: &Nv12) {
        #[cfg(any(target_os = "macos", all(windows, feature = "soft")))]
        self.direct.retire(gl);
        let (w, h) = (i32::from(frame.width()), i32::from(frame.height()));
        let (luma, chroma) = frame.planes();
        let fresh = self.size != (w, h);
        // SAFETY: 纹理是本结构在同一个上下文上建的；数据长度由 Nv12 保证是 宽×高 和 宽×高/2。
        unsafe {
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            for (tex, internal, format, tw, th, data) in [
                (self.y, glow::R8, glow::RED, w, h, luma),
                (self.uv, glow::RG8, glow::RG, w / 2, h / 2, chroma),
            ] {
                gl.bind_texture(glow::TEXTURE_2D, Some(tex));
                if fresh {
                    gl.tex_image_2d(
                        glow::TEXTURE_2D,
                        0,
                        i32::try_from(internal).unwrap_or(0),
                        tw,
                        th,
                        0,
                        format,
                        glow::UNSIGNED_BYTE,
                        glow::PixelUnpackData::Slice(Some(data)),
                    );
                } else {
                    gl.tex_sub_image_2d(
                        glow::TEXTURE_2D,
                        0,
                        0,
                        0,
                        tw,
                        th,
                        format,
                        glow::UNSIGNED_BYTE,
                        glow::PixelUnpackData::Slice(Some(data)),
                    );
                }
            }
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
        }
        self.size = (w, h);
    }

    /// 画到当前视口（界面已经把视口设成画面所在的矩形，`viewport` 是它的宽高，物理像素）。
    /// 比画面大（放大显示）时亮度用三次插值。还没有上传过画面时什么都不画。
    pub fn paint(&self, gl: &glow::Context, viewport: (i32, i32)) {
        let textures = (self.program, self.y, self.uv, glow::TEXTURE_2D, self.size);
        #[cfg(any(target_os = "macos", all(windows, feature = "soft")))]
        let textures = self.direct.bindings().unwrap_or(textures);
        let (program, y, uv, target, size) = textures;
        if size == (0, 0) {
            return;
        }
        let sharp = i32::from(viewport.0 > size.0 || viewport.1 > size.1);
        // SAFETY: 程序、纹理、顶点数组都是本结构在同一个上下文上建的；画完把纹理单元恢复成 0。
        unsafe {
            gl.use_program(Some(program));
            for (unit, tex, name) in [(0u32, y, "u_y"), (1u32, uv, "u_uv")] {
                gl.active_texture(glow::TEXTURE0 + unit);
                gl.bind_texture(target, Some(tex));
                let location = gl.get_uniform_location(program, name);
                gl.uniform_1_i32(location.as_ref(), i32::try_from(unit).unwrap_or(0));
            }
            let location = gl.get_uniform_location(program, "u_sharp");
            gl.uniform_1_i32(location.as_ref(), sharp);
            gl.bind_vertex_array(Some(self.vao));
            gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
            gl.bind_vertex_array(None);
            gl.bind_texture(target, None);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(target, None);
            gl.use_program(None);
        }
    }

    /// 在同一个上下文上删除程序和纹理。
    pub fn destroy(self, gl: &glow::Context) {
        #[cfg(any(target_os = "macos", all(windows, feature = "soft")))]
        self.direct.destroy(gl);
        // SAFETY: 这些对象是本结构在同一个上下文上建的，删除后不再使用（self 被消耗）。
        unsafe {
            gl.delete_program(self.program);
            gl.delete_vertex_array(self.vao);
            gl.delete_texture(self.y);
            gl.delete_texture(self.uv);
        }
    }
}

fn compile(gl: &glow::Context, version: &str, rectangle: bool) -> Result<glow::Program, String> {
    // SAFETY: 在当前 GL 上下文创建。失败时释放已创建的着色器和程序。
    unsafe {
        let program = gl.create_program()?;
        let define = if rectangle {
            "\n#define IOSURFACE 1\n"
        } else {
            "\n"
        };

        for (kind, body) in [
            (glow::VERTEX_SHADER, VERTEX),
            (glow::FRAGMENT_SHADER, FRAGMENT),
        ] {
            let shader = match gl.create_shader(kind) {
                Ok(shader) => shader,
                Err(e) => {
                    gl.delete_program(program);
                    return Err(e);
                }
            };
            gl.shader_source(shader, &format!("{version}{define}{body}"));
            gl.compile_shader(shader);
            if !gl.get_shader_compile_status(shader) {
                let log = gl.get_shader_info_log(shader);
                gl.delete_shader(shader);
                gl.delete_program(program);
                return Err(format!("着色器编译失败：{log}"));
            }
            gl.attach_shader(program, shader);
            // The program owns a reference until deletion, even on a later failure.
            gl.delete_shader(shader);
        }
        gl.link_program(program);
        let linked = gl.get_program_link_status(program);
        if !linked {
            let log = gl.get_program_info_log(program);
            gl.delete_program(program);
            return Err(format!("着色器链接失败：{log}"));
        }

        Ok(program)
    }
}

/// 建一张纹理：线性过滤（窗口比画面小时缩小显示）、边缘夹紧。
///
/// # Safety
/// 调用方保证 GL 上下文有效。
unsafe fn texture(gl: &glow::Context, target: u32) -> Result<glow::Texture, String> {
    // SAFETY: 由调用方保证上下文有效；参数都是 GL 定义的常量。
    unsafe {
        let tex = gl.create_texture()?;
        gl.bind_texture(target, Some(tex));
        texture_params(gl, target);
        gl.bind_texture(target, None);
        Ok(tex)
    }
}

/// # Safety
/// 当前 GL 上下文已绑定目标纹理。
unsafe fn texture_params(gl: &glow::Context, target: u32) {
    // SAFETY: 同上。共享纹理和普通纹理使用同一组过滤参数。
    unsafe {
        for (param, value) in [
            (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
            (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
            (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
            (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
        ] {
            gl.tex_parameter_i32(target, param, i32::try_from(value).unwrap_or(0));
        }
    }
}
