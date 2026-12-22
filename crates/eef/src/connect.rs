//! Keeps the "connect from anywhere" helper (docs/CONNECT.md) in step with
//! this coordinator's invites. The helper is the `eef.connect` module of the
//! eef node on the same PC; without it nothing here runs or listens.
use crate::invites::{Invite, State};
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

/// How the helper should treat one invite.
#[derive(Clone, PartialEq, Eq)]
enum Want {
    /// Open: let in the PC that proves it holds the invite.
    Expect { join_key: String, expires_ms: u64 },
    /// Used: keep the PC with this helper key.
    Keep { id: String },
}

fn wants(invites: &[Invite], join_keys: Vec<(String, String)>) -> BTreeMap<String, Want> {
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
        .collect()
}

/// Bring the helper to what the invites say. Places this coordinator did not
/// make are left alone. One failure does not hold up the rest.
async fn apply(
    helper: &Helper,
    target: Option<SocketAddr>,
    invites: &[Invite],
    wants: &BTreeMap<String, Want>,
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
    (places(helper, invites, wants).await.and(result), held)
}

async fn hold(helper: &Helper) -> Result<File> {
    let helper = helper.clone();
    tokio::task::spawn_blocking(move || helper.hold_target()).await?
}

async fn places(helper: &Helper, invites: &[Invite], wants: &BTreeMap<String, Want>) -> Result<()> {
    let mut failed = None;
    let places = helper.places().await?;
    let mut note = |result: Result<()>| {
        if let Err(error) = result {
            failed = Some(error);
        }
    };
    for place in places.iter().filter(|place| place.role == "host") {
        let id = &place.name;
        match wants.get(id) {
            Some(Want::Keep { id: key })
                if place.expires_ms.is_some() || place.id.as_ref() != Some(key) =>
            {
                note(helper.confirm(id, Some(key)).await);
            }
            None if invites.iter().any(|invite| invite.invite_id == *id) => {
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
    /// Shows the helper that eef still has `target`.
    _held: Option<File>,
}

async fn sync(runtime: &crate::Runtime, applied: &mut Option<Applied>) -> Result<()> {
    let helper = tokio::task::spawn_blocking(Helper::on_this_pc).await?;
    let Some(helper) = helper else {
        if applied.take().is_some() {
            runtime.node_server.stop_connect_listener().await;
        }
        return Ok(());
    };
    let invites = runtime.engine.store.invite_list(eefn::protocol::now_ms())?;
    let wants = wants(&invites, runtime.invite_join_keys()?);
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
    let held = applied
        .take()
        .filter(|last| last.helper == helper && last.target == target)
        .and_then(|last| last._held);
    if target.is_none() {
        runtime.node_server.stop_connect_listener().await;
    }
    let (result, held) = apply(&helper, target, &invites, &wants, held).await;
    let retry = result.err().map(|error| {
        tracing::warn!(
            error = format!("{error:#}"),
            "the connect helper is not up to date; trying again"
        );
        Instant::now() + RETRY
    });
    *applied = Some(Applied {
        helper,
        target,
        wants,
        retry,
        _held: held,
    });
    Ok(())
}

pub(crate) fn start(runtime: &Arc<crate::Runtime>) -> JoinHandle<()> {
    let runtime: Weak<crate::Runtime> = Arc::downgrade(runtime);
    tokio::spawn(async move {
        let mut applied = None;
        loop {
            let Some(current) = runtime.upgrade() else {
                return;
            };
            let result = sync(&current, &mut applied).await;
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
