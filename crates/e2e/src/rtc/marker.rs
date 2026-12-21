//! Small visual receipts, used only in designated scenes. An idle source keeps
//! both numbers unchanged, even if a lost reference forces a new keyframe.
//! The second number is the source which first reflected an applied input.
//! It persists across autonomous animation until another input replaces it.

use peerdesk_core::screen::Screen;

const CELL: u16 = 6;
const COLS: u16 = 20;
const ROWS: u16 = 4;
pub(super) const WIDTH: u16 = CELL * (COLS + 2);
pub(super) const HEIGHT: u16 = CELL * ROWS * 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Mark {
    pub scene: u32,
    pub applied: u32,
}

fn check(epoch: u64, mark: Mark) -> u16 {
    let mut crc = 0xffff_u16;
    for b in epoch
        .to_be_bytes()
        .into_iter()
        .chain(mark.scene.to_be_bytes())
        .chain(mark.applied.to_be_bytes())
    {
        crc ^= u16::from(b) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
        }
    }
    crc
}

pub(super) fn paint(screen: &mut Screen, epoch: u64, mark: Mark) {
    let word = (u128::from(mark.scene) << 48)
        | (u128::from(mark.applied) << 16)
        | u128::from(check(epoch, mark));
    for row in 0..2 * ROWS {
        let y = row * CELL;
        screen.fill(0, y, CELL, CELL, 0x101010);
        screen.fill(CELL, y, CELL, CELL, 0xf0f0f0);
        for col in 0..COLS {
            let bit = (row % ROWS) * COLS + col;
            let high = ((word >> bit) & 1 != 0) ^ (row >= ROWS);
            let color = if high { 0xf0f0f0 } else { 0x101010 };
            screen.fill((col + 2) * CELL, y, CELL, CELL, color);
        }
    }
}

/// Each row has its own dark and light reference. Sample the centre only
/// so the codec can blur block boundaries. Both copies must agree, and an
/// old screen's tag cannot be parsed as a tag from the new permission epoch.
pub(super) fn read(epoch: u64, pixel: impl Fn(u16, u16) -> u8) -> Option<Mark> {
    let mut word = 0_u128;
    for row in 0..2 * ROWS {
        let y = row * CELL + CELL / 2;
        let value = |col: u16| {
            let x = col * CELL + CELL / 2;
            (u16::from(pixel(x - 1, y - 1))
                + u16::from(pixel(x, y - 1))
                + u16::from(pixel(x - 1, y))
                + u16::from(pixel(x, y)))
                / 4
        };
        let (low, high) = (value(0), value(1));
        if high < low + 64 {
            return None;
        }
        for col in 0..COLS {
            let v = value(col + 2);
            let bit = (row % ROWS) * COLS + col;
            let middle = (low + high) / 2;
            if v.abs_diff(middle) < (high - low) / 8 {
                return None;
            }
            if row < ROWS {
                word |= u128::from(v > middle) << bit;
            } else if ((word >> bit) & 1 != 0) == (v > middle) {
                return None;
            }
        }
    }
    let mark = Mark {
        scene: u32::try_from(word >> 48).ok()?,
        applied: u32::try_from((word >> 16) & 0xffff_ffff).ok()?,
    };
    (mark.scene > 0
        && mark.applied <= mark.scene
        && word & 0xffff == u128::from(check(epoch, mark)))
    .then_some(mark)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn extract(screen: &Screen, epoch: u64) -> Option<Mark> {
        read(epoch, |x, y| {
            let rgb = screen.row(x, y, 1).first().copied().unwrap_or(0);
            u8::try_from(rgb & 255).unwrap_or_default()
        })
    }

    #[test]
    fn corruption_and_old_permission_cannot_create_a_receipt() {
        let mut screen = Screen::new(WIDTH, HEIGHT, 0);
        let mark = Mark {
            scene: 0xabcd_ffff,
            applied: 0x1234_5678,
        };
        assert_eq!(extract(&screen, 12), None);
        paint(&mut screen, 12, mark);
        assert_eq!(extract(&screen, 12), Some(mark));
        assert_eq!(extract(&screen, 13), None);
        screen.fill(2 * CELL, 0, CELL, CELL, 0x808080);
        assert_eq!(extract(&screen, 12), None);
    }
}
