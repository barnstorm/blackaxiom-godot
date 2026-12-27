//! Godot values <-> NEXUS values for the session and its bridges (the same rules as `living.rs`: JSON in GDScript
//! gives floats for whole numbers; those become integers, and a fractional number is an error, since the engines
//! are integer-only for determinism).

use godot::prelude::*;
use nexus::{ErrorCode, NexusError, Value};
use std::collections::HashMap;

/// Godot -> NEXUS.
pub fn to_value(v: &Variant) -> Result<Value, String> {
    Ok(match v.get_type() {
        VariantType::NIL => Value::Null,
        VariantType::BOOL => Value::Bool(v.to::<bool>()),
        VariantType::INT => Value::Int(v.to::<i64>()),
        VariantType::FLOAT => {
            let f = v.to::<f64>();
            if f.fract() != 0.0 || !f.is_finite() {
                return Err(format!("{f} is not a whole number; the engines take integers"));
            }
            Value::Int(f as i64)
        }
        VariantType::STRING => v.to::<GString>().to_string().into(),
        VariantType::STRING_NAME => v.to::<StringName>().to_string().into(),
        // AnyArray: a typed Array (a script's Array[String]) is as good an array as an untyped one.
        VariantType::ARRAY => {
            let a = v.to::<AnyArray>();
            Value::List(a.iter_shared().map(|x| to_value(&x)).collect::<Result<_, _>>()?)
        }
        VariantType::DICTIONARY => {
            let d = v.to::<VarDictionary>();
            let mut m = std::collections::BTreeMap::new();
            for (k, x) in d.iter_shared() {
                let key = match k.get_type() {
                    VariantType::STRING => k.to::<GString>().to_string(),
                    VariantType::STRING_NAME => k.to::<StringName>().to_string(),
                    _ => return Err("dictionary keys must be strings".into()),
                };
                m.insert(key.into(), to_value(&x)?);
            }
            Value::Map(m.into())
        }
        other => return Err(format!("a {other:?} cannot be sent to the engines")),
    })
}

/// NEXUS -> Godot. A step's report says the same field names and ids thousands of times: each text is made once for the
/// call, and Godot shares it.
pub fn to_variant(v: &Value) -> Variant {
    variant(v, &mut HashMap::new())
}

fn variant<'a>(v: &'a Value, said: &mut HashMap<&'a str, Variant>) -> Variant {
    match v {
        Value::Null | Value::Unknown => Variant::nil(),
        Value::Bool(b) => b.to_variant(),
        Value::Int(i) => i.to_variant(),
        Value::Str(s) => text(s, said),
        Value::List(l) => {
            let mut a = VarArray::new();
            for x in l {
                a.push(&variant(x, said));
            }
            a.to_variant()
        }
        Value::Map(m) => {
            let mut d = VarDictionary::new();
            for (k, x) in m.iter() {
                d.set(&text(k, said), &variant(x, said));
            }
            d.to_variant()
        }
    }
}

fn text<'a>(s: &'a str, said: &mut HashMap<&'a str, Variant>) -> Variant {
    said.entry(s).or_insert_with(|| GString::from(s).to_variant()).clone()
}

pub fn err(code: &str, message: &str) -> Variant {
    to_variant(&Value::map([("error", code.into()), ("message", message.into())]))
}

pub fn nexus_err(e: &NexusError) -> Variant {
    if e.code == ErrorCode::HistoryGap && e.details != Value::Null {
        // Let journal readers resynchronize without parsing a diagnostic string.
        return to_variant(&Value::map([
            ("error", e.code.as_str().into()),
            ("message", e.message.as_str().into()),
            ("details", e.details.clone()),
        ]));
    }
    err(e.code.as_str(), &e.message)
}

/// A host script's answer: a dictionary with an `error` key is an error; anything else is data.
pub fn script_result(v: &Variant, method: &str) -> Result<Value, NexusError> {
    let value = to_value(v).map_err(|m| NexusError::new(ErrorCode::InvalidSchema, format!("{method}: {m}")))?;
    if let Some(e) = value.get("error") {
        let code = e.get("code").and_then(Value::as_str).and_then(ErrorCode::parse).unwrap_or(ErrorCode::Internal);
        let message = match e {
            Value::Str(s) => s.to_string(),
            other => other.get("message").and_then(Value::as_str).unwrap_or("the host script returned an error").to_string(),
        };
        return Err(NexusError::new(code, format!("{method}: {message}")));
    }
    Ok(value)
}
