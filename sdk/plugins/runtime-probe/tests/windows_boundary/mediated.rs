//! Exercises the production LPAC supervisor with a synthetic preview.

use mundam_runtime_probe::{Outcome, preview::PreviewRead, windows::LpacHelper};
use std::{fs, future, io, path::Path, time::Duration};
use tokio::{sync::Notify, time::Instant};

const PREVIEW: &[u8] = b"RIFF....WEBP";
const FIRST: PreviewRead = PreviewRead {
    offset: 0,
    length: 4,
};
const SECOND: PreviewRead = PreviewRead {
    offset: 8,
    length: 4,
};

pub(super) fn verify(executable: &Path) -> io::Result<()> {
    let component = fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join(
        "../v1/examples/wit-preview-check/target/wasm32-unknown-unknown/release/preview-check.component.wasm",
    ))?;
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()?
        .block_on(async {
            let helper = LpacHelper::stage(executable.to_path_buf()).await?;
            let core =
                wat::parse_str(r#"(module (func (export "run") (result i32) i32.const 42))"#)
                    .map_err(io::Error::other)?;
            let output = helper
                .run_preview(&core, 1, deadline(), future::pending(), |_| {
                    future::ready(Err(io::Error::other(
                        "unexpected broker call from core control",
                    )))
                })
                .await?;
            assert_eq!(output, Outcome::Completed(42), "staged LPAC helper control");
            verify_attempts(&helper, &component).await
        })
}

async fn verify_attempts(helper: &LpacHelper, component: &[u8]) -> io::Result<()> {
    let byte_count = PREVIEW.len() as u32;
    let mut delivered = Vec::new();
    let outcome = helper
        .run_preview(
            component,
            byte_count,
            deadline(),
            future::pending(),
            |request| {
                delivered.push(request);
                future::ready(fixture_bytes(request))
            },
        )
        .await?;
    assert_eq!(
        outcome,
        Outcome::ComponentCompleted(*b"RIFFWEBP"),
        "first LPAC execution delivered {delivered:?}",
    );
    assert_eq!(delivered, [FIRST, SECOND]);

    let mut requests = Vec::new();
    let denial = helper
        .run_preview(
            component,
            byte_count,
            deadline(),
            future::pending(),
            |request| {
                requests.push(request);
                future::ready(if request == SECOND {
                    Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "test approval withdrawn",
                    ))
                } else {
                    fixture_bytes(request)
                })
            },
        )
        .await
        .expect_err("the supervisor accepted the withdrawn approval");
    assert_eq!(denial.kind(), io::ErrorKind::PermissionDenied, "{denial}");
    assert_eq!(requests, [FIRST, SECOND]);

    let mut pending_read = None;
    let timed_out = helper
        .run_preview(
            component,
            byte_count,
            deadline(),
            future::pending(),
            |request| {
                pending_read = Some(request);
                future::pending()
            },
        )
        .await?;
    assert_eq!(timed_out, Outcome::TimedOut);
    assert_eq!(pending_read, Some(FIRST));

    let cancel = Notify::new();
    let cancelled = helper
        .run_preview(
            component,
            byte_count,
            deadline(),
            cancel.notified(),
            |request| {
                assert_eq!(request, FIRST);
                cancel.notify_one();
                future::pending()
            },
        )
        .await?;
    assert_eq!(cancelled, Outcome::Cancelled);
    let recovered = helper
        .run_preview(
            component,
            byte_count,
            deadline(),
            future::pending(),
            |request| future::ready(fixture_bytes(request)),
        )
        .await?;
    assert_eq!(recovered, Outcome::ComponentCompleted(*b"RIFFWEBP"));
    eprintln!(
        "WIT component under LPAC verified: ranges, broker denial, deadline, cancellation and recovery"
    );
    Ok(())
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(5)
}

fn fixture_bytes(request: PreviewRead) -> io::Result<Vec<u8>> {
    let offset = request.offset as usize;
    PREVIEW
        .get(offset..offset + request.length as usize)
        .map(<[u8]>::to_vec)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "unexpected fixture range"))
}
