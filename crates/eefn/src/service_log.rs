//! What eef or eefn reports while it runs, in `logs/<program>.log` beside it.
//! Nobody sees the window of a service, so without this nobody can tell later
//! what went wrong. It never leaves the PC by itself.
use std::{
    fs::{File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};
use tracing_subscriber::fmt::MakeWriter;

pub const FOLDER: &str = "logs";
/// A log grows to about this, then moves to `<program>.log.1`.
const MAX_BYTES: u64 = 1 << 20;

static LOG: Mutex<Option<Log>> = Mutex::new(None);

struct Log {
    path: PathBuf,
    file: Option<File>,
    size: u64,
    most: u64,
}

impl Log {
    fn open(folder: &Path, program: &str, most: u64) -> io::Result<Self> {
        std::fs::create_dir_all(folder)?;
        let mut log = Self {
            path: folder.join(format!("{program}.log")),
            file: None,
            size: 0,
            most,
        };
        log.reopen()?;
        Ok(log)
    }

    fn reopen(&mut self) -> io::Result<()> {
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        self.size = file.metadata()?.len();
        self.file = Some(file);
        Ok(())
    }

    /// A log that cannot be written stops nothing: the service goes on.
    fn write(&mut self, line: &[u8]) {
        if self.size >= self.most {
            // Closed first, or Windows may refuse to move it.
            self.file = None;
            let old = self.path.with_extension("log.1");
            let _ = std::fs::remove_file(&old);
            let _ = std::fs::rename(&self.path, old);
        }
        if self.file.is_none() && self.reopen().is_err() {
            return;
        }
        let line = plain(line);
        if let Some(file) = &mut self.file
            && file.write_all(&line).is_ok()
        {
            self.size += line.len() as u64;
        }
    }
}

/// Without the colors for a terminal.
fn plain(line: &[u8]) -> Vec<u8> {
    let mut plain = Vec::with_capacity(line.len());
    let mut bytes = line.iter().copied();
    while let Some(byte) = bytes.next() {
        if byte == 0x1b {
            // `ESC [ … letter`
            let _ = bytes.by_ref().find(u8::is_ascii_alphabetic);
        } else {
            plain.push(byte);
        }
    }
    plain
}

struct Both;

impl Write for Both {
    fn write(&mut self, line: &[u8]) -> io::Result<usize> {
        // A service may have no window left to write to.
        let _ = io::stderr().write_all(line);
        if let Ok(mut log) = LOG.lock()
            && let Some(log) = log.as_mut()
        {
            log.write(line);
        }
        Ok(line.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        let _ = io::stderr().flush();
        Ok(())
    }
}

struct Writers;

impl<'a> MakeWriter<'a> for Writers {
    type Writer = Both;

    fn make_writer(&'a self) -> Both {
        Both
    }
}

/// Once, before anything is reported. `usual` counts unless RUST_LOG is set.
pub fn init(usual: &str) {
    tracing_subscriber::fmt()
        .with_writer(Writers)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| usual.into()),
        )
        .init();
}

/// From here on also into the file. Only for the service: commands say what
/// went wrong to whoever ran them.
pub fn start(installed: &Path, program: &'static str) {
    match Log::open(&installed.join(FOLDER), program, MAX_BYTES) {
        Ok(log) => {
            if let Ok(mut held) = LOG.lock() {
                *held = Some(log);
            }
        }
        Err(error) => tracing::warn!(%error, "the log file cannot be written"),
    }
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        process = std::process::id(),
        "{program} starts"
    );
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // Where, not what: the words may hold something private.
        let at = info.location().map(|at| {
            let file = at.file().rsplit(['/', '\\']).next().unwrap_or_default();
            format!("{file}:{}", at.line())
        });
        tracing::error!(
            at = at.as_deref().unwrap_or("unknown"),
            "a part stopped with a fault"
        );
        before(info);
    }));
}

/// How it ended, which else only the lost window would say.
pub fn end<T>(program: &str, result: &anyhow::Result<T>) {
    match result {
        Ok(_) => tracing::info!("{program} ends"),
        Err(error) => tracing::error!("{program} ends because of a fault: {error:#}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_stays_small_and_keeps_the_part_before() {
        let folder = tempfile::tempdir().unwrap();
        let logs = folder.path().join("logs");
        let read = |name: &str| std::fs::read_to_string(logs.join(name)).unwrap();
        let mut log = Log::open(&logs, "eefn", 20).unwrap();
        log.write(b"\x1b[2mfirst\x1b[0m line\n");
        assert_eq!(read("eefn.log"), "first line\n");
        log.write(b"second line\n");
        log.write(b"third line\n");
        assert_eq!(read("eefn.log"), "third line\n");
        assert_eq!(read("eefn.log.1"), "first line\nsecond line\n");
        // The next start goes on where it was.
        drop(log);
        let mut log = Log::open(&logs, "eefn", 20).unwrap();
        log.write(b"fourth line\n");
        log.write(b"fifth line\n");
        assert_eq!(read("eefn.log"), "fifth line\n");
        assert_eq!(read("eefn.log.1"), "third line\nfourth line\n");
        assert_eq!(std::fs::read_dir(&logs).unwrap().count(), 2);
    }

    #[test]
    fn a_log_that_cannot_be_written_is_no_fault() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("logs"), b"a file").unwrap();
        assert!(Log::open(&folder.path().join("logs"), "eef", 20).is_err());
    }
}
