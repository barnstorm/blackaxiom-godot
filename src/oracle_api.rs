//! Stateless, optional GDScript entry points. All three operate on caller-supplied
//! data and use ORACLE's work counters. None reads or advances a live session.
use crate::convert::{err, nexus_err, to_value, to_variant};
use godot::prelude::*;
use nexus::{ErrorCode, NexusError, Value};
use oracle::algorithms::{
    alpha_beta, plan_goap, solve_csp, Condition, Constraint, CspOutcome, CspProblem,
    Goal, GoapAction, GoapOutcome,
};
use oracle::{HypotheticalModel, ModelCapabilities, ModelDescriptor};
use std::collections::{BTreeMap, BTreeSet};

#[derive(GodotClass)]
#[class(base=RefCounted, init)]
pub struct BlackAxiomOracle {
    base: Base<RefCounted>,
}

#[godot_api]
impl BlackAxiomOracle {
    #[func]
    fn plan(&self, problem: Variant, budget: i64) -> Variant {
        run(problem, budget, plan)
    }

    #[func]
    fn search(&self, problem: Variant, budget: i64) -> Variant {
        run(problem, budget, search)
    }

    #[func]
    fn assign(&self, problem: Variant, budget: i64) -> Variant {
        run(problem, budget, assign)
    }
}

fn run(problem: Variant, budget: i64, solve: fn(&Value, u64) -> nexus::Result<Value>) -> Variant {
    if budget < 1 {
        return err("INVALID_SCHEMA", "budget must be positive");
    }
    let data = match to_value(&problem) {
        Ok(data) => data,
        Err(message) => return err("INVALID_SCHEMA", &message),
    };
    match solve(&data, budget as u64) {
        Ok(answer) => to_variant(&answer),
        Err(error) => nexus_err(&error),
    }
}

fn bad(message: impl Into<String>) -> NexusError {
    NexusError::new(ErrorCode::InvalidSchema, message)
}

fn list<'a>(v: &'a Value, key: &str) -> nexus::Result<&'a [Value]> {
    v.get(key).and_then(Value::as_list).ok_or_else(|| bad(format!("{key} must be an array")))
}

fn number(v: &Value, key: &str) -> nexus::Result<i64> {
    v.get(key).and_then(Value::as_int).ok_or_else(|| bad(format!("{key} must be an integer")))
}

fn plan(v: &Value, budget: u64) -> nexus::Result<Value> {
    let Some(Value::Map(initial)) = v.get("initial") else { return Err(bad("initial must be a dictionary")) };
    let goal = match v.get("goal") {
        Some(Value::Map(m)) => Goal::from(m.clone().into_inner()),
        Some(Value::List(items)) => Goal(items.iter().map(Condition::from_value).collect::<nexus::Result<_>>()?),
        _ => return Err(bad("goal must be a dictionary or condition array")),
    };
    let actions = list(v, "actions")?.iter().map(GoapAction::from_value).collect::<nexus::Result<Vec<_>>>()?;
    let mut ids = BTreeSet::new();
    if actions.iter().any(|a| a.id.is_empty() || !ids.insert(&a.id)) {
        return Err(bad("action ids must be nonempty and unique"));
    }
    // Each expansion can lengthen a path by one step. ORACLE accumulates
    // costs in i64, so reject a bound that could overflow during search.
    if actions.iter().any(|a| i128::from(a.cost) * i128::from(budget) > i128::from(i64::MAX)) {
        return Err(bad("an action cost times the expansion budget exceeds i64"));
    }
    let (status, expansions, steps, cost) = match plan_goap(initial.clone().into_inner(), goal, actions, budget)? {
        GoapOutcome::Solved { plan, cost, expansions } =>
            ("solved", expansions, Value::List(plan.into_iter().map(Value::from).collect()), Value::Int(cost)),
        GoapOutcome::ProvenInfeasible { expansions } => ("proven_infeasible", expansions, Value::Null, Value::Null),
        GoapOutcome::BudgetExhausted { expansions } => ("budget_exhausted", expansions, Value::Null, Value::Null),
    };
    Ok(Value::map([("status", status.into()), ("expansions", (expansions as i64).into()), ("plan", steps), ("cost", cost)]))
}

/// The game supplies a finite graph, including a cutoff evaluation at every node.
/// Branching copies only the current index and borrows the same immutable graph.
struct Position {
    player: usize,
    score: i64,
    moves: BTreeMap<String, usize>,
}

#[derive(Clone)]
struct Branch<'a> {
    nodes: &'a [Position],
    index: usize,
}

impl HypotheticalModel for Branch<'_> {
    type Action = String;

    fn describe_model(&self) -> ModelDescriptor {
        ModelDescriptor {
            id: "godot:positions".into(),
            version: "1".into(),
            capabilities: ModelCapabilities {
                branchable: true, reversible: false, stochastic: false, hidden_information: false,
            },
        }
    }
    fn current_player(&self) -> usize { self.nodes[self.index].player }
    fn enumerate_actions(&self, limit: usize) -> Vec<String> {
        self.nodes[self.index].moves.keys().take(limit).cloned().collect()
    }
    fn fork(&self, _: &str) -> Self { self.clone() }
    fn apply(&mut self, action: &String) -> nexus::Result<()> {
        self.index = *self.nodes[self.index].moves.get(action).ok_or_else(|| bad("unknown move"))?;
        Ok(())
    }
    fn observe(&self, _: usize) -> Value { Value::Int(self.index as i64) }
    fn evaluate(&self, perspective: usize) -> i64 {
        let score = self.nodes[self.index].score;
        if perspective == self.nodes[0].player { score } else { -score }
    }
    fn is_terminal(&self) -> bool { self.nodes[self.index].moves.is_empty() }
}

fn search(v: &Value, budget: u64) -> nexus::Result<Value> {
    let depth = number(v, "depth")?;
    if !(1..=64).contains(&depth) { return Err(bad("depth must be 1 through 64")); }
    let data = list(v, "nodes")?;
    if data.is_empty() { return Err(bad("nodes must include the root at index 0")); }
    let mut nodes = Vec::with_capacity(data.len());
    for node in data {
        let player = number(node, "player")?;
        let score = number(node, "score")?;
        if !matches!(player, 0 | 1) || !(i64::MIN / 2..=i64::MAX / 2).contains(&score) {
            return Err(bad("player must be 0 or 1 and score a signed 63-bit integer"));
        }
        let mut moves = BTreeMap::new();
        if let Some(edges) = node.get("moves") {
            let edges = edges.as_map().ok_or_else(|| bad("moves must map action names to node indices"))?;
            if edges.len() > 64 { return Err(bad("alpha-beta supports at most 64 moves per node")); }
            for (name, target) in edges.iter() {
                let index = target.as_int().and_then(|i| usize::try_from(i).ok()).filter(|i| *i < data.len())
                    .ok_or_else(|| bad(format!("invalid destination for move {name}")))?;
                if name.is_empty() { return Err(bad("move names must be nonempty")); }
                moves.insert(name.to_string(), index);
            }
        }
        nodes.push(Position { player: player as usize, score, moves });
    }
    let root = Branch { nodes: &nodes, index: 0 };
    let result = alpha_beta(&root, depth as u32, budget);
    let score = if root.is_terminal() { nodes[0].score } else { result.score };
    Ok(Value::map([
        ("status", if result.budget_exhausted { "budget_exhausted" } else { "solved" }.into()),
        ("best_action", result.best_action.map_or(Value::Null, Value::from)),
        ("score", score.into()),
        ("nodes_visited", (result.nodes_visited as i64).into()),
    ]))
}

fn assign(v: &Value, budget: u64) -> nexus::Result<Value> {
    let input = v.get("domains").and_then(Value::as_map).ok_or_else(|| bad("domains must be a dictionary"))?;
    // The solver recurses once per variable.
    if input.len() > 128 { return Err(bad("at most 128 variables per assignment")); }
    let mut domains = BTreeMap::new();
    for (name, domain) in input.iter() {
        if name.is_empty() { return Err(bad("variable names must be nonempty")); }
        let values = domain.as_list().ok_or_else(|| bad(format!("{name} needs an integer array")))?;
        domains.insert(name.to_string(), values.iter().map(|x| x.as_int().ok_or_else(|| bad(format!("non-integer in {name}"))))
            .collect::<nexus::Result<Vec<_>>>()?);
    }
    let mut constraints = Vec::new();
    for rule in list(v, "constraints")? {
        let vars = list(rule, "variables")?.iter().map(|x| x.as_str().map(str::to_owned).ok_or_else(|| bad("variable name required")))
            .collect::<nexus::Result<Vec<_>>>()?;
        constraints.push(match (rule.get("op").and_then(Value::as_str), vars.as_slice()) {
            (Some("not_equal"), [a, b]) => Constraint::NotEqual(a.clone(), b.clone()),
            (Some("less_than"), [a, b]) => Constraint::LessThan(a.clone(), b.clone()),
            (Some("sum_at_most"), [_, ..]) => Constraint::SumAtMost(vars, number(rule, "limit")?),
            _ => return Err(bad("invalid constraint operation or variable count")),
        });
    }
    let (status, steps, assignment) = match solve_csp(&CspProblem { domains, constraints }, budget)? {
        CspOutcome::Feasible { assignment, steps } =>
            ("feasible", steps, Value::Map(assignment.into_iter().map(|(key, n)| (key.into(), Value::Int(n))).collect::<BTreeMap<_, _>>().into())),
        CspOutcome::ProvenInfeasible { steps } => ("proven_infeasible", steps, Value::Null),
        CspOutcome::BudgetExhausted { steps } => ("budget_exhausted", steps, Value::Null),
    };
    Ok(Value::map([("status", status.into()), ("steps", (steps as i64).into()), ("assignment", assignment)]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(json: &str) -> Value { nexus::json::parse(json).unwrap() }

    #[test]
    fn planning_respects_cost_numeric_goals_and_budget() {
        let p = data(r#"{"initial":{"n":0},"goal":[{"fact":"n","at_least":2}],"actions":[
            {"id":"large","cost":8,"effects":[{"fact":"n","set":2}]},
            {"id":"small","cost":2,"effects":[{"fact":"n","add":1}]}
        ]}"#);
        let result = plan(&p, 10).unwrap();
        assert_eq!(result.get("cost"), Some(&Value::Int(4)));
        assert_eq!(result.get("plan"), Some(&data(r#"["small","small"]"#)));
        assert_eq!(plan(&p, 1).unwrap().get("status").and_then(Value::as_str), Some("budget_exhausted"));
        let empty = data(r#"{"initial":{},"goal":{"done":true},"actions":[]}"#);
        assert_eq!(plan(&empty, 1).unwrap().get("status").and_then(Value::as_str), Some("proven_infeasible"));
        assert!(plan(&p, i64::MAX as u64).is_err());
    }

    #[test]
    fn search_uses_the_opponents_reply_and_validates_edges() {
        let p = data(r#"{"depth":2,"nodes":[
            {"player":0,"score":0,"moves":{"risk":1,"safe":2}},
            {"player":1,"score":7,"moves":{"accept":3,"reject":4}},
            {"player":1,"score":2},{"player":0,"score":10},{"player":0,"score":-3}
        ]}"#);
        let result = search(&p, 20).unwrap();
        assert_eq!(result.get("best_action").and_then(Value::as_str), Some("safe"));
        assert_eq!(result.get("score"), Some(&Value::Int(2)));
        assert_eq!(search(&p, 1).unwrap().get("status").and_then(Value::as_str), Some("budget_exhausted"));
        assert!(search(&data(r#"{"depth":1,"nodes":[{"player":0,"score":1,"moves":{"bad":1}}]}"#), 8).is_err());
    }

    #[test]
    fn assignment_distinguishes_infeasibility_from_budget_and_invalid_inputs() {
        let p = data(r#"{"domains":{"a":[1,2],"b":[1,2]},"constraints":[
            {"op":"not_equal","variables":["a","b"]},
            {"op":"less_than","variables":["a","b"]},
            {"op":"sum_at_most","variables":["a","b"],"limit":3}
        ]}"#);
        assert_eq!(assign(&p, 10).unwrap().get("assignment"), Some(&data(r#"{"a":1,"b":2}"#)));
        assert_eq!(assign(&p, 1).unwrap().get("status").and_then(Value::as_str), Some("budget_exhausted"));
        let impossible = data(r#"{"domains":{"a":[]},"constraints":[]}"#);
        assert_eq!(assign(&impossible, 10).unwrap().get("status").and_then(Value::as_str), Some("proven_infeasible"));
        assert!(assign(&data(r#"{"domains":{"a":[1]},"constraints":[{"op":"not_equal","variables":["a","missing"]}]}"#), 10).is_err());
    }
}
