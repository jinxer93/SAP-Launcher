//! JavaScript-style coercions so validation of renderer input and saved files
//! follows the same rules as the UI's JavaScript (`Boolean(x)`, `String(x)`, `Number(x)`).

use serde_json::Value;

/// `Boolean(v)`.
pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// `String(v)` for the scalar values this app stores.
pub fn str_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::Array(_) | Value::Object(_) => v.to_string(),
    }
}

/// `String(v || '')`: falsy (or missing) values become the empty string.
pub fn str_or_empty(v: Option<&Value>) -> String {
    match v {
        Some(v) if truthy(v) => str_of(v),
        _ => String::new(),
    }
}

/// `Number(v)`; `None` stands for NaN.
pub fn js_number(v: Option<&Value>) -> Option<f64> {
    match v {
        None => None,
        Some(Value::Null) => Some(0.0),
        Some(Value::Bool(b)) => Some(if *b { 1.0 } else { 0.0 }),
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => {
            let t = s.trim();
            if t.is_empty() { Some(0.0) } else { t.parse::<f64>().ok().filter(|f| f.is_finite()) }
        }
        Some(_) => None,
    }
}

/// `Number.isInteger(Number(v))` within an inclusive range.
pub fn int_in(v: Option<&Value>, min: i64, max: i64) -> Option<i64> {
    let n = js_number(v)?;
    if n.fract() != 0.0 || n < min as f64 || n > max as f64 {
        return None;
    }
    Some(n as i64)
}

/// `String(s).trim().slice(0, n)`.
pub fn trim_clip(s: &str, n: usize) -> String {
    s.trim().chars().take(n).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn coercions_match_js() {
        assert!(!truthy(&json!("")) && truthy(&json!("0")) && !truthy(&json!(0)));
        assert_eq!(str_or_empty(Some(&json!(null))), "");
        assert_eq!(str_or_empty(Some(&json!(500))), "500");
        assert_eq!(js_number(Some(&json!(" 12 "))), Some(12.0));
        assert_eq!(js_number(Some(&json!("12a"))), None);
        assert_eq!(int_in(Some(&json!("3")), 1, 999), Some(3));
        assert_eq!(int_in(Some(&json!(2.5)), 1, 999), None);
        assert_eq!(trim_clip("  ab  ", 1), "a");
    }
}
