// Compact JSON shaping for CLI output.
use serde_json::{json, Value};

pub(crate) fn compact_act_response(raw: &str) -> String {
    let Ok(v) = serde_json::from_str::<Value>(raw) else {
        return raw.to_string();
    };
    let ok = v.get("ok").and_then(|b| b.as_bool()).unwrap_or(false);
    let diff = v.get("diffText").and_then(|s| s.as_str()).unwrap_or("");
    let mut captured: Vec<Value> = Vec::new();
    let mut first_err: Option<String> = None;
    if let Some(arr) = v.get("outcomes").and_then(|o| o.as_array()) {
        for o in arr {
            if let Some(c) = o.get("capturedValue").filter(|c| !c.is_null()) {
                captured.push(c.clone());
            }
            if first_err.is_none() && o.get("ok").and_then(|b| b.as_bool()) == Some(false) {
                first_err = o
                    .get("error")
                    .and_then(|e| e.as_str())
                    .map(|s| s.to_string());
            }
        }
    }
    if first_err.is_none() {
        first_err = v
            .get("error")
            .and_then(|e| e.as_str())
            .map(|s| s.to_string());
    }
    let compact_value = json!({
        "ok": ok,
        "captured": captured,
        "error": first_err,
        "diffText": diff,
    });
    let mut obj = compact_value.as_object().cloned().unwrap_or_default();
    if let Some(candidates) = v
        .get("diagnostics")
        .and_then(|d| d.get("candidates"))
        .filter(|c| c.as_array().map(|a| !a.is_empty()).unwrap_or(false))
    {
        obj.insert("candidates".to_string(), candidates.clone());
    }
    if let Some(recoveries) = v
        .get("recoveries")
        .filter(|r| r.as_array().map(|a| !a.is_empty()).unwrap_or(false))
    {
        obj.insert("recoveries".to_string(), recoveries.clone());
    }
    Value::Object(obj).to_string()
}
