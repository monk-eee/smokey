//! Scalar-tolerant string deserializers so YAML `8080` or `true` work where text is expected.

use std::collections::BTreeMap;

use serde::de::Error;
use serde::{Deserialize, Deserializer};
use serde_json::Value;

fn scalar<E: Error>(value: Value) -> Result<String, E> {
    match value {
        Value::String(text) => Ok(text),
        Value::Number(number) => Ok(number.to_string()),
        Value::Bool(flag) => Ok(flag.to_string()),
        other => Err(E::custom(format!(
            "expected a string or scalar, found {other}"
        ))),
    }
}

pub fn string<'de, D: Deserializer<'de>>(de: D) -> Result<String, D::Error> {
    scalar(Value::deserialize(de)?)
}

pub fn opt_string<'de, D: Deserializer<'de>>(de: D) -> Result<Option<String>, D::Error> {
    match Value::deserialize(de)? {
        Value::Null => Ok(None),
        value => scalar(value).map(Some),
    }
}

pub fn vec<'de, D: Deserializer<'de>>(de: D) -> Result<Vec<String>, D::Error> {
    Vec::<Value>::deserialize(de)?
        .into_iter()
        .map(scalar)
        .collect()
}

pub fn map<'de, D: Deserializer<'de>>(de: D) -> Result<BTreeMap<String, String>, D::Error> {
    BTreeMap::<String, Value>::deserialize(de)?
        .into_iter()
        .map(|(key, value)| scalar(value).map(|text| (key, text)))
        .collect()
}
