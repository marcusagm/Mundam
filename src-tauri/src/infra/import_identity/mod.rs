//! Owns the TLS identity shared by platform-specific protected storage adapters.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

use crate::core::{AppError, AppResult};
use std::mem::size_of;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use zeroize::Zeroizing;

#[cfg(all(target_os = "macos", feature = "macos-import-pilot"))]
pub(crate) use macos::load_or_create;
#[cfg(windows)]
pub(crate) use windows::load_or_create;

/// Holds the loopback certificate and the key consumed by the TLS listener.
pub(crate) struct ImportIdentity {
    pub certificate: CertificateDer<'static>,
    pub private_key: PrivatePkcs8KeyDer<'static>,
}

const RECORD_HEADER: &[u8; 4] = b"MUI1";

fn generate() -> AppResult<(ImportIdentity, Zeroizing<Vec<u8>>)> {
    let generated = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()])
        .map_err(|_| AppError::Internal("Could not generate the import TLS identity".into()))?;
    let certificate = generated.cert.der();
    let private_key = Zeroizing::new(generated.key_pair.serialize_der());
    let mut serialized = Zeroizing::new(Vec::with_capacity(
        RECORD_HEADER.len() + size_of::<u32>() + certificate.as_ref().len() + private_key.len(),
    ));
    serialized.extend_from_slice(RECORD_HEADER);
    let length = u32::try_from(certificate.as_ref().len()).map_err(|_| invalid_identity())?;
    serialized.extend_from_slice(&length.to_be_bytes());
    serialized.extend_from_slice(certificate.as_ref());
    serialized.extend_from_slice(&private_key);
    Ok((
        ImportIdentity {
            certificate: certificate.clone(),
            private_key: PrivatePkcs8KeyDer::from(private_key.to_vec()),
        },
        serialized,
    ))
}

fn decode(data: &[u8]) -> AppResult<ImportIdentity> {
    let payload = data
        .strip_prefix(RECORD_HEADER)
        .ok_or_else(invalid_identity)?;
    let (length, payload) = payload.split_at_checked(4).ok_or_else(invalid_identity)?;
    let length = u32::from_be_bytes(length.try_into().map_err(|_| invalid_identity())?) as usize;
    let (certificate, private_key) = payload
        .split_at_checked(length)
        .ok_or_else(invalid_identity)?;
    if certificate.is_empty() || private_key.is_empty() {
        return Err(invalid_identity());
    }
    Ok(ImportIdentity {
        certificate: CertificateDer::from(certificate.to_vec()),
        private_key: PrivatePkcs8KeyDer::from(private_key.to_vec()),
    })
}

fn invalid_identity() -> AppError {
    AppError::ValidationFailed("The local import identity could not be opened".into())
}
