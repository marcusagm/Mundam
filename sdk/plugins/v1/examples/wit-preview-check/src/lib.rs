//! Exercises the SDK's preview resource through generated guest bindings.

#[cfg(all(feature = "histogram-fixture", not(feature = "histogram-reference")))]
mod histogram;

#[cfg(feature = "histogram-reference")]
mod histogram_reference;

#[cfg(not(any(feature = "histogram-fixture", feature = "histogram-reference")))]
wit_bindgen::generate!({
    path: "../../wit",
    world: "preview-check",
});

#[cfg(not(any(feature = "histogram-fixture", feature = "histogram-reference")))]
use mundam::worker::image_preview::open_selected_preview;

#[cfg(not(any(feature = "histogram-fixture", feature = "histogram-reference")))]
struct PreviewCheck;

#[cfg(not(any(feature = "histogram-fixture", feature = "histogram-reference")))]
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

#[cfg(not(any(feature = "histogram-fixture", feature = "histogram-reference")))]
export!(PreviewCheck);
