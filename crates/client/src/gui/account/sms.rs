//! 发送接口可能只下发图形码。只有拿到短信 challenge 才能显示“已发送”或用于登录。
//! 图像在账户线程中限量解码。图形码答案、挑战标识和手机号不写入磁盘。
use super::*;
use base64::Engine;
use eframe::egui::{Color32, ColorImage};
use std::sync::Arc;

#[derive(Clone, Default)]
pub(in crate::gui) enum SmsStep {
    #[default]
    Idle,
    Picture(Picture),
    Sent {
        at: u64,
    },
}

#[derive(Clone)]
pub(in crate::gui) struct Picture {
    id: String,
    pub image: Arc<ColorImage>,
    pub expires_at: u64,
    pub wrong: bool,
}

pub(in crate::gui) fn valid_answer(text: &str) -> bool {
    text.len() == 5 && text.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn image(encoded: &str) -> Option<ColorImage> {
    const SIZE: [usize; 2] = [190, 64];
    const PIXELS: usize = 190 * 64;
    if encoded.len() > 65536 {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .ok()?;
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_limits(png::Limits { bytes: 1024 * 1024 });
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    if reader.info().size() != (190, 64) || reader.info().animation_control.is_some() {
        return None;
    }
    let mut bytes = vec![0; reader.output_buffer_size()?.min(PIXELS * 4)];
    let meta = reader.next_frame(&mut bytes).ok()?;
    if meta.buffer_size() != bytes.len() || meta.bit_depth != png::BitDepth::Eight {
        return None;
    }
    match meta.color_type {
        png::ColorType::Rgb if bytes.len() == PIXELS * 3 => {
            Some(ColorImage::from_rgb(SIZE, &bytes))
        }
        png::ColorType::Rgba if bytes.len() == PIXELS * 4 => {
            Some(ColorImage::from_rgba_unmultiplied(SIZE, &bytes))
        }
        png::ColorType::Grayscale if bytes.len() == PIXELS => {
            Some(ColorImage::from_gray(SIZE, &bytes))
        }
        png::ColorType::GrayscaleAlpha if bytes.len() == PIXELS * 2 => {
            let pixels = bytes
                .chunks_exact(2)
                .filter_map(|p| match p {
                    [v, a] => Some(Color32::from_rgba_unmultiplied(*v, *v, *v, *a)),
                    _ => None,
                })
                .collect();
            Some(ColorImage::new(SIZE, pixels))
        }
        png::ColorType::Indexed
        | png::ColorType::Rgb
        | png::ColorType::Rgba
        | png::ColorType::Grayscale
        | png::ColorType::GrayscaleAlpha => None,
    }
}

impl Picture {
    fn parse(data: &Value, now: u64) -> Option<Self> {
        let id = data.get("captcha_id")?.as_str()?;
        let lifetime = data.get("expires_in")?.as_u64()?;
        if id.is_empty() || id.len() > 256 || !(1..=120).contains(&lifetime) {
            return None;
        }
        Some(Self {
            id: id.into(),
            image: Arc::new(image(data.get("captcha_png")?.as_str()?)?),
            expires_at: now.saturating_add(lifetime),
            wrong: data.get("captcha_error")?.as_bool()?,
        })
    }
}

impl<A: Transport, V: Store> Worker<A, V> {
    pub(super) fn reset_sms(&mut self) {
        self.challenge = None;
        self.sms_phone.clear();
        self.state.sms = SmsStep::Idle;
    }

    pub(super) fn request_sms(&mut self, phone: String, now: u64) -> Result<(), Failure> {
        if self.state.signed_in || !valid_phone(&phone) {
            return Err(Failure::Invalid);
        }
        if self.sms_phone != phone {
            self.reset_sms();
            self.sms_phone = phone;
        }
        if matches!(self.state.sms,SmsStep::Sent{at} if now<at.saturating_add(SMS_RESEND_SECONDS)) {
            return Err(Failure::Limited);
        }
        self.submit_sms(json!({"phone":self.sms_phone}), false, now)
    }

    pub(super) fn answer_picture(
        &mut self,
        answer: Option<String>,
        now: u64,
    ) -> Result<(), Failure> {
        let SmsStep::Picture(pic) = &self.state.sms else {
            return Err(Failure::Invalid);
        };
        let Some(answer) = answer else {
            return self.submit_sms(
                json!({"phone":self.sms_phone,"captcha_refresh":true}),
                true,
                now,
            );
        };
        if now >= pic.expires_at || !valid_answer(&answer) {
            return Err(Failure::Invalid);
        }
        let result = self.submit_sms(
            json!({
                "phone": self.sms_phone,
                "captcha_id": pic.id,
                "captcha_answer": answer.to_ascii_uppercase()
            }),
            false,
            now,
        );
        // 服务端在处理猜测时会消耗旧图，即便换图被限流。直接请求换图被限流则保留旧图。
        if result == Err(Failure::Limited) {
            if let SmsStep::Picture(pic) = &mut self.state.sms {
                pic.expires_at = now;
            }
        }
        result
    }

    fn submit_sms(&mut self, body: Value, refresh: bool, now: u64) -> Result<(), Failure> {
        let data = self
            .api
            .request(&format!("{API}/auth/sms/send"), None, Some(body))?;
        if data.get("captcha_required") == Some(&Value::Bool(true)) {
            let picture = Picture::parse(&data, now).ok_or(Failure::Protocol)?;
            self.challenge = None;
            self.state.sms = SmsStep::Picture(picture);
        } else {
            if refresh {
                return Err(Failure::Protocol);
            }
            let challenge = data
                .get("challenge")
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty())
                .ok_or(Failure::Protocol)?;
            self.challenge = Some(challenge.to_owned());
            self.state.sms = SmsStep::Sent { at: now };
        }
        Ok(())
    }
}

#[cfg(test)]
impl Picture {
    pub(in crate::gui) fn fixture(wrong: bool, expires_at: u64) -> Self {
        Self {
            id: "synthetic".into(),
            image: Arc::new(ColorImage::filled([190, 64], Color32::WHITE)),
            expires_at,
            wrong,
        }
    }
}
