# BlackAxiom Godot 4.7 GDExtension

**What it is for.** The host side: representation, input, and carrying out actions an engine hands over. This extension currently exposes one fixed simulation (`blackaxiom-settlement`) and loads compiled narrative packages (`.cngb`); it does not yet load the world and actor packages SCRIBE exports. That is a limit of this binding, not of the engines. How the packages divide the work: [BlackAxiom architecture](https://github.com/barnstorm/blackaxiom-nexus/blob/main/ARCHITECTURE.md).

Thin in-process Godot 4.7 GDExtension (`cdylib`) exposing `blackaxiom-settlement` (`NEXUS` + `EDICT` + `ORACLE` + `ANIMUS` + `OMEN` + `SCRIBE`) directly to GDScript via `BlackAxiomSettlement` (`RefCounted`). Keeps all Godot host bindings outside the simulation core (NEXUS §16).

## Build

```powershell
# Debug build
cargo build

# Release build
cargo build --release
```

Copy the resulting shared library into `blackaxiom-game/bin/`:

```powershell
copy target\debug\blackaxiom_godot.dll ..\blackaxiom-game\bin\blackaxiom_godot.dll
```

## Exposed GDScript API (`BlackAxiomSettlement`)

- `init_sim(seed: int) -> String` — initializes a fresh settlement world and returns the snapshot JSON.
- `step(ticks: int) -> String` — advances 1–100 NEXUS-coordinated ticks.
- `get_snapshot() -> String` — returns the read-only world/agent/OMEN snapshot JSON.
- `trigger_shortage() -> String` — injects `sim:food_shortage` into EDICT.
- `boost_trust() -> String` — raises cross-faction trust to trigger `sim:faction_alliance`.
- `ack_disclosures() -> String` — acknowledges pending OMEN audience disclosures.
- `load_cngb(path: String) -> String` — hot-loads a SCRIBE-compiled `.cngb` binary package.
- `export_checkpoint() -> String` — exports a NEXUS `CoordinatedCheckpoint`.
