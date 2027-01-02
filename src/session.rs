//! `BlackAxiomSession`: the Godot binding over `blackaxiom_host::Session`, the host library's session over
//! `nexus::compose::Composition`. Everything here is Godot at the edges: Variants to `nexus::Value` and back, and
//! a GDScript node as the host world (`crate::host_world::HostWorld`), as the chooser (`HostChooser`) and as the
//! answer to "who becomes an actor". The session itself is one implementation, shared with SCRIBE's living runs
//! (AGENTS.md rule 2: no second copy); what it does is in blackaxiom-host/src/session.rs.

use godot::prelude::*;
use blackaxiom_host::{Session, SessionLimits, DEFAULT_BUDGET};
use nexus::{Frontier, NexusError, Value};

use crate::convert::{err, nexus_err, script_result, to_value, to_variant};
use crate::host_world::HostWorld;

fn bad(message: impl Into<String>) -> NexusError {
    NexusError::new(nexus::ErrorCode::InvalidSchema, message)
}

/// The work budget of one tick as the host takes it. A game that names none (0, or less) gets the session's
/// default, as `step` does: a budget of one would show a part one event a tick and leave the rest waiting.
fn budget_of(budget: i64) -> usize {
    if budget < 1 {
        DEFAULT_BUDGET as usize
    } else {
        budget as usize
    }
}

fn frontier_value(f: &Frontier) -> Value {
    Value::map([("revision", f.revision.0.as_str().into()), ("cursor", (f.cursor as i64).into()), ("tick", f.tick.into())])
}

/// The engines this library was built with: the host library's features.
fn features() -> Vec<&'static str> {
    blackaxiom_host::features()
}

/// The host's world slot as the host library takes it: the GDScript node behind `HostWorld`.
fn host_world_of(node: Option<Gd<Node>>) -> Result<Option<Box<dyn blackaxiom_host::HostWorld>>, NexusError> {
    match node {
        Some(node) => Ok(Some(Box::new(HostWorld::new(node)?))),
        None => Ok(None),
    }
}

/// The choosing slot filled by a GDScript node (AGENTS.md rule 3; ANIMUS addendum AN-A002): the kernel's decision
/// request goes to the node's `_decide(request)` as data, and its answer comes back: an index into the request's
/// candidates, or -1 / anything else to decline. The script gets the candidates (in the reference order, with what
/// the actor believes and remembers behind each); it is given no formula. The session logs each request and answer.
#[cfg(feature = "animus")]
struct HostChooser {
    node: Gd<Node>,
}

#[cfg(feature = "animus")]
impl animus::decision::DecisionPoint for HostChooser {
    fn decide(&mut self, request: &animus::decision::DecisionRequest) -> animus::decision::DecisionAnswer {
        let data = request.to_value();
        let v = self.node.clone().call("_decide", &[to_variant(&data)]);
        let count = request.candidate_count();
        match v.get_type() {
            VariantType::INT if v.to::<i64>() >= 0 => animus::decision::DecisionAnswer::Choose((v.to::<i64>() as usize).min(count.saturating_sub(1))),
            _ => animus::decision::DecisionAnswer::Decline,
        }
    }
}

/// A host session over the NEXUS composition: the engines that are compiled in fill their slots through the
/// contract, and a GDScript may fill the world slot (`open(..., host_world)`), the choosing slot (`set_chooser`)
/// or the promotion question (`set_promotion_callback`). Opened from a SCRIBE export folder. Saves and loads through
/// the contract's checkpoints. The Godot binding over `blackaxiom_host::Session`.
#[derive(GodotClass)]
#[class(base=RefCounted, init)]
pub struct BlackAxiomSession {
    session: Option<Session>,
    base: Base<RefCounted>,
}

macro_rules! session {
    ($self:ident) => {
        match $self.session.as_ref() {
            Some(s) => s,
            None => return err("NOT_OPEN", "open an export folder first"),
        }
    };
    ($self:ident, mut) => {
        match $self.session.as_mut() {
            Some(s) => s,
            None => return err("NOT_OPEN", "open an export folder first"),
        }
    };
}

fn graphs_of(graphs: &Variant) -> std::result::Result<Vec<String>, String> {
    match to_value(graphs) {
        Ok(Value::List(l)) => Ok(l.iter().filter_map(|g| g.as_str().map(str::to_string)).collect()),
        Ok(Value::Null) => Ok(Vec::new()),
        Ok(_) => Err("graphs must be an Array of String or null".into()),
        Err(m) => Err(m),
    }
}

/// An error for the host. Two conditions are their own codes, so a host can tell them from an engine's refusal:
/// a changed export (`EXPORT_CHANGED`) and a save that kept no checkpoint for a present slot (`INCOMPLETE_SAVE`).
fn host_err(e: &NexusError) -> Variant {
    const OWN: [&str; 2] = ["EXPORT_CHANGED", "INCOMPLETE_SAVE"];
    for code in OWN {
        if e.message.starts_with(code) {
            return err(code, &e.message);
        }
    }
    nexus_err(e)
}

fn open_result(s: &Session) -> Variant {
    to_variant(&Value::map([
        ("tick", s.tick().into()),
        ("features", Value::List(features().into_iter().map(Value::from).collect())),
        ("slots", s.slots()),
        ("world_hash", s.world_hash().into()),
        ("export_hash", s.export_hash().into()),
    ]))
}

#[godot_api]
impl BlackAxiomSession {
    /// The engines this library was built with: any of `edict`, `animus`, `omen`.
    #[func]
    fn features() -> PackedStringArray {
        features().into_iter().map(GString::from).collect()
    }

    /// Opens `<dir>/<world_id>.*` from a SCRIBE export. `host_world` (a Node) fills the world slot from GDScript;
    /// null uses EDICT when this library has it. `graphs` (Array of String, or null) names the narrative's graphs to start.
    /// Returns `{tick, features, slots, world_hash, export_hash}`.
    #[func]
    fn open(&mut self, dir: GString, world_id: GString, seed: i64, host_world: Option<Gd<Node>>, graphs: Variant) -> Variant {
        let graphs = match graphs_of(&graphs) {
            Ok(g) => g,
            Err(m) => return err("INVALID_SCHEMA", &m),
        };
        match host_world_of(host_world).and_then(|hw| Session::open(&dir.to_string(), &world_id.to_string(), seed.max(0) as u64, hw, &graphs)) {
            Ok(s) => {
                let out = open_result(&s);
                self.session = Some(s);
                out
            }
            Err(e) => nexus_err(&e),
        }
    }

    /// Restores a save block (from `save`) into a session opened afresh from the export. `restart_unsaved` lets a
    /// slot the save could not keep restart from the export, never the agency; otherwise it is refused
    /// (INCOMPLETE_SAVE). Every engine
    /// present restores from its own checkpoint (EDICT, ANIMUS, OMEN).
    /// Returns `{tick, features, slots, world_hash, export_hash, restored, restarted, unsaved, mismatched,
    /// decision_providers_to_register, decision_authorities, claims_lapsed}` (`blackaxiom_host::Session::load`), or
    /// `{error: EXPORT_CHANGED}` when the export is not the one the save was made from. `mismatched` names a slot
    /// whose restore gave another state hash than it saved: reported, not refused, and the host decides what to do
    /// with it.
    #[func]
    fn load(&mut self, dir: GString, world_id: GString, block: Variant, host_world: Option<Gd<Node>>, restart_unsaved: bool) -> Variant {
        let block = match to_value(&block) {
            Ok(v) => v,
            Err(m) => return err("INVALID_SCHEMA", &m),
        };
        match host_world_of(host_world).and_then(|hw| Session::load(&dir.to_string(), &world_id.to_string(), &block, hw, restart_unsaved)) {
            Ok((s, out)) => {
                self.session = Some(s);
                to_variant(&out)
            }
            Err(e) => host_err(&e),
        }
    }

    /// Verify the archived export and compatibility before replacing the current session.
    #[func]
    fn load_migrated(&mut self, dir: GString, world_id: GString, block: Variant, host_world: Option<Gd<Node>>, migration: Variant) -> Variant {
        let result = to_value(&block).map_err(bad).and_then(|save| {
            let policy = to_value(&migration).map_err(bad)?;
            Session::load_migrated(&dir.to_string(), &world_id.to_string(), &save, host_world_of(host_world)?, false, &policy)
        });
        match result {
            Ok((s, report)) => {
                self.session = Some(s);
                to_variant(&report)
            }
            Err(e) => host_err(&e),
        }
    }

    /// The save block (`blackaxiom_host::Session::save`): every present slot's checkpoint, OMEN's included, and the
    /// composition's own record in one `nexus::CoordinatedCheckpoint` (encoded and checksummed), with the tick, the
    /// cursor the agency was shown up to, the schedules and wakes policy, the open narrative requests, the host
    /// intents, the claims, the decision epochs, the seed, the graphs and the export's hash. `unsaved` names a slot
    /// whose checkpoint could not be taken, with the reason; it is empty when every slot saved.
    #[func]
    fn save(&self) -> Variant {
        let s = session!(self);
        match s.save() {
            Ok(v) => to_variant(&v),
            Err(e) => host_err(&e),
        }
    }

    #[cfg(feature = "animus")]
    fn set_chooser(&mut self, node: Option<Gd<Node>>, on: bool) -> Variant {
        let s = session!(self, mut);
        let r = match (on, node) {
            (true, Some(node)) if !node.has_method("_decide") => Err(bad("a host chooser implements _decide(request) -> int")),
            (true, Some(node)) => s.set_decision_point(Box::new(HostChooser { node })),
            (true, None) => Err(bad("a host chooser is a Node")),
            (false, _) => s.clear_decision_point(),
        };
        match r {
            Ok(v) => to_variant(&v),
            Err(e) => nexus_err(&e),
        }
    }

    #[cfg(not(feature = "animus"))]
    fn set_chooser(&mut self, _node: Option<Gd<Node>>, _on: bool) -> Variant {
        err("MISSING_CAPABILITY", "this library was built without the animus feature: nothing asks a chooser")
    }

    /// One coordinated tick (B0 to B7) to `target`. Returns `{tick, world_frontier, submitted: [{intent, receipt}],
    /// refused: [{intent, performs, receipt, applied}], world_events, narrative_epoch, narrative_requests,
    /// routed_requests, host_intents, promoted}`: `submitted` is what the world took at B3 (each intent as routed:
    /// the world command, its mapping filled, the actor's world entity as actor_ref), `refused` what the session kept
    /// back at B2 because the mapping named a parameter the intent lacks (FAILED / INVALID_SCHEMA to the agency).
    /// `budget` is how much one tick may do: how many events a part is shown, how much the world and the actors work.
    /// What is over waits for a later tick. A budget below 1 is "none named" and means the session's default, the one
    /// `step` uses.
    #[func]
    fn step_tick(&mut self, target: i64, budget: i64) -> Variant {
        let s = session!(self, mut);
        match s.step_tick(target, budget_of(budget)) {
            Ok(v) => to_variant(&v),
            Err(e) => nexus_err(&e),
        }
    }

    /// As `step_tick`, to the next tick, with the session's default budget.
    #[func]
    fn step(&mut self) -> Variant {
        let s = session!(self, mut);
        let target = s.tick() + 1;
        match s.step_tick(target, DEFAULT_BUDGET as usize) {
            Ok(v) => to_variant(&v),
            Err(e) => nexus_err(&e),
        }
    }

    /// Every logical tick from the last one stepped up to `target`, one coordinated tick each: an Array of their
    /// reports, in order, each as `step_tick` gives it. A game whose frame covers one tick and one whose frame covers
    /// five get the same ticks. A target already reached gives an empty Array. A tick that fails ends the call with
    /// its error; the reports of the ticks before it are under `reports` in the error's details.
    #[func]
    fn advance_to(&mut self, target: i64, budget: i64) -> Variant {
        let s = session!(self, mut);
        match s.advance_to(target, budget_of(budget)) {
            Ok(v) => to_variant(&v),
            Err(e) => nexus_err(&e),
        }
    }

    /// Names the clock owner: the only caller in whose name a tick is authorized (NEXUS section 11). `step`,
    /// `step_tick` and `advance_to` tick in its name. Returns `{clock_owner}`.
    #[func]
    fn set_clock_owner(&mut self, owner: GString) -> Variant {
        let s = session!(self, mut);
        match s.set_clock_owner(&owner.to_string()) {
            Ok(v) => to_variant(&v),
            Err(e) => nexus_err(&e),
        }
    }

    /// The clock owner, or null when none was named.
    #[func]
    fn clock_owner(&self) -> Variant {
        let s = session!(self);
        s.clock_owner().map(|o| Variant::from(GString::from(o))).unwrap_or_else(Variant::nil)
    }

    /// One coordinated tick called for in `caller`'s name. Only the clock owner authorizes a tick: any other caller
    /// is refused (`NOT_AUTHORISED`) before anything is handed to the world. `step`, `step_tick` and `advance_to`
    /// tick in the owner's name, so a game that wants a stray stepper to fail has each caller name itself here.
    #[func]
    fn step_tick_as(&mut self, caller: GString, target: i64, budget: i64) -> Variant {
        let s = session!(self, mut);
        match s.step_tick_as(&caller.to_string(), target, budget_of(budget)) {
            Ok(v) => to_variant(&v),
            Err(e) => nexus_err(&e),
        }
    }

    /// The commands waiting for their tick, `[{tick, command}]`, in the order they will be handed to the world.
    #[func]
    fn due_commands(&self) -> Variant {
        let s = session!(self);
        to_variant(&s.due_commands())
    }

    /// Holds a part out of the ticks: while it is held the actors are asked nothing and the world events not yet
    /// shown to them wait; the story is asked no epoch and nothing is routed for it; the world and the other part
    /// go on. Nothing of the part's state changes. `part` is `agency` or `narrative`. The hold is in the save.
    #[func]
    fn suspend_part(&mut self, part: GString) -> Variant {
        let s = session!(self, mut);
        match s.suspend_part(&part.to_string()) {
            Ok(v) => to_variant(&v),
            Err(e) => nexus_err(&e),
        }
    }

    /// Lets a held part take part again: at the next tick it is shown every event it waited for, in order and once.
    #[func]
    fn resume_part(&mut self, part: GString) -> Variant {
        let s = session!(self, mut);
        match s.resume_part(&part.to_string()) {
            Ok(v) => to_variant(&v),
            Err(e) => nexus_err(&e),
        }
    }

    /// The parts held out of the ticks: by the game, or the story by the session itself while the world's event
    /// stream has a gap.
    #[func]
    fn suspended_parts(&self) -> Variant {
        let s = session!(self);
        to_variant(&Value::List(s.suspended_parts().iter().map(|p| p.as_str().into()).collect()))
    }

    /// The session's queue and retention limits, `{max_due_commands, max_host_commands, max_retained_outcomes}`.
    #[func]
    fn limits(&self) -> Variant {
        let s = session!(self);
        to_variant(&s.limits().to_value())
    }

    /// Sets the session's queue and retention limits, all three positive. A command over a limit is refused
    /// (`WORK_LIMIT_REACHED`), never dropped unseen. Returns the limits.
    #[func]
    fn set_limits(&mut self, limits: VarDictionary) -> Variant {
        let s = session!(self, mut);
        match to_value(&limits.to_variant()).map_err(|m| bad(m)).and_then(|v| SessionLimits::from_value(&v)).and_then(|l| s.set_limits(l)) {
            Ok(v) => to_variant(&v),
            Err(e) => nexus_err(&e),
        }
    }

    /// The coordinator's limits, `{max_in_flight, max_queue_depth}`.
    #[func]
    fn coordinator_limits(&self) -> Variant {
        let s = session!(self);
        let l = s.coordinator_limits();
        to_variant(&Value::map([("max_in_flight", (l.max_in_flight as i64).into()), ("max_queue_depth", (l.max_queue_depth as i64).into())]))
    }

    /// Sets the coordinator's limits, both positive.
    #[func]
    fn set_coordinator_limits(&mut self, max_in_flight: i64, max_queue_depth: i64) -> Variant {
        let s = session!(self, mut);
        if max_in_flight < 0 || max_queue_depth < 0 {
            return err("INVALID_SCHEMA", "limits must not be negative");
        }
        match s.set_coordinator_limits(max_in_flight as usize, max_queue_depth as usize) {
            Ok(v) => to_variant(&v),
            Err(e) => nexus_err(&e),
        }
    }

    /// How much the actors perceive in one tick: one pass of that many observations, the rest carried to the next
    /// tick, nothing dropped. Positive. Without it the actors perceive, each tick, all the world did.
    #[func]
    fn set_agency_queue_depth(&mut self, max_queue_depth: i64) -> Variant {
        let s = session!(self, mut);
        if max_queue_depth < 0 {
            return err("INVALID_SCHEMA", "max_queue_depth must not be negative");
        }
        match s.set_agency_queue_depth(max_queue_depth as usize) {
            Ok(v) => to_variant(&v),
            Err(e) => nexus_err(&e),
        }
    }

    /// How closely an actor is being watched, 0 to 1000: the game sets it, and the actor's fidelity policy reads it.
    /// Returns `{actor, demand}`.
    #[func]
    fn set_observation_demand(&mut self, actor: GString, demand: i64) -> Variant {
        #[cfg(feature = "animus")]
        {
            let s = session!(self, mut);
            let actor = actor.to_string();
            match s.set_observation_demand(&actor, demand) {
                Ok(()) => to_variant(&Value::map([("actor", actor.as_str().into()), ("demand", demand.into())])),
                Err(e) => nexus_err(&e),
            }
        }
        #[cfg(not(feature = "animus"))]
        {
            let _ = (actor, demand);
            err("UNSUPPORTED", "this library was built without actors")
        }
    }

    /// The interval an optional part takes part at: every `every_n_ticks` logical ticks, counted from `offset`.
    /// `part` is `agency` or `narrative`; the world advances with every tick and has no interval. A part that is not
    /// due in a tick is asked nothing in it, and what it is owed waits for its next tick, handed over once. Returns
    /// `{every_n_ticks, offset}`.
    #[func]
    fn set_schedule(&mut self, part: GString, every_n_ticks: i64, offset: i64) -> Variant {
        let s = session!(self, mut);
        if every_n_ticks < 0 {
            return err("INVALID_SCHEMA", "every_n_ticks must not be negative");
        }
        match s.set_schedule(&part.to_string(), every_n_ticks as u64, offset) {
            Ok(v) => to_variant(&v),
            Err(e) => nexus_err(&e),
        }
    }

    /// The configured intervals, `{part: {every_n_ticks, offset}}`. A part not named takes part in every tick.
    #[func]
    fn schedules(&self) -> Variant {
        let s = session!(self);
        to_variant(&s.schedules())
    }

    /// The wake policy of a part: the types of committed world event that call for it ahead of its interval. When
    /// the world commits one, the part takes part in the next tick, and that tick's report names the event under
    /// `ran.<part>.woken_by`. An empty Array removes the policy. Returns the whole policy, `{part: [event types]}`.
    #[func]
    fn set_wake_policy(&mut self, part: GString, event_types: Variant) -> Variant {
        let s = session!(self, mut);
        let types: Vec<String> = match to_value(&event_types) {
            Ok(Value::List(l)) => {
                let mut types = Vec::with_capacity(l.len());
                for t in l.iter() {
                    match t.as_str() {
                        Some(t) => types.push(t.to_string()),
                        None => return err("INVALID_SCHEMA", "event_types must be an Array of String"),
                    }
                }
                types
            }
            Ok(_) => return err("INVALID_SCHEMA", "event_types must be an Array of String"),
            Err(m) => return err("INVALID_SCHEMA", &m),
        };
        match s.set_wake_policy(&part.to_string(), &types) {
            Ok(v) => to_variant(&v),
            Err(e) => nexus_err(&e),
        }
    }

    /// The wake policy, `{part: [event types]}`.
    #[func]
    fn wake_policy(&self) -> Variant {
        let s = session!(self);
        to_variant(&s.wake_policy())
    }

    /// The game's own wake: `part` takes part in the next tick whatever its interval, and that tick's report names
    /// `reason` under `ran.<part>.woken_by`. Returns `{part, reason}`.
    #[func]
    fn wake(&mut self, part: GString, reason: GString) -> Variant {
        let s = session!(self, mut);
        match s.wake(&part.to_string(), &reason.to_string()) {
            Ok(v) => to_variant(&v),
            Err(e) => nexus_err(&e),
        }
    }

    /// A host command due at a logical tick, as `submit` takes one: kept by the session and handed to the world when
    /// the clock authorizes `tick`, so it takes effect in that tick however many ticks a frame covers. Its receipt
    /// is in that tick's report, under `host_receipts`. A tick already stepped is refused.
    #[func]
    fn submit_at(&mut self, tick: i64, command: VarDictionary) -> Variant {
        let s = session!(self, mut);
        match to_value(&command.to_variant()).map_err(|m| bad(m)).and_then(|c| s.submit_at(tick, &c)) {
            Ok(v) => to_variant(&v),
            Err(e) => nexus_err(&e),
        }
    }

    /// A host command to the world as a NEXUS intent: `{id?, type, params, actor?, effective_tick?}`. Returns its receipt.
    #[func]
    fn submit(&mut self, command: VarDictionary) -> Variant {
        let s = session!(self, mut);
        match to_value(&command.to_variant()).map_err(|m| bad(m)).and_then(|c| s.submit(&c)) {
            Ok(v) => to_variant(&v),
            Err(e) => nexus_err(&e),
        }
    }

    /// A shared query to the world (`{kind: facts|entities_of_type|entity_available|entity_attr|relationship|
    /// observer_knows|world_fact, ...}`, or any kind the world answers). Returns `{frontier, items}`.
    #[func]
    fn query(&self, query: VarDictionary) -> Variant {
        let s = session!(self);
        match to_value(&query.to_variant()).map_err(|m| bad(m)).and_then(|q| s.query("world", &q)) {
            Ok(v) => to_variant(&v),
            Err(e) => nexus_err(&e),
        }
    }

    /// As `query`, to one slot: `target` is `world`, `agency` or `narrative`.
    #[func]
    fn provider_query(&self, target: GString, query: VarDictionary) -> Variant {
        let s = session!(self);
        match to_value(&query.to_variant()).map_err(|m| bad(m)).and_then(|q| s.query(&target.to_string(), &q)) {
            Ok(v) => to_variant(&v),
            Err(e) => nexus_err(&e),
        }
    }

    /// The world's committed events after cursor `after` (through the contract): `{events, next_cursor, frontier}`.
    #[func]
    fn events(&self, after: i64, limit: i64) -> Variant {
        let s = session!(self);
        match s.events(after.max(0) as u64, limit.max(1) as usize) {
            Ok(v) => to_variant(&v),
            Err(e) => nexus_err(&e),
        }
    }

    /// As `events`, for one slot: `target` is `world`, `agency` (ANIMUS's own journal: what its actors chose and
    /// why) or `narrative`.
    #[func]
    fn provider_events(&self, target: GString, after: i64, limit: i64) -> Variant {
        let s = session!(self);
        match s.provider_events(&target.to_string(), after.max(0) as u64, limit.max(1) as usize) {
            Ok(v) => to_variant(&v),
            Err(e) => nexus_err(&e),
        }
    }

    /// The narrative's open requests to the world and the host (B6/B7), as data.
    #[func]
    fn narrative_requests(&self) -> Variant {
        let s = session!(self);
        to_variant(&Value::List(s.narrative_requests()))
    }

    /// The narrative's open requests to the host (the ones the composition does not route to the world):
    /// `[{request_id, instance_id, occurrence_id, target_adapter, action_type, parameters, created_tick, deadline_tick, correlation_id, status}]`.
    #[func]
    fn host_requests(&self) -> Variant {
        let s = session!(self);
        to_variant(&s.host_requests())
    }

    /// An input the narrative accepts under the host's operation id: a task result (`core:record_task_result` with
    /// `{request_id, status, result}`), an acknowledgement, a disposition, suspend, resume.
    #[func]
    fn narrative_input(&mut self, operation_id: GString, input_type: GString, payload: Variant) -> Variant {
        let s = session!(self, mut);
        match to_value(&payload).map_err(|m| bad(m)).and_then(|p| s.narrative_input(&operation_id.to_string(), &input_type.to_string(), p)) {
            Ok(v) => to_variant(&v),
            Err(e) => nexus_err(&e),
        }
    }

    /// The host reports how work it carried out ended: a host intent (a claimed actor's action) is applied to the
    /// agency through the contract (`DecisionCollector::apply_outcome`); a narrative request to the host is recorded
    /// through the narrative's input (`core:record_task_result`). Returns `{operation_id, status, code, route}`.
    #[func]
    fn report_outcome(&mut self, id: GString, ok: bool, code: GString) -> Variant {
        let s = session!(self, mut);
        match s.report_outcome(&id.to_string(), ok, &code.to_string()) {
            Ok(v) => to_variant(&v),
            Err(e) => nexus_err(&e),
        }
    }

    /// Confirm progress under the lease that issued the work.
    #[func]
    fn report_progress_as(&mut self, id: GString, executor: GString, epoch: i64, progress: i64) -> Variant {
        let s = session!(self, mut);
        let Ok(epoch) = u64::try_from(epoch) else { return nexus_err(&bad("negative execution epoch")); };
        match s.report_progress_as(&id.to_string(), &executor.to_string(), epoch, progress) {
            Ok(v) => to_variant(&v),
            Err(e) => nexus_err(&e),
        }
    }

    #[func]
    fn report_outcome_measured(&mut self, id: GString, ok: bool, code: GString, measures: Variant) -> Variant {
        let s = session!(self, mut);
        match to_value(&measures).map_err(bad).and_then(|v| s.report_outcome_measured(&id.to_string(), ok, &code.to_string(), v)) {
            Ok(v) => to_variant(&v),
            Err(e) => nexus_err(&e),
        }
    }

    #[func]
    fn report_outcome_as(&mut self, id: GString, executor: GString, epoch: i64, ok: bool, code: GString, measures: Variant) -> Variant {
        let s = session!(self, mut);
        let Ok(epoch) = u64::try_from(epoch) else { return nexus_err(&bad("negative execution epoch")); };
        match to_value(&measures).map_err(bad).and_then(|v| s.report_outcome_as(&id.to_string(), &executor.to_string(), epoch, ok, &code.to_string(), v)) {
            Ok(v) => to_variant(&v),
            Err(e) => nexus_err(&e),
        }
    }

    #[func]
    fn telemetry(&self) -> Variant {
        to_variant(&session!(self).telemetry())
    }

    #[func]
    fn actor_backlog(&self) -> Variant {
        match session!(self).actor_backlog() {
            Ok(v) => to_variant(&v),
            Err(e) => nexus_err(&e),
        }
    }

    #[func]
    fn retention_policy(&self) -> Variant {
        to_variant(&session!(self).retention_policy())
    }

    #[func]
    fn set_retention_policy(&mut self, changes: Variant) -> Variant {
        let s = session!(self, mut);
        let changes = match to_value(&changes) {
            Ok(v) => v,
            Err(m) => return err("INVALID_SCHEMA", &m),
        };
        match s.set_retention_policy(&changes) {
            Ok(v) => to_variant(&v),
            Err(e) => nexus_err(&e),
        }
    }

    /// Each window is a tick count or null for unlimited history.
    #[func]
    fn set_history_retention(&mut self, world_ticks: Variant, agency_ticks: Variant) -> Variant {
        let s = session!(self, mut);
        let window = |v: &Variant| match to_value(v) {
            Ok(Value::Null) => Ok(None),
            Ok(Value::Int(n)) if n >= 0 => Ok(Some(n as u64)),
            _ => Err(bad("retention requires null or a nonnegative integer")),
        };
        match window(&world_ticks).and_then(|w| s.set_history_retention(w, window(&agency_ticks)?)) {
            Ok(v) => to_variant(&v),
            Err(e) => nexus_err(&e),
        }
    }

    /// The intents the host carries out for its claimed actors, until each has its outcome:
    /// `[{id, actor, action, performs, params, entity, parameters, executor, epoch, state, requested_tick}]` (`params` is the
    /// definition's mapping filled, `parameters` the actor's own; both as the actor gave them under the actor route).
    #[func]
    fn host_intents(&self) -> Variant {
        let s = session!(self);
        to_variant(&s.host_intents())
    }

    /// World receipts for submitted, still-held intents. Match each `operation_id` to the `id` in `host_intents()`.
    #[func]
    fn host_intent_receipts(&self) -> Variant {
        let s = session!(self);
        to_variant(&s.host_intent_receipts())
    }

    /// The host takes an actor: from its next decision, its actions arrive in `host_intents` for `executor` and are
    /// not given to the world. Returns `{actor, executor, changed_now}`.
    #[func]
    fn claim(&mut self, actor: GString, executor: GString) -> Variant {
        let s = session!(self, mut);
        match s.claim(&actor.to_string(), &executor.to_string()) {
            Ok(v) => to_variant(&v),
            Err(e) => nexus_err(&e),
        }
    }

    /// The host gives an actor back; refused while an intent handed over for it has no outcome. Returns `{actor, changed_now}`.
    #[func]
    fn release(&mut self, actor: GString) -> Variant {
        let s = session!(self, mut);
        match s.release(&actor.to_string()) {
            Ok(v) => to_variant(&v),
            Err(e) => nexus_err(&e),
        }
    }

    /// The agency's open (not yet ended) intents whose action starts with `action_prefix`, through its state query:
    /// `[{id, actor, action, target?, parameters, state}]`.
    #[func]
    fn open_intents(&self, action_prefix: GString) -> Variant {
        let s = session!(self);
        match s.open_intents(&action_prefix.to_string()) {
            Ok(v) => to_variant(&v),
            Err(e) => nexus_err(&e),
        }
    }

    /// An intent with the basis behind it (`{id, actor, action, target?, parameters, state, basis}`): the goal, its
    /// terms and the beliefs the action rests on. ANIMUS keeps the basis; its state query does not carry it, so it is
    /// read from the kernel. Null for an unknown intent.
    #[func]
    fn explain(&self, intent_id: GString) -> Variant {
        let s = session!(self);
        match s.explain(&intent_id.to_string()) {
            Ok(v) => to_variant(&v),
            Err(e) => nexus_err(&e),
        }
    }

    /// Registers the node asked "who becomes an actor" when the world commits an event of one of `event_types`:
    /// `_who_becomes_an_actor(question) -> Array` of `{individual, archetype?, agent_id?}`. `question` is
    /// `{event, candidates: [individuals present]}`. Default: nobody.
    #[func]
    fn set_promotion_callback(&mut self, node: Gd<Node>, event_types: Variant) -> Variant {
        let s = session!(self, mut);
        let types = match to_value(&event_types) {
            Ok(Value::List(l)) => l.iter().filter_map(|t| t.as_str().map(str::to_string)).collect(),
            Ok(Value::Null) => Vec::new(),
            Ok(_) => return err("INVALID_SCHEMA", "event_types must be an Array of String"),
            Err(m) => return err("INVALID_SCHEMA", &m),
        };
        if !node.has_method("_who_becomes_an_actor") {
            return err("INVALID_SCHEMA", "a promotion callback implements _who_becomes_an_actor(question) -> Array");
        }
        let answer: Box<dyn FnMut(&Value) -> nexus::Result<Value>> = Box::new(move |question: &Value| {
            let v = node.clone().call("_who_becomes_an_actor", &[to_variant(question)]);
            script_result(&v, "_who_becomes_an_actor")
        });
        match s.set_promotion_callback(answer, &types) {
            Ok(v) => to_variant(&v),
            Err(e) => nexus_err(&e),
        }
    }

    /// The project's promotion declarations, as data (an Array of the project's `promotions` entries): from now on
    /// "who becomes an actor" is answered from them in fixed order when an event of a declared type commits (the
    /// default answer, Bill's ruling of 2026-12-04). A callback set with `set_promotion_callback` answers instead.
    /// Returns `{event_types, rules}`.
    #[func]
    fn set_promotion_rules(&mut self, rules: Variant) -> Variant {
        let s = session!(self, mut);
        let rules = match to_value(&rules) {
            Ok(Value::List(l)) => l,
            Ok(Value::Null) => Vec::new(),
            Ok(_) => return err("INVALID_SCHEMA", "rules must be an Array of the project's promotions entries"),
            Err(m) => return err("INVALID_SCHEMA", &m),
        };
        match s.set_promotion_rules(&rules) {
            Ok(v) => to_variant(&v),
            Err(e) => nexus_err(&e),
        }
    }

    /// Removes the promotion callback: nobody becomes an actor again.
    #[func]
    fn clear_promotion_callback(&mut self) -> Variant {
        let s = session!(self, mut);
        match s.clear_promotion_callback() {
            Ok(v) => to_variant(&v),
            Err(e) => nexus_err(&e),
        }
    }

    /// Every promotion question asked so far: `[{event, candidates, answer, created, refused}]`.
    #[func]
    fn promotions(&self) -> Variant {
        let s = session!(self);
        to_variant(&s.promotions())
    }

    /// The identity map the session knows: each actor with its world individual, `[{actor, entity}]`. The symbol
    /// file's `bindings` at open (SCRIBE cf3e71f), and each actor promoted in play.
    #[func]
    fn actors(&self) -> Variant {
        let s = session!(self);
        to_variant(&s.actors())
    }

    /// The event types any loaded engine content reads. A host that delivers game events uses this at match
    /// start to build a lookup table: an event type not in this set is skipped. Empty means unknown (deliver all).
    #[func]
    fn wanted_event_types(&self) -> Variant {
        let s = session!(self);
        let types: Vec<GString> = s.wanted_event_types().into_iter().map(|t| GString::from(t.as_str())).collect();
        PackedStringArray::from(types.as_slice()).to_variant()
    }

    /// The action definitions in the symbol file that name the world action carrying them out:
    /// `{action: {performs: world command, label, params?, placeholders?}}` (D6): the mapping and its legend as the
    /// file has them.
    #[func]
    fn action_bindings(&self) -> Variant {
        let s = session!(self);
        to_variant(&s.action_bindings())
    }

    /// How an actor's action reaches the world from the next tick: `actor` (the action symbol itself; the default) or
    /// `performs` (the world action its definition names, with its mapping filled and under the actor's world entity).
    /// Returns `{route, bindings}`.
    #[func]
    fn set_action_route(&mut self, route: GString) -> Variant {
        let s = session!(self, mut);
        match s.set_action_route(&route.to_string()) {
            Ok(v) => to_variant(&v),
            Err(e) => nexus_err(&e),
        }
    }

    /// The actors perceive the world's setup: who is where, and what each place offers, as far as each may see it. Call
    /// it after `open` and before the first tick, where the project's `perceive_setup` is on; later it is refused
    /// (`INVALID_TRANSITION`) and changes nothing. A loaded session never needs it. Returns `{ok: true}`.
    #[func]
    fn perceive_setup(&mut self) -> Variant {
        let s = session!(self, mut);
        #[cfg(feature = "animus")]
        let done = s.perceive_setup();
        #[cfg(not(feature = "animus"))]
        let done: nexus::Result<()> = {
            let _ = s;
            Err(nexus::NexusError::new(nexus::ErrorCode::MissingCapability, "this library was built without the animus feature"))
        };
        match done {
            Ok(()) => to_variant(&nexus::Value::map([("ok", true.into())])),
            Err(e) => nexus_err(&e),
        }
    }

    #[func]
    fn tick(&self) -> i64 {
        self.session.as_ref().map_or(0, Session::tick)
    }

    /// The world's frontier: `{revision, cursor, tick}`.
    #[func]
    fn frontier(&self) -> Variant {
        let s = session!(self);
        match s.world_frontier() {
            Ok(f) => to_variant(&frontier_value(&f)),
            Err(e) => nexus_err(&e),
        }
    }

    /// `{world, agency?, narrative?}` state hashes.
    #[func]
    fn state_hashes(&self) -> Variant {
        let s = session!(self);
        to_variant(&s.state_hashes())
    }

    #[func]
    fn slots(&self) -> Variant {
        let s = session!(self);
        to_variant(&s.slots())
    }

    /// The ownership map the composition built from the slots: `[{family, authority, partition?, owner}]`.
    #[func]
    fn ownership(&self) -> Variant {
        let s = session!(self);
        to_variant(&s.ownership())
    }

    /// `{features, world, agency?, narrative?}`: each provider's service descriptor.
    #[func]
    fn describe(&self) -> Variant {
        let s = session!(self);
        to_variant(&s.describe())
    }

    /// The export's symbol file (`blackaxiom.symbols`): the one vocabulary every part uses.
    #[func]
    fn symbols(&self) -> Variant {
        let s = session!(self);
        to_variant(&s.symbols())
    }

    /// Every decision request a host chooser has answered, as data, oldest first, each with the `answer` it gave.
    #[func]
    fn decisions(&self) -> Variant {
        let s = session!(self);
        to_variant(&s.decisions())
    }

    /// The choosing slot, filled by a GDScript node whose `_decide(request) -> int` answers the agency's requests
    /// (-1 declines). From its next decision on, the agency asks the node; the host holds decision authority.
    #[func]
    fn set_host_chooser(&mut self, node: Gd<Node>) -> Variant {
        self.set_chooser(Some(node), true)
    }

    /// Gives the choosing slot back to the agency's own reference mechanisms.
    #[func]
    fn clear_host_chooser(&mut self) -> Variant {
        self.set_chooser(None, false)
    }
}

