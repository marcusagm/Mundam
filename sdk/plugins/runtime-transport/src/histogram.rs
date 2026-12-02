//! Fixed-width RGB histogram exchanged with the helper, independent of WIT and the catalog.

use std::io;

pub const BIN_COUNT: usize = 256;
pub const FRAME_BYTES: usize = (2 + 3 * BIN_COUNT) * 4;
const MAX_DIMENSION: u32 = 4096;

/// Counts per 8-bit channel for a bounded, nonempty image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RgbHistogram {
    pub width: u32,
    pub height: u32,
    pub channels: [[u32; BIN_COUNT]; 3],
}

impl RgbHistogram {
    /// Checks the declared dimensions and ensures each channel accounts for every pixel.
    pub fn is_valid(&self) -> bool {
        let pixels = u64::from(self.width) * u64::from(self.height);
        (1..=MAX_DIMENSION).contains(&self.width)
            && (1..=MAX_DIMENSION).contains(&self.height)
            && self
                .channels
                .iter()
                .all(|channel| channel.iter().map(|&count| u64::from(count)).sum::<u64>() == pixels)
    }

    pub(crate) fn from_frame(frame: &[u8; FRAME_BYTES]) -> io::Result<Self> {
        let mut histogram = Self {
            width: 0,
            height: 0,
            channels: [[0; BIN_COUNT]; 3],
        };
        for (word, bytes) in histogram.words_mut().zip(frame.chunks_exact(4)) {
            *word = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        }
        if !histogram.is_valid() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid RGB histogram",
            ));
        }
        Ok(histogram)
    }

    /// Serializes the dimensions and RGB bins in little-endian channel order.
    pub fn to_frame(&self) -> [u8; FRAME_BYTES] {
        let mut frame = [0; FRAME_BYTES];
        let values = [&self.width, &self.height]
            .into_iter()
            .chain(self.channels.iter().flatten());
        for (bytes, value) in frame.chunks_exact_mut(4).zip(values) {
            bytes.copy_from_slice(&value.to_le_bytes());
        }
        frame
    }

    fn words_mut(&mut self) -> impl Iterator<Item = &mut u32> {
        [&mut self.width, &mut self.height]
            .into_iter()
            .chain(self.channels.iter_mut().flatten())
    }
}
