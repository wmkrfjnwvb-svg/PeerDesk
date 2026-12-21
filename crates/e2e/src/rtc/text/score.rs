use std::io::{self, Write};

use super::{Line, Pixels};

/// Per-size, per-background evidence. '?' denotes an explicit rejection. An
/// empty recognized line means there were no display pixels for this sample.
#[derive(Debug, Clone)]
pub struct TextRow {
    pub px: u8,
    pub dark: bool,
    pub y: u16,
    pub expected: String,
    pub recognized: String,
    pub chars: u32,
    pub edits: u32,
    pub unknown: u32,
    pub critical_digits: u32,
    pub critical_errors: u32,
    pub psnr_db: f64,
    pub ssim: f64,
    pub edge_mse: f64,
}

impl TextRow {
    pub(super) fn new(line: &Line<'_>, recognized: String, pixels: &Pixels) -> Self {
        let specimen = line.specimen;
        let label = format!("{}{}", specimen.han, specimen.latin);
        let expected = format!("{label}{}", line.digits);
        let chars = count(&expected);
        let critical_digits = count(&line.digits);
        // A shifted number, including a missing leading zero, is wrong at
        // every affected position regardless of the optimal edit alignment.
        let matches = recognized
            .chars()
            .skip(label.chars().count())
            .zip(line.digits.chars())
            .filter(|(shown, required)| shown == required)
            .count();
        let unknown = if recognized.is_empty() {
            chars
        } else {
            u32::try_from(recognized.matches('?').count()).unwrap_or(chars)
        };
        Self {
            px: specimen.px,
            dark: specimen.dark,
            y: line.y,
            edits: edit_distance(&expected, &recognized),
            expected,
            recognized,
            chars,
            unknown,
            critical_digits,
            critical_errors: critical_digits - u32::try_from(matches).unwrap_or_default(),
            psnr_db: pixels.psnr_db(),
            ssim: pixels.ssim(),
            edge_mse: pixels.edge_mse(),
        }
    }
}

/// Raw totals. Pool counts, not percentages, over the prescribed display
/// intervals. No picture makes the pixel metrics unavailable (NaN internally).
#[derive(Debug, Clone)]
pub struct TextScore {
    pub chars: u32,
    pub edits: u32,
    pub unknown: u32,
    pub critical_digits: u32,
    pub critical_errors: u32,
    pub psnr_db: f64,
    pub ssim: f64,
    pub edge_mse: f64,
    pub rows: Vec<TextRow>,
}

impl TextScore {
    pub(super) fn new(rows: Vec<TextRow>, pixels: &Pixels) -> Self {
        Self {
            chars: rows.iter().map(|row| row.chars).sum(),
            edits: rows.iter().map(|row| row.edits).sum(),
            unknown: rows.iter().map(|row| row.unknown).sum(),
            critical_digits: rows.iter().map(|row| row.critical_digits).sum(),
            critical_errors: rows.iter().map(|row| row.critical_errors).sum(),
            psnr_db: pixels.psnr_db(),
            ssim: pixels.ssim(),
            edge_mse: pixels.edge_mse(),
            rows,
        }
    }

    pub const ROW_HEADER: &'static str = concat!(
        "font_px,background,top,expected,recognized,chars,edits,unknown,",
        "critical_digits,critical_errors,psnr_db,ssim,edge_mse"
    );

    /// Each line carries the caller's already escaped CSV prefix (scenario,
    /// identity, time, etc.). Both text columns use only the synthetic alphabet.
    pub fn write_rows(&self, writer: &mut impl Write, prefix: &str) -> io::Result<()> {
        for row in &self.rows {
            if !prefix.is_empty() {
                write!(writer, "{prefix},")?;
            }
            writeln!(
                writer,
                "{},{},{},{},{},{},{},{},{},{},{},{},{}",
                row.px,
                if row.dark { "dark" } else { "light" },
                row.y,
                row.expected,
                row.recognized,
                row.chars,
                row.edits,
                row.unknown,
                row.critical_digits,
                row.critical_errors,
                metric(row.psnr_db),
                metric(row.ssim),
                metric(row.edge_mse)
            )?;
        }
        Ok(())
    }
}

fn metric(value: f64) -> String {
    if value.is_finite() {
        value.to_string()
    } else {
        "NA".to_owned()
    }
}

fn count(input: &str) -> u32 {
    u32::try_from(input.chars().count()).unwrap_or_default()
}

/// Unicode scalar Levenshtein distance. The fixed corpus contains no combining
/// sequences. A rejected cell counts as an error instead of disappearing.
pub(super) fn edit_distance(expected: &str, actual: &str) -> u32 {
    let mut costs: Vec<_> = (0..=count(actual)).collect();
    for wanted in expected.chars() {
        let Some((initial, rest)) = costs.split_first_mut() else {
            break;
        };
        let mut diagonal = *initial;
        *initial += 1;
        let mut left = *initial;
        for (cost, observed) in rest.iter_mut().zip(actual.chars()) {
            let above = *cost;
            *cost = (diagonal + u32::from(observed != wanted)).min(above.min(left) + 1);
            diagonal = above;
            left = *cost;
        }
    }
    costs.last().copied().unwrap_or_default()
}
