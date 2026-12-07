use image_webp::{ColorType, EncodingError, WebPEncoder};
use mundam_runtime_transport::histogram::RgbHistogram;

/// Generates an exact RGB histogram and a lossless WebP large enough to require several reads.
pub fn reference_preview() -> Result<(Vec<u8>, RgbHistogram), EncodingError> {
    let side = 330u32;
    let mut pixels = Vec::new();
    let mut expected = RgbHistogram {
        width: side,
        height: side,
        channels: [[0; 256]; 3],
    };
    let mut sample = 0x1024_0303u32;
    for _ in 0..side * side {
        for channel in &mut expected.channels {
            // Repeatable, low-compression colors keep the image suitable for a multi-range test.
            sample ^= sample << 13;
            sample ^= sample >> 17;
            sample ^= sample << 5;
            let color = sample as u8;
            pixels.push(color);
            channel[usize::from(color)] += 1;
        }
    }
    let mut bytes = Vec::new();
    WebPEncoder::new(&mut bytes).encode(&pixels, side, side, ColorType::Rgb8)?;
    assert!(bytes.len() > 64 * 1024);
    Ok((bytes, expected))
}
