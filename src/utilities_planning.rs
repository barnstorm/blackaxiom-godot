//! `plan_actions`: one blocking, minimum-cost planning call over the core's dense planner. Experimental: the planner
//! is not a qualified backend. There is no checkpoint and no resume; a save restarts from the inputs.

use super::{
    boolean, entries, get, integer, invalid, natural, put, required, reserve, string, text, Refusal,
};
use blackaxiom_oracle_utilities_core::bounded::{Phase, Stop, WorkMeter};
use blackaxiom_oracle_utilities_core::planning_bounded::{
    Action, Cell, Change, CompareOp, InvalidProblem, Node, PlanError, Problem, Scratch, Search, Span, Status, Test,
    IMPLEMENTATION, NODE, SCHEMA_VERSION, STEP,
};
use blackaxiom_oracle_utilities_core::{ErrorCode, StopReason};
use godot::prelude::*;

fn dictionary(v: &Variant, field: &str) -> Result<VarDictionary, Refusal> {
    if v.get_type() == VariantType::DICTIONARY { Ok(v.to::<VarDictionary>()) } else { Err(invalid(field, "must be a Dictionary")) }
}

fn array(v: &Variant, field: &str) -> Result<AnyArray, Refusal> {
    if v.get_type() == VariantType::ARRAY { Ok(v.to::<AnyArray>()) } else { Err(invalid(field, "must be an Array")) }
}

fn index(v: &Variant, field: &str) -> Result<u32, Refusal> {
    u32::try_from(natural(v, field)?).map_err(|_| invalid(field, "is too large"))
}

/// `null` is absent, `"unknown"` is unknown, an integer is itself and `{"symbol": n}` is any other value.
fn cell(v: &Variant, field: &str) -> Result<Cell, Refusal> {
    match v.get_type() {
        VariantType::NIL => Ok(Cell::Absent),
        VariantType::INT | VariantType::FLOAT => Ok(Cell::Int(integer(v, field)?)),
        VariantType::STRING | VariantType::STRING_NAME if string(v, field)? == "unknown" => Ok(Cell::Unknown),
        VariantType::DICTIONARY => {
            let e = entries(&v.to::<VarDictionary>(), field, &["symbol"])?;
            Ok(Cell::Symbol(natural(required(&e, "symbol")?, field)?))
        }
        _ => Err(invalid(field, "must be null, \"unknown\", an integer or {symbol}")),
    }
}

fn condition(v: &Variant) -> Result<Test, Refusal> {
    let e = entries(&dictionary(v, "tests")?, "tests", &["op", "slot", "value", "than", "left", "cmp", "right"])?;
    let slot = |key: &str| -> Result<u32, Refusal> { index(required(&e, key)?, "tests") };
    let than = || -> Result<i64, Refusal> { integer(required(&e, "than")?, "tests") };
    Ok(match string(required(&e, "op")?, "tests")?.as_str() {
        "is" => Test::Is { slot: slot("slot")?, value: cell(required(&e, "value")?, "tests")? },
        "at_least" => Test::AtLeast { slot: slot("slot")?, than: than()? },
        "at_most" => Test::AtMost { slot: slot("slot")?, than: than()? },
        "compare" => Test::Compare {
            left: slot("left")?,
            op: match string(required(&e, "cmp")?, "tests")?.as_str() {
                "<" => CompareOp::Less,
                "<=" => CompareOp::LessOrEqual,
                ">" => CompareOp::Greater,
                ">=" => CompareOp::GreaterOrEqual,
                "==" => CompareOp::Equal,
                "!=" => CompareOp::NotEqual,
                other => return Err(invalid("tests", format!("unknown comparison {other}"))),
            },
            right: slot("right")?,
        },
        other => return Err(invalid("tests", format!("unknown condition {other}"))),
    })
}

fn change(v: &Variant) -> Result<Change, Refusal> {
    let e = entries(&dictionary(v, "changes")?, "changes", &["op", "slot", "value", "delta", "min", "max", "default"])?;
    let slot = index(required(&e, "slot")?, "changes")?;
    let optional = |key: &str| -> Result<Option<i64>, Refusal> {
        match get(&e, key) {
            Some(v) if v.get_type() != VariantType::NIL => integer(v, "changes").map(Some),
            _ => Ok(None),
        }
    };
    Ok(match string(required(&e, "op")?, "changes")?.as_str() {
        "set" => Change::Set { slot, value: cell(required(&e, "value")?, "changes")? },
        "add" => Change::Add {
            slot,
            delta: integer(required(&e, "delta")?, "changes")?,
            min: optional("min")?,
            max: optional("max")?,
            default: optional("default")?,
        },
        other => return Err(invalid("changes", format!("unknown effect {other}"))),
    })
}

fn span(v: &Variant, field: &str) -> Result<Span, Refusal> {
    let e = entries(&dictionary(v, field)?, field, &["start", "len"])?;
    Ok(Span { start: index(required(&e, "start")?, field)?, len: index(required(&e, "len")?, field)? })
}

fn action(v: &Variant) -> Result<Action, Refusal> {
    let e = entries(&dictionary(v, "actions")?, "actions", &["id", "cost", "preconditions", "effects", "requires_present"])?;
    Ok(Action {
        id: natural(required(&e, "id")?, "actions")?,
        cost: integer(required(&e, "cost")?, "actions")?,
        preconditions: span(required(&e, "preconditions")?, "actions")?,
        effects: span(required(&e, "effects")?, "actions")?,
        requires_present: get(&e, "requires_present").map_or(Ok(false), |v| boolean(v, "actions"))?,
    })
}

fn rows<T>(a: &AnyArray, read: impl Fn(&Variant) -> Result<T, Refusal>) -> Result<Vec<T>, Refusal> {
    let mut out = reserve(a.len())?;
    for v in a.iter_shared() {
        out.push(read(&v)?);
    }
    Ok(out)
}

fn filled<T: Clone + Default>(len: usize) -> Result<Vec<T>, Refusal> {
    let mut values = reserve(len)?;
    values.resize(len, T::default());
    Ok(values)
}

/// Node capacity and scratch bytes for a memory allowance. A node costs its state row plus 40 bytes (bookkeeping,
/// open set, at most two index entries and one output step); one more row is working storage. No more nodes than the
/// expansion limit could discover are allocated.
fn capacity(allowance: usize, width: usize, expansions: u64, actions: usize) -> usize {
    let row = width.saturating_mul(std::mem::size_of::<Cell>());
    let fit = allowance.saturating_sub(row) / row.saturating_add(40);
    let useful = usize::try_from(expansions).unwrap_or(usize::MAX).saturating_mul(actions).saturating_add(1);
    fit.min(useful).min(u32::MAX as usize - 2)
}

struct Outcome {
    status: &'static str,
    stop_reason: Option<StopReason>,
    actions: Vec<i64>,
    cost: Option<i64>,
    lower_bound: Option<i64>,
}

fn stopped(reason: StopReason, lower_bound: Option<i64>) -> Outcome {
    Outcome { status: "stopped", stop_reason: Some(reason), actions: Vec::new(), cost: None, lower_bound }
}

/// A stop is an outcome; anything else is a refusal.
fn fault(error: PlanError, lower_bound: Option<i64>) -> Result<Outcome, Refusal> {
    let refusal = |code, field: Option<&str>| {
        Err(Refusal { code, field: field.map(str::to_owned), message: format!("{error:?}") })
    };
    match error {
        PlanError::Stop(Stop::Exhausted) => Ok(stopped(StopReason::WorkLimit, lower_bound)),
        PlanError::Stop(Stop::Cancelled) => Ok(stopped(StopReason::Cancelled, lower_bound)),
        PlanError::Stop(Stop::MemoryLimit) => Ok(stopped(StopReason::MemoryLimit, lower_bound)),
        PlanError::Stop(Stop::SizeOverflow) | PlanError::TooLarge => refusal(ErrorCode::Unsupported, None),
        PlanError::Invalid(why) => refusal(
            ErrorCode::InvalidInput,
            Some(match why {
                InvalidProblem::UnknownSlot => "slot",
                InvalidProblem::BadSpan => "span",
                InvalidProblem::ActionOrder => "actions",
                InvalidProblem::NegativeCost => "cost",
                InvalidProblem::AbsentLiteral => "value",
                InvalidProblem::InvertedBounds => "bounds",
                InvalidProblem::TypeMismatch => "type",
            }),
        ),
        PlanError::CostOverflow => refusal(ErrorCode::Unsupported, Some("cost")),
        PlanError::StaleRevision => refusal(ErrorCode::StaleRevision, Some("input_revision")),
        PlanError::InvalidPlan(_) => refusal(ErrorCode::InvalidSolution, None),
        _ => refusal(ErrorCode::BackendFailed, None),
    }
}

pub fn plan(problem: &VarDictionary, limits: &VarDictionary) -> Result<VarDictionary, Refusal> {
    let l = entries(limits, "limits", &["node_expansion", "planning_step", "memory_limit_bytes", "allow_experimental"])?;
    let mut work = [0; 2];
    work[NODE] = natural(required(&l, "node_expansion")?, "node_expansion")?;
    work[STEP] = natural(required(&l, "planning_step")?, "planning_step")?;
    let memory = usize::try_from(natural(required(&l, "memory_limit_bytes")?, "memory_limit_bytes")?).unwrap_or(usize::MAX);
    if !get(&l, "allow_experimental").map_or(Ok(false), |v| boolean(v, "allow_experimental"))? {
        return Err(super::refuse(ErrorCode::Unsupported, "implementation", "only an experimental implementation exists; set allow_experimental"));
    }

    let p = entries(problem, "problem", &["revision", "initial", "tests", "changes", "actions", "goal"])?;
    let revision = get(&p, "revision").map_or(Ok(0), |v| natural(v, "revision"))?;
    let list = |key: &str| -> Result<AnyArray, Refusal> { array(required(&p, key)?, key) };
    let (initial, tests, changes, actions) = (list("initial")?, list("tests")?, list("changes")?, list("actions")?);
    let goal = span(required(&p, "goal")?, "goal")?;

    // The converted problem counts against the same allowance as the search's scratch.
    let converted = [
        (initial.len(), std::mem::size_of::<Cell>()),
        (tests.len(), std::mem::size_of::<Test>()),
        (changes.len(), std::mem::size_of::<Change>()),
        (actions.len(), std::mem::size_of::<Action>()),
    ]
    .iter()
    .fold(0usize, |sum, &(n, size)| sum.saturating_add(n.saturating_mul(size)));
    let Some(allowance) = memory.checked_sub(converted) else {
        return Ok(report(revision, None, [[0; 2]; 3], 0, stopped(StopReason::MemoryLimit, None)));
    };
    let initial = rows(&initial, |v| cell(v, "initial"))?;
    let tests = rows(&tests, condition)?;
    let changes = rows(&changes, change)?;
    let mut actions = rows(&actions, action)?;
    // Canonical ID order, in place; the core refuses a repeated ID.
    actions.sort_unstable_by_key(|a| a.id);

    let width = initial.len();
    let nodes = capacity(allowance, width, work[NODE], actions.len());
    let row_bytes = width.saturating_mul(std::mem::size_of::<Cell>());
    if nodes == 0 || row_bytes > allowance {
        return Ok(report(revision, None, [[0; 2]; 3], converted, stopped(StopReason::MemoryLimit, None)));
    }
    let mut states: Vec<Cell> = filled(nodes.saturating_mul(width))?;
    let mut node_rows: Vec<Node> = filled(nodes)?;
    let mut heap: Vec<u32> = filled(nodes)?;
    let mut table: Vec<u32> = filled((nodes + 1).next_power_of_two())?;
    let mut row: Vec<Cell> = filled(width)?;
    let mut out: Vec<u32> = filled(nodes)?;
    let held = converted
        + (states.len() + row.len()) * std::mem::size_of::<Cell>()
        + node_rows.len() * std::mem::size_of::<Node>()
        + (heap.len() + table.len() + out.len()) * 4;

    let problem = Problem { revision, initial: &initial, tests: &tests, changes: &changes, actions: &actions, goal };
    let scratch = Scratch { states: &mut states, nodes: &mut node_rows, heap: &mut heap, table: &mut table, row: &mut row };
    let mut meter = WorkMeter::<2>::new(work, work);
    let mut digest = None;
    let outcome = match Search::begin(problem, scratch, allowance, &mut meter, None) {
        Err(error) => fault(error, None),
        Ok(mut search) => {
            digest = Some(search.input_digest());
            match search.advance(&mut meter, None) {
                Err(error) => fault(error, None),
                Ok(Status::Stopped { reason, lower_bound }) => Ok(stopped(reason, Some(lower_bound))),
                Ok(Status::ProvenInfeasible) => Ok(Outcome {
                    status: "proven_infeasible", stop_reason: None, actions: Vec::new(), cost: None, lower_bound: None,
                }),
                Ok(Status::Found { .. }) => {
                    let lower_bound = Some(search.lower_bound());
                    match search.finish(revision, &mut out, &mut meter, None) {
                        Err(error) => fault(error, lower_bound),
                        Ok(plan) => Ok(Outcome {
                            status: "optimal",
                            stop_reason: None,
                            actions: plan.steps.iter()
                                .map(|&step| i64::try_from(actions[step as usize].id).unwrap_or(i64::MAX))
                                .collect(),
                            cost: Some(plan.cost),
                            lower_bound: None,
                        }),
                    }
                }
            }
        }
    }?;
    let spent = [Phase::Preparation, Phase::Search, Phase::Validation].map(|phase| *meter.spent_in(phase));
    Ok(report(revision, digest, spent, held, outcome))
}

fn count(n: u64) -> Variant {
    i64::try_from(n).unwrap_or(i64::MAX).to_variant()
}

fn report(revision: u64, digest: Option<[u8; 32]>, spent: [[u64; 2]; 3], held: usize, outcome: Outcome) -> VarDictionary {
    let optional = |n: Option<i64>| n.map_or_else(Variant::nil, |n| n.to_variant());
    let mut d = VarDictionary::new();
    put(&mut d, "status", text(outcome.status));
    put(&mut d, "stop_reason", outcome.stop_reason.map_or_else(Variant::nil, |r| text(r.as_str())));
    put(&mut d, "operation", text("plan"));
    put(&mut d, "implementation", text(IMPLEMENTATION));
    put(&mut d, "experimental", true.to_variant());
    put(&mut d, "schema_version", i64::from(SCHEMA_VERSION).to_variant());
    put(&mut d, "input_revision", count(revision));
    put(&mut d, "input_digest", digest.map_or_else(Variant::nil, |digest| PackedByteArray::from(&digest[..]).to_variant()));
    put(&mut d, "actions", PackedInt64Array::from(outcome.actions.as_slice()).to_variant());
    put(&mut d, "cost", optional(outcome.cost));
    put(&mut d, "lower_bound", optional(outcome.lower_bound));
    let mut work = VarDictionary::new();
    for (phase, units) in ["preparation", "search", "validation"].iter().zip(&spent) {
        let mut u = VarDictionary::new();
        put(&mut u, "node_expansion", count(units[NODE]));
        put(&mut u, "planning_step", count(units[STEP]));
        put(&mut work, phase, u.to_variant());
    }
    put(&mut d, "work", work.to_variant());
    put(&mut d, "memory_bytes", count(held as u64));
    d
}
