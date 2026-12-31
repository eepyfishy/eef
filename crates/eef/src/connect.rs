//! Keeps the "connect from anywhere" helper (docs/CONNECT.md) in step with
//! this coordinator's invites. The helper is the `eef.connect` module of the
//! eef node on the same PC; without it nothing here runs or listens.
use crate::invites::{Invite, Joined, State};
use anyhow::Result;
use eefn::connect_helper::Helper;
use std::collections::BTreeMap;
use std::fs::File;
use std::net::SocketAddr;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};
use tokio::task::JoinHandle;

const EVERY: Duration = Duration::from_secs(2);
const RETRY: Duration = Duration::from_secs(30);
/// How often an open invite for several PCs is looked after.
const LOOK: Duration = Duration::from_secs(60);
/// A PC that found the way with such an invite but has not joined within this
/// time makes room for the next. eefn itself gives up after three minutes.
const ROOM: Duration = Duration::from_secs(210);

/// How the helper should treat one invite.
#[derive(Clone, PartialEq, Eq)]
enum Want {
    /// Open: let in the PC that proves it holds the invite.
    Expect { join_key: String, expires_ms: u64 },
    /// Used: keep the PC with this helper key.
    Keep { id: String },
    /// The same for one of several PCs, with a place and secret of its own.
    KeepOwn {
        id: String,
        invite: String,
        pair_key: String,
    },
}

fn wants(
    invites: &[Invite],
    join_keys: Vec<(String, String)>,
    joined: Vec<Joined>,
) -> BTreeMap<String, Want> {
    let mut join_keys: BTreeMap<_, _> = join_keys.into_iter().collect();
    invites
        .iter()
        .filter_map(|invite| {
            let want = match invite.state {
                State::Open => Want::Expect {
                    join_key: join_keys.remove(&invite.invite_id)?,
                    expires_ms: invite.expires_ms,
                },
                State::Used => Want::Keep {
                    id: invite.connect_key.clone()?,
                },
                State::Cancelled | State::Expired => return None,
            };
            Some((invite.invite_id.clone(), want))
        })
        .chain(joined.into_iter().map(|pc| {
            let want = Want::KeepOwn {
                id: pc.connect_key,
                invite: pc.invite_id,
                pair_key: pc.pair_key,
            };
            (pc.place, want)
        }))
        .collect()
}

/// Whether a place in the helper came from this invite, for one PC or several.
fn from_invite(place: &str, invite: &str) -> bool {
    place
        .strip_prefix(invite)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
}

/// PCs waiting in the place of an invite for several, and since when.
type Waiting = BTreeMap<String, (String, Instant)>;

/// Bring the helper to what the invites say. Places this coordinator did not
/// make are left alone. One failure does not hold up the rest.
async fn apply(
    helper: &Helper,
    target: Option<SocketAddr>,
    invites: &[Invite],
    wants: &BTreeMap<String, Want>,
    waiting: &mut Waiting,
    mut held: Option<File>,
) -> (Result<()>, Option<File>) {
    let mut result = Ok(());
    if let (Some(target), None) = (target, &held) {
        let took = async {
            // Another eef may hold it, whose port must stay as it is. The lock
            // is let go while the port changes, so the old one is never used.
            drop(hold(helper).await?);
            helper.target(target).await?;
            hold(helper).await
        };
        match took.await {
            Ok(file) => held = Some(file),
            Err(error) => result = Err(error),
        }
    }
    (
        places(helper, invites, wants, waiting).await.and(result),
        held,
    )
}

async fn hold(helper: &Helper) -> Result<File> {
    let helper = helper.clone();
    tokio::task::spawn_blocking(move || helper.hold_target()).await?
}

async fn places(
    helper: &Helper,
    invites: &[Invite],
    wants: &BTreeMap<String, Want>,
    waiting: &mut Waiting,
) -> Result<()> {
    let mut failed = None;
    let mut places = helper.places().await?;
    let mut note = |result: Result<()>| {
        if let Err(error) = result {
            failed = Some(error);
        }
    };
    // First what frees an invite's place, then the rest as it is after that.
    let mut moved = false;
    for (name, want) in wants {
        if let Want::KeepOwn {
            id,
            invite,
            pair_key,
        } = want
            && !places.iter().any(|place| place.name == *name)
        {
            moved = true;
            let through_it = places
                .iter()
                .any(|place| place.name == *invite && place.id.as_ref() == Some(id));
            if through_it {
                note(helper.confirm_own(invite, id, name, pair_key).await);
            } else {
                // It joined through an ordinary address, or a new helper.
                let soon = eefn::protocol::now_ms() + 600_000;
                let made = match helper.expect(name, pair_key, soon).await {
                    Ok(()) => helper.confirm(name, Some(id)).await,
                    failed => failed,
                };
                note(made);
            }
        }
    }
    let several = |id: &str| {
        invites
            .iter()
            .any(|invite| invite.invite_id == id && invite.several())
    };
    if moved {
        places = helper.places().await?;
    }
    waiting.retain(|name, (id, _)| {
        places
            .iter()
            .any(|place| place.name == *name && place.id.as_ref() == Some(id))
    });
    for place in &places {
        if let (Some(id), Some(Want::Expect { .. })) = (&place.id, wants.get(&place.name))
            && several(&place.name)
        {
            let (_, since) = waiting
                .entry(place.name.clone())
                .or_insert_with(|| (id.clone(), Instant::now()));
            if since.elapsed() >= ROOM {
                waiting.remove(&place.name);
                note(helper.remove(&place.name).await);
                moved = true;
            }
        }
    }
    if moved {
        places = helper.places().await?;
    }
    for place in places.iter().filter(|place| place.role == "host") {
        let id = &place.name;
        match wants.get(id) {
            Some(Want::Keep { id: key })
                if place.expires_ms.is_some() || place.id.as_ref() != Some(key) =>
            {
                note(helper.confirm(id, Some(key)).await);
            }
            Some(Want::KeepOwn { id: key, .. }) if place.expires_ms.is_some() => {
                note(helper.confirm(id, Some(key)).await);
            }
            None if invites.iter().any(|i| from_invite(id, &i.invite_id)) => {
                note(helper.remove(id).await);
            }
            _ => {}
        }
    }
    for (id, want) in wants {
        if let Want::Expect {
            join_key,
            expires_ms,
        } = want
            && !places.iter().any(|place| place.name == *id)
        {
            note(helper.expect(id, join_key, *expires_ms).await);
        }
    }
    failed.map_or(Ok(()), Err)
}

/// What was last applied, so an unchanged state runs nothing.
struct Applied {
    helper: Helper,
    target: Option<SocketAddr>,
    wants: BTreeMap<String, Want>,
    /// When to repeat it, if part of it failed.
    retry: Option<Instant>,
    waiting: Waiting,
    /// Shows the helper that eef still has `target`.
    _held: Option<File>,
}

async fn sync(
    runtime: &crate::Runtime,
    applied: &mut Option<Applied>,
    paused: &mut Option<bool>,
) -> Result<()> {
    let helper = tokio::task::spawn_blocking(Helper::on_this_pc).await?;
    let Some(helper) = helper else {
        *paused = None;
        if applied.take().is_some() {
            runtime.node_server.stop_connect_listener().await;
        }
        return Ok(());
    };
    let invites = runtime.engine.store.invite_list(eefn::protocol::now_ms())?;
    // Two helpers with one key must not run at once (crate::transfer).
    let away = runtime.transfer.moved_away();
    if *paused != Some(away) {
        helper.pause(away).await?;
        *paused = Some(away);
    }
    if away {
        applied.take();
        runtime.node_server.stop_connect_listener().await;
        return Ok(());
    }
    let mut wants = wants(
        &invites,
        runtime.invite_join_keys()?,
        runtime.invite_joined()?,
    );
    for place in runtime.transfer.places() {
        wants
            .entry(place.name)
            .or_insert(Want::Keep { id: place.id });
    }
    let target = if wants.is_empty() {
        None
    } else {
        Some(runtime.node_server.start_connect_listener().await?)
    };
    if applied.as_ref().is_some_and(|last| {
        last.helper == helper
            && last.target == target
            && last.wants == wants
            && last.retry.is_none_or(|at| Instant::now() < at)
    }) {
        return Ok(());
    }
    // Keep holding an unchanged port; a new one is held once the helper has it.
    let (held, mut waiting) = applied
        .take()
        .filter(|last| last.helper == helper && last.target == target)
        .map(|last| (last._held, last.waiting))
        .unwrap_or_default();
    if target.is_none() {
        runtime.node_server.stop_connect_listener().await;
    }
    let (result, held) = apply(&helper, target, &invites, &wants, &mut waiting, held).await;
    let retry = result.err().map(|error| {
        tracing::warn!(
            error = format!("{error:#}"),
            "the connect helper is not up to date; trying again"
        );
        Instant::now() + RETRY
    });
    let look_after = invites.iter().any(|invite| {
        invite.several() && matches!(wants.get(&invite.invite_id), Some(Want::Expect { .. }))
    });
    let retry = retry.or_else(|| look_after.then(|| Instant::now() + LOOK));
    *applied = Some(Applied {
        helper,
        target,
        wants,
        retry,
        waiting,
        _held: held,
    });
    Ok(())
}

pub(crate) fn start(runtime: &Arc<crate::Runtime>) -> JoinHandle<()> {
    let runtime: Weak<crate::Runtime> = Arc::downgrade(runtime);
    tokio::spawn(async move {
        let mut applied = None;
        let mut paused = None;
        loop {
            let Some(current) = runtime.upgrade() else {
                return;
            };
            let result = sync(&current, &mut applied, &mut paused).await;
            drop(current);
            let pause = match result {
                Ok(()) => EVERY,
                Err(error) => {
                    tracing::warn!(
                        error = format!("{error:#}"),
                        "the connect helper is not up to date; trying again"
                    );
                    RETRY
                }
            };
            tokio::time::sleep(pause).await;
        }
    })
}
