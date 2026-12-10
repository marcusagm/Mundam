//! Exercises the catalog dispatcher with the signed macOS qualification helper.

use super::*;
use crate::{
    core::{
        plugins::{
            asset_data::PluginSectionTarget, inspector::PluginHistogramState,
            jobs::PluginWorkerRuntime,
        },
        processing::budget::ProcessingBudget,
    },
    infra::database::plugin_jobs::SqlitePluginJobStore,
    processing::workers::plugins,
};
use mundam_runtime_transport::{macos::VerifiedHelper, Outcome};
use std::{io, path::PathBuf};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scenario {
    Publish,
    RejectHelper,
    RevokePublisher,
    ReactivatePackage,
    ReplaceThumbnail,
    Interrupt,
}

#[tokio::test]
#[ignore = "requires the signed macOS proof helper and the reference histogram component"]
async fn plugin_inspector_histogram_runs_in_the_signed_macos_helper() -> TestResult {
    run_inspector_histogram(Scenario::Publish).await
}

#[tokio::test]
#[ignore = "requires the signed macOS proof helper and the reference histogram component"]
async fn plugin_inspector_histogram_rejects_the_wrong_macos_helper_identity() -> TestResult {
    run_inspector_histogram(Scenario::RejectHelper).await
}

#[tokio::test]
#[ignore = "requires the signed macOS proof helper and the reference histogram component"]
async fn plugin_inspector_histogram_discards_the_result_after_publisher_revocation() -> TestResult {
    run_inspector_histogram(Scenario::RevokePublisher).await
}

#[tokio::test]
#[ignore = "requires the signed macOS proof helper and the reference histogram component"]
async fn plugin_inspector_histogram_discards_the_result_from_a_previous_activation() -> TestResult {
    run_inspector_histogram(Scenario::ReactivatePackage).await
}

#[tokio::test]
#[ignore = "requires the signed macOS proof helper and the reference histogram component"]
async fn plugin_inspector_histogram_discards_the_result_from_a_previous_preview() -> TestResult {
    run_inspector_histogram(Scenario::ReplaceThumbnail).await
}

#[tokio::test]
#[ignore = "requires the signed macOS proof helper and the reference histogram component"]
async fn plugin_inspector_histogram_resumes_the_job_interrupted_by_shutdown() -> TestResult {
    run_inspector_histogram(Scenario::Interrupt).await
}

async fn run_inspector_histogram(scenario: Scenario) -> TestResult {
    let cdhash = if scenario == Scenario::RejectHelper {
        "0000000000000000000000000000000000000000".into()
    } else {
        std::env::var("MUNDAM_MACOS_PROOF_CDHASH")?
    };
    let helper = PathBuf::from(
        std::env::var_os("MUNDAM_MACOS_PROOF_HELPER").ok_or("missing signed proof helper")?,
    )
    .canonicalize()?;
    let helper = Arc::new(VerifiedHelper::new(helper, cdhash)?);
    let component = tokio::fs::read(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(
        "../sdk/plugins/v1/examples/wit-preview-check/target/histogram-reference/wasm32-unknown-unknown/release/image-histogram-reference.component.wasm",
    ))
    .await?;
    let fixture = Arc::new(
        ApprovalFixture::install_with_result(Some(("wit-image-histogram-v1", &component)), true)
            .await?,
    );
    fixture.service.enable(&fixture.review, Vec::new()).await?;
    let locked = fixture
        .registry
        .lock_approved_package(&fixture.review.catalog_id, &fixture.review.plugin_id)
        .await?
        .ok_or("missing approval")?;
    let revision = locked.package().revision();
    drop(locked);
    let target = || PluginSectionTarget {
        asset_id: "asset".into(),
        plugin_id: fixture.review.plugin_id.clone(),
        section_id: "histogram".into(),
        package_revision: revision.clone(),
    };
    let catalog = &fixture.preview.fixture;
    let ledger = catalog.ledger.as_ref();
    let jobs = Arc::new(SqlitePluginJobStore(catalog.pool.clone()));
    let runtime = PluginWorkerRuntime::ReferencePackage(fixture.review.package_digest);
    assert!(matches!(
        fixture
            .service
            .inspector_histogram(ledger, jobs.as_ref(), target(), runtime, true)
            .await?,
        PluginHistogramState::Pending
    ));

    let shutdown = CancellationToken::new();
    let budget = Arc::new(ProcessingBudget::new(1));
    let queue_fixture = fixture.clone();
    let queue_jobs = jobs.clone();
    let queue_shutdown = shutdown.clone();
    let queue_helper = helper.clone();
    tokio::time::timeout(
        Duration::from_secs(10),
        plugins::run(
            jobs.clone(),
            budget.clone(),
            shutdown,
            move |lease, cancellation| {
                let fixture = queue_fixture.clone();
                let jobs = queue_jobs.clone();
                let helper = queue_helper.clone();
                let stop = queue_shutdown.clone();
                async move {
                    assert!(!lease.work.approval.background);
                    let outcome = async {
                        let worker = fixture
                            .prepare(plugins::attempt(&lease, cancellation.clone()))
                            .await?;
                        worker.execute_macos(&helper).await
                    }
                    .await;
                    if scenario == Scenario::RejectHelper {
                        assert!(matches!(&outcome, Err(AppError::Io(error)) if error.kind() == io::ErrorKind::PermissionDenied), "{outcome:?}");
                    } else {
                        assert!(matches!(outcome, Ok(Outcome::HistogramCompleted(_))), "{outcome:?}");
                        // Run the competing change after receiving a real histogram and
                        // before the consumer attempts the publication transaction.
                        change_before_publication(&fixture, scenario, &stop).await?;
                    }
                    let finish = plugins::finish(
                        &fixture.service,
                        jobs.as_ref(),
                        &lease,
                        outcome,
                        &cancellation,
                    )
                    .await;
                    stop.cancel();
                    assert!(finish?, "the consumer lost its lease before the transition");
                    Ok(())
                }
            },
        ),
    )
    .await?;
    assert_eq!(budget.snapshot().active, 0);
    let (job_id, job_state, attempts, active_lease, last_issue) =
        sqlx::query_as::<_, (String, String, i64, Option<String>, Option<String>)>(
            "SELECT id, state, attempts, lease_id, last_issue FROM plugin_worker_jobs",
        )
        .fetch_one(&catalog.pool)
        .await?;
    assert_eq!(active_lease, None);
    let expected = match scenario {
        Scenario::Publish => ("succeeded", 1, None),
        Scenario::RejectHelper => ("pending", 1, Some("host_failure")),
        Scenario::Interrupt => ("pending", 0, None),
        _ => ("obsolete", 1, None),
    };
    assert_eq!(
        (job_state.as_str(), attempts, last_issue.as_deref()),
        expected
    );
    if scenario != Scenario::Publish {
        let results: i64 = sqlx::query_scalar("SELECT count(*) FROM plugin_derived_results")
            .fetch_one(&catalog.pool)
            .await?;
        assert_eq!(results, 0);
        if scenario != Scenario::Interrupt {
            return Ok(());
        }
        let resumed = jobs.claim().await?.ok_or("missing resumable job")?;
        assert_eq!(resumed.job_id, job_id);
        let cancellation = CancellationToken::new();
        let worker = fixture
            .prepare(plugins::attempt(&resumed, cancellation.clone()))
            .await?;
        let outcome = worker.execute_macos(&helper).await;
        assert!(
            matches!(outcome, Ok(Outcome::HistogramCompleted(_))),
            "{outcome:?}"
        );
        assert!(
            plugins::finish(
                &fixture.service,
                jobs.as_ref(),
                &resumed,
                outcome,
                &cancellation
            )
            .await?
        );
    }
    let state = fixture
        .service
        .inspector_histogram(ledger, jobs.as_ref(), target(), runtime, false)
        .await?;
    let PluginHistogramState::Available { data } = state else {
        return Err("signed helper did not publish a cached histogram".into());
    };
    assert_eq!((data.width, data.height), (2, 3));
    for counts in [&data.red, &data.green, &data.blue] {
        assert_eq!(counts.len(), 256);
        assert_eq!(counts[0], 6);
        assert!(counts[1..].iter().all(|&count| count == 0));
    }
    assert!(!jobs.has_due_work().await?);
    Ok(())
}

async fn change_before_publication(
    fixture: &ApprovalFixture,
    scenario: Scenario,
    shutdown: &CancellationToken,
) -> AppResult<()> {
    match scenario {
        Scenario::RevokePublisher | Scenario::ReactivatePackage => {
            let registry = SqlitePluginRegistry::open(&registry_path(&fixture.preview)).await?;
            let other = PluginService::new(Arc::new(registry));
            if scenario == Scenario::RevokePublisher {
                other.revoke_publisher(fixture.publisher.clone()).await?;
            } else {
                other
                    .disable(&fixture.review.catalog_id, &fixture.review.plugin_id)
                    .await?;
                fixture.service.enable(&fixture.review, Vec::new()).await?;
            }
        }
        Scenario::ReplaceThumbnail => fixture.preview.regenerate().await?,
        Scenario::Interrupt => shutdown.cancel(),
        Scenario::Publish | Scenario::RejectHelper => {}
    }
    Ok(())
}
