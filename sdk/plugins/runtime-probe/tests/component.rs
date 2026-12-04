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

#[cfg(windows)]
#[tokio::test]
#[ignore = "generate the WebP histogram reference component first"]
async fn webp_histogram_fits_the_production_lpac_budget() -> TestResult {
    use image_webp::{ColorType, WebPEncoder};
    use mundam_runtime_probe::{preview::PreviewRead, windows::LpacHelper};
    use tokio::{sync::oneshot, time::Instant};

    let component = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join(
        "../v1/examples/wit-preview-check/target/histogram-reference/wasm32-unknown-unknown/release/image-histogram-reference.component.wasm",
    ))?;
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
            // A repeatable, low-compression pattern forces the guest to read multiple ranges.
            sample ^= sample << 13;
            sample ^= sample >> 17;
            sample ^= sample << 5;
            let color = sample as u8;
            pixels.push(color);
            channel[usize::from(color)] += 1;
        }
    }
    let mut preview = Vec::new();
    WebPEncoder::new(&mut preview).encode(&pixels, side, side, ColorType::Rgb8)?;
    assert!(preview.len() > 64 * 1024);
    let mut requested = 0;
    let helper =
        LpacHelper::stage(Path::new(env!("CARGO_BIN_EXE_mundam-runtime-probe")).to_path_buf())
            .await?;
    let (cancel, cancelled) = oneshot::channel();
    let mut cancel = Some(cancel);
    let mut interrupted_reads = Vec::new();
    let interrupted = helper
        .run_preview_in_mode(
            &component,
            preview.len().try_into()?,
            PreviewMode::Histogram,
            Instant::now() + Duration::from_secs(5),
            async {
                let _ = cancelled.await;
            },
            |request: PreviewRead| {
                interrupted_reads.push(request.offset);
                let start = request.offset as usize;
                let end = start + request.length as usize;
                let bytes = if start == 0 {
                    Some(preview[start..end].to_vec())
                } else {
                    if let Some(cancel) = cancel.take() {
                        let _ = cancel.send(());
                    }
                    None
                };
                async move {
                    match bytes {
                        Some(bytes) => Ok(bytes),
                        None => future::pending().await,
                    }
                }
            },
        )
        .await;
    let result = helper
        .run_preview_in_mode(
            &component,
            preview.len().try_into()?,
            PreviewMode::Histogram,
            Instant::now() + Duration::from_secs(5),
            future::pending(),
            |request: PreviewRead| {
                let start = request.offset as usize;
                let end = start + request.length as usize;
                assert_eq!(start, requested);
                requested = end;
                future::ready(Ok(preview[start..end].to_vec()))
            },
        )
        .await;
    helper.close().await?;
    assert_eq!(interrupted?, Outcome::Cancelled);
    assert_eq!(interrupted_reads, [0, 64 * 1024]);
    let outcome = result?;
    let Outcome::HistogramCompleted(actual) = outcome else {
        panic!("expected RGB histogram, received {outcome:?}");
    };
    assert_eq!(*actual, expected);
    assert_eq!(requested, preview.len());
    Ok(())
}
