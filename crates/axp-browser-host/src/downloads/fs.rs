//! Symlink-safe filesystem helpers for browser-managed downloads.

use std::fs::{self, File, OpenOptions};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use axp_browser_proto::check_path_not_symlink;

use crate::error::HostError;

/// Maximum collision suffix tried when deduplicating download filenames.
const MAX_COLLISION_ATTEMPTS: u32 = 999;

/// Longest file name in bytes that leaves room for a number and the marks of an unfinished file.
const MAX_NAME_BYTES: usize = 255 - "Unfinished  (999).part".len();

/// Longest ending of a file name in bytes that stays complete when the name is too long.
const MAX_ENDING_BYTES: usize = 32;

/// Return the absolute path `configured`, or the download directory of the person.
#[must_use]
pub fn resolve_default_download_dir(configured: Option<&str>) -> PathBuf {
    configured
        .map(|dir| PathBuf::from(dir.trim()))
        .filter(|dir| dir.is_absolute())
        .unwrap_or_else(axp_browser_proto::default_download_dir)
}

/// Verify that `path` is not a symlink, returning `Ok(exists)`.
pub(crate) fn verify_path_not_symlink(path: &Path) -> Result<bool, HostError> {
    check_path_not_symlink(path).map_err(|err| HostError::InvalidInput(err.to_string()))
}

/// Ensure `dir` exists as a regular directory and is not a symlink.
pub(crate) fn ensure_download_dir_safe(dir: &Path) -> Result<(), HostError> {
    let exists = verify_path_not_symlink(dir)?;
    if !exists {
        fs::create_dir_all(dir)
            .map_err(|err| HostError::Storage(format!("failed to create download dir: {err}")))?;
        let _ = verify_path_not_symlink(dir)?;
    }
    let meta = fs::symlink_metadata(dir)
        .map_err(|err| HostError::Storage(format!("failed to stat download dir: {err}")))?;
    if !meta.is_dir() {
        return Err(HostError::InvalidInput(format!(
            "download path is not a directory: {}",
            dir.display()
        )));
    }
    Ok(())
}

/// Atomically reserve a unique `(dest_path, part_path)` pair inside `dir`.
///
/// Deduplicates collisions using `name.ext` -> `name (1).ext` .. `name (999).ext`
/// via `OpenOptions::create_new(true)` (`O_CREAT | O_EXCL`, mode `0o644` on Unix)
/// to avoid TOCTOU races. Rejects symlink directories, destinations, and `.part` paths.
pub fn allocate_unique_part_path(
    dir: &Path,
    sanitized_name: &str,
) -> Result<(PathBuf, PathBuf), HostError> {
    ensure_download_dir_safe(dir)?;
    allocate_unique_part_path_in(dir, sanitized_name)
}

fn allocate_unique_part_path_in(
    dir: &Path,
    sanitized_name: &str,
) -> Result<(PathBuf, PathBuf), HostError> {
    let (stem, ext) = shortened(sanitized_name);

    for attempt in 0..=MAX_COLLISION_ATTEMPTS {
        let candidate = if attempt == 0 {
            format!("{stem}{ext}")
        } else {
            format!("{stem} ({attempt}){ext}")
        };
        let dest_path = dir.join(&candidate);
        // A save dialog completes a name to a file that starts with it. This one does not.
        let part_path = dir.join(format!("Unfinished {candidate}.part"));

        let dest_exists = verify_path_not_symlink(&dest_path)?;
        let _ = verify_path_not_symlink(&part_path)?;
        if dest_exists {
            continue;
        }

        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o644);
        }

        match opts.open(&part_path) {
            Ok(_reserved) => return Ok((dest_path, part_path)),
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(HostError::Storage(format!(
                    "failed to reserve download file {}: {err}",
                    part_path.display()
                )));
            }
        }
    }

    Err(HostError::Storage(format!(
        "exhausted unique download filename attempts for `{sanitized_name}`"
    )))
}

/// Move the finished file `part` to `dest`, also to another file system.
pub(super) fn move_file(part: &Path, dest: &Path) -> std::io::Result<()> {
    match fs::rename(part, dest) {
        Err(err) if err.kind() == ErrorKind::CrossesDevices => {}
        result => return result,
    }
    // The copy gets its name when it is complete, so `dest` is never half a file.
    let copy = reserve_part_path(dest).map_err(std::io::Error::other)?;
    let moved = fs::copy(part, &copy).and_then(|_| fs::rename(&copy, dest));
    if moved.is_err() {
        remove_part_file_if_present(&copy);
        return moved;
    }
    fs::remove_file(part)
}

/// Return the directory and the name of `dest`, the place that the person chose.
///
/// Rejects a directory, a symlink, and a parent that is not a real directory.
pub(super) fn check_chosen_path(dest: &Path) -> Result<(&Path, &str), HostError> {
    let refuse = |reason: &str| {
        HostError::InvalidInput(format!("cannot save to {}: {reason}", dest.display()))
    };
    let name = dest
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| refuse("the path has no file name"))?;
    let dir = dest
        .parent()
        .filter(|dir| dir.is_absolute() && dir.is_dir())
        .ok_or_else(|| refuse("the directory does not exist"))?;
    if verify_path_not_symlink(dest)? && !dest.is_file() {
        return Err(refuse("the path is not a file"));
    }
    Ok((dir, name))
}

/// Reserve a `.part` file next to `dest`, the place that the person chose.
pub(crate) fn reserve_part_path(dest: &Path) -> Result<PathBuf, HostError> {
    let (dir, name) = check_chosen_path(dest)?;
    let (_, part) = allocate_unique_part_path_in(dir, &format!("{name}.saving"))?;
    Ok(part)
}

/// Return the stem and the ending of `name`, with a stem that is short enough for the file system.
fn shortened(name: &str) -> (&str, &str) {
    let (stem, ext) = match split_stem_and_ext(name) {
        (_, ext) if ext.len() > MAX_ENDING_BYTES => (name, ""),
        parts => parts,
    };
    let end = stem.floor_char_boundary(MAX_NAME_BYTES - ext.len());
    (&stem[..end], ext)
}

pub(super) fn split_stem_and_ext(name: &str) -> (&str, &str) {
    match name.rsplit_once('.') {
        Some((stem, _ext)) if !stem.is_empty() => {
            let dot_pos = stem.len();
            (&name[..dot_pos], &name[dot_pos..])
        }
        _ => (name, ""),
    }
}

/// Open an existing or new `.part` file for writing (append or truncate) after symlink checks.
pub(crate) fn open_part_file(part_path: &Path, truncate: bool) -> Result<File, HostError> {
    let _ = verify_path_not_symlink(part_path)?;
    let mut opts = OpenOptions::new();
    opts.write(true).create(true);
    if truncate {
        opts.truncate(true);
    } else {
        opts.append(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o644);
    }
    opts.open(part_path).map_err(|err| {
        HostError::Storage(format!(
            "failed to open part file {}: {err}",
            part_path.display()
        ))
    })
}

/// Remove a `.part` file if it exists and is not a symlink.
pub(crate) fn remove_part_file_if_present(part_path: &Path) {
    if matches!(verify_path_not_symlink(part_path), Ok(true)) {
        let _ = fs::remove_file(part_path);
    }
}

/// Return the current byte length of `part_path`, or `0` if absent.
pub(crate) fn part_file_len(part_path: &Path) -> Result<u64, HostError> {
    let exists = verify_path_not_symlink(part_path)?;
    if !exists {
        return Ok(0);
    }
    let meta = fs::symlink_metadata(part_path)
        .map_err(|err| HostError::Storage(format!("failed to stat part file: {err}")))?;
    Ok(meta.len())
}

/// Apply best-effort OS quarantine metadata to a completed download.
///
/// On Windows, writes the `Zone.Identifier` NTFS alternate data stream with
/// `ZoneId=3` (Internet zone). On Unix, this is a safe no-op because the crate
/// enforces `unsafe_code = "deny"` and does not pull an `xattr` dependency;
/// downloaded files are strictly created with mode `0o644` (non-executable).
#[cfg(windows)]
pub fn apply_best_effort_quarantine(path: &Path, source_url: &str) {
    use std::io::Write;

    let mut ads_path = path.as_os_str().to_owned();
    ads_path.push(":Zone.Identifier");
    let clean_url: String = source_url
        .chars()
        .filter(|ch| *ch != '\r' && *ch != '\n' && *ch != '\0')
        .collect();
    let payload = format!("[ZoneTransfer]\r\nZoneId=3\r\nHostUrl={clean_url}\r\n");
    if let Ok(mut file) = File::create(PathBuf::from(ads_path)) {
        let _ = file.write_all(payload.as_bytes());
    }
}

/// Apply best-effort OS quarantine metadata to a completed download.
///
/// On Unix, this is a safe no-op because the crate enforces `unsafe_code = "deny"`
/// and does not pull an `xattr` dependency; downloaded files are strictly created
/// with mode `0o644` (non-executable).
#[cfg(not(windows))]
pub fn apply_best_effort_quarantine(_path: &Path, _source_url: &str) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_test_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "axp-browser-dl-fs-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create test dir");
        dir
    }

    #[test]
    fn resolve_download_dir_prefers_configured() {
        let dir = resolve_default_download_dir(Some("/custom/downloads"));
        assert_eq!(dir, PathBuf::from("/custom/downloads"));
    }

    #[test]
    fn resolve_download_dir_ignores_blank_configured() {
        let dir = resolve_default_download_dir(Some("   "));
        assert!(!dir.as_os_str().is_empty());
    }

    #[test]
    fn a_long_name_keeps_its_ending_and_fits_the_file_system() {
        let dir = temp_test_dir("long");
        for name in [
            format!("{}.pdf", "é".repeat(125)),
            format!("a.{}", "b".repeat(253)),
        ] {
            for number in 0..2 {
                let (dest, part) = allocate_unique_part_path(&dir, &name).expect("name");
                fs::write(&dest, b"done").expect("write");
                let dest = dest.display().to_string();
                assert_eq!(dest.contains(" (1)"), number == 1, "{dest}");
                assert_eq!(dest.ends_with(".pdf"), name.ends_with(".pdf"), "{dest}");
                assert!(part.exists());
            }
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn collision_deduplication_is_atomic_and_sequential() {
        let dir = temp_test_dir("dedup");
        let (d0, p0) = allocate_unique_part_path(&dir, "report.pdf").expect("alloc 0");
        assert_eq!(d0, dir.join("report.pdf"));
        assert_eq!(p0, dir.join("Unfinished report.pdf.part"));

        let (d1, p1) = allocate_unique_part_path(&dir, "report.pdf").expect("alloc 1");
        assert_eq!(d1, dir.join("report (1).pdf"));
        assert_eq!(p1, dir.join("Unfinished report (1).pdf.part"));

        // Completing d0 should still skip d0 and allocate (2).
        fs::write(&d0, b"done").expect("write d0");
        let (d2, p2) = allocate_unique_part_path(&dir, "report.pdf").expect("alloc 2");
        assert_eq!(d2, dir.join("report (2).pdf"));
        assert_eq!(p2, dir.join("Unfinished report (2).pdf.part"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&p0).expect("meta").permissions().mode() & 0o777;
            assert_eq!(mode, 0o644);
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_dir_dest_and_part() {
        use std::os::unix::fs::symlink;

        let dir = temp_test_dir("symlink");
        let target = dir.join("real");
        fs::write(&target, b"secret").expect("write target");

        let link_dir = dir.join("link-dir");
        symlink(&target, &link_dir).expect("symlink dir");
        assert!(allocate_unique_part_path(&link_dir, "file.bin").is_err());

        let link_dest = dir.join("file.bin");
        symlink(&target, &link_dest).expect("symlink dest");
        assert!(allocate_unique_part_path(&dir, "file.bin").is_err());

        let link_part = dir.join("Unfinished other.bin.part");
        symlink(&target, &link_part).expect("symlink part");
        assert!(allocate_unique_part_path(&dir, "other.bin").is_err());

        let _ = fs::remove_dir_all(&dir);
    }
}
