//! Native helpers for boundary controls.

use std::io;

pub(super) use mundam_runtime_probe::windows::qualification::{Profile, grant_fixture_read};

pub(super) fn checked(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
