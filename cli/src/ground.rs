// Visual GUI grounding for unseen/canvas/WebView-heavy screens.
//
// Portions adapted from open-source projects (see NOTICE):
// - UI-TARS (c) 2025 Bytedance Ltd. and/or its affiliates, Apache-2.0:
//   GROUNDING prompt format, <point>/start_box output parsing, smart_resize
//   coordinate conversion (codes/ui_tars/prompt.py, action_parser.py,
//   README_coordinates.md).
// - UGround (c) 2025 OSU Natural Language Processing, MIT:
//   grounding prompt format and 0-1000 ratio coordinate conversion
//   (grounding/uground_qwen2vl.py).
// - AppAgent (c) 2023 Jiaxuan Liu, MIT:
//   numbered set-of-mark screenshot overlay concept.
// - DroidRun / MobileRun (c) 2025 Niels Schmidt, MIT:
//   0-1000 normalized coordinate convention.

#[cfg(test)]
use crate::ui::NodeBounds;
use crate::ui::{fetch_state, ScreenState, UiNode};
use base64::Engine as _;
use image::{DynamicImage, Rgb, RgbImage};
use serde::Serialize;
use serde_json::{json, Value};
use std::env;
use std::fs;
use std::io::Read;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    Som,
    UiTars,
    UGround,
}

impl Backend {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_lowercase().replace('_', "-").as_str() {
            "som" | "set-of-mark" | "setofmark" => Ok(Backend::Som),
            "ui-tars" | "uitars" => Ok(Backend::UiTars),
            "uground" | "ug" => Ok(Backend::UGround),
            other => Err(format!(
                "Unknown backend '{other}'. Use: som | ui-tars | uground"
            )),
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Backend::Som => "som",
            Backend::UiTars => "ui-tars",
            Backend::UGround => "uground",
        }
    }
    pub fn default_coord_space(self) -> CoordSpace {
        match self {
            Backend::UiTars => CoordSpace::Resized,
            Backend::Som | Backend::UGround => CoordSpace::Norm1000,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoordSpace {
    Auto,
    Norm1000,
    Pixel,
    Resized,
}

impl CoordSpace {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_lowercase().replace('_', "-").as_str() {
            "auto" => Ok(CoordSpace::Auto),
            "norm1000" | "normalized" | "norm" => Ok(CoordSpace::Norm1000),
            "pixel" | "px" => Ok(CoordSpace::Pixel),
            "resized" | "smart-resize" | "smartresize" => Ok(CoordSpace::Resized),
            other => Err(format!(
                "Unknown coord-space '{other}'. Use: auto | norm1000 | pixel | resized"
            )),
        }
    }
}

const IMAGE_FACTOR: f64 = 28.0;
const MIN_PIXELS: f64 = 100.0 * 28.0 * 28.0;
const MAX_PIXELS: f64 = 16384.0 * 28.0 * 28.0;
const MAX_RATIO: f64 = 200.0;

fn round_by_factor(number: f64, factor: f64) -> f64 {
    (number / factor).round() * factor
}
fn ceil_by_factor(number: f64, factor: f64) -> f64 {
    (number / factor).ceil() * factor
}
fn floor_by_factor(number: f64, factor: f64) -> f64 {
    (number / factor).floor() * factor
}

/// Port of UI-TARS smart_resize: returns (height, width) after resizing so
/// both axes are multiples of 28 and total pixels stay in bounds.
pub fn smart_resize(height: u32, width: u32) -> (u32, u32) {
    let (h, w) = (height.max(1) as f64, width.max(1) as f64);
    if h.max(w) / h.min(w) > MAX_RATIO {
        return (height.max(1), width.max(1));
    }
    let mut h_bar = IMAGE_FACTOR.max(round_by_factor(h, IMAGE_FACTOR));
    let mut w_bar = IMAGE_FACTOR.max(round_by_factor(w, IMAGE_FACTOR));
    if h_bar * w_bar > MAX_PIXELS {
        let beta = ((h * w) / MAX_PIXELS).sqrt();
        h_bar = IMAGE_FACTOR.max(floor_by_factor(h / beta, IMAGE_FACTOR));
        w_bar = IMAGE_FACTOR.max(floor_by_factor(w / beta, IMAGE_FACTOR));
    } else if h_bar * w_bar < MIN_PIXELS {
        let beta = (MIN_PIXELS / (h * w)).sqrt();
        h_bar = ceil_by_factor(h * beta, IMAGE_FACTOR);
        w_bar = ceil_by_factor(w * beta, IMAGE_FACTOR);
    }
    (h_bar.max(IMAGE_FACTOR) as u32, w_bar.max(IMAGE_FACTOR) as u32)
}

/// Prompt format from UGround (grounding/uground_qwen2vl.py).
pub fn build_uground_prompt(instruction: &str) -> String {
    format!(
        "\nYour task is to help the user identify the precise coordinates (x, y) of a specific area on the screen based on a description.\nDescription: {}\nAnswer:",
        instruction.trim()
    )
}

/// Grounding prompt adapted from UI-TARS GREENING_DOUBAO (prompt.py).
pub fn build_uitars_prompt(instruction: &str) -> String {
    format!(
        "You are a GUI agent. You are given a task and a screenshot. You need to perform the next action to complete the task.\n\n## Output Format\nAction: ...\n\n## Action Space\nclick(point='<point>x1 y1</point>')\n\n## User Instruction\n{}",
        instruction.trim()
    )
}

/// Set-of-mark prompt: annotated screenshot + accessibility tree node list.
pub fn build_som_prompt(instruction: &str, state: &ScreenState) -> String {
    let sw = state.screen_width.max(1) as f64;
    let sh = state.screen_height.max(1) as f64;
    let mut s = String::with_capacity(1024 + state.nodes.len() * 80);
    s.push_str(
        "You are a GUI grounding assistant for an Android phone.\n\
The screenshot is annotated with numbered boxes; each number is a node id from the UI tree below.\n\
Choose the single visible element that best satisfies the instruction. Prefer actionable elements whose label or content description matches the intent.\n\
Reply ONLY with JSON: {\"node_id\": <number>} using an id from the list, or {\"node_id\": null} if nothing fits.\n\n",
    );
    s.push_str(&format!(
        "Screen: {}x{} (normalized coordinates are 0-1000 on both axes)\n",
        state.screen_width, state.screen_height
    ));
    s.push_str("UI tree nodes:\n");
    for node in &state.nodes {
        let cx = node.bounds.center_x();
        let cy = node.bounds.center_y();
        let nx = ((cx.max(0) as f64 / sw) * 1000.0).round().clamp(0.0, 1000.0) as u32;
        let ny = ((cy.max(0) as f64 / sh) * 1000.0).round().clamp(0.0, 1000.0) as u32;
        let mut flags = Vec::new();
        if node.clickable {
            flags.push("clickable");
        }
        if node.editable {
            flags.push("editable");
        }
        if node.scrollable {
            flags.push("scrollable");
        }
        if node.checked.is_some() {
            flags.push("checkable");
        }
        let label = node.label.replace('\n', " ");
        let desc = node.desc.replace('\n', " ");
        let short_id = node.res_id.rsplit('/').next().unwrap_or(&node.res_id);
        s.push_str(&format!(
            "#{} {} label=\"{}\" desc=\"{}\" resId=\"{}\" center={}x{} norm=({},{}){}\n",
            node.id,
            node.short_class(),
            label.chars().take(70).collect::<String>(),
            desc.chars().take(70).collect::<String>(),
            short_id,
            cx,
            cy,
            nx,
            ny,
            if flags.is_empty() {
                String::new()
            } else {
                format!(" [{}]", flags.join(","))
            }
        ));
    }
    s.push_str(&format!("\nInstruction: {}\nJSON answer:", instruction.trim()));
    s
}

pub fn build_request_body(model: &str, prompt: &str, image_bytes: &[u8], max_tokens: u32) -> Value {
    let b64 = base64::engine::general_purpose::STANDARD.encode(image_bytes);
    json!({
        "model": model,
        "messages": [{
            "role": "user",
            "content": [
                {
                    "type": "image_url",
                    "image_url": { "url": format!("data:image/jpeg;base64,{b64}") }
                },
                { "type": "text", "text": prompt }
            ]
        }],
        "temperature": 0,
        "max_tokens": max_tokens
    })
}

pub fn extract_model_content(raw: &str) -> Result<String, String> {
    let v: Value = serde_json::from_str(raw)
        .map_err(|e| format!("VLM endpoint returned non-JSON: {e}: {}", raw.chars().take(200).collect::<String>()))?;

    fn content_to_text(v: &Value) -> Option<String> {
        if let Some(s) = v.as_str() {
            return Some(s.to_string());
        }
        if let Some(arr) = v.as_array() {
            let mut parts = Vec::new();
            for item in arr {
                if let Some(s) = item.as_str() {
                    parts.push(s.to_string());
                } else if let Some(s) = item.get("text").and_then(Value::as_str) {
                    parts.push(s.to_string());
                } else if let Some(s) = item
                    .get("content")
                    .and_then(|c| c.as_str().map(|s| s.to_string()))
                {
                    parts.push(s);
                }
            }
            if parts.is_empty() {
                None
            } else {
                Some(parts.join(""))
            }
        } else if let Some(s) = v.get("content").and_then(Value::as_str) {
            Some(s.to_string())
        } else {
            None
        }
    }

    if let Some(choices) = v.get("choices").and_then(Value::as_array) {
        for choice in choices {
            if let Some(msg) = choice.get("message") {
                if let Some(text) = msg.get("content").and_then(content_to_text) {
                    if !text.trim().is_empty() {
                        return Ok(text);
                    }
                }
                if let Some(text) = msg
                    .get("reasoning_content")
                    .and_then(Value::as_str)
                    .filter(|t| !t.trim().is_empty())
                {
                    return Ok(text.to_string());
                }
            }
            if let Some(text) = choice.get("text").and_then(content_to_text) {
                if !text.trim().is_empty() {
                    return Ok(text);
                }
            }
        }
    }
    if let Some(msg) = v.get("message") {
        if let Some(text) = msg.get("content").and_then(content_to_text) {
            if !text.trim().is_empty() {
                return Ok(text);
            }
        }
    }
    if let Some(text) = v.get("response").and_then(content_to_text) {
        if !text.trim().is_empty() {
            return Ok(text);
        }
    }
    Err(format!(
        "VLM response had no message content: {}",
        raw.chars().take(240).collect::<String>()
    ))
}

fn parse_numbers(s: &str) -> Vec<f64> {
    let cleaned: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_digit() || c == '.' || c == '-' {
                c
            } else {
                ' '
            }
        })
        .collect();
    cleaned
        .split_whitespace()
        .filter_map(|t| t.parse::<f64>().ok())
        .filter(|n| n.is_finite())
        .collect()
}

fn pair_from_box_numbers(nums: &[f64]) -> Option<(f64, f64)> {
    match nums.len() {
        0 | 1 => None,
        2 => Some((nums[0], nums[1])),
        3 => Some((nums[0], nums[1])),
        _ => Some(((nums[0] + nums[2]) / 2.0, (nums[1] + nums[3]) / 2.0)),
    }
}

fn find_between<'a>(s: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let idx = s.find(start)?;
    let after = &s[idx + start.len()..];
    let end_idx = after.find(end)?;
    Some(&after[..end_idx])
}

fn key_value_span<'a>(s: &'a str, key: &str) -> Option<&'a str> {
    let idx = s.find(key)?;
    let after = &s[idx + key.len()..];
    let quote_end = after.find(['\'', '"']);
    if let Some(qi) = quote_end {
        let q = after[qi..].chars().next()?;
        if qi <= 3 {
            let rest = &after[qi + q.len_utf8()..];
            let end = rest.find(q)?;
            return Some(&rest[..end]);
        }
    }
    let end = after
        .find(|c: char| c == ')' || c == '\n' || c == ',')
        .unwrap_or(after.len());
    Some(&after[..end])
}

/// Parses a point from model text. Supports UI-TARS `<point>`, boxes,
/// UGround `(x, y)`, and JSON coordinate objects.
pub fn parse_coordinate_pair(raw: &str) -> Option<(f64, f64)> {
    let action_slice = raw
        .rfind("Action:")
        .map(|i| &raw[i + "Action:".len()..])
        .unwrap_or(raw);

    // 1. Explicit UI-TARS markers.
    if let Some(block) = find_between(raw, "<point>", "</point>") {
        if let Some(pair) = pair_from_box_numbers(&parse_numbers(block)) {
            return Some(pair);
        }
    }
    if let Some(block) = find_between(raw, "<|box_start|>", "<|box_end|>") {
        if let Some(pair) = pair_from_box_numbers(&parse_numbers(block)) {
            return Some(pair);
        }
    }
    for key in ["start_box=", "start_point=", "point=", "bbox="] {
        if let Some(span) = key_value_span(raw, key) {
            if let Some(pair) = pair_from_box_numbers(&parse_numbers(span)) {
                return Some(pair);
            }
        }
    }

    // 2. JSON coordinate object.
    if let (Some(a), Some(b)) = (raw.find('{'), raw.rfind('}')) {
        if a < b {
            if let Ok(v) = serde_json::from_str::<Value>(&raw[a..=b]) {
                let get_pair = |v: &Value| -> Option<(f64, f64)> {
                    let gx = v.get("x").or_else(|| v.get("x1")).and_then(Value::as_f64);
                    let gy = v.get("y").or_else(|| v.get("y1")).and_then(Value::as_f64);
                    if let (Some(x), Some(y)) = (gx, gy) {
                        return Some((x, y));
                    }
                    if let Some(arr) = v
                        .get("coordinates")
                        .or_else(|| v.get("point"))
                        .or_else(|| v.get("coords"))
                        .and_then(Value::as_array)
                    {
                        if arr.len() >= 2 {
                            if let (Some(x), Some(y)) =
                                (arr[0].as_f64(), arr[1].as_f64())
                            {
                                return Some((x, y));
                            }
                        }
                    }
                    None
                };
                if let Some(pair) = get_pair(&v) {
                    return Some(pair);
                }
                if let Some(arr) = v.as_array() {
                    if arr.len() >= 2 {
                        if let (Some(x), Some(y)) = (arr[0].as_f64(), arr[1].as_f64()) {
                            return Some((x, y));
                        }
                    }
                }
            }
        }
    }

    // 3. Parenthesized pairs; prefer the last one in the action segment.
    let mut last_pair = None;
    let mut rest = action_slice;
    while let Some(open) = rest.find('(') {
        let after = &rest[open + 1..];
        let Some(close) = after.find(')') else { break };
        let inner = &after[..close];
        let nums = parse_numbers(inner);
        if let Some(pair) = pair_from_box_numbers(&nums) {
            last_pair = Some(pair);
        }
        rest = &after[close + 1..];
    }
    if last_pair.is_some() {
        return last_pair;
    }

    // 4. Bare coordinate list, e.g. UGround "812, 431" without parens.
    let nums = parse_numbers(action_slice);
    if nums.len() >= 2 {
        let n = nums.len();
        return Some((nums[n - 2], nums[n - 1]));
    }
    None
}

/// Parses a node id from JSON or UI-TARS/AppAgent style action strings.
pub fn parse_node_id(raw: &str) -> Option<u32> {
    let trimmed = raw.trim();
    if !trimmed.is_empty() && trimmed.chars().all(|c| c.is_ascii_digit()) {
        return trimmed.parse::<u32>().ok();
    }
    let lower = raw.to_lowercase();
    let keys = [
        "\"node_id\"",
        "\"nodeid\"",
        "\"node\"",
        "\"element\"",
        "\"element_id\"",
        "node_id",
        "nodeid",
        "element=",
        "element:",
        "click(element=",
        "tap(element=",
        "click(",
        "tap(",
        "#",
    ];
    for key in keys {
        let mut search_from = 0usize;
        while let Some(rel) = lower[search_from..].find(key) {
            let idx = search_from + rel;
            let after = &raw[idx + key.len()..];
            let mut seen_separator = false;
            let mut digits = String::new();
            for ch in after.chars() {
                if ch.is_ascii_digit() {
                    digits.push(ch);
                    seen_separator = true;
                } else if !seen_separator
                    && (ch.is_whitespace()
                        || matches!(ch, ':' | '=' | '#' | '(' | '[' | '{' | '"' | '\''))
                {
                    continue;
                } else {
                    break;
                }
            }
            if !digits.is_empty() {
                if let Ok(id) = digits.parse::<u32>() {
                    if id > 0 {
                        return Some(id);
                    }
                }
            }
            search_from = idx + key.len();
            if search_from >= lower.len() {
                break;
            }
        }
    }
    None
}

pub fn convert_to_screen(
    x: f64,
    y: f64,
    space: CoordSpace,
    backend: Backend,
    screen_w: u32,
    screen_h: u32,
    img_w: u32,
    img_h: u32,
) -> (f64, f64) {
    let space = if space == CoordSpace::Auto {
        backend.default_coord_space()
    } else {
        space
    };
    let sw = screen_w.max(1) as f64;
    let sh = screen_h.max(1) as f64;
    let (sx, sy) = match space {
        CoordSpace::Norm1000 => (x / 1000.0 * sw, y / 1000.0 * sh),
        CoordSpace::Pixel => (x, y),
        CoordSpace::Resized => {
            let (rz_h, rz_w) = smart_resize(img_h.max(1), img_w.max(1));
            (
                x / rz_w.max(1) as f64 * sw,
                y / rz_h.max(1) as f64 * sh,
            )
        }
        CoordSpace::Auto => unreachable!(),
    };
    (
        sx.clamp(0.0, (sw - 1.0).max(0.0)),
        sy.clamp(0.0, (sh - 1.0).max(0.0)),
    )
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GroundingResult {
    pub node_id: Option<u32>,
    pub label: String,
    pub desc: String,
    pub x: i32,
    pub y: i32,
    pub norm_center: [u32; 2],
    pub raw: String,
}

fn node_containing(state: &ScreenState, x: i32, y: i32) -> Option<&UiNode> {
    state
        .nodes
        .iter()
        .filter(|n| !n.bounds.is_empty())
        .filter(|n| {
            x >= n.bounds.left && x <= n.bounds.right && y >= n.bounds.top && y <= n.bounds.bottom
        })
        .min_by_key(|n| n.bounds.area())
}

pub fn resolve_grounding(
    backend: Backend,
    coord_space: CoordSpace,
    raw: &str,
    state: &ScreenState,
    image_w: u32,
    image_h: u32,
) -> Result<GroundingResult, String> {
    if backend == Backend::Som {
        if let Some(id) = parse_node_id(raw) {
            if let Some(node) = state.nodes.iter().find(|n| n.id == id) {
                if node.bounds.is_empty() {
                    return Err(format!(
                        "Model selected node #{} but its bounds are unknown (rebuild APK for /nodes); raw: {}",
                        id,
                        raw.chars().take(160).collect::<String>()
                    ));
                }
                let x = node.bounds.center_x();
                let y = node.bounds.center_y();
                let nx = ((x.max(0) as f64 / state.screen_width.max(1) as f64) * 1000.0)
                    .round()
                    .clamp(0.0, 1000.0) as u32;
                let ny = ((y.max(0) as f64 / state.screen_height.max(1) as f64) * 1000.0)
                    .round()
                    .clamp(0.0, 1000.0) as u32;
                return Ok(GroundingResult {
                    node_id: Some(id),
                    label: node.label.clone(),
                    desc: node.desc.clone(),
                    x,
                    y,
                    norm_center: [nx, ny],
                    raw: raw.to_string(),
                });
            } else if state.nodes.iter().any(|n| n.id == id) {
                // unreachable, kept for clarity
            } else if let Some((mx, my)) = parse_coordinate_pair(raw) {
                // Sometimes SoM models answer with coordinates instead of an id.
                return finish_coordinate_grounding(
                    backend,
                    coord_space,
                    raw,
                    state,
                    image_w,
                    image_h,
                    mx,
                    my,
                );
            } else {
                return Err(format!(
                    "Model selected node_id {} which is not in the current {} nodes; raw: {}",
                    id,
                    state.nodes.len(),
                    raw.chars().take(200).collect::<String>()
                ));
            }
        }
    }
    let Some((mx, my)) = parse_coordinate_pair(raw) else {
        return Err(format!(
            "Could not parse coordinates/node_id from model output: {}",
            raw.chars().take(300).collect::<String>()
        ));
    };
    finish_coordinate_grounding(
        backend,
        coord_space,
        raw,
        state,
        image_w,
        image_h,
        mx,
        my,
    )
}

#[allow(clippy::too_many_arguments)]
fn finish_coordinate_grounding(
    backend: Backend,
    coord_space: CoordSpace,
    raw: &str,
    state: &ScreenState,
    image_w: u32,
    image_h: u32,
    mx: f64,
    my: f64,
) -> Result<GroundingResult, String> {
    let (sx, sy) = convert_to_screen(
        mx,
        my,
        coord_space,
        backend,
        state.screen_width,
        state.screen_height,
        image_w,
        image_h,
    );
    let x = sx.round() as i32;
    let y = sy.round() as i32;
    let nx = ((x.max(0) as f64 / state.screen_width.max(1) as f64) * 1000.0)
        .round()
        .clamp(0.0, 1000.0) as u32;
    let ny = ((y.max(0) as f64 / state.screen_height.max(1) as f64) * 1000.0)
        .round()
        .clamp(0.0, 1000.0) as u32;
    let containing = node_containing(state, x, y);
    Ok(GroundingResult {
        node_id: containing.map(|n| n.id),
        label: containing.map(|n| n.label.clone()).unwrap_or_default(),
        desc: containing.map(|n| n.desc.clone()).unwrap_or_default(),
        x,
        y,
        norm_center: [nx, ny],
        raw: raw.to_string(),
    })
}

fn palette_color(i: usize) -> Rgb<u8> {
    const COLORS: [(u8, u8, u8); 10] = [
        (255, 64, 64),
        (64, 210, 255),
        (255, 210, 0),
        (80, 255, 130),
        (255, 120, 255),
        (255, 150, 40),
        (130, 170, 255),
        (0, 255, 220),
        (255, 90, 160),
        (190, 255, 80),
    ];
    let (r, g, b) = COLORS[i % COLORS.len()];
    Rgb([r, g, b])
}

fn set_pixel(img: &mut RgbImage, x: i32, y: i32, color: Rgb<u8>) {
    if x >= 0 && y >= 0 && (x as u32) < img.width() && (y as u32) < img.height() {
        img.put_pixel(x as u32, y as u32, color);
    }
}

fn fill_rect(img: &mut RgbImage, x: i32, y: i32, w: i32, h: i32, color: Rgb<u8>) {
    for yy in y..y + h {
        for xx in x..x + w {
            set_pixel(img, xx, yy, color);
        }
    }
}

fn stroke_rect(img: &mut RgbImage, x: i32, y: i32, w: i32, h: i32, thickness: i32, color: Rgb<u8>) {
    if w <= 0 || h <= 0 {
        return;
    }
    for t in 0..thickness.max(1) {
        for xx in x..=x + w {
            set_pixel(img, xx, y + t, color);
            set_pixel(img, xx, y + h - t, color);
        }
        for yy in y..=y + h {
            set_pixel(img, x + t, yy, color);
            set_pixel(img, x + w - t, yy, color);
        }
    }
}

fn digit_pattern(ch: char) -> Option<[u8; 7]> {
    Some(match ch {
        '0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111],
        '3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        '6' => [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
        '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
        _ => return None,
    })
}

fn draw_number(img: &mut RgbImage, x: i32, y: i32, text: &str, scale: i32, color: Rgb<u8>) {
    let mut cursor = x;
    for ch in text.chars() {
        if let Some(rows) = digit_pattern(ch) {
            for (ry, row) in rows.iter().enumerate() {
                for rx in 0..5 {
                    if row & (1 << (4 - rx)) != 0 {
                        fill_rect(
                            img,
                            cursor + rx * scale,
                            y + ry as i32 * scale,
                            scale,
                            scale,
                            color,
                        );
                    }
                }
            }
        }
        cursor += 6 * scale;
    }
}

/// Draws numbered SoM boxes around all current UI nodes on the screenshot.
pub fn annotate_som(jpeg_bytes: &[u8], state: &ScreenState) -> Result<Vec<u8>, String> {
    let decoded = image::load_from_memory(jpeg_bytes)
        .map_err(|e| format!("Could not decode screenshot for SoM overlay: {e}"))?;
    let mut rgb = decoded.to_rgb8();
    let img_w = rgb.width();
    let img_h = rgb.height();
    let sw = state.screen_width.max(1) as f64;
    let sh = state.screen_height.max(1) as f64;
    let sx = img_w as f64 / sw;
    let sy = img_h as f64 / sh;
    let thickness = if img_w >= 600 { 2 } else { 1 };
    let label_scale = if img_w >= 500 { 2 } else { 1 };

    for (i, node) in state.nodes.iter().enumerate() {
        if node.bounds.is_empty() {
            continue;
        }
        if node.bounds.right <= 0
            || node.bounds.bottom <= 0
            || node.bounds.left >= state.screen_width as i32
            || node.bounds.top >= state.screen_height as i32
        {
            continue;
        }
        let x1 = ((node.bounds.left.max(0) as f64) * sx).floor().clamp(0.0, img_w as f64) as i32;
        let y1 = ((node.bounds.top.max(0) as f64) * sy).floor().clamp(0.0, img_h as f64) as i32;
        let x2 = ((node.bounds.right.min(state.screen_width as i32) as f64) * sx)
            .ceil()
            .clamp(0.0, img_w as f64) as i32;
        let y2 = ((node.bounds.bottom.min(state.screen_height as i32) as f64) * sy)
            .ceil()
            .clamp(0.0, img_h as f64) as i32;
        let w = (x2 - x1).max(1);
        let h = (y2 - y1).max(1);
        let color = palette_color(i);
        stroke_rect(&mut rgb, x1, y1, w, h, thickness, color);

        let id_text = node.id.to_string();
        let text_w = id_text.chars().count() as i32 * 6 * label_scale;
        let text_h = 7 * label_scale;
        let pad = 2;
        let box_w = text_w + pad * 2;
        let box_h = text_h + pad * 2;
        let lx = x1.clamp(0, (img_w as i32 - box_w).max(0));
        let ly = (y1 - box_h).max(0);
        fill_rect(&mut rgb, lx, ly, box_w, box_h, Rgb([0, 0, 0]));
        stroke_rect(&mut rgb, lx, ly, box_w, box_h, 1, color);
        draw_number(
            &mut rgb,
            lx + pad,
            ly + pad,
            &id_text,
            label_scale,
            Rgb([255, 255, 255]),
        );
    }

    let mut out = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 82);
    encoder
        .encode_image(&DynamicImage::ImageRgb8(rgb))
        .map_err(|e| format!("Could not encode SoM screenshot: {e}"))?;
    Ok(out)
}

fn call_vlm(
    endpoint: &str,
    api_key: Option<&str>,
    body: &Value,
    timeout_secs: u64,
) -> Result<String, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(5))
        .timeout_read(Duration::from_secs(timeout_secs))
        .timeout_write(Duration::from_secs(15))
        .build();
    let mut req = agent.post(endpoint).set("Content-Type", "application/json");
    if let Some(key) = api_key.filter(|k| !k.trim().is_empty()) {
        req = req.set("Authorization", &format!("Bearer {}", key.trim()));
    }
    let payload = body.to_string();
    let resp = match req.send_string(&payload) {
        Ok(r) => r,
        Err(ureq::Error::Status(code, r)) => {
            let mut body = String::new();
            let _ = r.into_reader().read_to_string(&mut body);
            return Err(format!(
                "VLM endpoint returned HTTP {code}: {}",
                body.chars().take(400).collect::<String>()
            ));
        }
        Err(e) => {
            return Err(format!(
                "Could not reach VLM endpoint {endpoint}: {e}. Start a local OpenAI-compatible server (Ollama/vLLM/llama.cpp/LM Studio) or pass --endpoint."
            ))
        }
    };
    let mut raw = String::new();
    resp.into_reader()
        .read_to_string(&mut raw)
        .map_err(|e| format!("Failed reading VLM response: {e}"))?;
    Ok(raw)
}

fn usage() -> &'static str {
    "Usage: octodroid ground [--backend som|ui-tars|uground] [--model MODEL] [--endpoint URL] [--api-key KEY] [--coord-space auto|norm1000|pixel|resized] [--click] [--som-out PATH] [--timeout SECS] <instruction>\n\
OpenAI-compatible multimodal endpoint (Ollama/vLLM/llama.cpp/LM Studio): default http://127.0.0.1:11434/v1/chat/completions.\n\
Env: OCTODROID_GROUND_ENDPOINT, OCTODROID_GROUND_MODEL, OCTODROID_GROUND_API_KEY, OCTODROID_GROUND_BACKEND, OCTODROID_GROUND_COORD_SPACE"
}

pub fn run_ground(args: &[String]) -> Result<(), String> {
    let mut backend = env::var("OCTODROID_GROUND_BACKEND")
        .ok()
        .and_then(|s| Backend::parse(&s).ok())
        .unwrap_or(Backend::Som);
    let mut coord_space = env::var("OCTODROID_GROUND_COORD_SPACE")
        .ok()
        .and_then(|s| CoordSpace::parse(&s).ok())
        .unwrap_or(CoordSpace::Auto);
    let mut endpoint = env::var("OCTODROID_GROUND_ENDPOINT")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "http://127.0.0.1:11434/v1/chat/completions".to_string());
    let mut model = env::var("OCTODROID_GROUND_MODEL").ok().unwrap_or_default();
    let mut api_key = env::var("OCTODROID_GROUND_API_KEY")
        .ok()
        .or_else(|| env::var("OPENAI_API_KEY").ok());
    let mut click = false;
    let mut som_out: Option<String> = None;
    let mut timeout_secs = env::var("OCTODROID_VLM_TIMEOUT_SECS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(60);
    let mut max_tokens: u32 = 256;
    let mut instruction_parts: Vec<String> = Vec::new();
    let mut i = 0usize;
    while i < args.len() {
        let a = &args[i];
        let mut take_value = |flag: &str| -> Result<String, String> {
            i += 1;
            args.get(i)
                .cloned()
                .ok_or_else(|| format!("{flag} requires a value"))
        };
        match a.as_str() {
            "-h" | "--help" => {
                println!("{}", usage());
                return Ok(());
            }
            "--backend" => backend = Backend::parse(&take_value("--backend")?)?,
            "--endpoint" => endpoint = take_value("--endpoint")?,
            "--model" => model = take_value("--model")?,
            "--api-key" => api_key = Some(take_value("--api-key")?),
            "--coord-space" => coord_space = CoordSpace::parse(&take_value("--coord-space")?)?,
            "--som-out" => som_out = Some(take_value("--som-out")?),
            "--timeout" => {
                timeout_secs = take_value("--timeout")?
                    .parse::<u64>()
                    .map_err(|_| "--timeout expects seconds".to_string())?
            }
            "--max-tokens" => {
                max_tokens = take_value("--max-tokens")?
                    .parse::<u32>()
                    .map_err(|_| "--max-tokens expects an integer".to_string())?
            }
            "--click" => click = true,
            other if other.starts_with("--") => {
                return Err(format!("Unknown ground option: {other}\n{}", usage()))
            }
            other => instruction_parts.push(other.to_string()),
        }
        i += 1;
    }
    let instruction = instruction_parts.join(" ").trim().to_string();
    if instruction.is_empty() {
        return Err(usage().to_string());
    }
    if model.trim().is_empty() {
        return Err(
            "Missing model. Pass --model or set OCTODROID_GROUND_MODEL (e.g. ByteDance-Seed/UI-TARS-2B-SFT, osunlp/UGround-V1-2B, qwen2.5vl:3b)."
                .to_string(),
        );
    }
    if endpoint.trim().is_empty() {
        return Err("Empty VLM endpoint. Pass --endpoint or set OCTODROID_GROUND_ENDPOINT.".to_string());
    }

    let (url, token) = crate::resolve_connection()?;
    let state = fetch_state(&url, &token)?;
    let (status, sw_opt, sh_opt, raw_shot) =
        crate::http_request_raw(&url, &token, "GET", "/screenshot", None)?;
    if status >= 400 {
        return Err(format!(
            "Screenshot failed (HTTP {status}): {}",
            String::from_utf8_lossy(&raw_shot).chars().take(200).collect::<String>()
        ));
    }
    let decoded = image::load_from_memory(&raw_shot)
        .map_err(|e| format!("Could not decode screenshot JPEG: {e}"))?;
    let img_w = decoded.width();
    let img_h = decoded.height();
    let mut screen_state = state;
    if let Some(sw) = sw_opt {
        if sw > 0 {
            screen_state.screen_width = sw;
        }
    }
    if let Some(sh) = sh_opt {
        if sh > 0 {
            screen_state.screen_height = sh;
        }
    }

    let (prompt, image_to_send) = match backend {
        Backend::Som => {
            let annotated = annotate_som(&raw_shot, &screen_state)?;
            if let Some(path) = &som_out {
                fs::write(path, &annotated)
                    .map_err(|e| format!("Could not write SoM screenshot {path}: {e}"))?;
            }
            (build_som_prompt(&instruction, &screen_state), annotated)
        }
        Backend::UiTars => (build_uitars_prompt(&instruction), raw_shot),
        Backend::UGround => (build_uground_prompt(&instruction), raw_shot),
    };

    let body = build_request_body(&model, &prompt, &image_to_send, max_tokens);
    let raw_resp = call_vlm(&endpoint, api_key.as_deref(), &body, timeout_secs)?;
    let content = extract_model_content(&raw_resp)?;
    let result = resolve_grounding(
        backend,
        coord_space,
        &content,
        &screen_state,
        img_w,
        img_h,
    )?;

    let action = json!({
        "type": "tap",
        "x": result.x,
        "y": result.y,
        "nodeId": result.node_id,
    });
    let mut out = json!({
        "ok": true,
        "backend": backend.name(),
        "model": model,
        "instruction": instruction,
        "nodeId": result.node_id,
        "label": result.label,
        "desc": result.desc,
        "x": result.x,
        "y": result.y,
        "normCenter": result.norm_center,
        "raw": result.raw,
        "action": action,
        "clicked": false,
    });

    if click {
        let action_body = json!({
            "actions": [{"type": "tap", "x": result.x, "y": result.y}],
            "fastBatch": false,
            "verbose": true,
        })
        .to_string();
        let (act_status, act_body) =
            crate::http_request(&url, &token, "POST", "/act", Some(&action_body))?;
        let act_json: Value = serde_json::from_str(&act_body).unwrap_or_else(|_| {
            json!({"ok": act_status < 400, "raw": act_body})
        });
        let clicked_ok = act_status < 400
            && act_json.get("ok").and_then(Value::as_bool).unwrap_or(false);
        out["clicked"] = json!(clicked_ok);
        out["clickStatus"] = json!(act_status);
        out["clickResult"] = act_json;
        if !clicked_ok {
            println!("{}", out);
            return Err(format!(
                "Grounding succeeded at ({}, {}) but tap failed",
                result.x, result.y
            ));
        }
    }
    println!("{}", out);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::UiNode;

    fn state() -> ScreenState {
        ScreenState {
            package_name: "com.foo".into(),
            screen_width: 1080,
            screen_height: 2400,
            nodes: vec![
                UiNode {
                    id: 3,
                    cls: "android.widget.Button".into(),
                    label: "Optimize now".into(),
                    bounds: NodeBounds { left: 100, top: 200, right: 500, bottom: 300 },
                    clickable: true,
                    ..Default::default()
                },
                UiNode {
                    id: 12,
                    cls: "android.widget.EditText".into(),
                    desc: "Search".into(),
                    bounds: NodeBounds { left: 40, top: 1000, right: 1000, bottom: 1100 },
                    editable: true,
                    ..Default::default()
                },
            ],
            truncated_count: 0,
        }
    }

    #[test]
    fn parses_uitars_and_uground_and_som_outputs() {
        assert_eq!(
            parse_coordinate_pair("Action: click(point='<point>500 250</point>')"),
            Some((500.0, 250.0))
        );
        assert_eq!(
            parse_coordinate_pair("Action: click(start_box='(120, 340, 220, 420)')"),
            Some((170.0, 380.0))
        );
        assert_eq!(parse_coordinate_pair("(812, 431)"), Some((812.0, 431.0)));
        assert_eq!(parse_coordinate_pair("812, 431"), Some((812.0, 431.0)));
        assert_eq!(
            parse_coordinate_pair("{\"x\": 123, \"y\": 456}"),
            Some((123.0, 456.0))
        );
        assert_eq!(parse_node_id("{\"node_id\": 12}"), Some(12));
        assert_eq!(parse_node_id("Action: click(element=3)"), Some(3));
        assert_eq!(parse_node_id("12"), Some(12));
        assert_eq!(parse_node_id("{\"nodeId\": 3, \"x\": 1}"), Some(3));
    }

    #[test]
    fn converts_coordinates_for_models() {
        let (x, y) = convert_to_screen(
            500.0,
            500.0,
            CoordSpace::Norm1000,
            Backend::UGround,
            1080,
            2400,
            720,
            1600,
        );
        assert_eq!((x.round() as i32, y.round() as i32), (540, 1200));

        let (rz_h, rz_w) = smart_resize(1600, 720);
        assert_eq!(rz_w % 28, 0);
        assert_eq!(rz_h % 28, 0);
        let (xr, yr) = convert_to_screen(
            100.0,
            200.0,
            CoordSpace::Resized,
            Backend::UiTars,
            1080,
            2400,
            720,
            1600,
        );
        let expected_x = 100.0 / rz_w as f64 * 1080.0;
        let expected_y = 200.0 / rz_h as f64 * 2400.0;
        assert!((xr - expected_x).abs() < 1e-6);
        assert!((yr - expected_y).abs() < 1e-6);
    }

    #[test]
    fn resolves_som_node_id_and_coordinate_fallback() {
        let st = state();
        let r = resolve_grounding(Backend::Som, CoordSpace::Auto, "{\"node_id\": 3}", &st, 720, 1600)
            .unwrap();
        assert_eq!(r.node_id, Some(3));
        assert_eq!((r.x, r.y), (300, 250));
        assert_eq!(r.label, "Optimize now");

        let r2 = resolve_grounding(
            Backend::Som,
            CoordSpace::Auto,
            "{\"x\": 500, \"y\": 417}",
            &st,
            720,
            1600,
        )
        .unwrap();
        assert_eq!((r2.x, r2.y), (540, 1001));
        assert_eq!(r2.node_id, Some(12));
    }

    #[test]
    fn invalid_node_id_is_an_error_not_a_random_coordinate() {
        let st = state();
        let err = resolve_grounding(Backend::Som, CoordSpace::Auto, "{\"node_id\": 99}", &st, 720, 1600)
            .unwrap_err();
        assert!(err.contains("node_id 99"));
    }

    #[test]
    fn prompts_and_request_contain_expected_fields() {
        let st = state();
        let som = build_som_prompt("Open settings", &st);
        assert!(som.contains("#3"));
        assert!(som.contains("Optimize now"));
        assert!(som.contains("norm=(278,104)"));
        let ug = build_uground_prompt("tap search");
        assert!(ug.contains("Description: tap search"));
        let uitars = build_uitars_prompt("tap search");
        assert!(uitars.contains("<point>"));
        let body = build_request_body("ui-tars-2b", "hi", &[1, 2, 3], 64);
        let url = body["messages"][0]["content"][0]["image_url"]["url"]
            .as_str()
            .unwrap();
        assert!(url.starts_with("data:image/jpeg;base64,"));
        assert_eq!(body["temperature"], json!(0));
    }

    #[test]
    fn extracts_openai_and_ollama_content_shapes() {
        let openai = r#"{"choices":[{"message":{"content":"{\"node_id\":3}"}}]}"#;
        assert_eq!(extract_model_content(openai).unwrap(), "{\"node_id\":3}");
        let parts = r#"{"choices":[{"message":{"content":[{"type":"text","text":"(500, 250)"}]}}]}"#;
        assert_eq!(extract_model_content(parts).unwrap(), "(500, 250)");
        let ollama = r#"{"message":{"content":"(1, 2)"}}"#;
        assert_eq!(extract_model_content(ollama).unwrap(), "(1, 2)");
        let gen = r#"{"response":"(3, 4)"}"#;
        assert_eq!(extract_model_content(gen).unwrap(), "(3, 4)");
    }

    #[test]
    fn annotates_som_without_changing_dimensions() {
        let st = state();
        let mut src = RgbImage::new(360, 800);
        src.put_pixel(10, 10, Rgb([10, 20, 30]));
        let mut jpeg = Vec::new();
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 85);
        enc.encode_image(&DynamicImage::ImageRgb8(src)).unwrap();
        let out = annotate_som(&jpeg, &st).unwrap();
        let dec = image::load_from_memory(&out).unwrap();
        assert_eq!((dec.width(), dec.height()), (360, 800));
        assert!(out.len() > 100);
        assert!(!out.is_empty());
    }
}
