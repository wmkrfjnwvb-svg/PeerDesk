//! 真实的 QUIC、分片、控制反馈、会话记录。解码器结果由测试指定，不度量编码质量。
use super::*;
use peerdesk_core::frame::{Frame, Nv12, TestGpuFrame};
use peerdesk_core::proto::VideoHeader;
use peerdesk_core::record::{FileState, Kind, Recording, ViewResult};
use peerdesk_core::screen::Screen;
use peerdesk_core::stage_feedback::{self as stage, DecodeResult, DurationUs, Envelope, Record};
use peerdesk_core::video::{Codec, FrameHeader, VideoDecoder};
use peerdesk_core::wire::{Reader, Writer};
use peerdesk_net::recorder::{RecordSetup, ViewRecordSetup};

fn recording(tag: &str) -> ViewRecordSetup {
    ViewRecordSetup {
        setup: RecordSetup {
            dir: temp_dir(tag),
            retention: Default::default(),
            program_version: None,
            commit: None,
        },
        visit_id: [7; 16],
        previous: None,
    }
}

// 记录线程在会话结束后才完成改名。只读已完成的文件。
async fn recorded(setup: &ViewRecordSetup) -> Recording {
    timeout(WAIT, async {
        loop {
            for file in std::fs::read_dir(&setup.setup.dir).unwrap() {
                let path = file.unwrap().path();
                let name = path.file_name().unwrap().to_str().unwrap();
                if peerdesk_core::record::classify(name) == Some(FileState::Finished) {
                    return Recording::parse(&std::fs::read(path).unwrap()).unwrap();
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap()
}

struct GpuOnly(Frame);

impl host::ScreenSource for GpuOnly {
    fn frame(&mut self) -> Option<Frame> {
        Some(self.0.clone())
    }
}

#[tokio::test]
async fn tile_only_peer_sees_no_picture_when_the_source_only_provides_gpu_frames() {
    let (_nodes, server, client) = links().await;
    let setup = recording("tile-no-rgb");
    let mut opts = options(Caps::TRANSPORT_CC);
    opts.record = Some(setup.clone());
    let nv12 = Nv12::new(320, 240, vec![128; 320 * 240 * 3 / 2]).unwrap();
    let gpu = Arc::new(TestGpuFrame::new(nv12));
    let source = GpuOnly(Frame::Gpu(gpu.clone()));
    let host_opts = HostOptions::new(opts.session.clone(), 30, temp_dir("tile-host"));
    // 先等控制端收到 Accept，再触发首帧错误。避免关闭 QUIC 时连同握手应答一起丢弃。
    let (ready, mut established) = mpsc::unbounded_channel();
    opts.on_established = Some(controller::EstablishedHook(Arc::new(move |_, _| {
        ready.send(()).unwrap();
    })));
    let (_tx, rx) = mpsc::channel(1);
    let controller = tokio::spawn(controller::run(client, opts, Box::new(Null), rx, None));
    let admitted = timeout(WAIT, host::admit(server, host_opts, |_| async { Ok(()) }))
        .await
        .unwrap()
        .unwrap();
    let host::Admission::Accepted(session, ()) = admitted else {
        panic!("握手被拒绝")
    };
    timeout(WAIT, established.recv()).await.unwrap().unwrap();
    let sent = timeout(
        WAIT,
        session.serve_picture(Box::new(source), Box::new(Null)),
    )
    .await
    .unwrap()
    .unwrap();
    let report = timeout(WAIT, controller).await.unwrap().unwrap().unwrap();
    assert!(sent.end.contains("不能直接用显卡画面"), "{}", sent.end);
    assert_eq!(gpu.reads(), 0);
    assert!(report.screen.is_none() && report.first_frame.is_none());
    let log = recorded(&setup).await;
    assert_eq!(log.meta.codec.as_deref(), Some("tile"));
    assert_eq!(log.view_frames().count(), 0);
    assert!(log.end().is_some());
}

// 第一包表示解码器等待更多数据，第二包触发错误，后续关键帧恢复。
struct RecoveringDecoder {
    picture: Option<Screen>,
}

impl VideoDecoder for RecoveringDecoder {
    fn decode(
        &mut self,
        _: &FrameHeader,
        bytes: &[u8],
    ) -> Result<Option<&Screen>, peerdesk_core::Error> {
        match bytes {
            [1] => Ok(None),
            [2] => Err(peerdesk_core::Error::Inconsistent("模拟解码失败")),
            _ => {
                self.picture = Some(Screen::new(320, 240, 0x123456));
                Ok(self.picture.as_ref())
            }
        }
    }

    fn screen(&self) -> Option<&Screen> {
        self.picture.as_ref()
    }

    fn backend(&self) -> String {
        if self.picture.is_some() {
            "备用"
        } else {
            "初始"
        }
        .to_owned()
    }
}

async fn send_frame_and_wait_for_decode(link: &Link, id: u8) -> Record {
    let mut body = Writer::new();
    let frame_id = u32::from(id);
    VideoHeader {
        frame_id,
        ref_frame: frame_id,
        frag_index: 0,
        frag_count: 1,
    }
    .encode(&mut body);
    let header = FrameHeader {
        codec: Codec::H264,
        key: true,
        width: 320,
        height: 240,
    };
    body.bytes(&header.frame(&[id]));
    link.send(Channel::Video, &body.into_vec()).unwrap();
    timeout(WAIT, async {
        loop {
            let (header, bytes) = link.recv().await.unwrap();
            if header.channel == Channel::Control && header.flags == stage::CONTROL_FLAG {
                let record = Envelope::decode(&bytes).unwrap().record;
                assert_eq!(record.identity().frame, frame_id);
                return record;
            }
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn recovered_picture_and_late_input_stamp_are_recorded_once() {
    let (_nodes, host, client) = links().await;
    let caps = cfg().caps.with(Caps::STAGE_TIMING).with(Caps::INPUT_STAMP);
    let setup = recording("recover");
    let mut opts = options(caps);
    opts.record = Some(setup.clone());
    opts.decoder = Some(controller::DecoderFactory(Arc::new(|| {
        Ok(Box::new(RecoveringDecoder { picture: None }))
    })));
    let (tx, rx) = mpsc::channel(1);
    let task = tokio::spawn(controller::run(client, opts, Box::new(Null), rx, None));
    let (mut send, _recv) = raw_host_handshake(&host, &accept(Purpose::PICTURE, caps)).await;
    tx.send(InputEvent::Key {
        code: 4,
        down: true,
    })
    .await
    .unwrap();
    let (key, _) = timeout(WAIT, host.recv()).await.unwrap().unwrap();
    assert_eq!(key.channel, Channel::Input);
    host.send(Channel::Input, &1u32.to_be_bytes()).unwrap();

    for (id, expected) in [
        (1, DecodeResult::NoPicture),
        (2, DecodeResult::Failed),
        (3, DecodeResult::Picture),
    ] {
        let stage = send_frame_and_wait_for_decode(&host, id).await;
        assert!(matches!(stage, Record::ReceiveDone { result, .. } if result == expected));
    }
    let stamp = peerdesk_core::reaction::FrameStamp {
        inputs: 1,
        frame_id: 3,
        ..Default::default()
    };
    for _ in 0..2 {
        host.send(Channel::Control, &stamp.encode()).unwrap();
    }
    // 等下一帧被处理，避免控制流上的 Bye 抢在两个戳之前结束会话。
    send_frame_and_wait_for_decode(&host, 4).await;
    write_control(&mut send, &Control::Bye).await.unwrap();
    let report = timeout(WAIT, task).await.unwrap().unwrap().unwrap();
    assert_eq!((report.frames_delivered, report.bad_frames), (2, 1));
    assert!(report.screen.is_some());
    let log = recorded(&setup).await;
    assert_eq!(log.count(Kind::Reaction), 1);
    let results: Vec<_> = log
        .view_frames()
        .map(|(_, frame)| (frame.frame_id, frame.result))
        .collect();
    assert_eq!(
        results,
        [
            (1, ViewResult::NoPicture),
            (2, ViewResult::DecodeFailed),
            (3, ViewResult::Shown),
            (4, ViewResult::Shown)
        ]
    );
}

async fn first_identity(client: &Link) -> stage::Identity {
    timeout(WAIT, async {
        loop {
            let (datagram, body) = client.recv().await.unwrap();
            if datagram.channel != Channel::Video || datagram.flags != 0 {
                continue;
            }
            let mut reader = Reader::new(&body);
            let fragment = VideoHeader::decode(&mut reader).unwrap();
            if fragment.frag_index == 0 {
                let (header, _) = FrameHeader::parse(reader.rest()).unwrap();
                return stage::Identity {
                    frame: fragment.frame_id,
                    reference: fragment.ref_frame,
                    header,
                };
            }
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn conflicting_decode_feedback_cannot_replace_the_first_report() {
    let (_nodes, server, client) = links().await;
    let mut opts = HostOptions::new(cfg(), 30, temp_dir("stage-conflict"));
    opts.session.caps = cfg().caps.with(Caps::STAGE_TIMING);
    let mut request = hello();
    if let Control::Hello { caps, .. } = &mut request {
        *caps = opts.session.caps;
    }
    let task = tokio::spawn(host::serve(
        server,
        opts,
        Box::new(DemoDesktop::new(320, 240, 1)),
        Box::new(Null),
    ));
    let (mut tx, mut rx) = client.open_stream().await.unwrap();
    write_kind(&mut tx, StreamKind::Control).await.unwrap();
    write_control(&mut tx, &request).await.unwrap();
    assert!(
        matches!(read_control(&mut rx).await.unwrap(), Control::Accept { caps, .. } if caps.has(Caps::STAGE_TIMING))
    );
    // 从真实原包取身份。相同报告可重发，但不能用相互矛盾的结果改写同一帧。
    let identity = first_identity(&client).await;
    let make = |result| Record::receive_done(identity, result, Some(10), Some(20), Some(30));
    for result in [
        DecodeResult::Picture,
        DecodeResult::Picture,
        DecodeResult::Failed,
    ] {
        let payload = Envelope {
            feedback: None,
            record: make(result),
            report_age: DurationUs::measured(42),
        }
        .encode(client.max_payload())
        .unwrap();
        client
            .send_flags(Channel::Control, stage::CONTROL_FLAG, &payload)
            .unwrap();
        ping(&mut tx, &mut rx).await;
    }
    write_control(&mut tx, &Control::Bye).await.unwrap();
    let report = timeout(WAIT, task).await.unwrap().unwrap().unwrap();
    assert_eq!(report.bad_datagrams, 1);
    assert_eq!(
        report.peer_stage.unwrap().record,
        make(DecodeResult::Picture)
    );
    assert_eq!(report.end, peerdesk_net::reason::PEER_ENDED);
}
