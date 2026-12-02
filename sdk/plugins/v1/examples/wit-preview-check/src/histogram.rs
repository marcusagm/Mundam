//! Returns deterministic bins to qualify the host's structured result contract.

wit_bindgen::generate!({
    path: "../../wit",
    world: "image-histogram",
});

use mundam::worker::image_preview::open_selected_preview;

struct HistogramFixture;

impl Guest for HistogramFixture {
    fn calculate() -> Result<RgbHistogram, PreviewError> {
        let preview = open_selected_preview()?;
        if preview.byte_count() < 12
            || preview.read(0, 4)? != b"RIFF"
            || preview.read(8, 4)? != b"WEBP"
        {
            return Err(PreviewError::InvalidRange);
        }
        let mut red = vec![0; 256];
        let mut green = vec![0; 256];
        let mut blue = vec![0; 256];
        red[7] = 6;
        green[21] = 3;
        green[32] = 3;
        blue[201] = 6;
        Ok(RgbHistogram {
            width: 2,
            height: 3,
            red,
            green,
            blue,
        })
    }
}

export!(HistogramFixture);
