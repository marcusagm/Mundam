//! Calculates an RGB histogram from the host's native WebP thumbnail.

use image_webp::WebPDecoder;
use std::io::Cursor;

wit_bindgen::generate!({
    path: "../../wit",
    world: "image-histogram",
});

use mundam::worker::image_preview::open_selected_preview;

const MAX_PREVIEW_BYTES: u32 = 1024 * 1024;
const READ_CHUNK_BYTES: u32 = 64 * 1024;
// The native thumbnail worker preserves ready-made WebP thumbnails up to this size.
const MAX_THUMBNAIL_SIDE: u32 = 330;

struct HistogramReference;

impl Guest for HistogramReference {
    fn calculate() -> Result<RgbHistogram, PreviewError> {
        let bytes = {
            let preview = open_selected_preview()?;
            let byte_count = preview.byte_count();
            if !(12..=MAX_PREVIEW_BYTES).contains(&byte_count) {
                return Err(PreviewError::InvalidRange);
            }

            let mut bytes = Vec::with_capacity(byte_count as usize);
            for offset in (0..byte_count).step_by(READ_CHUNK_BYTES as usize) {
                let length = (byte_count - offset).min(READ_CHUNK_BYTES);
                let chunk = preview.read(offset, length)?;
                if chunk.len() != length as usize {
                    return Err(PreviewError::Unavailable);
                }
                bytes.extend(chunk);
            }
            bytes
        };
        calculate_histogram(&bytes)
    }
}

fn calculate_histogram(bytes: &[u8]) -> Result<RgbHistogram, PreviewError> {
    let mut decoder =
        WebPDecoder::new(Cursor::new(bytes)).map_err(|_| PreviewError::InvalidRange)?;
    let (width, height) = decoder.dimensions();
    if decoder.is_animated()
        || !(1..=MAX_THUMBNAIL_SIDE).contains(&width)
        || !(1..=MAX_THUMBNAIL_SIDE).contains(&height)
    {
        return Err(PreviewError::InvalidRange);
    }
    decoder.set_memory_limit(MAX_PREVIEW_BYTES as usize);
    let channels_per_pixel = if decoder.has_alpha() { 4 } else { 3 };
    let output_size = decoder
        .output_buffer_size()
        .ok_or(PreviewError::InvalidRange)?;
    let mut pixels = vec![0; output_size];
    decoder
        .read_image(&mut pixels)
        .map_err(|_| PreviewError::InvalidRange)?;

    let mut result = RgbHistogram {
        width,
        height,
        red: vec![0; 256],
        green: vec![0; 256],
        blue: vec![0; 256],
    };
    for pixel in pixels.chunks_exact(channels_per_pixel) {
        result.red[usize::from(pixel[0])] += 1;
        result.green[usize::from(pixel[1])] += 1;
        result.blue[usize::from(pixel[2])] += 1;
    }
    Ok(result)
}

export!(HistogramReference);

#[cfg(test)]
mod tests {
    use super::*;
    use image_webp::{ColorType, WebPEncoder};

    #[test]
    fn counts_rgb_at_the_exact_bins() -> Result<(), Box<dyn std::error::Error>> {
        let mut bytes = Vec::new();
        WebPEncoder::new(&mut bytes).encode(
            &[11, 22, 33, 11, 44, 55, 66, 22, 55],
            3,
            1,
            ColorType::Rgb8,
        )?;
        let histogram = calculate_histogram(&bytes)?;
        assert_eq!((histogram.width, histogram.height), (3, 1));
        assert_eq!((histogram.red[11], histogram.red[66]), (2, 1));
        assert_eq!((histogram.green[22], histogram.green[44]), (2, 1));
        assert_eq!((histogram.blue[33], histogram.blue[55]), (1, 2));
        for channel in [histogram.red, histogram.green, histogram.blue] {
            assert_eq!(channel.iter().sum::<u32>(), 3);
        }
        Ok(())
    }

    #[test]
    fn counts_each_pixel_and_ignores_the_alpha_channel() -> Result<(), Box<dyn std::error::Error>> {
        let mut bytes = Vec::new();
        WebPEncoder::new(&mut bytes).encode(
            &[50, 60, 70, 128, 50, 80, 90, 255],
            2,
            1,
            ColorType::Rgba8,
        )?;
        let histogram = calculate_histogram(&bytes)?;
        assert_eq!(histogram.red[50], 2);
        assert_eq!((histogram.green[60], histogram.green[80]), (1, 1));
        assert_eq!((histogram.blue[70], histogram.blue[90]), (1, 1));
        Ok(())
    }

    #[test]
    fn refuses_invalid_webp_and_dimensions_outside_the_native_thumbnail(
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert!(matches!(
            calculate_histogram(b"RIFF....WEBP"),
            Err(PreviewError::InvalidRange)
        ));
        let mut bytes = Vec::new();
        let width = MAX_THUMBNAIL_SIDE + 1;
        WebPEncoder::new(&mut bytes).encode(
            &vec![0; width as usize * 3],
            width,
            1,
            ColorType::Rgb8,
        )?;
        assert!(matches!(
            calculate_histogram(&bytes),
            Err(PreviewError::InvalidRange)
        ));
        Ok(())
    }
}
