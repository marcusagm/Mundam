//! Verifies the running code identity before the host releases a suspended helper.

use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFString};
use objc2_security::{SecCSFlags, SecCode, SecRequirement, errSecSuccess, kSecGuestAttributePid};
use std::{
    io,
    ptr::{self, NonNull},
};

pub(super) fn valid_cdhash(cdhash: &str) -> bool {
    cdhash.len() == 40 && cdhash.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Validates a suspended child against the caller's approved Code Directory hash.
///
/// The caller owns the child and keeps it suspended until this check succeeds.
/// The expected hash comes from the trusted signing step, outside package input.
///
/// # Errors
/// Rejects invalid arguments, unavailable process identity or failure to satisfy
/// the code signature requirement.
pub(super) fn verify_suspended_process(pid: libc::pid_t, expected_cdhash: &str) -> io::Result<()> {
    if pid <= 0 || !valid_cdhash(expected_cdhash) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid helper identity",
        ));
    }
    let description = CFString::from_str(&format!("cdhash H\"{expected_cdhash}\""));
    let mut requirement = ptr::null_mut();
    // SAFETY: The requirement output slot is writable. The description lives until the call returns.
    let status = unsafe {
        SecRequirement::create_with_string(
            &description,
            SecCSFlags::DefaultFlags,
            NonNull::from(&mut requirement),
        )
    };
    let requirement = retained_result(
        status,
        requirement,
        "could not create the helper signature requirement",
    )?;

    let pid = CFNumber::new_i32(pid);
    // SAFETY: Security.framework exports this constant as a process-lifetime CFString.
    let attributes = CFDictionary::from_slices(&[unsafe { kSecGuestAttributePid }], &[&*pid]);
    let mut process = ptr::null_mut();
    // SAFETY: The dictionary maps Security.framework's PID key to a CFNumber. The output slot is writable.
    let status = unsafe {
        SecCode::copy_guest_with_attributes(
            None,
            Some(attributes.as_opaque()),
            SecCSFlags::DefaultFlags,
            NonNull::from(&mut process),
        )
    };
    let process = retained_result(status, process, "could not identify the suspended helper")?;
    // SAFETY: The code and requirement are valid retained objects obtained above.
    let status = unsafe { process.check_validity(SecCSFlags::DefaultFlags, Some(&requirement)) };
    if status != errSecSuccess {
        return Err(security_error(
            "suspended helper failed signature validation",
            status,
        ));
    }
    Ok(())
}

fn retained_result<T: objc2_core_foundation::Type>(
    status: i32,
    object: *mut T,
    operation: &str,
) -> io::Result<CFRetained<T>> {
    if status != errSecSuccess {
        return Err(security_error(operation, status));
    }
    let object = NonNull::new(object).ok_or_else(|| io::Error::other(operation.to_owned()))?;
    // SAFETY: The successful create/copy call returned an owned reference.
    Ok(unsafe { CFRetained::from_raw(object) })
}

fn security_error(operation: &str, status: i32) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!("{operation} ({status})"),
    )
}
