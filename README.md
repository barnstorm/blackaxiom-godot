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
| `step()` | tick report `{tick, receipts, events, intents, narrative_results, projections, conditions_met, conditions_cleared, promoted, retired, fidelity, reports, terminal}` |
| `tick()`, `projection(id)`, `projections()`, `conditions()` | values |
| `entity(id)` | an entity, or a society record (an individual, an office), or null |
| `open_intents(action_prefix)`, `explain(intent_id)` | actors' open intents; an intent with its belief basis |
| `host_intents()`, `host_requests()`, `report_outcome(id, ok, code)` | work handed to the host, and its result |
| `report_outcome_measured(id, ok, code, measures)` | as `report_outcome`, with what the game measured (`{name: whole number}`) |
| `claim(actor, executor)` | `{changed_now}`. The game takes an actor: its actions then arrive in `host_intents` for `executor` |
| `release(actor, {location?, observations})` | `{changed_now}`. The game gives it back, with what it learned in play |
| `set_demand(actor, 0..1000)`, `fidelity(actor)` | how closely an actor is watched; its `{profile, executor, epoch, demand, claimed}` |
| `actors()` | the identity map `[{actor, entity}]`, actors promoted during play included |
| `assignments()`, `affordances(actor)` | what collectives have ordered; the opportunities an actor knows of |
| `reports(after, individual)` | news worded by the project's report templates; with an individual, only what it could tell of |
| `telemetry()` | every action outcome so far, for calibration in SCRIBE |
| `save()` | a replay block for the save slot |
| `load(bundle_path, block)` | as `open`; `{error: "BUNDLE_CHANGED"}` if the save was made with another bundle |

**Playing an actor.** `claim` and `release` change who carries an actor's actions out, never who the actor is: its
world individual, its beliefs and its narrative roles stay. While claimed:

- each of its actions arrives in `host_intents()` with the `executor` and `execution_epoch` it was handed under;
- the game carries the action out its own way, submits what changed as world commands, then reports the outcome,
  ideally after the step in which the world answered those commands;
- an actor with an action under way changes hands when that action ends (`changed_now` is false until then);
- `release` is refused while an intent handed over for the actor has no outcome.

Claims, releases, demand and outcomes are part of the save's replay log.

**Calibration.** Write `telemetry()` to a file under the SCRIBE project and name it in a calibration there. SCRIBE
compares the outcomes the game's executors produced with the outcomes the same actions have when simulated.

Built against the Godot 4.7 API (`compatibility_minimum = "4.7"`).

## Exposed GDScript API (`BlackAxiomSettlement`)

- `init_sim(seed: int) -> String` — initializes a fresh settlement world and returns the snapshot JSON.
- `step(ticks: int) -> String` — advances 1–100 NEXUS-coordinated ticks.
- `get_snapshot() -> String` — returns the read-only world/agent/OMEN snapshot JSON.
- `trigger_shortage() -> String` — injects `sim:food_shortage` into EDICT.
- `boost_trust() -> String` — raises cross-faction trust to trigger `sim:faction_alliance`.
- `ack_disclosures() -> String` — acknowledges pending OMEN audience disclosures.
- `load_cngb(path: String) -> String` — hot-loads a readable narrative content pack (SCRIBE's `.cngpack.json` export; the name is kept for hosts).
- `export_checkpoint() -> String` — exports a NEXUS `CoordinatedCheckpoint`.

## Known issue: the first editor import exits with a crash (Godot 4.7.2, godot-rust 0.5.6)

On a project with no `.godot` folder yet, `godot --headless --import` finishes the import, saves it, and then crashes
while the editor shuts down (exit 139). This happens with any godot-rust 0.5.6 extension that registers a class, even
an empty one; an extension with no classes exits cleanly. Our classes and the engines are not involved.

- Nothing is lost: the import is complete, the next import exits 0, and the game runs normally (checked with a
  12-week run of a bundle, save and reload through `BlackAxiomLiving`).
- In CI or a fresh clone, run the import twice, or accept exit 139 from the first one only.
- To remove: a godot-rust release that fixes shutdown after the first import on 4.7, then re-test with a fresh import.

