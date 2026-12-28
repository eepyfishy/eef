//! The "connect from anywhere" helper (docs/CONNECT.md), an optional module.
//! eefn keeps it running like any module helper; eef and eefn tell it which
//! PCs may use it by running its program's short commands on its data folder.
//! It only carries connections: signing in and permissions stay with eef.
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncWriteExt;

pub const MODULE: &str = "eef.connect";
const LIMIT: Duration = Duration::from_secs(10);

/// The installed helper and the folder it keeps its state in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Helper {
    program: PathBuf,
    data: PathBuf,
}

/// One pairing the helper keeps, named after the invite it came from.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Place {
    pub name: String,
    /// `host` on the coordinator's PC, `guest` on a joining one.
    pub role: String,
    pub id: Option<String>,
    /// None once confirmed.
    pub expires_ms: Option<u64>,
}

impl Helper {
    /// The helper of the eef node with this configuration, when its module is
    /// installed and enabled.
    pub fn installed(config: &Path) -> Option<Self> {
        let wanted = crate::module_services::wanted(config).remove(MODULE)?;
        Some(Self {
            program: crate::module_services::program(&wanted.root, &wanted.service)?,
            data: crate::module_services::data_dir(config, MODULE),
        })
    }

    /// The helper of the eef node on this PC, for the coordinator beside it.
    pub fn on_this_pc() -> Option<Self> {
        let bytes = std::fs::read(crate::local_commands::node_advertisement_path()?).ok()?;
        let value: Value = serde_json::from_slice(&bytes).ok()?;
        if value["schema_version"] != 1 {
            return None;
        }
        Self::installed(Path::new(value["config"].as_str()?))
    }

    /// Runs one short command. `input` goes to standard input, so a key never
    /// shows up in a list of running programs.
    async fn run(&self, command: &str, args: &[&str], input: Option<&str>) -> Result<Vec<u8>> {
        std::fs::create_dir_all(&self.data)?;
        let mut process = tokio::process::Command::new(&self.program);
        process
            .arg(command)
            .arg("--data")
            .arg(&self.data)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        process.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        let work = async {
            let mut child = process.spawn()?;
            let mut stdin = child.stdin.take().context("no standard input")?;
            stdin
                .write_all(input.unwrap_or_default().as_bytes())
                .await?;
            drop(stdin);
            anyhow::Ok(child.wait_with_output().await?)
        };
        let output = tokio::time::timeout(LIMIT, work)
            .await
            .context("the connect helper did not answer")?
            .context("the connect helper could not be run")?;
        if !output.status.success() {
            let detail = String::from_utf8_lossy(&output.stderr);
            bail!(
                "connect helper {command}: {}",
                detail
                    .lines()
                    .next()
                    .unwrap_or("failed")
                    .chars()
                    .take(200)
                    .collect::<String>()
            )
        }
        Ok(output.stdout)
    }

    /// This PC's public helper key.
    pub async fn id(&self) -> Result<String> {
        let value: Value = serde_json::from_slice(&self.run("id", &[], None).await?)?;
        ensure!(value["version"] == 1, "unsupported connect helper");
        let id = value["id"].as_str().unwrap_or_default();
        ensure!(crate::invites::lower_hex(id), "invalid connect helper key");
        Ok(id.into())
    }

    /// Coordinator: what makes this helper the one its PCs look for. Secret.
    pub async fn export(&self) -> Result<Value> {
        // Its own message could quote a part.
        serde_json::from_slice(&self.run("export", &[], None).await?)
            .map_err(|_| anyhow::anyhow!("the connect helper answered something else"))
    }

    /// Coordinator: let nobody in while it is on. An older helper cannot, and
    /// is left as it is.
    pub async fn pause(&self, on: bool) -> Result<()> {
        let args: &[&str] = if on { &[] } else { &["--off"] };
        match self.run("pause", args, None).await {
            Err(error) if on => Err(error),
            _ => Ok(()),
        }
    }

    /// Become the helper of a coordinator that moves to this PC.
    pub async fn import(&self, moved: &Value) -> Result<()> {
        self.run("import", &[], Some(&moved.to_string())).await?;
        Ok(())
    }

    pub async fn places(&self) -> Result<Vec<Place>> {
        Ok(serde_json::from_slice(&self.run("list", &[], None).await?)?)
    }

    /// Coordinator: let in the one PC that proves it holds this invite.
    pub async fn expect(&self, invite_id: &str, join_key: &str, expires_ms: u64) -> Result<()> {
        let expires = expires_ms.to_string();
        let args = ["--name", invite_id, "--expires-ms", &expires];
        self.run("add", &args, Some(join_key)).await.map(drop)
    }

    /// Joining PC: reach the coordinator whose helper key is `host`, through
    /// `listen` on this PC.
    pub async fn join(
        &self,
        invite_id: &str,
        join_key: &str,
        expires_ms: u64,
        host: &str,
        listen: SocketAddr,
    ) -> Result<()> {
        let (expires, listen) = (expires_ms.to_string(), listen.to_string());
        let args = [
            "--name",
            invite_id,
            "--expires-ms",
            &expires,
            "--join",
            host,
            "--listen",
            &listen,
        ];
        self.run("add", &args, Some(join_key)).await.map(drop)
    }

    /// Keep a pairing for good. `id` is the other PC's helper key, which eef
    /// learned inside its own pinned connection.
    pub async fn confirm(&self, invite_id: &str, id: Option<&str>) -> Result<()> {
        let args = match id {
            Some(id) => vec!["--id", id, invite_id],
            None => vec![invite_id],
        };
        self.run("confirm", &args, None).await.map(drop)
    }

    /// The same for an invite that lets in several PCs: the pairing moves to
    /// `name` with the secret `pair_key`, and the invite's own is free again.
    pub async fn confirm_own(
        &self,
        invite_id: &str,
        id: &str,
        name: &str,
        pair_key: &str,
    ) -> Result<()> {
        let args = ["--id", id, "--own", name, invite_id];
        self.run("confirm", &args, Some(pair_key)).await.map(drop)
    }

    pub async fn remove(&self, invite_id: &str) -> Result<()> {
        self.run("remove", &[invite_id], None).await.map(drop)
    }

    /// Coordinator: the port on this PC its helper passes connections to.
    pub async fn target(&self, address: SocketAddr) -> Result<()> {
        self.run("target", &[&address.to_string()], None)
            .await
            .map(drop)
    }

    /// Coordinator: tell the helper that eef holds that port, for as long as
    /// the file is kept. The lock ends with this program however it ends, so
    /// the helper never passes a PC on to whichever program gets the port next.
    pub fn hold_target(&self) -> Result<std::fs::File> {
        std::fs::create_dir_all(&self.data)?;
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.data.join("target.lock"))?;
        // The helper takes the lock for a moment when it looks.
        for _ in 0..20 {
            if fs2::FileExt::try_lock_exclusive(&file).is_ok() {
                return Ok(file);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        bail!("another eef on this PC already uses the connect helper")
    }
}

/// What a coordinator puts in an invite's `connect` part.
pub fn invite_settings(id: &str) -> Value {
    json!({"version":1,"id":id})
}

/// The coordinator's helper key from an invite. None when the invite has no
/// part this version understands; its addresses still work.
pub fn invited_by(connect: Option<&Value>) -> Option<String> {
    let connect = connect?;
    let id = connect["id"].as_str()?;
    (connect["version"] == 1 && crate::invites::lower_hex(id)).then(|| id.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_known_version_with_a_real_key_is_used() {
        let id = "ab".repeat(32);
        assert_eq!(invited_by(Some(&invite_settings(&id))), Some(id.clone()));
        for other in [
            json!({"version":2,"id":id}),
            json!({"version":1,"id":"--help"}),
            json!({"version":1}),
        ] {
            assert_eq!(invited_by(Some(&other)), None);
        }
        assert_eq!(invited_by(None), None);
    }
}
