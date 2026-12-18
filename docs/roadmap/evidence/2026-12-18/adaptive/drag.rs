use peerdesk_core::{
    frame::Frame,
    video::{FrameHeader, Pace, VideoDecoder, VideoEncoder},
    Time,
};
use peerdesk_e2e::{luma_psnr, Action, RealisticDesktop};
use peerdesk_media::{slice_qp::SliceQp, H264Decoder, H264Encoder, HardwareEncoder};
use std::{io::Write, time::Instant};
fn soft(_: u32, _: u32, _: u32, _: u64) -> Result<Box<dyn HardwareEncoder>, String> {
    Err("仅测软件编码".into())
}
fn main() {
    let mut desk = RealisticDesktop::new(2240, 1400, 1).unwrap();
    let mut encoder = H264Encoder::new(60).with_hardware(soft);
    let mut decoder = H264Decoder::new().unwrap();
    let mut slice = SliceQp::new();
    let mut stream = std::fs::File::create(std::env::args().nth(1).unwrap()).unwrap();
    encoder.coarse_next(26);
    println!("id,task_us,convert_us,encoder_us,width,height,bytes,qp,psnr");
    for i in 0..=24u32 {
        if i != 0 {
            assert!(desk.step(Action::Dragging).unwrap());
        }
        let source = Frame::rgb(desk.screen().clone());
        encoder.set_pace(Pace {
            at: Time(u64::from(i) * 66_667),
            rate_bps: 15_750_000,
            link_bps: 21_000_000,
        });
        let now = Instant::now();
        let out = encoder
            .encode_frame(i + 1, &source, true, 131250)
            .unwrap()
            .unwrap();
        let task = now.elapsed().as_micros();
        let t = encoder.timing();
        let (head, data) = FrameHeader::parse(&out.payload).unwrap();
        assert_eq!((head.width, head.height), (2240, 1400));
        let decoded = decoder
            .decode_picture(&head, data)
            .unwrap()
            .unwrap()
            .to_screen()
            .unwrap();
        let psnr = luma_psnr(&decoded, desk.screen());
        stream.write_all(&out.payload).unwrap();
        println!(
            "{i},{task},{},{},{},{},{},{},{psnr:.9}",
            t.convert_us,
            t.encode_us,
            head.width,
            head.height,
            out.payload.len(),
            slice.frame(data).qp.unwrap()
        );
    }
}
