//! Placement and integer-model validation: a proposed answer checked against its declaration. No solver. Like the
//! core's validators these calls take no work or byte limit, so they are for input the game itself trusts in size.
//! A retained result is revalidated by passing back the report that validation returned.

use super::{count, entries, get, integer, invalid, natural, put, required, reserve, string, text, Refusal};
use blackaxiom_oracle_utilities_core::optimization::{
    Direction, Domain, IntegerModel, Objective, PreparedModel, Row, RowId, Term, Values, Variable, VariableId,
    VariableValue,
};
use blackaxiom_oracle_utilities_core::placement::{
    Candidate, CandidateId, Choice, Claim, ItemId, Layout, LayoutCost, Lock, Placement, PreparedPlacement,
    PreviousChoice, Resource, ResourceId,
};
use blackaxiom_oracle_utilities_core::SolveError;
use godot::prelude::*;

fn core(error: SolveError) -> Refusal {
    Refusal { code: error.code, field: error.field, message: error.message }
}

fn dictionary(v: &Variant, field: &str) -> Result<VarDictionary, Refusal> {
    if v.get_type() == VariantType::DICTIONARY { Ok(v.to::<VarDictionary>()) } else { Err(invalid(field, "must be a Dictionary")) }
}

/// The values of an Array, each read by `read`.
fn each<T>(v: &Variant, field: &str, read: impl Fn(&Variant) -> Result<T, Refusal>) -> Result<Vec<T>, Refusal> {
    if v.get_type() != VariantType::ARRAY {
        return Err(invalid(field, "must be an Array"));
    }
    let array = v.to::<AnyArray>();
    let mut out = reserve(array.len())?;
    for item in array.iter_shared() {
        out.push(read(&item)?);
    }
    Ok(out)
}

/// Each element a Dictionary with only the `known` keys.
fn records<T>(
    v: &Variant, field: &str, known: &[&'static str], read: impl Fn(&[(&'static str, Variant)]) -> Result<T, Refusal>,
) -> Result<Vec<T>, Refusal> {
    each(v, field, |row| read(&entries(&dictionary(row, field)?, field, known)?))
}

fn id(e: &[(&'static str, Variant)], key: &str, field: &str) -> Result<u64, Refusal> {
    natural(required(e, key)?, field)
}

fn number(e: &[(&'static str, Variant)], key: &str, field: &str) -> Result<i64, Refusal> {
    integer(required(e, key)?, field)
}

fn digest_of(e: &[(&'static str, Variant)]) -> Result<[u8; 32], Refusal> {
    let value = required(e, "input_digest")?;
    let bytes = if value.get_type() == VariantType::PACKED_BYTE_ARRAY { value.to::<PackedByteArray>() } else { PackedByteArray::new() };
    <[u8; 32]>::try_from(bytes.as_slice()).map_err(|_| invalid("input_digest", "must be a PackedByteArray of 32 bytes"))
}

fn id_array(ids: impl Iterator<Item = u64>) -> Variant {
    let ids: Vec<i64> = ids.map(|id| i64::try_from(id).unwrap_or(i64::MAX)).collect();
    PackedInt64Array::from(ids.as_slice()).to_variant()
}

fn pairs(rows: impl Iterator<Item = [(&'static str, Variant); 2]>) -> Variant {
    let mut array = VarArray::new();
    for row in rows {
        let mut d = VarDictionary::new();
        for (key, value) in row {
            put(&mut d, key, value);
        }
        array.push(&d.to_variant());
    }
    array.to_variant()
}

/// `(proof, witness)` of an impasse, or null: null says nothing about feasibility.
fn impasse_of(found: Option<(&'static str, String)>) -> Variant {
    found.map_or_else(Variant::nil, |(proof, witness)| {
        let mut d = VarDictionary::new();
        put(&mut d, "proof", text(proof));
        put(&mut d, "witness", text(&witness));
        d.to_variant()
    })
}

// Placement

const CHOICE: [&str; 2] = ["item", "candidate"];

fn choices(v: &Variant, field: &str) -> Result<Vec<Choice>, Refusal> {
    records(v, field, &CHOICE, |e| {
        Ok(Choice { item: ItemId(id(e, "item", field)?), candidate: CandidateId(id(e, "candidate", field)?) })
    })
}

fn placement(d: &VarDictionary) -> Result<Placement, Refusal> {
    let e = entries(d, "problem", &["items", "resources", "candidates", "locks", "previous", "movement_penalty"])?;
    Ok(Placement {
        items: each(required(&e, "items")?, "items", |v| natural(v, "items").map(ItemId))?,
        resources: records(required(&e, "resources")?, "resources", &["id", "capacity"], |r| {
            Ok(Resource { id: ResourceId(id(r, "id", "resources")?), capacity: id(r, "capacity", "resources")? })
        })?,
        candidates: records(required(&e, "candidates")?, "candidates", &["id", "item", "claims", "cost", "incompatible_with"], |c| {
            Ok(Candidate {
                id: CandidateId(id(c, "id", "candidates")?),
                item: ItemId(id(c, "item", "candidates")?),
                claims: records(required(c, "claims")?, "candidates", &["resource", "amount"], |claim| {
                    Ok(Claim { resource: ResourceId(id(claim, "resource", "candidates")?), amount: id(claim, "amount", "candidates")? })
                })?,
                cost: number(c, "cost", "candidates")?,
                incompatible_with: get(c, "incompatible_with").map_or(Ok(Vec::new()), |v| {
                    each(v, "candidates", |v| natural(v, "candidates").map(CandidateId))
                })?,
            })
        })?,
        locks: get(&e, "locks").map_or(Ok(Vec::new()), |v| {
            choices(v, "locks").map(|rows| rows.into_iter().map(|c| Lock { item: c.item, candidate: c.candidate }).collect())
        })?,
        previous: get(&e, "previous").map_or(Ok(Vec::new()), |v| {
            choices(v, "previous").map(|rows| rows.into_iter().map(|c| PreviousChoice { item: c.item, candidate: c.candidate }).collect())
        })?,
        movement_penalty: get(&e, "movement_penalty").map_or(Ok(0), |v| natural(v, "movement_penalty"))?,
    })
}

fn layout_report(layout: &Layout) -> VarDictionary {
    let mut d = VarDictionary::new();
    put(&mut d, "input_revision", count(layout.input_revision));
    put(&mut d, "input_digest", PackedByteArray::from(&layout.input_digest[..]).to_variant());
    put(&mut d, "choices", pairs(layout.choices.iter().map(|c| [("item", count(c.item.0)), ("candidate", count(c.candidate.0))])));
    put(&mut d, "moved", id_array(layout.moved.iter().map(|i| i.0)));
    let mut cost = VarDictionary::new();
    put(&mut cost, "declared", layout.cost.declared.to_variant());
    put(&mut cost, "movement", layout.cost.movement.to_variant());
    put(&mut cost, "total", layout.cost.total.to_variant());
    put(&mut d, "cost", cost.to_variant());
    d
}

/// Every way the proposal breaks the declaration, and any impasse found without search.
pub(super) fn check_layout(problem: &VarDictionary, proposal: &Variant) -> Result<VarDictionary, Refusal> {
    let prepared = PreparedPlacement::prepare(&placement(problem)?).map_err(core)?;
    let mut violations = VarArray::new();
    for violation in prepared.check(&choices(proposal, "choices")?) {
        violations.push(&text(&format!("{violation:?}")));
    }
    let mut d = VarDictionary::new();
    put(&mut d, "violations", violations.to_variant());
    put(&mut d, "impasse", impasse_of(prepared.impasse().map(|i| (i.proof(), i.witness()))));
    put(&mut d, "input_digest", PackedByteArray::from(&prepared.digest()[..]).to_variant());
    Ok(d)
}

pub(super) fn validate_layout(problem: &VarDictionary, proposal: &Variant, revision: i64) -> Result<VarDictionary, Refusal> {
    let revision = natural(&revision.to_variant(), "input_revision")?;
    let prepared = PreparedPlacement::prepare(&placement(problem)?).map_err(core)?;
    let layout = prepared.layout(revision, &choices(proposal, "choices")?).map_err(core)?;
    Ok(layout_report(&layout))
}

pub(super) fn revalidate_layout(problem: &VarDictionary, retained: &VarDictionary, current_revision: i64) -> Result<VarDictionary, Refusal> {
    let current = natural(&current_revision.to_variant(), "current_revision")?;
    let e = entries(retained, "layout", &["input_revision", "input_digest", "choices", "moved", "cost"])?;
    // The core judges the revision, the digest and the choices; moved and cost are recomputed.
    let layout = Layout {
        input_revision: id(&e, "input_revision", "input_revision")?,
        input_digest: digest_of(&e)?,
        choices: choices(required(&e, "choices")?, "choices")?,
        moved: Vec::new(),
        cost: LayoutCost { declared: 0, movement: 0, total: 0 },
    };
    Ok(layout_report(&layout.revalidate(&placement(problem)?, current).map_err(core)?))
}

// Integer model

fn terms(v: &Variant, field: &str) -> Result<Vec<Term>, Refusal> {
    records(v, field, &["variable", "coefficient"], |t| {
        Ok(Term { variable: VariableId(id(t, "variable", field)?), coefficient: number(t, "coefficient", field)? })
    })
}

/// `{variables: [{id, domain}], rows: [{id, terms, lower, upper}], objective}`; a domain is `"boolean"` or
/// `{lower, upper}`, and the objective is null or `{direction, terms}`.
fn model(d: &VarDictionary) -> Result<IntegerModel, Refusal> {
    let e = entries(d, "model", &["variables", "rows", "objective"])?;
    let variables = records(required(&e, "variables")?, "variables", &["id", "domain"], |v| {
        let domain = required(v, "domain")?;
        let domain = if domain.get_type() == VariantType::DICTIONARY {
            let bounds = entries(&domain.to::<VarDictionary>(), "variables", &["lower", "upper"])?;
            Domain::Integer { lower: number(&bounds, "lower", "variables")?, upper: number(&bounds, "upper", "variables")? }
        } else if string(domain, "variables")? == "boolean" {
            Domain::Boolean
        } else {
            return Err(invalid("variables", "a domain is \"boolean\" or {lower, upper}"));
        };
        Ok(Variable { id: VariableId(id(v, "id", "variables")?), domain })
    })?;
    let rows = records(required(&e, "rows")?, "rows", &["id", "terms", "lower", "upper"], |r| {
        Ok(Row {
            id: RowId(id(r, "id", "rows")?),
            terms: terms(required(r, "terms")?, "rows")?,
            lower: number(r, "lower", "rows")?,
            upper: number(r, "upper", "rows")?,
        })
    })?;
    let objective = match get(&e, "objective") {
        Some(v) if v.get_type() != VariantType::NIL => {
            let o = entries(&dictionary(v, "objective")?, "objective", &["direction", "terms"])?;
            let direction = match string(required(&o, "direction")?, "objective")?.as_str() {
                "minimize" => Direction::Minimize,
                "maximize" => Direction::Maximize,
                _ => return Err(invalid("objective.direction", "expected 'minimize' or 'maximize'")),
            };
            Some(Objective { direction, terms: terms(required(&o, "terms")?, "objective")? })
        }
        _ => None,
    };
    Ok(IntegerModel { variables, rows, objective })
}

fn assignments(v: &Variant) -> Result<Vec<VariableValue>, Refusal> {
    records(v, "values", &["variable", "value"], |a| {
        Ok(VariableValue { variable: VariableId(id(a, "variable", "values")?), value: number(a, "value", "values")? })
    })
}

fn values_report(values: &Values) -> VarDictionary {
    let mut d = VarDictionary::new();
    put(&mut d, "input_revision", count(values.input_revision));
    put(&mut d, "input_digest", PackedByteArray::from(&values.input_digest[..]).to_variant());
    put(&mut d, "values", pairs(values.values.iter().map(|v| [("variable", count(v.variable.0)), ("value", v.value.to_variant())])));
    put(&mut d, "objective", values.objective.map_or_else(Variant::nil, |o| o.to_variant()));
    d
}

/// Any impasse found without search, and the model's digest.
pub(super) fn check_model(declaration: &VarDictionary) -> Result<VarDictionary, Refusal> {
    let prepared = PreparedModel::prepare(&model(declaration)?).map_err(core)?;
    let mut d = VarDictionary::new();
    put(&mut d, "impasse", impasse_of(prepared.impasse().map(|i| (i.proof(), i.witness()))));
    put(&mut d, "input_digest", PackedByteArray::from(&prepared.digest()[..]).to_variant());
    Ok(d)
}

pub(super) fn validate_values(declaration: &VarDictionary, proposal: &Variant, revision: i64) -> Result<VarDictionary, Refusal> {
    let revision = natural(&revision.to_variant(), "input_revision")?;
    let prepared = PreparedModel::prepare(&model(declaration)?).map_err(core)?;
    Ok(values_report(&prepared.values(revision, &assignments(proposal)?).map_err(core)?))
}

pub(super) fn revalidate_values(declaration: &VarDictionary, retained: &VarDictionary, current_revision: i64) -> Result<VarDictionary, Refusal> {
    let current = natural(&current_revision.to_variant(), "current_revision")?;
    let e = entries(retained, "values", &["input_revision", "input_digest", "values", "objective"])?;
    let values = Values {
        input_revision: id(&e, "input_revision", "input_revision")?,
        input_digest: digest_of(&e)?,
        values: assignments(required(&e, "values")?)?,
        objective: match get(&e, "objective") {
            Some(v) if v.get_type() != VariantType::NIL => Some(integer(v, "objective")?),
            _ => None,
        },
    };
    Ok(values_report(&values.revalidate(&model(declaration)?, current).map_err(core)?))
}
