//! One locked file with everything a module remembers (docs/SHARED-STORE.md):
//! its own shared store and that of each of its people. The stores are locked
//! with a key only this Windows account can open; when the account or the disk
//! is gone, this file and the recovery key bring the memory back, on any PC.
//!
//! Putting it back only adds what is missing. Nothing newer is replaced, and
//! what was forgotten or removed here since stays so.
use crate::chat::keys::{decrypt, encrypt, random, valid_id};
use crate::chat::protect;
use crate::module_storage::ModuleStorage;
use crate::shared_store::{Have, Record, SharedStore};
use crate::store_sync::Stores;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::Digest;
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

pub const KEY_FILE: &str = "recovery.key";
/// When each module was last saved on this node.
const SAVED_FILE: &str = "memory-saved.json";
const FIRST_LINE: &[u8] = b"eef-memory-1\n";
const KEY_BYTES: usize = 20;
const MAX_FILE_BYTES: u64 = 1 << 30;
/// Without letters that are easy to mix up on paper.
const LETTERS: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

#[derive(Clone, Debug, clap::Subcommand, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    /// The modules that remember something on this node, and when each was
    /// last saved here.
    List {},
    /// The recovery key of this eef node. Write it down and keep it away from
    /// this PC: whoever has it and a saved file can read the memory.
    Key {},
    /// Save everything a module remembers in one locked file.
    Save {
        /// The module, such as eepyfishy.eve.
        module: String,
        file: PathBuf,
    },
    /// Put a saved file back. Only adds what is missing here.
    Restore {
        file: PathBuf,
        /// The recovery key of the eef node that saved it; without it this
        /// node's own.
        #[arg(long)]
        #[serde(default)]
        key: Option<String>,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    schema_version: u32,
    module: String,
    saved_ms: u64,
    own: Vec<Record>,
    people: BTreeMap<String, Vec<Record>>,
}

pub(crate) type Raw = [u8; KEY_BYTES];

pub(crate) fn written(raw: &Raw) -> String {
    let mut text = String::new();
    let (mut held, mut bits) = (0u32, 0);
    for byte in raw {
        held = held << 8 | u32::from(*byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            if text.len() % 5 == 4 {
                text.push('-');
            }
            text.push(LETTERS[(held >> bits & 31) as usize] as char);
        }
    }
    text
}

/// As someone types it from paper: any case, with or without dashes.
pub(crate) fn typed(text: &str) -> Result<Raw> {
    let (mut raw, mut held, mut bits) = (vec![], 0u32, 0);
    let letters = text.chars().filter(|c| !c.is_whitespace() && *c != '-');
    for letter in letters {
        let letter = match letter.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            other => other,
        };
        let value = LETTERS
            .iter()
            .position(|known| *known as char == letter)
            .context("that is not a recovery key")?;
        held = held << 5 | value as u32;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            raw.push((held >> bits) as u8);
        }
    }
    raw.try_into()
        .ok()
        .context("a recovery key has 32 letters and figures")
}

fn cipher(raw: &Raw) -> [u8; 32] {
    let mut hash = sha2::Sha256::new();
    hash.update(b"eef-memory-key\0");
    hash.update(raw);
    hash.finalize().into()
}

/// This node's own, made the first time it is needed.
fn own_key(config: &Path) -> Result<Raw> {
    let path = config.with_file_name(KEY_FILE);
    match std::fs::read(&path) {
        Ok(wrapped) => protect::unwrap(&wrapped)
            .ok()
            .and_then(|raw| raw.try_into().ok())
            .context("this account cannot open the recovery key"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let raw: Raw = random();
            put(&path, &protect::wrap(&raw)?)?;
            protect::private_file(&path)?;
            Ok(raw)
        }
        Err(error) => Err(error).context("the recovery key could not be read"),
    }
}

/// All of it or nothing: written beside its place, then moved there.
pub(crate) fn put(path: &Path, bytes: &[u8]) -> Result<()> {
    let folder = match path.parent() {
        Some(folder) if !folder.as_os_str().is_empty() => folder,
        _ => Path::new("."),
    };
    let mut file =
        tempfile::NamedTempFile::new_in(folder).context("nothing can be written in that folder")?;
    std::io::Write::write_all(&mut file, bytes)?;
    file.as_file().sync_all()?;
    file.persist(path)
        .context("the file could not be written")?;
    Ok(())
}

fn all(store: &SharedStore) -> Result<Vec<Record>> {
    store.missing(&Have::new(), usize::MAX)
}

type SavedAt = BTreeMap<String, u64>;

/// Only for the person to look at: without it nothing is lost.
fn saved_at(config: &Path) -> SavedAt {
    std::fs::read(config.with_file_name(SAVED_FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn list(config: &Path) -> Result<Value> {
    let (saved, copies) = (saved_at(config), crate::store_sync::copies(config));
    let folder = config.with_file_name("module-data");
    let mut modules = vec![];
    if folder.exists() {
        for entry in std::fs::read_dir(folder)? {
            let entry = entry?;
            let module = entry.file_name().to_string_lossy().into_owned();
            if crate::modules::valid_module_id(&module) && entry.path().join("shared.db").exists() {
                modules.push(module);
            }
        }
    }
    modules.sort();
    let modules = modules.iter().map(|module| {
        json!({"module": module, "saved_ms": saved.get(module),
            "copies": copies.get(module).cloned().unwrap_or_default(),
            "bytes": ModuleStorage::open(config, module, 0).map_or(0, |all| all.used_bytes())})
    });
    Ok(json!({"schema_version": 1, "modules": modules.collect::<Vec<_>>()}))
}

fn node(config: &Path) -> Result<String> {
    let settings: Value = serde_json::from_slice(&std::fs::read(config)?)
        .context("this eef node's settings cannot be read")?;
    let node = settings["node_id"].as_str();
    Ok(node.context("this eef node has no id yet")?.to_owned())
}

fn open(file: &Path, raw: &Raw) -> Result<Saved> {
    let mut bytes = Vec::new();
    std::fs::File::open(file)
        .context("the saved file could not be opened")?
        .take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_FILE_BYTES,
        "the saved file is too large"
    );
    let sealed = bytes
        .strip_prefix(FIRST_LINE)
        .context("that is not a saved memory")?;
    let plain = decrypt(&cipher(raw), FIRST_LINE, sealed)
        .ok()
        .context("the recovery key does not fit this file, or the file is damaged")?;
    let saved: Saved = serde_json::from_slice(&plain).context("the saved file is not readable")?;
    ensure!(
        saved.schema_version == 1
            && crate::modules::valid_module_id(&saved.module)
            && saved.people.keys().all(|person| valid_id(person)),
        "the saved file is not in a known shape"
    );
    Ok(saved)
}

fn save(config: &Path, module: &str, file: &Path, now_ms: u64) -> Result<Value> {
    ensure!(
        crate::modules::valid_module_id(module),
        "not a module id: {module}"
    );
    let there = config.with_file_name("module-data").join(module);
    ensure!(
        there.join("shared.db").exists(),
        "{module} remembers nothing on this node"
    );
    // Never over someone's other file.
    if let Ok(mut other) = std::fs::File::open(file) {
        let mut first = vec![];
        other
            .by_ref()
            .take(FIRST_LINE.len() as u64)
            .read_to_end(&mut first)?;
        ensure!(
            first == FIRST_LINE,
            "there is another file by that name; choose a new one"
        );
    }
    let (stores, node) = (Stores::default(), node(config)?);
    let read = |name: &str| {
        let store = stores.open(config, &node, name)?;
        let store = store.lock().unwrap_or_else(|poison| poison.into_inner());
        Ok::<_, anyhow::Error>((all(&store)?, store.people(false)?))
    };
    let (own, ids) = read(module)?;
    let mut people = BTreeMap::new();
    for person in ids {
        let (records, _) = read(&format!("{module}/{person}"))?;
        people.insert(person, records);
    }
    let saved = Saved {
        schema_version: 1,
        module: module.into(),
        saved_ms: now_ms,
        own,
        people,
    };
    let raw = own_key(config)?;
    let sealed = encrypt(&cipher(&raw), FIRST_LINE, &serde_json::to_vec(&saved)?)?;
    put(file, &[FIRST_LINE, &sealed].concat())?;
    // A file nobody can open is worse than none.
    let back = open(file, &raw).context("the file was written but cannot be read back")?;
    ensure!(
        back.own == saved.own && back.people == saved.people,
        "the file was written but is not the same"
    );
    let mut at = saved_at(config);
    at.insert(module.into(), now_ms);
    // The memory is saved; not noting when must not say otherwise.
    let _ = put(
        &config.with_file_name(SAVED_FILE),
        &serde_json::to_vec(&at)?,
    );
    Ok(json!({"schema_version": 1, "saved": module, "file": file,
        "people": saved.people.len(), "bytes": std::fs::metadata(file)?.len()}))
}

fn restore(config: &Path, file: &Path, key: Option<&str>) -> Result<Value> {
    let raw = match key {
        Some(key) => typed(key)?,
        None => own_key(config)?,
    };
    let saved = open(file, &raw)?;
    let (stores, node) = (Stores::default(), node(config)?);
    let add = |name: &str, records: &[Record]| {
        let store = stores.open(config, &node, name)?;
        let store = store.lock().unwrap_or_else(|poison| poison.into_inner());
        Ok::<_, anyhow::Error>((store.receive(records)?, store.people(false)?))
    };
    let (mut new, still) = add(&saved.module, &saved.own)?;
    let mut people = 0;
    // Someone who was removed since the file was saved stays removed.
    for (person, records) in saved.people.iter().filter(|(id, _)| still.contains(id)) {
        new += add(&format!("{}/{person}", saved.module), records)?.0;
        people += 1;
    }
    Ok(
        json!({"schema_version": 1, "restored": saved.module, "saved_ms": saved.saved_ms,
        "people": people, "new_records": new}),
    )
}

pub fn run(config: &Path, action: &Action, now_ms: u64) -> Result<Value> {
    match action {
        Action::List {} => list(config),
        Action::Key {} => Ok(json!({"schema_version": 1,
            "recovery_key": written(&own_key(config)?)})),
        Action::Save { module, file } => save(config, module, file, now_ms),
        Action::Restore { file, key } => restore(config, file, key.as_deref()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EVE: &str = "someone.memory";

    fn pc(node: &str) -> (tempfile::TempDir, PathBuf) {
        let folder = tempfile::tempdir().unwrap();
        let config = folder.path().join("config.json");
        std::fs::write(&config, json!({"node_id": node}).to_string()).unwrap();
        (folder, config)
    }

    fn with<T>(config: &Path, name: &str, use_it: impl FnOnce(&SharedStore) -> T) -> T {
        let store = Stores::default()
            .open(config, &node(config).unwrap(), name)
            .unwrap();
        use_it(&store.lock().unwrap())
    }

    fn notes(config: &Path, name: &str) -> Vec<String> {
        with(config, name, |store| {
            let notes = store.notes(100).unwrap().into_iter();
            notes.map(|note| json!(note.change)["data"].to_string())
        })
        .collect()
    }

    #[test]
    fn a_key_survives_being_typed_from_paper() {
        for raw in [[0; KEY_BYTES], [255; KEY_BYTES], random()] {
            let text = written(&raw);
            assert_eq!(text.len(), 39, "{text}");
            assert_eq!(typed(&text).unwrap(), raw);
            let sloppy = text.replace('-', " ").to_lowercase();
            assert_eq!(
                typed(&sloppy.replace('0', "o").replace('1', "l")).unwrap(),
                raw
            );
        }
        for wrong in ["", "ABCD", "U234-5678", &"A".repeat(40)] {
            assert!(typed(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_memory_comes_back_on_another_pc_and_never_over_newer_things() {
        let (folder, one) = pc("one");
        let file = folder.path().join("memory.eef");
        let save = Action::Save {
            module: EVE.into(),
            file: file.clone(),
        };
        assert!(run(&one, &save, 1).is_err(), "nothing to save yet");
        let (mika, gone) = with(&one, EVE, |store| {
            (store.person_add(1).unwrap(), store.person_add(1).unwrap())
        });
        let of = |person: &str| format!("{EVE}/{person}");
        let tea = with(&one, &of(&mika), |store| {
            store.set("name", json!("Mika"), 1).unwrap();
            store.add("fact", json!("secret tea"), 1).unwrap();
            store.add("fact", json!("a cat"), 1).unwrap()
        });
        with(&one, &of(&gone), |s| s.add("fact", json!("x"), 1).unwrap());
        let list = || {
            let mut all = run(&one, &Action::List {}, 2).unwrap()["modules"].clone();
            let bytes = all[0].as_object_mut().unwrap().remove("bytes");
            assert!(bytes.unwrap().as_u64() > Some(0));
            all
        };
        assert_eq!(
            list(),
            json!([{"module": EVE, "saved_ms": null, "copies": {}}])
        );
        assert_eq!(run(&one, &save, 2).unwrap()["people"], 2);
        assert_eq!(
            list(),
            json!([{"module": EVE, "saved_ms": 2, "copies": {}}])
        );
        let bytes = std::fs::read(&file).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("secret"));
        let key = run(&one, &Action::Key {}, 2).unwrap()["recovery_key"].clone();
        let key = key.as_str().unwrap().to_owned();
        let kept = std::fs::read(one.with_file_name(KEY_FILE)).unwrap();
        assert!(cfg!(not(windows)) || kept.len() > KEY_BYTES, "wrapped");

        // A new PC with nothing but the file and the key.
        let (_other, two) = pc("two");
        let restore = |key: Option<&str>| Action::Restore {
            file: file.clone(),
            key: key.map(str::to_owned),
        };
        assert!(
            run(&two, &restore(None), 3).is_err(),
            "its own key is another"
        );
        let back = run(&two, &restore(Some(&key)), 3).unwrap();
        assert_eq!(back["people"], 2);
        assert_eq!(notes(&two, &of(&mika)), ["\"secret tea\"", "\"a cat\""]);
        with(&two, &of(&mika), |store| {
            assert_eq!(store.get("name").unwrap(), Some(json!("Mika")));
            store.add("fact", json!("new here"), 4).unwrap();
        });
        assert_eq!(
            run(&two, &restore(Some(&key)), 5).unwrap()["new_records"],
            0
        );
        assert_eq!(notes(&two, &of(&mika)).len(), 3);

        // Forgotten and removed since: it stays so.
        with(&one, &of(&mika), |store| {
            store.forget(&tea, 6).unwrap();
            store.set("name", json!("Mi"), 6).unwrap();
        });
        with(&one, EVE, |store| store.person_remove(&gone, 6).unwrap());
        assert_eq!(run(&one, &restore(None), 7).unwrap()["people"], 1);
        assert_eq!(notes(&one, &of(&mika)), ["\"secret tea\""]);
        with(&one, &of(&mika), |store| {
            assert_eq!(store.get("name").unwrap(), Some(json!("Mi")));
        });

        // Saving again replaces its own file, but no other one.
        run(&one, &save, 8).unwrap();
        std::fs::write(&file, "my holiday").unwrap();
        assert!(run(&one, &save, 9).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), b"my holiday");
        assert!(run(&one, &restore(None), 9).is_err());
        let mut broken = bytes;
        *broken.last_mut().unwrap() ^= 1;
        std::fs::write(&file, broken).unwrap();
        assert!(run(&one, &restore(None), 9).is_err());
    }
}
