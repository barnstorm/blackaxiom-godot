# BlackAxiom Godot 4.7 GDExtension

**What it is for.** The host side: representation, input, and carrying out actions an engine hands over, and any slot the game fills itself. `BlackAxiomSession` (below) is a session over the NEXUS composition: the engines that are compiled in (cargo features) fill their slots through the contract, and a GDScript may fill the world slot or the choosing slot instead. How the packages divide the work: [BlackAxiom architecture](https://github.com/barnstorm/blackaxiom-nexus/blob/main/ARCHITECTURE.md).

Thin in-process Godot 4.7 GDExtension (`cdylib`): `BlackAxiomSession` over the NEXUS composition, with EDICT, ANIMUS and OMEN behind cargo features. Keeps all Godot host bindings outside the simulation core (NEXUS §16).

## Build

```powershell
# Debug build
cargo build

# Release build
cargo build --release
```

A debug build takes about four times as long for each tick: play and measure with the release build.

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
| `cargo build` | NEXUS, EDICT, ANIMUS, OMEN (default) |
| `cargo build --no-default-features --features edict` | NEXUS and EDICT only |
| `cargo build --no-default-features --features animus,omen` | NEXUS, ANIMUS and OMEN |
| `cargo build --no-default-features` | NEXUS only |

| Call | Returns |
|---|---|
| `BlackAxiomSession.features()` (static) | the engines this library was built with |
| `open(export_dir, world_id, seed, host_world, graphs)` | `{tick, features, slots}`. `host_world`: a Node whose methods fill the world slot (`HostWorld`), or null for EDICT. `graphs`: the narrative's graphs to start |
| `step_tick(target, budget)`, `step()` | For several ticks use `advance_to`. A jump is refused. `{tick, world_frontier, submitted: [{intent, receipt}], refused: [{intent, performs, receipt, applied}], world_events, narrative_epoch, narrative_requests, routed_requests}`: `submitted` is what the world took at B3, each intent as routed; `refused` is what the session kept back at B2 because the action's mapping named a parameter the intent lacks (FAILED / INVALID_SCHEMA to the agency, nothing sent) |
| `budget` (of `step_tick`, `advance_to`, `step_tick_as`) | how much one tick may do: how many events a part is shown, how much the world and the actors work. What is over waits for a later tick. Below 1 means the session's default (1000), the one `step()` uses. A small budget is not a faster tick: the actors are shown less each tick and fall behind |
| `advance_to(target, budget)` | every logical tick from the last one stepped up to `target`, one coordinated tick each (`Session::advance_to`): an Array of their reports, in order. A frame that covers one tick and a frame that covers five get the same ticks |
| `set_clock_owner(owner)`, `clock_owner()`, `step_tick_as(caller, target, budget)` | names the clock owner, the only caller in whose name a tick is authorized (NEXUS §11): `{clock_owner}`. `step`, `step_tick` and `advance_to` tick in the owner's name; `step_tick_as` ticks in the caller's, and refuses any caller but the owner (`NOT_AUTHORISED`) |
| `set_schedule(part, every_n_ticks, offset)`, `schedules()` | the interval an optional part (`agency` or `narrative`) takes part at; the world advances with every tick. A part not due is asked nothing, and what it is owed waits for its next tick: `{every_n_ticks, offset}`, and `{part: {every_n_ticks, offset}}` |
| `set_wake_policy(part, event_types)`, `wake_policy()`, `wake(part, reason)` | the types of committed world event that call for a part ahead of its interval, and the game's own wake: the part takes part in the next tick, and that tick's report names the cause under `ran.<part>.woken_by`. An empty Array removes a policy |
| `submit_at(tick, command)`, `due_commands()` | a host command due at a logical tick, as `submit` takes one: handed to the world when the clock authorizes that tick; its receipt is in that tick's report under `host_receipts`. `due_commands` lists those still waiting, `[{tick, command}]` |
| `suspend_part(part)`, `resume_part(part)`, `suspended_parts()` | the game holds `agency` or `narrative` out of the ticks and lets it back (NEXUS §20): held, it is asked nothing and what it is owed waits; let back, it is shown every event it waited for, in order and once. The hold is in the save |
| `limits()`, `set_limits({max_due_commands, max_host_commands, max_retained_outcomes})`, `coordinator_limits()`, `set_coordinator_limits(max_in_flight, max_queue_depth)`, `set_agency_queue_depth(n)` | how much may wait (a command over a limit is refused, never dropped unseen) and how many observations the actors take in one tick, the rest carried to the next |
| `set_observation_demand(actor, demand)` | how closely an actor is being watched, 0 to 1000; the actor's fidelity policy reads it: `{actor, demand}` |
| `submit({id?, type, params, actor?, effective_tick?})` | the world's receipt for a host command (a NEXUS intent; the world owns the change) |
| `query(q)`, `provider_query(target, q)` | `{frontier, items}` through `Provider::query_at`: the shared query kinds, to the world, the agency or the narrative |
| `events(after, limit)` | `{events, next_cursor, frontier}` through `Provider::read_events` |
| `narrative_requests()`, `narrative_input(op, type, payload)` | the narrative's open requests (B6/B7); an input to the narrative (a task result, an acknowledgement) |
| `set_host_chooser(node)`, `clear_host_chooser()`, `decisions()` | the choosing slot filled by a GDScript `_decide(request) -> int`; the requests answered, as data |
| `tick()`, `frontier()`, `state_hashes()`, `slots()`, `ownership()`, `describe()`, `symbols()` | the session's state through the contract |

The surface a game needs beyond a tick (what the Corvasse adapter's eleven calls map to):

| Call | Returns |
|---|---|
| `save()` | the host library's save block (`blackaxiom_host::Session::save`): every present slot's `nexus::Checkpoint` export (the world, the agency and the narrative: OMEN restores from its own checkpoint since omen 0ab967e) and the composition's own record (`Composition::checkpoint`: the world cursor, the narrative requests outstanding at the world, the receipts owed, the transaction counter, the wakes owed, the coordinator's record and the ownership map) in one `nexus::CoordinatedCheckpoint` (encoded, checksummed, content-hash locked), with `tick`, `cursor` and `reported_cursor`, `schedules`, `wake_policy`, `due_commands`, `recording`, `outstanding_requests`, `host_intents`, `claimed`, `decision_providers`, `decision_epochs`, `dispatched`, `representation_changes`, `seed`, `graphs`, `export_hash`, `content_hashes`, `components` and `unsaved` (a slot whose checkpoint could not be taken, named with the reason; empty when every slot saved) |
| `load(dir, world_id, block, host_world, restart_unsaved)` | opens the export afresh and restores the block: `{tick, features, slots, world_hash, export_hash, restored, restarted, unsaved, mismatched, decision_providers_to_register, decision_authorities, claims_lapsed}`; `{error: EXPORT_CHANGED}` on another export, `INVALID_SCHEMA` or `INCOMPATIBLE_VERSION` on a tampered checkpoint or one of another engine version, `MISSING_CAPABILITY` for a slot this build lacks, `INCOMPLETE_SAVE` when a present slot was not saved and the host did not accept its restart (never accepted for the agency), each with nothing restored. `mismatched` names a slot whose restore gave another state hash than it saved: reported, not refused |
| `actor_backlog()` | Deferred events and observations, oldest age in ticks, oldest due decision tick, missed decision windows and starvation risk. Absent ages are null. |
| `set_history_retention(world_ticks, agency_ticks)` | Limit EDICT audit history and ANIMUS closed-intent history. Pass a nonnegative integer or null per slot. Zero keeps necessary causes and unread events. Receipts remain for duplicate detection. |
| `retention_policy()`, `set_retention_policy(changes)` | Read or change journal, trace and tick limits. Changes persist across saves and replay. See [History windows](#history-windows). |
| `load_migrated(dir, world_id, block, host_world, migration)` | Supply archived JSON for changed packages in `previous_world`, `previous_agency`, `previous_symbols` or OMEN's `previous_pack`. The host checks the old export and rejects incompatible changes. Optional `graph_replacements` maps old IDs to new IDs. Optional `node_replacements`, `role_replacements` and `obligation_replacements` map each new graph ID to an old-to-new ID map. Keep the original save and export until the migrated copy has been checked. |
| `report_progress_as(id, executor, epoch, progress)` | Confirm progress under the current lease. Held intents use 0-1000. Activities use confirmed units. |
| `report_outcome_as(id, executor, epoch, ok, code, measures)` | Report a measured result under the current lease. Keep the executor and epoch from the handoff. |
| `report_outcome_measured(id, ok, code, measures)`, `telemetry()` | The original executor may report measured results before handover. Read retained telemetry separately. |
| `report_outcome(id, ok, code)` | `{operation_id, status, code, route}`: a held intent's result to the agency through `DecisionCollector::apply_outcome` (`route: host_intent`), or a narrative request's result through the narrative's input, `core:record_task_result` (`route: narrative_request`) |
| `host_requests()`, `host_intents()` | The narrative's open requests to the host and the intents held for its claimed actors, respectively. A held intent includes `id`, `actor`, `action`, the mapped world command and arguments (`performs`, `params`), the world entity (`entity`), the actor's own `parameters`, `executor`, `epoch`, `state` and `requested_tick`. |
| `host_intent_receipts()` | World receipts for submitted intents still awaiting the executor's report. After `load`, match each receipt's `operation_id` to a held intent's `id` before dispatch. Wait for a terminal receipt without replaying the action. Report the result once via `report_outcome_as` under the current lease. The query leaves the session unchanged. |
| `claim(actor, executor)`, `release(actor)` | the host takes an actor and gives it back through NEXUS §13's hand-over: at the barrier the session is at, the kernel takes the actor's execution checkpoint, the old executor's lease is revoked and the new one granted at the next epoch (`{actor, executor, epoch, changed_now, receipt}`), the old epoch is fenced from here, and the execution authority over the actor moves in the ownership map; from its next decision its actions are held back from the world for the host |
| `open_intents(prefix)`, `explain(id)` | the agency's open intents through its state query (`kind: state`: the contract carries them); an intent with its basis, read from the kernel because the contract's state query does not carry `intent_basis` |
| `set_promotion_callback(node, event_types)`, `clear_promotion_callback()`, `promotions()`, `actors()` | "who becomes an actor" put to `_who_becomes_an_actor(question) -> Array` when the world commits an event of a registered type, with the event and the candidate individuals as data, before the agency is shown the event; default nobody; each answer created through `agent.create`. `actors()` is the identity map the session knows, `[{actor, entity}]`: the symbol file's `bindings` at open (SCRIBE cf3e71f) and each actor promoted in play; an actor missing from it acts as its own entity id |
| `perceive_setup()` | `{ok: true}`: the actors perceive the world's setup (who is where, what each place offers), as far as each may see it. Called after `open` and before the first tick, where the project's `perceive_setup` is on; later it is refused (`INVALID_TRANSITION`) and changes nothing; a loaded session never needs it |
| `action_bindings()`, `set_action_route("actor" \| "performs")` | `{action: {performs: world command, label, params?, placeholders?}}`: the symbol file's action definitions that name the world action carrying them out (D6), with the parameter mapping and its legend as the file has them (SCRIBE cf3e71f). With the route `performs`, each intent the agency returns at B2 reaches the world as that world action, its parameters the mapping filled as the legend says (a whole `{name}` is the intent's parameter, `{name}` in text its string, `$actor`/`{actor}` the acting actor's world entity, `$account` `account:` and that entity, other text as written), under that entity as `actor_ref`: what link's template and bindings did, now from data. A `{name}` the intent lacks refuses the intent (`refused` in the report). A definition that names the command alone (a `performs` string, a file written before cf3e71f) is still accepted: the action is routed under that name with the intent's parameters and actor as they are. Default `actor`: the action symbol itself |

What these stand in for, and name: the composition's read cursor, its outstanding requests and its tick are in its
own checkpoint (`Composition::checkpoint`, NEXUS §18), which the save carries as a component; the session also keeps
the cursor the agency was shown at B4, the fallback for a save made before that component stood, and resumes the
world's reads from it after a restore. The composition delivers at B4 the final receipt of an intent the world queued
at B3 (NEXUS §12.2; nexus cf00703); after each tick the session also asks the world for the status of each intent and
host command still open, and applies an answer the world has given since to the agency ahead of the next B4. OMEN has
a `nexus::Checkpoint` and is a component of the save like the other engines. The actor-to-individual
identity map and the parameter mapping for `performs` were in link's frozen template and bindings only (D4-2) and are
now data in the symbol file (`bindings`, `performs {command, params}`), which the session reads; the save keeps no
identity key of its own. A `{name}` inside
text is substituted only for a string parameter (link's rule), and `set_action_route("performs")` on a file without
`bindings` routes every actor under its own id.

A GDScript world implements `_describe`, `_frontier`, `_query_at`, `_read_events`, `_submit`, `_status`, `_advance_to`
(and optionally `_validate`, `_cancel`, `_state_hash`, `_export_checkpoint`, `_restore_checkpoint`); a GDScript chooser
implements `_decide`. The exact protocol, the build and run commands of the three headless proofs (6a, 6b, 6c) and
what they could not prove are in [`blackaxiom-game/README.md`](../blackaxiom-game/README.md).

Built against the Godot 4.7 API (`compatibility_minimum = "4.7"`).

## History windows

```gdscript
var policy = session.set_retention_policy({
    "world_ticks": 16, "agency_ticks": 16,
    "agency_events": 128, "coordinator_events": 128,
    "max_selection_traces": 64, "max_activation_trace": 64,
    "max_journal_events": 256
})
```

Only supplied fields change. Pass `null` to reset a field to its default. Tick windows accept zero.
Event and trace counts must be positive integers. ANIMUS keeps up to `agency_events` decision events
(default 4096). NEXUS keeps `coordinator_events` entries in each coordinator and presentation journal
(default 256) after the host finishes the step. OMEN trims selection and activation traces at epoch
boundaries. Its `max_journal_events` must be at least two to fit a compaction summary and a recent event.
The optional `max_concurrent_instances` refuses new starts at capacity without evicting live instances.
OMEN keeps consumed-event records because another scope may still need the same event.

Use fields for installed slots only. A host world manages its own history. Growing a window cannot
recover discarded events. A reader behind the retained window receives `HISTORY_GAP` and must refresh
its view before resuming from a current cursor.

## Optional ORACLE calls from GDScript

Enable the `oracle` Cargo feature on the extension to register `BlackAxiomOracle`.
The default build omits it. Each call works on the supplied dictionary without opening or changing a session.
Pass only the facts the deciding actor may know. Each call takes a positive integer work budget.

```gdscript
var oracle = BlackAxiomOracle.new()
var result = oracle.plan({
    "initial": {"units": 0},
    "goal": [{"fact": "units", "at_least": 2}],
    "actions": [{"id": "collect", "cost": 1, "effects": [{"fact": "units", "add": 1}]}]
}, 8)
# result.plan == ["collect", "collect"], result.cost == 2

var choice = oracle.search({"depth": 1, "nodes": [
    {"player": 0, "score": 0, "moves": {"wait": 1, "advance": 2}},
    {"player": 1, "score": 0}, {"player": 1, "score": 3}
]}, 8)
# choice.best_action == "advance", choice.score == 3

var placement = oracle.assign({
    "domains": {"a": [1, 2], "b": [1, 2]},
    "constraints": [{"op": "not_equal", "variables": ["a", "b"]}]
}, 8)
# placement.assignment == {"a": 1, "b": 2}
```

Check for `error` and `message` on invalid input. A `status` of `budget_exhausted` leaves the question open.
Planning and assignment can return `proven_infeasible` when search finishes without a solution.

- `plan` counts `expansions` and returns `solved` with a minimum-cost plan. Use a dictionary for exact goal equality or an array of [ORACLE conditions](../blackaxiom-oracle/schemas/goap_planning_context.md). Give each action a unique ID and a nonnegative integer cost. Cost times budget must fit a signed 64-bit integer.
- `search` counts `nodes_visited` in alpha-beta search. Node zero is the root. Players are 0 and 1. Scores are signed 63-bit integers from the root player's perspective, including at a depth cutoff. Moves map names to zero-based indices. Omit moves for leaves. Supply a depth of 1 through 64 and up to 64 moves per node. A `solved` result covers the requested depth. A budget-limited choice is provisional.
- `assign` counts assignment `steps` and returns `feasible` with an assignment. Supply up to 128 integer domains. Use `not_equal` or `less_than` with two variables, or `sum_at_most` with a nonempty variable list and integer `limit`.

## Known issue: the first editor import exits with a crash (Godot 4.7.2, godot-rust 0.5.6)

On a project with no `.godot` folder yet, `godot --headless --import` finishes the import, saves it, and then crashes
while the editor shuts down (exit 139). This happens with any godot-rust 0.5.6 extension that registers a class, even
an empty one; an extension with no classes exits cleanly. Our classes and the engines are not involved.

- Nothing is lost: the import is complete, the next import exits 0, and the game runs normally (checked with a
  12-week run of a bundle, save and reload).
- In CI or a fresh clone, run the import twice, or accept exit 139 from the first one only.
- To remove: a godot-rust release that fixes shutdown after the first import on 4.7, then re-test with a fresh import.


## Typed utilities: `BlackAxiomUtilities`

A separate, optional class over ORACLE's standalone utility core. It is not `BlackAxiomOracle`, whose `assign` is the
constraint solver and is unchanged. Build it one of two ways, and load only one of them in a project:

| Build | Holds |
|---|---|
| `cargo build --features utilities` | the session extension plus `BlackAxiomUtilities` |
| `cargo build` in `utilities/` | `BlackAxiomUtilities` alone: no NEXUS, host library or engine |

Assignment, planning and table search are bound, each over an **experimental** path: the assignment backend is under verification, so `allow_experimental` must be true
and each report says `experimental`. Priority greedy is feasible only, without required participants. The memory limit covers the solver's own
memory, not the whole call. The call is synchronous and cannot be cancelled.

```gdscript
var report = BlackAxiomUtilities.new().assign_matching(
    {"policy": "max_benefit", "left": [1, 2], "right": [10, 11], "edges": [
        {"id": 1, "left": 1, "right": 10, "benefit": 10},
        {"id": 2, "left": 1, "right": 11, "benefit": 9},
        {"id": 3, "left": 2, "right": 10, "benefit": 8}]},
    {"work": {"participant": 10000, "edge": 10000}, "memory_limit_bytes": 1048576,
     "guarantee": "optimal", "allow_experimental": true})
# report.status == "optimal", report.pairs == [2, 3], report.benefit == 17
```

`status` is `optimal`, `feasible`, `proven_infeasible` (with `witness`) or `stopped` (with `stop_reason`). A refused
request returns `{error, field, message}`. Pairs are edge IDs. A report proposes a choice; your game decides whether
to act on it.

`plan_actions(problem, limits)` finds a minimum-cost action sequence in one blocking call. Facts are slot numbers:
`initial` holds one value per slot (`null` absent, `"unknown"`, an integer, or `{"symbol": n}`), `tests` and `changes`
are tables, each action names a run of rows in them, and `goal` is a run of `tests`. Limits are `node_expansion`,
`planning_step`, `memory_limit_bytes` and `allow_experimental`. A report has `actions` (your action IDs) and `cost`.
It cannot be resumed or saved: after a load, call it again.

`search_minimax(table, limits)` and `search_sample(table, limits)` search a game you write out as data: `players`,
`root` and `nodes`, each `{player, score, moves}` with `player` null at a terminal node and `score` the value to player
0. Limits are `horizon`, `max_actions`, `transitions`, `memory_limit_bytes` and `allow_experimental`, plus `opponents`
for minimax, or `estimate`, `rollouts` and `seed` for sampling. `status` is `complete`, `work_limit` or
`memory_limit`. A minimax `chosen` is `[move, value]`, a sampled one is a move index, and both are null unless
`complete`. A sampled estimate is not a minimax value.

`schedule_jobs(problem, limits)` places jobs on capacity calendars: `horizon`, `resources` (`id`, `capacity` spans)
and `jobs` (`id`, `release`, `deadline`, `duration`, `demands`, `predecessors`, `preemption`). Limits are
`work: {entry}`, `memory_limit_bytes`, `guarantee` (`optimal` means shortest makespan), `solver` and
`allow_experimental`. It solves jobs that may be split, each using one resource, with equal demands per resource; for
anything else it can only prove infeasibility, and otherwise answers `unsupported`, which says nothing about
feasibility. A call cannot be cancelled or resumed. `check_timetable(problem, timetable, limits)` recomputes a
timetable's constraints and `schedule_overload(problem, limits)` looks only for a proof of infeasibility; their limits
are `work: {entry}` and `memory_limit_bytes`.

`check_layout`, `validate_layout` and `revalidate_layout` check a proposed placement, and `check_model`,
`validate_values` and `revalidate_values` proposed integer values, against what you declare. They solve nothing and,
like the core's validators, take no work or byte limit. Revalidate by passing back the report validation returned.
