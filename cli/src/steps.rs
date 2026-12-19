// Step DSL -> phone bridge action JSON.
use crate::http::json_escape;

pub(crate) fn step_to_action_json(step: &str) -> Result<String, String> {
    let raw = step.trim();
    if raw.is_empty() {
        return Err("Empty step".to_string());
    }
    let (verb, arg) = match raw.split_once(':') {
        Some((v, a)) => (v.trim().to_lowercase(), a.trim()),
        None => (raw.to_lowercase(), ""),
    };

    let json = match verb.as_str() {
        "back" | "home" | "recents" | "dismiss" | "hide_keyboard" | "wait" | "press_enter" => {
            format!("{{\"type\":{}}}", json_escape(&verb))
        }
        "launch" | "open_url" | "click" | "long_click" | "scroll_to" | "wait_for" | "wait_text"
        | "wait_any" | "wait_gone" | "hitl" | "wait_human" => {
            if arg.is_empty() {
                return Err(format!("Step '{raw}' requires an argument"));
            }
            format!(
                "{{\"type\":{},\"selector\":{}}}",
                json_escape(&verb),
                json_escape(arg)
            )
        }
        "scroll" => {
            let dir = if arg.is_empty() { "down" } else { arg };
            format!("{{\"type\":\"scroll\",\"direction\":{}}}", json_escape(dir))
        }
        "fill" => {
            let (sel, txt) = arg
                .split_once('=')
                .ok_or_else(|| format!("fill requires selector=text, got '{raw}'"))?;
            format!(
                "{{\"type\":\"fill\",\"selector\":{},\"text\":{}}}",
                json_escape(sel.trim()),
                json_escape(txt)
            )
        }
        "capture" => {
            if let Some((sel, pat)) = arg.split_once('=') {
                format!(
                    "{{\"type\":\"capture\",\"selector\":{},\"pattern\":{}}}",
                    json_escape(sel.trim()),
                    json_escape(pat)
                )
            } else {
                format!("{{\"type\":\"capture\",\"pattern\":{}}}", json_escape(arg))
            }
        }
        "tap" => {
            let (x, y) = arg
                .split_once(',')
                .ok_or_else(|| format!("tap requires x,y, got '{raw}'"))?;
            let xf: f64 = x
                .trim()
                .parse()
                .map_err(|_| format!("Invalid x in '{raw}'"))?;
            let yf: f64 = y
                .trim()
                .parse()
                .map_err(|_| format!("Invalid y in '{raw}'"))?;
            format!("{{\"type\":\"tap\",\"x\":{xf},\"y\":{yf}}}")
        }
        "tap_pct" => {
            let (x, y) = arg
                .split_once(',')
                .ok_or_else(|| format!("tap_pct requires x,y, got '{raw}'"))?;
            let xf: f64 = x
                .trim()
                .parse()
                .map_err(|_| format!("Invalid xPct in '{raw}'"))?;
            let yf: f64 = y
                .trim()
                .parse()
                .map_err(|_| format!("Invalid yPct in '{raw}'"))?;
            format!("{{\"type\":\"tap_pct\",\"xPct\":{xf},\"yPct\":{yf}}}")
        }
        "drag" | "drag_pct" => {
            let (raw_path, dur_opt) = match arg.rsplit_once('@') {
                Some((p, d)) => {
                    let ms: u64 = d
                        .trim()
                        .parse()
                        .map_err(|_| format!("Invalid durationMs in '{raw}'"))?;
                    (p.trim(), Some(ms))
                }
                None => (arg.trim(), None),
            };
            let pts: Vec<&str> = raw_path
                .split(';')
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .collect();
            if pts.len() < 2 {
                return Err(format!(
                    "{verb} requires at least 2 points (x1,y1;x2,y2), got '{raw}'"
                ));
            }
            for pt in &pts {
                let (x, y) = pt
                    .split_once(',')
                    .ok_or_else(|| format!("{verb} point must be x,y, got '{pt}' in '{raw}'"))?;
                let _: f64 = x
                    .trim()
                    .parse()
                    .map_err(|_| format!("Invalid x in '{pt}' of '{raw}'"))?;
                let _: f64 = y
                    .trim()
                    .parse()
                    .map_err(|_| format!("Invalid y in '{pt}' of '{raw}'"))?;
            }
            let normalized_path = pts.join(";");
            if let Some(ms) = dur_opt {
                format!(
                    "{{\"type\":{},\"path\":{},\"durationMs\":{ms}}}",
                    json_escape(&verb),
                    json_escape(&normalized_path)
                )
            } else {
                format!(
                    "{{\"type\":{},\"path\":{}}}",
                    json_escape(&verb),
                    json_escape(&normalized_path)
                )
            }
        }
        _ => {
            // Default bare string -> click:<raw>
            format!("{{\"type\":\"click\",\"selector\":{}}}", json_escape(raw))
        }
    };
    Ok(json)
}
