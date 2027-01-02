extends SceneTree

func _initialize():
    var fixture = OS.get_cmdline_user_args()[0]
    if OS.get_cmdline_user_args().size() < 2 or not preload("res://backlog_check.gd").run(OS.get_cmdline_user_args()[1]):
        push_error("SDK host backlog check failed")
        quit(1)
        return
    assert(ClassDB.class_exists("BlackAxiomOracle"))
    var oracle = BlackAxiomOracle.new()
    var plan = oracle.plan({"initial":{"ready":false}, "goal":{"ready":true},
        "actions":[{"id":"start", "cost":2, "effects":[{"fact":"ready", "set":true}]}]}, 4)
    assert(plan.plan == ["start"] and plan.cost == 2)
    assert(oracle.assign({"domains":{"x":[1]}, "constraints":[]}, 5).assignment.x == 1)
    assert(oracle.search({"depth":1, "nodes":[{"player":0,"score":0,"moves":{"go":1}},
        {"player":1,"score":3}]}, 2).best_action == "go")
    assert(oracle.plan({}, -1).error == "INVALID_SCHEMA")
    for fenced in [true, false]:
        var session = BlackAxiomSession.new()
        assert(session.actor_backlog().error == "NOT_OPEN")
        assert(session.host_intent_receipts().error == "NOT_OPEN")
        var start = session.open(fixture, "needs", 1, null, []).tick
        assert(session.set_history_retention(-1, null).error == "INVALID_SCHEMA")
        assert(session.set_history_retention(2, 2).world_ticks == 2)
        assert(session.set_retention_policy({"agency_events": 4, "coordinator_events": 2}).agency_ticks == 2)
        assert(session.set_retention_policy({"world_ticks": 0}).agency_events == 4)
        session.set_action_route("performs")
        var epoch = session.claim("agent:ida", "host:view").epoch
        for i in range(start + 1, start + 10):
            assert(not session.step_tick(i, 1000).has("error"))
            if not session.host_intents().is_empty():
                break
        var backlog = session.actor_backlog()
        assert(backlog.has("deferred_events") and backlog.has("decision_starvation_risk"))
        var id = session.host_intents()[0].id
        assert(session.report_progress_as(id, "host:view", epoch + 1, 300).has("error"))
        assert(not session.report_progress_as(id, "host:view", epoch, 300).has("error"))
        assert(session.host_intents()[0].progress == 300)
        var save = session.save()
        var restored = BlackAxiomSession.new()
        assert(not restored.load(fixture, "needs", save, null, false).has("error"))
        assert(restored.retention_policy() == session.retention_policy())
        var gap = restored.provider_events("world", 0, 1)
        assert(gap.error == "HISTORY_GAP" and gap.details.retained_from > 0)
        assert(not restored.events(gap.details.retained_from, 1).has("error"))
        var archive = JSON.parse_string(FileAccess.get_file_as_string(fixture.path_join("needs.edictpack.json")))
        var migrated = BlackAxiomSession.new()
        assert(not migrated.load_migrated(fixture, "needs", save, null, {"previous_world": archive}).has("error"))
        assert(migrated.retention_policy() == restored.retention_policy())
        assert(migrated.load_migrated(fixture, "needs", save, null, {"previous_world": {}}).has("error"))
        assert(migrated.host_intents()[0].progress == 300)
        assert(restored.host_intent_receipts().is_empty())
        var measures = {"units": 2}
        var result
        if fenced:
            var queued = restored.submit({"intent": id, "executor": "host:view", "epoch": epoch})
            assert(queued.operation_id == id and queued.status == "queued")
            var pending = BlackAxiomSession.new()
            assert(not pending.load(fixture, "needs", restored.save(), null, false).has("error"))
            assert(pending.host_intent_receipts() == [queued])
            var answers = pending.step().host_receipts
            assert(answers.size() == 1 and answers[0].operation_id == id and answers[0].status == "completed")
            restored = BlackAxiomSession.new()
            assert(not restored.load(fixture, "needs", pending.save(), null, false).has("error"))
            assert(restored.host_intent_receipts() == answers)
            result = restored.report_outcome_as(id, "host:view", epoch, true, "done", measures)
        else:
            result = restored.report_outcome_measured(id, true, "done", measures)
        assert(not result.has("error"))
        assert(restored.host_intents().is_empty())
        assert(restored.host_intent_receipts().is_empty())
        assert(restored.telemetry() is Dictionary)
    print("BLACKAXIOM_GODOT_PASS")
    quit()
