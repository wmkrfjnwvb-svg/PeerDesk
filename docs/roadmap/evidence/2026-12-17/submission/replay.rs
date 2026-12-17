#[test]
fn last_change_replay() {
    let mut enc = delayed();
    let mut dec = H264Decoder::new().unwrap();
    let mut id = 1;
    let mut shown = None;
    println!("step,at_us,frame,changed,grant,output_key,bytes,decoded_gray,charged,needs_work");
    for step in 0..40u64 {
        let t = step * 33_333;
        let color = if step == 1 { 0 } else { 0x00ff_ffff };
        let input = Screen::new(320, 192, color);
        let grant = match step {
            0 => 50_000,
            1 => 8_000,
            2 => 4_000,
            _ => 6_000,
        };
        let changed = step < 3;
        let frame = id;
        let mut key = false;
        let mut len = 0;
        let mut charged = 0;
        if changed || enc.wants_refine() {
            enc.set_pace(Pace {
                at: Time(t),
                rate_bps: 1_440_000,
                link_bps: 2_000_000,
            });
            if let Some(f) = enc.encode(id, &input, changed, grant).unwrap() {
                key = f.key;
                println!("payload,{step},{:02x?}", f.payload);
                len = f.payload.len();
                shown = Some(decode(&mut dec, &f).unwrap().row(8, 8, 1)[0] & 255);
                charged = enc.timing().budget_bytes;
                id += 1;
            }
        }
        println!(
            "{step},{t},{frame},{changed},{grant},{key},{len},{},{charged},{}",
            shown.unwrap(),
            enc.wants_refine()
        );
    }
}
