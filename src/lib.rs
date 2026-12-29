//! Godot 4.7 GDExtension host for BlackAxiom.
//!
//! The optional oracle feature also exposes standalone decision algorithms.
//!
//! - `BlackAxiomSession`: a host session over `nexus::compose::Composition`. The host is an implementor of the
//!   engines' slots through the NEXUS contract and never a consumer of an engine's internals: the engines that are
//!   compiled in (cargo features `edict`, `animus`, `omen`) fill their slots through that contract, and the world
//!   slot or the choosing slot can be filled from GDScript instead (`HostWorld`, `HostChooser`). A session is
//!   opened from a SCRIBE export folder, read as data.
//! All Godot types stay outside the simulation core (NEXUS §16).

mod convert;
mod host_world;
mod session;
#[cfg(feature = "oracle")]
mod oracle_api;
#[cfg(feature = "utilities")]
mod utilities_api;


use godot::prelude::*;

struct BlackAxiomExtension;

#[gdextension]
unsafe impl ExtensionLibrary for BlackAxiomExtension {}
