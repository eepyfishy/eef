//! Interpreter cancellation uses the existing exact-grant stop contract.
use super::*;

fn retained(connection: &Connection, id: &str, binding: &str) -> Result<Record> {
    eefn::interpreter_policy::uuid(id)?;
    eefn::request_interpretation::digest(binding)?;
    let record = snapshot(connection)?
        .0
        .into_iter()
        .find(|r| r.id() == id)
        .context("Interpreter attempt unavailable")?;
    if record.binding_sha256 != binding {
        bail!("Interpreter continuation binding changed")
    }
    Ok(record)
}
fn increment(record: &mut Record) -> Result<()> {
    record.revision = record
        .revision
        .checked_add(1)
        .context("Interpreter revision overflow")?;
    Ok(())
}

impl JobStore {
    pub(crate) fn commit_interpreter_result(
        &self,
        reserved: &Reserved,
        permit: &Permit,
        runtime: &str,
        pin: &PolicyPin,
        completed: &Record,
        edit: impl FnOnce(&mut Plan) -> Result<bool>,
        fence: &dyn Fn(&mut dyn FnMut() -> Result<()>) -> Result<()>,
    ) -> Result<Plan> {
        // The source write happens inside `fence`; a refusal there leaves the
        // journal unchanged.
        self.edit_with_precondition_fenced(
            &reserved.record.binding.grant.job_id,
            "Interpreter result checkpoint; no execution authorized",
            None,
            matches!(
                reserved.record.task()?.snapshot.source,
                Source::Initial { .. }
            ),
            false,
            |connection, plan| {
                let record = retained(connection, reserved.id(), &reserved.record.binding_sha256)?;
                let report = record
                    .report
                    .as_ref()
                    .context("Interpreter result unavailable")?;
                if record.phase != Phase::Final
                    || record.stop.is_some()
                    || record.binding.runtime_id != runtime
                    || Instant::now() >= reserved.deadline
                    || !report.success
                    || report.state != ReceiptState::Completed
                    || !report.confirms(&record.binding.grant)
                    || json!(record) != json!(completed)
                {
                    bail!("Interpreter completion is no longer applicable")
                }
                current_participants(&record, permit)?;
                current_policy(connection, &record, pin, permit)?;
                source_matches(plan, &record, true)
            },
            edit,
            || Ok(()),
            |write: &mut dyn FnMut() -> Result<()>| fence(write),
        )
    }
    #[cfg(test)]
    pub(crate) fn interpreter_continuation_current(
        &self,
        reserved: &Reserved,
        permit: &Permit,
        runtime: &str,
        pin: &PolicyPin,
    ) -> Result<Record> {
        self.interpreter_continuation_current_at(
            reserved.id(),
            &reserved.record.binding_sha256,
            reserved.deadline,
            permit,
            runtime,
            pin,
            &|| true,
        )
    }
    /// The same currency check by the continuation's identity, so it can run
    /// on a native reader while the async owner keeps its continuation.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn interpreter_continuation_current_at(
        &self,
        id: &str,
        binding: &str,
        deadline: Instant,
        permit: &Permit,
        runtime: &str,
        pin: &PolicyPin,
        current: &dyn Fn() -> bool,
    ) -> Result<Record> {
        let connection = self.connection.lock().expect("job journal");
        // Rechecked once the journal is held: an abandoned read runs no query.
        ensure!(
            current(),
            "Interpreter currency read abandoned before its query"
        );
        let record = retained(&connection, id, binding)?;
        // Final failure is an observable outcome, never a new continuation or a
        // successful completion. Keep checking policy, participants and source.
        let final_observation = record.phase == Phase::Final && record.report.is_some();
        if !(matches!(record.phase, Phase::DeliveryIntent | Phase::Accepted) || final_observation)
            || record.stop.is_some()
            || record.binding.runtime_id != runtime
            || Instant::now() >= deadline
        {
            bail!("Interpreter continuation is no longer current")
        }
        current_participants(&record, permit)?;
        current_policy(&connection, &record, pin, permit)?;
        source_matches(
            &read(&connection, &record.binding.grant.job_id)?,
            &record,
            true,
        )?;
        Ok(record)
    }
    /// Retire only the exact in-process continuation. No report, fresh grant or
    /// proof of external stop is invented when a future is dropped.
    pub(crate) fn retire_interpreter_continuation(
        &self,
        id: &str,
        binding: &str,
    ) -> Result<Record> {
        let mut connection = self.connection.lock().expect("job journal");
        let transaction =
            connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let old = retained(&transaction, id, binding)?;
        let mut record = old.clone();
        match record.phase {
            Phase::Reserved => record.phase = Phase::NotSent,
            Phase::DeliveryIntent | Phase::Accepted => record.phase = Phase::Interrupted,
            _ => {}
        }
        if record.phase != old.phase {
            increment(&mut record)?;
            update_record(&transaction, &old, &record)?;
        }
        retire_initial_claim(&transaction, &record)?;
        transaction.commit()?;
        Ok(record)
    }
    /// Marks a never-continued reservation of exactly this task not sent, after
    /// its caller could not observe whether it was saved. Only a `Reserved`
    /// record is changed: nothing else can own a reservation its creator lost.
    pub(crate) fn retire_unconfirmed_reservation(
        &self,
        task: &eefn::interpreter_task::Task,
    ) -> Result<bool> {
        let mut connection = self.connection.lock().expect("job journal");
        let transaction =
            connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let Some(old) = snapshot(&transaction)?.0.into_iter().find(|r| {
            r.phase == Phase::Reserved
                && r.binding.grant.job_id == task.snapshot.job_id
                && r.task().is_ok_and(|t| json!(t) == json!(task))
        }) else {
            return Ok(false);
        };
        let mut record = old.clone();
        record.phase = Phase::NotSent;
        increment(&mut record)?;
        update_record(&transaction, &old, &record)?;
        retire_initial_claim(&transaction, &record)?;
        transaction.commit()?;
        Ok(true)
    }
    /// Save one send intent before the existing gateway's stop_grant call.
    /// Reading/retrying an old intent never returns another send continuation.
    pub(crate) fn interpreter_stop_intent(
        &self,
        id: &str,
        binding: &str,
    ) -> Result<Option<ExecutionGrant>> {
        let mut connection = self.connection.lock().expect("job journal");
        let transaction =
            connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let old = retained(&transaction, id, binding)?;
        if old.stop.is_some() || !old.holds_slot() {
            return Ok(None);
        }
        let mut record = old.clone();
        if record.phase == Phase::Reserved {
            record.phase = Phase::NotSent;
            increment(&mut record)?;
            update_record(&transaction, &old, &record)?;
            retire_initial_claim(&transaction, &record)?;
            transaction.commit()?;
            return Ok(None);
        }
        let at = eefn::protocol::now_ms().max(
            record
                .delivery_at_ms
                .context("Missing interpreter delivery time")?,
        );
        record.stop = Some(crate::execution_stop::Delivery {
            send_attempted_at_ms: at,
            report: None,
            outcome_unknown: true,
        });
        increment(&mut record)?;
        update_record(&transaction, &old, &record)?;
        transaction.commit()?;
        Ok(Some(record.binding.grant))
    }
    pub(crate) fn interpreter_stop_observed(
        &self,
        id: &str,
        binding: &str,
        report: eefn::grants::stop::Report,
    ) -> Result<Record> {
        let connection = self.connection.lock().expect("job journal");
        let old = retained(&connection, id, binding)?;
        if !report.confirms(&old.binding.grant) {
            bail!("Interpreter stop report differs from the original grant")
        }
        let previous = old
            .stop
            .as_ref()
            .context("Interpreter stop has no saved send intent")?;
        if let Some(saved) = &previous.report {
            if saved != &report {
                bail!("Interpreter stop report conflicts with retained evidence")
            }
            return Ok(old);
        }
        let mut record = old.clone();
        let stop = record.stop.as_mut().expect("retained intent");
        stop.report = Some(report);
        stop.outcome_unknown = false;
        increment(&mut record)?;
        update_record(&connection, &old, &record)?;
        Ok(record)
    }
}
