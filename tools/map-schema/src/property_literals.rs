//! Lossless source syntax for scalar properties and flat homogeneous value arrays.
//! These operations preserve native kinds without looking up descriptors.

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};

/// Parses one complete property literal, including explicit enum and bytes scalars.
pub(crate) fn parse(raw: &str) -> Result<Value> {
    let mut remaining = raw.trim();
    let value = if let Some(inner) = remaining.strip_prefix('[') {
        remaining = inner.trim_start();
        let mut values = Vec::new();
        if remaining.starts_with(']') {
            bail!("array assignments must be non-empty; omit an unpopulated property");
        }
        loop {
            values.push(
                parse_scalar(&mut remaining)
                    .with_context(|| format!("array element {}", values.len()))?,
            );
            remaining = remaining.trim_start();
            if let Some(rest) = remaining.strip_prefix(']') {
                remaining = rest;
                break;
            }
            remaining = remaining
                .strip_prefix(',')
                .ok_or_else(|| anyhow!("expected ',' or ']' in property array"))?
                .trim_start();
        }
        let kind = scalar_kind(&values[0])?;
        for (index, value) in values.iter().enumerate() {
            if scalar_kind(value)? != kind {
                bail!("array element {index} has a different scalar kind");
            }
        }
        Value::Array(values)
    } else {
        parse_scalar(&mut remaining)?
    };
    if !remaining.trim().is_empty() {
        bail!("unexpected text after property literal: {remaining}");
    }
    Ok(value)
}

/// Consumes a scalar; bytes payload lists are confined to the explicit bytes form.
fn parse_scalar(remaining: &mut &str) -> Result<Value> {
    *remaining = remaining.trim_start();
    for (keyword, tag) in [("enum", "EnumValue"), ("bytes", "BytesValue")] {
        if let Some(rest) = remaining.strip_prefix(keyword) {
            let rest = rest
                .trim_start()
                .strip_prefix('(')
                .ok_or_else(|| anyhow!("expected '(' after {keyword}"))?
                .trim_start();
            let mut stream = serde_json::Deserializer::from_str(rest).into_iter::<Value>();
            let payload = stream.next().ok_or_else(|| anyhow!("missing {keyword} payload"))??;
            *remaining = rest[stream.byte_offset()..]
                .trim_start()
                .strip_prefix(')')
                .ok_or_else(|| anyhow!("expected ')' after {keyword} payload"))?;
            let value = json!({tag: payload});
            scalar_kind(&value)?;
            return Ok(value);
        }
    }
    // Reject nested lists and objects before decoding them as property scalars.
    if remaining.starts_with(['[', '{']) {
        bail!("expected a scalar literal; use bytes([...]) for bytes");
    }
    let mut stream = serde_json::Deserializer::from_str(remaining).into_iter::<Value>();
    let value = stream.next().ok_or_else(|| anyhow!("missing scalar literal"))??;
    *remaining = &remaining[stream.byte_offset()..];
    scalar_kind(&value)?;
    Ok(value)
}

/// Checks a source scalar's shape and reports its native kind without semantic inference.
fn scalar_kind(value: &Value) -> Result<&'static str> {
    match value {
        Value::String(_) => Ok("string"),
        Value::Bool(_) => Ok("boolean"),
        Value::Number(n) if n.as_i64().is_some() => Ok("integer"),
        Value::Object(object) if object.len() == 1 => {
            if object.get("EnumValue").is_some_and(Value::is_string) {
                return Ok("enum");
            }
            if let Some(Value::Array(bytes)) = object.get("BytesValue") {
                for (index, byte) in bytes.iter().enumerate() {
                    if byte.as_u64().and_then(|n| u8::try_from(n).ok()).is_none() {
                        bail!("byte {index} must be an integer in 0..255");
                    }
                }
                return Ok("bytes");
            }
            bail!("expected an EnumValue string or BytesValue byte list");
        }
        _ => {
            bail!("expected a string, boolean, signed 64-bit integer, enum token, or bytes scalar")
        }
    }
}

/// Renders source JSON as TDL while retaining enum/bytes kinds and array element order.
pub(crate) fn render(value: &Value) -> Result<String> {
    if let Value::Array(values) = value {
        if values.is_empty() {
            bail!("array assignments must be non-empty; omit an unpopulated property");
        }
        let kind = scalar_kind(&values[0])?;
        let mut rendered = Vec::with_capacity(values.len());
        for (index, value) in values.iter().enumerate() {
            if scalar_kind(value)? != kind {
                bail!("array element {index} has a different scalar kind");
            }
            rendered.push(render(value)?);
        }
        return Ok(format!("[{}]", rendered.join(", ")));
    }
    match scalar_kind(value)? {
        "enum" => Ok(format!("enum({})", value["EnumValue"])),
        "bytes" => Ok(format!("bytes({})", value["BytesValue"])),
        _ => Ok(serde_json::to_string(value)?),
    }
}
