//! Exercises the SDK's preview resource through generated guest bindings.

#[cfg(feature = "histogram-fixture")]
mod histogram;

#[cfg(not(feature = "histogram-fixture"))]
wit_bindgen::generate!({
    path: "../../wit",
    world: "preview-check",
});

#[cfg(not(feature = "histogram-fixture"))]
use mundam::worker::image_preview::open_selected_preview;

#[cfg(not(feature = "histogram-fixture"))]
struct PreviewCheck;

#[cfg(not(feature = "histogram-fixture"))]
impl Guest for PreviewCheck {
    fn read_preview_signature() -> Result<Vec<u8>, PreviewError> {
        let preview = open_selected_preview()?;
        if preview.byte_count() < 12 {
            return Err(PreviewError::InvalidRange);
        }
        let mut signature = Vec::with_capacity(8);
        for offset in [0, 8] {
            let marker = preview.read(offset, 4)?;
            if marker.len() != 4 {
                return Err(PreviewError::Unavailable);
            }
            signature.extend(marker);
        }
        Ok(signature)
    }
}

#[cfg(not(feature = "histogram-fixture"))]
export!(PreviewCheck);
