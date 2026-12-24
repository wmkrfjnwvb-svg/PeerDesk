//! VideoToolbox 输出已用四字节长度划分 NAL，直接在自有缓冲里换成等长起始码。
//! 系统提供的 CMSampleBuffer 始终只读。
use crate::annexb::{nal_type, NAL_IDR};

/// 参数集已由调用方前置。只处理 AVCC 部分，返回是否含 IDR。
pub(super) fn rewrite(mut bytes: &mut [u8]) -> Option<bool> {
    let mut idr = false;
    while !bytes.is_empty() {
        let (header, tail) = bytes.split_at_mut_checked(4)?;
        let len = usize::try_from(u32::from_be_bytes((&*header).try_into().ok()?)).ok()?;
        let (nal, rest) = tail.split_at_mut_checked(len)?;
        idr |= nal_type(nal) == NAL_IDR;
        header.copy_from_slice(&[0, 0, 0, 1]);
        bytes = rest;
    }
    Some(idr)
}

#[cfg(test)]
mod tests {
    use super::rewrite;
    use crate::annexb;

    #[test]
    fn matches_annex_b_for_slices_and_parameter_sets() {
        let mut avcc = Vec::new();
        for nal in [
            &[][..],
            &[0x06, 0, 0, 3, 1],
            &[0x41, 0, 0, 3, 0],
            &[0x65, 0x80],
            &[0x41, 0x81],
        ] {
            avcc.extend_from_slice(&u32::try_from(nal.len()).unwrap().to_be_bytes());
            avcc.extend_from_slice(nal);
            let params = [&[0x67, 0x42][..], &[0x68, 0x21][..]];
            let mut data = annexb::from_avcc(&[], &params).unwrap();
            let offset = data.len();
            data.extend_from_slice(&avcc);
            let idr = rewrite(data.get_mut(offset..).unwrap());
            assert_eq!(data, annexb::from_avcc(&avcc, &params).unwrap());
            assert_eq!(idr, Some(annexb::has_idr(&data)));
        }
    }

    #[test]
    fn rejects_truncated_lengths_and_payloads() {
        assert_eq!(rewrite(&mut []), Some(false));
        assert_eq!(rewrite(&mut [0, 0, 1]), None);
        assert_eq!(rewrite(&mut [0, 0, 0, 2, 0x65]), None);
        assert_eq!(rewrite(&mut [0xff; 4]), None);
    }
}
