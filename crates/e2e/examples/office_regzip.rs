//! Restore a batch network.csv.gz on stdout from raw CSV on stdin.
//! Keep the explicit flush: it changes the compressed stream before finish.
use std::io::{self, Write};

fn main() -> io::Result<()> {
    let mut gzip = flate2::write::GzEncoder::new(io::stdout().lock(), flate2::Compression::fast());
    io::copy(&mut io::stdin().lock(), &mut gzip)?;
    gzip.flush()?;
    let _ = gzip.finish()?;
    Ok(())
}
