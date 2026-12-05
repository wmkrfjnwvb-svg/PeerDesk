//! Linux（X11）后端：每个节拍 GetImage 读整个根窗口。只用来在本地核对录制、打包、展开这条链路，
//! Linux 语料本身还是 capture/scenes.sh（ffmpeg x11grab）采的。

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{ConnectionExt, ImageFormat, Window};
use x11rb::rust_connection::RustConnection;

use crate::Backend;

struct X11 {
    conn: RustConnection,
    root: Window,
    w: u16,
    h: u16,
}

pub fn open() -> Result<Box<dyn Backend>, String> {
    let (conn, screen) = x11rb::connect(None).map_err(|e| format!("连不上 X 服务器：{e}"))?;
    let s = conn.setup().roots.get(screen).ok_or("没有屏幕")?;
    let (root, w, h, depth) = (s.root, s.width_in_pixels, s.height_in_pixels, s.root_depth);
    if depth != 24 && depth != 32 {
        return Err(format!("只支持 24/32 位色深（现在是 {depth}）"));
    }
    Ok(Box::new(X11 { conn, root, w, h }))
}

impl Backend for X11 {
    fn size(&self) -> (u32, u32) {
        (u32::from(self.w), u32::from(self.h))
    }

    fn poll(&mut self, out: &mut Vec<u8>) -> Result<bool, String> {
        let img = self
            .conn
            .get_image(ImageFormat::Z_PIXMAP, self.root, 0, 0, self.w, self.h, !0)
            .map_err(|e| e.to_string())?
            .reply()
            .map_err(|e| e.to_string())?;
        let len = usize::from(self.w) * usize::from(self.h) * 4;
        if img.data.len() != len {
            return Err(format!("GetImage 返回 {} 字节，应当是 {len}", img.data.len()));
        }
        out.clear();
        out.extend_from_slice(&img.data);
        for p in out.chunks_exact_mut(4) {
            p[3] = 0;
        }
        Ok(true)
    }

    fn describe(&self) -> String {
        "X11 GetImage（每个节拍读整屏）".into()
    }
}

pub fn env() -> Result<(), String> {
    let b = open()?;
    let (w, h) = b.size();
    println!("显示器 0：{w}x{h}，缩放 1（X11）");
    Ok(())
}

pub fn command(cmd: &str, _args: &[String]) -> Result<(), String> {
    Err(format!("未知命令或这个系统上没有：{cmd}"))
}
