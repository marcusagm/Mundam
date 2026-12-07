//! Stores the server identity in one file-based macOS Keychain under the desktop profile.

// File-based Keychains support unsigned development builds. Qualification of a signed
// distribution identity and the data-protection Keychain requires a separate migration.
#![allow(deprecated)]

use super::{decode, generate, invalid_identity, ImportIdentity};
use crate::core::{AppError, AppResult};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFData, CFDictionary, CFRetained, CFString, CFType,
};
use objc2_security::{
    errSecDuplicateItem as ERR_SEC_DUPLICATE_ITEM, errSecItemNotFound as ERR_SEC_ITEM_NOT_FOUND,
    errSecSuccess as ERR_SEC_SUCCESS, kSecAttrAccount, kSecAttrService, kSecClass,
    kSecClassGenericPassword, kSecMatchSearchList, kSecReturnData, kSecUnlockStateStatus,
    kSecUseAuthenticationUI, kSecUseAuthenticationUIFail, kSecUseKeychain, kSecValueData,
    SecItemAdd, SecItemCopyMatching, SecKeychain, SecKeychainStatus,
};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, OpenOptions},
    io::{ErrorKind, Read, Write},
    os::unix::{ffi::OsStrExt, fs::OpenOptionsExt},
    path::Path,
    ptr::{self, NonNull},
};
use tokio_rustls::rustls::{
    crypto, pki_types::PrivatePkcs8KeyDer, server::ParsedCertificate, sign::CertifiedKey,
};

const SERVICE: &str = "com.marcusmaia.mundam.import-server.v1";
const PROFILE_FINGERPRINT: &str = "import-tls-identity.sha256";
const MAX_IDENTITY_BYTES: usize = 16 * 1024;

/// Opens protected storage in the user's default Keychain.
///
/// # Errors
/// Rejects unavailable storage, invalid profile state and conflicting TLS identities.
#[cfg(feature = "macos-import-pilot")]
pub(crate) fn load_or_create(directory: &Path) -> AppResult<ImportIdentity> {
    let mut keychain = ptr::null_mut();
    // SAFETY: The output slot is writable. Copy transfers a retained reference on success.
    let status = unsafe { SecKeychain::copy_default(NonNull::from(&mut keychain)) };
    if status != ERR_SEC_SUCCESS {
        return Err(keychain_error(status));
    }
    let keychain = NonNull::new(keychain).ok_or_else(invalid_identity)?;
    // SAFETY: The successful copy call gave this scope one retained reference.
    let keychain = unsafe { CFRetained::from_raw(keychain) };
    load_in_keychain(&keychain, directory)
}

fn load_in_keychain(keychain: &SecKeychain, directory: &Path) -> AppResult<ImportIdentity> {
    let profile = fs::canonicalize(directory)?;
    let account = CFString::from_str(&blake3::hash(profile.as_os_str().as_bytes()).to_hex());
    let service = CFString::from_str(SERVICE);
    let receipt = profile.join(PROFILE_FINGERPRINT);
    let expected_fingerprint = read_fingerprint(&receipt)?;
    let identity = match read_item(keychain, &service, &account)? {
        Some(identity) => identity,
        None if expected_fingerprint.is_some() => return Err(invalid_identity()),
        None => {
            let (identity, record) = generate()?;
            if insert_item(keychain, &service, &account, &record)? {
                identity
            } else {
                // Add is exclusive, so concurrent first starts converge on the winner's key.
                read_item(keychain, &service, &account)?.ok_or_else(invalid_identity)?
            }
        }
    };
    let fingerprint = verified_fingerprint(&identity)?;
    match expected_fingerprint {
        Some(expected) if expected != fingerprint => return Err(invalid_identity()),
        Some(_) => {}
        None => write_fingerprint(&receipt, &fingerprint)?,
    }
    Ok(identity)
}

fn require_unlocked(keychain: &SecKeychain) -> AppResult<()> {
    let mut state: SecKeychainStatus = 0;
    // SAFETY: The Keychain and writable status slot remain live for the call.
    let status = unsafe { SecKeychain::status(Some(keychain), NonNull::from(&mut state)) };
    if status != ERR_SEC_SUCCESS {
        return Err(keychain_error(status));
    }
    if state & kSecUnlockStateStatus == 0 {
        return Err(AppError::Forbidden(
            "The Keychain for the local import identity is locked".into(),
        ));
    }
    Ok(())
}

fn read_item(
    keychain: &SecKeychain,
    service: &CFString,
    account: &CFString,
) -> AppResult<Option<ImportIdentity>> {
    require_unlocked(keychain)?;
    let search = CFArray::from_objects(&[keychain]);
    let mut result = ptr::null();
    // SAFETY: The dictionary retains its values. The output slot is valid, and a
    // successful CopyMatching call returns a retained Core Foundation object.
    let status = unsafe {
        let query = CFDictionary::<CFString, CFType>::from_slices(
            &[
                kSecClass,
                kSecAttrService,
                kSecAttrAccount,
                kSecMatchSearchList,
                kSecReturnData,
                kSecUseAuthenticationUI,
            ],
            &[
                kSecClassGenericPassword,
                service,
                account,
                &search,
                CFBoolean::new(true),
                kSecUseAuthenticationUIFail,
            ],
        );
        SecItemCopyMatching(query.as_opaque(), &mut result)
    };
    match status {
        ERR_SEC_ITEM_NOT_FOUND => return Ok(None),
        ERR_SEC_SUCCESS => {}
        status => return Err(keychain_error(status)),
    }
    let result = NonNull::new(result.cast_mut()).ok_or_else(invalid_identity)?;
    // SAFETY: On success, CopyMatching transferred one retained Core Foundation reference.
    let data = unsafe { CFRetained::from_raw(result) }
        .downcast::<CFData>()
        .map_err(|_| invalid_identity())?;
    if data.len() > MAX_IDENTITY_BYTES {
        return Err(invalid_identity());
    }
    // SAFETY: This retained CFData is read locally and never mutated or shared.
    decode(unsafe { data.as_bytes_unchecked() }).map(Some)
}

fn insert_item(
    keychain: &SecKeychain,
    service: &CFString,
    account: &CFString,
    record: &[u8],
) -> AppResult<bool> {
    require_unlocked(keychain)?;
    let data = CFData::from_bytes(record);
    // SAFETY: All values are retained for the synchronous call. A null output requests no result.
    let status = unsafe {
        let attributes = CFDictionary::<CFString, CFType>::from_slices(
            &[
                kSecClass,
                kSecAttrService,
                kSecAttrAccount,
                kSecUseKeychain,
                kSecValueData,
                kSecUseAuthenticationUI,
            ],
            &[
                kSecClassGenericPassword,
                service,
                account,
                keychain,
                &data,
                kSecUseAuthenticationUIFail,
            ],
        );
        SecItemAdd(attributes.as_opaque(), ptr::null_mut())
    };
    match status {
        ERR_SEC_SUCCESS => Ok(true),
        ERR_SEC_DUPLICATE_ITEM => Ok(false),
        status => Err(keychain_error(status)),
    }
}

fn verified_fingerprint(identity: &ImportIdentity) -> AppResult<[u8; 32]> {
    let private_key = PrivatePkcs8KeyDer::from(identity.private_key.secret_pkcs8_der()).into();
    let signing_key =
        crypto::ring::sign::any_supported_type(&private_key).map_err(|_| invalid_identity())?;
    CertifiedKey::new(vec![identity.certificate.clone()], signing_key)
        .keys_match()
        .map_err(|_| invalid_identity())?;
    let certificate =
        ParsedCertificate::try_from(&identity.certificate).map_err(|_| invalid_identity())?;
    Ok(Sha256::digest(certificate.subject_public_key_info().as_ref()).into())
}

fn read_fingerprint(path: &Path) -> AppResult<Option<[u8; 32]>> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if !file.metadata()?.is_file() {
        return Err(invalid_identity());
    }
    let mut bytes = Vec::new();
    file.take(33).read_to_end(&mut bytes)?;
    Ok(Some(bytes.try_into().map_err(|_| invalid_identity())?))
}

fn write_fingerprint(path: &Path, fingerprint: &[u8; 32]) -> AppResult<()> {
    let directory = path.parent().ok_or_else(invalid_identity)?;
    let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
    temporary.write_all(fingerprint)?;
    temporary.as_file().sync_all()?;
    match temporary.persist_noclobber(path) {
        Ok(_) => Ok(()),
        Err(error) if error.error.kind() == ErrorKind::AlreadyExists => {
            if read_fingerprint(path)?.as_ref() == Some(fingerprint) {
                Ok(())
            } else {
                Err(invalid_identity())
            }
        }
        Err(error) => Err(error.error.into()),
    }
}

fn keychain_error(status: i32) -> AppError {
    tracing::warn!(
        status,
        "Could not access the local import identity in Keychain"
    );
    invalid_identity()
}

#[cfg(test)]
#[path = "macos_tests.rs"]
mod tests;
