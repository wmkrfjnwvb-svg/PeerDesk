//! A display identifier in H.264 user_data_unregistered SEI (D.1.6).
//! The WebRTC sender applies an RTP offset per stream. Matching a QUIC report to
//! an encoder timestamp directly would assign input to the wrong image.
//! This optional, bounded message never gates decoding, recovery or permissions.
use peerdesk_core::Error;

const UUID: [u8; 16] = [
    0x9f, 0x08, 0x27, 0xd3, 0xca, 0x20, 0x49, 0x3d, 0xbd, 0x5e, 0x9a, 0xd0, 0x77, 0xc9, 0xf2, 0x16,
];
const VERSION: u8 = 1;
// One message per NAL. Size counts the unescaped bytes of the payload.
const SIZE: u8 = 16 + 1 + 4 + 8 + 4;
const RBSP_LEN: usize = SIZE as usize + 3;
/// Four-byte prefix + NAL header + RBSP with at most one escape per two bytes.
pub(super) const MAX_BYTES: u64 = 5 + RBSP_LEN as u64 * 3 / 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Stamp {
    pub id: u32,
    pub source: u64,
    pub inputs: u32,
}

/// Start code beginning and first NAL byte. Accept three and four byte prefixes.
fn start(data: &[u8]) -> Option<(usize, usize)> {
    let index = data.windows(3).position(|v| v == [0, 0, 1])?;
    let first = index.checked_sub(1).filter(|&n| data.get(n) == Some(&0));
    Some((first.unwrap_or(index), index + 3))
}

impl Stamp {
    pub fn insert(self, annex_b: &[u8]) -> Result<Vec<u8>, Error> {
        // Preserve the original parameter sets and AUD before our message.
        let mut rest = annex_b;
        let prefix = loop {
            let (offset, body) =
                start(rest).ok_or(Error::Inconsistent("H.264 画面缺少视频切片"))?;
            rest = rest
                .get(body..)
                .ok_or(Error::Inconsistent("H.264 起始码不完整"))?;
            if rest.first().is_some_and(|byte| matches!(byte & 31, 1..=5)) {
                break annex_b.len() - rest.len() - (body - offset);
            }
        };
        let (head, tail) = annex_b.split_at(prefix);
        let mut out = Vec::with_capacity(annex_b.len() + 5 + RBSP_LEN * 2);
        out.extend_from_slice(head);
        out.extend_from_slice(&[0, 0, 0, 1, 6]);
        let rbsp = [5, SIZE]
            .into_iter()
            .chain(UUID)
            .chain([VERSION])
            .chain(self.id.to_be_bytes())
            .chain(self.source.to_be_bytes())
            .chain(self.inputs.to_be_bytes())
            .chain([0x80]); // rbsp_trailing_bits
        let mut zeros = 0;
        for byte in rbsp {
            if zeros == 2 && byte <= 3 {
                out.push(3);
                zeros = 0;
            }
            out.push(byte);
            zeros = if byte == 0 { zeros + 1 } else { 0 };
        }
        out.extend_from_slice(tail);
        Ok(out)
    }

    pub fn find(mut data: &[u8]) -> Option<Self> {
        let mut found = None;
        let (_, body) = start(data)?;
        data = data.get(body..)?;
        loop {
            let tag = data.first()? & 31;
            if matches!(tag, 1..=5) {
                return found;
            }
            let (offset, next) = start(data)?;
            if tag == 6 {
                if let Some(stamp) = Self::parse(data.get(1..offset)?) {
                    // Two claims on the same access unit are ambiguous.
                    if found.replace(stamp).is_some() {
                        return None;
                    }
                }
            }
            data = data.get(next..)?;
        }
    }

    fn parse(data: &[u8]) -> Option<Self> {
        if !(RBSP_LEN..=RBSP_LEN * 2).contains(&data.len()) {
            return None;
        }
        let mut bytes = data.iter().copied();
        let mut rbsp = [0; RBSP_LEN];
        let mut zeros = 0;
        for byte in &mut rbsp {
            let mut v = bytes.next()?;
            if zeros == 2 {
                match v {
                    0..=2 => return None,
                    3 => {
                        v = bytes.next().filter(|&n| n <= 3)?;
                        zeros = 0;
                    }
                    _ => {}
                }
            }
            *byte = v;
            zeros = if v == 0 { zeros + 1 } else { 0 };
        }
        // Annex B permits zero padding between NAL units.
        if bytes.any(|byte| byte != 0)
            || rbsp.last()? != &0x80
            || rbsp.get(..2)? != [5, SIZE]
            || rbsp.get(2..18)? != UUID
            || rbsp.get(18)? != &VERSION
        {
            return None;
        }
        let id = u32::from_be_bytes(rbsp.get(19..23)?.try_into().ok()?);
        let source = u64::from_be_bytes(rbsp.get(23..31)?.try_into().ok()?);
        let inputs = u32::from_be_bytes(rbsp.get(31..35)?.try_into().ok()?);
        (id != 0 && source != 0).then_some(Self { id, source, inputs })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use peerdesk_media::annexb::{nal_type, nal_units};

    #[test]
    fn preserves_first_slice_and_parameter_sets_with_unambiguous_stamp() {
        let wire = [0, 0, 0, 1, 0x67, 66, 0, 0, 1, 0x68, 42, 0, 0, 0, 1, 0x65, 7];
        for inputs in [0, 1, 2, 3, 0x0100_0003, u32::MAX] {
            let stamp = Stamp {
                id: 1,
                source: 3,
                inputs,
            };
            let v = stamp.insert(&wire).unwrap();
            assert_eq!(Stamp::find(&v), Some(stamp));
            let kinds: Vec<_> = nal_units(&v).into_iter().map(nal_type).collect();
            assert_eq!(kinds, [7, 8, 6, 5]);
            assert_eq!(Stamp::find(&stamp.insert(&v).unwrap()), None);
            for length in 0..v.len() - 1 {
                assert_eq!(Stamp::find(&v[..length]), None);
            }
        }
        assert_eq!(Stamp::find(&wire), None);
    }

    #[test]
    fn ignores_other_sei_and_rejects_missing_picture() {
        let unknown = [0, 0, 1, 6, 5, 1, 8, 128, 0, 0, 1, 0x41, 3];
        let stamp = Stamp {
            id: 4,
            source: 7,
            inputs: 12,
        };
        assert_eq!(Stamp::find(&unknown), None);
        assert_eq!(Stamp::find(&stamp.insert(&unknown).unwrap()), Some(stamp));
        assert!(stamp.insert(&[0, 0, 1, 9, 0]).is_err());
    }
}
