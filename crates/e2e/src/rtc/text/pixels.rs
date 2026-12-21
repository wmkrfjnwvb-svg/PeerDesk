//! Full-range brightness samples inside text rows only. Pool pixel errors
//! before converting to dB so a good row cannot compensate in log space.
use super::ROW_WIDTH;

#[derive(Debug, Default)]
pub(super) struct Pixels {
    error: f64,
    samples: u32,
    edge_error: f64,
    edges: u32,
    similarity: f64,
    windows: u32,
}

impl Pixels {
    pub fn merge(&mut self, row: &Self) {
        self.error += row.error;
        self.samples += row.samples;
        self.edge_error += row.edge_error;
        self.edges += row.edges;
        self.similarity += row.similarity;
        self.windows += row.windows;
    }

    pub fn accumulate(&mut self, reference: &[u8], visible: &[u8]) {
        for (a, b) in reference.iter().zip(visible) {
            self.error += f64::from(a.abs_diff(*b)).powi(2);
            self.samples += 1;
        }
        // Same central gradient and strict threshold as static_refine_pixels.
        let strip = 3 * ROW_WIDTH;
        for (source, shown) in reference
            .windows(strip)
            .step_by(ROW_WIDTH)
            .zip(visible.windows(strip).step_by(ROW_WIDTH))
        {
            let (up, rest) = source.split_at(ROW_WIDTH);
            let (center, down) = rest.split_at(ROW_WIDTH);
            let vertical = up.iter().zip(down).skip(1);
            let current = shown.iter().skip(ROW_WIDTH + 1);
            for ((triple, (above, below)), actual) in center.windows(3).zip(vertical).zip(current) {
                let [left, expected, right] = triple else {
                    continue;
                };
                let gradient = u16::from(right.abs_diff(*left)) + u16::from(above.abs_diff(*below));
                if gradient > 64 {
                    self.edge_error += f64::from(expected.abs_diff(*actual)).powi(2);
                    self.edges += 1;
                }
            }
        }
        self.add_ssim(reference, visible);
    }

    /// SSIM on all valid 11×11 Gaussian windows (sigma 1.5), separably
    /// convolving the five raw moments. No padding with another row's tone.
    fn add_ssim(&mut self, reference: &[u8], visible: &[u8]) {
        let mut kernel = [0.0; 11];
        for (slot, offset) in kernel.iter_mut().zip(-5..=5) {
            *slot = (-f64::from(offset).powi(2) / 4.5).exp();
        }
        let total: f64 = kernel.iter().sum();
        for weight in &mut kernel {
            *weight /= total;
        }
        let mut horizontal = Vec::with_capacity(reference.len());
        for (a, b) in reference
            .chunks_exact(ROW_WIDTH)
            .zip(visible.chunks_exact(ROW_WIDTH))
        {
            for (x, y) in a.windows(kernel.len()).zip(b.windows(kernel.len())) {
                let mut column = Moments::default();
                for ((&p, &q), &w) in x.iter().zip(y).zip(&kernel) {
                    let (p, q) = (f64::from(p), f64::from(q));
                    column.add(
                        w,
                        Moments {
                            p,
                            q,
                            pp: p * p,
                            qq: q * q,
                            pq: p * q,
                        },
                    );
                }
                horizontal.push(column);
            }
        }
        let width = ROW_WIDTH + 1 - kernel.len();
        let mut row = vec![Moments::default(); width];
        for band in horizontal.windows(width * kernel.len()).step_by(width) {
            row.fill(Moments::default());
            for (line, &w) in band.chunks_exact(width).zip(&kernel) {
                for (dst, &src) in row.iter_mut().zip(line) {
                    dst.add(w, src);
                }
            }
            for sample in &row {
                self.similarity += sample.ssim();
                self.windows += 1;
            }
        }
    }

    pub fn psnr_db(&self) -> f64 {
        if self.samples == 0 {
            f64::NAN
        } else if self.error == 0.0 {
            99.0 // The existing e2e luma_psnr convention for exact pixels.
        } else {
            10.0 * (65_025.0 * f64::from(self.samples) / self.error).log10()
        }
    }

    pub fn edge_mse(&self) -> f64 {
        self.edge_error / f64::from(self.edges)
    }

    pub fn ssim(&self) -> f64 {
        self.similarity / f64::from(self.windows)
    }
}

#[derive(Debug, Default, Clone, Copy)]
struct Moments {
    p: f64,
    q: f64,
    pp: f64,
    qq: f64,
    pq: f64,
}

impl Moments {
    fn add(&mut self, weight: f64, value: Self) {
        self.p += weight * value.p;
        self.q += weight * value.q;
        self.pp += weight * value.pp;
        self.qq += weight * value.qq;
        self.pq += weight * value.pq;
    }

    fn ssim(self) -> f64 {
        let p2 = self.p * self.p;
        let q2 = self.q * self.q;
        let pq = self.p * self.q;
        let var = (self.pp - p2).max(0.0) + (self.qq - q2).max(0.0);
        let cov = self.pq - pq;
        let luminance = (2.0 * pq + 6.5025) / (p2 + q2 + 6.5025);
        let structure = (2.0 * cov + 58.5225) / (var + 58.5225);
        (luminance * structure).clamp(-1.0, 1.0)
    }
}
