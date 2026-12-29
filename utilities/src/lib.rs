//! The standalone build of `BlackAxiomUtilities`. A project loads this library or the session extension built with
//! the `utilities` feature, never both: each registers the same class.

#[path = "../../src/utilities_api.rs"]
mod utilities_api;

use godot::prelude::*;

struct BlackAxiomUtilitiesExtension;

#[gdextension]
unsafe impl ExtensionLibrary for BlackAxiomUtilitiesExtension {}
