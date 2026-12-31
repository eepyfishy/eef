use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use eef_connect::{
    check,
    engine::{self, Engine, Options},
    lookup::Lookup,
    record::Role,
    state::{Peer, Relay, Store},
};
use iroh::EndpointId;
use std::{io::Read, net::SocketAddr, path::PathBuf, time::Duration};

/// How long the helper stays up after the last invite or PC is gone.
const UNUSED: Duration = Duration::from_secs(60);

#[derive(Parser)]
#[command(
    name = "eef-connect",
    version,
    about = "Connects eef PCs that are on different networks"
)]
struct Cli {
    /// Use these lookup nodes instead of the public network (for tests).
    #[arg(long, global = true, hide = true)]
    bootstrap: Vec<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Check whether two PCs can connect. Gives no access to either PC.
    Check {
        #[command(subcommand)]
        side: Side,
    },
    /// Keep connections open for eef.
    Run {
        #[arg(long)]
        data: PathBuf,
        /// Coordinator only: eef's connect port on this PC.
        #[arg(long)]
        target: Option<SocketAddr>,
        /// JSON file with `target` and `relay`, as eefn's module host writes it.
        #[arg(long)]
        settings: Option<PathBuf>,
    },
    /// Show this PC's public key as JSON.
    Id {
        #[arg(long)]
        data: PathBuf,
    },
    /// Add a PC. Reads the 32-byte pair secret as hex from standard input.
    Add {
        #[arg(long)]
        data: PathBuf,
        #[arg(long)]
        name: String,
        /// Key of the coordinator to join. Leave out on the coordinator.
        #[arg(long)]
        join: Option<EndpointId>,
        #[arg(long)]
        expires_ms: u64,
        #[arg(long)]
        address: Vec<SocketAddr>,
        /// Loopback address eefn connects to. Needed when joining.
        #[arg(long)]
        listen: Option<SocketAddr>,
    },
    /// Keep a PC after eef has paired it. Others are dropped when they expire.
    Confirm {
        #[arg(long)]
        data: PathBuf,
        name: String,
        /// The key eef learned while pairing, if it knows it.
        #[arg(long)]
        id: Option<EndpointId>,
        /// Keep it under this name with a secret of its own, read as hex from
        /// standard input. An invite for several PCs then waits for the next.
        #[arg(long)]
        own: Option<String>,
    },
    /// Coordinator only: set eef's connect port on this PC. Applies at once.
    Target {
        #[arg(long)]
        data: PathBuf,
        address: SocketAddr,
    },
    /// Remove a PC and close its connection.
    Remove {
        #[arg(long)]
        data: PathBuf,
        name: String,
    },
    /// List known PCs as JSON, without secrets.
    List {
        #[arg(long)]
        data: PathBuf,
    },
    /// Coordinator only: print this helper's identity and the PCs that joined,
    /// to move them with the coordinator. SECRET: whoever has it can take over.
    Export {
        #[arg(long)]
        data: PathBuf,
    },
    /// Become the helper that `export` described, read from standard input.
    /// What this one knew is replaced.
    Import {
        #[arg(long)]
        data: PathBuf,
    },
    /// Coordinator only: let nobody in, because the coordinator moved away.
    Pause {
        #[arg(long)]
        data: PathBuf,
        #[arg(long)]
        off: bool,
    },
    /// Choose the relay: off, public, or your own relay's https address.
    Relay {
        #[arg(long)]
        data: PathBuf,
        choice: String,
    },
}

#[derive(Subcommand)]
enum Side {
    /// Start a check and print a code for the other PC.
    Start {
        /// Allow iroh's free relays, which see both PCs' IP addresses.
        #[arg(long)]
        public_relay: bool,
        /// Use only this IPv4 address of this PC, for example to leave out a VPN.
        #[arg(long)]
        from: Option<std::net::Ipv4Addr>,
    },
    /// Join a check with the other PC's code.
    Join {
        code: String,
        #[arg(long)]
        public_relay: bool,
        /// Use only this IPv4 address of this PC, for example to leave out a VPN.
        #[arg(long)]
        from: Option<std::net::Ipv4Addr>,
        #[arg(long, default_value_t = 180)]
        seconds: u64,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let lookup = Lookup {
        bootstrap: cli.bootstrap,
    };
    match cli.command {
        Command::Check {
            side: Side::Start { public_relay, from },
        } => {
            eprintln!("Getting ready...");
            check::host(public_relay, from, lookup, |code| {
                println!("{code}");
                eprintln!(
                    "Give this code to the other PC. It works for 20 minutes. Press Ctrl+C to stop."
                );
            })
            .await?;
            println!("Done. The other PC finished its check.");
        }
        Command::Check {
            side:
                Side::Join {
                    code,
                    public_relay,
                    from,
                    seconds,
                },
        } => {
            let result = check::guest(
                &code,
                public_relay,
                from,
                lookup,
                Duration::from_secs(seconds),
            )
            .await?;
            println!("Connected: yes");
            println!(
                "Path: {}",
                serde_json::to_value(result.path)?
                    .as_str()
                    .unwrap_or("unknown")
            );
            println!(
                "Time to connect: {:.1} s",
                result.connected_after.as_secs_f64()
            );
            println!("Ping: {:.1} ms", result.ping.as_secs_f64() * 1000.0);
            println!("Upload: {:.1} Mbit/s", result.upload_mbit);
            println!("Download: {:.1} Mbit/s", result.download_mbit);
        }
        Command::Run {
            data,
            target,
            settings,
        } => {
            let settings = Settings::read(settings.as_deref())?;
            let target = target.or(settings.target);
            let lookup = if settings.bootstrap.is_empty() {
                lookup
            } else {
                Lookup {
                    bootstrap: settings.bootstrap.clone(),
                }
            };
            if let Some(choice) = &settings.relay {
                let relay = parse_relay(choice)?;
                Store::Folder(data.clone()).change(|state| {
                    state.relay = relay;
                    Ok(())
                })?;
            }
            let store = Store::Folder(data);
            // Comes with every eef node, so it sleeps while nobody uses it.
            loop {
                tokio::select! {
                    ready = engine::wait_until_used(&store) => ready?,
                    _ = tokio::signal::ctrl_c() => break,
                }
                let (engine, mut events) = Engine::start(Options {
                    store: store.clone(),
                    target,
                    lookup: lookup.clone(),
                    measure: false,
                    from: None,
                })
                .await?;
                let unused = engine::wait_until_unused(&store, UNUSED);
                let moved = engine::wait_until_moved(&store);
                tokio::pin!(unused, moved);
                let done = loop {
                    tokio::select! {
                        event = events.recv() => match event {
                            Some(event) => println!("{}", serde_json::to_string(&event)?),
                            None => break true,
                        },
                        () = &mut unused => break false,
                        // It starts again with the new key.
                        moved = &mut moved => {
                            moved?;
                            break false;
                        }
                        _ = tokio::signal::ctrl_c() => break true,
                    }
                };
                engine.stop().await;
                if done {
                    break;
                }
            }
        }
        Command::Id { data } => {
            let id = Store::Folder(data).load()?.secret_key().public();
            println!(
                "{}",
                serde_json::json!({ "version": 1, "id": id.to_string() })
            );
        }
        Command::Add {
            data,
            name,
            join,
            expires_ms,
            address,
            listen,
        } => {
            if join.is_some() != listen.is_some() {
                bail!("--join and --listen belong together");
            }
            let peer = Peer {
                name,
                role: if join.is_some() {
                    Role::Guest
                } else {
                    Role::Host
                },
                secret: read_secret()?,
                id: join,
                expires_ms: Some(expires_ms),
                hints: address,
                listen,
            };
            Store::Folder(data).change(|state| {
                let now = eef_connect::now_ms();
                state.peers.retain(|known| known.usable(now));
                state.add(peer)
            })?;
        }
        Command::Target { data, address } => {
            if !address.ip().is_loopback() {
                bail!("the helper only passes traffic to a port on this PC");
            }
            Store::Folder(data).change(|state| {
                state.target = Some(address);
                Ok(())
            })?;
        }
        Command::Confirm {
            data,
            name,
            id,
            own,
        } => {
            let own = own
                .map(|name| anyhow::Ok((name, read_secret()?)))
                .transpose()?;
            Store::Folder(data).change(|state| {
                state.confirm(&name, id, eef_connect::now_ms())?;
                own.map_or(Ok(()), |(new_name, secret)| {
                    state.rekey(&name, &new_name, secret)
                })
            })?;
        }
        Command::Remove { data, name } => Store::Folder(data).change(|state| {
            let before = state.peers.len();
            state.peers.retain(|peer| peer.name != name);
            if state.peers.len() == before {
                bail!("no PC named {name}");
            }
            Ok(())
        })?,
        Command::List { data } => {
            let peers: Vec<_> = Store::Folder(data)
                .load()?
                .peers
                .iter()
                .map(|peer| {
                    serde_json::json!({
                        "name": peer.name,
                        "role": peer.role,
                        "id": peer.id.map(|id| id.to_string()),
                        "expires_ms": peer.expires_ms,
                        "listen": peer.listen,
                    })
                })
                .collect();
            println!("{}", serde_json::Value::from(peers));
        }
        Command::Pause { data, off } => Store::Folder(data).change(|state| {
            state.paused = !off;
            Ok(())
        })?,
        Command::Export { data } => {
            let state = Store::Folder(data).load()?;
            println!("{}", serde_json::to_string(&state.moved())?);
        }
        Command::Import { data } => {
            let mut text = String::new();
            std::io::Read::read_to_string(
                &mut std::io::Read::take(std::io::stdin(), 1 << 20),
                &mut text,
            )?;
            // Its own message could quote a secret.
            let moved = serde_json::from_str(&text)
                .map_err(|_| anyhow::anyhow!("not what another helper exported"))?;
            Store::Folder(data).change(|state| state.take_over(moved))?;
        }
        Command::Relay { data, choice } => {
            let relay = parse_relay(&choice)?;
            Store::Folder(data).change(|state| {
                state.relay = relay;
                Ok(())
            })?;
            eprintln!("Restart the helper to use this choice.");
        }
    }
    Ok(())
}

/// Settings the person at this PC gives the module.
#[derive(Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    target: Option<SocketAddr>,
    relay: Option<String>,
    /// Lookup nodes to use instead of the public network.
    #[serde(default)]
    bootstrap: Vec<String>,
}

impl Settings {
    fn read(path: Option<&std::path::Path>) -> Result<Self> {
        match path.map(std::fs::read) {
            None => Ok(Self::default()),
            Some(Err(error)) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Some(bytes) => serde_json::from_slice(&bytes.context("could not read the settings")?)
                .context("the settings are not valid"),
        }
    }
}

fn parse_relay(choice: &str) -> Result<Relay> {
    Ok(match choice {
        "off" => Relay::Off,
        "public" => Relay::Public,
        url if url.starts_with("https://") => {
            url.parse::<iroh::RelayUrl>()
                .context("not a relay address")?;
            Relay::Custom(url.into())
        }
        _ => bail!("choose off, public, or an https address"),
    })
}

fn read_secret() -> Result<[u8; 32]> {
    let mut text = zeroize::Zeroizing::new(String::new());
    std::io::stdin().take(256).read_to_string(&mut text)?;
    let text = text.trim();
    if text.len() != 64 || !text.is_ascii() {
        bail!("expected 64 hex digits on standard input");
    }
    let mut secret = [0; 32];
    for (byte, pair) in secret.iter_mut().zip(text.as_bytes().chunks(2)) {
        *byte =
            u8::from_str_radix(std::str::from_utf8(pair)?, 16).context("expected hex digits")?;
    }
    Ok(secret)
}
