//! HostWorld: the world slot filled by the host's own code (AGENTS.md rule 1; NEXUS §8; ARC-005).
//!
//! It is a `nexus::Provider` (with `Advance` and `Checkpoint`) whose every operation is one method call on a Godot
//! node that the GDScript registers with the session. The script answers with the shared names (the symbol file)
//! and the shared query shapes (`nexus::SharedQuery`); nothing here knows what the world is. The node's methods:
//!
//! | Method | Returns |
//! |---|---|
//! | `_describe()` (optional) | `{instance_id?, engine_type?, engine_version?, authority_scopes?: Array, capabilities?: Array}` |
//! | `_frontier(scope)` | `{revision: String, cursor: int, tick: int}` |
//! | `_query_at(query, observer, frontier)` | an Array of items, or `{items: Array, frontier?}` |
//! | `_read_events(after, limit, observer)` | `{events: Array, next_cursor: int, frontier?}` (or an Array of events) |
//! | `_submit(intent)` | a receipt `{operation_id, status, code?, message?, details?, event_refs?}` |
//! | `_status(operation_id)` | a receipt |
//! | `_validate(intent)` (optional) | `{ok: bool, code?, message?}` |
//! | `_cancel(operation_id, reason)` (optional) | a receipt |
//! | `_advance_to(target, budget)` | a frontier |
//! | `_state_hash()`, `_export_checkpoint()`, `_restore_checkpoint(cp)` (optional) | a hash, a value, a bool |
//!
//! An answer of `{error: "CODE", message: "..."}` (or `{error: "text"}`) is an error. A script's method must not
//! call back into the session while it answers.

use godot::prelude::*;
use nexus::ownership::family;
use nexus::provider::{EventPage, ProjectionPage, ValidationResult};
use nexus::{cap, Advance, Checkpoint, Cursor, ErrorCode, Event, Frontier, Intent, NexusError, Observer, Provider, Receipt, Result, Revision, ServiceDescriptor, Status, Tick, Value};
use std::collections::BTreeSet;

use crate::convert::{script_result, to_variant};

pub const DEFAULT_INSTANCE_ID: &str = "host:world";

fn bad(message: impl Into<String>) -> NexusError {
    NexusError::new(ErrorCode::InvalidSchema, message)
}

fn observer_variant(o: &Observer) -> Variant {
    to_variant(&Value::map([
        ("id", o.id.as_str().into()),
        ("unrestricted", o.unrestricted.into()),
        ("policies", Value::List(o.policies.iter().map(|p| p.as_str().into()).collect())),
    ]))
}

/// The frontier a script returned.
pub fn frontier_from(v: &Value, method: &str) -> Result<Frontier> {
    let tick = v.get("tick").and_then(Value::as_int).ok_or_else(|| bad(format!("{method} must return a frontier with a tick")))?;
    let cursor = v.get("cursor").and_then(Value::as_int).unwrap_or(0).max(0) as u64;
    let revision = v.get("revision").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| format!("r{cursor}"));
    Ok(Frontier { revision: Revision(revision), cursor, tick })
}

/// An event a script returned. `sequence` and `type` are required; the rest has the contract's defaults.
pub fn event_from(v: &Value, source: &str) -> Result<Event> {
    let seq = v.get("sequence").and_then(Value::as_int).ok_or_else(|| bad("an event needs a sequence"))?;
    let strs = |k: &str| v.get(k).and_then(Value::as_list).map(|l| l.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
    Ok(Event {
        event_id: v.get("event_id").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| format!("{source}:ev:{seq}")),
        source: v.get("source").and_then(Value::as_str).unwrap_or(source).to_string(),
        sequence: seq.max(0) as u64,
        tick: v.get("tick").and_then(Value::as_int).unwrap_or(0),
        event_type: v.get("type").or_else(|| v.get("event_type")).and_then(Value::as_str).ok_or_else(|| bad("an event needs a type"))?.to_string(),
        actor_id: v.get("actor_id").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string),
        subject_ids: strs("subject_ids"),
        payload: v.get("payload").cloned().unwrap_or_else(|| Value::Map(Default::default())),
        cause_event_ids: strs("cause_event_ids"),
        correlation_id: v.get("correlation_id").and_then(Value::as_str).map(str::to_string),
        visibility: v.get("visibility").and_then(Value::as_str).unwrap_or(nexus::provider::PUBLIC_POLICY).to_string(),
        schema_version: v.get("schema_version").and_then(Value::as_int).unwrap_or(1).max(0) as u32,
    })
}

/// A receipt a script returned; `operation_id` defaults to the intent's.
pub fn receipt_from(v: &Value, operation_id: &str) -> Result<Receipt> {
    let status = v.get("status").and_then(Value::as_str).and_then(Status::parse).ok_or_else(|| bad("a receipt needs a status (queued, accepted, running, completed, failed, rejected, cancelled, expired, reconciling)"))?;
    let mut r = Receipt::new(v.get("operation_id").and_then(Value::as_str).unwrap_or(operation_id), status);
    r.code = v.get("code").and_then(Value::as_str).and_then(ErrorCode::parse);
    r.message = v.get("message").and_then(Value::as_str).unwrap_or_default().to_string();
    r.details = v.get("details").cloned().unwrap_or(Value::Null);
    r.authority_revision = v.get("authority_revision").and_then(Value::as_str).map(str::to_string);
    r.event_refs = v.get("event_refs").and_then(Value::as_list).map(|l| l.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
    r.external_task_id = v.get("external_task_id").and_then(Value::as_str).map(str::to_string);
    Ok(r)
}

pub struct HostWorld {
    node: Gd<Node>,
    descriptor: ServiceDescriptor,
}

impl HostWorld {
    /// Wraps the node the script filled the world slot with. The script may say what it is and can do in
    /// `_describe()`; otherwise it is `host:world` with the world's families and the four basic capabilities.
    pub fn new(node: Gd<Node>) -> Result<Self> {
        let mut descriptor = ServiceDescriptor::new(DEFAULT_INSTANCE_ID, "host_world", "0.1.0");
        descriptor.authority_scopes = world_families();
        descriptor.capabilities = [cap::STATE_QUERY, cap::HISTORY_READ, cap::ACTION_SUBMIT, cap::ACTION_STATUS].iter().map(|s| s.to_string()).collect();
        if node.has_method("_describe") {
            let v = node.clone().call("_describe", &[]);
            let d = script_result(&v, "_describe")?;
            if let Some(id) = d.get("instance_id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                descriptor.instance_id = id.to_string();
            }
            if let Some(t) = d.get("engine_type").and_then(Value::as_str) {
                descriptor.engine_type = t.to_string();
            }
            if let Some(t) = d.get("engine_version").and_then(Value::as_str) {
                descriptor.engine_version = t.to_string();
            }
            if let Some(s) = d.get("authority_scopes").and_then(Value::as_list) {
                descriptor.authority_scopes = s.iter().filter_map(|x| x.as_str().map(str::to_string)).collect();
            }
            if let Some(c) = d.get("capabilities").and_then(Value::as_list) {
                descriptor.capabilities = c.iter().filter_map(|x| x.as_str().map(str::to_string)).collect::<BTreeSet<_>>();
            }
        }
        Ok(HostWorld { node, descriptor })
    }

    fn call(&self, method: &str, args: &[Variant]) -> Result<Value> {
        if !self.node.has_method(method) {
            return Err(NexusError::new(ErrorCode::Unsupported, format!("the host world '{}' does not implement {method}", self.node.get_name())));
        }
        let v = self.node.clone().call(method, args);
        script_result(&v, method)
    }
}

fn world_families() -> Vec<String> {
    [family::ENTITIES, family::RESOURCES, family::INSTITUTIONS, family::MEMBERSHIPS, family::OFFICES, family::FACTS, family::HISTORY, family::RELATIONSHIPS, family::CAPABILITIES]
        .iter()
        .map(|s| s.to_string())
        .collect()
}

/// The host library takes the world slot as this: the contract with `Advance` and `Checkpoint`.
impl blackaxiom_host::HostWorld for HostWorld {}

impl Provider for HostWorld {
    fn describe(&self) -> ServiceDescriptor {
        self.descriptor.clone()
    }

    fn get_frontier(&self, scope: &str) -> Result<Frontier> {
        let v = self.call("_frontier", &[GString::from(scope).to_variant()])?;
        frontier_from(&v, "_frontier")
    }

    fn query_at(&self, frontier: Option<&Frontier>, query: &Value, observer: &Observer) -> Result<ProjectionPage> {
        let f = frontier.map(|f| to_variant(&Value::map([("revision", f.revision.0.as_str().into()), ("cursor", (f.cursor as i64).into()), ("tick", f.tick.into())]))).unwrap_or_else(Variant::nil);
        let v = self.call("_query_at", &[to_variant(query), observer_variant(observer), f])?;
        let (items, reported) = match &v {
            Value::List(items) => (items.clone(), None),
            Value::Map(m) if m.contains_key("items") => (m["items"].as_list().ok_or_else(|| bad("_query_at: items must be an Array"))?.to_vec(), m.get("frontier").cloned()),
            Value::Null => (Vec::new(), None),
            _ => return Err(bad("_query_at must return an Array of items, or {items: Array, frontier?}")),
        };
        let frontier = match reported {
            Some(f) => frontier_from(&f, "_query_at")?,
            None => self.get_frontier("world")?,
        };
        Ok(ProjectionPage { frontier, items })
    }

    /// The host script's `_read_events(after, limit, observer)` is the host SDK's shape and stays so; the
    /// contract's scope, through-cursor and filter are applied here, on what it returns (NEXUS §8).
    fn read_events(&self, scope: &str, after: Cursor, through: Option<Cursor>, filter: &nexus::EventFilter, observer: &Observer, limit: usize) -> Result<EventPage> {
        if scope != nexus::journal::WORLD {
            return Err(NexusError::new(ErrorCode::UnknownReference, format!("a host world keeps the {} journal, not {scope}", nexus::journal::WORLD)));
        }
        let v = self.call("_read_events", &[(after as i64).to_variant(), (limit as i64).to_variant(), observer_variant(observer)])?;
        let source = self.descriptor.instance_id.clone();
        let (events, next_cursor, reported) = match &v {
            Value::List(events) => (events.clone(), after + events.len() as u64, None),
            Value::Map(m) => {
                let raw = m.get("events").and_then(Value::as_list).ok_or_else(|| bad("_read_events must return {events: Array, next_cursor: int}"))?;
                let next = m.get("next_cursor").and_then(Value::as_int).map(|n| n.max(0) as u64).unwrap_or(after + raw.len() as u64);
                (raw.to_vec(), next, m.get("frontier").cloned())
            }
            Value::Null => (Vec::new(), after, None),
            _ => return Err(bad("_read_events must return {events: Array, next_cursor: int} or an Array of events")),
        };
        let events = events.iter().map(|e| event_from(e, &source)).collect::<Result<Vec<_>>>()?;
        let frontier = match reported {
            Some(f) => frontier_from(&f, "_read_events")?,
            None => self.get_frontier("world")?,
        };
        let through = through.unwrap_or(frontier.cursor);
        if after > frontier.cursor || through > frontier.cursor {
            return Err(NexusError::new(ErrorCode::StaleCursor, format!("cursor beyond the host world's head {}", frontier.cursor)));
        }
        let next_cursor = next_cursor.min(through).max(after);
        let events = events.into_iter().filter(|e| e.sequence <= through && filter.matches(e)).map(Into::into).collect();
        Ok(EventPage { events, next_cursor, frontier })
    }

    fn validate(&self, intent: &Intent) -> Result<ValidationResult> {
        let v = self.call("_validate", &[to_variant(&intent.to_value())])?;
        Ok(match v.get("ok").and_then(Value::as_bool) {
            Some(true) => ValidationResult::ok(),
            _ => ValidationResult::fail(&NexusError::new(
                v.get("code").and_then(Value::as_str).and_then(ErrorCode::parse).unwrap_or(ErrorCode::PreconditionFailed),
                v.get("message").and_then(Value::as_str).unwrap_or("refused by the host world"),
            )),
        })
    }

    fn submit(&mut self, intent: &Intent) -> Result<Receipt> {
        let v = self.call("_submit", &[to_variant(&intent.to_value())])?;
        receipt_from(&v, &intent.operation_id)
    }

    fn status(&self, operation_id: &str) -> Result<Receipt> {
        let v = self.call("_status", &[GString::from(operation_id).to_variant()])?;
        receipt_from(&v, operation_id)
    }

    fn cancel(&mut self, operation_id: &str, reason: &str) -> Result<Receipt> {
        let v = self.call("_cancel", &[GString::from(operation_id).to_variant(), GString::from(reason).to_variant()])?;
        receipt_from(&v, operation_id)
    }
}

impl Advance for HostWorld {
    fn advance_to(&mut self, target: Tick, budget: usize) -> Result<Frontier> {
        let v = self.call("_advance_to", &[target.to_variant(), (budget as i64).to_variant()])?;
        frontier_from(&v, "_advance_to")
    }
}

impl Checkpoint for HostWorld {
    fn state_hash(&self) -> String {
        self.call("_state_hash", &[]).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()
    }

    fn export_checkpoint(&self) -> Result<Value> {
        self.call("_export_checkpoint", &[])
    }

    fn restore_checkpoint(&mut self, checkpoint: &Value) -> Result<()> {
        let v = self.call("_restore_checkpoint", &[to_variant(checkpoint)])?;
        if v == Value::Bool(false) {
            return Err(NexusError::new(ErrorCode::InvalidTransition, "the host world refused the checkpoint"));
        }
        Ok(())
    }
}

