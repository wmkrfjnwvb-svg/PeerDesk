// 从 1440p360 合成游戏桌面的首张全尺寸关键帧开始。只读前九列，后面的文字列会带有逗号。
use peerdesk_e2e::content::{Action, RealisticDesktop};
use peerdesk_media::{
    backend::{EncoderBackend, Finished, FrameAsk, FrameInput, Rates, Submitted},
    screen_to_i420,
    soft::OpenH264Backend,
};
use std::{
    fs,
    io::{self, BufRead},
    path::PathBuf,
};

fn main() {
    let path = PathBuf::from(std::env::args_os().nth(1).unwrap());
    let count: usize = std::env::args().nth(2).unwrap().parse().unwrap();
    fs::create_dir(&path).unwrap();
    let mut capture = RealisticDesktop::new(2560, 1440, 1).unwrap();
    let mut encoder = OpenH264Backend::new();
    encoder
        .reconfigure(
            (2560, 1440),
            Rates {
                bps: 558_720,
                fps: 360,
            },
        )
        .unwrap();
    let mut step = 0;
    for (index, row) in io::stdin().lock().lines().skip(8).take(count).enumerate() {
        let row = row.unwrap();
        let fields = row.split(',').take(9).collect::<Vec<_>>();
        let id: u64 = fields[0].parse().unwrap();
        assert_eq!(id, index as u64 + 8);
        let tick = fields[1].parse::<u64>().unwrap() / 2777 + 1;
        while step < tick {
            capture.step(Action::Video).unwrap();
            step += 1;
        }
        let (w, h, y, u, v) = screen_to_i420(capture.screen());
        assert_eq!((w, h), (2560, 1440));
        let input = FrameInput::I420 {
            y: &y,
            u: &u,
            v: &v,
        };
        let ask = FrameAsk {
            token: id,
            qp: Some(fields[7].parse().unwrap()),
            budget: fields[8].parse().unwrap(),
            keyframe: fields[3].parse().unwrap(),
        };
        let Submitted::Ready(Finished::Frame(frame)) = encoder.submit(input, ask).unwrap() else {
            panic!("软件编码未返回第 {id} 帧");
        };
        assert_eq!(frame.data.len() + 6, fields[4].parse::<usize>().unwrap());
        fs::write(path.join(format!("{id}.bin")), frame.data).unwrap();
    }
}
