//! `schedule_jobs`: one blocking call over the core's typed scheduling operation. Experimental. IDs are GDScript
//! integers, so only non-negative ones are accepted and every one goes back unchanged. No resume, no deadline.

use super::{
    boolean, count, entries, get, integer, invalid, natural, put, refuse, required, reserve, string, text, Refusal,
};
use blackaxiom_oracle_utilities_core::schedule::report::{schedule, Solver, IMPLEMENTATION, OPERATION, SCHEMA_VERSION};
use blackaxiom_oracle_utilities_core::schedule::{
    Demand, Gauge, Halt, Interval, Job, JobId, JobIntervals, Preemption, Resource, ResourceId, Schedule, Span, Timetable,
    Witness, WORK_UNIT,
};
use blackaxiom_oracle_utilities_core::{ErrorCode, Guarantee, Outcome, Run, Selection, StopReason, WorkBudget};
use godot::prelude::*;
use std::mem::size_of;

fn dictionary(v: &Variant, field: &str) -> Result<VarDictionary, Refusal> {
    if v.get_type() == VariantType::DICTIONARY { Ok(v.to::<VarDictionary>()) } else { Err(invalid(field, "must be a Dictionary")) }
}

/// The array under `key`, empty when absent.
fn list(entries: &[(&'static str, Variant)], key: &str, field: &str) -> Result<AnyArray, Refusal> {
    match get(entries, key) {
        None => Ok(VarArray::new().to_variant().to::<AnyArray>()),
        Some(v) if v.get_type() == VariantType::ARRAY => Ok(v.to::<AnyArray>()),
        Some(_) => Err(invalid(field, "must be an Array")),
    }
}

fn number(e: &[(&'static str, Variant)], key: &str, field: &str) -> Result<i64, Refusal> {
    integer(required(e, key)?, field)
}

fn id(e: &[(&'static str, Variant)], key: &str, field: &str) -> Result<u64, Refusal> {
    natural(required(e, key)?, field)
}

/// `{horizon: {start, end}, resources: [{id, capacity: [{start, end, capacity}]}], jobs: [{id, release, deadline,
/// duration, demands: [{resource, amount}], predecessors: [id], preemption}]}`. `None` when the copy alone would pass
/// `limit`; rows are counted before they are converted.
fn convert(e: &[(&'static str, Variant)], limit: usize) -> Result<Option<(Schedule, usize)>, Refusal> {
    let horizon = entries(&dictionary(required(e, "horizon")?, "horizon")?, "horizon", &["start", "end"])?;
    let horizon = Interval { start: number(&horizon, "start", "horizon")?, end: number(&horizon, "end", "horizon")? };
    let resource_rows = list(e, "resources", "resources")?;
    let job_rows = list(e, "jobs", "jobs")?;
    let mut bytes = resource_rows.len().saturating_mul(size_of::<Resource>())
        .saturating_add(job_rows.len().saturating_mul(size_of::<Job>()));
    if bytes > limit {
        return Ok(None);
    }

    let mut resources = reserve(resource_rows.len())?;
    for (r, row) in resource_rows.iter_shared().enumerate() {
        let at = format!("resources[{r}]");
        let entry = entries(&dictionary(&row, &at)?, &at, &["id", "capacity"])?;
        let spans = list(&entry, "capacity", &at)?;
        bytes = bytes.saturating_add(spans.len().saturating_mul(size_of::<Span>()));
        if bytes > limit {
            return Ok(None);
        }
        let mut capacity = reserve(spans.len())?;
        for span in spans.iter_shared() {
            let s = entries(&dictionary(&span, &at)?, &at, &["start", "end", "capacity"])?;
            capacity.push(Span { start: number(&s, "start", &at)?, end: number(&s, "end", &at)?, capacity: number(&s, "capacity", &at)? });
        }
        resources.push(Resource { id: ResourceId(id(&entry, "id", &at)?), capacity });
    }

    let mut jobs = reserve(job_rows.len())?;
    for (j, row) in job_rows.iter_shared().enumerate() {
        let at = format!("jobs[{j}]");
        let entry = entries(&dictionary(&row, &at)?, &at, &["id", "release", "deadline", "duration", "demands", "predecessors", "preemption"])?;
        let demand_rows = list(&entry, "demands", &at)?;
        let predecessor_rows = list(&entry, "predecessors", &at)?;
        bytes = bytes
            .saturating_add(demand_rows.len().saturating_mul(size_of::<Demand>()))
            .saturating_add(predecessor_rows.len().saturating_mul(8));
        if bytes > limit {
            return Ok(None);
        }
        let mut demands = reserve(demand_rows.len())?;
        for demand in demand_rows.iter_shared() {
            let d = entries(&dictionary(&demand, &at)?, &at, &["resource", "amount"])?;
            demands.push(Demand { resource: ResourceId(id(&d, "resource", &at)?), amount: number(&d, "amount", &at)? });
        }
        let mut predecessors = reserve(predecessor_rows.len())?;
        for predecessor in predecessor_rows.iter_shared() {
            predecessors.push(JobId(natural(&predecessor, &at)?));
        }
        let preemption = match string(required(&entry, "preemption")?, &at)?.as_str() {
            "allowed" => Preemption::Allowed,
            "forbidden" => Preemption::Forbidden,
            other => return Err(invalid(&at, format!("unknown preemption {other}"))),
        };
        jobs.push(Job {
            id: JobId(id(&entry, "id", &at)?),
            release: number(&entry, "release", &at)?,
            deadline: number(&entry, "deadline", &at)?,
            duration: number(&entry, "duration", &at)?,
            demands,
            predecessors,
            preemption,
        });
    }
    Ok(Some((Schedule { horizon, resources, jobs }, bytes)))
}

/// `[{job, intervals: [{start, end}]}]`.
fn timetable(answer: &Timetable) -> Variant {
    let mut jobs = VarArray::new();
    for job in &answer.jobs {
        let mut intervals = VarArray::new();
        for interval in &job.intervals {
            let mut i = VarDictionary::new();
            put(&mut i, "start", interval.start.to_variant());
            put(&mut i, "end", interval.end.to_variant());
            intervals.push(&i.to_variant());
        }
        let mut d = VarDictionary::new();
        put(&mut d, "job", count(job.job.0));
        put(&mut d, "intervals", intervals.to_variant());
        jobs.push(&d.to_variant());
    }
    jobs.to_variant()
}

fn base(status: &str, revision: u64) -> VarDictionary {
    let mut d = VarDictionary::new();
    put(&mut d, "status", text(status));
    put(&mut d, "operation", text(OPERATION));
    put(&mut d, "implementation", text(IMPLEMENTATION));
    put(&mut d, "experimental", true.to_variant());
    put(&mut d, "schema_version", i64::from(SCHEMA_VERSION).to_variant());
    put(&mut d, "input_revision", count(revision));
    for key in ["stop_reason", "timetable", "incumbent", "objective", "bound", "proof", "witness", "algorithm", "input_digest"] {
        put(&mut d, key, Variant::nil());
    }
    d
}

pub(super) fn run(problem: &VarDictionary, limits: &VarDictionary) -> Result<VarDictionary, Refusal> {
    let l = entries(limits, "limits", &["work", "memory_limit_bytes", "input_revision", "guarantee", "solver", "allow_experimental"])?;
    if !get(&l, "allow_experimental").map_or(Ok(false), |v| boolean(v, "allow_experimental"))? {
        return Err(refuse(ErrorCode::Unsupported, "implementation", "only an experimental implementation exists; set allow_experimental"));
    }
    let work = entries(&dictionary(required(&l, "work")?, "work")?, "work", &["entry"])?;
    let allowed = natural(required(&work, "entry")?, "work")?;
    let limit = usize::try_from(natural(required(&l, "memory_limit_bytes")?, "memory_limit_bytes")?).unwrap_or(usize::MAX);
    let revision = get(&l, "input_revision").map_or(Ok(0), |v| natural(v, "input_revision"))?;
    let guarantee = match string(required(&l, "guarantee")?, "guarantee")?.as_str() {
        "feasible" => Guarantee::Feasible,
        "optimal" => Guarantee::Optimal,
        other => return Err(invalid("guarantee", format!("unknown guarantee {other}"))),
    };
    let solver = get(&l, "solver").map_or(Ok(String::new()), |v| string(v, "solver"))?;
    // The core resolves a name and refuses one it does not serve.
    let selection = if solver.is_empty() {
        Selection::<Solver>::Auto { preferred: Vec::new() }
    } else {
        Selection::Explicit { algorithm: solver, implementation: None, version: None }
    };

    let e = entries(problem, "problem", &["horizon", "resources", "jobs"])?;
    let Some((input, copied)) = convert(&e, limit)? else {
        let mut d = base("stopped", revision);
        put(&mut d, "stop_reason", text(StopReason::MemoryLimit.as_str()));
        return Ok(d);
    };
    let run = Run {
        selection,
        guarantee,
        budget: WorkBudget::single(WORK_UNIT, allowed),
        memory_limit_bytes: (limit - copied) as u64,
        deterministic: true,
        seed: None,
        input_revision: revision,
    };
    let done = schedule(&input, &run, None)
        .map_err(|e| Refusal { code: e.code, field: e.field, message: e.message })?;

    let status = match &done.outcome {
        Outcome::Feasible { .. } => "feasible",
        Outcome::Optimal { .. } => "optimal",
        Outcome::ProvenInfeasible { .. } => "proven_infeasible",
        Outcome::Stopped { .. } => "stopped",
        Outcome::Analysis(()) => {
            return Err(Refusal { code: ErrorCode::BackendFailed, field: None, message: "scheduling returned an analysis".into() })
        }
    };
    let mut d = base(status, revision);
    match &done.outcome {
        Outcome::Feasible { answer, .. } => put(&mut d, "timetable", timetable(answer)),
        Outcome::Optimal { answer, objective, proof } => {
            put(&mut d, "timetable", timetable(answer));
            put(&mut d, "objective", objective.to_variant());
            put(&mut d, "proof", text(proof));
        }
        Outcome::ProvenInfeasible { proof, witness } => {
            put(&mut d, "proof", text(proof));
            put(&mut d, "witness", witness.as_deref().map_or_else(Variant::nil, text));
        }
        Outcome::Stopped { reason, incumbent, bound } => {
            put(&mut d, "stop_reason", text(reason.as_str()));
            if let Some(incumbent) = incumbent {
                put(&mut d, "incumbent", timetable(incumbent));
            }
            if let Some(bound) = bound {
                // The only bound this operation reports is a lower one on the makespan.
                let mut b = VarDictionary::new();
                put(&mut b, "value", bound.value.to_variant());
                put(&mut b, "direction", text("lower"));
                put(&mut b, "units", text(&bound.units));
                put(&mut d, "bound", b.to_variant());
            }
        }
        Outcome::Analysis(()) => {}
    }

    let provenance = &done.provenance;
    put(&mut d, "algorithm", text(&provenance.algorithm));
    put(&mut d, "implementation_version", text(&provenance.implementation_version));
    put(&mut d, "requested_selection", text(&provenance.requested_selection));
    put(&mut d, "configuration", text(&provenance.effective_configuration));
    put(&mut d, "configuration_digest", PackedByteArray::from(&provenance.configuration_digest[..]).to_variant());
    if let Some(digest) = provenance.input_digest {
        put(&mut d, "input_digest", PackedByteArray::from(&digest[..]).to_variant());
    }
    let mut work = VarDictionary::new();
    for (phase, spent) in [("preparation", &done.work.preparation), ("search", &done.work.search), ("validation", &done.work.validation)] {
        let mut units = VarDictionary::new();
        put(&mut units, WORK_UNIT, count(spent.get(WORK_UNIT).copied().unwrap_or(0)));
        put(&mut work, phase, units.to_variant());
    }
    put(&mut d, "work", work.to_variant());
    Ok(d)
}

// Checking a proposed timetable, and the necessary conditions on their own. No solver, so no experimental opt-in.

/// `{work: {entry}, memory_limit_bytes}`.
fn check_limits(limits: &VarDictionary) -> Result<(u64, usize), Refusal> {
    let l = entries(limits, "limits", &["work", "memory_limit_bytes"])?;
    let work = entries(&dictionary(required(&l, "work")?, "work")?, "work", &["entry"])?;
    let memory = usize::try_from(natural(required(&l, "memory_limit_bytes")?, "memory_limit_bytes")?).unwrap_or(usize::MAX);
    Ok((natural(required(&work, "entry")?, "work")?, memory))
}

fn halted(halt: Halt) -> Result<VarDictionary, Refusal> {
    match halt {
        Halt::Error(e) => Err(Refusal { code: e.code, field: e.field, message: e.message }),
        Halt::Stopped(reason) => {
            let mut d = VarDictionary::new();
            put(&mut d, "status", text("stopped"));
            put(&mut d, "stop_reason", text(reason.as_str()));
            Ok(d)
        }
    }
}

/// `[{job, intervals: [{start, end}]}]`, as `schedule_jobs` returns it. `None` past `limit`.
fn proposal(rows: &AnyArray, limit: usize) -> Result<Option<(Timetable, usize)>, Refusal> {
    let mut bytes = rows.len().saturating_mul(size_of::<JobIntervals>());
    if bytes > limit {
        return Ok(None);
    }
    let mut jobs = reserve(rows.len())?;
    for row in rows.iter_shared() {
        let entry = entries(&dictionary(&row, "timetable")?, "timetable", &["job", "intervals"])?;
        let spans = list(&entry, "intervals", "timetable")?;
        bytes = bytes.saturating_add(spans.len().saturating_mul(size_of::<Interval>()));
        if bytes > limit {
            return Ok(None);
        }
        let mut intervals = reserve(spans.len())?;
        for span in spans.iter_shared() {
            let s = entries(&dictionary(&span, "timetable")?, "timetable", &["start", "end"])?;
            intervals.push(Interval { start: number(&s, "start", "timetable")?, end: number(&s, "end", "timetable")? });
        }
        jobs.push(JobIntervals { job: JobId(id(&entry, "job", "timetable")?), intervals });
    }
    Ok(Some((Timetable { jobs }, bytes)))
}

/// Every constraint recomputed: `{status: "valid", makespan, usage}`, `{status: "stopped"}` or a refusal. The makespan
/// is measured, not optimal.
pub(super) fn check(problem: &VarDictionary, timetable_rows: &Variant, limits: &VarDictionary) -> Result<VarDictionary, Refusal> {
    let (allowed, limit) = check_limits(limits)?;
    if timetable_rows.get_type() != VariantType::ARRAY {
        return Err(invalid("timetable", "must be an Array"));
    }
    let e = entries(problem, "problem", &["horizon", "resources", "jobs"])?;
    let over = || halted(Halt::Stopped(StopReason::MemoryLimit));
    let Some((input, copied)) = convert(&e, limit)? else { return over() };
    let Some((answer, proposed)) = proposal(&timetable_rows.to::<AnyArray>(), limit - copied)? else { return over() };
    let mut gauge = Gauge::new(allowed, (limit - copied - proposed) as u64, None);
    let checked = input.validate_bounded(&mut gauge).and_then(|prepared| prepared.check_bounded(&answer, &mut gauge));
    let checked = match checked {
        Err(halt) => return halted(halt),
        Ok(Err(violation)) => {
            let error = violation.to_error();
            return Err(Refusal { code: error.code, field: error.field, message: error.message });
        }
        Ok(Ok(checked)) => checked,
    };
    let mut usage = VarArray::new();
    for resource in &checked.usage {
        let mut levels = VarArray::new();
        for level in &resource.profile {
            let mut l = VarDictionary::new();
            put(&mut l, "start", level.start.to_variant());
            put(&mut l, "end", level.end.to_variant());
            put(&mut l, "amount", level.amount.to_variant());
            levels.push(&l.to_variant());
        }
        let mut d = VarDictionary::new();
        put(&mut d, "resource", count(resource.resource.0));
        put(&mut d, "levels", levels.to_variant());
        usage.push(&d.to_variant());
    }
    let mut d = VarDictionary::new();
    put(&mut d, "status", text("valid"));
    put(&mut d, "stop_reason", Variant::nil());
    put(&mut d, "makespan", checked.makespan.map_or_else(Variant::nil, |m| m.to_variant()));
    put(&mut d, "usage", usage.to_variant());
    Ok(d)
}

/// `{status: "proven_infeasible", kind, witness}`, `{status: "unknown"}` when no necessary condition failed (which says
/// nothing about feasibility), `{status: "stopped"}` or a refusal.
pub(super) fn overload(problem: &VarDictionary, limits: &VarDictionary) -> Result<VarDictionary, Refusal> {
    let (allowed, limit) = check_limits(limits)?;
    let e = entries(problem, "problem", &["horizon", "resources", "jobs"])?;
    let Some((input, copied)) = convert(&e, limit)? else { return halted(Halt::Stopped(StopReason::MemoryLimit)) };
    let mut gauge = Gauge::new(allowed, (limit - copied) as u64, None);
    let found = input.validate_bounded(&mut gauge).and_then(|prepared| prepared.overload_bounded(&mut gauge));
    let found = match found {
        Err(halt) => return halted(halt),
        Ok(found) => found,
    };
    let mut d = VarDictionary::new();
    put(&mut d, "status", text(if found.is_some() { "proven_infeasible" } else { "unknown" }));
    put(&mut d, "stop_reason", Variant::nil());
    let kind = found.as_ref().map(|witness| match witness {
        Witness::Window { .. } => "window",
        Witness::Contiguous { .. } => "contiguous",
        Witness::ResourceTime { .. } => "resource_time",
    });
    put(&mut d, "kind", kind.map_or_else(Variant::nil, text));
    put(&mut d, "witness", found.map_or_else(Variant::nil, |witness| text(&witness.to_string())));
    Ok(d)
}
