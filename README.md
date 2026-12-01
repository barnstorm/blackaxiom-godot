# BlackAxiom Godot 4.7 GDExtension

**What it is for.** The host side: representation, input, and carrying out actions an engine hands over. This extension currently exposes one fixed simulation (`blackaxiom-settlement`) and loads compiled narrative packages (`.cngb`); `BlackAxiomLiving` (below) loads any bundle SCRIBE exports: world, actors and narrative together. How the packages divide the work: [BlackAxiom architecture](https://github.com/barnstorm/blackaxiom-nexus/blob/main/ARCHITECTURE.md).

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

## `BlackAxiomLiving`: any SCRIBE bundle (world, actors, narrative)

`scribe bundle <project> <file>` writes one bundle; this class runs it in-process through `link::living`, the same
runtime SCRIBE's living runs use. It knows no game. Payloads are Dictionaries and Arrays. GDScript's JSON floats that
are whole numbers are accepted as integers; a fractional number is refused, because the engines are integer-only.
Errors return `{error, message}` and are never thrown.

| Call | Returns |
|---|---|
| `open(bundle_path, seed)` | `{tick, world_hash, bundle_hash}` |
| `submit({id?, type, params, actor?})` | receipt `{operation_id, status, code, message}`; applied at the next step |
| `step()` | tick report `{tick, receipts, events, intents, narrative_results, projections, conditions_met, conditions_cleared, terminal}` |
| `tick()`, `projection(id)`, `projections()`, `conditions()` | values |
| `entity(id)` | an entity, or a society record (an individual, an office), or null |
| `open_intents(action_prefix)`, `explain(intent_id)` | actors' open intents; an intent with its belief basis |
| `host_intents()`, `host_requests()`, `report_outcome(id, ok, code)` | work handed to the host, and its result |
| `save()` | a replay block for the save slot |
| `load(bundle_path, block)` | as `open`; `{error: "BUNDLE_CHANGED"}` if the save was made with another bundle |

Built against the Godot 4.7 API (`compatibility_minimum = "4.7"`).

## Exposed GDScript API (`BlackAxiomSettlement`)

- `init_sim(seed: int) -> String` — initializes a fresh settlement world and returns the snapshot JSON.
- `step(ticks: int) -> String` — advances 1–100 NEXUS-coordinated ticks.
- `get_snapshot() -> String` — returns the read-only world/agent/OMEN snapshot JSON.
- `trigger_shortage() -> String` — injects `sim:food_shortage` into EDICT.
- `boost_trust() -> String` — raises cross-faction trust to trigger `sim:faction_alliance`.
- `ack_disclosures() -> String` — acknowledges pending OMEN audience disclosures.
- `load_cngb(path: String) -> String` — hot-loads a SCRIBE-compiled `.cngb` binary package.
- `export_checkpoint() -> String` — exports a NEXUS `CoordinatedCheckpoint`.

## Known issue: the first editor import exits with a crash (Godot 4.7.2, godot-rust 0.5.6)

On a project with no `.godot` folder yet, `godot --headless --import` finishes the import, saves it, and then crashes
while the editor shuts down (exit 139). This happens with any godot-rust 0.5.6 extension that registers a class, even
an empty one; an extension with no classes exits cleanly. Our classes and the engines are not involved.

- Nothing is lost: the import is complete, the next import exits 0, and the game runs normally (checked with a
  12-week run of a bundle, save and reload through `BlackAxiomLiving`).
- In CI or a fresh clone, run the import twice, or accept exit 139 from the first one only.
- To remove: a godot-rust release that fixes shutdown after the first import on 4.7, then re-test with a fresh import.

