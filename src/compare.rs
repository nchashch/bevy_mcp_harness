//! Pure JSON comparisons shared by the MCP checks (`wait_until`, `game_assert`) and the BRP
//! stepping condition (`game/time` `until`): one meaning of "equal" and "greater" everywhere.

use serde_json::Value;

/// Extracts a dot-separated key path (numeric segments index arrays) from a JSON payload. An
/// empty path is the whole payload.
pub(crate) fn json_path<'a>(payload: &'a Value, path: &str) -> Option<&'a Value> {
    if path.is_empty() {
        return Some(payload);
    }
    let mut current = payload;
    for segment in path.split('.') {
        match current {
            Value::Object(map) => current = map.get(segment)?,
            Value::Array(items) => {
                current = items.get(segment.parse::<usize>().ok()?)?;
            }
            _ => return None,
        }
    }
    Some(current)
}

/// JSON equality with numeric leniency: `100 == 100.0`. Integers compare exactly first —
/// through `f64`, two different u64 entity ids above 2^53 would compare equal.
pub(crate) fn values_equal(a: &Value, b: &Value) -> bool {
    if let (Some(x), Some(y)) = (a.as_u64(), b.as_u64()) {
        return x == y;
    }
    if let (Some(x), Some(y)) = (a.as_i64(), b.as_i64()) {
        return x == y;
    }
    if let (Some(x), Some(y)) = (a.as_f64(), b.as_f64()) {
        return x == y;
    }
    a == b
}

/// The comparison operators `until` and `wait_until` accept.
pub(crate) const COMPARE_OPS: &str = "eq | ne | gt | gte | lt | lte";

/// Whether `actual <op> expected` holds. `eq`/`ne` use [`values_equal`]; the ordering ops need
/// two numbers. An unknown op or a non-numeric ordering is an `Err` naming the problem.
pub(crate) fn compare_op(op: &str, actual: &Value, expected: &Value) -> Result<bool, String> {
    match op {
        "eq" => Ok(values_equal(actual, expected)),
        "ne" => Ok(!values_equal(actual, expected)),
        "gt" | "gte" | "lt" | "lte" => {
            let (Some(x), Some(y)) = (actual.as_f64(), expected.as_f64()) else {
                return Err(format!(
                    "op {op:?} compares numbers; got {actual} and {expected}"
                ));
            };
            Ok(match op {
                "gt" => x > y,
                "gte" => x >= y,
                "lt" => x < y,
                _ => x <= y,
            })
        }
        other => Err(format!("unknown op {other:?} ({COMPARE_OPS})")),
    }
}
