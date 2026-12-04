# BlackAxiom Godot 4.7 GDExtension

**What it is for.** The host side: representation, input, and carrying out actions an engine hands over, and any slot the game fills itself. `BlackAxiomSession` (below) is a session over the NEXUS composition: the engines that are compiled in (cargo features) fill their slots through the contract, and a GDScript may fill the world slot or the choosing slot instead. Two older classes remain, unchanged, for the game that still touches them: `BlackAxiomSettlement` (one fixed settlement simulation) and `BlackAxiomLiving` (any SCRIBE bundle through `link::living`, the stopgap). How the packages divide the work: [BlackAxiom architecture](https://github.com/barnstorm/blackaxiom-nexus/blob/main/ARCHITECTURE.md).

Thin in-process Godot 4.7 GDExtension (`cdylib`): `BlackAxiomSession` over the NEXUS composition, with EDICT, ANIMUS and OMEN behind cargo features; and, behind the `settlement` feature, `BlackAxiomSettlement` (`RefCounted`) exposing the settlement composition (`NEXUS` + `EDICT` + `ORACLE` + `ANIMUS` + `OMEN`) and `BlackAxiomLiving` over `blackaxiom-link`. Keeps all Godot host bindings outside the simulation core (NEXUS §16).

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

## `BlackAxiomSession`: the host as an implementor of slots over the NEXUS composition

`BlackAxiomSession` (`RefCounted`) is a host session over `nexus::compose::Composition`. It is opened from a SCRIBE
export folder, read as data (`<world_id>.symbols.json` and the package of each engine that is compiled in), and the
engines that are present fill their slots through the contract: EDICT as `nexus::Provider`/`Advance`/`Checkpoint`,
ANIMUS as `DecisionCollector` with its decision point, OMEN as `NarrativeRunner` over `ProviderView`. The composition
builds the ownership map from the slots, drives B0 to B7 and enforces AUTH-001 and AUTH-005. The host is never a
consumer of an engine's internals (AGENTS.md rules 1 to 3).

The engines are cargo features, each optional (ARC-007):

| Build | Holds |
|---|---|
| `cargo build` | NEXUS, EDICT, ANIMUS, OMEN (default) and, with them, `settlement`: ORACLE, link, `BlackAxiomSettlement` and `BlackAxiomLiving` |
| `cargo build --no-default-features --features edict` | NEXUS and EDICT only |
| `cargo build --no-default-features --features animus,omen` | NEXUS, ANIMUS and OMEN |
| `cargo build --no-default-features` | NEXUS only |

`BlackAxiomSettlement` and `BlackAxiomLiving` (the thin layer the game still touches) are unchanged and compile only
when every engine is on, because link and the settlement composition link them all.

| Call | Returns |
|---|---|
| `BlackAxiomSession.features()` (static) | the engines this library was built with |
| `open(export_dir, world_id, seed, host_world, graphs)` | `{tick, features, slots}`. `host_world`: a Node whose methods fill the world slot (`HostWorld`), or null for EDICT. `graphs`: the narrative's graphs to start |
| `step_tick(target, budget)`, `step()` | `{tick, world_frontier, submitted: [{intent, receipt}], refused: [{intent, performs, receipt, applied}], world_events, narrative_epoch, narrative_requests, routed_requests}`: `submitted` is what the world took at B3, each intent as routed; `refused` is what the session kept back at B2 because the action's mapping named a parameter the intent lacks (FAILED / INVALID_SCHEMA to the agency, nothing sent) |
| `submit({id?, type, params, actor?, effective_tick?})` | the world's receipt for a host command (a NEXUS intent; the world owns the change) |
| `query(q)`, `provider_query(target, q)` | `{frontier, items}` through `Provider::query_at`: the shared query kinds, to the world, the agency or the narrative |
| `events(after, limit)` | `{events, next_cursor, frontier}` through `Provider::read_events` |
| `narrative_requests()`, `narrative_input(op, type, payload)` | the narrative's open requests (B6/B7); an input to the narrative (a task result, an acknowledgement) |
| `set_host_chooser(node)`, `clear_host_chooser()`, `decisions()` | the choosing slot filled by a GDScript `_decide(request) -> int`; the requests answered, as data |
| `tick()`, `frontier()`, `state_hashes()`, `slots()`, `ownership()`, `describe()`, `symbols()` | the session's state through the contract |

The surface a game needs beyond a tick (what the Corvasse adapter's eleven calls map to; none of it goes through
`blackaxiom-link`):

| Call | Returns |
|---|---|
| `save()` | the save block: every present slot's `nexus::Checkpoint` export in one `nexus::CoordinatedCheckpoint` (encoded, checksummed, content-hash locked), with `tick`, `cursor` (what the agency has been shown up to), `outstanding_requests`, `host_intents`, `claimed`, `identity`, `seed`, `graphs`, `export_hash`, `components` and `unsaved` (a slot with no restore: OMEN today, named with the reason) |
| `load(dir, world_id, block, host_world, restart_unsaved)` | opens the export afresh and restores the block: `{tick, features, slots, world_hash, export_hash, restored, restarted, unsaved, mismatched}`; `{error: EXPORT_CHANGED}` on another export, `INVALID_SCHEMA` on a tampered checkpoint, `INCOMPLETE_SAVE` when a present slot was not saved and the host did not accept its restart. `mismatched` names a slot whose restore gave another state hash than it saved (ANIMUS's snapshot round trip maps a running or rejected intent to dispatched) |
| `report_outcome(id, ok, code)` | `{operation_id, status, code, route}`: a held intent's result to the agency through `DecisionCollector::apply_outcome` (`route: host_intent`), or a narrative request's result through the narrative's input, `core:record_task_result` (`route: narrative_request`) |
| `host_requests()`, `host_intents()` | the narrative's open requests to the host (not the ones the composition routes to the world); the intents the host carries for its claimed actors, `[{id, actor, action, performs, params, entity, parameters, executor, state, requested_tick}]`: the world command its action definition names (`performs`) with the definition's mapping filled (`params`), the actor's world entity (`entity`) and the actor's own parameters (`parameters`) |
| `claim(actor, executor)`, `release(actor)` | the host takes an actor and gives it back through NEXUS §13's hand-over: at the barrier the session is at, the kernel takes the actor's execution checkpoint, the old executor's lease is revoked and the new one granted at the next epoch (`{actor, executor, epoch, changed_now, receipt}`), the old epoch is fenced from here, and the execution authority over the actor moves in the ownership map; from its next decision its actions are held back from the world for the host |
| `open_intents(prefix)`, `explain(id)` | the agency's open intents through its state query (`kind: state`: the contract carries them); an intent with its basis, read from the kernel because the contract's state query does not carry `intent_basis` |
| `set_promotion_callback(node, event_types)`, `clear_promotion_callback()`, `promotions()`, `actors()` | "who becomes an actor" put to `_who_becomes_an_actor(question) -> Array` when the world commits an event of a registered type, with the event and the candidate individuals as data, before the agency is shown the event; default nobody; each answer created through `agent.create`. `actors()` is the identity map the session knows, `[{actor, entity}]`: the symbol file's `bindings` at open (SCRIBE cf3e71f) and each actor promoted in play; an actor missing from it acts as its own entity id |
| `action_bindings()`, `set_action_route("actor" \| "performs")` | `{action: {performs: world command, label, params?, placeholders?}}`: the symbol file's action definitions that name the world action carrying them out (D6), with the parameter mapping and its legend as the file has them (SCRIBE cf3e71f). With the route `performs`, each intent the agency returns at B2 reaches the world as that world action, its parameters the mapping filled as the legend says (a whole `{name}` is the intent's parameter, `{name}` in text its string, `$actor`/`{actor}` the acting actor's world entity, `$account` `account:` and that entity, other text as written), under that entity as `actor_ref`: what link's template and bindings did, now from data. A `{name}` the intent lacks refuses the intent (`refused` in the report). A definition that names the command alone (a `performs` string, a file written before cf3e71f) is still accepted: the action is routed under that name with the intent's parameters and actor as they are. Default `actor`: the action symbol itself |

What these stand in for, and name: NEXUS's composition keeps its read cursor, its outstanding requests and the
coordinator's tick private and in no checkpoint (NEXUS §18), so the session saves the cursor it observed at B4 and
resumes the world's reads from it after a restore, and saves the requests as a record only; `Composition::step_tick`
applies the receipts the world gives at B3 and never the final receipt of a queued command, so the session polls it
after the tick and applies it to the agency (NEXUS §12.2); OMEN has no `nexus::Checkpoint`; the actor-to-individual
identity map and the parameter mapping for `performs` were in link's frozen template and bindings only (D4-2) and are
now data in the symbol file (`bindings`, `performs {command, params}`), which the session reads; a `{name}` inside
text is substituted only for a string parameter (link's rule), and `set_action_route("performs")` on a file without
`bindings` routes every actor under its own id.

A GDScript world implements `_describe`, `_frontier`, `_query_at`, `_read_events`, `_submit`, `_status`, `_advance_to`
(and optionally `_validate`, `_cancel`, `_state_hash`, `_export_checkpoint`, `_restore_checkpoint`); a GDScript chooser
implements `_decide`. The exact protocol, the build and run commands of the three headless proofs (6a, 6b, 6c) and
what they could not prove are in [`blackaxiom-game/README.md`](../blackaxiom-game/README.md).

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
| `claim(actor, executor)` | `{epoch, changed_now, receipt}`. The game takes an actor: its actions then arrive in `host_intents` for `executor`, under that epoch |
| `release(actor, {location?, observations})` | `{changed_now}`. The game gives it back, with what it learned in play |
| `set_demand(actor, 0..1000)`, `fidelity(actor)` | how closely an actor is watched; its `{profile, executor, epoch, demand, claimed}` |
| `actors()` | the identity map `[{actor, entity}]`, actors promoted during play included |
| `assignments()`, `affordances(actor)` | what collectives have ordered; the opportunities an actor knows of |
| `reports(after, individual)` | news worded by the project's report templates; with an individual, only what it could tell of |
| `telemetry()` | every action outcome so far, for calibration in SCRIBE |
| `save()` | a replay block for the save slot |
| `load(bundle_path, block)` | as `open`; `{error: "BUNDLE_CHANGED"}` if the save was made with another bundle |

**Playing an actor.** `claim` and `release` change who carries an actor's actions out, never who the actor is: its
world individual, its beliefs and its narrative roles stay. Each is a hand-over at a barrier (NEXUS §13): the
kernel's checkpoint of the actor's activity is taken, the lease moves to the new executor at the next epoch, and a
result that arrives under the old epoch is refused. While claimed:

- each of its new actions arrives in `host_intents()` with the `executor` and `execution_epoch` it was handed under;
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

