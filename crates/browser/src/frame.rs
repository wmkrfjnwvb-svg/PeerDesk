//! 画面帧：screencast 的 JPEG、captureScreenshot 的 PNG 解码成 BGRA。
//!
//! CDP 把图片放在 JSON 的字符串里（base64）。解码在调用方的阻塞线程里做（见 `Frames::next`），
//! 不占事件循环。

use std::time::Instant;

use zune_core::bytestream::ZCursor;
use zune_core::colorspace::ColorSpace;
use zune_core::options::DecoderOptions;
use zune_jpeg::JpegDecoder;

use crate::browser::TabId;
use crate::Error;

/// 一帧画面。
#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    /// 来自哪个标签。
    pub tab: TabId,
    /// 宽（像素）。
    pub width: u32,
    /// 高（像素）。
    pub height: u32,
    /// BGRA，每行 `width * 4` 字节，没有填充。
    pub bgra: Vec<u8>,
    /// Chrome 合成出这一帧的时间（Unix 时间，秒）。截图没有。
    pub captured_at: Option<f64>,
    /// 我们收到这一帧的时刻（解码前）。量输入到出帧的延迟用它。
    pub received_at: Instant,
    /// 压缩后的大小（JPEG 或 PNG 的字节数）。
    pub encoded_bytes: usize,
    /// 无损帧（PNG 截图）为 true，screencast 的 JPEG 帧为 false。
    pub lossless: bool,
}

/// 一张解码好的图片。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Image {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) bgra: Vec<u8>,
}

/// 标准 base64（带 `=` 填充）解码。
pub(crate) fn base64_decode(text: &str) -> Result<Vec<u8>, Error> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;
    let mut padded = false;
    for c in text.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => {
                padded = true;
                continue;
            }
            other => {
                return Err(Error::Decode(format!(
                    "base64 里有不认识的字符 0x{other:02x}"
                )))
            }
        };
        if padded {
            return Err(Error::Decode("base64 的填充后面还有数据".into()));
        }
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            let [byte, ..] = (acc >> bits).to_le_bytes();
            out.push(byte);
            acc &= (1 << bits) - 1;
        }
    }
    Ok(out)
}

fn check_size(width: u32, height: u32, len: usize, what: &str) -> Result<(), Error> {
    let expect = u64::from(width) * u64::from(height) * 4;
    if u64::try_from(len).ok() != Some(expect) || width == 0 || height == 0 {
        return Err(Error::Decode(format!(
            "{what} 解出来 {len} 字节，和 {width}×{height} 对不上"
        )));
    }
    Ok(())
}

/// JPEG → BGRA。
pub(crate) fn decode_jpeg(bytes: &[u8]) -> Result<Image, Error> {
    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::BGRA);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes), options);
    let bgra = decoder
        .decode()
        .map_err(|e| Error::Decode(format!("JPEG：{e:?}")))?;
    let (width, height) = decoder
        .info()
        .map_or((0, 0), |i| (u32::from(i.width), u32::from(i.height)));
    check_size(width, height, bgra.len(), "JPEG")?;
    Ok(Image {
        width,
        height,
        bgra,
    })
}

/// PNG → BGRA。
pub(crate) fn decode_png(bytes: &[u8]) -> Result<Image, Error> {
    let fail = |e: png::DecodingError| Error::Decode(format!("PNG：{e}"));
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    // 调色板、灰度展开成 8 位的 RGB(A)，16 位的去掉低 8 位。
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().map_err(fail)?;
    let mut buf = vec![0; reader.output_buffer_size().unwrap_or(0)];
    let info = reader.next_frame(&mut buf).map_err(fail)?;
    buf.truncate(info.buffer_size());
    let bgra = to_bgra(&buf, info.color_type);
    check_size(info.width, info.height, bgra.len(), "PNG")?;
    Ok(Image {
        width: info.width,
        height: info.height,
        bgra,
    })
}

/// 8 位的 PNG 像素 → BGRA。
fn to_bgra(pixels: &[u8], color: png::ColorType) -> Vec<u8> {
    let mut out = Vec::with_capacity(pixels.len() / color.samples() * 4);
    match color {
        png::ColorType::Rgba => {
            for p in pixels.chunks_exact(4) {
                if let [r, g, b, a] = *p {
                    out.extend_from_slice(&[b, g, r, a]);
                }
            }
        }
        // 展开之后不会再有调色板；万一有，按 RGB 处理（调色板展开成的就是 RGB）。
        png::ColorType::Rgb | png::ColorType::Indexed => {
            for p in pixels.chunks_exact(3) {
                if let [r, g, b] = *p {
                    out.extend_from_slice(&[b, g, r, 255]);
                }
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for p in pixels.chunks_exact(2) {
                if let [v, a] = *p {
                    out.extend_from_slice(&[v, v, v, a]);
                }
            }
        }
        png::ColorType::Grayscale => {
            for v in pixels {
                out.extend_from_slice(&[*v, *v, *v, 255]);
            }
        }
    }
    out
}

/// 测试用的 16×8 JPEG（左半红、右半蓝），base64。
#[cfg(test)]
pub(crate) const JPEG_16X8: &str = "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAIBAQEBAQIBAQECAgICAgQDAgICAgUEBAMEBgUGBgYFBgYGBwkIBgcJBwYGCAsICQoKCgoKBggLDAsKDAkKCgr/2wBDAQICAgICAgUDAwUKBwYHCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgr/wAARCAAIABADASIAAhEBAxEB/8QAHwAAAQUBAQEBAQEAAAAAAAAAAAECAwQFBgcICQoL/8QAtRAAAgEDAwIEAwUFBAQAAAF9AQIDAAQRBRIhMUEGE1FhByJxFDKBkaEII0KxwRVS0fAkM2JyggkKFhcYGRolJicoKSo0NTY3ODk6Q0RFRkdISUpTVFVWV1hZWmNkZWZnaGlqc3R1dnd4eXqDhIWGh4iJipKTlJWWl5iZmqKjpKWmp6ipqrKztLW2t7i5usLDxMXGx8jJytLT1NXW19jZ2uHi4+Tl5ufo6erx8vP09fb3+Pn6/8QAHwEAAwEBAQEBAQEBAQAAAAAAAAECAwQFBgcICQoL/8QAtREAAgECBAQDBAcFBAQAAQJ3AAECAxEEBSExBhJBUQdhcRMiMoEIFEKRobHBCSMzUvAVYnLRChYkNOEl8RcYGRomJygpKjU2Nzg5OkNERUZHSElKU1RVVldYWVpjZGVmZ2hpanN0dXZ3eHl6goOEhYaHiImKkpOUlZaXmJmaoqOkpaanqKmqsrO0tba3uLm6wsPExcbHyMnK0tPU1dbX2Nna4uPk5ebn6Onq8vP09fb3+Pn6/9oADAMBAAIRAxEAPwD4vr5Door+qP2Zf/NV/wDcj/7uH9qftDP+aZ/7nf8A3UP/2Q==";

#[cfg(test)]
mod tests {
    use super::*;

    /// 16×8 的 JPEG（质量 95）：左半红，右半蓝。用 Python 的 PIL 生成。

    #[test]
    fn base64_roundtrips_known_vectors() {
        // RFC 4648 第 10 节的测试向量。
        for (text, plain) in [
            ("", ""),
            ("Zg==", "f"),
            ("Zm8=", "fo"),
            ("Zm9v", "foo"),
            ("Zm9vYg==", "foob"),
            ("Zm9vYmE=", "fooba"),
            ("Zm9vYmFy", "foobar"),
        ] {
            assert_eq!(base64_decode(text).unwrap(), plain.as_bytes(), "{text}");
        }
        assert_eq!(base64_decode("+/+/").unwrap(), [0xfb, 0xff, 0xbf]);
    }

    #[test]
    fn base64_rejects_garbage() {
        let err = base64_decode("Zm9v!").unwrap_err();
        assert!(err.to_string().contains("0x21"), "{err}");
        let err = base64_decode("Zg==Zg").unwrap_err();
        assert!(err.to_string().contains("填充后面"), "{err}");
    }

    #[test]
    fn jpeg_decodes_to_bgra_with_the_right_size_and_colors() {
        let image = decode_jpeg(&base64_decode(JPEG_16X8).unwrap()).unwrap();
        assert_eq!((image.width, image.height), (16, 8));
        assert_eq!(image.bgra.len(), 16 * 8 * 4);
        let px = |x: usize, y: usize| {
            let i = (y * 16 + x) * 4;
            [
                image.bgra[i],
                image.bgra[i + 1],
                image.bgra[i + 2],
                image.bgra[i + 3],
            ]
        };
        // 左边红（BGRA 里 R 在第三个字节），右边蓝；JPEG 有损，留余量。
        let [b, g, r, a] = px(2, 4);
        assert!(r > 230 && g < 30 && b < 30 && a == 255, "{:?}", px(2, 4));
        let [b, g, r, _] = px(13, 4);
        assert!(b > 230 && g < 30 && r < 30, "{:?}", px(13, 4));
    }

    #[test]
    fn broken_jpeg_is_an_error() {
        let err = decode_jpeg(b"\xff\xd8\xff not really").unwrap_err();
        assert!(err.to_string().contains("JPEG"), "{err}");
    }

    fn png_of(color: png::ColorType, depth: png::BitDepth, w: u32, h: u32, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut out, w, h);
            enc.set_color(color);
            enc.set_depth(depth);
            if color == png::ColorType::Indexed {
                enc.set_palette(vec![10, 20, 30, 40, 50, 60]);
            }
            let mut writer = enc.write_header().unwrap();
            writer.write_image_data(data).unwrap();
        }
        out
    }

    #[test]
    fn png_of_every_color_type_becomes_bgra() {
        use png::{BitDepth as D, ColorType as C};
        let cases: [(C, D, Vec<u8>, [u8; 4]); 6] = [
            (C::Rgba, D::Eight, vec![1, 2, 3, 4], [3, 2, 1, 4]),
            (C::Rgb, D::Eight, vec![1, 2, 3], [3, 2, 1, 255]),
            (C::Grayscale, D::Eight, vec![7], [7, 7, 7, 255]),
            (C::GrayscaleAlpha, D::Eight, vec![7, 9], [7, 7, 7, 9]),
            // 16 位只留高 8 位。
            (C::Rgb, D::Sixteen, vec![1, 0, 2, 0, 3, 0], [3, 2, 1, 255]),
            // 调色板展开成 RGB：第 2 个颜色是 (40, 50, 60)。
            (C::Indexed, D::Eight, vec![1], [60, 50, 40, 255]),
        ];
        for (color, depth, data, expect) in cases {
            let image = decode_png(&png_of(color, depth, 1, 1, &data)).unwrap();
            assert_eq!((image.width, image.height), (1, 1));
            assert_eq!(image.bgra, expect, "{color:?} {depth:?}");
        }
    }

    #[test]
    fn broken_png_is_an_error() {
        let err = decode_png(b"\x89PNG\r\n\x1a\n broken").unwrap_err();
        assert!(err.to_string().contains("PNG"), "{err}");
        let mut good = png_of(png::ColorType::Rgb, png::BitDepth::Eight, 2, 2, &[0; 12]);
        good.truncate(good.len() - 20);
        assert!(decode_png(&good).is_err());
    }

    #[test]
    fn size_mismatch_is_an_error() {
        assert!(check_size(2, 2, 16, "X").is_ok());
        let err = check_size(2, 2, 15, "X").unwrap_err();
        assert!(err.to_string().contains("15 字节，和 2×2 对不上"), "{err}");
        assert!(check_size(0, 0, 0, "X").is_err(), "空图片不算一帧");
    }

    #[test]
    fn indexed_pixels_fall_back_to_rgb() {
        // 设了展开就不会出现；兜底按 RGB 处理，长度照算。
        assert_eq!(to_bgra(&[1, 2, 3], png::ColorType::Indexed), [3, 2, 1, 255]);
    }
}
