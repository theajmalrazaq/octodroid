// Canvas/game-mode perception: combines tier-2 OCR/visual nodes with a grid
// screenshot so agents can act on UIs whose accessibility tree is sparse.
use crate::http::{http_request, http_request_raw};
use crate::ui::{self, ScreenState};
use serde_json::{json, Value};
use std::fs;

pub fn is_sparse_state(state: &ScreenState) -> bool {
    let nodes = &state.nodes;
    if nodes.is_empty() {
        return true;
    }
    let content_nodes = nodes
        .iter()
        .filter(|n| {
            (!n.label.trim().is_empty() || !n.desc.trim().is_empty() || n.editable)
                && !n.res_id.ends_with("clock")
                && !n.res_id.ends_with("network_speed_contentview")
        })
        .count();
    let has_canvas_class = nodes.iter().any(|n| {
        let cls = n.cls.to_lowercase();
        cls.contains("webview")
            || cls.contains("surfaceview")
            || cls.contains("glsurfaceview")
            || cls.contains("flutterview")
    });
    if has_canvas_class {
        return true;
    }
    content_nodes <= 2
}

fn norm_center(node: &ui::UiNode, state: &ScreenState) -> [u32; 2] {
    let sw = state.screen_width.max(1) as f64;
    let sh = state.screen_height.max(1) as f64;
    let x = ((node.bounds.center_x() as f64 / sw) * 1000.0).round();
    let y = ((node.bounds.center_y() as f64 / sh) * 1000.0).round();
    [x.clamp(0.0, 1000.0) as u32, y.clamp(0.0, 1000.0) as u32]
}

pub fn canvas_node_summaries(state: &ScreenState) -> Vec<Value> {
    state
        .nodes
        .iter()
        .map(|n| {
            let label = if !n.label.is_empty() {
                n.label.as_str()
            } else {
                n.desc.as_str()
            };
            json!({
                "id": n.id,
                "cls": n.short_class(),
                "label": label.chars().take(80).collect::<String>(),
                "clickable": n.clickable || n.cls == "OCR" || n.cls == "VisualBox",
                "normCenter": norm_center(n, state),
                "bounds": [n.bounds.left, n.bounds.top, n.bounds.right, n.bounds.bottom],
            })
        })
        .collect()
}

pub fn canvas_response(
    state: &ScreenState,
    tier: i64,
    cnn_status: &str,
    screenshot_path: Option<&str>,
    screenshot_bytes: usize,
) -> Value {
    let sparse = is_sparse_state(state);
    let hint = if sparse {
        "Accessibility tree is sparse/canvas-like. Use normCenter with tap_pct/drag_pct, or inspect the grid/som screenshot."
    } else {
        "Accessibility tree has actionable nodes; prefer selectors, and use coordinates only for canvas/game regions."
    };
    json!({
        "ok": true,
        "canvasMode": sparse,
        "sparse": sparse,
        "packageName": state.package_name,
        "screenWidth": state.screen_width,
        "screenHeight": state.screen_height,
        "tier": tier,
        "cnnStatus": cnn_status,
        "nodeCount": state.nodes.len(),
        "nodes": canvas_node_summaries(state),
        "screenshotPath": screenshot_path,
        "screenshotBytes": screenshot_bytes,
        "hint": hint,
    })
}

fn parse_xy(raw: &str) -> Result<(u32, u32), String> {
    let (xs, ys) = raw
        .split_once(',')
        .ok_or_else(|| format!("Expected x,y in 0-1000, got '{raw}'"))?;
    let x: u32 = xs
        .trim()
        .parse()
        .map_err(|_| format!("Invalid x in '{raw}'"))?;
    let y: u32 = ys
        .trim()
        .parse()
        .map_err(|_| format!("Invalid y in '{raw}'"))?;
    if x > 1000 || y > 1000 {
        return Err(format!("Coordinates must be 0-1000, got '{raw}'"));
    }
    Ok((x, y))
}

fn parse_rect(raw: &str) -> Result<(u32, u32, u32, u32), String> {
    let parts: Vec<&str> = raw.split(',').map(str::trim).collect();
    if parts.len() != 4 {
        return Err("Expected x,y,w,h".to_string());
    }
    let nums: Vec<u32> = parts
        .iter()
        .map(|v| {
            v.parse::<u32>()
                .map_err(|_| format!("Invalid rect '{raw}'"))
        })
        .collect::<Result<_, _>>()?;
    if nums.iter().any(|v| *v > 1000) || nums[2] == 0 || nums[3] == 0 {
        return Err(format!(
            "Rect coordinates must be 0-1000 with w,h > 0: '{raw}'"
        ));
    }
    Ok((nums[0], nums[1], nums[2], nums[3]))
}

pub fn cmd_canvas(args: &[String], device_override: Option<&str>) -> Result<(), String> {
    if let Some(first) = args.first().map(|s| s.as_str()) {
        if first == "pixel" {
            let target = args
                .get(1)
                .ok_or_else(|| "Usage: octodroid canvas pixel <x>,<y>".to_string())?;
            let (x, y) = parse_xy(target)?;
            let (url, token) = crate::http::resolve_connection_for(device_override)?;
            let path = format!("/pixel?x={x}&y={y}");
            let (status, body) = http_request(&url, &token, "GET", &path, None)?;
            println!("{body}");
            if status >= 400 {
                return Err(format!("Pixel probe failed (HTTP {status})"));
            }
            return Ok(());
        }
        if first == "region" {
            let key = args
                .get(1)
                .cloned()
                .unwrap_or_else(|| "default".to_string());
            let mut rect = (0u32, 0u32, 1000u32, 1000u32);
            let mut i = 2usize;
            while i < args.len() {
                match args[i].as_str() {
                    "--rect" => {
                        i += 1;
                        let raw = args
                            .get(i)
                            .ok_or_else(|| "--rect requires x,y,w,h".to_string())?;
                        rect = parse_rect(raw)?;
                    }
                    other if other.starts_with("--rect=") => {
                        rect = parse_rect(&other[7..])?;
                    }
                    "-h" | "--help" => {
                        println!("Usage: octodroid canvas region [key] [--rect x,y,w,h]");
                        return Ok(());
                    }
                    other => return Err(format!("Unknown canvas region flag: {other}")),
                }
                i += 1;
            }
            let (url, token) = crate::http::resolve_connection_for(device_override)?;
            let encoded: String = key
                .bytes()
                .map(|b| {
                    if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                        (b as char).to_string()
                    } else {
                        format!("%{b:02X}")
                    }
                })
                .collect();
            let path = format!(
                "/region?key={encoded}&x={}&y={}&w={}&h={}",
                rect.0, rect.1, rect.2, rect.3
            );
            let (status, body) = http_request(&url, &token, "GET", &path, None)?;
            println!("{body}");
            if status >= 400 {
                return Err(format!("Region probe failed (HTTP {status})"));
            }
            return Ok(());
        }
    }
    let mut out_path = "/tmp/octodroid_canvas.jpg".to_string();
    let mut no_screenshot = false;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--out" => {
                i += 1;
                out_path = args
                    .get(i)
                    .ok_or_else(|| "--out requires a path".to_string())?
                    .clone();
            }
            "--no-screenshot" => no_screenshot = true,
            "-h" | "--help" => {
                println!("Usage: octodroid canvas [--out path] [--no-screenshot]");
                return Ok(());
            }
            other => return Err(format!("Unknown canvas flag: {other}")),
        }
        i += 1;
    }
    let (url, token) = crate::http::resolve_connection_for(device_override)?;
    let (state, tier, cnn_status) = fetch_canvas_state(&url, &token)?;
    let mut screenshot_path: Option<String> = None;
    let mut screenshot_bytes = 0usize;
    if !no_screenshot {
        if let Ok((status, _sw, _sh, bytes)) =
            http_request_raw(&url, &token, "GET", "/screenshot?grid=1&som=1", None)
        {
            if status < 400 && !bytes.is_empty() {
                fs::write(&out_path, &bytes)
                    .map_err(|e| format!("Could not write screenshot '{out_path}': {e}"))?;
                screenshot_bytes = bytes.len();
                screenshot_path = Some(out_path);
            }
        }
    }
    let out = canvas_response(
        &state,
        tier,
        &cnn_status,
        screenshot_path.as_deref(),
        screenshot_bytes,
    );
    println!("{out}");
    Ok(())
}

fn fetch_canvas_state(url: &str, token: &str) -> Result<(ScreenState, i64, String), String> {
    let (status, body) = http_request(url, token, "GET", "/nodes?tier2=1", None)?;
    if status == 200 {
        let meta: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        let tier = meta.get("tier").and_then(Value::as_i64).unwrap_or(2);
        let cnn = meta
            .get("cnnStatus")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if let Ok(state) = ui::parse_nodes_response(&body) {
            return Ok((state, tier, cnn));
        }
    }
    let state = ui::fetch_state(url, token)?;
    Ok((state, 1, String::new()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{NodeBounds, UiNode};

    fn st(pkg: &str, nodes: Vec<UiNode>) -> ScreenState {
        ScreenState {
            package_name: pkg.to_string(),
            screen_width: 1080,
            screen_height: 2400,
            nodes,
            truncated_count: 0,
        }
    }

    fn n(id: u32, cls: &str, label: &str, res: &str) -> UiNode {
        UiNode {
            id,
            cls: cls.to_string(),
            label: label.to_string(),
            res_id: res.to_string(),
            bounds: NodeBounds {
                left: 0,
                top: 100,
                right: 300,
                bottom: 200,
            },
            ..Default::default()
        }
    }

    #[test]
    fn detects_sparse_canvas_screens() {
        assert!(is_sparse_state(&st("com.game", vec![])));

        // Clock/network noise should not count as actionable content.
        let noisy = st(
            "com.game",
            vec![
                n(
                    1,
                    "android.widget.TextView",
                    "12:00",
                    "com.android.systemui:id/clock",
                ),
                n(
                    2,
                    "android.widget.TextView",
                    "Wi-Fi",
                    "com.android.systemui:id/network_speed_contentview",
                ),
                n(3, "android.view.View", "Play", "com.game:id/play"),
                n(4, "android.view.View", "Settings", ""),
            ],
        );
        assert!(is_sparse_state(&noisy), "2 content nodes is sparse");

        let normal = st(
            "com.app",
            vec![
                n(1, "android.widget.Button", "One", ""),
                n(2, "android.widget.Button", "Two", ""),
                n(3, "android.widget.Button", "Three", ""),
            ],
        );
        assert!(!is_sparse_state(&normal));

        let webview = st(
            "com.app",
            vec![
                n(1, "android.webkit.WebView", "", "com.app:id/web"),
                n(2, "android.widget.Button", "One", ""),
                n(3, "android.widget.Button", "Two", ""),
                n(4, "android.widget.Button", "Three", ""),
            ],
        );
        assert!(is_sparse_state(&webview));
    }

    #[test]
    fn parses_pixel_and_region_arguments() {
        assert_eq!(parse_xy("500,250").unwrap(), (500, 250));
        assert_eq!(parse_xy(" 0 , 1000 ").unwrap(), (0, 1000));
        assert!(parse_xy("500").is_err());
        assert!(parse_xy("1001,0").is_err());
        assert!(parse_xy("a,b").is_err());
        assert_eq!(parse_rect("10,20,300,400").unwrap(), (10, 20, 300, 400));
        assert!(parse_rect("10,20,0,40").is_err());
        assert!(parse_rect("1,2,3").is_err());
        assert!(parse_rect("1,2,3,9999").is_err());
    }

    #[test]
    fn canvas_response_includes_normalized_centers_and_hint() {
        let state = st(
            "com.game",
            vec![UiNode {
                id: 1,
                cls: "OCR".to_string(),
                label: "Play".to_string(),
                bounds: NodeBounds {
                    left: 540,
                    top: 1200,
                    right: 540,
                    bottom: 1200,
                },
                ..Default::default()
            }],
        );
        let out = canvas_response(&state, 2, "not_installed", Some("/tmp/x.jpg"), 123);
        assert_eq!(out["ok"], true);
        assert_eq!(out["canvasMode"], true);
        assert_eq!(out["tier"], 2);
        assert_eq!(out["cnnStatus"], "not_installed");
        assert_eq!(out["nodes"][0]["normCenter"], json!([500, 500]));
        assert_eq!(out["nodes"][0]["clickable"], true);
        assert!(out["hint"].as_str().unwrap().contains("sparse"));
        assert_eq!(out["screenshotBytes"], 123);
    }
}
