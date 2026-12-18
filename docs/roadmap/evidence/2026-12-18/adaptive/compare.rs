use openh264::{decoder::Decoder, formats::YUVSource};
use peerdesk_e2e::{Action, RealisticDesktop};
use peerdesk_media::{
    backend,
    backend::{EncoderBackend, Finished, FrameAsk, FrameInput, Rates, Submitted},
    qp, screen_to_i420,
};
use std::io::BufRead;
#[path = "High.rs"]
mod high;
#[path = "Medium.rs"]
mod medium;
fn main() {
    let mut desk = RealisticDesktop::new(2560, 1440, 1).unwrap();
    let mut tick = 0;
    let mut encs: [Box<dyn EncoderBackend>; 2] = [
        Box::new(high::OpenH264Backend::main_profile()),
        Box::new(medium::OpenH264Backend::main_profile()),
    ];
    let mut decs = [Decoder::new().unwrap(), Decoder::new().unwrap()];
    for enc in &mut encs {
        enc.reconfigure(
            (2560, 1440),
            Rates {
                bps: 16790400,
                fps: 360,
            },
        )
        .unwrap();
    }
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
        print!("{token},{},{},{}", v[4], v[5], v[6]);
        for (enc, dec) in encs.iter_mut().zip(&mut decs) {
            let a = FrameAsk {
                token,
                budget: v[2].parse().unwrap(),
                qp: Some(v[3].parse().unwrap()),
                keyframe: token == 8,
            };
            let t = std::time::Instant::now();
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
            let us = t.elapsed().as_micros();
            let img = dec.decode(&f.data).unwrap().unwrap();
            let stride = img.strides().0;
            let sse: u64 = img
                .y()
                .chunks(stride)
                .zip(y.chunks(2560))
                .flat_map(|(a, b)| a.iter().zip(b))
                .map(|(a, b)| u64::from(a.abs_diff(*b)).pow(2))
                .sum();
            print!(",{},{sse},{us}", f.data.len() + 6);
        }
        println!();
    }
}
