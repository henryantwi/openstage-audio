//! Captures audio from a device: finding it, opening it, and passing what it records
//! to another thread.

mod device;
mod queue;

pub use device::{choose_config, describe, find_device, listen};
pub use osa_recorder::Stats;
pub use queue::{Piece, QueueReader, QueueWriter, queue};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Peak levels in dB below full scale, eight channels to a row.
pub fn meter_rows(peaks: &[f32]) -> Vec<String> {
    let cells: Vec<String> = peaks
        .iter()
        .enumerate()
        .map(|(channel, &peak)| {
            let level = if peak > 0.0 {
                format!("{:.0}", 20.0 * peak.log10())
            } else {
                "-inf".to_owned()
            };
            format!("{:>3}:{level:>5}", channel + 1)
        })
        .collect();
    cells.chunks(8).map(|row| row.join("  ")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meters_show_decibels() {
        assert_eq!(
            meter_rows(&[1.0, 0.5, 0.0]),
            ["  1:    0    2:   -6    3: -inf"]
        );
    }
}
