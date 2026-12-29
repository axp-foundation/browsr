//! Directory where files go when the person chose none.

use std::path::{Path, PathBuf};

/// Return the download directory of the person who runs the browser.
///
/// Uses the first of these:
/// 1. `$XDG_DOWNLOAD_DIR`
/// 2. The entry `XDG_DOWNLOAD_DIR` in `user-dirs.dirs`, the desktop config on Linux.
/// 3. `Downloads` in `$HOME` or `$USERPROFILE`
/// 4. A directory for temporary files.
#[must_use]
pub fn default_download_dir() -> PathBuf {
    if let Some(dir) = env_path("XDG_DOWNLOAD_DIR") {
        return dir;
    }
    let Some(home) = env_path("HOME").or_else(|| env_path("USERPROFILE")) else {
        return std::env::temp_dir().join("browsr-downloads");
    };
    let config = env_path("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
    std::fs::read_to_string(config.join("user-dirs.dirs"))
        .ok()
        .and_then(|text| download_entry(&text, &home))
        .unwrap_or_else(|| home.join("Downloads"))
}

fn env_path(name: &str) -> Option<PathBuf> {
    let value = std::env::var(name).ok()?;
    let value = value.trim();
    (!value.is_empty()).then(|| PathBuf::from(value))
}

/// Read the download directory out of the text of `user-dirs.dirs`.
fn download_entry(text: &str, home: &Path) -> Option<PathBuf> {
    let value = text
        .lines()
        .filter_map(|line| line.trim().strip_prefix("XDG_DOWNLOAD_DIR="))
        .next_back()?;
    let value = value.trim().trim_matches('"');
    let dir = match value.strip_prefix("$HOME") {
        Some(rest) => home.join(rest.trim_start_matches('/')),
        None => PathBuf::from(value),
    };
    // An entry that names the home directory means that there is no such directory.
    (dir.is_absolute() && dir != home).then_some(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_desktop_config_names_the_directory() {
        let home = Path::new("/home/me");
        let read = |text: &str| download_entry(text, home);
        assert_eq!(
            read("# comment\nXDG_DOWNLOAD_DIR=\"$HOME/Unduhan\"\n"),
            Some(PathBuf::from("/home/me/Unduhan"))
        );
        assert_eq!(
            read("XDG_DOWNLOAD_DIR=\"/mnt/files\""),
            Some(PathBuf::from("/mnt/files"))
        );
        for text in [
            "",
            "XDG_DOWNLOAD_DIR=\"$HOME/\"",
            "#XDG_DOWNLOAD_DIR=\"/x\"",
            "XDG_DOWNLOAD_DIR=\"relative\"",
        ] {
            assert_eq!(read(text), None, "{text}");
        }
    }
}
