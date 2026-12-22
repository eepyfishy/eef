//! Files sent in chat. The sender keeps an encrypted copy; recipients fetch
//! it in pieces through the coordinator, which can open none of them. The
//! key, name, size and SHA-256 travel inside the sealed message.
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use super::keys;

pub const MAX_FILE_BYTES: u64 = 100 * 1024 * 1024;
/// Plain bytes of one piece. The last one is filled up with zeros, so that the
/// coordinator learns a file's size only roughly.
pub const PIECE: usize = 128 * 1024;
const TAG: usize = 16;
pub const SEALED: usize = PIECE + TAG;
const MAX_FILE_NAME: usize = 150;
/// Copies of sent files on this PC, together.
const MAX_KEPT_BYTES: u64 = 500 * 1024 * 1024;
/// Never fill a drive further than this.
const LEAVE_FREE: u64 = 1024 * 1024 * 1024;
const DOMAIN: &str = "eef-chat-file-v2";

/// What a message says about its file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileInfo {
    pub id: String,
    pub name: String,
    pub bytes: u64,
    pub sha256: String,
    pub key: String,
}

impl FileInfo {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            keys::valid_id(&self.id)
                && (1..=MAX_FILE_BYTES).contains(&self.bytes)
                && self.sha256.len() == 64
                && self.sha256.bytes().all(|b| b.is_ascii_hexdigit()),
            "a chat file is malformed"
        );
        ensure!(clean_file_name(&self.name) == self.name, "not a file name");
        self.secret().map(drop)
    }

    fn secret(&self) -> Result<[u8; 32]> {
        keys::fixed(&self.key, "a chat file's key")
    }

    pub fn pieces(&self) -> u64 {
        self.bytes.div_ceil(PIECE as u64)
    }

    /// Bytes of the file in piece `n`.
    fn length(&self, n: u64) -> usize {
        (self.bytes - n * PIECE as u64).min(PIECE as u64) as usize
    }
}

/// Endings that Windows acts on when it merely shows the folder, for instance
/// by fetching an icon from an address inside the file. Browsers rename them
/// in the same way.
const SHOWN_ENDINGS: [&str; 8] = [
    "lnk",
    "url",
    "scf",
    "local",
    "library-ms",
    "search-ms",
    "searchconnector-ms",
    "settingcontent-ms",
];

fn acts_when_shown(name: &str) -> bool {
    let name = name.to_lowercase();
    let ending = name.rsplit_once('.').map_or("", |(_, ending)| ending);
    name == "desktop.ini"
        || SHOWN_ENDINGS.contains(&ending)
        // A Windows component's id: the file would be shown as that component.
        || (ending.starts_with('{') && ending.ends_with('}'))
}

/// A name that is safe to create in a folder on any Windows PC: no path, no
/// device name, nothing that hides the real ending or acts by being shown.
pub fn clean_file_name(name: &str) -> String {
    let mut name = clean_once(name);
    // Shortening a name can give it a new ending. A recipient takes only names
    // that stay as they are.
    for _ in 0..8 {
        let next = clean_once(&name);
        if next == name {
            return name;
        }
        name = next;
    }
    "file".into()
}

fn clean_once(name: &str) -> String {
    let clean: String = super::clean_text(name)
        .chars()
        .map(|c| {
            if "<>:\"/\\|?*\n\t".contains(c) {
                '_'
            } else if "\u{200b}\u{115f}\u{1160}\u{2800}\u{3164}\u{ffa0}".contains(c) {
                ' ' // Letters that look like nothing.
            } else {
                c
            }
        })
        .collect();
    // A long gap would push the real ending out of sight.
    let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut clean = clean.trim_end_matches(['.', ' ']).to_owned();
    if acts_when_shown(&clean) {
        clean.push_str(".download");
    }
    let clean = clean.as_str();
    let (stem, ending) = match clean.rsplit_once('.') {
        Some((stem, ending)) if !stem.is_empty() && ending.len() <= 20 => {
            (stem, format!(".{ending}"))
        }
        _ => (clean, String::new()),
    };
    let mut short = String::new();
    for c in stem.chars() {
        if short.len() + c.len_utf8() + ending.len() > MAX_FILE_NAME {
            break;
        }
        short.push(c);
    }
    let device = short
        .split('.')
        .next()
        .unwrap_or_default()
        .trim()
        .to_uppercase();
    let numbered = |prefix: &str| {
        device
            .strip_prefix(prefix)
            .is_some_and(|n| n.chars().count() == 1 && "123456789¹²³".contains(n))
    };
    if ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&device.as_str())
        || numbered("COM")
        || numbered("LPT")
    {
        short.insert(0, '_');
    }
    let name = short + &ending;
    if name.is_empty() { "file".into() } else { name }
}

/// Each file has its own key, so the piece number is a safe nonce. Number,
/// file and size are bound in: pieces cannot be swapped or cut off.
fn cipher(info: &FileInfo, n: u64) -> Result<(keys::FileCipher, [u8; 12], Vec<u8>)> {
    let mut nonce = [0; 12];
    nonce[4..].copy_from_slice(&n.to_be_bytes());
    let aad = serde_json::to_vec(&json!([DOMAIN, info.id, n, info.bytes]))?;
    Ok((keys::file_cipher(&info.secret()?), nonce, aad))
}

fn close(info: &FileInfo, n: u64, plain: &[u8]) -> Result<Vec<u8>> {
    let (cipher, nonce, aad) = cipher(info, n)?;
    keys::seal_with(&cipher, &nonce, &aad, plain)
}

fn open(info: &FileInfo, n: u64, sealed: &[u8]) -> Result<Vec<u8>> {
    ensure!(
        n < info.pieces() && sealed.len() == SEALED,
        "a piece of the file has the wrong size"
    );
    let (cipher, nonce, aad) = cipher(info, n)?;
    let mut plain = keys::open_with(&cipher, &nonce, &aad, sealed)?;
    plain.truncate(info.length(n));
    Ok(plain)
}

/// This PC's encrypted copies of files it sent.
#[derive(Clone)]
pub struct Kept(PathBuf);

impl Kept {
    pub fn new(root: &Path) -> Self {
        Self(root.join("files"))
    }

    fn path(&self, id: &str) -> Result<PathBuf> {
        ensure!(keys::valid_id(id), "not a chat file");
        Ok(self.0.join(id))
    }

    pub fn used(&self) -> u64 {
        std::fs::read_dir(&self.0)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| entry.metadata().ok())
            .map(|meta| meta.len())
            .sum()
    }

    /// Start keeping a file of `bytes`. It counts only once `finish`ed.
    pub fn start(&self, bytes: u64) -> Result<Incoming> {
        ensure!(bytes > 0, "the file is empty");
        ensure!(bytes <= MAX_FILE_BYTES, "a file in chat is at most 100 MB");
        std::fs::create_dir_all(&self.0)?;
        ensure!(
            self.used() + bytes <= MAX_KEPT_BYTES,
            "chat already keeps 500 MB of files you sent; delete one of those messages first"
        );
        room_for(&self.0, bytes)?;
        let id = super::state::new_id();
        let path = self.path(&id)?;
        let info = FileInfo {
            id,
            name: "file".into(),
            bytes,
            sha256: String::new(),
            key: keys::text(&keys::random::<32>()),
        };
        Ok(Incoming {
            file: Some(std::fs::File::create_new(&path)?),
            path,
            info,
            digest: Sha256::new(),
            rest: Vec::with_capacity(PIECE),
            next: 0,
            done: false,
        })
    }

    pub fn has(&self, id: &str) -> bool {
        self.path(id).is_ok_and(|path| path.is_file())
    }

    /// A sealed piece to pass on, as kept.
    pub fn piece(&self, info: &FileInfo, n: u64) -> Result<Vec<u8>> {
        ensure!(n < info.pieces(), "the file has no such piece");
        let mut file = std::fs::File::open(self.path(&info.id)?)?;
        file.seek(SeekFrom::Start(n * SEALED as u64))?;
        let mut sealed = vec![0; SEALED];
        file.read_exact(&mut sealed)?;
        Ok(sealed)
    }

    pub fn remove(&self, id: &str) {
        if let Ok(path) = self.path(id)
            && let Err(error) = std::fs::remove_file(path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(%error, "a sent chat file could not be removed");
        }
    }

    /// Remove every copy that `wanted` does not name.
    pub fn sweep(&self, wanted: impl Fn(&str) -> bool) {
        for entry in std::fs::read_dir(&self.0).into_iter().flatten().flatten() {
            if let Some(id) = entry.file_name().to_str()
                && !wanted(id)
            {
                self.remove(id);
            }
        }
    }
}

/// A file being taken in from this PC's person, encrypted as it arrives.
pub struct Incoming {
    file: Option<std::fs::File>,
    path: PathBuf,
    info: FileInfo,
    digest: Sha256,
    rest: Vec<u8>,
    next: u64,
    done: bool,
}

impl Incoming {
    pub fn write(&mut self, mut bytes: &[u8]) -> Result<()> {
        self.digest.update(bytes);
        while !bytes.is_empty() {
            let (now, later) = bytes.split_at(bytes.len().min(PIECE - self.rest.len()));
            self.rest.extend_from_slice(now);
            bytes = later;
            if self.rest.len() == PIECE {
                self.flush()?;
            }
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<()> {
        ensure!(
            self.next < self.info.pieces() && self.rest.len() == self.info.length(self.next),
            "the file did not have the announced size"
        );
        self.rest.resize(PIECE, 0);
        let sealed = close(&self.info, self.next, &self.rest)?;
        self.file
            .as_mut()
            .context("the file is closed")?
            .write_all(&sealed)?;
        self.rest.clear();
        self.next += 1;
        Ok(())
    }

    pub fn finish(mut self) -> Result<FileInfo> {
        if !self.rest.is_empty() {
            self.flush()?;
        }
        ensure!(
            self.next == self.info.pieces(),
            "the file did not arrive completely"
        );
        self.file.take().context("the file is closed")?.sync_all()?;
        self.info.sha256 = hex::encode(std::mem::take(&mut self.digest).finalize());
        self.done = true;
        Ok(self.info.clone())
    }
}

impl Drop for Incoming {
    fn drop(&mut self) {
        if !self.done {
            self.file = None;
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// A file being saved on this PC. It has a `.part` name until it is complete
/// and checked, and is removed if that never happens.
pub struct Saving {
    file: Option<std::fs::File>,
    part: PathBuf,
    folder: PathBuf,
    info: FileInfo,
    digest: Sha256,
    pub next: u64,
}

impl Saving {
    pub fn start(folder: &Path, info: &FileInfo) -> Result<Self> {
        info.validate()?;
        ensure!(
            folder.is_dir(),
            "the folder for received files does not exist"
        );
        room_for(folder, info.bytes)?;
        let part = folder.join(format!("eef-{}.part", super::state::new_id()));
        Ok(Self {
            file: Some(std::fs::File::create_new(&part)?),
            part,
            folder: folder.into(),
            info: info.clone(),
            digest: Sha256::new(),
            next: 0,
        })
    }

    pub fn part(&self) -> &Path {
        &self.part
    }

    pub fn received(&self) -> u64 {
        (self.next * PIECE as u64).min(self.info.bytes)
    }

    pub fn write(&mut self, sealed: &[u8]) -> Result<()> {
        let plain = open(&self.info, self.next, sealed)?;
        self.digest.update(&plain);
        self.file
            .as_mut()
            .context("the file is closed")?
            .write_all(&plain)?;
        self.next += 1;
        Ok(())
    }

    /// Check it, mark it as coming from another computer, and give it its
    /// name. Nothing that exists is replaced.
    pub fn finish(mut self) -> Result<PathBuf> {
        ensure!(self.next == self.info.pieces(), "the file is not complete");
        let digest = std::mem::take(&mut self.digest).finalize();
        ensure!(
            hex::encode(digest).eq_ignore_ascii_case(&self.info.sha256),
            "the file is not the one that was sent"
        );
        self.file.take().context("the file is closed")?.sync_all()?;
        mark(&self.part);
        let (stem, ending) = match self.info.name.rsplit_once('.') {
            Some((stem, ending)) if !stem.is_empty() => (stem, format!(".{ending}")),
            _ => (self.info.name.as_str(), String::new()),
        };
        for n in 1..1000 {
            let name = if n == 1 {
                self.info.name.clone()
            } else {
                format!("{stem} ({n}){ending}")
            };
            let path = self.folder.join(name);
            // Taking the name first keeps a file made meanwhile safe.
            match std::fs::File::create_new(&path) {
                Ok(_) => {
                    if let Err(error) = std::fs::rename(&self.part, &path) {
                        let _ = std::fs::remove_file(&path);
                        return Err(error.into());
                    }
                    return Ok(path);
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.into()),
            }
        }
        bail!("too many files with this name")
    }
}

impl Drop for Saving {
    fn drop(&mut self) {
        self.file = None;
        // Already gone after a successful finish.
        let _ = std::fs::remove_file(&self.part);
    }
}

fn room_for(folder: &Path, bytes: u64) -> Result<()> {
    let free = fs2::available_space(folder)?;
    ensure!(
        free >= bytes + LEAVE_FREE,
        "there is not enough free disk space; chat leaves at least 1 GB free"
    );
    Ok(())
}

/// The Windows "from another computer" mark, so that Windows warns before
/// running it. A drive that cannot hold the mark (FAT) keeps the file without.
fn mark(path: &Path) {
    #[cfg(windows)]
    {
        let mut stream = path.as_os_str().to_owned();
        stream.push(":Zone.Identifier");
        if let Err(error) = std::fs::write(stream, "[ZoneTransfer]\r\nZoneId=3\r\n") {
            tracing::warn!(%error, "a received file could not be marked as from another computer");
        }
    }
    #[cfg(not(windows))]
    let _ = path;
}

/// Where received files go when the owner chose nothing: this account's
/// Downloads folder.
#[cfg(windows)]
pub fn downloads() -> Result<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::{FOLDERID_Downloads, SHGetKnownFolderPath};
    let mut text = std::ptr::null_mut();
    // SAFETY: `text` receives a zero-terminated string that is freed below,
    // also after a failure, as the function asks.
    let folder = unsafe {
        let result = SHGetKnownFolderPath(&FOLDERID_Downloads, 0, std::ptr::null_mut(), &mut text);
        let folder = (result >= 0 && !text.is_null()).then(|| {
            let length = (0..).take_while(|n| *text.add(*n) != 0).count();
            PathBuf::from(std::ffi::OsString::from_wide(std::slice::from_raw_parts(
                text, length,
            )))
        });
        CoTaskMemFree(text.cast());
        folder
    };
    folder.context("the Downloads folder was not found; choose a folder in the chat settings")
}

#[cfg(not(windows))]
pub fn downloads() -> Result<PathBuf> {
    std::env::var_os("HOME")
        .map(|home| PathBuf::from(home).join("Downloads"))
        .context("the Downloads folder was not found; choose a folder in the chat settings")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keep(kept: &Kept, content: &[u8]) -> FileInfo {
        let mut incoming = kept.start(content.len() as u64).unwrap();
        for chunk in content.chunks(50_000) {
            incoming.write(chunk).unwrap();
        }
        incoming.finish().unwrap()
    }

    fn content(length: usize) -> Vec<u8> {
        (0..length).map(|n| (n * 31 % 251) as u8).collect()
    }

    #[test]
    fn a_file_arrives_whole_and_never_replaces_another() {
        let (home, target) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let kept = Kept::new(home.path());
        for length in [1, PIECE - 1, PIECE, PIECE + 1, 3 * PIECE + 7] {
            let content = content(length);
            let mut info = keep(&kept, &content);
            info.name = "note.txt".into();
            let mut saving = Saving::start(target.path(), &info).unwrap();
            for n in 0..info.pieces() {
                let sealed = kept.piece(&info, n).unwrap();
                assert_eq!(sealed.len(), SEALED, "says nothing about the size");
                assert!(length < 100 || !sealed.windows(64).any(|w| w == &content[..64]));
                saving.write(&sealed).unwrap();
            }
            let path = saving.finish().unwrap();
            assert_eq!(std::fs::read(path).unwrap(), content);
        }
        let mut names: Vec<_> = std::fs::read_dir(target.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names.len(), 5);
        assert!(names.contains(&"note.txt".into()) && names.contains(&"note (5).txt".into()));
        kept.sweep(|_| false);
        assert_eq!(kept.used(), 0);
    }

    #[test]
    fn wrong_pieces_and_sizes_leave_nothing_behind() {
        let (home, target) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let kept = Kept::new(home.path());
        let info = keep(&kept, &content(2 * PIECE));
        let mut saving = Saving::start(target.path(), &info).unwrap();
        assert!(
            saving.write(&kept.piece(&info, 1).unwrap()).is_err(),
            "order"
        );
        let mut changed = kept.piece(&info, 0).unwrap();
        changed[9] ^= 1;
        assert!(saving.write(&changed).is_err());
        saving.write(&kept.piece(&info, 0).unwrap()).unwrap();
        assert!(saving.finish().is_err(), "half of it");
        // A sender that lies about the content.
        let mut lie = info.clone();
        lie.sha256 = "0".repeat(64);
        let mut saving = Saving::start(target.path(), &lie).unwrap();
        for n in 0..2 {
            saving.write(&kept.piece(&info, n).unwrap()).unwrap();
        }
        assert!(saving.finish().is_err());
        assert_eq!(std::fs::read_dir(target.path()).unwrap().count(), 0);

        assert!(kept.start(0).is_err());
        assert!(kept.start(MAX_FILE_BYTES + 1).is_err());
        let used = kept.used();
        let mut short = kept.start(10).unwrap();
        short.write(b"123").unwrap();
        assert!(short.finish().is_err());
        let mut long = kept.start(3).unwrap();
        assert!(
            long.write(b"12345")
                .and_then(|()| long.finish().map(drop))
                .is_err()
        );
        assert_eq!(kept.used(), used);
    }

    #[test]
    fn names_are_made_safe() {
        for (name, safe) in [
            ("photo.jpg", "photo.jpg"),
            ("..\\..\\Startup\\a.exe", ".._.._Startup_a.exe"),
            ("/etc/passwd", "_etc_passwd"),
            ("a.txt:Zone.Identifier", "a.txt_Zone.Identifier"),
            ("con.txt", "_con.txt"),
            ("COM1", "_COM1"),
            ("nul.tar.gz", "_nul.tar.gz"),
            ("invoice\u{202e}fdp.exe", "invoicefdp.exe"),
            ("trailing. . ", "trailing"),
            ("Report.LNK", "Report.LNK.download"),
            ("a.url. .", "a.url.download"),
            ("Desktop.ini", "Desktop.ini.download"),
            ("x.library-ms", "x.library-ms.download"),
            (
                "x.{ED7BA470-8E54-465E-825C-99712043E01C}",
                "x.{ED7BA470-8E54-465E-825C-99712043E01C}.download",
            ),
            ("cv.pdf          \u{2800}\u{2003}  .exe", "cv.pdf .exe"),
            ("..", "file"),
            ("", "file"),
        ] {
            assert_eq!(clean_file_name(name), safe, "{name:?}");
        }
        let long = clean_file_name(&format!("{}.docx", "ü".repeat(300)));
        assert!(long.len() <= MAX_FILE_NAME && long.ends_with(".docx"));
        for name in [long.as_str(), "_con.txt", "file"] {
            assert_eq!(clean_file_name(name), name, "stable");
        }
        // Cut in the middle of a long ending, wherever the cut falls.
        for length in 100..200 {
            for rest in [".lnk", " . . ", ".{a}", "."] {
                let name = format!("{}{rest}{}", "a".repeat(length), "b".repeat(60));
                let clean = clean_file_name(&name);
                assert!(!acts_when_shown(&clean), "{clean}");
                assert_eq!(clean_file_name(&clean), clean, "stable");
            }
        }
    }
}
