//! Godot 4.7 GDExtension host for BlackAxiom.
//!
//! Two things live here, and the second is on its way out:
//!
//! - `BlackAxiomSession`: a host session over `nexus::compose::Composition`. The host is an implementor of the
//!   engines' slots through the NEXUS contract and never a consumer of an engine's internals: the engines that are
//!   compiled in (cargo features `edict`, `animus`, `omen`) fill their slots through that contract, and the world
//!   slot or the choosing slot can be filled from GDScript instead (`HostWorld`, `HostChooser`). A session is
//!   opened from a SCRIBE export folder, read as data.
//! - `BlackAxiomSettlement` and `BlackAxiomLiving` (feature `settlement`): the thin layer the game still
//!   touches, through the settlement composition and `blackaxiom-link`. Unchanged; nothing new goes into them.
//!
//! All Godot types stay outside the simulation core (NEXUS §16).

mod convert;
mod host_world;
mod session;

#[cfg(feature = "settlement")]
mod living;
#[cfg(feature = "settlement")]
mod settlement;

use godot::prelude::*;

struct BlackAxiomExtension;

#[gdextension]
unsafe impl ExtensionLibrary for BlackAxiomExtension {}
