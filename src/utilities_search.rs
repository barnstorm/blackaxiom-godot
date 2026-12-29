//! `search_minimax` and `search_sample`: one-shot search over an owned game table, so no GDScript runs per node.

use super::{boolean, count, entries, get, integer, invalid, natural, put, refuse, required, string, text, Refusal};
use blackaxiom_oracle_utilities_core::search_bounded::{
    minimax_once_metered, sampling_once_metered, Estimate, Limits, Node, Opponents, SearchError, TableError, TableModel,
    Turn,
};
use blackaxiom_oracle_utilities_core::ErrorCode;
use godot::prelude::*;

pub(super) struct SearchRefusal {
    refusal: Refusal,
    /// The core's stable name for what was wrong.
    reason: Option<&'static str>,
}

impl From<Refusal> for SearchRefusal {
    fn from(refusal: Refusal) -> Self {
        Self { refusal, reason: None }
    }
}

pub(super) fn answer(result: Result<VarDictionary, SearchRefusal>) -> VarDictionary {
    match result {
        Ok(report) => report,
        Err(failed) => {
            let mut d = super::answer(Err(failed.refusal));
            put(&mut d, "reason", failed.reason.map_or_else(Variant::nil, text));
            d
        }
    }
}

fn search_refusal(error: SearchError) -> SearchRefusal {
    let code = match error {
        SearchError::ImperfectInformation
        | SearchError::ChanceUnsupported
        | SearchError::UnsupportedPlayers
        | SearchError::NotZeroSum
        | SearchError::AllocationFailed => ErrorCode::Unsupported,
        _ => ErrorCode::InvalidInput,
    };
    SearchRefusal { refusal: Refusal { code, field: None, message: format!("{error:?}") }, reason: Some(error.as_str()) }
}

fn table_refusal(error: TableError) -> SearchRefusal {
    SearchRefusal { refusal: invalid("nodes", format!("{error:?}")), reason: Some(error.as_str()) }
}

struct Table {
    model: TableModel,
    root: u32,
    bytes: usize,
}

fn narrow(v: &Variant, field: &str) -> Result<u32, Refusal> {
    u32::try_from(natural(v, field)?).map_err(|_| invalid(field, "does not fit in 32 bits"))
}

fn array(v: &Variant, field: &str) -> Result<AnyArray, Refusal> {
    if v.get_type() == VariantType::ARRAY { Ok(v.to::<AnyArray>()) } else { Err(invalid(field, "must be an Array")) }
}

/// `{players, root, nodes: [{player, score, moves}]}`, `player` null for a terminal node. `None` when the copy alone
/// would pass `limit`.
fn table(d: &VarDictionary, limit: usize) -> Result<Option<Table>, SearchRefusal> {
    let e = entries(d, "table", &["players", "root", "nodes"])?;
    let players = u8::try_from(natural(required(&e, "players")?, "players")?).map_err(|_| invalid("players", "expected 1 or 2"))?;
    let root = narrow(required(&e, "root")?, "root")?;
    let rows = array(required(&e, "nodes")?, "nodes")?;
    let mut bytes = rows.len().saturating_mul(std::mem::size_of::<Node>());
    if bytes > limit {
        return Ok(None);
    }
    let mut nodes = super::reserve(rows.len())?;
    for row in rows.iter_shared() {
        if row.get_type() != VariantType::DICTIONARY {
            return Err(invalid("nodes", "each node must be a Dictionary").into());
        }
        let node = entries(&row.to::<VarDictionary>(), "nodes", &["player", "score", "moves"])?;
        let turn = match get(&node, "player") {
            None => Turn::Terminal,
            Some(v) if v.get_type() == VariantType::NIL => Turn::Terminal,
            Some(v) => Turn::Player(u8::try_from(natural(v, "nodes")?).map_err(|_| invalid("nodes", "expected player 0 or 1"))?),
        };
        let score = integer(required(&node, "score")?, "nodes")?;
        let mut moves = Vec::new();
        if let Some(v) = get(&node, "moves") {
            let list = array(v, "nodes")?;
            bytes = bytes.saturating_add(list.len().saturating_mul(4));
            if bytes > limit {
                return Ok(None);
            }
            moves = super::reserve(list.len())?;
            for target in list.iter_shared() {
                moves.push(narrow(&target, "nodes")?);
            }
        }
        nodes.push(Node { turn, score, moves });
    }
    let model = TableModel::new(players, nodes).map_err(table_refusal)?;
    if !model.contains(root) {
        return Err(invalid("root", "not a node of this table").into());
    }
    Ok(Some(Table { model, root, bytes }))
}

struct Common {
    job: Limits,
    memory: usize,
}

fn common(e: &[(&'static str, Variant)]) -> Result<Common, Refusal> {
    if !get(e, "allow_experimental").map_or(Ok(false), |v| boolean(v, "allow_experimental"))? {
        return Err(refuse(ErrorCode::Unsupported, "implementation", "only an experimental implementation exists; set allow_experimental"));
    }
    Ok(Common {
        job: Limits {
            horizon: narrow(required(e, "horizon")?, "horizon")?,
            max_actions: narrow(required(e, "max_actions")?, "max_actions")?,
            transitions: natural(required(e, "transitions")?, "transitions")?,
        },
        memory: usize::try_from(natural(required(e, "memory_limit_bytes")?, "memory_limit_bytes")?).unwrap_or(usize::MAX),
    })
}

fn report(status: &str, transitions: u64, horizon: u32, memory_bytes: usize) -> VarDictionary {
    let mut d = VarDictionary::new();
    put(&mut d, "experimental", true.to_variant());
    put(&mut d, "status", text(status));
    put(&mut d, "transitions", count(transitions));
    put(&mut d, "horizon", i64::from(horizon).to_variant());
    put(&mut d, "memory_bytes", count(memory_bytes as u64));
    d
}

/// No search ran: the table or its scratch would pass the byte limit.
fn memory_limited(keys: &[&str], horizon: u32) -> VarDictionary {
    let mut d = report("memory_limit", 0, horizon, 0);
    for key in keys {
        put(&mut d, key, Variant::nil());
    }
    d
}

/// A move and its value as `[move, value]`, or null.
fn pair(found: Option<(u32, i64)>) -> Variant {
    found.map_or_else(Variant::nil, |(action, value)| {
        let mut a = VarArray::new();
        a.push(&i64::from(action).to_variant());
        a.push(&value.to_variant());
        a.to_variant()
    })
}

fn index(found: Option<u32>) -> Variant {
    found.map_or_else(Variant::nil, |i| i64::from(i).to_variant())
}

pub(super) fn minimax(problem: &VarDictionary, limits: &VarDictionary) -> Result<VarDictionary, SearchRefusal> {
    let e = entries(limits, "limits", &["horizon", "max_actions", "transitions", "memory_limit_bytes", "allow_experimental", "opponents"])?;
    let limits = common(&e)?;
    let name = string(required(&e, "opponents")?, "opponents")?;
    let opponents = match name.as_str() {
        "two_player_zero_sum" => Opponents::TwoPlayerZeroSum,
        "paranoid" => Opponents::Paranoid,
        _ => return Err(invalid("opponents", format!("unknown opponents {name}")).into()),
    };
    const EMPTY: [&str; 3] = ["chosen", "best_so_far", "perspective"];
    let Some(table) = table(problem, limits.memory)? else { return Ok(memory_limited(&EMPTY, limits.job.horizon)) };
    let mut spent = 0;
    let done = match minimax_once_metered(&table.model, table.root, opponents, limits.job, limits.memory - table.bytes, None, &mut spent) {
        Ok(done) => done,
        Err(SearchError::MemoryLimit { .. }) => return Ok(memory_limited(&EMPTY, limits.job.horizon)),
        Err(error) => return Err(search_refusal(error)),
    };
    let found = done.report;
    let mut d = report(found.status.as_str(), found.transitions, found.horizon, table.bytes.saturating_add(done.bytes));
    put(&mut d, "opponents", text(&name));
    put(&mut d, "perspective", i64::from(found.perspective).to_variant());
    put(&mut d, "root_evaluation", found.root_evaluation.to_variant());
    put(&mut d, "root_actions", i64::from(found.root_actions).to_variant());
    put(&mut d, "root_actions_searched", i64::from(found.root_actions_searched).to_variant());
    put(&mut d, "chosen", pair(found.chosen));
    put(&mut d, "best_so_far", pair(found.best_so_far));
    put(&mut d, "truncated", found.truncated.to_variant());
    Ok(d)
}

pub(super) fn sample(problem: &VarDictionary, limits: &VarDictionary) -> Result<VarDictionary, SearchRefusal> {
    let e = entries(limits, "limits", &["horizon", "max_actions", "transitions", "memory_limit_bytes", "allow_experimental", "estimate", "rollouts", "seed"])?;
    let limits = common(&e)?;
    let name = string(required(&e, "estimate")?, "estimate")?;
    let estimate = match name.as_str() {
        "sampled_mean" => Estimate::SampledMean,
        "sampled_least_observed" => Estimate::SampledLeastObserved,
        _ => return Err(invalid("estimate", format!("unknown estimate {name}")).into()),
    };
    let rollouts = narrow(required(&e, "rollouts")?, "rollouts")?;
    let seed = natural(required(&e, "seed")?, "seed")?;
    const EMPTY: [&str; 3] = ["chosen", "leader_so_far", "perspective"];
    let Some(table) = table(problem, limits.memory)? else { return Ok(memory_limited(&EMPTY, limits.job.horizon)) };
    let mut spent = 0;
    let done = match sampling_once_metered(&table.model, table.root, estimate, rollouts, seed, limits.job, limits.memory - table.bytes, None, &mut spent) {
        Ok(done) => done,
        Err(SearchError::MemoryLimit { .. }) => return Ok(memory_limited(&EMPTY, limits.job.horizon)),
        Err(error) => return Err(search_refusal(error)),
    };
    let found = done.report;
    let mut d = report(found.status.as_str(), found.transitions, found.horizon, table.bytes.saturating_add(done.bytes));
    put(&mut d, "estimate", text(&name));
    put(&mut d, "perspective", i64::from(found.perspective).to_variant());
    put(&mut d, "sampled_actions", i64::from(found.sampled_actions).to_variant());
    put(&mut d, "rollouts", i64::from(found.rollouts).to_variant());
    put(&mut d, "rollouts_requested", i64::from(found.rollouts_requested).to_variant());
    put(&mut d, "seed", count(found.seed));
    put(&mut d, "truncated_rollouts", i64::from(found.truncated_rollouts).to_variant());
    put(&mut d, "root_actions", i64::from(found.root_actions).to_variant());
    put(&mut d, "chosen", index(found.chosen));
    put(&mut d, "leader_so_far", index(found.leader_so_far));
    // Per root move: [visits, sum, least, greatest]; a sum past 64 bits is null rather than wrong.
    let mut stats = VarArray::new();
    for s in &done.stats {
        let mut row = VarArray::new();
        row.push(&i64::from(s.visits).to_variant());
        row.push(&i64::try_from(s.sum).map_or_else(|_| Variant::nil(), |sum| sum.to_variant()));
        row.push(&s.least.to_variant());
        row.push(&s.greatest.to_variant());
        stats.push(&row.to_variant());
    }
    put(&mut d, "stats", stats.to_variant());
    Ok(d)
}
