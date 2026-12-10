//! Tray event log and the roles' console output, kept per user under
//! `%LOCALAPPDATA%\eef-tray\logs`, outside the installed package folders.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Output files are rotated once they pass this size when a role starts.
const ROTATE_AT: u64 = 8 * 1024 * 1024;

pub fn directory() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("eef-tray").join("logs")
}

/// Open `<name>.log` for appending, first moving a large file to
/// `<name>.previous.log` (replacing the older previous file).
pub fn open(directory: &Path, name: &str) -> io::Result<File> {
    std::fs::create_dir_all(directory)?;
    let path = directory.join(format!("{name}.log"));
    let size = std::fs::metadata(&path).map(|metadata| metadata.len());
    if size.unwrap_or(0) > ROTATE_AT {
        let previous = directory.join(format!("{name}.previous.log"));
        let _ = std::fs::remove_file(&previous);
        std::fs::rename(&path, &previous)?;
    }
    OpenOptions::new().create(true).append(true).open(path)
}

/// UTC timestamp such as `2026-12-10T09:30:00Z`.
pub fn timestamp(time: SystemTime) -> String {
    let elapsed = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let seconds = elapsed.as_secs();
    let days = (seconds / 86_400) as i64;
    let rest = seconds % 86_400;
    // Days-to-civil conversion (proleptic Gregorian calendar).
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let doe = shifted.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        rest / 60 % 60,
        rest % 60
    )
}

/// Append-only tray event log. Writing is best effort.
pub struct EventLog {
    file: Option<File>,
}

impl EventLog {
    pub fn open(directory: &Path) -> Self {
        Self {
            file: open(directory, "tray").ok(),
        }
    }

    pub fn write(&mut self, line: &str) {
        if let Some(file) = self.file.as_mut() {
            let stamp = timestamp(SystemTime::now());
            let _ = writeln!(file, "{stamp} {line}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn at(seconds: u64) -> String {
        timestamp(UNIX_EPOCH + Duration::from_secs(seconds))
    }

    #[test]
    fn timestamps_are_utc_calendar_dates() {
        assert_eq!(at(0), "1970-01-01T00:00:00Z");
        assert_eq!(at(1_733_788_800), "2024-12-10T00:00:00Z");
        assert_eq!(at(951_868_799), "2000-02-29T23:59:59Z");
        assert_eq!(at(1_733_788_800 + 3_723), "2024-12-10T01:02:03Z");
    }

    #[test]
    fn large_output_is_rotated_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut file = open(dir.path(), "eefn").unwrap();
        file.write_all(b"first").unwrap();
        drop(file);
        let path = dir.path().join("eefn.log");
        let grown = std::fs::OpenOptions::new().append(true).open(&path);
        grown.unwrap().set_len(ROTATE_AT + 1).unwrap();
        let mut file = open(dir.path(), "eefn").unwrap();
        file.write_all(b"second").unwrap();
        drop(file);
        assert_eq!(std::fs::read(&path).unwrap(), b"second");
        let previous = dir.path().join("eefn.previous.log");
        assert_eq!(std::fs::metadata(previous).unwrap().len(), ROTATE_AT + 1);
    }

    #[test]
    fn event_lines_are_timestamped() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = EventLog::open(dir.path());
        log.write("started eef node");
        drop(log);
        let path = dir.path().join("tray.log");
        let text = std::fs::read_to_string(path).unwrap();
        assert!(text.ends_with("Z started eef node\n"));
    }
}
