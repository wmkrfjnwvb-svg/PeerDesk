//! 仅在持续使用索引时加入编号。关键画面自足，后续画面可引用已解出的上一份索引。
use super::{delta, map::Layer, INVALID};
use peerdesk_core::{screen::Screen, Error};

pub(super) struct Reference {
    pub(super) id: u32,
    pub(super) layer: Layer,
}

impl Reference {
    /// 独立首图只替换完整索引的编码；帧号、色表、后续引用和差分不变。
    pub(super) fn rows_key(&self) -> Result<Vec<u8>, Error> {
        let mut out = self.id.to_be_bytes().to_vec();
        out.push(0);
        out.extend(self.layer.compress_rows()?);
        Ok(out)
    }

    pub(super) fn read_rows_key(bytes: &[u8], background: &Screen) -> Result<Self, Error> {
        let (id, rest) = bytes.split_first_chunk::<4>().ok_or(INVALID)?;
        let body = rest.strip_prefix(&[0]).ok_or(INVALID)?;
        Ok(Self {
            id: u32::from_be_bytes(*id),
            layer: Layer::read_rows(body, background)?,
        })
    }

    pub(super) fn pack(&self, previous: Option<&Self>, key: bool) -> Result<Vec<u8>, Error> {
        let mut out = self.id.to_be_bytes().to_vec();
        let compatible = previous.filter(|last| {
            !key && last.id != self.id
                && last.layer.size == self.layer.size
                && last.layer.colors == self.layer.colors
        });
        if let Some(last) = compatible.filter(|old| old.layer.indices == self.layer.indices) {
            out.push(1);
            out.extend_from_slice(&last.id.to_be_bytes());
            return Ok(out);
        }
        let full = self.layer.compress()?;
        if let Some(last) = compatible {
            let (w, h) = self.layer.size;
            let delta = delta::compress(&last.layer.indices, &self.layer.indices, w, h);
            if let Some(smaller) = delta.filter(|d| d.len() + 4 < full.len()) {
                out.push(2);
                out.extend_from_slice(&last.id.to_be_bytes());
                out.extend_from_slice(&smaller);
                return Ok(out);
            }
        }
        out.push(0);
        out.extend_from_slice(&full);
        Ok(out)
    }

    pub(super) fn unpack(
        bytes: &[u8],
        background: &Screen,
        previous: Option<Self>,
        key: bool,
    ) -> Result<Self, Error> {
        let (id, rest) = bytes.split_first_chunk::<4>().ok_or(INVALID)?;
        let id = u32::from_be_bytes(*id);
        let (&kind, body) = rest.split_first().ok_or(INVALID)?;
        if kind == 0 {
            return Ok(Self {
                id,
                layer: Layer::read(body, background)?,
            });
        }
        let (from, data) = body.split_first_chunk::<4>().ok_or(INVALID)?;
        let last = previous
            .filter(|old| !key && old.id != id && old.id.to_be_bytes() == *from)
            .ok_or(INVALID)?;
        match kind {
            1 if data.is_empty() => Ok(Self {
                id,
                layer: last.layer,
            }),
            2 => {
                let mut layer = last.layer;
                let (w, h) = layer.size;
                layer.indices = delta::decompress(&layer.indices, data, w, h).ok_or(INVALID)?;
                Ok(Self { id, layer })
            }
            _ => Err(INVALID),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn reference(id: u32) -> Reference {
        Reference {
            id,
            layer: Layer {
                colors: vec![0x123456],
                size: (2, 2),
                indices: vec![1, 1, 0, 0],
            },
        }
    }
    #[test]
    fn reuse_requires_matching_reference_and_is_forbidden_on_keys() -> Result<(), Error> {
        let bg = Screen::new(2, 2, 0x111111);
        let next = reference(2);
        let same = next.pack(Some(&reference(1)), false)?;
        assert_eq!(same.len(), 9);
        assert!(Reference::unpack(&same, &bg, None, false).is_err());
        assert!(Reference::unpack(&same, &bg, Some(reference(9)), false).is_err());
        assert!(Reference::unpack(&same, &bg, Some(reference(1)), true).is_err());
        assert_eq!(
            Reference::unpack(&same, &bg, Some(reference(1)), false)?.layer,
            next.layer
        );
        let key = next.pack(Some(&reference(1)), true)?;
        assert_eq!(Reference::unpack(&key, &bg, None, true)?.layer, next.layer);
        Ok(())
    }

    #[test]
    fn moving_indices_choose_shorter_payload_and_require_exact_reference() -> Result<(), Error> {
        fn noise(id: u32) -> Reference {
            let mut x = 42_u32;
            let indices = (0..256 * 64)
                .map(|_| {
                    x = x.wrapping_mul(1664525).wrapping_add(1013904223);
                    (x >> 31) as u8
                })
                .collect();
            Reference {
                id,
                layer: Layer {
                    colors: vec![0x123456],
                    size: (256, 64),
                    indices,
                },
            }
        }
        let bg = Screen::new(256, 64, 0x111111);
        let mut changed = noise(2);
        changed.layer.indices[7] ^= 1;
        let packet = changed.pack(Some(&noise(1)), false)?;
        assert_eq!(packet[4], 2);
        assert!(packet.len() < changed.pack(None, true)?.len());
        assert_eq!(
            Reference::unpack(&packet, &bg, Some(noise(1)), false)?.layer,
            changed.layer
        );
        let mut wrong = noise(1);
        wrong.layer.indices[0] ^= 1;
        assert!(Reference::unpack(&packet, &bg, Some(wrong), false).is_err());
        assert!(Reference::unpack(&packet, &bg, Some(noise(1)), true).is_err());
        assert_eq!(changed.pack(Some(&noise(1)), true)?[4], 0);
        changed.layer.colors[0] ^= 1;
        assert_eq!(changed.pack(Some(&noise(1)), false)?[4], 0);
        let mut tiny = reference(2);
        tiny.layer.indices.fill(0);
        assert_eq!(tiny.pack(Some(&reference(1)), false)?[4], 0);
        Ok(())
    }
}
