//! 仅在持续使用索引时加入编号。关键画面自足，后续画面可引用已解出的上一份索引。
use super::{map::Layer, INVALID};
use peerdesk_core::{screen::Screen, Error};

pub(super) struct Reference {
    pub(super) id: u32,
    pub(super) layer: Layer,
}

impl Reference {
    pub(super) fn pack(&self, previous: Option<&Self>, key: bool) -> Result<Vec<u8>, Error> {
        let mut out = self.id.to_be_bytes().to_vec();
        if let Some(last) = previous.filter(|_| !key) {
            if self.layer == last.layer {
                out.push(1);
                out.extend_from_slice(&last.id.to_be_bytes());
                return Ok(out);
            }
        }
        out.push(0);
        out.extend_from_slice(&self.layer.compress()?);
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
}
