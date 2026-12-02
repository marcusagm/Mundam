#![cfg(feature = "component-proof")]

use mundam_runtime_probe::{Outcome, PreviewRejection, supervised::run_with_preview};
use mundam_runtime_transport::{
    COMPONENT_HEADER,
    histogram::RgbHistogram,
    preview::{HISTOGRAM_RESULT, PreviewMode, exchange},
};
use std::{future, io, path::Path, time::Duration};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[tokio::test]
async fn component_cannot_import_an_unrelated_interface() -> TestResult {
    let component = wat::parse_str(r#"(component (import "unrelated" (instance)))"#)?;
    let working_directory = tempfile::tempdir()?;
    let result = run_with_preview(
        Path::new(env!("CARGO_BIN_EXE_mundam-runtime-probe")),
        working_directory.path(),
        &component,
        12,
        Duration::from_secs(2),
        future::pending(),
        |_| future::ready(Err(io::Error::other("unexpected broker read"))),
    )
    .await?;
    assert_eq!(result, Outcome::ImportsDenied);
    Ok(())
}

#[tokio::test]
#[ignore = "generate the WIT example component first"]
async fn component_range_error_travels_through_the_supervisor() -> TestResult {
    let component = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join(
        "../v1/examples/wit-preview-check/target/wasm32-unknown-unknown/release/preview-check.component.wasm",
    ))?;
    let working_directory = tempfile::tempdir()?;
    let result = run_with_preview(
        Path::new(env!("CARGO_BIN_EXE_mundam-runtime-probe")),
        working_directory.path(),
        &component,
        8,
        Duration::from_secs(2),
        future::pending(),
        |_| future::ready(Err(io::Error::other("short preview reached the broker"))),
    )
    .await?;
    assert_eq!(
        result,
        Outcome::PreviewRejected(PreviewRejection::InvalidRange)
    );
    Ok(())
}

#[tokio::test]
async fn histogram_frames_require_the_signed_mode_and_exact_bounded_payload() -> io::Result<()> {
    let mut histogram = RgbHistogram {
        width: 2,
        height: 1,
        channels: [[0; 256]; 3],
    };
    for channel in &mut histogram.channels {
        channel[42] = 2;
    }
    let mut frame = vec![HISTOGRAM_RESULT];
    frame.extend(histogram.to_frame());
    async fn receive(frame: &[u8], mode: PreviewMode) -> io::Result<Outcome> {
        exchange(tokio::io::sink(), frame, COMPONENT_HEADER, 12, mode, |_| {
            std::future::ready(Err(io::Error::other("unexpected read")))
        })
        .await
    }
    assert_eq!(
        receive(frame.as_slice(), PreviewMode::Histogram).await?,
        Outcome::HistogramCompleted(Box::new(histogram.clone()))
    );
    assert!(
        receive(frame.as_slice(), PreviewMode::Signature)
            .await
            .is_err()
    );
    assert!(
        receive(&frame[..frame.len() - 1], PreviewMode::Histogram)
            .await
            .is_err()
    );
    frame.push(0);
    assert!(
        receive(frame.as_slice(), PreviewMode::Histogram)
            .await
            .is_err()
    );
    histogram.channels[0][42] = u32::MAX;
    frame.truncate(1);
    frame.extend(histogram.to_frame());
    assert!(
        receive(frame.as_slice(), PreviewMode::Histogram)
            .await
            .is_err()
    );
    Ok(())
}
