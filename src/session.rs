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

use godot::prelude::*;
use nexus::ownership::{Grant, Slots};
#[cfg(feature = "animus")]
use nexus::ownership::Authority;
use nexus::{Checkpoint, DecisionCollector, ErrorCode, Frontier, Intent, NarrativeRunner, NexusError, Observer, Provider, Receipt, Result, ServiceDescriptor, Tick, TickReport, Value};

use crate::convert::{err, nexus_err, to_value, to_variant};
use crate::host_world::HostWorld;

/// The host's name as an issuer of commands and the holder of decision authority while a chooser is set.
pub const HOST_ISSUER: &str = "host:game";
/// The host owns the clock (NEXUS §11): it calls `step_tick`.
pub const CLOCK: &str = "host:clock";
const DEFAULT_BUDGET: i64 = 1000;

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

/// The world slot: EDICT when it is compiled in and the host has not filled the slot itself.
pub(crate) enum WorldSlot {
    #[cfg(feature = "edict")]
    Edict(edict::World),
    Host(HostWorld),
}

macro_rules! world_as {
    ($self:ident, $w:ident => $e:expr) => {
        match $self {
            #[cfg(feature = "edict")]
            WorldSlot::Edict($w) => $e,
            WorldSlot::Host($w) => $e,
        }
    };
}

impl Provider for WorldSlot {
    fn describe(&self) -> ServiceDescriptor {
        world_as!(self, w => Provider::describe(w))
    }
    fn get_frontier(&self, scope: &str) -> Result<Frontier> {
        world_as!(self, w => Provider::get_frontier(w, scope))
    }
    fn query_at(&self, frontier: Option<&Frontier>, query: &Value, observer: &Observer) -> Result<nexus::provider::ProjectionPage> {
        world_as!(self, w => Provider::query_at(w, frontier, query, observer))
    }
    fn read_events(&self, after: nexus::Cursor, limit: usize, observer: &Observer) -> Result<nexus::provider::EventPage> {
        world_as!(self, w => Provider::read_events(w, after, limit, observer))
    }
    fn validate(&self, intent: &Intent) -> Result<nexus::provider::ValidationResult> {
        world_as!(self, w => Provider::validate(w, intent))
    }
    fn submit(&mut self, intent: &Intent) -> Result<Receipt> {
        world_as!(self, w => Provider::submit(w, intent))
    }
    fn status(&self, operation_id: &str) -> Result<Receipt> {
        world_as!(self, w => Provider::status(w, operation_id))
    }
    fn cancel(&mut self, operation_id: &str, reason: &str) -> Result<Receipt> {
        world_as!(self, w => Provider::cancel(w, operation_id, reason))
    }
}

impl nexus::Advance for WorldSlot {
    fn advance_to(&mut self, target: Tick, budget: usize) -> Result<Frontier> {
        world_as!(self, w => nexus::Advance::advance_to(w, target, budget))
    }
}

impl Checkpoint for WorldSlot {
    fn state_hash(&self) -> String {
        world_as!(self, w => Checkpoint::state_hash(w))
    }
    fn export_checkpoint(&self) -> Result<Value> {
        world_as!(self, w => Checkpoint::export_checkpoint(w))
    }
    fn restore_checkpoint(&mut self, checkpoint: &Value) -> Result<()> {
        world_as!(self, w => Checkpoint::restore_checkpoint(w, checkpoint))
    }
}

/// The agency slot: ANIMUS's kernel as the composition's decision collector, with what it last put to the world
/// and the decision requests a host chooser answered, kept for the host to read.
#[cfg(feature = "animus")]
pub(crate) struct Agency {
    pub kernel: animus::AnimusKernel,
    /// The intents the kernel returned at the last B2, in the order the composition submitted them at B3.
    pub last_intents: Vec<Intent>,
    /// Every decision request a host chooser has answered, as data, oldest first.
    pub decisions: std::rc::Rc<std::cell::RefCell<Vec<Value>>>,
}

#[cfg(feature = "animus")]
impl DecisionCollector for Agency {
    fn collect_decisions(&mut self, tx_id: &str, tick: Tick, world: &dyn Provider, observer: &Observer, budget: usize) -> Result<Vec<Intent>> {
        let intents = animus::AnimusKernel::collect_decisions(&mut self.kernel, tx_id, tick, world, observer, budget)?;
        self.last_intents = intents.clone();
        Ok(intents)
    }
    fn commit_decisions(&mut self, tx_id: &str) -> Result<()> {
        animus::AnimusKernel::commit_decisions(&mut self.kernel, tx_id)
    }
    fn abort_decisions(&mut self, tx_id: &str) -> Result<()> {
        animus::AnimusKernel::abort_decisions(&mut self.kernel, tx_id)
    }
    fn observe_events(&mut self, events: &[nexus::Event]) -> Result<()> {
        animus::AnimusKernel::observe_events(&mut self.kernel, events)
    }
    fn apply_outcome(&mut self, receipt: &Receipt) -> Result<()> {
        DecisionCollector::apply_outcome(&mut self.kernel, receipt)
    }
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
}

fn read_json(path: &str) -> Result<Value> {
    if !godot::classes::FileAccess::file_exists(path) {
        return Err(NexusError::new(ErrorCode::UnknownReference, format!("cannot read {path}")));
    }
    let text = godot::classes::FileAccess::get_file_as_string(path).to_string();
    nexus::json::parse(&text).map_err(|e| NexusError::new(e.code, format!("{path}: {}", e.message)))
}

impl Session {
    /// Opens a session from an export folder: `<dir>/<world_id>.symbols.json` and the packages of the engines
    /// present. The world slot is the host's node when one is given, else EDICT when compiled in.
    #[allow(unused_variables)]
    pub fn open(dir: &str, world_id: &str, seed: u64, host_world: Option<Gd<Node>>, graphs: &[String]) -> Result<Session> {
        let session_id = format!("host:{world_id}");
        let symbols = read_json(&format!("{dir}/{world_id}.symbols.json"))?;
        if symbols.get("format").and_then(Value::as_str) != Some("blackaxiom.symbols") {
            return Err(bad(format!("{dir}/{world_id}.symbols.json is not a blackaxiom.symbols file")));
        }

        // The world.
        let world = match host_world {
            Some(node) => WorldSlot::Host(HostWorld::new(node)?),
            None => {
                #[cfg(feature = "edict")]
                {
                    let v = read_json(&format!("{dir}/{world_id}.edictpack.json")).map_err(|e| NexusError::new(e.code, format!("{} (no host world was given)", e.message)))?;
                    let mut pkg = edict::WorldPackage::from_value(&v)?;
                    pkg.seed = seed;
                    WorldSlot::Edict(pkg.instantiate(false)?)
                }
                #[cfg(not(feature = "edict"))]
                {
                    let _ = (dir, world_id, seed);
                    return Err(NexusError::new(ErrorCode::MissingCapability, "no world: this library was built without the edict feature, and no host world node was given"));
                }
            }
        };

        // The agency.
        #[cfg(feature = "animus")]
        let agency = match read_json(&format!("{dir}/{world_id}.animuspack.json")) {
            Ok(v) => {
                let kernel = animus::content::AgentPackage::from_value(&v)?.instantiate()?;
                Some(Agency { kernel, last_intents: Vec::new(), decisions: Default::default() })
            }
            Err(_) => None,
        };
        #[cfg(not(feature = "animus"))]
        let agency: Option<()> = None;

        // The narrative.
        #[cfg(feature = "omen")]
        let narrative = match read_json(&format!("{dir}/{world_id}.cngpack.json")) {
            Ok(v) => {
                let pack = omen::load::content_pack(&v)?;
                let wd = Provider::describe(&world);
                let mut dom = omen::OmenDomain::create_domain(omen::DomainConfig::new(world_id, &wd.instance_id, seed), pack, &wd.capabilities)?;
                for (i, g) in graphs.iter().enumerate() {
                    dom.instantiate_graph(g, std::collections::BTreeMap::new(), &format!("host:{i}"))?;
                }
                Some(dom)
            }
            Err(_) => None,
        };
        #[cfg(not(feature = "omen"))]
        let narrative: Option<()> = None;

        // Who fills which slot, and the ownership map the composition builds from it (NEXUS §7).
        let world_id_instance = Provider::describe(&world).instance_id;
        #[cfg(feature = "animus")]
        let actors: Vec<String> = agency.iter().flat_map(|a| a.kernel.agents.keys().cloned().collect::<Vec<_>>()).collect();
        #[cfg(not(feature = "animus"))]
        let actors: Vec<String> = Vec::new();
        let slots = Slots {
            clock: CLOCK.into(),
            world: Some(world_id_instance),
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
        let mut composition = nexus::Composition::new(&session_id, &slots, &providers)?;
        // AUTH-005: one decision controller per actor. The agency holds it while it decides; a host chooser takes it over.
        #[cfg(feature = "animus")]
        if let Some(a) = &agency {
            let controller = Provider::describe(&a.kernel).instance_id;
            for actor in &actors {
                composition.register_decision_controller(actor, &controller)?;
            }
        }
        let _ = &mut composition;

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
        let report = self.composition.step_tick(&mut self.world, agency, narrative, &self.observer, target, budget)?;
        Ok(self.report_value(&report))
    }

    /// The tick report as data, with each intent the agency returned at B2 beside the receipt the world gave it at B3.
    fn report_value(&self, report: &TickReport) -> Value {
        let mut submitted = Vec::new();
        #[cfg(feature = "animus")]
        for (i, r) in report.submitted_receipts.iter().enumerate() {
            let intent = self.agency.as_ref().and_then(|a| a.last_intents.get(i)).map(Intent::to_value).unwrap_or(Value::Null);
            submitted.push(Value::map([("intent", intent), ("receipt", r.to_value())]));
        }
        #[cfg(not(feature = "animus"))]
        for r in &report.submitted_receipts {
            submitted.push(Value::map([("intent", Value::Null), ("receipt", r.to_value())]));
        }
        Value::map([
            ("tick", report.tick.into()),
            ("world_frontier", report.world_frontier.as_ref().map(frontier_value).unwrap_or(Value::Null)),
            ("submitted", Value::List(submitted)),
            ("world_events", Value::List(report.world_events.iter().map(nexus::Event::to_value).collect())),
            ("narrative_epoch", report.narrative_epoch.clone().unwrap_or(Value::Null)),
            ("narrative_requests", Value::List(report.narrative_requests.clone())),
            ("routed_requests", Value::List(report.routed_requests.clone())),
        ])
    }

    /// A host command to the world, `{id?, type, params, actor?, effective_tick?}`: the world (the owner) validates
    /// and commits it; the receipt says what it did. Not `Composition::submit_as`: the host requests, it does not own.
    pub fn submit(&mut self, command: &Value) -> Result<Value> {
        let ty = command.get("type").or_else(|| command.get("action_type")).and_then(Value::as_str).ok_or_else(|| bad("a command needs a type"))?;
        self.next_op += 1;
        let id = command.get("id").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| format!("host:{}:{}", self.tick(), self.next_op));
        let intent = Intent {
            operation_id: id,
            issuer_id: HOST_ISSUER.into(),
            actor_ref: command.get("actor").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string),
            action_type: ty.to_string(),
            schema_version: 1,
            effective_tick: command.get("effective_tick").and_then(Value::as_int),
            expected_revision: None,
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
        let page = Provider::read_events(&self.world, after, limit, &self.observer)?;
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
            let controller = Provider::describe(&a.kernel).instance_id;
            for actor in self.actors.clone() {
                self.composition.ownership.transfer(nexus::ownership::family::DECISIONS, Authority::Decision, Some(&actor), &controller)?;
            }
        }
        Ok(Value::map([("ok", true.into())]))
    }

    pub fn state_hashes(&self) -> Value {
        let mut m = std::collections::BTreeMap::new();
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
        let mut m = std::collections::BTreeMap::new();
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
}

fn frontier_value(f: &Frontier) -> Value {
    Value::map([("revision", f.revision.0.as_str().into()), ("cursor", (f.cursor as i64).into()), ("tick", f.tick.into())])
}

// ------------------------------------------------------------------------------------------------------- the class

/// A host session over the NEXUS composition: the engines that are compiled in fill their slots through the
/// contract, and a GDScript may fill the world slot (`open(..., host_world)`) or the choosing slot
/// (`set_host_chooser`). Opened from a SCRIBE export folder.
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

#[godot_api]
impl BlackAxiomSession {
    /// The engines this library was built with: any of `edict`, `animus`, `omen` (and `settlement` for the thin layer).
    #[func]
    fn features() -> PackedStringArray {
        features().into_iter().map(GString::from).collect()
    }

    /// Opens `<dir>/<world_id>.*` from a SCRIBE export. `host_world` (a Node) fills the world slot from GDScript;
    /// null uses EDICT when this library has it. `graphs` (Array of String, or null) names the narrative's graphs to start.
    #[func]
    fn open(&mut self, dir: GString, world_id: GString, seed: i64, host_world: Option<Gd<Node>>, graphs: Variant) -> Variant {
        let graphs: Vec<String> = match to_value(&graphs) {
            Ok(Value::List(l)) => l.iter().filter_map(|g| g.as_str().map(str::to_string)).collect(),
            Ok(Value::Null) => Vec::new(),
            Ok(_) => return err("INVALID_SCHEMA", "graphs must be an Array of String or null"),
            Err(m) => return err("INVALID_SCHEMA", &m),
        };
        match Session::open(&dir.to_string(), &world_id.to_string(), seed.max(0) as u64, host_world, &graphs) {
            Ok(s) => {
                let out = to_variant(&Value::map([
                    ("tick", s.tick().into()),
                    ("features", Value::List(features().into_iter().map(Value::from).collect())),
                    ("slots", s.slots()),
                ]));
                self.session = Some(s);
                out
            }
            Err(e) => nexus_err(&e),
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
    /// world_events, narrative_epoch, narrative_requests, routed_requests}`.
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

    /// The narrative's open requests to the world and the host (B6/B7), as data.
    #[func]
    fn narrative_requests(&self) -> Variant {
        let s = session!(self);
        to_variant(&Value::List(s.narrative_requests()))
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
