//! Read-only memory mapping of a file that stays readable after the sandbox closes.

#![allow(unsafe_code)]

use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::ptr;
use std::slice;

/// Read-only private mapping of one file.
///
/// The descriptor closes after mapping. A process that maps a file before it enters its sandbox
/// reads the bytes later without any file access. Pages load on first use.
#[derive(Debug)]
pub struct ReadOnlyFileMap {
    ptr: *mut libc::c_void,
    len: usize,
}

impl ReadOnlyFileMap {
    /// Map the regular file at `path` when its size is in `1..=max_bytes`.
    pub fn open(path: &Path, max_bytes: u64) -> io::Result<Self> {
        let file = File::open(path)?;
        let meta = file.metadata()?;
        let len = usize::try_from(meta.len()).unwrap_or(usize::MAX);
        if !meta.is_file() || len == 0 || meta.len() > max_bytes || len > isize::MAX as usize {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "cannot map {}: expected a file of 1..={max_bytes} bytes, found {len}",
                    path.display()
                ),
            ));
        }
        // SAFETY: `file` is an open regular file of size `len > 0`. The kernel picks the address.
        let ptr = unsafe {
            libc::mmap(
                ptr::null_mut(),
                len,
                libc::PROT_READ,
                libc::MAP_PRIVATE,
                file.as_raw_fd(),
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { ptr, len })
    }

    /// Return a copy of the file contents.
    ///
    /// A copy keeps its bytes when another program writes to the file later.
    #[must_use]
    pub fn to_vec(&self) -> Vec<u8> {
        // SAFETY: `ptr` comes from a successful `PROT_READ` mapping of `len` bytes that lives as
        // long as `self`. The slice ends inside this function.
        unsafe { slice::from_raw_parts(self.ptr.cast::<u8>(), self.len) }.to_vec()
    }
}

impl Drop for ReadOnlyFileMap {
    fn drop(&mut self) {
        // SAFETY: `ptr` and `len` come from the successful `mmap` in `open`. This runs once.
        unsafe {
            let _ = libc::munmap(self.ptr, self.len);
        }
    }
}

// SAFETY: The mapping is private and read-only, and `ReadOnlyFileMap` has no interior mutability.
unsafe impl Send for ReadOnlyFileMap {}
// SAFETY: See the `Send` impl above.
unsafe impl Sync for ReadOnlyFileMap {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_map_outlives_its_file_and_respects_the_size_limit() {
        let path = std::env::temp_dir().join(format!("axp-file-map-{}", std::process::id()));
        std::fs::write(&path, b"font bytes").expect("write");
        assert!(ReadOnlyFileMap::open(&path, 4).is_err());
        let map = ReadOnlyFileMap::open(&path, 64).expect("map");
        std::fs::remove_file(&path).expect("remove");
        assert_eq!(map.to_vec(), b"font bytes");
        assert!(ReadOnlyFileMap::open(&path, 64).is_err());
        assert!(ReadOnlyFileMap::open(&std::env::temp_dir(), u64::MAX).is_err());
    }
}
