use mundam_runtime_transport::{
    Outcome,
    preview::{self, PreviewMode, PreviewRead},
};
use std::{
    env,
    ffi::OsStr,
    fs,
    future::{self, Future},
    io::{self, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
    path::{Path, PathBuf},
    process::Stdio,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
    sync::Notify,
    time::{sleep, timeout},
};

#[path = "../fixtures/webp_histogram.rs"]
mod webp_histogram;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
type Launcher<'a> =
    &'a dyn Fn(
        &Path,
        &[&OsStr],
    ) -> io::Result<(super::spawn::FixtureProcess, tokio::net::UnixStream)>;

const LIMIT: Duration = Duration::from_secs(5);
const DEBUG_COMPILATION_LIMIT: Duration = Duration::from_secs(60);
const MEDIATED: &[u8; 5] = b"probe";
const DESCRIPTOR_SENTINEL: &[u8] = b"disposable control";
const ENTITLEMENTS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>com.apple.security.app-sandbox</key><true/></dict></plist>"#;

pub fn native_control() -> TestResult {
    let file = PathBuf::from(env::args_os().nth(2).ok_or("missing control file")?);
    let endpoint: SocketAddr = env::args()
        .nth(3)
        .ok_or("missing control endpoint")?
        .parse()?;
    let descriptor: RawFd = env::args()
        .nth(4)
        .ok_or("missing control descriptor")?
        .parse()?;
    let mut payload = [0; MEDIATED.len()];
    io::stdin().read_exact(&mut payload)?;
    assert_eq!(&payload, MEDIATED);
    let mut output = io::stdout().lock();
    writeln!(output, "pipe=allowed")?;
    writeln!(output, "descriptor={}", descriptor_state(descriptor)?)?;
    describe(&mut output, "read", fs::read(&file))?;
    describe(
        &mut output,
        "write",
        fs::OpenOptions::new().write(true).open(&file),
    )?;
    let marker = file.with_extension("creation-test");
    let created = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&marker);
    if created.is_ok() {
        fs::remove_file(marker)?;
    }
    describe(&mut output, "create", created)?;
    describe(
        &mut output,
        "network",
        TcpStream::connect_timeout(&endpoint, LIMIT),
    )?;
    describe(
        &mut output,
        "process",
        std::process::Command::new("/usr/bin/true").status(),
    )?;
    let environment = env::var_os("MUNDAM_BOUNDARY_SENTINEL").is_some();
    writeln!(output, "environment={environment}")?;
    Ok(())
}

fn descriptor_state(descriptor: RawFd) -> io::Result<&'static str> {
    // SAFETY: F_GETFD inspects the supplied descriptor number without changing it.
    let flags = unsafe { libc::fcntl(descriptor, libc::F_GETFD) };
    if flags < 0 {
        let error = io::Error::last_os_error();
        return if error.raw_os_error() == Some(libc::EBADF) {
            Ok("closed")
        } else {
            Err(error)
        };
    }
    let mut sentinel = [0; DESCRIPTOR_SENTINEL.len()];
    // SAFETY: Reads into a live buffer without changing the shared offset of the fixture.
    let received =
        unsafe { libc::pread(descriptor, sentinel.as_mut_ptr().cast(), sentinel.len(), 0) };
    if received == sentinel.len() as isize && sentinel == DESCRIPTOR_SENTINEL {
        Ok("sentinel")
    } else {
        Ok("present")
    }
}

fn describe(output: &mut impl Write, name: &str, result: io::Result<impl Sized>) -> io::Result<()> {
    match result {
        Ok(_) => writeln!(output, "{name}=allowed"),
        Err(error) => writeln!(output, "{name}={:?}", error.kind()),
    }
}

/// Signs a disposable native fixture with a bundle identity recognized by App Sandbox.
pub(super) async fn test_bundle(root: &Path, label: &str, binary: &Path) -> TestResult<PathBuf> {
    let bundle = root.join(format!("{label}.app"));
    let contents = bundle.join("Contents");
    let executable = contents.join("MacOS/mundam-test");
    fs::create_dir_all(contents.join("MacOS"))?;
    fs::copy(binary, &executable)?;
    let identifier = format!("com.mundam.runtime-boundary.{label}");
    fs::write(
        contents.join("Info.plist"),
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>{identifier}</string>
<key>CFBundleExecutable</key><string>mundam-test</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleVersion</key><string>1</string>
</dict></plist>"#
        ),
    )?;
    let entitlements = root.join("sandbox.plist");
    fs::write(&entitlements, ENTITLEMENTS)?;
    let signed = Command::new("/usr/bin/codesign")
        .args(["--force", "--sign", "-", "--entitlements"])
        .arg(&entitlements)
        .arg(&bundle)
        .status()
        .await?;
    if !signed.success() {
        return Err("macOS refused to sign the test app".into());
    }
    let verified = Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict"])
        .arg(&bundle)
        .status()
        .await?;
    if !verified.success() {
        return Err("macOS refused to verify the test app".into());
    }
    Ok(executable)
}

async fn check_native(
    executable: &Path,
    outside: &Path,
    endpoint: SocketAddr,
    sentinel: RawFd,
    expected: &[&str],
) -> TestResult {
    let mut command = Command::new(executable);
    command
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .arg("--control")
        .arg(outside)
        .arg(endpoint.to_string())
        .arg(sentinel.to_string())
        .env("MUNDAM_BOUNDARY_SENTINEL", "disposable");
    let mut child = command.spawn()?;
    child
        .stdin
        .take()
        .ok_or("missing input")?
        .write_all(MEDIATED)
        .await?;
    let output = timeout(LIMIT, child.wait_with_output()).await??;
    if !output.status.success() {
        return Err(format!("native control exited with {}", output.status).into());
    }
    let text = String::from_utf8(output.stdout)?;
    for line in expected.iter().copied().chain(["pipe=allowed"]) {
        assert!(
            text.lines().any(|value| value == line),
            "Missing {line:?} in {text}"
        );
    }
    Ok(())
}

async fn check_restricted(
    launch: Launcher<'_>,
    executable: &Path,
    control_argument: &str,
    outside: &Path,
    endpoint: SocketAddr,
    sentinel: RawFd,
    process_outcomes: &[&str],
) -> TestResult {
    let endpoint = endpoint.to_string();
    let sentinel = sentinel.to_string();
    let args = [
        OsStr::new(control_argument),
        outside.as_os_str(),
        OsStr::new(&endpoint),
        OsStr::new(&sentinel),
    ];
    let (mut process, mut stream) = launch(executable, &args)?;
    stream.write_all(MEDIATED).await?;
    let mut text = String::new();
    let status = timeout(LIMIT, async {
        stream.read_to_string(&mut text).await?;
        process.wait().await
    })
    .await??;
    assert!(
        status.status.success(),
        "restricted control exited with {}",
        status.status
    );
    for line in [
        "pipe=allowed",
        "descriptor=closed",
        "read=PermissionDenied",
        "write=PermissionDenied",
        "create=PermissionDenied",
        "network=PermissionDenied",
        "environment=false",
    ] {
        assert!(
            text.lines().any(|value| value == line),
            "Missing {line:?} in {text}"
        );
    }
    let process_outcome = text.lines().find(|line| line.starts_with("process="));
    assert!(
        process_outcome.is_some_and(|outcome| process_outcomes.contains(&outcome)),
        "Expected subprocess denial ({process_outcomes:?}) in {text}"
    );
    eprintln!("macOS subprocess denial: {process_outcome:?}");
    Ok(())
}

async fn run_histogram(
    launch: Launcher<'_>,
    worker: &Path,
    module: &[u8],
    count: u32,
    broker: impl preview::PreviewBroker,
    deadline: impl Future<Output = ()>,
) -> TestResult<Option<(Outcome, u64)>> {
    let (mut child, mut stream) = launch(worker, &[])?;
    let (output, input) = stream.split();
    let exchange = async {
        let result =
            preview::exchange(input, output, module, count, PreviewMode::Histogram, broker).await?;
        let exit = child.wait().await?;
        if !exit.status.success() {
            return Err(io::Error::other("sandboxed worker exited with an error"));
        }
        Ok((result, exit.peak_resident_bytes))
    };
    let result: io::Result<(Outcome, u64)> = tokio::select! {
        result = exchange => result,
        _ = deadline => {
            child.stop()?;
            return Ok(None);
        }
    };
    if result.is_err() {
        child.stop()?;
    }
    Ok(Some(result?))
}

pub async fn run() -> TestResult {
    let mode = env::args_os().nth(1);
    let stateless = mode.as_deref() == Some(OsStr::new("--stateless-experiment"));
    let direct = mode.as_deref() == Some(OsStr::new("--direct-experiment"));
    let verified_stateless =
        direct && env::var_os("MUNDAM_MACOS_PROOF_STATELESS").as_deref() == Some(OsStr::new("1"));
    let launch_control_verified_stateless = |executable: &Path, arguments: &[&OsStr]| {
        mundam_runtime_transport::macos::qualification::launch_stateless_verified(
            executable,
            arguments,
            &super::spawn::fixture_cdhash(executable)?,
        )
    };
    let (launch, control_argument): (Launcher<'_>, &str) = if verified_stateless {
        (
            &launch_control_verified_stateless,
            "--verified-stateless-control",
        )
    } else if stateless {
        (&super::spawn::stateless, "--control")
    } else if direct {
        (&super::spawn::direct, "--direct-control")
    } else {
        (&super::spawn::restricted, "--control")
    };
    let workspace = tempfile::tempdir()?;
    let root = fs::canonicalize(workspace.path())?;
    let outside = root.join("outside-fixture.txt");
    fs::write(&outside, DESCRIPTOR_SENTINEL)?;
    let file = fs::File::open(&outside)?;
    // SAFETY: Duplicates only this synthetic file. F_DUPFD deliberately omits CLOEXEC for the control.
    let descriptor = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_DUPFD, 101) };
    if descriptor < 0 {
        return Err(io::Error::last_os_error().into());
    }
    // SAFETY: A successful F_DUPFD transfers ownership of a new descriptor.
    let sentinel = unsafe { OwnedFd::from_raw_fd(descriptor) };
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
    let endpoint = listener.local_addr()?;
    let current = env::current_exe()?;
    let control = test_bundle(&root, "control", &current).await?;
    if direct {
        super::spawn::check_rejected_identity(&control).await?;
    }
    check_native(
        &current,
        &outside,
        endpoint,
        sentinel.as_raw_fd(),
        &[
            "read=allowed",
            "write=allowed",
            "create=allowed",
            "network=allowed",
            "process=allowed",
            "environment=true",
            "descriptor=sentinel",
        ],
    )
    .await?;
    check_native(
        &control,
        &outside,
        endpoint,
        sentinel.as_raw_fd(),
        &[
            "read=PermissionDenied",
            "write=PermissionDenied",
            "network=PermissionDenied",
            "process=allowed",
        ],
    )
    .await?;
    let (restricted_control, process_outcomes): (_, &[_]) = if stateless || verified_stateless {
        // The process limit can reject the subprocess before the sandbox checks its path.
        (
            current.as_path(),
            &["process=NotFound", "process=WouldBlock"],
        )
    } else {
        (control.as_path(), &["process=WouldBlock"])
    };
    check_restricted(
        launch,
        restricted_control,
        control_argument,
        &outside,
        endpoint,
        sentinel.as_raw_fd(),
        process_outcomes,
    )
    .await?;
    drop(sentinel);
    eprintln!("macOS file, network, subprocess and inherited descriptor denial verified");

    let binary = Path::new(env!("CARGO_BIN_EXE_mundam-runtime-probe"));
    let packaged = if direct {
        match (
            env::var_os("MUNDAM_MACOS_PROOF_HELPER"),
            env::var("MUNDAM_MACOS_PROOF_CDHASH"),
        ) {
            (Some(executable), Ok(cdhash)) => Some((fs::canonicalize(executable)?, cdhash)),
            (None, Err(env::VarError::NotPresent)) => None,
            _ => {
                return Err(
                    "packaged helper verification requires its path and signing CDHash".into(),
                );
            }
        }
    } else {
        None
    };
    let packaged_launch = |executable: &Path, arguments: &[&OsStr]| {
        let (_, cdhash) = packaged
            .as_ref()
            .ok_or_else(|| io::Error::other("missing packaged helper identity"))?;
        if verified_stateless {
            mundam_runtime_transport::macos::qualification::launch_stateless_verified(
                executable, arguments, cdhash,
            )
        } else {
            super::spawn::direct_verified(executable, arguments, cdhash)
        }
    };
    let (worker, launch) = if let Some((worker, _)) = packaged.as_ref() {
        (worker.clone(), &packaged_launch as Launcher<'_>)
    } else if stateless {
        (fs::canonicalize(binary)?, launch)
    } else {
        (test_bundle(&root, "worker", binary).await?, launch)
    };
    if verified_stateless {
        use mundam_runtime_transport::macos::qualification::{STATELESS_READY, spawn_stateless};

        assert!(
            packaged.is_some(),
            "verified stateless proof needs the packaged helper"
        );
        let (mut child, mut stream) = spawn_stateless(&worker, &[])?;
        let ready = timeout(LIMIT, stream.read_u8()).await??;
        assert_eq!(ready, STATELESS_READY);
        drop(stream);
        let exit = timeout(LIMIT, child.wait()).await??;
        assert!(
            !exit.status.success(),
            "helper accepted a closed authorization channel"
        );
        eprintln!("The verified stateless helper exited when its authorization channel closed.");
    }
    let module = fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join(
        "../v1/examples/wit-preview-check/target/histogram-reference/wasm32-unknown-unknown/release/image-histogram-reference.component.wasm",
    ))?;
    let (bytes, expected) = webp_histogram::reference_preview()?;
    let count = u32::try_from(bytes.len())?;
    let worker_limit = if cfg!(debug_assertions) {
        DEBUG_COMPILATION_LIMIT
    } else {
        LIMIT
    };
    let second_read_waited = AtomicBool::new(false);
    let broker_start = Notify::new();
    let pending_broker = |request: PreviewRead| {
        let first = if request.offset == 0 {
            Some(bytes[..request.length as usize].to_vec())
        } else {
            assert_eq!(request.offset, 64 * 1024);
            second_read_waited.store(true, Ordering::Relaxed);
            broker_start.notify_one();
            None
        };
        async move {
            match first {
                Some(bytes) => Ok(bytes),
                None => future::pending().await,
            }
        }
    };
    let pending_deadline = async {
        if timeout(worker_limit, broker_start.notified()).await.is_ok() {
            sleep(LIMIT).await;
        }
    };
    assert_eq!(
        run_histogram(
            launch,
            &worker,
            &module,
            count,
            pending_broker,
            pending_deadline
        )
        .await?,
        None
    );
    assert!(second_read_waited.load(Ordering::Relaxed));
    let mut requested = 0;
    let broker = |request: PreviewRead| {
        let start = request.offset as usize;
        assert_eq!(start, requested);
        requested = start + request.length as usize;
        future::ready(Ok(bytes[start..requested].to_vec()))
    };
    let started = Instant::now();
    let Some((Outcome::HistogramCompleted(histogram), peak_resident_bytes)) =
        run_histogram(launch, &worker, &module, count, broker, sleep(worker_limit)).await?
    else {
        return Err("sandboxed worker did not produce a histogram".into());
    };
    assert_eq!(*histogram, expected);
    assert_eq!(requested, bytes.len());
    assert!(peak_resident_bytes > 0);
    eprintln!(
        "macOS WIT 330x330 histogram verified after timing out the second broker read, {requested} preview bytes, execution {:?}, peak RSS {peak_resident_bytes} bytes",
        started.elapsed()
    );
    workspace.close()?;
    Ok(())
}
