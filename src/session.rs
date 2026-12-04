//! `BlackAxiomSession`: the host's session over `nexus::compose::Composition` (NEXUS §7, §11; AGENTS.md rules 1 to 3).
//!
//! The host is an implementor of the engines' slots through the NEXUS contract and never a consumer of an
//! engine's internals. A session is opened from a SCRIBE export folder, read as data: the symbol file (the one
//! vocabulary), and the package of each engine that is compiled in (`cargo build --features ...`). The engines
//! that are present fill their slots through the contract:
//!
//! - EDICT, when compiled in, is the world (`nexus::Provider`, `Advance`, `Checkpoint`); otherwise the world slot
//!   is filled by the host's own code: a GDScript node behind `HostWorld`.
//! - ANIMUS, when compiled in, is the agency (`DecisionCollector` for the composition; its kernel decides at B2
//!   against the world as a `Provider`). Its choosing may be filled by the host: a GDScript node behind
//!   `HostChooser` answers the kernel's decision requests, as data.
//! - OMEN, when compiled in, is the narrative (`NarrativeRunner`; it reads the world through `ProviderView`).
//!
//! The composition builds the ownership map from the slots, drives B0 to B7, and enforces AUTH-001 and AUTH-005.
//! Everything a script hands in or reads out is Dictionaries and Arrays. Errors return `{error, message}` and are
//! never thrown.
//!
//! The surface a game needs beyond a tick (the Corvasse adapter's eleven calls, over the contract and no link):
//!
//! - `save()` / `load()`: every present slot's `nexus::Checkpoint` export in one `nexus::CoordinatedCheckpoint`
//!   (checksummed, content-hash locked), with the tick, the cursor the agency has been shown up to, the open
//!   narrative requests, the host intents and the claims. A changed export is refused (`EXPORT_CHANGED`). A slot
//!   with no checkpoint (a build or an engine without it) is named in the block's `unsaved` and refused on load unless
//!   the host accepts that it restarts from the export (OMEN restores since omen 0ab967e). Named gaps: the composition's own read cursor, its outstanding requests and the
//!   coordinator's tick are private and in no checkpoint (NEXUS §18), so the session keeps the cursor it observed
//!   at B4 and resumes the world's reads from it after a restore, and the requests are saved as a record only.
//! - `report_outcome(id, ok, code)`: a host-carried action's result to the agency through
//!   `DecisionCollector::apply_outcome`, or a narrative request's result through the narrative's input
//!   (`core:record_task_result`).
//! - `host_requests()`, `host_intents()`, `claim(actor, executor)`, `release(actor)`: the narrative's requests to
//!   the host, and an actor whose actions the host carries out itself (held back from the world; a route with no
//!   fencing epoch: NEXUS's hand-over procedure, §13, is a message and no procedure yet).
//! - `open_intents(prefix)`, `explain(id)`: the agency's open intents through its state query (the contract), and
//!   each one's basis from the kernel (ANIMUS keeps it; its state query does not carry it).
//! - `set_promotion_callback(node, event_types)`: when the world commits an event of a registered type, "who
//!   becomes an actor" goes to the node's `_who_becomes_an_actor(question)` with the event and the candidate
//!   individuals as data, before the agency is shown the event. Default: nobody. Each answer is created through
//!   `agent.create` and registered as an actor. link's promotion rules and belief copy (D4-1, D4-4) stay in link.
//! - `action_bindings()`, `set_action_route(route)`, `actors()`: the action definitions in the symbol file that name
//!   the world action carrying them out (`performs`, D6), and the identity map (`bindings`: actor -> world entity).
//!   With the route `performs`, an actor's action reaches the world as that world action, its parameters the
//!   definition's mapping filled (`performs {command, params}`, SCRIBE cf3e71f: `{name}` is the intent's parameter,
//!   `$actor`/`{actor}` the acting actor's world entity, `$account` its account, other text as written) and its
//!   `actor_ref` that entity; a mapping that names a parameter the intent lacks refuses the intent (`refused` in the
//!   tick report, FAILED / INVALID_SCHEMA to the agency, nothing sent). A definition that names the command alone
//!   (a `performs` string, a file written before cf3e71f) is still accepted: the action is routed under that name with
//!   the intent's parameters and actor as they are (D4-2: the mapping and the identity are data in the symbol file now).
//!
//! Also: the composition applies the receipts the world gives at B3; a world that queues its commands (EDICT)
//! answers finally only after its tick, and that receipt is the agency's outcome (NEXUS §12.2), so the session
//! polls it after the tick and applies it. NEXUS lacks that step in `Composition::step_tick`.

use godot::prelude::*;
use nexus::ownership::{Grant, Slots};
#[cfg(feature = "animus")]
use nexus::ownership::Authority;
use nexus::{Checkpoint, ComponentCheckpoint, CoordinatedCheckpoint, DecisionCollector, ErrorCode, Frontier, NarrativeRunner, NexusError, Observer, Provider, Receipt, Result, ServiceDescriptor, Tick, TickReport, Value};
#[cfg(feature = "animus")]
use nexus::Status;
#[cfg(feature = "omen")]
use nexus::contract::INPUT_RECORD_TASK_RESULT;
use std::collections::BTreeMap;

use crate::convert::{err, nexus_err, to_value, to_variant};
#[cfg(feature = "animus")]
use crate::convert::script_result;
use crate::host_world::HostWorld;

/// The host's name as an issuer of commands and the holder of decision authority while a chooser is set.
pub const HOST_ISSUER: &str = "host:game";
/// The host owns the clock (NEXUS §11): it calls `step_tick`.
pub const CLOCK: &str = "host:clock";
const DEFAULT_BUDGET: i64 = 1000;
const SAVE_FORMAT: &str = "blackaxiom.session_save";

fn bad(message: impl Into<String>) -> NexusError {
    NexusError::new(ErrorCode::InvalidSchema, message)
}

/// The engines this library was built with (the cargo features), for a script to show.
pub fn features() -> Vec<&'static str> {
    #[allow(unused_mut)]
    let mut v = Vec::new();
    #[cfg(feature = "edict")]
    v.push("edict");
    #[cfg(feature = "animus")]
    v.push("animus");
    #[cfg(feature = "omen")]
    v.push("omen");
    #[cfg(feature = "settlement")]
    v.push("settlement");
    v
}

// ------------------------------------------------------------------------------------------------------- the slots

pub(crate) enum WorldKind {
    #[cfg(feature = "edict")]
    Edict(edict::World),
    Host(HostWorld),
}

/// The world slot. The composition keeps its read cursor private and in no checkpoint (NEXUS §18), so the session
/// records the cursor the agency has been shown up to, and after a restore the world's reads resume from it
/// (`resume`) until the first coordinated tick after the restore has run. The host's own `events()` reads are
/// never resumed.
pub(crate) struct WorldSlot {
    kind: WorldKind,
    resume: std::cell::Cell<Option<u64>>,
}

macro_rules! world_as {
    ($scrut:expr, $w:ident => $e:expr) => {
        match $scrut {
            #[cfg(feature = "edict")]
            WorldKind::Edict($w) => $e,
            WorldKind::Host($w) => $e,
        }
    };
}

impl Provider for WorldSlot {
    fn describe(&self) -> ServiceDescriptor {
        world_as!(&self.kind, w => Provider::describe(w))
    }
    fn get_frontier(&self, scope: &str) -> Result<nexus::Frontier> {
        world_as!(&self.kind, w => Provider::get_frontier(w, scope))
    }
    fn query_at(&self, frontier: Option<&nexus::Frontier>, query: &Value, observer: &Observer) -> Result<nexus::provider::ProjectionPage> {
        world_as!(&self.kind, w => Provider::query_at(w, frontier, query, observer))
    }
    fn read_events(&self, scope: &str, after: nexus::Cursor, through: Option<nexus::Cursor>, filter: &nexus::EventFilter, observer: &Observer, limit: usize) -> Result<nexus::provider::EventPage> {
        let after = self.resume.get().map_or(after, |r| r.max(after));
        world_as!(&self.kind, w => Provider::read_events(w, scope, after, through, filter, observer, limit))
    }
    fn validate(&self, intent: &nexus::Intent) -> Result<nexus::provider::ValidationResult> {
        world_as!(&self.kind, w => Provider::validate(w, intent))
    }
    fn submit(&mut self, intent: &nexus::Intent) -> Result<Receipt> {
        world_as!(&mut self.kind, w => Provider::submit(w, intent))
    }
    fn status(&self, operation_id: &str) -> Result<Receipt> {
        world_as!(&self.kind, w => Provider::status(w, operation_id))
    }
    fn cancel(&mut self, operation_id: &str, reason: &str) -> Result<Receipt> {
        world_as!(&mut self.kind, w => Provider::cancel(w, operation_id, reason))
    }
}

impl nexus::Advance for WorldSlot {
    fn advance_to(&mut self, target: Tick, budget: usize) -> Result<nexus::Frontier> {
        world_as!(&mut self.kind, w => nexus::Advance::advance_to(w, target, budget))
    }
}

impl Checkpoint for WorldSlot {
    fn state_hash(&self) -> String {
        world_as!(&self.kind, w => Checkpoint::state_hash(w))
    }
    fn export_checkpoint(&self) -> Result<Value> {
        world_as!(&self.kind, w => Checkpoint::export_checkpoint(w))
    }
    fn restore_checkpoint(&mut self, checkpoint: &Value) -> Result<()> {
        world_as!(&mut self.kind, w => Checkpoint::restore_checkpoint(w, checkpoint))
    }
}

/// How an actor's action reaches the world: as the action symbol itself (`actor`, the default: a host world may
/// take it, and EDICT refuses it), or as the world action its definition names (`performs`, D6).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ActionRoute {
    Actor,
    Performs,
}

impl ActionRoute {
    fn as_str(self) -> &'static str {
        match self {
            ActionRoute::Actor => "actor",
            ActionRoute::Performs => "performs",
        }
    }
}

/// An actor action's `performs` as its definition in the symbol file carries it (D6): the world command, and (since
/// SCRIBE cf3e71f) the parameter mapping to fill (`{command, params}`, with a `placeholders` legend). A definition
/// written before that names the command alone (a string): the action is routed under that name with the intent's
/// parameters and actor as they are, and `params` is `None`.
#[derive(Clone, Debug)]
pub(crate) struct Performs {
    pub command: String,
    pub params: Option<Value>,
}


/// The agency slot: ANIMUS's kernel as the composition's decision collector, with what it last put to the world,
/// the decision requests a host chooser answered, the actors the host carries (claims), and the promotion question.
#[cfg(feature = "animus")]
pub(crate) struct Agency {
    pub kernel: animus::AnimusKernel,
    /// The intents the kernel returned at the last B2 that went to the world, in the order the composition
    /// submitted them at B3.
    pub last_intents: Vec<nexus::Intent>,
    /// Every decision request a host chooser has answered, as data, oldest first.
    pub decisions: std::rc::Rc<std::cell::RefCell<Vec<Value>>>,
    /// The route an actor's action takes to the world, and the symbol file's `performs` (action -> world command and
    /// its parameter mapping).
    pub route: ActionRoute,
    pub performs: BTreeMap<String, Performs>,
    /// The intents of the last B2 the session refused (its action's mapping could not be filled), with the receipt the
    /// agency got as the outcome after the tick. None of them reaches the world.
    pub refused: Vec<Refused>,
    /// Actors whose actions the host carries out (actor -> executor). Their intents are held back from the world.
    pub claimed: BTreeMap<String, String>,
    /// Held intents not yet reported (intent id -> data for the host).
    pub host_intents: BTreeMap<String, Value>,
    /// The promotion question's callback, with the event types it is asked about and every question asked.
    pub promotion: Option<Promotion>,
    /// Actors promoted at the last B4: (actor, individual, event id). The session registers them after the tick.
    pub promoted: Vec<(String, String, String)>,
}

/// An intent the session refused at B2: its action's mapping named a parameter the intent lacks.
#[cfg(feature = "animus")]
#[derive(Clone)]
pub(crate) struct Refused {
    pub intent: nexus::Intent,
    /// The world command the action's definition names.
    pub performs: String,
    /// What the agency got as the outcome: FAILED, INVALID_SCHEMA, the parameter named in the message.
    pub receipt: Receipt,
    /// Whether the agency took the receipt.
    pub applied: bool,
}

#[cfg(feature = "animus")]
pub(crate) struct Promotion {
    pub node: Gd<Node>,
    pub event_types: std::collections::BTreeSet<String>,
    pub asked: std::rc::Rc<std::cell::RefCell<Vec<Value>>>,
}

#[cfg(feature = "animus")]
impl Agency {
    /// The data the host gets for a held intent: the actor's action and its own parameters, the world command its
    /// definition names with the mapping filled (`params`; null when the definition names none), the actor's world
    /// entity, and the executor that carries it out.
    fn host_intent_value(i: &nexus::Intent, actor: &str, actor_action: &str, performs: Option<&Performs>, params: &Value, entity: &str, executor: &str) -> Value {
        Value::map([
            ("id", i.operation_id.as_str().into()),
            ("actor", actor.into()),
            ("action", actor_action.into()),
            ("performs", performs.map_or(Value::Null, |p| p.command.as_str().into())),
            ("params", params.clone()),
            ("entity", entity.into()),
            ("parameters", i.parameters.clone()),
            ("executor", executor.into()),
            ("state", "running".into()),
            ("requested_tick", i.effective_tick.unwrap_or(0).into()),
        ])
    }

    /// The acting actor's world entity, or the actor id itself when it has none.
    fn entity_of(&self, actor: &str) -> String {
        self.kernel.agents.get(actor).map_or_else(|| actor.to_string(), animus::AgentRecord::entity_id)
    }

    fn world_entity(world: &str, entity: &str) -> Result<nexus::RecordRef> {
        let id = nexus::QualifiedId::parse(entity)?;
        nexus::RecordRef::new(world, id.namespace(), id.local())
    }

    /// Puts the promotion question for `e` to the callback and creates each actor it names through the contract.
    fn ask_promotion(p: &mut Promotion, kernel: &mut animus::AnimusKernel, e: &nexus::Event, promoted: &mut Vec<(String, String, String)>) -> Result<()> {
        let candidates: Vec<Value> = e
            .payload
            .get("witnesses")
            .and_then(Value::as_list)
            .map(|l| l.iter().filter_map(|w| w.as_str().map(Value::from)).collect())
            .unwrap_or_else(|| e.subject_ids.iter().map(|s| Value::from(s.as_str())).collect());
        let question = Value::map([
            ("event", e.to_value()),
            ("candidates", Value::List(candidates)),
        ]);
        let v = p.node.clone().call("_who_becomes_an_actor", &[to_variant(&question)]);
        let answer = script_result(&v, "_who_becomes_an_actor")?;
        let list = match &answer {
            Value::Null => Vec::new(),
            Value::List(l) => l.clone(),
            _ => return Err(bad("_who_becomes_an_actor answers an Array of {individual, archetype?, agent_id?}")),
        };
        let mut m = match question {
            Value::Map(m) => m,
            _ => unreachable!(),
        };
        let mut created: Vec<Value> = Vec::new();
        let mut refused = Vec::new();
        for who in list {
            let (individual, archetype, agent_id) = match &who {
                Value::Str(s) => (s.clone(), "default".to_string(), default_agent_id(s)),
                Value::Map(d) => {
                    let Some(ind) = d.get("individual").and_then(Value::as_str) else {
                        refused.push(Value::map([("answer", who.clone()), ("code", "INVALID_SCHEMA".into()), ("message", "no individual".into())]));
                        continue;
                    };
                    (ind.to_string(), d.get("archetype").and_then(Value::as_str).unwrap_or("default").to_string(), d.get("agent_id").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| default_agent_id(ind)))
                }
                _ => {
                    refused.push(Value::map([("answer", who.clone()), ("code", "INVALID_SCHEMA".into()), ("message", "not an individual".into())]));
                    continue;
                }
            };
            let entity = match Self::world_entity(&e.source, &individual) {
                Ok(entity) => entity,
                Err(err) => {
                    refused.push(Value::map([("individual", individual.as_str().into()), ("code", err.code.as_str().into()), ("message", err.message.into())]));
                    continue;
                }
            };
            if kernel.agents.values().any(|actor| actor.world_entity.as_ref() == Some(&entity)) {
                refused.push(Value::map([("individual", individual.as_str().into()), ("code", "DUPLICATE_CONFLICT".into()), ("message", "already an actor".into())]));
                continue;
            }
            let intent = nexus::Intent {
                operation_id: format!("host:promote:{}:{agent_id}", e.event_id),
                issuer_id: HOST_ISSUER.into(),
                actor_ref: None,
                action_type: animus::vocabulary::message::AGENT_CREATE.into(),
                schema_version: 1,
                effective_tick: None,
                expected_revisions: Default::default(),
                execution_epoch: None,
                parameters: Value::map([("agent_id", agent_id.as_str().into()), ("archetype", archetype.as_str().into())]),
            };
            match Provider::submit(kernel, &intent) {
                Ok(r) if r.status == Status::Completed => {
                    created.push(agent_id.as_str().into());
                    promoted.push((agent_id.clone(), individual.clone(), e.event_id.clone()));
                    kernel.agents.get_mut(&agent_id).expect("completed agent.create registered the actor").world_entity = Some(entity);
                }
                Ok(r) => refused.push(Value::map([("individual", individual.as_str().into()), ("agent_id", agent_id.as_str().into()), ("code", r.code.map_or(Value::Null, |c| c.as_str().into())), ("message", r.message.as_str().into())])),
                Err(err) => refused.push(Value::map([("individual", individual.as_str().into()), ("agent_id", agent_id.as_str().into()), ("code", err.code.as_str().into()), ("message", err.message.as_str().into())])),
            }
        }
        m.insert("answer".into(), answer);
        m.insert("created".into(), Value::List(created));
        m.insert("refused".into(), Value::List(refused));
        p.asked.borrow_mut().push(Value::Map(m));
        Ok(())
    }
}

/// The actor id for a world individual when the host names none: `agent:<local id>`.
#[cfg(feature = "animus")]
fn default_agent_id(individual: &str) -> String {
    format!("agent:{}", individual.rsplit(':').next().unwrap_or(individual))
}

/// The choosing slot filled by the host (AGENTS.md rule 3; ANIMUS addendum AN-A002): the kernel's decision request
/// goes to the node's `_decide(request)` as data, and its answer comes back: an index into the request's candidates,
/// or -1 / null to decline. The script gets the candidates (in the reference order, with what the actor believes
/// and remembers behind each); it is given no formula.
#[cfg(feature = "animus")]
pub(crate) struct HostChooser {
    node: Gd<Node>,
    log: std::rc::Rc<std::cell::RefCell<Vec<Value>>>,
}

#[cfg(feature = "animus")]
impl animus::decision::DecisionPoint for HostChooser {
    fn decide(&mut self, request: &animus::decision::DecisionRequest) -> animus::decision::DecisionAnswer {
        let data = request.to_value();
        let v = self.node.clone().call("_decide", &[to_variant(&data)]);
        let count = request.candidate_count();
        let answer = match v.get_type() {
            VariantType::INT if v.to::<i64>() >= 0 => animus::decision::DecisionAnswer::Choose((v.to::<i64>() as usize).min(count.saturating_sub(1))),
            _ => animus::decision::DecisionAnswer::Decline,
        };
        let mut entry = data.clone();
        if let Value::Map(m) = &mut entry {
            m.insert("answer".into(), match answer {
                animus::decision::DecisionAnswer::Choose(i) => (i as i64).into(),
                animus::decision::DecisionAnswer::Decline => Value::Int(-1),
            });
        }
        self.log.borrow_mut().push(entry);
        answer
    }
}

#[cfg(feature = "animus")]
impl DecisionCollector for Agency {
    /// B2: each intent the kernel took is routed. Under `performs`, an action whose definition names a world command
    /// goes to the world as that command, its parameters the definition's mapping filled with the intent's parameters
    /// and the actor's world entity, under that entity as `actor_ref` (what link's template did). A mapping that names
    /// a parameter the intent lacks refuses the intent (link's rule): a FAILED / INVALID_SCHEMA receipt is its
    /// outcome, applied to the agency after the tick, and nothing goes to the world. A claimed actor's action is held
    /// for the host instead, with the mapping filled beside the actor's own parameters. The kernel's own requests to
    /// the world on the actor's behalf (its beliefs, goals, memberships and relationships: world commands, not one of
    /// the package's actions) go to the world whoever carries the actor out: execution authority is over an actor's
    /// actions, not over the writes the state's owner takes from agency (AUTH-004; addendum A3).
    fn collect_decisions(&mut self, tx_id: &str, tick: Tick, world: &dyn Provider, observer: &Observer, budget: usize) -> Result<Vec<nexus::Intent>> {
        let intents = animus::AnimusKernel::collect_decisions(&mut self.kernel, tx_id, tick, world, observer, budget)?;
        let mut to_world = Vec::new();
        self.refused.clear();
        for mut i in intents {
            let actor_action = i.action_type.clone();
            let actor = i.actor_ref.clone().unwrap_or_default();
            let entity = self.entity_of(&actor);
            let mut performs: Option<&Performs> = None;
            let mut params = Value::Null;
            if self.route == ActionRoute::Performs {
                if let Some(p) = self.performs.get(&actor_action) {
                    let filled = match &p.params {
                        None => Ok(i.parameters.clone()),
                        Some(t) => fill(t, &i.parameters, &entity),
                    };
                    match filled {
                        Ok(f) => {
                            if p.params.is_some() {
                                i.parameters = f.clone();
                            }
                            i.action_type = p.command.clone();
                            i.actor_ref = Some(entity.clone());
                            params = f;
                            performs = Some(p);
                        }
                        Err(e) => {
                            let mut receipt = Receipt::new(&i.operation_id, Status::Failed);
                            receipt.code = Some(ErrorCode::InvalidSchema);
                            receipt.message = e.message.clone();
                            self.refused.push(Refused { intent: i, performs: p.command.clone(), receipt, applied: false });
                            continue;
                        }
                    }
                }
            }
            let is_action = self.kernel.actions.iter().any(|a| a.id == actor_action);
            match self.claimed.get(&actor) {
                Some(executor) if is_action => {
                    let v = Self::host_intent_value(&i, &actor, &actor_action, performs, &params, &entity, executor);
                    self.host_intents.insert(i.operation_id.clone(), v);
                }
                _ => to_world.push(i),
            }
        }
        self.last_intents = to_world.clone();
        Ok(to_world)
    }
    fn commit_decisions(&mut self, tx_id: &str) -> Result<()> {
        animus::AnimusKernel::commit_decisions(&mut self.kernel, tx_id)
    }
    fn abort_decisions(&mut self, tx_id: &str) -> Result<()> {
        animus::AnimusKernel::abort_decisions(&mut self.kernel, tx_id)
    }
    /// B4: the promotion question first (so a new actor is shown the event that promoted it), then the events.
    fn observe_events(&mut self, events: &[nexus::Event]) -> Result<()> {
        let mut promoted = std::mem::take(&mut self.promoted);
        if let Some(p) = self.promotion.as_mut() {
            let types = p.event_types.clone();
            for e in events.iter().filter(|e| types.contains(&e.event_type)) {
                Self::ask_promotion(p, &mut self.kernel, e, &mut promoted)?;
            }
        }
        self.promoted = promoted;
        animus::AnimusKernel::observe_events(&mut self.kernel, events)
    }
    fn apply_outcome(&mut self, receipt: &Receipt) -> Result<()> {
        DecisionCollector::apply_outcome(&mut self.kernel, receipt)
    }
}

// ------------------------------------------------------------------------------------------------------- the session

pub(crate) struct Session {
    pub session_id: String,
    composition: nexus::Composition,
    world: WorldSlot,
    #[cfg(feature = "animus")]
    pub agency: Option<Agency>,
    #[cfg(feature = "omen")]
    narrative: Option<omen::OmenDomain>,
    observer: Observer,
    symbols: Value,
    slots: Slots,
    next_op: u64,
    #[cfg(feature = "animus")]
    actors: Vec<String>,
    /// A host chooser holds decision authority for every actor (AUTH-005).
    #[cfg(feature = "animus")]
    host_chooser: bool,
    /// What the session was opened with, and the hash of the export (a save is refused on another export).
    seed: u64,
    graphs: Vec<String>,
    export_hash: String,
    /// Each present slot's content (its package file) by instance id, for the checkpoint's content-hash lock.
    content_hashes: BTreeMap<String, String>,
    /// The cursor the agency has been shown up to: the composition's own read cursor is private.
    world_cursor: u64,
    /// Narrative requests routed to the world and not yet answered, as the tick reports showed them (a record: the
    /// composition's own list is private).
    outstanding: Vec<Value>,
    route: ActionRoute,
}

fn read_json(path: &str) -> Result<Value> {
    if !godot::classes::FileAccess::file_exists(path) {
        return Err(NexusError::new(ErrorCode::UnknownReference, format!("cannot read {path}")));
    }
    text_to_value(&godot::classes::FileAccess::get_file_as_string(path).to_string(), path)
}

fn text_to_value(text: &str, path: &str) -> Result<Value> {
    nexus::json::parse(text).map_err(|e| NexusError::new(e.code, format!("{path}: {}", e.message)))
}

/// The action definitions in a `blackaxiom.symbols` file that name the world action carrying them out: the world
/// command, and the parameter mapping to fill when the definition carries one (`performs {command, params}`, SCRIBE
/// cf3e71f). A definition that names the command alone (a string, a file written before cf3e71f) is accepted with no
/// mapping: the action is routed under that name with the intent's parameters as they are.
fn performs_of(symbols: &Value) -> BTreeMap<String, Performs> {
    let mut out = BTreeMap::new();
    for s in symbols.get("symbols").and_then(Value::as_list).unwrap_or(&[]) {
        if s.get("kind").and_then(Value::as_str) != Some("action") {
            continue;
        }
        let Some(id) = s.get("id").and_then(Value::as_str) else { continue };
        let Some(p) = s.get("definition").and_then(|d| d.get("performs")) else { continue };
        let performs = match p {
            Value::Str(command) => Performs { command: command.to_string(), params: None },
            Value::Map(_) => {
                let Some(command) = p.get("command").and_then(Value::as_str).filter(|c| !c.is_empty()) else { continue };
                Performs { command: command.to_string(), params: Some(p.get("params").cloned().unwrap_or_else(|| Value::Map(Default::default()))) }
            }
            _ => continue,
        };
        out.insert(id.to_string(), performs);
    }
    out
}

/// The identity map in a `blackaxiom.symbols` file (`bindings`, SCRIBE cf3e71f): each actor's world entity. Empty for
/// a file written before it.
fn bindings_of(symbols: &Value) -> BTreeMap<String, String> {
    symbols
        .get("bindings")
        .and_then(Value::as_map)
        .map(|m| m.iter().filter_map(|(k, v)| v.as_str().map(|e| (k.clone(), e.to_string()))).collect())
        .unwrap_or_default()
}

/// Fills a `performs.params` mapping as its legend says (the authored form, which is link's template's): a whole
/// `{name}` is the intent's parameter `name` (its value); `{name}` inside text is that parameter as a string; a whole
/// `$actor` or `{actor}` is the acting actor's world entity; a whole `$account` is `account:` and that entity; any other
/// text (another `$word` too, and a number) is kept as written. A `{name}` the intent lacks, or one left in text
/// (a parameter that is not a string), fails the intent (link's rule): nothing is guessed.
#[cfg(any(feature = "animus", test))]
fn fill(template: &Value, params: &Value, actor: &str) -> Result<Value> {
    Ok(match template {
        Value::Str(s) if s == "$actor" => actor.into(),
        Value::Str(s) if s == "$account" => format!("account:{actor}").into(),
        Value::Str(s) if s.contains('{') => {
            let whole = s.strip_prefix('{').and_then(|r| r.strip_suffix('}')).filter(|n| !n.contains('{'));
            match whole {
                Some("actor") => actor.into(),
                Some(name) => params.get(name).cloned().ok_or_else(|| NexusError::new(ErrorCode::InvalidSchema, format!("the intent has no parameter {name}")))?,
                None => {
                    let mut out = s.replace("{actor}", actor);
                    if let Some(m) = params.as_map() {
                        for (k, v) in m {
                            if let Some(t) = v.as_str() {
                                out = out.replace(&format!("{{{k}}}"), t);
                            }
                        }
                    }
                    if out.contains('{') {
                        return Err(NexusError::new(ErrorCode::InvalidSchema, format!("unfilled parameter in {s}")));
                    }
                    out.into()
                }
            }
        }
        Value::Map(m) => Value::Map(m.iter().map(|(k, v)| Ok((k.clone(), fill(v, params, actor)?))).collect::<Result<_>>()?),
        Value::List(l) => Value::List(l.iter().map(|v| fill(v, params, actor)).collect::<Result<_>>()?),
        other => other.clone(),
    })
}

impl Session {
    /// Opens a session from an export folder: `<dir>/<world_id>.symbols.json` and the packages of the engines
    /// present. The world slot is the host's node when one is given, else EDICT when compiled in.
    #[allow(clippy::too_many_arguments)]
    pub fn open(dir: &str, world_id: &str, seed: u64, host_world: Option<Gd<Node>>, graphs: &[String]) -> Result<Session> {
        Self::open_routed(dir, world_id, seed, host_world, graphs, ActionRoute::Actor)
    }

    #[allow(clippy::too_many_arguments)]
    fn open_routed(dir: &str, world_id: &str, seed: u64, host_world: Option<Gd<Node>>, graphs: &[String], route: ActionRoute) -> Result<Session> {
        let session_id = format!("host:{world_id}");
        let symbols = read_json(&format!("{dir}/{world_id}.symbols.json"))?;
        if symbols.get("format").and_then(Value::as_str) != Some("blackaxiom.symbols") {
            return Err(bad(format!("{dir}/{world_id}.symbols.json is not a blackaxiom.symbols file")));
        }
        let performs = performs_of(&symbols);
        let bindings = bindings_of(&symbols);
        let mut export_parts: BTreeMap<String, Value> = BTreeMap::new();
        export_parts.insert("symbols".into(), symbols.clone());
        let mut content_hashes = BTreeMap::new();

        // The world.
        let (world, world_content): (WorldSlot, Option<Value>) = match host_world {
            Some(node) => {
                let w = HostWorld::new(node)?;
                (WorldSlot { kind: WorldKind::Host(w), resume: Default::default() }, None)
            }
            None => {
                #[cfg(feature = "edict")]
                {
                    let path = format!("{dir}/{world_id}.edictpack.json");
                    let v = read_json(&path).map_err(|e| NexusError::new(e.code, format!("{} (no host world was given)", e.message)))?;
                    let mut pkg = edict::WorldPackage::from_value(&v)?;
                    pkg.seed = seed;
                    (WorldSlot { kind: WorldKind::Edict(pkg.instantiate(false)?), resume: Default::default() }, Some(v))
                }
                #[cfg(not(feature = "edict"))]
                {
                    let _ = (dir, world_id, seed);
                    return Err(NexusError::new(ErrorCode::MissingCapability, "no world: this library was built without the edict feature, and no host world node was given"));
                }
            }
        };
        let world_instance = Provider::describe(&world).instance_id;
        if let Some(v) = world_content {
            export_parts.insert("world".into(), v.clone());
            content_hashes.insert(world_instance.clone(), nexus::json::hash(&v));
        }

        // The agency.
        #[cfg(feature = "animus")]
        let (agency, agency_content) = match read_json(&format!("{dir}/{world_id}.animuspack.json")) {
            Ok(v) => {
                let mut kernel = animus::content::AgentPackage::from_value(&v)?.instantiate()?;
                for (actor, entity) in &bindings {
                    if let Some(record) = kernel.agents.get_mut(actor) {
                        record.world_entity = Some(Agency::world_entity(&world_instance, entity)?);
                    }
                }
                (Some(Agency { kernel, last_intents: Vec::new(), decisions: Default::default(), route, performs: performs.clone(), refused: Vec::new(), claimed: BTreeMap::new(), host_intents: BTreeMap::new(), promotion: None, promoted: Vec::new() }), Some(v))
            }
            Err(_) => (None, None),
        };
        #[cfg(not(feature = "animus"))]
        let agency: Option<()> = None;
        #[cfg(feature = "animus")]
        if let (Some(a), Some(v)) = (&agency, agency_content) {
            export_parts.insert("agency".into(), v.clone());
            content_hashes.insert(Provider::describe(&a.kernel).instance_id, nexus::json::hash(&v));
        }

        // The narrative.
        #[cfg(feature = "omen")]
        let (narrative, narrative_content) = match read_json(&format!("{dir}/{world_id}.cngpack.json")) {
            Ok(v) => {
                let pack = omen::load::content_pack(&v)?;
                let wd = Provider::describe(&world);
                // What the narrative may ask of this composition: the world's capabilities and the host's. A
                // disclosure (OMEN request_disclosure, capability presentation.disclose) is not the world's: the
                // composition routes it to the host, and the session hands it over in host_requests() and answers it
                // through report_outcome(), so the session advertises it (AT-46), as link's EdictView did for the
                // game. Nothing else stands behind it.
                let mut caps = wd.capabilities.clone();
                caps.insert(nexus::cap::PRESENTATION_DISCLOSE.to_string());
                let mut dom = omen::OmenDomain::create_domain(omen::DomainConfig::new(world_id, &wd.instance_id, seed), pack, &caps)?;
                for (i, g) in graphs.iter().enumerate() {
                    dom.instantiate_graph(g, std::collections::BTreeMap::new(), &format!("host:{i}"))?;
                }
                (Some(dom), Some(v))
            }
            Err(_) => (None, None),
        };
        #[cfg(not(feature = "omen"))]
        let narrative: Option<()> = None;
        #[cfg(feature = "omen")]
        if let (Some(n), Some(v)) = (&narrative, narrative_content) {
            export_parts.insert("narrative".into(), v.clone());
            content_hashes.insert(Provider::describe(n).instance_id, nexus::json::hash(&v));
        }

        // Who fills which slot, and the ownership map the composition builds from it (NEXUS §7).
        #[cfg(feature = "animus")]
        let actors: Vec<String> = agency.iter().flat_map(|a| a.kernel.agents.keys().cloned().collect::<Vec<_>>()).collect();
        #[cfg(not(feature = "animus"))]
        let actors: Vec<String> = Vec::new();
        // A build without a slot never reads these; the cfg arms above still bind them.
        #[cfg(not(feature = "animus"))]
        let _ = (&performs, &bindings, &agency, &actors);
        #[cfg(not(feature = "omen"))]
        let _ = &narrative;
        let slots = Slots {
            clock: CLOCK.into(),
            world: Some(world_instance),
            #[cfg(feature = "animus")]
            agency: agency.as_ref().map(|a| Provider::describe(&a.kernel).instance_id),
            #[cfg(not(feature = "animus"))]
            agency: None,
            #[cfg(feature = "omen")]
            narrative: narrative.as_ref().map(|n| Provider::describe(n).instance_id),
            #[cfg(not(feature = "omen"))]
            narrative: None,
            host: Some(HOST_ISSUER.into()),
            physical: None,
            coordinator: Some(session_id.clone()),
        };
        #[allow(unused_mut)]
        let mut providers: Vec<&dyn Provider> = vec![&world];
        #[cfg(feature = "animus")]
        if let Some(a) = &agency {
            providers.push(&a.kernel);
        }
        #[cfg(feature = "omen")]
        if let Some(n) = &narrative {
            providers.push(n);
        }
        #[allow(unused_mut)]
        let mut composition = nexus::Composition::new(&session_id, &slots, &providers)?;
        // AUTH-005: one decision controller per actor. The agency holds it while it decides; a host chooser takes it over.
        #[cfg(feature = "animus")]
        if let Some(a) = &agency {
            let controller = Provider::describe(&a.kernel).instance_id;
            for actor in &actors {
                composition.register_decision_controller(actor, &controller)?;
            }
        }

        Ok(Session {
            session_id,
            composition,
            world,
            #[cfg(feature = "animus")]
            agency,
            #[cfg(feature = "omen")]
            narrative,
            observer: Observer::unrestricted(HOST_ISSUER),
            symbols,
            slots,
            next_op: 0,
            #[cfg(feature = "animus")]
            actors,
            #[cfg(feature = "animus")]
            host_chooser: false,
            seed,
            graphs: graphs.to_vec(),
            export_hash: nexus::json::hash(&Value::Map(export_parts)),
            content_hashes,
            world_cursor: 0,
            outstanding: Vec::new(),
            route,
        })
    }

    pub fn tick(&self) -> Tick {
        Provider::get_frontier(&self.world, "world").map(|f| f.tick).unwrap_or(0)
    }

    /// One coordinated tick (B0 to B7) to `target`.
    pub fn step_tick(&mut self, target: Tick, budget: usize) -> Result<Value> {
        #[cfg(feature = "animus")]
        let agency: Option<&mut dyn DecisionCollector> = self.agency.as_mut().map(|a| a as &mut dyn DecisionCollector);
        #[cfg(not(feature = "animus"))]
        let agency: Option<&mut dyn DecisionCollector> = None;
        #[cfg(feature = "omen")]
        let narrative: Option<&mut dyn NarrativeRunner> = self.narrative.as_mut().map(|n| n as &mut dyn NarrativeRunner);
        #[cfg(not(feature = "omen"))]
        let narrative: Option<&mut dyn NarrativeRunner> = None;
        let mut report = match self.composition.step_tick(&mut self.world, agency, narrative, &self.observer, target, budget) {
            Ok(r) => r,
            Err(e) => {
                // The composition aborted the agency's provisional state: nothing of this B2 was routed.
                #[cfg(feature = "animus")]
                if let Some(a) = self.agency.as_mut() {
                    a.refused.clear();
                    a.last_intents.clear();
                }
                return Err(e);
            }
        };
        let promoted = self.after_tick(&mut report);
        Ok(self.report_value(&report, &promoted))
    }

    /// What the composition leaves to the host after a tick: the world's final answer to a queued intent as the
    /// agency's outcome (NEXUS §12.2), the cursor the agency was shown up to, the open narrative requests, the
    /// actors promoted at B4, and the end of the read resumption after a restore.
    fn after_tick(&mut self, report: &mut TickReport) -> Vec<(String, String, String)> {
        #[cfg(feature = "animus")]
        if let Some(a) = self.agency.as_mut() {
            // The intents the session refused at B2: the agency takes their outcome now that its state is committed.
            let refused = a.refused.clone();
            for r in &refused {
                let applied = DecisionCollector::apply_outcome(a, &r.receipt).is_ok();
                if let Some(x) = a.refused.iter_mut().find(|x| x.intent.operation_id == r.intent.operation_id) {
                    x.applied = applied;
                }
            }
            for r in report.submitted_receipts.iter_mut() {
                if r.status.is_terminal() {
                    continue;
                }
                if let Ok(answer) = Provider::status(&self.world, &r.operation_id) {
                    if answer.status.is_terminal() {
                        let _ = DecisionCollector::apply_outcome(a, &answer);
                        *r = answer;
                    }
                }
            }
        }
        for e in &report.world_events {
            self.world_cursor = self.world_cursor.max(e.sequence);
        }
        for r in &report.routed_requests {
            let Some(rid) = r.get("request_id") else { continue };
            if r.get("status").is_some() {
                self.outstanding.retain(|o| o.get("request_id") != Some(rid));
            } else if !self.outstanding.iter().any(|o| o.get("request_id") == Some(rid)) {
                self.outstanding.push(r.clone());
            }
        }
        #[cfg(feature = "animus")]
        let promoted = {
            let mut promoted = Vec::new();
            if let Some(a) = self.agency.as_mut() {
                promoted = std::mem::take(&mut a.promoted);
                let controller = if self.host_chooser { HOST_ISSUER.to_string() } else { Provider::describe(&a.kernel).instance_id };
                for (actor, _, _) in &promoted {
                    if !self.actors.contains(actor) {
                        self.actors.push(actor.clone());
                        let _ = self.composition.register_decision_controller(actor, &controller);
                    }
                }
            }
            promoted
        };
        #[cfg(not(feature = "animus"))]
        let promoted: Vec<(String, String, String)> = Vec::new();
        self.world.resume.set(None);
        promoted
    }

    /// The tick report as data, with each intent the agency returned at B2 beside the receipt the world gave it at B3
    /// (or its final answer), the intents held for the host, and the actors promoted at B4.
    fn report_value(&self, report: &TickReport, promoted: &[(String, String, String)]) -> Value {
        let mut submitted = Vec::new();
        #[cfg(feature = "animus")]
        for (i, r) in report.submitted_receipts.iter().enumerate() {
            let intent = self.agency.as_ref().and_then(|a| a.last_intents.get(i)).map(nexus::Intent::to_value).unwrap_or(Value::Null);
            submitted.push(Value::map([("intent", intent), ("receipt", r.to_value())]));
        }
        #[cfg(not(feature = "animus"))]
        for r in &report.submitted_receipts {
            submitted.push(Value::map([("intent", Value::Null), ("receipt", r.to_value())]));
        }
        let promoted = Value::List(promoted.iter().map(|(actor, individual, ev)| Value::map([("actor", actor.as_str().into()), ("individual", individual.as_str().into()), ("event_id", ev.as_str().into())])).collect());
        #[cfg(feature = "animus")]
        let refused = Value::List(self.agency.iter().flat_map(|a| a.refused.iter()).map(|r| Value::map([("intent", r.intent.to_value()), ("performs", r.performs.as_str().into()), ("receipt", r.receipt.to_value()), ("applied", r.applied.into())])).collect());
        #[cfg(not(feature = "animus"))]
        let refused = Value::List(Vec::new());
        Value::map([
            ("tick", report.tick.into()),
            ("world_frontier", report.world_frontier.as_ref().map(frontier_value).unwrap_or(Value::Null)),
            ("submitted", Value::List(submitted)),
            ("refused", refused),
            ("world_events", Value::List(report.world_events.iter().map(nexus::Event::to_value).collect())),
            ("narrative_epoch", report.narrative_epoch.clone().unwrap_or(Value::Null)),
            ("narrative_requests", Value::List(report.narrative_requests.clone())),
            ("routed_requests", Value::List(report.routed_requests.clone())),
            ("host_intents", self.host_intents()),
            ("promoted", promoted),
        ])
    }

    /// A host command to the world, `{id?, type, params, actor?, effective_tick?}`: the world (the owner) validates
    /// and commits it; the receipt says what it did. Not `Composition::submit_as`: the host requests, it does not own.
    pub fn submit(&mut self, command: &Value) -> Result<Value> {
        let ty = command.get("type").or_else(|| command.get("action_type")).and_then(Value::as_str).ok_or_else(|| bad("a command needs a type"))?;
        self.next_op += 1;
        let id = command.get("id").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| format!("host:{}:{}", self.tick(), self.next_op));
        let intent = nexus::Intent {
            operation_id: id,
            issuer_id: HOST_ISSUER.into(),
            actor_ref: command.get("actor").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string),
            action_type: ty.to_string(),
            schema_version: 1,
            effective_tick: command.get("effective_tick").and_then(Value::as_int),
            expected_revisions: Default::default(),
            execution_epoch: None,
            parameters: command.get("params").or_else(|| command.get("parameters")).cloned().unwrap_or_else(|| Value::Map(Default::default())),
        };
        Ok(Provider::submit(&mut self.world, &intent)?.to_value())
    }

    fn provider(&self, target: &str) -> Result<&dyn Provider> {
        match target {
            "world" => Ok(&self.world),
            #[cfg(feature = "animus")]
            "agency" => self.agency.as_ref().map(|a| &a.kernel as &dyn Provider).ok_or_else(|| NexusError::new(ErrorCode::MissingCapability, "no agency in this session")),
            #[cfg(feature = "omen")]
            "narrative" => self.narrative.as_ref().map(|n| n as &dyn Provider).ok_or_else(|| NexusError::new(ErrorCode::MissingCapability, "no narrative in this session")),
            other => Err(NexusError::new(ErrorCode::UnknownReference, format!("no provider {other:?}: world, agency or narrative"))),
        }
    }

    /// A query through the contract: the shared query kinds (`nexus::SharedQuery`) and whatever else the provider answers.
    pub fn query(&self, target: &str, query: &Value) -> Result<Value> {
        let page = self.provider(target)?.query_at(None, query, &self.observer)?;
        Ok(Value::map([("frontier", frontier_value(&page.frontier)), ("items", Value::List(page.items))]))
    }

    pub fn events(&self, after: nexus::Cursor, limit: usize) -> Result<Value> {
        self.provider_events("world", after, limit)
    }

    /// A slot's journal after cursor `after`, through the contract: `{events, next_cursor, frontier}`. `target` is
    /// `world` (as `events`), `agency` (ANIMUS's own record of what its actors chose and why: goal selections,
    /// plans, dispatches, refusals) or `narrative`. A host reads a slot's journal to show or explain it; nothing is
    /// resumed for the host's own reads.
    pub fn provider_events(&self, target: &str, after: nexus::Cursor, limit: usize) -> Result<Value> {
        let scope = match target {
            "world" => nexus::journal::WORLD,
            "agency" => nexus::journal::DECISION,
            "narrative" => nexus::journal::NARRATIVE,
            _ => nexus::journal::WORLD,
        };
        let page = self.provider(target)?.read_events(scope, after, None, &nexus::EventFilter::any(), &self.observer, limit)?;
        Ok(Value::map([
            ("events", Value::List(page.events.iter().map(nexus::Event::to_value).collect())),
            ("next_cursor", (page.next_cursor as i64).into()),
            ("frontier", frontier_value(&page.frontier)),
        ]))
    }

    pub fn narrative_requests(&self) -> Vec<Value> {
        #[cfg(feature = "omen")]
        if let Some(n) = &self.narrative {
            return NarrativeRunner::pending_requests(n);
        }
        Vec::new()
    }

    pub fn narrative_input(&mut self, operation_id: &str, input_type: &str, payload: Value) -> Result<Value> {
        #[cfg(feature = "omen")]
        if let Some(n) = self.narrative.as_mut() {
            return Ok(NarrativeRunner::submit_narrative_input(n, operation_id, input_type, payload)?.to_value());
        }
        #[cfg(not(feature = "omen"))]
        let _ = (operation_id, input_type, payload);
        Err(NexusError::new(ErrorCode::MissingCapability, "no narrative in this session"))
    }

    /// Fills the choosing slot with a GDScript node (`_decide(request) -> int`). The host takes decision authority
    /// for every actor (AUTH-005) and the kernel's requests go to the node from its next decision on.
    #[cfg(feature = "animus")]
    pub fn set_host_chooser(&mut self, node: Gd<Node>) -> Result<Value> {
        let Some(a) = self.agency.as_mut() else {
            return Err(NexusError::new(ErrorCode::MissingCapability, "no agency in this session: nothing asks a chooser"));
        };
        if !node.has_method("_decide") {
            return Err(bad("a host chooser implements _decide(request) -> int"));
        }
        let log: std::rc::Rc<std::cell::RefCell<Vec<Value>>> = Default::default();
        a.kernel.set_decision_point(HostChooser { node, log: log.clone() });
        a.decisions = log;
        self.host_chooser = true;
        for actor in self.actors.clone() {
            self.composition.ownership.transfer(nexus::ownership::family::DECISIONS, Authority::Decision, Some(&actor), HOST_ISSUER)?;
        }
        Ok(Value::map([("ok", true.into()), ("actors", (self.actors.len() as i64).into())]))
    }

    #[cfg(feature = "animus")]
    pub fn clear_host_chooser(&mut self) -> Result<Value> {
        let Some(a) = self.agency.as_mut() else {
            return Err(NexusError::new(ErrorCode::MissingCapability, "no agency in this session"));
        };
        if a.kernel.take_decision_point().is_some() {
            self.host_chooser = false;
            let controller = Provider::describe(&a.kernel).instance_id;
            for actor in self.actors.clone() {
                self.composition.ownership.transfer(nexus::ownership::family::DECISIONS, Authority::Decision, Some(&actor), &controller)?;
            }
        }
        Ok(Value::map([("ok", true.into())]))
    }

    pub fn state_hashes(&self) -> Value {
        let mut m = BTreeMap::new();
        m.insert("world".to_string(), Checkpoint::state_hash(&self.world).into());
        #[cfg(feature = "animus")]
        if let Some(a) = &self.agency {
            m.insert("agency".to_string(), Checkpoint::state_hash(&a.kernel).into());
        }
        #[cfg(feature = "omen")]
        if let Some(n) = &self.narrative {
            m.insert("narrative".to_string(), omen::OmenDomain::state_hash(n).into());
        }
        Value::Map(m)
    }

    pub fn describe(&self) -> Value {
        let mut m = BTreeMap::new();
        m.insert("session_id".to_string(), self.session_id.as_str().into());
        m.insert("features".to_string(), Value::List(features().into_iter().map(Value::from).collect()));
        m.insert("world".to_string(), Provider::describe(&self.world).to_value());
        #[cfg(feature = "animus")]
        if let Some(a) = &self.agency {
            m.insert("agency".to_string(), Provider::describe(&a.kernel).to_value());
        }
        #[cfg(feature = "omen")]
        if let Some(n) = &self.narrative {
            m.insert("narrative".to_string(), Provider::describe(n).to_value());
        }
        Value::Map(m)
    }

    pub fn symbols(&self) -> Value {
        self.symbols.clone()
    }

    pub fn slots(&self) -> Value {
        Value::map([
            ("clock", self.slots.clock.as_str().into()),
            ("world", self.slots.world.as_deref().map_or(Value::Null, Value::from)),
            ("agency", self.slots.agency.as_deref().map_or(Value::Null, Value::from)),
            ("narrative", self.slots.narrative.as_deref().map_or(Value::Null, Value::from)),
            ("host", self.slots.host.as_deref().map_or(Value::Null, Value::from)),
            ("physical", self.slots.physical.as_deref().map_or(Value::Null, Value::from)),
            ("coordinator", self.slots.coordinator.as_deref().map_or(Value::Null, Value::from)),
        ])
    }

    /// The ownership map's grants: `[{family, authority, partition?, owner}]`.
    pub fn ownership(&self) -> Value {
        Value::List(self.composition.ownership.grants().map(Grant::to_value).collect())
    }

    /// Every decision request a host chooser has answered, as data, with the answer given.
    pub fn decisions(&self) -> Value {
        #[cfg(feature = "animus")]
        if let Some(a) = &self.agency {
            return Value::List(a.decisions.borrow().clone());
        }
        Value::List(Vec::new())
    }

    // ---------------------------------------------------------------------------------------- action bindings (D6)

    /// The action definitions in the symbol file that name the world action carrying them out:
    /// `{action: {performs: world command, label, params?, placeholders?}}`: `params` is the authored parameter mapping
    /// (when the definition carries one) and `placeholders` its legend, both as the file has them.
    pub fn action_bindings(&self) -> Value {
        let mut out = BTreeMap::new();
        for s in self.symbols.get("symbols").and_then(Value::as_list).unwrap_or(&[]) {
            if s.get("kind").and_then(Value::as_str) != Some("action") {
                continue;
            }
            let Some(id) = s.get("id").and_then(Value::as_str) else { continue };
            let Some(p) = s.get("definition").and_then(|d| d.get("performs")) else { continue };
            let (command, params, placeholders) = match p {
                Value::Str(c) => (c.to_string(), None, None),
                Value::Map(_) => (
                    p.get("command").and_then(Value::as_str).unwrap_or_default().to_string(),
                    Some(p.get("params").cloned().unwrap_or_else(|| Value::Map(Default::default()))),
                    s.get("definition").and_then(|d| d.get("placeholders")).cloned(),
                ),
                _ => continue,
            };
            let mut m: BTreeMap<String, Value> = BTreeMap::new();
            m.insert("performs".into(), command.into());
            m.insert("label".into(), s.get("label").cloned().unwrap_or(Value::Null));
            if let Some(v) = params {
                m.insert("params".into(), v);
            }
            if let Some(v) = placeholders {
                m.insert("placeholders".into(), v);
            }
            out.insert(id.to_string(), Value::Map(m));
        }
        Value::Map(out)
    }

    /// How an actor's action reaches the world from the next tick: `actor` (the action symbol itself) or `performs`
    /// (the world action its definition names, with its mapping filled, when it names one). Returns `{route, bindings}`.
    pub fn set_action_route(&mut self, route: &str) -> Result<Value> {
        let route = match route {
            "actor" => ActionRoute::Actor,
            "performs" => ActionRoute::Performs,
            other => return Err(bad(format!("an action route is actor or performs, not {other:?}"))),
        };
        self.route = route;
        #[cfg(feature = "animus")]
        if let Some(a) = self.agency.as_mut() {
            a.route = route;
        }
        Ok(Value::map([("route", route.as_str().into()), ("bindings", (self.action_bindings().as_map().map_or(0, |m| m.len()) as i64).into())]))
    }

    // ---------------------------------------------------------------------------------------- host intents, claims

    /// The intents the host carries out for its claimed actors, until it reports each one's outcome.
    pub fn host_intents(&self) -> Value {
        #[cfg(feature = "animus")]
        if let Some(a) = &self.agency {
            return Value::List(a.host_intents.values().cloned().collect());
        }
        Value::List(Vec::new())
    }

    /// The host takes an actor at a barrier (NEXUS §13): the kernel hands the actor's activity over to `executor`
    /// with a fencing epoch (the old executor's epoch is fenced from here), the execution authority moves in the
    /// ownership map, and from its next decision its actions arrive in `host_intents` and are not given to the
    /// world. The result carries the epoch.
    pub fn claim(&mut self, actor: &str, executor: &str) -> Result<Value> {
        #[cfg(feature = "animus")]
        {
            let Some(a) = self.agency.as_mut() else {
                return Err(NexusError::new(ErrorCode::MissingCapability, "no agency in this session: nothing to claim"));
            };
            if !a.kernel.agents.contains_key(actor) {
                return Err(NexusError::new(ErrorCode::UnknownReference, format!("{actor} is not an actor")));
            }
            if executor.is_empty() || executor == animus::DEFAULT_EXECUTOR {
                return Err(bad("a claim names the host's own executor"));
            }
            let lease = a.kernel.fidelity.leases.current(actor).cloned().ok_or_else(|| NexusError::new(ErrorCode::NotAuthorised, format!("{actor} holds no execution lease")))?;
            if lease.holder == executor {
                return Err(NexusError::new(ErrorCode::PreconditionFailed, format!("{actor} is already {executor}'s")));
            }
            let req = Self::handover(&self.composition.coordinator.session_id, &a.kernel, actor, executor, lease.epoch, "claim")?;
            let r = self.composition.hand_off(&mut a.kernel, req)?;
            a.claimed.insert(actor.to_string(), executor.to_string());
            Ok(Value::map([("actor", actor.into()), ("executor", executor.into()), ("epoch", ((lease.epoch + 1) as i64).into()), ("changed_now", true.into()), ("receipt", r.to_value())]))
        }
        #[cfg(not(feature = "animus"))]
        {
            let _ = (actor, executor);
            Err(NexusError::new(ErrorCode::MissingCapability, "this library was built without the animus feature: nothing to claim"))
        }
    }

    /// The hand-over request for `actor` to `executor` from the epoch it is at (NEXUS §13), its checkpoint taken at
    /// the safe point the barrier is.
    #[cfg(feature = "animus")]
    fn handover(session_id: &str, kernel: &animus::AnimusKernel, actor: &str, executor: &str, revoked_epoch: u64, why: &str) -> Result<nexus::HandoffRequest> {
        let checkpoint = nexus::ActivityHandoff::execution_checkpoint(kernel, actor)?;
        Ok(nexus::HandoffRequest {
            actor_id: actor.into(),
            operation_id: format!("{session_id}:{why}:{actor}:{}", revoked_epoch + 1),
            from_executor: checkpoint.get("executor").and_then(Value::as_str).unwrap_or_default().to_string(),
            to_executor: executor.into(),
            revoked_epoch,
            granted_epoch: revoked_epoch + 1,
            checkpoint_version: animus::CHECKPOINT_VERSION,
            checkpoint,
            resource_claims: Vec::new(),
        })
    }

    /// The host gives an actor back. Every intent handed over for it must have its outcome reported first.
    pub fn release(&mut self, actor: &str) -> Result<Value> {
        #[cfg(feature = "animus")]
        {
            let Some(a) = self.agency.as_mut() else {
                return Err(NexusError::new(ErrorCode::MissingCapability, "no agency in this session"));
            };
            if a.claimed.remove(actor).is_none() {
                return Err(NexusError::new(ErrorCode::PreconditionFailed, format!("{actor} is not claimed")));
            }
            if let Some(open) = a.host_intents.values().find(|i| i.get("actor").and_then(Value::as_str) == Some(actor)) {
                let id = open.get("id").and_then(Value::as_str).unwrap_or_default().to_string();
                a.claimed.insert(actor.to_string(), String::new());
                return Err(NexusError::new(ErrorCode::PreconditionFailed, format!("report the outcome of {id} before releasing {actor}")));
            }
            // Back to the kernel's own executor, at the next epoch (NEXUS §13).
            let lease = a.kernel.fidelity.leases.current(actor).cloned().ok_or_else(|| NexusError::new(ErrorCode::NotAuthorised, format!("{actor} holds no execution lease")))?;
            let req = Self::handover(&self.composition.coordinator.session_id, &a.kernel, actor, animus::DEFAULT_EXECUTOR, lease.epoch, "release")?;
            let r = self.composition.hand_off(&mut a.kernel, req)?;
            a.claimed.remove(actor);
            Ok(Value::map([("actor", actor.into()), ("epoch", ((lease.epoch + 1) as i64).into()), ("changed_now", true.into()), ("receipt", r.to_value())]))
        }
        #[cfg(not(feature = "animus"))]
        {
            let _ = actor;
            Err(NexusError::new(ErrorCode::MissingCapability, "this library was built without the animus feature: nothing to release"))
        }
    }

    /// The narrative's open requests to the host (not the ones the composition routes to the world), as data.
    pub fn host_requests(&self) -> Value {
        Value::List(self.narrative_requests().into_iter().filter(|r| r.get("target_adapter").and_then(Value::as_str) != Some("world")).collect())
    }

    /// The host reports how a host intent or a narrative request ended.
    pub fn report_outcome(&mut self, id: &str, ok: bool, code: &str) -> Result<Value> {
        #[cfg(feature = "animus")]
        {
            let held = self.agency.as_ref().map_or(false, |a| a.host_intents.contains_key(id));
            if held {
                return self.report_host_intent(id, ok, code);
            }
        }
        #[cfg(feature = "omen")]
        {
            let pending = self.narrative.as_ref().map(|n| NarrativeRunner::pending_requests(n)).unwrap_or_default();
            let open = pending.iter().find(|r| r.get("request_id").and_then(Value::as_str) == Some(id) && r.get("target_adapter").and_then(Value::as_str) != Some("world"));
            if let (Some(r), Some(n)) = (open, self.narrative.as_mut()) {
                let status = if ok { "completed" } else { "failed" };
                let payload = Value::map([
                    ("request_id", id.into()),
                    ("status", status.into()),
                    ("result", Value::map([("code", code.into())])),
                    ("action_type", r.get("action_type").cloned().unwrap_or(Value::Null)),
                ]);
                let receipt = NarrativeRunner::submit_narrative_input(n, &format!("{id}:result"), INPUT_RECORD_TASK_RESULT, payload)?;
                return Ok(Value::map([
                    ("operation_id", id.into()),
                    ("status", receipt.status.as_str().into()),
                    ("code", receipt.code.map_or(Value::Null, |c| c.as_str().into())),
                    ("route", "narrative_request".into()),
                ]));
            }
        }
        #[cfg(all(not(feature = "animus"), not(feature = "omen")))]
        let _ = (id, ok, code);
        Err(NexusError::new(ErrorCode::UnknownReference, format!("{id} is not awaiting a host outcome")))
    }

    /// A host intent's result to the agency through the contract (`DecisionCollector::apply_outcome`).
    #[cfg(feature = "animus")]
    fn report_host_intent(&mut self, id: &str, ok: bool, code: &str) -> Result<Value> {
        let a = self.agency.as_mut().ok_or_else(|| NexusError::new(ErrorCode::MissingCapability, "no agency in this session"))?;
        if !a.kernel.intents.contains_key(id) {
            a.host_intents.remove(id);
            return Err(NexusError::new(ErrorCode::UnknownReference, format!("{id} is not an intent of the agency")));
        }
        let mut receipt = Receipt::new(id, if ok { Status::Completed } else { Status::Failed });
        receipt.code = ErrorCode::parse(code);
        receipt.message = code.to_string();
        DecisionCollector::apply_outcome(a, &receipt)?;
        a.host_intents.remove(id);
        Ok(Value::map([
            ("operation_id", id.into()),
            ("status", receipt.status.as_str().into()),
            ("code", code.into()),
            ("route", "host_intent".into()),
        ]))
    }

    // ---------------------------------------------------------------------- open intents, explain (the basis)

    /// The agency's state through its own query (`kind: state`): every intent with its status, the beliefs, the plans.
    fn agency_state(&self) -> Result<Value> {
        let page = self.provider("agency")?.query_at(None, &Value::map([("kind", "state".into())]), &self.observer)?;
        Ok(page.items.into_iter().next().unwrap_or(Value::Null))
    }

    /// The actor's intent as the host reads it: `{id, actor, action, target?, parameters, state}`.
    #[allow(unused_variables)]
    fn intent_value(id: &str, v: &Value, basis: Option<Value>) -> Value {
        let mut m: BTreeMap<String, Value> = BTreeMap::new();
        m.insert("id".into(), id.into());
        m.insert("actor".into(), v.get("agent_id").cloned().unwrap_or(Value::Null));
        m.insert("action".into(), v.get("action_type").cloned().unwrap_or(Value::Null));
        m.insert("parameters".into(), v.get("parameters").cloned().unwrap_or(Value::Null));
        m.insert("state".into(), v.get("status").cloned().unwrap_or(Value::Null));
        if let Some(target) = v.get("parameters").and_then(|p| p.get("target")) {
            m.insert("target".into(), target.clone());
        }
        if let Some(b) = basis {
            m.insert("basis".into(), b);
        }
        Value::Map(m)
    }

    /// The agency's open intents (not yet ended) whose action starts with `action_prefix`, through the contract.
    pub fn open_intents(&self, action_prefix: &str) -> Result<Value> {
        let state = self.agency_state()?;
        let Some(intents) = state.get("intents").and_then(Value::as_map) else {
            return Err(NexusError::new(ErrorCode::MissingCapability, "the agency's state query carries no intents"));
        };
        let mut out = Vec::new();
        for (id, v) in intents {
            let status = v.get("status").and_then(Value::as_str).unwrap_or_default();
            let terminal = matches!(status, "rejected" | "committed" | "failed" | "cancelled");
            let action = v.get("action_type").and_then(Value::as_str).unwrap_or_default();
            if !terminal && action.starts_with(action_prefix) {
                out.push(Self::intent_value(id, v, None));
            }
        }
        Ok(Value::List(out))
    }

    /// An intent with the basis behind it: the goal, its terms, and the beliefs the action rests on (ANIMUS keeps the
    /// basis; its state query does not carry it, so it is read from the kernel). Null for an unknown intent.
    pub fn explain(&self, intent_id: &str) -> Result<Value> {
        let state = self.agency_state()?;
        let Some(v) = state.get("intents").and_then(|i| i.get(intent_id)).cloned() else {
            return Ok(Value::Null);
        };
        #[cfg(feature = "animus")]
        let basis = self.agency.as_ref().and_then(|a| a.kernel.intent_basis.get(intent_id).cloned());
        #[cfg(not(feature = "animus"))]
        let basis = None;
        Ok(Self::intent_value(intent_id, &v, basis))
    }

    // --------------------------------------------------------------------------------------- the promotion question

    /// Registers the node asked "who becomes an actor" (`_who_becomes_an_actor(question) -> Array`) for committed
    /// world events of the given types. Default, with no callback or an empty answer: nobody.
    pub fn set_promotion_callback(&mut self, node: Gd<Node>, event_types: &[String]) -> Result<Value> {
        #[cfg(feature = "animus")]
        {
            let Some(a) = self.agency.as_mut() else {
                return Err(NexusError::new(ErrorCode::MissingCapability, "no agency in this session: nobody could become an actor"));
            };
            if !node.has_method("_who_becomes_an_actor") {
                return Err(bad("a promotion callback implements _who_becomes_an_actor(question) -> Array"));
            }
            let mut types: std::collections::BTreeSet<String> = event_types.iter().cloned().collect();
            types.retain(|t| !t.is_empty());
            a.promotion = Some(Promotion { node, event_types: types.clone(), asked: Default::default() });
            Ok(Value::map([("event_types", Value::List(types.into_iter().map(Value::from).collect()))]))
        }
        #[cfg(not(feature = "animus"))]
        {
            let _ = (node, event_types);
            Err(NexusError::new(ErrorCode::MissingCapability, "this library was built without the animus feature: nobody can become an actor"))
        }
    }

    pub fn clear_promotion_callback(&mut self) -> Result<Value> {
        #[cfg(feature = "animus")]
        {
            let Some(a) = self.agency.as_mut() else {
                return Err(NexusError::new(ErrorCode::MissingCapability, "no agency in this session"));
            };
            let asked = a.promotion.take().map_or(0, |p| p.asked.borrow().len());
            Ok(Value::map([("ok", true.into()), ("asked", (asked as i64).into())]))
        }
        #[cfg(not(feature = "animus"))]
        {
            Err(NexusError::new(ErrorCode::MissingCapability, "this library was built without the animus feature"))
        }
    }

    /// Every promotion question asked so far, with the answer and what was created or refused.
    pub fn promotions(&self) -> Value {
        #[cfg(feature = "animus")]
        if let Some(a) = &self.agency {
            return Value::List(a.promotion.as_ref().map(|p| p.asked.borrow().clone()).unwrap_or_default());
        }
        Value::List(Vec::new())
    }

    /// The identity map the session knows: each actor with its world individual, `[{actor, entity}]`: the symbol
    /// file's `bindings` at open, and each actor promoted in play.
    pub fn actors(&self) -> Value {
        #[cfg(feature = "animus")]
        {
            return Value::List(self.agency.iter().flat_map(|a| a.kernel.agents.values())
                .filter(|actor| actor.world_entity.is_some())
                .map(|actor| Value::map([("actor", actor.agent_id.as_str().into()), ("entity", actor.entity_id().into())]))
                .collect());
        }
        #[cfg(not(feature = "animus"))]
        {
            Value::List(Vec::new())
        }
    }

    // ---------------------------------------------------------------------------------------- save and load

    /// One slot's entry in the coordinated checkpoint: its Checkpoint export under its descriptor, its state hash,
    /// its frontier, the content it was opened from, and (the world) the cursor the agency was shown up to.
    fn component<C: Checkpoint + Provider>(&self, scope: &str, p: &C, cursor: u64) -> Result<ComponentCheckpoint> {
        let d = p.describe();
        Ok(ComponentCheckpoint {
            instance_id: d.instance_id.clone(),
            engine_type: d.engine_type,
            engine_version: d.engine_version,
            content_hash: self.content_hashes.get(&d.instance_id).cloned().unwrap_or_default(),
            state_hash: p.state_hash(),
            frontier: p.get_frontier(scope)?,
            unread_suffix_start: cursor,
            payload: p.export_checkpoint()?,
        })
    }

    /// The save block: every present slot's checkpoint in one `nexus::CoordinatedCheckpoint` (encoded, checksummed),
    /// with what the session must restore beside the slots and the hash of the export. A slot with no checkpoint
    /// export is named in `unsaved`, with the reason.
    pub fn save(&self) -> Result<Value> {
        let tick = self.tick();
        let mut cp = CoordinatedCheckpoint::new(&self.session_id, tick);
        let mut components = Vec::new();
        let mut unsaved = Vec::new();
        let mut put = |slot: &str, r: Result<ComponentCheckpoint>| match r {
            Ok(c) => {
                components.push(c.instance_id.clone());
                cp.add_component(c);
            }
            Err(e) => unsaved.push(Value::map([("slot", slot.into()), ("reason", e.code.as_str().into()), ("message", e.message.as_str().into())])),
        };
        put("world", self.component("world", &self.world, self.world_cursor));
        #[cfg(feature = "animus")]
        if let Some(a) = &self.agency {
            put("agency", self.component("agency", &a.kernel, 0));
        }
        #[cfg(feature = "omen")]
        if let Some(n) = &self.narrative {
            // OMEN restores from its checkpoint (omen 0ab967e: nexus::Checkpoint for OmenDomain, content-hash locked),
            // so the narrative is a component like the others; a build or a domain without it is named in `unsaved`.
            put("narrative", self.component("narrative", n, 0));
        }
        // The composition's own record (NEXUS §18), as `Composition::checkpoint` writes it: the world cursor, the narrative
        // requests outstanding at the world with their operation ids, the receipts owed, the transaction counter, the
        // coordinator's record and the authority map. Keyed by the session id, beside the engines' components: without it a
        // restored session loses what the composition owed, and the narrative's first epoch after a load runs short.
        match ComponentCheckpoint::from_value(&self.composition.checkpoint()) {
            Ok(c) => {
                components.push(c.instance_id.clone());
                cp.add_component(c);
            }
            Err(e) => unsaved.push(Value::map([("slot", "coordinator".into()), ("reason", e.code.as_str().into()), ("message", e.message.as_str().into())])),
        }
        Ok(Value::map([
            ("format", SAVE_FORMAT.into()),
            ("version", 1.into()),
            ("session_id", self.session_id.as_str().into()),
            ("export_hash", self.export_hash.as_str().into()),
            ("content_hashes", Value::Map(self.content_hashes.iter().map(|(k, v)| (k.clone(), v.as_str().into())).collect())),
            ("seed", (self.seed as i64).into()),
            ("tick", tick.into()),
            ("graphs", Value::List(self.graphs.iter().map(|g| g.as_str().into()).collect())),
            ("cursor", (self.world_cursor as i64).into()),
            ("outstanding_requests", Value::List(self.outstanding.clone())),
            ("host_intents", self.host_intents()),
            ("claimed", self.claimed_value()),
            ("action_route", self.route.as_str().into()),
            ("components", Value::List(components.into_iter().map(|c| c.into()).collect())),
            ("unsaved", Value::List(unsaved)),
            ("checkpoint", cp.encode().into()),
        ]))
    }

    fn claimed_value(&self) -> Value {
        #[cfg(feature = "animus")]
        {
            return Value::Map(self.agency.as_ref().map(|a| a.claimed.iter().map(|(k, v)| (k.clone(), v.as_str().into())).collect()).unwrap_or_default());
        }
        #[cfg(not(feature = "animus"))]
        {
            Value::Map(BTreeMap::new())
        }
    }

    /// Restores a save block into a session opened afresh from the export (the coordinator refuses a target tick in
    /// the past, so a load is always a fresh session). Refuses a changed export (`EXPORT_CHANGED`), a checkpoint
    /// that fails its checksum or content-hash lock (`INVALID_SCHEMA`, `INCOMPATIBLE_VERSION`), a save holding a slot
    /// this build has not (`MISSING_CAPABILITY`), and a present slot the save could not keep unless `restart_unsaved`
    /// is set. A slot restored to another state hash than it saved is reported in `mismatched`, not refused.
    pub fn load(dir: &str, world_id: &str, block: &Value, host_world: Option<Gd<Node>>, restart_unsaved: bool) -> Result<(Session, Value)> {
        if block.get("format").and_then(Value::as_str) != Some(SAVE_FORMAT) {
            return Err(bad(format!("not a {SAVE_FORMAT} block")));
        }
        let seed = block.get("seed").and_then(Value::as_int).unwrap_or(0).max(0) as u64;
        let graphs: Vec<String> = block.get("graphs").and_then(Value::as_list).map(|l| l.iter().filter_map(|g| g.as_str().map(str::to_string)).collect()).unwrap_or_default();
        let mut s = Session::open_routed(dir, world_id, seed, host_world, &graphs, ActionRoute::Actor)?;
        let export_hash = block.get("export_hash").and_then(Value::as_str).unwrap_or_default();
        if export_hash != s.export_hash {
            return Err(NexusError::new(ErrorCode::IncompatibleVersion, "EXPORT_CHANGED: the save was made with another export"));
        }
        let encoded = block.get("checkpoint").and_then(Value::as_str).ok_or_else(|| bad("the save has no checkpoint"))?;
        let expected: BTreeMap<String, String> = block.get("content_hashes").and_then(Value::as_map).map(|m| m.iter().filter_map(|(k, v)| v.as_str().map(|x| (k.clone(), x.to_string()))).collect()).unwrap_or_default();
        let cp = CoordinatedCheckpoint::decode_and_verify(encoded, &expected)?;

        let world_instance = Provider::describe(&s.world).instance_id;
        #[cfg(feature = "animus")]
        let agency_instance = s.agency.as_ref().map(|a| Provider::describe(&a.kernel).instance_id);
        #[cfg(feature = "omen")]
        let narrative_instance = s.narrative.as_ref().map(|n| Provider::describe(n).instance_id);
        let mut restored = Vec::new();
        let mut mismatched = Vec::new();
        #[allow(unused_mut)]
        let mut present: Vec<(&str, String)> = vec![("world", world_instance.clone())];
        #[cfg(feature = "animus")]
        if let Some(id) = &agency_instance {
            present.push(("agency", id.clone()));
        }
        #[cfg(feature = "omen")]
        if let Some(id) = &narrative_instance {
            present.push(("narrative", id.clone()));
        }

        for (id, c) in &cp.components {
            // The composition's own record, restored into the fresh composition, which has not stepped (NEXUS §18: a
            // component is never restored into a live one). Its instance id is the session id; no engine shares it.
            if c.instance_id == s.session_id {
                s.composition.restore(&c.to_value())?;
                restored.push("coordinator".into());
                continue;
            }
            // The export this session opened must be the one the component was saved from.
            if let Some(h) = s.content_hashes.get(id) {
                if !c.content_hash.is_empty() && h != &c.content_hash {
                    return Err(NexusError::new(ErrorCode::IncompatibleVersion, format!("EXPORT_CHANGED: {} was saved from another export", c.engine_type)));
                }
            }
            let scope = present.iter().find(|(_, i)| i == id).map(|(s, _)| *s).ok_or_else(|| {
                NexusError::new(ErrorCode::MissingCapability, format!("the save holds a checkpoint for {} ({}) and this session has no such slot", c.engine_type, c.instance_id))
            })?;
            let (applied, hash) = match scope {
                "world" => {
                    Checkpoint::restore_checkpoint(&mut s.world, &c.payload)?;
                    (true, Checkpoint::state_hash(&s.world))
                }
                #[cfg(feature = "animus")]
                "agency" => {
                    let a = s.agency.as_mut().expect("present");
                    Checkpoint::restore_checkpoint(&mut a.kernel, &c.payload)?;
                    (true, Checkpoint::state_hash(&a.kernel))
                }
                #[cfg(feature = "omen")]
                "narrative" => {
                    let n = s.narrative.as_mut().expect("present");
                    Checkpoint::restore_checkpoint(n, &c.payload)?;
                    (true, Checkpoint::state_hash(n))
                }
                // A slot this build holds no arm for (a build without animus, given an agency's component): not applied.
                _ => (false, String::new()),
            };
            // A slot restored to another state hash than it saved is reported, not refused: it is the engine's
            // restore that changed it (today ANIMUS's: its snapshot round trip maps a running or rejected intent to
            // dispatched), and the host decides what to do with that.
            if applied && !c.state_hash.is_empty() && hash != c.state_hash {
                mismatched.push(Value::map([("slot", scope.into()), ("engine_type", c.engine_type.as_str().into()), ("saved", c.state_hash.as_str().into()), ("restored", hash.as_str().into())]));
            }
            if scope == "world" {
                s.world.resume.set(Some(c.unread_suffix_start));
            }
            restored.push(scope.to_string());
        }

        // A present slot the save has no component for: refused, or restarted from the export as the host accepts.
        let mut restarted = Vec::new();
        for (scope, id) in &present {
            if !cp.components.contains_key(id) {
                restarted.push(scope.to_string());
            }
        }
        if !restarted.is_empty() && !restart_unsaved {
            return Err(NexusError::new(ErrorCode::MissingCapability, format!("INCOMPLETE_SAVE: the save kept no checkpoint for {} and this session has it; pass restart_unsaved to let it restart from the export", restarted.join(", "))));
        }

        // The session's own record, beside the slots. Since the composition's component is in the save, the composition's
        // cursor and outstanding requests are its own; these are the fallback for a save made before it, and the session's
        // list of narrative requests it answers itself.
        s.world_cursor = block.get("cursor").and_then(Value::as_int).unwrap_or(0).max(0) as u64;
        s.outstanding = block.get("outstanding_requests").and_then(Value::as_list).map(|l| l.to_vec()).unwrap_or_default();
        s.next_op = 0;
        let route = block.get("action_route").and_then(Value::as_str).unwrap_or("actor");
        let _ = s.set_action_route(route);
        #[cfg(feature = "animus")]
        {
            let held: Vec<Value> = block.get("host_intents").and_then(Value::as_list).map(|l| l.to_vec()).unwrap_or_default();
            let claimed: BTreeMap<String, String> = block.get("claimed").and_then(Value::as_map).map(|m| m.iter().filter_map(|(k, v)| v.as_str().map(|x| (k.clone(), x.to_string()))).collect()).unwrap_or_default();
            let identity: BTreeMap<String, String> = block.get("identity").and_then(Value::as_list).map(|l| l.iter().filter_map(|a| Some((a.get("actor")?.as_str()?.to_string(), a.get("entity")?.as_str()?.to_string()))).collect()).unwrap_or_default();
            if let Some(a) = s.agency.as_mut() {
                a.host_intents = held.into_iter().filter_map(|h| h.get("id").and_then(Value::as_str).map(|id| (id.to_string(), h.clone()))).collect();
                a.claimed = claimed;
                // Older saves kept bindings in the session instead of the agency checkpoint.
                let world_instance = Provider::describe(&s.world).instance_id;
                for (actor, entity) in identity {
                    if let Some(record) = a.kernel.agents.get_mut(&actor) {
                        record.world_entity = Some(Agency::world_entity(&world_instance, &entity)?);
                    }
                }
                // Actors the restored kernel holds beyond the package's (promoted in the saved run) get a controller.
                let known = s.actors.clone();
                for actor in a.kernel.agents.keys() {
                    if !known.contains(actor) {
                        s.actors.push(actor.clone());
                        // A map restored from the composition's component already holds the controller (AUTH-005); one is
                        // registered only where none is.
                        if s.composition.ownership.owner(nexus::ownership::family::DECISIONS, Authority::Decision, Some(actor)).is_none() {
                            let controller = Provider::describe(&a.kernel).instance_id;
                            s.composition.register_decision_controller(actor, &controller)?;
                        }
                    }
                }
            }
        }
        let result = Value::map([
            ("tick", s.tick().into()),
            ("features", Value::List(features().into_iter().map(Value::from).collect())),
            ("slots", s.slots()),
            ("world_hash", Checkpoint::state_hash(&s.world).into()),
            ("export_hash", s.export_hash.as_str().into()),
            ("restored", Value::List(restored.into_iter().map(|c| c.into()).collect())),
            ("restarted", Value::List(restarted.into_iter().map(|c| c.into()).collect())),
            ("unsaved", block.get("unsaved").cloned().unwrap_or(Value::List(Vec::new()))),
            ("mismatched", Value::List(mismatched)),
        ]);
        Ok((s, result))
    }
}

fn frontier_value(f: &Frontier) -> Value {
    Value::map([("revision", f.revision.0.as_str().into()), ("cursor", (f.cursor as i64).into()), ("tick", f.tick.into())])
}

// ------------------------------------------------------------------------------------------------------- the class

/// A host session over the NEXUS composition: the engines that are compiled in fill their slots through the
/// contract, and a GDScript may fill the world slot (`open(..., host_world)`) or the choosing slot
/// (`set_host_chooser`). Opened from a SCRIBE export folder. Saves and loads through the contract's checkpoints.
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
        ("world_hash", Checkpoint::state_hash(&s.world).into()),
        ("export_hash", s.export_hash.as_str().into()),
    ]))
}

#[godot_api]
impl BlackAxiomSession {
    /// The engines this library was built with: any of `edict`, `animus`, `omen` (and `settlement` for the thin layer).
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
        match Session::open(&dir.to_string(), &world_id.to_string(), seed.max(0) as u64, host_world, &graphs) {
            Ok(s) => {
                let out = open_result(&s);
                self.session = Some(s);
                out
            }
            Err(e) => nexus_err(&e),
        }
    }

    /// Restores a save block (from `save`) into a session opened afresh from the export. `restart_unsaved` lets a
    /// slot the save could not keep restart from the export; otherwise it is refused (INCOMPLETE_SAVE). Every engine
    /// present restores from its own checkpoint (EDICT, ANIMUS, OMEN).
    /// Returns `{tick, features, slots, world_hash, export_hash, restored, restarted, unsaved, mismatched}`, or
    /// `{error: EXPORT_CHANGED}` when the export is not the one the save was made from. `mismatched` names a slot
    /// whose restore gave another state hash than it saved (ANIMUS's snapshot round trip maps a running or rejected
    /// intent to dispatched; kernel.rs restore_snapshot): the host decides what to do with it.
    #[func]
    fn load(&mut self, dir: GString, world_id: GString, block: Variant, host_world: Option<Gd<Node>>, restart_unsaved: bool) -> Variant {
        let block = match to_value(&block) {
            Ok(v) => v,
            Err(m) => return err("INVALID_SCHEMA", &m),
        };
        match Session::load(&dir.to_string(), &world_id.to_string(), &block, host_world, restart_unsaved) {
            Ok((s, out)) => {
                self.session = Some(s);
                to_variant(&out)
            }
            Err(e) => host_err(&e),
        }
    }

    /// The save block: every present slot's checkpoint (`nexus::CoordinatedCheckpoint`, encoded and checksummed), the
    /// tick, the cursor the agency was shown up to, the open narrative requests, the host intents, the claims, the
    /// seed, the graphs and the export's hash. `unsaved` names a slot that has no checkpoint restore (OMEN today).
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
            (true, Some(node)) => s.set_host_chooser(node),
            (true, None) => Err(bad("a host chooser is a Node")),
            (false, _) => s.clear_host_chooser(),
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
    #[func]
    fn step_tick(&mut self, target: i64, budget: i64) -> Variant {
        let s = session!(self, mut);
        match s.step_tick(target, budget.max(1) as usize) {
            Ok(v) => to_variant(&v),
            Err(e) => nexus_err(&e),
        }
    }

    /// As `step_tick`, to the next tick.
    #[func]
    fn step(&mut self) -> Variant {
        let s = session!(self, mut);
        let target = s.tick() + 1;
        match s.step_tick(target, DEFAULT_BUDGET as usize) {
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

    /// The intents the host carries out for its claimed actors, until each has its outcome:
    /// `[{id, actor, action, performs, params, entity, parameters, executor, state, requested_tick}]` (`params` is the
    /// definition's mapping filled, `parameters` the actor's own; both as the actor gave them under the actor route).
    #[func]
    fn host_intents(&self) -> Variant {
        let s = session!(self);
        to_variant(&s.host_intents())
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
        match s.set_promotion_callback(node, &types) {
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

    #[func]
    fn tick(&self) -> i64 {
        self.session.as_ref().map_or(0, Session::tick)
    }

    /// The world's frontier: `{revision, cursor, tick}`.
    #[func]
    fn frontier(&self) -> Variant {
        let s = session!(self);
        match Provider::get_frontier(&s.world, "world") {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Value {
        nexus::json::parse(s).expect("json")
    }

    #[test]
    fn performs_and_bindings_read_both_forms() {
        let symbols = v(
            r#"{"symbols":[
                {"id":"action:patrol","kind":"action","label":"Patrol","definition":{"performs":{"command":"example:patrol","params":{"target":"{target}"},"placeholders":{"{target}":"x"}}}},
                {"id":"action:trade","kind":"action","definition":{"performs":{"command":"example:trade","params":{}}}},
                {"id":"action:old","kind":"action","definition":{"performs":"example:old"}},
                {"id":"action:none","kind":"action","definition":{}},
                {"id":"example:patrol","kind":"action","definition":{"command":"core:emit"}}
            ],"bindings":{"agent:ada":"individual:ada"}}"#,
        );
        let p = performs_of(&symbols);
        assert_eq!(p.len(), 3);
        assert_eq!(p["action:patrol"].command, "example:patrol");
        assert_eq!(p["action:patrol"].params, Some(v(r#"{"target":"{target}"}"#)));
        assert_eq!(p["action:trade"].params, Some(Value::Map(Default::default())));
        assert_eq!(p["action:old"].command, "example:old");
        assert_eq!(p["action:old"].params, None);
        assert_eq!(bindings_of(&symbols), BTreeMap::from([("agent:ada".to_string(), "individual:ada".to_string())]));
        assert!(bindings_of(&v(r#"{"symbols":[]}"#)).is_empty());
    }

    #[test]
    fn fill_follows_the_legend() {
        let params = v(r#"{"target":"site:north","n":3,"on":true}"#);
        let actor = "individual:gil";
        assert_eq!(fill(&v(r#""{target}""#), &params, actor).unwrap(), v(r#""site:north""#));
        assert_eq!(fill(&v(r#""{n}""#), &params, actor).unwrap(), 3.into());
        assert_eq!(fill(&v(r#""$actor""#), &params, actor).unwrap(), v(r#""individual:gil""#));
        assert_eq!(fill(&v(r#""{actor}""#), &params, actor).unwrap(), v(r#""individual:gil""#));
        assert_eq!(fill(&v(r#""$account""#), &params, actor).unwrap(), v(r#""account:individual:gil""#));
        assert_eq!(fill(&v(r#""site {target} by {actor}""#), &params, actor).unwrap(), v(r#""site site:north by individual:gil""#));
        assert_eq!(fill(&v(r#""$location""#), &params, actor).unwrap(), v(r#""$location""#));
        assert_eq!(fill(&v(r#""plain {not a placeholder""#), &params, actor).unwrap_err().message, "unfilled parameter in plain {not a placeholder");
        assert_eq!(fill(&v(r#"{"a":"{target}","b":["$actor",{"c":"{n}"}],"d":900,"e":null}"#), &params, actor).unwrap(), v(r#"{"a":"site:north","b":["individual:gil",{"c":3}],"d":900,"e":null}"#));
        assert_eq!(fill(&Value::Map(Default::default()), &params, actor).unwrap(), Value::Map(Default::default()));
        assert_eq!(fill(&v(r#""{site}""#), &params, actor).unwrap_err().message, "the intent has no parameter site");
        assert_eq!(fill(&v(r#""site {site}""#), &params, actor).unwrap_err().message, "unfilled parameter in site {site}");
        assert_eq!(fill(&v(r#""{a}{b}""#), &params, actor).unwrap_err().message, "unfilled parameter in {a}{b}");
        assert_eq!(fill(&v(r#""n is {n}""#), &params, actor).unwrap_err().message, "unfilled parameter in n is {n}");
        assert_eq!(fill(&v(r#"{"a":"{site}"}"#), &params, actor).unwrap_err().code, ErrorCode::InvalidSchema);
    }
}
