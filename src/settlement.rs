//! The thin layer the game still touches: the settlement composition exposed to GDScript. Unchanged; it exists
//! only when every engine is compiled in (the `settlement` feature), because the settlement composition links
//! them all. New hosts use `BlackAxiomSession` over the NEXUS composition instead.

use godot::prelude::*;
use nexus::{json, Value};
use settlement::SettlementSim;

/// In-process BlackAxiom settlement controller exposed directly to GDScript.
#[derive(GodotClass)]
#[class(base=RefCounted, init)]
pub struct BlackAxiomSettlement {
    sim: Option<SettlementSim>,
    base: Base<RefCounted>,
}

impl BlackAxiomSettlement {
    fn encode_ok(v: &Value) -> GString {
        GString::from(json::encode(v).as_str())
    }

    fn encode_err(msg: &str) -> GString {
        GString::from(json::encode(&Value::map([("error", msg.into())])).as_str())
    }
}

#[godot_api]
impl BlackAxiomSettlement {
    #[func]
    fn init_sim(&mut self, seed: i64) -> GString {
        match SettlementSim::new(seed.max(0) as u64) {
            Ok(s) => {
                let out = Self::encode_ok(&s.snapshot_json());
                self.sim = Some(s);
                out
            }
            Err(e) => Self::encode_err(&e.message),
        }
    }

    #[func]
    fn get_snapshot(&self) -> GString {
        match &self.sim {
            Some(s) => Self::encode_ok(&s.snapshot_json()),
            None => Self::encode_err("simulation not initialized"),
        }
    }

    #[func]
    fn step(&mut self, ticks: i64) -> GString {
        let Some(s) = self.sim.as_mut() else {
            return Self::encode_err("simulation not initialized");
        };
        let n = ticks.clamp(1, 100);
        for _ in 0..n {
            if let Err(e) = s.step() {
                return Self::encode_err(&e.message);
            }
        }
        Self::encode_ok(&s.snapshot_json())
    }

    #[func]
    fn trigger_shortage(&mut self) -> GString {
        let Some(s) = self.sim.as_mut() else {
            return Self::encode_err("simulation not initialized");
        };
        match s.trigger_shortage() {
            Ok(()) => Self::encode_ok(&s.snapshot_json()),
            Err(e) => Self::encode_err(&e.message),
        }
    }

    #[func]
    fn boost_trust(&mut self) -> GString {
        let Some(s) = self.sim.as_mut() else {
            return Self::encode_err("simulation not initialized");
        };
        match s.boost_faction_trust() {
            Ok(()) => Self::encode_ok(&s.snapshot_json()),
            Err(e) => Self::encode_err(&e.message),
        }
    }

    #[func]
    fn ack_disclosures(&mut self) -> GString {
        let Some(s) = self.sim.as_mut() else {
            return Self::encode_err("simulation not initialized");
        };
        match s.acknowledge_all_disclosures() {
            Ok(_) => Self::encode_ok(&s.snapshot_json()),
            Err(e) => Self::encode_err(&e.message),
        }
    }

    #[func]
    fn load_cngb(&mut self, path: GString) -> GString {
        let Some(s) = self.sim.as_mut() else {
            return Self::encode_err("simulation not initialized");
        };
        match s.load_cngb(&path.to_string()) {
            Ok(()) => Self::encode_ok(&s.snapshot_json()),
            Err(e) => Self::encode_err(&e.message),
        }
    }

    #[func]
    fn export_checkpoint(&self) -> GString {
        let Some(s) = &self.sim else {
            return Self::encode_err("simulation not initialized");
        };
        let cp = s.export_coordinated_checkpoint();
        Self::encode_ok(&Value::map([
            ("ok", true.into()),
            ("checkpoint_bytes", (cp.len() as i64).into()),
            ("tick", s.tick().into()),
        ]))
    }
}
