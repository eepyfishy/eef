//! Work a module on one of the owner's own eef nodes asks for
//! (docs/MODULE-LINK.md). It becomes a proposed job graph, which only the
//! owner's approval starts: no role or standing grant says yes to it.
use crate::job_graph::{Asked, GraphRecord, GraphSpec, PartSpec, PartStatus};
use anyhow::{Context, Result, bail, ensure};
use eefn::module_work::{Ask, MAX_RESULT_BYTES, MAX_WAITING, Proposal};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

/// The graph of one job. It comes from the node that asks and the module on
/// it, so nobody can name, read or withdraw another one's job.
fn graph_id(node: &str, module: &str, job: &str) -> String {
    let digest = Sha256::digest(json!([node, module, job]).to_string());
    let digest = format!("{digest:x}");
    format!("module-{}", &digest[..40])
}

fn check(module: &str, job: &str) -> Result<()> {
    ensure!(
        eefn::modules::valid_module_id(module) && uuid::Uuid::parse_str(job).is_ok(),
        "not a module's job"
    );
    Ok(())
}

fn spec(proposal: Proposal, own: impl Fn(&str) -> bool) -> Result<GraphSpec> {
    proposal.validate()?;
    let mut parts = vec![];
    for part in proposal.parts {
        ensure!(
            own(&part.node),
            "a module asks for work only on the owner's own eef nodes"
        );
        let part: PartSpec = serde_json::from_value(json!({
            "part_id": part.part, "node_id": part.node, "capability": part.capability,
            "action": part.action, "params": part.params, "depends_on": part.after,
            "max_result_bytes": MAX_RESULT_BYTES}))?;
        parts.push(part);
    }
    let spec = GraphSpec { parts };
    spec.validate()?;
    Ok(spec)
}

fn stands(store: &crate::jobs::JobStore, graph: &GraphRecord) -> Result<Value> {
    use crate::job_graph::GraphStatus as S;
    let state = match graph.status {
        S::Proposed => "waiting",
        status => status.as_str(),
    };
    if matches!(graph.status, S::Proposed | S::Running) {
        return Ok(json!({"state": state}));
    }
    let mut parts = vec![];
    for part in &graph.spec.parts {
        let id = &part.part_id;
        let now = graph.parts.get(id).context("a part is missing")?;
        let mut shown = json!({"part": id, "state": now.status.as_str()});
        if let Some(refusal) = &now.refusal {
            shown["error"] = json!(refusal);
        } else if now.attempts > 0
            && let Some(report) = store.graph_part_report(&graph.graph_id, id, now.attempts)?
        {
            if now.status == PartStatus::Succeeded {
                shown["data"] = report["data"].clone();
            } else {
                shown["error"] = report["error_code"].clone();
            }
        }
        parts.push(shown);
    }
    Ok(json!({"state": state, "parts": parts}))
}

/// What `node`, one of the owner's own, asks for one of its modules.
pub(crate) fn answer(
    store: &crate::jobs::JobStore,
    node: &str,
    ask: Ask,
    own: impl Fn(&str) -> bool,
    now_ms: u64,
) -> Result<Value> {
    match ask {
        Ask::Propose {
            module,
            job,
            proposal,
        } => {
            check(&module, &job)?;
            let id = graph_id(node, &module, &job);
            let asked = Asked {
                node_id: node.to_owned(),
                module_id: module,
                title: proposal.title.clone(),
                why: proposal.why.clone(),
            };
            let spec = spec(proposal, own)?;
            store.graph_propose_asked(&id, &spec, &asked, MAX_WAITING, now_ms)?;
            Ok(json!({"state": "waiting"}))
        }
        Ask::Look { module, jobs } => {
            ensure!(jobs.len() <= 256, "too many jobs at once");
            let mut found = Map::new();
            for job in jobs {
                check(&module, &job)?;
                let now = match store.graph_read(&graph_id(node, &module, &job))? {
                    Some(graph) => stands(store, &graph)?,
                    None => Value::Null,
                };
                found.insert(job, now);
            }
            Ok(json!({"jobs": found}))
        }
        Ask::Withdraw { module, job } => {
            check(&module, &job)?;
            let id = graph_id(node, &module, &job);
            if store.graph_read(&id)?.is_none() {
                bail!("no such job")
            }
            store.graph_withdraw(&id)?;
            Ok(json!({}))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::JobStore;

    const HERE: &str = "device-11111111-1111-4111-8111-111111111111";
    const LENT: &str = "device-22222222-2222-4222-8222-222222222222";

    fn propose(job: &str, node: &str) -> Ask {
        serde_json::from_value(json!({"operation": "propose", "module": "someone.eve",
            "job": job, "proposal": {"title": "Look at the PC", "why": "You asked how it is",
            "parts": [{"part": "look", "node": node, "capability": "system.info",
                "action": "run"}]}}))
        .unwrap()
    }
    fn look(module: &str, job: &str) -> Ask {
        Ask::Look {
            module: module.into(),
            jobs: vec![job.into()],
        }
    }
    fn job() -> String {
        uuid::Uuid::new_v4().to_string()
    }

    #[test]
    fn a_modules_job_waits_for_the_owner_and_only_it_can_look() {
        let store = JobStore::in_memory().unwrap();
        let own = |id: &str| id == HERE;
        let say = |node: &str, ask: Ask| answer(&store, node, ask, own, 1);
        let one = job();
        assert!(say(HERE, propose(&one, LENT)).is_err(), "a borrowed node");
        say(HERE, propose(&one, HERE)).unwrap();
        let state = |node: &str, module: &str| {
            say(node, look(module, &one)).unwrap()["jobs"][&one]["state"].clone()
        };
        assert_eq!(state(HERE, "someone.eve"), "waiting");
        assert_eq!(state(HERE, "someone.else"), Value::Null);
        assert_eq!(state(LENT, "someone.eve"), Value::Null);
        assert!(
            say(
                LENT,
                Ask::Withdraw {
                    module: "someone.eve".into(),
                    job: one.clone()
                }
            )
            .is_err()
        );
        let graph = store.graph_list(5).unwrap().remove(0);
        let asked = graph.asked.unwrap();
        assert_eq!(
            [&*asked.node_id, &*asked.module_id, &*asked.title],
            [HERE, "someone.eve", "Look at the PC"]
        );
        // The owner's no takes it away, with what it said.
        store.graph_withdraw(&graph.graph_id).unwrap();
        assert_eq!(state(HERE, "someone.eve"), Value::Null);
        assert!(store.graph_list(5).unwrap().is_empty());
    }

    #[test]
    fn only_a_few_jobs_of_one_module_wait_at_once() {
        let store = JobStore::in_memory().unwrap();
        let mut last = String::new();
        for _ in 0..MAX_WAITING {
            last = job();
            answer(&store, HERE, propose(&last, HERE), |_| true, 1).unwrap();
        }
        assert!(answer(&store, HERE, propose(&job(), HERE), |_| true, 1).is_err());
        store
            .graph_approve(&graph_id(HERE, "someone.eve", &last), "yes", 2)
            .unwrap();
        answer(&store, HERE, propose(&job(), HERE), |_| true, 3).unwrap();
        let now = answer(&store, HERE, look("someone.eve", &last), |_| true, 3).unwrap();
        assert_eq!(now["jobs"][&last], json!({"state": "running"}));
    }
}
