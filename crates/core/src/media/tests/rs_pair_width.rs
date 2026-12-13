use super::*;

fn send(len: usize, codec: Codec, hw: bool, fec: Fec, profile: Profile) -> Vec<Outgoing> {
    let mut sender = MediaSender::detached(
        SenderConfig {
            profile,
            ..SenderConfig::default()
        },
        codec,
    );
    sender.set_fec(fec);
    let job = sender.start_frame(Time::ZERO, 50_000);
    sender.set_encode_time(0, hw);
    let payload = FrameHeader {
        codec,
        key: true,
        width: 32,
        height: 32,
    }
    .frame(&content(len));
    sender
        .finish_frame(
            Time::ZERO,
            &job,
            Some(EncodedFrame {
                key: true,
                payload,
                qp: None,
            }),
            false,
        )
        .unwrap()
}

fn content(len: usize) -> Vec<u8> {
    (0..len - crate::video::FRAME_HEADER_LEN)
        .map(|n| n.to_le_bytes()[0])
        .collect()
}

fn sizes(out: &[Outgoing]) -> Vec<usize> {
    out.iter().map(|p| p.body.len() + HEADER_LEN).collect()
}

fn check_pair(len: usize, before: [usize; 3], trial: [usize; 3]) {
    let out = send(len, Codec::H264, false, Fec::Rs, Profile::WIRELESS);
    let expected = if cfg!(feature = "h264-rs-pair-width") {
        trial
    } else {
        before
    };
    assert_eq!(sizes(&out), expected);
    for missing in 0..3 {
        let mut receiver = MediaReceiver::detached(Time::ZERO, 100_000);
        receiver.set_fec(Fec::Rs);
        let mut jobs = Vec::new();
        for (seq, p) in (0_u32..).zip(&out) {
            if seq != missing {
                jobs.extend(
                    receiver
                        .on_datagram_deferred(Time(100), Time::ZERO, seq, p.flags, &p.body)
                        .unwrap(),
                );
            }
        }
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].data, content(len));
    }
}

#[test]
fn four_retries_make_the_longer_tail_more_expensive() {
    check_pair(1858, [1194, 728, 1200], [961, 961, 967]);
}

#[test]
fn two_retries_outweigh_a_parity_saving() {
    check_pair(2282, [1194, 1152, 1200], [1173, 1173, 1179]);
}

#[test]
fn first_takes_the_odd_byte() {
    check_pair(1163, [1194, 33, 1200], [614, 613, 620]);
}

#[test]
fn keep_other_shapes_codecs_and_protection_modes() {
    let normal = |n| sizes(&send(n, Codec::H264, false, Fec::Rs, Profile::WIRELESS));
    assert_eq!(normal(1162), [1194, 1200]);
    assert_eq!(normal(2324), [1194, 1194, 1200]);
    assert_eq!(normal(2325), [1194, 1194, 33, 1200]);
    let unmodified = |c, hw, f, p| sizes(&send(1858, c, hw, f, p));
    assert_eq!(
        unmodified(Codec::H264, true, Fec::Rs, Profile::WIRELESS),
        [1194, 728, 1200]
    );
    assert_eq!(
        unmodified(Codec::Tile, false, Fec::Rs, Profile::WIRELESS),
        [1194, 728, 1200]
    );
    assert_eq!(
        unmodified(Codec::H264, false, Fec::Xor, Profile::WIRELESS),
        [1194, 728, 1198]
    );
    assert_eq!(
        unmodified(Codec::H264, false, Fec::Rs, Profile::STABLE),
        [1194, 728]
    );
    let two = Profile {
        fec_permille: 501,
        ..Profile::WIRELESS
    };
    assert_eq!(
        unmodified(Codec::H264, false, Fec::Rs, two),
        [1194, 728, 1200, 1200]
    );
}
