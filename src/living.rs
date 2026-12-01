//! `BlackAxiomLiving`: any SCRIBE bundle (world, actors, narrative) run in-process for GDScript, through
//! `link::living`. It knows no game. Payloads are Godot Dictionaries and Arrays; errors come back as
//! `{"error": code, "message": text}` and are never thrown.

use godot::prelude::*;
use link::living::Living;
use nexus::{json, Value};

/// Godot -> engine. JSON in GDScript gives floats for whole numbers; those become integers. A fractional number is
/// an error, since the engines are integer-only for determinism.
pub fn to_value(v: &Variant) -> Result<Value, String> {
    Ok(match v.get_type() {
        VariantType::NIL => Value::Null,
        VariantType::BOOL => Value::Bool(v.to::<bool>()),
        VariantType::INT => Value::Int(v.to::<i64>()),
        VariantType::FLOAT => {
            let f = v.to::<f64>();
            if f.fract() != 0.0 || !f.is_finite() {
                return Err(format!("{f} is not a whole number; the engines take integers"));
            }
            Value::Int(f as i64)
        }
        VariantType::STRING => Value::Str(v.to::<GString>().to_string()),
        VariantType::STRING_NAME => Value::Str(v.to::<StringName>().to_string()),
        VariantType::ARRAY => {
            let a = v.to::<VarArray>();
            Value::List(a.iter_shared().map(|x| to_value(&x)).collect::<Result<_, _>>()?)
        }
        VariantType::DICTIONARY => {
            let d = v.to::<VarDictionary>();
            let mut m = std::collections::BTreeMap::new();
            for (k, x) in d.iter_shared() {
                let key = match k.get_type() {
                    VariantType::STRING => k.to::<GString>().to_string(),
                    VariantType::STRING_NAME => k.to::<StringName>().to_string(),
                    _ => return Err("dictionary keys must be strings".into()),
                };
                m.insert(key, to_value(&x)?);
            }
            Value::Map(m)
        }
        other => return Err(format!("a {other:?} cannot be sent to the engines")),
    })
}

/// Engine -> Godot.
pub fn to_variant(v: &Value) -> Variant {
    match v {
        Value::Null | Value::Unknown => Variant::nil(),
        Value::Bool(b) => b.to_variant(),
        Value::Int(i) => i.to_variant(),
        Value::Str(s) => GString::from(s.as_str()).to_variant(),
        Value::List(l) => {
            let mut a = VarArray::new();
            for x in l {
                a.push(&to_variant(x));
            }
            a.to_variant()
        }
        Value::Map(m) => {
            let mut d = VarDictionary::new();
            for (k, x) in m {
                d.set(&GString::from(k.as_str()).to_variant(), &to_variant(x));
            }
            d.to_variant()
        }
    }
}

fn err(code: &str, message: &str) -> Variant {
    to_variant(&Value::map([("error", code.into()), ("message", message.into())]))
}

fn nexus_err(e: &nexus::NexusError) -> Variant {
    // A changed bundle is its own code, so the host can carry the save over instead of refusing it.
    if e.message.starts_with("BUNDLE_CHANGED") {
        return err("BUNDLE_CHANGED", &e.message);
    }
    err(e.code.as_str(), &e.message)
}

#[derive(GodotClass)]
#[class(base=RefCounted, init)]
pub struct BlackAxiomLiving {
    bundle: Option<Value>,
    living: Option<Living>,
    base: Base<RefCounted>,
}

impl BlackAxiomLiving {
    fn read_bundle(path: &str) -> Result<Value, Variant> {
        let text = godot::classes::FileAccess::get_file_as_string(path).to_string();
        if text.is_empty() {
            return Err(err("NOT_FOUND", &format!("cannot read {path}")));
        }
        json::parse(&text).map_err(|e| err("INVALID_SCHEMA", &format!("{path}: {}", e.message)))
    }

    fn opened(&self, l: &Living) -> Variant {
        to_variant(&Value::map([("tick", l.tick().into()), ("world_hash", l.world_hash().as_str().into()), ("bundle_hash", l.bundle_hash().into())]))
    }
}

macro_rules! living {
    ($self:ident) => {
        match $self.living.as_mut() {
            Some(l) => l,
            None => return err("NOT_OPEN", "open a bundle first"),
        }
    };
}

#[godot_api]
impl BlackAxiomLiving {
    /// Opens a bundle (`res://` or `user://` path) with a seed, and runs the world's setup.
    #[func]
    fn open(&mut self, bundle_path: GString, seed: i64) -> Variant {
        let bundle = match Self::read_bundle(&bundle_path.to_string()) {
            Ok(b) => b,
            Err(e) => return e,
        };
        match Living::open(&bundle, seed.max(0) as u64) {
            Ok(l) => {
                let out = self.opened(&l);
                self.living = Some(l);
                self.bundle = Some(bundle);
                out
            }
            Err(e) => nexus_err(&e),
        }
    }

    /// `{id?, type, params, actor?}`: a command for the next step. Returns its receipt.
    #[func]
    fn submit(&mut self, command: VarDictionary) -> Variant {
        let l = living!(self);
        match to_value(&command.to_variant()) {
            Ok(c) => l.submit(&c).map_or_else(|e| nexus_err(&e), |r| to_variant(&r)),
            Err(m) => err("INVALID_SCHEMA", &m),
        }
    }

    /// One tick (one game week): returns the tick report.
    #[func]
    fn step(&mut self) -> Variant {
        let l = living!(self);
        l.step().map_or_else(|e| nexus_err(&e), |r| to_variant(&r))
    }

    #[func]
    fn tick(&self) -> i64 {
        self.living.as_ref().map_or(0, |l| l.tick())
    }

    #[func]
    fn projection(&mut self, id: GString) -> Variant {
        let l = living!(self);
        to_variant(&l.projection(&id.to_string()))
    }

    #[func]
    fn projections(&mut self) -> Variant {
        let l = living!(self);
        to_variant(&l.projections())
    }

    #[func]
    fn conditions(&mut self) -> Variant {
        let l = living!(self);
        to_variant(&l.conditions())
    }

    /// An entity or a society record (an individual, an office) by id; null if there is none.
    #[func]
    fn entity(&mut self, id: GString) -> Variant {
        let l = living!(self);
        to_variant(&l.entity(&id.to_string()))
    }

    #[func]
    fn open_intents(&mut self, action_prefix: GString) -> Variant {
        let l = living!(self);
        to_variant(&l.open_intents(&action_prefix.to_string()))
    }

    /// Why an actor formed an intent: the actor, the action, its parameters and the beliefs behind it.
    #[func]
    fn explain(&mut self, intent_id: GString) -> Variant {
        let l = living!(self);
        to_variant(&l.explain(&intent_id.to_string()))
    }

    #[func]
    fn host_intents(&mut self) -> Variant {
        let l = living!(self);
        to_variant(&l.host_intents())
    }

    #[func]
    fn host_requests(&mut self) -> Variant {
        let l = living!(self);
        to_variant(&l.host_requests())
    }

    #[func]
    fn report_outcome(&mut self, id: GString, ok: bool, code: GString) -> Variant {
        let l = living!(self);
        match l.report_outcome(&id.to_string(), ok, &code.to_string()) {
            Ok(()) => to_variant(&Value::map([("ok", true.into())])),
            Err(e) => nexus_err(&e),
        }
    }

    /// As `report_outcome`, with what the game measured while carrying the action out (`{name: whole number}`:
    /// time taken, resources used, harm done). The measures go into the outcome telemetry.
    #[func]
    fn report_outcome_measured(&mut self, id: GString, ok: bool, code: GString, measures: VarDictionary) -> Variant {
        let l = living!(self);
        let measures = match to_value(&measures.to_variant()) {
            Ok(m) => m,
            Err(m) => return err("INVALID_SCHEMA", &m),
        };
        match l.report_outcome_measured(&id.to_string(), ok, &code.to_string(), measures) {
            Ok(()) => to_variant(&Value::map([("ok", true.into())])),
            Err(e) => nexus_err(&e),
        }
    }

    /// The game takes an actor for embodied play: from its next safe point every action of that actor arrives in
    /// `host_intents`, to be carried out by `executor` (a name the game chooses, such as `host:scene`). The actor
    /// stays the same actor for the world and the narrative. Returns `{changed_now}`.
    #[func]
    fn claim(&mut self, actor: GString, executor: GString) -> Variant {
        let l = living!(self);
        match l.claim(&actor.to_string(), &executor.to_string()) {
            Ok(now) => to_variant(&Value::map([("changed_now", now.into())])),
            Err(e) => nexus_err(&e),
        }
    }

    /// The game gives an actor back, with what it should now know: `{location?, observations: [{subject,
    /// predicate, value, confidence?}]}`. What changed in the world is submitted as commands before this, and
    /// every intent handed over for the actor needs its outcome reported first. Returns `{changed_now}`.
    #[func]
    fn release(&mut self, actor: GString, report: VarDictionary) -> Variant {
        let l = living!(self);
        let report = match to_value(&report.to_variant()) {
            Ok(r) => r,
            Err(m) => return err("INVALID_SCHEMA", &m),
        };
        match l.release(&actor.to_string(), &report) {
            Ok(now) => to_variant(&Value::map([("changed_now", now.into())])),
            Err(e) => nexus_err(&e),
        }
    }

    /// How closely an actor is being watched, 0 to 1000 (on screen, near the player). The project's detail rules
    /// read it to decide how much of the simulation the actor gets.
    #[func]
    fn set_demand(&mut self, actor: GString, demand: i64) -> Variant {
        let l = living!(self);
        match l.set_demand(&actor.to_string(), demand) {
            Ok(()) => to_variant(&Value::map([("ok", true.into())])),
            Err(e) => nexus_err(&e),
        }
    }

    /// An actor's level of detail: `{profile, executor, epoch, demand, claimed}`, or null.
    #[func]
    fn fidelity(&mut self, actor: GString) -> Variant {
        let l = living!(self);
        to_variant(&l.fidelity(&actor.to_string()))
    }

    /// The identity map: `[{actor, entity}]` for every actor, those promoted during play included.
    #[func]
    fn actors(&mut self) -> Variant {
        let l = living!(self);
        to_variant(&l.actors())
    }

    /// What collectives have ordered their members to do, open and ended.
    #[func]
    fn assignments(&mut self) -> Variant {
        let l = living!(self);
        to_variant(&l.assignments())
    }

    /// The opportunities an actor knows of.
    #[func]
    fn affordances(&mut self, actor: GString) -> Variant {
        let l = living!(self);
        to_variant(&l.affordances(&actor.to_string()))
    }

    /// The news since event sequence `after`, worded by the project's report templates. With an `individual`,
    /// only what that individual could tell of; an empty string gives everything.
    #[func]
    fn reports(&mut self, after: i64, individual: GString) -> Variant {
        let l = living!(self);
        let who = individual.to_string();
        to_variant(&l.reports(after.max(0) as u64, Some(who.as_str()).filter(|w| !w.is_empty())))
    }

    /// Every action outcome so far, with who carried it out, how it ended, how long it took and what was
    /// measured. Save it to a file to calibrate the simulated outcomes against play in the authoring tool.
    #[func]
    fn telemetry(&mut self) -> Variant {
        let l = living!(self);
        to_variant(&l.telemetry())
    }

    /// The save block for the game's save slot.
    #[func]
    fn save(&mut self) -> Variant {
        let l = living!(self);
        to_variant(&l.save())
    }

    /// Loads a save block on a bundle by replaying it. A save from another bundle returns `BUNDLE_CHANGED`.
    #[func]
    fn load(&mut self, bundle_path: GString, block: VarDictionary) -> Variant {
        let bundle = match Self::read_bundle(&bundle_path.to_string()) {
            Ok(b) => b,
            Err(e) => return e,
        };
        let save = match to_value(&block.to_variant()) {
            Ok(s) => s,
            Err(m) => return err("INVALID_SCHEMA", &m),
        };
        match Living::load(&bundle, &save) {
            Ok(l) => {
                let out = self.opened(&l);
                self.living = Some(l);
                self.bundle = Some(bundle);
                out
            }
            Err(e) => nexus_err(&e),
        }
    }
}
