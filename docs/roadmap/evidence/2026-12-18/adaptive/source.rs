use peerdesk_e2e::{Action, RealisticDesktop};
use peerdesk_media::{
    backend::{EncoderBackend, Finished, FrameAsk, FrameInput, Rates, Submitted},
    screen_to_i420,
    soft::OpenH264Backend,
};
use std::io::{BufRead, Write};
fn main() {
    let mut desk = RealisticDesktop::new(2560, 1440, 1).unwrap();
    let mut output = std::io::stdout().lock();
    let mut stream = std::fs::File::create(std::env::args().nth(1).unwrap()).unwrap();
    let mut tick = 0;
    let mut enc = OpenH264Backend::new();
    enc.reconfigure(
        (2560, 1440),
        Rates {
            bps: 16790400,
            fps: 360,
        },
    )
    .unwrap();
    for line in std::io::stdin().lock().lines().skip(1) {
        let line = line.unwrap();
        let v: Vec<_> = line.split(',').collect();
        let token: u64 = v[0].parse().unwrap();
        let raw: u64 = v[1].parse().unwrap();
        while tick <= raw / 2777 {
            desk.step(Action::Video).unwrap();
            tick += 1;
        }
        let (_, _, y, u, vv) = screen_to_i420(desk.screen());
        let a = FrameAsk {
            token,
            budget: v[2].parse().unwrap(),
            qp: Some(v[3].parse().unwrap()),
            keyframe: token == 8,
        };
        let Submitted::Ready(Finished::Frame(f)) = enc
            .submit(
                FrameInput::I420 {
                    y: &y,
                    u: &u,
                    v: &vv,
                },
                a,
            )
            .unwrap()
        else {
            panic!()
        };
        for plane in [y, u, vv] {
            output.write_all(&plane).unwrap();
        }
        assert_eq!(f.data.len() + 6, v[4].parse::<usize>().unwrap());
        stream.write_all(&f.data).unwrap();
    }
}
