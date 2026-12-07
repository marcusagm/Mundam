//! Exercises identity recovery without accessing existing login Keychain items.

use super::*;
use std::ffi::CString;
use std::process::Command;
use zeroize::Zeroizing;

const CHILD_KEYCHAIN: &str = "MUNDAM_IMPORT_TEST_CHILD_KEYCHAIN";
const CHILD_PROFILE: &str = "MUNDAM_IMPORT_TEST_CHILD_PROFILE";

struct TestKeychain(CFRetained<SecKeychain>);

impl TestKeychain {
    fn create(path: &Path) -> AppResult<Self> {
        let path = CString::new(path.as_os_str().as_bytes()).map_err(|_| invalid_identity())?;
        let password = Zeroizing::new(uuid::Uuid::new_v4().to_string());
        let mut keychain = ptr::null_mut();
        let path_pointer = NonNull::new(path.as_ptr().cast_mut()).ok_or_else(invalid_identity)?;
        // SAFETY: The path is NUL-terminated, the password stays in memory, and the
        // writable output slot receives a retained reference on success.
        let status = unsafe {
            SecKeychain::create(
                path_pointer,
                password.len() as u32,
                password.as_ptr().cast(),
                false,
                None,
                NonNull::from(&mut keychain),
            )
        };
        if status != ERR_SEC_SUCCESS {
            return Err(keychain_error(status));
        }
        let keychain = NonNull::new(keychain).ok_or_else(invalid_identity)?;
        // SAFETY: Create returned a retained reference to this disposable Keychain.
        Ok(Self(unsafe { CFRetained::from_raw(keychain) }))
    }
}

impl Drop for TestKeychain {
    fn drop(&mut self) {
        // SAFETY: The test owns this newly created temporary Keychain.
        let status = unsafe { SecKeychain::delete(Some(&self.0)) };
        if status != ERR_SEC_SUCCESS {
            tracing::warn!(
                status,
                "Could not remove the temporary identity test Keychain"
            );
        }
    }
}

#[test]
fn fingerprint_receipt_preserves_the_first_identity() -> AppResult<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join(PROFILE_FINGERPRINT);
    let (original, record) = generate()?;
    let fingerprint = verified_fingerprint(&original)?;
    assert_eq!(verified_fingerprint(&decode(&record)?)?, fingerprint);

    write_fingerprint(&path, &fingerprint)?;
    write_fingerprint(&path, &fingerprint)?;
    let (other, _) = generate()?;
    assert!(write_fingerprint(&path, &verified_fingerprint(&other)?).is_err());
    let mismatched = ImportIdentity {
        certificate: original.certificate,
        private_key: other.private_key,
    };
    assert!(verified_fingerprint(&mismatched).is_err());
    assert_eq!(read_fingerprint(&path)?, Some(fingerprint));
    fs::write(&path, b"incomplete")?;
    assert!(read_fingerprint(&path).is_err());
    Ok(())
}

#[test]
#[ignore = "requires a macOS Security session for disposable Keychains"]
fn macos_keychain_retains_identity_and_refuses_unavailable_or_corrupt_records() -> AppResult<()> {
    if let (Some(keychain), Some(profile)) = (
        std::env::var_os(CHILD_KEYCHAIN),
        std::env::var_os(CHILD_PROFILE),
    ) {
        let path = CString::new(Path::new(&keychain).as_os_str().as_bytes())
            .map_err(|_| invalid_identity())?;
        let path_pointer = NonNull::new(path.as_ptr().cast_mut()).ok_or_else(invalid_identity)?;
        let mut keychain = ptr::null_mut();
        // SAFETY: The path is NUL-terminated and the writable slot receives a retained reference.
        let status = unsafe { SecKeychain::open(path_pointer, NonNull::from(&mut keychain)) };
        if status != ERR_SEC_SUCCESS {
            return Err(keychain_error(status));
        }
        let keychain = NonNull::new(keychain).ok_or_else(invalid_identity)?;
        // SAFETY: The successful open returned a retained reference to the parent's fixture.
        let keychain = unsafe { CFRetained::from_raw(keychain) };
        let profile = Path::new(&profile);
        let expected = read_fingerprint(&profile.join(PROFILE_FINGERPRINT))?;
        let loaded = load_in_keychain(&keychain, profile)?;
        assert_eq!(expected, Some(verified_fingerprint(&loaded)?));
        return Ok(());
    }

    let directory = tempfile::tempdir()?;
    let keychain_path = directory.path().join("identity.keychain");
    let keychain = TestKeychain::create(&keychain_path)?;
    let alternate = TestKeychain::create(&directory.path().join("alternate.keychain"))?;
    let profile = directory.path().join("profile");
    fs::create_dir(&profile)?;
    let first = load_in_keychain(&keychain.0, &profile)?;
    let second = load_in_keychain(&keychain.0, &profile)?;
    assert_eq!(first.certificate.as_ref(), second.certificate.as_ref());
    assert!(first.private_key.secret_pkcs8_der() == second.private_key.secret_pkcs8_der());

    let receipt = profile.join(PROFILE_FINGERPRINT);
    assert_eq!(fs::read_dir(&profile)?.count(), 1);
    assert_eq!(
        read_fingerprint(&receipt)?,
        Some(verified_fingerprint(&first)?)
    );
    let (_, test_module) = module_path!()
        .split_once("::")
        .ok_or_else(invalid_identity)?;
    let test_name = format!(
        "{test_module}::macos_keychain_retains_identity_and_refuses_unavailable_or_corrupt_records"
    );
    let child = Command::new(std::env::current_exe()?)
        .args(["--exact", &test_name, "--ignored"])
        .env(CHILD_KEYCHAIN, &keychain_path)
        .env(CHILD_PROFILE, &profile)
        .output()?;
    assert!(
        child.status.success() && String::from_utf8_lossy(&child.stdout).contains("1 passed"),
        "Keychain reload in a fresh process failed: {}",
        String::from_utf8_lossy(&child.stdout)
    );
    fs::remove_file(&receipt)?;
    assert_eq!(
        load_in_keychain(&keychain.0, &profile)?
            .certificate
            .as_ref(),
        first.certificate.as_ref()
    );
    assert!(load_in_keychain(&alternate.0, &profile).is_err());

    let corrupt_profile = directory.path().join("corrupt");
    fs::create_dir(&corrupt_profile)?;
    let canonical = fs::canonicalize(&corrupt_profile)?;
    let account = CFString::from_str(&blake3::hash(canonical.as_os_str().as_bytes()).to_hex());
    let service = CFString::from_str(SERVICE);
    assert!(insert_item(
        &keychain.0,
        &service,
        &account,
        b"invalid identity"
    )?);
    assert!(load_in_keychain(&keychain.0, &corrupt_profile).is_err());
    assert!(!insert_item(
        &keychain.0,
        &service,
        &account,
        b"different record"
    )?);
    assert!(!corrupt_profile.join(PROFILE_FINGERPRINT).exists());

    // SAFETY: This locks only the private Keychain created above, without prompting.
    let status = unsafe { SecKeychain::lock(Some(&keychain.0)) };
    if status != ERR_SEC_SUCCESS {
        return Err(keychain_error(status));
    }
    assert!(load_in_keychain(&keychain.0, &profile).is_err());
    assert_eq!(
        read_fingerprint(&receipt)?,
        Some(verified_fingerprint(&first)?)
    );
    Ok(())
}
