//! Independent, pinned capability executor evidence; no gate/provider dispatch.
use super::{Value, json};
use std::result::Result;
pub(super) use trk_core::receipt::{bindings, validate};

pub(super) fn attest(mut payload: Value, expected: &Value) -> Result<Value, String> {
    let object = payload
        .as_object_mut()
        .ok_or("capability response must be an object")?;
    if object
        .keys()
        .any(|key| !["bindings", "evidence", "operation", "error", "facts"].contains(&key.as_str()))
    {
        return Err("unknown capability response field".into());
    }
    if let Some(error) = object.get("error") {
        if error
            .as_str()
            .is_none_or(|error| error.len() > 2048 || error.trim().is_empty())
        {
            return Err("invalid capability diagnostic".into());
        }
        if object.contains_key("evidence") || object.contains_key("bindings") {
            return Err("failed capability cannot attest evidence".into());
        }
        return Ok(payload);
    }
    if object.get("bindings") != Some(expected)
        || !object.get("evidence").is_some_and(Value::is_object)
    {
        return Err("capability bindings do not match accepted context".into());
    }
    object.insert(
        "reference".into(),
        json!(format!("attestation-{}", uuid::Uuid::new_v4())),
    );
    Ok(payload)
}
