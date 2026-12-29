//! Typed ORACLE utilities for GDScript, over the standalone utility core only. This file imports neither NEXUS nor
//! the host library, so the standalone package in `utilities/` compiles it as it is.
//!
//! Assignment over the core's experimental owned handle, planning (`utilities_planning.rs`), table search
//! (`utilities_search.rs`), scheduling (`utilities_schedule.rs`) and validation of proposed layouts and values
//! (`utilities_validate.rs`). The `Run`/`assign` provider path is separate, and
//! `BlackAxiomOracle.assign` (the constraint solver) is a different, unchanged call.

use blackaxiom_oracle_utilities_core::assignment::{
    canonical_algorithm, Assignment, Edge, EdgeId, LeftId, Policy, RightId, IMPLEMENTATION, OPERATION, SCHEMA_VERSION,
};
use blackaxiom_oracle_utilities_core::assignment_bounded::{
    HandleError, HandleResult, Objective, PreparedAssignment, EDGE, PARTICIPANT,
};
use blackaxiom_oracle_utilities_core::bounded::{Phase, Stop, WorkMeter};
use blackaxiom_oracle_utilities_core::{ErrorCode, StopReason};
use godot::prelude::*;

#[path = "utilities_planning.rs"]
mod planning;
#[path = "utilities_schedule.rs"]
mod schedule;
#[path = "utilities_search.rs"]
mod search;
#[path = "utilities_validate.rs"]
mod validate;

#[derive(GodotClass)]
#[class(base=RefCounted, init)]
pub struct BlackAxiomUtilities {
    base: Base<RefCounted>,
}

#[godot_api]
impl BlackAxiomUtilities {
    /// One bounded call: who takes what. Returns a report, or `{error, field, message}`.
    #[func]
    fn assign_matching(&self, problem: VarDictionary, limits: VarDictionary) -> VarDictionary {
        answer(assign(&problem, &limits))
    }

    /// One bounded call: the cheapest action sequence to the goal. Returns a report, or `{error, field, message}`.
    #[func]
    fn plan_actions(&self, problem: VarDictionary, limits: VarDictionary) -> VarDictionary {
        answer(planning::plan(&problem, &limits))
    }

    /// One bounded call: a timetable for declared jobs. Returns a report, or `{error, field, message}`.
    #[func]
    fn schedule_jobs(&self, problem: VarDictionary, limits: VarDictionary) -> VarDictionary {
        answer(schedule::run(&problem, &limits))
    }

    /// Every constraint of a proposed timetable recomputed, or a refusal naming the broken one.
    #[func]
    fn check_timetable(&self, problem: VarDictionary, timetable: Variant, limits: VarDictionary) -> VarDictionary {
        answer(schedule::check(&problem, &timetable, &limits))
    }

    /// The necessary conditions on their own: proves some schedules impossible, searches nothing.
    #[func]
    fn schedule_overload(&self, problem: VarDictionary, limits: VarDictionary) -> VarDictionary {
        answer(schedule::overload(&problem, &limits))
    }

    /// What a proposed layout breaks: `{violations, impasse, input_digest}`, or a refusal.
    #[func]
    fn check_layout(&self, problem: VarDictionary, choices: Variant) -> VarDictionary {
        answer(validate::check_layout(&problem, &choices))
    }

    /// A proposed layout with its recomputed cost, or a refusal. Proposes transforms and applies none.
    #[func]
    fn validate_layout(&self, problem: VarDictionary, choices: Variant, input_revision: i64) -> VarDictionary {
        answer(validate::validate_layout(&problem, &choices, input_revision))
    }

    /// A retained layout checked against the problem as it is now.
    #[func]
    fn revalidate_layout(&self, problem: VarDictionary, layout: VarDictionary, current_revision: i64) -> VarDictionary {
        answer(validate::revalidate_layout(&problem, &layout, current_revision))
    }

    /// `{impasse, input_digest}` of an integer model, or a refusal.
    #[func]
    fn check_model(&self, model: VarDictionary) -> VarDictionary {
        answer(validate::check_model(&model))
    }

    /// Proposed values with their recomputed objective, or a refusal.
    #[func]
    fn validate_values(&self, model: VarDictionary, values: Variant, input_revision: i64) -> VarDictionary {
        answer(validate::validate_values(&model, &values, input_revision))
    }

    /// Retained values checked against the model as it is now.
    #[func]
    fn revalidate_values(&self, model: VarDictionary, values: VarDictionary, current_revision: i64) -> VarDictionary {
        answer(validate::revalidate_values(&model, &values, current_revision))
    }

    /// One bounded call: the minimax move of a game table. Returns a report, or `{error, field, reason, message}`.
    #[func]
    fn search_minimax(&self, table: VarDictionary, limits: VarDictionary) -> VarDictionary {
        search::answer(search::minimax(&table, &limits))
    }

    /// One bounded call: an estimate of each root move from random play. Returns a report, or a refusal.
    #[func]
    fn search_sample(&self, table: VarDictionary, limits: VarDictionary) -> VarDictionary {
        search::answer(search::sample(&table, &limits))
    }
}

fn answer(result: Result<VarDictionary, Refusal>) -> VarDictionary {
    result.unwrap_or_else(|refusal| {
        let mut d = VarDictionary::new();
        put(&mut d, "error", text(refusal.code.as_str()));
        put(&mut d, "field", refusal.field.as_deref().map_or_else(Variant::nil, text));
        put(&mut d, "message", text(&refusal.message));
        d
    })
}

struct Refusal {
    code: ErrorCode,
    field: Option<String>,
    message: String,
}

fn refuse(code: ErrorCode, field: &str, message: impl Into<String>) -> Refusal {
    Refusal { code, field: Some(field.into()), message: message.into() }
}

fn invalid(field: &str, message: impl Into<String>) -> Refusal {
    refuse(ErrorCode::InvalidInput, field, message)
}

fn text(s: &str) -> Variant {
    GString::from(s).to_variant()
}

fn put(d: &mut VarDictionary, key: &str, value: Variant) {
    d.set(&text(key), &value);
}

/// The dictionary's entries, refusing a key that is not one of `known`.
fn entries(d: &VarDictionary, at: &str, known: &[&'static str]) -> Result<Vec<(&'static str, Variant)>, Refusal> {
    let mut found = Vec::new();
    for (key, value) in d.iter_shared() {
        let key = string(&key, at)?;
        let Some(&name) = known.iter().find(|k| **k == key) else {
            return Err(invalid(at, format!("unknown key {key}")));
        };
        found.push((name, value));
    }
    Ok(found)
}

fn get<'a>(entries: &'a [(&'static str, Variant)], key: &str) -> Option<&'a Variant> {
    entries.iter().find(|(name, _)| *name == key).map(|(_, value)| value)
}

fn required<'a>(entries: &'a [(&'static str, Variant)], key: &str) -> Result<&'a Variant, Refusal> {
    get(entries, key).ok_or_else(|| invalid(key, "required"))
}

fn string(v: &Variant, field: &str) -> Result<String, Refusal> {
    match v.get_type() {
        VariantType::STRING => Ok(v.to::<GString>().to_string()),
        VariantType::STRING_NAME => Ok(v.to::<StringName>().to_string()),
        _ => Err(invalid(field, "must be a string")),
    }
}

/// An int, or a float that holds one exactly (GDScript's JSON reader gives floats). Nothing is rounded.
fn integer(v: &Variant, field: &str) -> Result<i64, Refusal> {
    const EXACT: f64 = 9_007_199_254_740_992.0;
    match v.get_type() {
        VariantType::INT => Ok(v.to::<i64>()),
        VariantType::FLOAT => {
            let f = v.to::<f64>();
            if f.fract() == 0.0 && f.abs() < EXACT { Ok(f as i64) } else { Err(invalid(field, "must be an exact integer")) }
        }
        _ => Err(invalid(field, "must be an integer")),
    }
}

fn natural(v: &Variant, field: &str) -> Result<u64, Refusal> {
    u64::try_from(integer(v, field)?).map_err(|_| invalid(field, "must not be negative"))
}

fn boolean(v: &Variant, field: &str) -> Result<bool, Refusal> {
    if v.get_type() == VariantType::BOOL { Ok(v.to::<bool>()) } else { Err(invalid(field, "must be a bool")) }
}

fn reserve<T>(len: usize) -> Result<Vec<T>, Refusal> {
    let mut values = Vec::new();
    values
        .try_reserve_exact(len)
        .map_err(|_| Refusal { code: ErrorCode::BackendFailed, field: None, message: "allocation failed".into() })?;
    Ok(values)
}

/// An Array or PackedInt64Array still in Godot's memory: its length is known before anything is copied.
enum List {
    Array(AnyArray),
    Packed(PackedInt64Array),
}

impl List {
    fn of(v: Option<&Variant>, field: &str) -> Result<Self, Refusal> {
        let Some(v) = v else { return Ok(Self::Packed(PackedInt64Array::new())) };
        match v.get_type() {
            VariantType::ARRAY => Ok(Self::Array(v.to::<AnyArray>())),
            VariantType::PACKED_INT64_ARRAY => Ok(Self::Packed(v.to::<PackedInt64Array>())),
            _ => Err(invalid(field, "must be an Array or a PackedInt64Array")),
        }
    }

    fn len(&self) -> usize {
        match self {
            Self::Array(a) => a.len(),
            Self::Packed(p) => p.len(),
        }
    }

    fn ids<T>(&self, field: &str, id: fn(u64) -> T) -> Result<Vec<T>, Refusal> {
        let mut values = reserve(self.len())?;
        match self {
            Self::Array(a) => {
                for v in a.iter_shared() {
                    values.push(id(natural(&v, field)?));
                }
            }
            Self::Packed(p) => {
                for &n in p.as_slice() {
                    values.push(id(u64::try_from(n).map_err(|_| invalid(field, "must not be negative"))?));
                }
            }
        }
        Ok(values)
    }
}

/// Edges as an Array of `{id, left, right, benefit, priority}`, or in bulk as a PackedInt64Array of those five.
fn edges(list: &List) -> Result<Vec<Edge>, Refusal> {
    let edge = |[id, left, right, benefit, priority]: [i64; 5]| -> Result<Edge, Refusal> {
        let natural = |n: i64| u64::try_from(n).map_err(|_| invalid("edges", "IDs must not be negative"));
        Ok(Edge { id: EdgeId(natural(id)?), left: LeftId(natural(left)?), right: RightId(natural(right)?), benefit, priority })
    };
    match list {
        List::Packed(p) => {
            let p = p.as_slice();
            if p.len() % 5 != 0 {
                return Err(invalid("edges", "a PackedInt64Array holds five numbers for each edge"));
            }
            let mut out = reserve(p.len() / 5)?;
            for e in p.chunks_exact(5) {
                out.push(edge([e[0], e[1], e[2], e[3], e[4]])?);
            }
            Ok(out)
        }
        List::Array(a) => {
            let mut out = reserve(a.len())?;
            for v in a.iter_shared() {
                if v.get_type() != VariantType::DICTIONARY {
                    return Err(invalid("edges", "each edge must be a Dictionary"));
                }
                let e = entries(&v.to::<VarDictionary>(), "edges", &["id", "left", "right", "benefit", "priority"])?;
                let n = |key: &str| -> Result<i64, Refusal> { integer(required(&e, key)?, "edges") };
                let priority = match get(&e, "priority") {
                    Some(v) => integer(v, "edges")?,
                    None => 0,
                };
                out.push(edge([n("id")?, n("left")?, n("right")?, n("benefit")?, priority])?);
            }
            Ok(out)
        }
    }
}

struct Limits {
    work: [u64; 2],
    memory: usize,
    revision: u64,
    optimal: bool,
    solver: String,
    experimental: bool,
}

fn limits(d: &VarDictionary) -> Result<Limits, Refusal> {
    let e = entries(d, "limits", &["work", "memory_limit_bytes", "input_revision", "guarantee", "solver", "allow_experimental"])?;
    let work_value = required(&e, "work")?;
    if work_value.get_type() != VariantType::DICTIONARY {
        return Err(invalid("work", "must be a Dictionary"));
    }
    let units = entries(&work_value.to::<VarDictionary>(), "work", &["participant", "edge"])?;
    let mut work = [0; 2];
    work[PARTICIPANT] = natural(required(&units, "participant")?, "work")?;
    work[EDGE] = natural(required(&units, "edge")?, "work")?;
    let optimal = match string(required(&e, "guarantee")?, "guarantee")?.as_str() {
        "feasible" => false,
        "optimal" => true,
        other => return Err(invalid("guarantee", format!("unknown guarantee {other}"))),
    };
    Ok(Limits {
        work,
        memory: usize::try_from(natural(required(&e, "memory_limit_bytes")?, "memory_limit_bytes")?).unwrap_or(usize::MAX),
        revision: get(&e, "input_revision").map_or(Ok(0), |v| natural(v, "input_revision"))?,
        optimal,
        solver: get(&e, "solver").map_or(Ok(String::new()), |v| string(v, "solver"))?,
        experimental: get(&e, "allow_experimental").map_or(Ok(false), |v| boolean(v, "allow_experimental"))?,
    })
}

/// The algorithm that serves the policy, after checking the requested solver and guarantee.
fn admit(policy: Policy, limits: &Limits) -> Result<&'static str, Refusal> {
    let serves = match policy {
        Policy::Cover => "augmenting_path",
        Policy::MaxBenefit | Policy::MaxCoverageThenBenefit => "hungarian",
        // The core refuses required participants under greedy, with field `policy`.
        Policy::PriorityGreedy => "greedy",
    };
    if !limits.experimental {
        return Err(refuse(ErrorCode::Unsupported, "implementation", "only an experimental implementation exists; set allow_experimental"));
    }
    if !limits.solver.is_empty() && canonical_algorithm(&limits.solver) != Some(serves) {
        return Err(refuse(ErrorCode::Unsupported, "selection", "the solver does not serve this policy"));
    }
    if limits.optimal && policy == Policy::Cover {
        return Err(refuse(ErrorCode::Unsupported, "guarantee", "cover declares no objective to be optimal for"));
    }
    if limits.optimal && policy == Policy::PriorityGreedy {
        return Err(refuse(ErrorCode::Unsupported, "guarantee", "greedy claims no optimum"));
    }
    Ok(serves)
}

fn assign(problem: &VarDictionary, limit_values: &VarDictionary) -> Result<VarDictionary, Refusal> {
    let limits = limits(limit_values)?;
    let e = entries(problem, "problem", &["policy", "left", "right", "edges", "required_left", "required_right", "fixed"])?;
    let name = string(required(&e, "policy")?, "policy")?;
    let policy = Policy::from_name(&name).ok_or_else(|| invalid("policy", format!("unknown policy {name}")))?;
    let algorithm = admit(policy, &limits)?;

    let list = |key: &str| List::of(get(&e, key), key);
    let (left, right) = (list("left")?, list("right")?);
    let (edge_list, fixed) = (list("edges")?, list("fixed")?);
    let (required_left, required_right) = (list("required_left")?, list("required_right")?);
    let mut report = Report::new(algorithm, limits.revision);

    // Refuse before copying anything that cannot fit: the core counts the copied input against the same limit.
    let edge_count = match &edge_list {
        List::Array(a) => a.len(),
        List::Packed(p) => p.len() / 5,
    };
    let ids = [&left, &right, &required_left, &required_right, &fixed]
        .iter()
        .fold(0usize, |sum, l| sum.saturating_add(l.len()));
    if ids.saturating_mul(8).saturating_add(edge_count.saturating_mul(std::mem::size_of::<Edge>())) > limits.memory {
        return Ok(report.stopped(StopReason::MemoryLimit));
    }

    let input = Assignment {
        left: left.ids("left", LeftId)?,
        right: right.ids("right", RightId)?,
        edges: edges(&edge_list)?,
        required_left: required_left.ids("required_left", LeftId)?,
        required_right: required_right.ids("required_right", RightId)?,
        fixed: fixed.ids("fixed", EdgeId)?,
        policy,
    };
    let mut handle = match PreparedAssignment::allocate(input, limits.revision, limits.memory, None) {
        Ok(handle) => handle,
        Err(error) => return report.failed(error),
    };
    report.memory_bytes = handle.allocated().total().unwrap_or(usize::MAX);
    let mut meter = WorkMeter::<2>::new(limits.work, limits.work);
    let prepared = handle.prepare(&mut meter, None);
    report.digest = handle.input_digest();
    let solved = prepared.and_then(|()| handle.solve(limits.revision, &mut meter, None).map(|_| ()));
    report.work = [Phase::Preparation, Phase::Search, Phase::Validation].map(|phase| *meter.spent_in(phase));
    if let Err(error) = solved {
        return report.failed(error);
    }
    match handle.result() {
        Some(result) => Ok(report.solved(&result, limits.optimal)),
        None => Err(Refusal { code: ErrorCode::BackendFailed, field: None, message: "no result after a successful solve".into() }),
    }
}

/// What every report says, whatever the outcome.
struct Report {
    algorithm: &'static str,
    revision: u64,
    digest: Option<[u8; 32]>,
    work: [[u64; 2]; 3],
    memory_bytes: usize,
}

fn count(n: u64) -> Variant {
    i64::try_from(n).unwrap_or(i64::MAX).to_variant()
}

/// IDs came in as non-negative `i64`, so they go back unchanged.
fn id_array(ids: impl Iterator<Item = u64>) -> Variant {
    let ids: Vec<i64> = ids.map(|id| i64::try_from(id).unwrap_or(i64::MAX)).collect();
    PackedInt64Array::from(ids.as_slice()).to_variant()
}

impl Report {
    fn new(algorithm: &'static str, revision: u64) -> Self {
        Self { algorithm, revision, digest: None, work: [[0; 2]; 3], memory_bytes: 0 }
    }

    fn base(&self, status: &str, stop_reason: Option<StopReason>) -> VarDictionary {
        let mut d = VarDictionary::new();
        put(&mut d, "status", text(status));
        put(&mut d, "stop_reason", stop_reason.map_or_else(Variant::nil, |r| text(r.as_str())));
        put(&mut d, "operation", text(OPERATION));
        put(&mut d, "algorithm", text(self.algorithm));
        put(&mut d, "implementation", text(IMPLEMENTATION));
        put(&mut d, "experimental", true.to_variant());
        put(&mut d, "schema_version", i64::from(SCHEMA_VERSION).to_variant());
        put(&mut d, "input_revision", count(self.revision));
        put(&mut d, "input_digest", self.digest.map_or_else(Variant::nil, |digest| PackedByteArray::from(&digest[..]).to_variant()));
        let mut work = VarDictionary::new();
        for (phase, spent) in ["preparation", "search", "validation"].iter().zip(&self.work) {
            let mut units = VarDictionary::new();
            put(&mut units, "participant", count(spent[PARTICIPANT]));
            put(&mut units, "edge", count(spent[EDGE]));
            put(&mut work, phase, units.to_variant());
        }
        put(&mut d, "work", work.to_variant());
        put(&mut d, "memory_bytes", count(self.memory_bytes as u64));
        d
    }

    /// No answer: the lists are empty and nothing is claimed.
    fn stopped(&self, reason: StopReason) -> VarDictionary {
        let mut d = self.base("stopped", Some(reason));
        for key in ["pairs", "unmatched_left", "unmatched_right"] {
            put(&mut d, key, id_array(std::iter::empty()));
        }
        for key in ["benefit", "objective", "witness"] {
            put(&mut d, key, Variant::nil());
        }
        d
    }

    /// A limit is an outcome; a fault is a refusal with the core's code and field.
    fn failed(&self, error: HandleError) -> Result<VarDictionary, Refusal> {
        match error.stop() {
            Some(Stop::Exhausted) => return Ok(self.stopped(StopReason::WorkLimit)),
            Some(Stop::Cancelled) => return Ok(self.stopped(StopReason::Cancelled)),
            Some(Stop::MemoryLimit) => return Ok(self.stopped(StopReason::MemoryLimit)),
            Some(Stop::SizeOverflow) => {
                return Err(Refusal { code: ErrorCode::Unsupported, field: None, message: "the problem's size is not representable".into() })
            }
            Some(Stop::UnknownUnit) | None => {}
        }
        Err(Refusal {
            code: error.code().unwrap_or(ErrorCode::BackendFailed),
            field: error.field().map(str::to_owned),
            message: format!("{error:?}"),
        })
    }

    fn solved(&self, result: &HandleResult<'_>, optimal: bool) -> VarDictionary {
        let status = match (&result.witness, result.objective) {
            (Some(_), _) => "proven_infeasible",
            (None, Some(_)) if optimal => "optimal",
            _ => "feasible",
        };
        let mut d = self.base(status, None);
        put(&mut d, "implementation_version", text(result.metadata.implementation_version));
        put(&mut d, "pairs", id_array(result.pairs.iter().map(|id| id.0)));
        put(&mut d, "unmatched_left", id_array(result.unmatched_left.iter().map(|id| id.0)));
        put(&mut d, "unmatched_right", id_array(result.unmatched_right.iter().map(|id| id.0)));
        put(&mut d, "benefit", result.benefit.map_or_else(Variant::nil, |b| b.to_variant()));
        let objective = result.objective.map_or_else(Variant::nil, |objective| {
            let mut o = VarDictionary::new();
            match objective {
                Objective::Benefit(benefit) => put(&mut o, "benefit", benefit.to_variant()),
                Objective::CoverageThenBenefit { coverage, benefit } => {
                    put(&mut o, "coverage", count(coverage as u64));
                    put(&mut o, "benefit", benefit.to_variant());
                }
            }
            o.to_variant()
        });
        put(&mut d, "objective", objective);
        let witness = result.witness.map_or_else(Variant::nil, |witness| {
            let mut w = VarDictionary::new();
            put(&mut w, "required_left_side", witness.required_left_side.to_variant());
            put(&mut w, "required", id_array(witness.required.iter().copied()));
            put(&mut w, "neighbors", id_array(witness.neighbors.iter().copied()));
            w.to_variant()
        });
        put(&mut d, "witness", witness);
        d
    }
}
