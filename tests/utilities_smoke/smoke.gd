extends SceneTree

# Runs the shared conformance files through BlackAxiomUtilities. The argument is their folder.
# Every case needs only this extension; the class is named through ClassDB so the script loads without it.

var failures := 0

func check(ok: bool, what: String) -> void:
	if not ok:
		failures += 1
		push_error(what)

# JSON numbers arrive as floats and report lists as packed arrays: compare them as plain integers and arrays.
func plain(value):
	if value is float:
		return int(value)
	if value is Array or value is PackedInt64Array:
		var out := []
		for item in value:
			out.append(plain(item))
		return out
	if value is Dictionary:
		var out := {}
		for key in value:
			out[key] = plain(value[key])
		return out
	return value

func same(got, expected) -> bool:
	return typeof(got) == typeof(expected) and got == expected

func run(path: String, version: int, call: Callable) -> void:
	var fixture = JSON.parse_string(FileAccess.get_file_as_string(path))
	if fixture == null or int(fixture.format_version) != version or fixture.cases.is_empty():
		check(false, "missing, unknown or empty fixture " + path)
		return
	for case in fixture.cases:
		if case.requires == "run":
			print("SKIP %s: this class does not call Run/assign" % case.name)
			continue
		var got: Dictionary = plain(call.call(case.input, case.limits))
		var expected: Dictionary = plain(case.expect)
		if expected.has("error"):
			check(got.get("error") == expected.error.code and got.get("field") == expected.error.field
					and got.get("reason") == expected.error.get("reason"),
				"%s: %s" % [case.name, got])
			continue
		for key in expected:
			check(got.has(key) and same(got[key], expected[key]), "%s: %s is %s" % [case.name, key, got.get(key)])

# A search case names its mode inside the input.
func search_call(input: Dictionary, limits: Dictionary, utilities: Object) -> Dictionary:
	var table := input.duplicate()
	table.erase("mode")
	if input.mode == "minimax":
		return utilities.search_minimax(table, limits)
	return utilities.search_sample(table, limits)

# Validation, then revalidation of what it returned when the case names a current revision.
func place_call(input: Dictionary, limits: Dictionary, utilities: Object) -> Dictionary:
	var out: Dictionary = utilities.validate_layout(input.problem, input.proposal, int(limits.input_revision))
	if out.has("error") or not limits.has("current_revision"):
		return out
	return utilities.revalidate_layout(input.problem, out, int(limits.current_revision))

func values_call(input: Dictionary, limits: Dictionary, utilities: Object) -> Dictionary:
	var out: Dictionary = utilities.validate_values(input.model, input.proposal, int(limits.input_revision))
	if out.has("error") or not limits.has("current_revision"):
		return out
	return utilities.revalidate_values(input.model, out, int(limits.current_revision))

func _initialize() -> void:
	var args := OS.get_cmdline_user_args()
	if not ClassDB.class_exists("BlackAxiomUtilities") or args.size() < 1:
		push_error("BlackAxiomUtilities or the fixture folder is missing")
		quit(1)
		return
	var utilities = ClassDB.instantiate("BlackAxiomUtilities")
	run(args[0].path_join("assign.v3.json"), 3, utilities.assign_matching)
	run(args[0].path_join("plan.v2.json"), 2, utilities.plan_actions)
	run(args[0].path_join("search.v1.json"), 1, search_call.bind(utilities))
	run(args[0].path_join("schedule.v1.json"), 1, utilities.schedule_jobs)
	run(args[0].path_join("place.v1.json"), 1, place_call.bind(utilities))
	run(args[0].path_join("values.v1.json"), 1, values_call.bind(utilities))

	# A timetable is checked without solving, and overload alone proves nothing here.
	var late := {"horizon": {"start": 0, "end": 10}, "resources": [{"id": 1, "capacity": [{"start": 0, "end": 10, "capacity": 1}]}],
		"jobs": [{"id": 10, "release": 2, "deadline": 10, "duration": 3, "demands": [{"resource": 1, "amount": 1}],
			"predecessors": [], "preemption": "allowed"}]}
	var bounds := {"work": {"entry": 100000}, "memory_limit_bytes": 1048576}
	var held: Dictionary = utilities.check_timetable(late, [{"job": 10, "intervals": [{"start": 2, "end": 5}]}], bounds)
	check(held.get("status") == "valid" and held.get("makespan") == 5, "check: %s" % held)
	var broken: Dictionary = utilities.check_timetable(late, [{"job": 10, "intervals": [{"start": 0, "end": 3}]}], bounds)
	check(broken.get("error") == "invalid_solution", "broken timetable: %s" % broken)
	var none: Dictionary = utilities.schedule_overload(late, bounds)
	check(none.get("status") == "unknown" and none.get("witness") == null, "overload: %s" % none)

	# The bulk form gives the same answer as the dictionaries.
	var bulk: Dictionary = utilities.assign_matching(
		{"policy": "max_benefit", "left": PackedInt64Array([1, 2]), "right": PackedInt64Array([10, 11]),
			"edges": PackedInt64Array([1, 1, 10, 10, 0, 2, 1, 11, 9, 0, 3, 2, 10, 8, 0])},
		{"work": {"participant": 100000, "edge": 100000}, "memory_limit_bytes": 1048576,
			"guarantee": "optimal", "allow_experimental": true})
	check(bulk.get("benefit") == 17 and bulk.get("pairs") == PackedInt64Array([2, 3]), "bulk: %s" % bulk)

	if failures == 0:
		print("BLACKAXIOM_UTILITIES_PASS")
	quit(0 if failures == 0 else 1)
