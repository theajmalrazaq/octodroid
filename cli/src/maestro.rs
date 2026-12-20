// Maestro YAML import/export helpers live here.
//
// This module intentionally keeps its YAML subset parser self-contained (no
// serde_yaml / new dependencies) and line-based. It understands the common
// Maestro flow syntax used by Octodroid compiled skills, emitting executable
// Octodroid DSL steps and recording warnings for anything it can only
// approximate or has to skip.

use std::collections::BTreeMap;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ImportedLocator {
    pub kind: String,
    pub value: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ImportedStep {
    pub action: String,
    pub expect: Option<String>,
    pub locators: Vec<ImportedLocator>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ImportedFlow {
    pub name: String,
    pub app: String,
    pub params: BTreeMap<String, String>,
    pub steps: Vec<ImportedStep>,
    pub warnings: Vec<String>,
}

pub fn yaml_quote(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

// ------------------------- parameter conversion -------------------------

fn is_param_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

fn is_param_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Convert Maestro `${name}` placeholders into Octodroid `$name` params.
fn convert_maestro_params(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0usize;
    while i < raw.len() {
        if bytes[i] == b'$' && i + 1 < bytes.len() && bytes[i + 1] == b'{' {
            if let Some(rel_close) = raw[i + 2..].find('}') {
                let close = i + 2 + rel_close;
                let inner = &raw[i + 2..close];
                let inner_bytes = inner.as_bytes();
                if !inner_bytes.is_empty()
                    && is_param_start(inner_bytes[0])
                    && inner_bytes.iter().all(|b| is_param_char(*b))
                {
                    out.push('$');
                    out.push_str(inner);
                    i = close + 1;
                    continue;
                }
            }
        }
        let ch = raw[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Convert Octodroid `$name` params back into Maestro `${name}` placeholders.
fn to_maestro_params(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len() + 4);
    let mut i = 0usize;
    while i < raw.len() {
        if bytes[i] == b'$' {
            if i + 1 < raw.len() && bytes[i + 1] == b'{' {
                // Already a Maestro placeholder; leave it untouched.
                out.push('$');
                i += 1;
                continue;
            }
            let mut j = i + 1;
            if j < raw.len() && is_param_start(bytes[j]) {
                j += 1;
                while j < raw.len() && is_param_char(bytes[j]) {
                    j += 1;
                }
                out.push_str("${");
                out.push_str(&raw[i + 1..j]);
                out.push('}');
                i = j;
                continue;
            }
        }
        let ch = raw[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

// ------------------------- line preprocessing -------------------------

#[derive(Debug, Clone)]
struct RawLine {
    indent: usize,
    content: String,
    line_no: usize,
}

fn strip_yaml_comment(raw: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut prev_ws = true;
    for (idx, ch) in raw.char_indices() {
        if in_double {
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' {
                escaped = true;
                continue;
            }
            if ch == '"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        match ch {
            '"' => in_double = true,
            '\'' => in_single = true,
            '#' if idx == 0 || prev_ws => return &raw[..idx],
            _ => {}
        }
        prev_ws = ch.is_whitespace();
    }
    raw
}

fn preprocess_lines(yaml: &str) -> Vec<RawLine> {
    let yaml = yaml.strip_prefix('\u{feff}').unwrap_or(yaml);
    let mut out = Vec::new();
    for (idx, raw) in yaml.lines().enumerate() {
        let raw = raw.trim_end_matches('\r');
        let mut indent = 0usize;
        let mut offset = 0usize;
        for ch in raw.chars() {
            match ch {
                ' ' => {
                    indent += 1;
                    offset += 1;
                }
                '\t' => {
                    indent += 2;
                    offset += 1;
                }
                _ => break,
            }
        }
        let trimmed = &raw[offset..];
        let without_comment = strip_yaml_comment(trimmed);
        let content = without_comment.trim_end().to_string();
        if content.is_empty() {
            continue;
        }
        out.push(RawLine {
            indent,
            content,
            line_no: idx + 1,
        });
    }
    out
}

fn is_list_item(content: &str) -> bool {
    match content.strip_prefix('-') {
        Some(rest) => rest.is_empty() || rest.starts_with(char::is_whitespace),
        None => false,
    }
}

fn split_header_steps(lines: &[RawLine]) -> (Vec<RawLine>, Vec<RawLine>) {
    let mut header = Vec::new();
    let mut steps = Vec::new();
    let mut in_steps = false;
    for line in lines {
        let content = line.content.as_str();
        if content == "---" || content.starts_with("--- ") {
            in_steps = true;
            continue;
        }
        if content == "..." {
            continue;
        }
        if !in_steps && line.indent == 0 && is_list_item(content) {
            in_steps = true;
        }
        if in_steps {
            steps.push(line.clone());
        } else {
            header.push(line.clone());
        }
    }
    (header, steps)
}

// ------------------------- YAML subset values -------------------------

#[derive(Debug, Clone, PartialEq)]
enum YamlValue {
    Null,
    Scalar(String),
    Map(Vec<(String, YamlValue)>),
    List(Vec<YamlValue>),
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if prefix.is_ascii()
        && s.get(..prefix.len())
            .map_or(false, |head| head.eq_ignore_ascii_case(prefix))
    {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn split_key_value(s: &str) -> Option<(String, String)> {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut depth = 0usize;
    for (idx, ch) in s.char_indices() {
        if in_double {
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' {
                escaped = true;
                continue;
            }
            if ch == '"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        match ch {
            '"' => in_double = true,
            '\'' => in_single = true,
            '{' | '[' => depth += 1,
            '}' | ']' => depth = depth.saturating_sub(1),
            ':' if depth == 0 => {
                let raw_key = s[..idx].trim();
                if raw_key.is_empty() {
                    return None;
                }
                let key = unquote_key(raw_key);
                let rest = s[idx + 1..].trim_start().to_string();
                return Some((key, rest));
            }
            _ => {}
        }
    }
    None
}

fn unquote_key(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with('"') || trimmed.starts_with('\'') {
        if let Ok(YamlValue::Scalar(s)) = parse_inline_value(trimmed) {
            return s;
        }
    }
    trimmed.to_string()
}

fn find_matching_delim(s: &str, open: char, close: char) -> Option<usize> {
    let mut depth = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for (idx, ch) in s.char_indices() {
        if in_double {
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' {
                escaped = true;
                continue;
            }
            if ch == '"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        match ch {
            '"' => in_double = true,
            '\'' => in_single = true,
            c if c == open => depth += 1,
            c if c == close => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(idx);
                }
            }
            _ => {}
        }
    }
    None
}

fn split_top_level_commas(s: &str) -> Result<Vec<String>, String> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut depth = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for (idx, ch) in s.char_indices() {
        if in_double {
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' {
                escaped = true;
                continue;
            }
            if ch == '"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        match ch {
            '"' => in_double = true,
            '\'' => in_single = true,
            '{' | '[' | '(' => depth += 1,
            '}' | ']' | ')' => {
                if depth == 0 {
                    return Err("unbalanced closing delimiter in flow value".to_string());
                }
                depth -= 1;
            }
            ',' if depth == 0 => {
                parts.push(s[start..idx].to_string());
                start = idx + 1;
            }
            _ => {}
        }
    }
    if in_single || in_double {
        return Err("unterminated quoted string in flow value".to_string());
    }
    if depth != 0 {
        return Err("unbalanced opening delimiter in flow value".to_string());
    }
    parts.push(s[start..].to_string());
    Ok(parts)
}

fn parse_double_quoted(s: &str) -> Result<(String, usize), String> {
    if !s.starts_with('"') {
        return Err("expected opening double quote".to_string());
    }
    let mut out = String::new();
    let mut idx = 1usize;
    while idx < s.len() {
        let ch = s[idx..].chars().next().unwrap();
        idx += ch.len_utf8();
        match ch {
            '"' => return Ok((out, idx)),
            '\\' => {
                if idx >= s.len() {
                    return Err("unterminated escape in double-quoted string".to_string());
                }
                let esc = s[idx..].chars().next().unwrap();
                idx += esc.len_utf8();
                match esc {
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    '/' => out.push('/'),
                    '0' => out.push('\0'),
                    'u' => {
                        let hex: String = s[idx..].chars().take(4).collect();
                        if hex.chars().count() == 4
                            && hex.chars().all(|c| c.is_ascii_hexdigit())
                        {
                            let code = u32::from_str_radix(&hex, 16)
                                .map_err(|_| "invalid \\u escape".to_string())?;
                            let c = char::from_u32(code)
                                .ok_or_else(|| "invalid unicode code point".to_string())?;
                            out.push(c);
                            idx += hex.len();
                        } else {
                            return Err("invalid \\u escape in double-quoted string".to_string());
                        }
                    }
                    'x' => {
                        let hex: String = s[idx..].chars().take(2).collect();
                        if hex.chars().count() == 2
                            && hex.chars().all(|c| c.is_ascii_hexdigit())
                        {
                            let code = u32::from_str_radix(&hex, 16)
                                .map_err(|_| "invalid \\x escape".to_string())?;
                            let c = char::from_u32(code)
                                .ok_or_else(|| "invalid unicode code point".to_string())?;
                            out.push(c);
                            idx += hex.len();
                        } else {
                            return Err("invalid \\x escape in double-quoted string".to_string());
                        }
                    }
                    other => {
                        // Best-effort: preserve unknown escapes as escaped chars.
                        out.push('\\');
                        out.push(other);
                    }
                }
            }
            _ => out.push(ch),
        }
    }
    Err("unterminated double-quoted string".to_string())
}

fn parse_single_quoted(s: &str) -> Result<(String, usize), String> {
    if !s.starts_with('\'') {
        return Err("expected opening single quote".to_string());
    }
    let mut out = String::new();
    let mut idx = 1usize;
    while idx < s.len() {
        let ch = s[idx..].chars().next().unwrap();
        idx += ch.len_utf8();
        if ch == '\'' {
            if s[idx..].starts_with('\'') {
                out.push('\'');
                idx += 1;
            } else {
                return Ok((out, idx));
            }
        } else {
            out.push(ch);
        }
    }
    Err("unterminated single-quoted string".to_string())
}

fn parse_inline_value(raw: &str) -> Result<YamlValue, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Ok(YamlValue::Null);
    }
    if s.starts_with('"') {
        let (value, consumed) = parse_double_quoted(s)?;
        let trailing = s[consumed..].trim();
        if !trailing.is_empty() {
            return Err(format!("unexpected trailing text after quoted string: '{trailing}'"));
        }
        return Ok(YamlValue::Scalar(value));
    }
    if s.starts_with('\'') {
        let (value, consumed) = parse_single_quoted(s)?;
        let trailing = s[consumed..].trim();
        if !trailing.is_empty() {
            return Err(format!("unexpected trailing text after quoted string: '{trailing}'"));
        }
        return Ok(YamlValue::Scalar(value));
    }
    if s.starts_with('{') {
        let close = find_matching_delim(s, '{', '}')
            .ok_or_else(|| "unterminated '{' in flow map".to_string())?;
        let trailing = s[close + 1..].trim();
        if !trailing.is_empty() {
            return Err(format!("unexpected text after flow map: '{trailing}'"));
        }
        let inner = &s[1..close];
        if inner.trim().is_empty() {
            return Ok(YamlValue::Map(Vec::new()));
        }
        let parts = split_top_level_commas(inner)?;
        let mut entries = Vec::new();
        for part in parts {
            if part.trim().is_empty() {
                continue;
            }
            let (key, rest) = split_key_value(&part).ok_or_else(|| {
                format!("expected 'key: value' in flow map near '{}'", part.trim())
            })?;
            let value = parse_inline_value(&rest)?;
            entries.push((key, value));
        }
        return Ok(YamlValue::Map(entries));
    }
    if s.starts_with('[') {
        let close = find_matching_delim(s, '[', ']')
            .ok_or_else(|| "unterminated '[' in flow list".to_string())?;
        let trailing = s[close + 1..].trim();
        if !trailing.is_empty() {
            return Err(format!("unexpected text after flow list: '{trailing}'"));
        }
        let inner = &s[1..close];
        if inner.trim().is_empty() {
            return Ok(YamlValue::List(Vec::new()));
        }
        let parts = split_top_level_commas(inner)?;
        let mut items = Vec::new();
        for part in parts {
            if part.trim().is_empty() {
                continue;
            }
            items.push(parse_inline_value(&part)?);
        }
        return Ok(YamlValue::List(items));
    }
    match s {
        "null" | "~" => Ok(YamlValue::Null),
        _ => Ok(YamlValue::Scalar(s.to_string())),
    }
}

fn parse_block_value(lines: &[RawLine]) -> Result<YamlValue, String> {
    if lines.is_empty() {
        return Ok(YamlValue::Null);
    }
    let base_indent = lines[0].indent;
    let mut idx = 0usize;
    parse_block_node(lines, &mut idx, base_indent, 0)
}

fn parse_block_node(
    lines: &[RawLine],
    idx: &mut usize,
    indent: usize,
    depth: usize,
) -> Result<YamlValue, String> {
    if depth > 128 {
        return Err("YAML nesting is too deep".to_string());
    }
    if *idx >= lines.len() {
        return Ok(YamlValue::Null);
    }
    let line = &lines[*idx];
    if line.indent < indent {
        return Ok(YamlValue::Null);
    }
    if is_list_item(&line.content) {
        parse_block_list(lines, idx, indent, depth + 1)
    } else {
        parse_block_map(lines, idx, indent, depth + 1)
    }
}

fn parse_block_map(
    lines: &[RawLine],
    idx: &mut usize,
    indent: usize,
    depth: usize,
) -> Result<YamlValue, String> {
    let mut entries = Vec::new();
    while *idx < lines.len() {
        let line = &lines[*idx];
        if line.indent < indent {
            break;
        }
        if line.indent > indent {
            // Stray indented continuation line with no owning key; skip it.
            *idx += 1;
            continue;
        }
        if is_list_item(&line.content) {
            break;
        }
        let (key, rest) = split_key_value(&line.content).ok_or_else(|| {
            format!("line {}: expected 'key: value' in YAML mapping", line.line_no)
        })?;
        *idx += 1;
        let value = if rest.trim().is_empty() {
            if *idx < lines.len() && lines[*idx].indent > indent {
                let child_indent = lines[*idx].indent;
                parse_block_node(lines, idx, child_indent, depth + 1)?
            } else {
                YamlValue::Null
            }
        } else {
            parse_inline_value(&rest).map_err(|e| format!("line {}: {}", line.line_no, e))?
        };
        entries.push((key, value));
    }
    Ok(YamlValue::Map(entries))
}

fn parse_block_list(
    lines: &[RawLine],
    idx: &mut usize,
    indent: usize,
    depth: usize,
) -> Result<YamlValue, String> {
    let mut items = Vec::new();
    while *idx < lines.len() {
        let line = &lines[*idx];
        if line.indent < indent {
            break;
        }
        if line.indent > indent {
            *idx += 1;
            continue;
        }
        if !is_list_item(&line.content) {
            break;
        }
        let rest = line.content.strip_prefix('-').unwrap_or("").trim();
        *idx += 1;
        let value = if rest.is_empty() {
            if *idx < lines.len() && lines[*idx].indent > indent {
                let child_indent = lines[*idx].indent;
                parse_block_node(lines, idx, child_indent, depth + 1)?
            } else {
                YamlValue::Null
            }
        } else {
            parse_inline_value(rest).map_err(|e| format!("line {}: {}", line.line_no, e))?
        };
        items.push(value);
    }
    Ok(YamlValue::List(items))
}

// ------------------------- selector parsing -------------------------

#[derive(Debug, Clone, Default)]
struct ParsedSelector {
    selector: String,
    locators: Vec<ImportedLocator>,
    warnings: Vec<String>,
    point: Option<String>,
}

fn strip_id_selector_prefix(s: &str) -> String {
    let trimmed = s.trim();
    if let Some(rest) = strip_prefix_ci(trimmed, "id:") {
        return rest.trim().to_string();
    }
    if let Some(rest) = trimmed.strip_prefix('#') {
        return rest.trim().to_string();
    }
    trimmed.to_string()
}

fn strip_role_selector_prefix(s: &str) -> String {
    let trimmed = s.trim();
    for prefix in ["btn:", "button:", "edit:", "input:", "text:", "exact:"] {
        if let Some(rest) = strip_prefix_ci(trimmed, prefix) {
            return rest.trim().to_string();
        }
    }
    trimmed.to_string()
}

fn normalize_selector_text(raw: &str, warnings: &mut Vec<String>) -> String {
    let converted = convert_maestro_params(raw.trim());
    for prefix in ["regexp:", "regex:"] {
        if let Some(rest) = strip_prefix_ci(&converted, prefix) {
            warnings.push(format!(
                "selector regex prefix '{}' stripped; treated as literal text",
                prefix.trim_end_matches(':')
            ));
            return rest.trim().to_string();
        }
    }
    converted
}

fn selector_scalar(
    value: &YamlValue,
    field: &str,
    warnings: &mut Vec<String>,
) -> Option<String> {
    match value {
        YamlValue::Scalar(s) => Some(s.clone()),
        YamlValue::Null => None,
        _ => {
            warnings.push(format!(
                "selector field '{}' must be a scalar; ignored",
                field
            ));
            None
        }
    }
}

fn fill_selector_for(selector: &str) -> String {
    let trimmed = selector.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("id:")
        || lower.starts_with('#')
        || lower.starts_with("edit:")
        || lower.starts_with("input:")
    {
        return trimmed.to_string();
    }
    for prefix in ["btn:", "button:", "text:", "exact:"] {
        if let Some(rest) = strip_prefix_ci(trimmed, prefix) {
            return format!("edit:{}", rest.trim());
        }
    }
    format!("edit:{trimmed}")
}

fn parse_selector_value(value: &YamlValue) -> ParsedSelector {
    let mut warnings = Vec::new();
    match value {
        YamlValue::Null => ParsedSelector::default(),
        YamlValue::Scalar(raw) => {
            let text = normalize_selector_text(raw, &mut warnings);
            if text.is_empty() {
                return ParsedSelector {
                    warnings,
                    ..Default::default()
                };
            }
            ParsedSelector {
                selector: text.clone(),
                locators: vec![ImportedLocator {
                    kind: "text".to_string(),
                    value: text,
                }],
                warnings,
                point: None,
            }
        }
        YamlValue::List(_) => {
            warnings.push("selector list is not supported; expected a string or map".to_string());
            ParsedSelector {
                warnings,
                ..Default::default()
            }
        }
        YamlValue::Map(entries) => {
            let mut id: Option<String> = None;
            let mut text: Option<String> = None;
            let mut accessibility: Option<String> = None;
            let mut point: Option<String> = None;
            let mut index: Option<String> = None;
            let mut spatial: Option<(String, String)> = None;

            for (raw_key, raw_value) in entries {
                let field = raw_key.trim().to_string();
                let field_lower = field.to_ascii_lowercase();
                match field_lower.as_str() {
                    "id" => {
                        if let Some(s) = selector_scalar(raw_value, &field, &mut warnings) {
                            let s = s.trim();
                            let value = match strip_prefix_ci(s, "id:") {
                                Some(rest) => rest.trim().to_string(),
                                None => s.to_string(),
                            };
                            if value.is_empty() {
                                warnings.push(format!("selector field '{}' is empty; ignored", field));
                            } else if id.is_none() {
                                id = Some(convert_maestro_params(&value));
                            } else {
                                warnings.push(format!("duplicate selector field '{}' ignored", field));
                            }
                        }
                    }
                    "text" => {
                        if let Some(s) = selector_scalar(raw_value, &field, &mut warnings) {
                            let value = normalize_selector_text(&s, &mut warnings);
                            if value.is_empty() {
                                warnings.push(format!("selector field '{}' is empty; ignored", field));
                            } else if text.is_none() {
                                text = Some(value);
                            } else {
                                warnings.push(format!("duplicate selector field '{}' ignored", field));
                            }
                        }
                    }
                    "accessibility" | "accessibilitytext" | "contentdescription"
                    | "contentdesc" => {
                        if let Some(s) = selector_scalar(raw_value, &field, &mut warnings) {
                            let value = convert_maestro_params(s.trim());
                            if value.is_empty() {
                                warnings.push(format!("selector field '{}' is empty; ignored", field));
                            } else if accessibility.is_none() {
                                accessibility = Some(value);
                            } else {
                                warnings.push(format!("duplicate selector field '{}' ignored", field));
                            }
                        }
                    }
                    "point" => {
                        if let Some(s) = selector_scalar(raw_value, &field, &mut warnings) {
                            let value = convert_maestro_params(s.trim());
                            if value.is_empty() {
                                warnings.push(format!("selector field '{}' is empty; ignored", field));
                            } else if point.is_none() {
                                point = Some(value);
                            } else {
                                warnings.push(format!("duplicate selector field '{}' ignored", field));
                            }
                        }
                    }
                    "index" => {
                        if let Some(s) = selector_scalar(raw_value, &field, &mut warnings) {
                            let value = convert_maestro_params(s.trim());
                            if !value.is_empty() {
                                warnings.push(format!(
                                    "selector index '{}' is not directly supported; imported best-effort",
                                    value
                                ));
                                if index.is_none() {
                                    index = Some(value);
                                }
                            }
                        }
                    }
                    "enabled" => {
                        if let Some(s) = selector_scalar(raw_value, &field, &mut warnings) {
                            let v = s.trim();
                            if v.eq_ignore_ascii_case("false") {
                                warnings.push(
                                    "selector option 'enabled: false' is not supported; ignored (best-effort)"
                                        .to_string(),
                                );
                            } else if !v.eq_ignore_ascii_case("true") {
                                warnings.push(format!(
                                    "selector option 'enabled: {}' ignored (best-effort)",
                                    v
                                ));
                            }
                        }
                    }
                    "checked" | "focused" | "selected" | "optional" => {
                        if let Some(s) = selector_scalar(raw_value, &field, &mut warnings) {
                            warnings.push(format!(
                                "selector option '{}: {}' is not supported; ignored (best-effort)",
                                field,
                                s.trim()
                            ));
                        }
                    }
                    "below" | "above" | "leftof" | "left_of" | "rightof" | "right_of" => {
                        let op = match field_lower.as_str() {
                            "below" => "below",
                            "above" => "above",
                            "leftof" | "left_of" => "left-of",
                            _ => "right-of",
                        };
                        if let Some(anchor) =
                            selector_scalar(raw_value, &field, &mut warnings)
                        {
                            let anchor = convert_maestro_params(anchor.trim());
                            if !anchor.is_empty() {
                                warnings.push(format!(
                                    "selector spatial constraint '{}: {}' is only partially supported; imported best-effort",
                                    field, anchor
                                ));
                                if spatial.is_none() {
                                    spatial = Some((op.to_string(), anchor));
                                }
                            }
                        }
                    }
                    _ => {
                        warnings.push(format!(
                            "unsupported selector field '{}' ignored (best-effort)",
                            field
                        ));
                    }
                }
            }

            let mut locators = Vec::new();
            if let Some(v) = &id {
                locators.push(ImportedLocator {
                    kind: "res_id".to_string(),
                    value: v.clone(),
                });
            }
            if let Some(v) = &text {
                locators.push(ImportedLocator {
                    kind: "text".to_string(),
                    value: v.clone(),
                });
            }
            if let Some(v) = &accessibility {
                locators.push(ImportedLocator {
                    kind: "accessibility".to_string(),
                    value: v.clone(),
                });
            }
            if let Some(v) = &point {
                locators.push(ImportedLocator {
                    kind: "point".to_string(),
                    value: v.clone(),
                });
            }

            let selector = if let Some(v) = &id {
                format!("id:{}", v)
            } else if let Some(v) = &text {
                v.clone()
            } else if let Some(v) = &accessibility {
                format!("exact:{}", v)
            } else if let Some(v) = &index {
                let idx = v.trim();
                locators.push(ImportedLocator {
                    kind: "index".to_string(),
                    value: idx.to_string(),
                });
                format!("#{}", idx)
            } else if let Some((op, anchor)) = &spatial {
                let sel = format!("{}:{}", op, anchor);
                locators.push(ImportedLocator {
                    kind: "spatial".to_string(),
                    value: sel.clone(),
                });
                sel
            } else {
                String::new()
            };

            ParsedSelector {
                selector,
                locators,
                warnings,
                point,
            }
        }
    }
}

// ------------------------- import -------------------------

pub fn import_maestro(yaml: &str, name_override: Option<&str>) -> Result<ImportedFlow, String> {
    let lines = preprocess_lines(yaml);
    let (header_lines, step_lines) = split_header_steps(&lines);

    let mut flow = ImportedFlow::default();
    parse_header(&header_lines, &mut flow)?;
    if let Some(name) = name_override {
        flow.name = name.trim().to_string();
    }

    let mut idx = 0usize;
    let mut last_tap_index: Option<usize> = None;
    while idx < step_lines.len() {
        let line = &step_lines[idx];
        if !is_list_item(&line.content) {
            flow.warnings.push(format!(
                "line {}: expected a '- ' Maestro step; ignored",
                line.line_no
            ));
            idx += 1;
            continue;
        }
        let base_indent = line.indent;
        let start = idx;
        idx += 1;
        while idx < step_lines.len() {
            let next = &step_lines[idx];
            if next.indent <= base_indent && is_list_item(&next.content) {
                break;
            }
            if next.indent < base_indent {
                break;
            }
            idx += 1;
        }
        let block = &step_lines[start..idx];
        process_step(&mut flow, &block[0], &block[1..], &mut last_tap_index)?;
    }

    Ok(flow)
}

fn parse_header(header: &[RawLine], flow: &mut ImportedFlow) -> Result<(), String> {
    let mut idx = 0usize;
    while idx < header.len() {
        let line = &header[idx];
        if line.indent != 0 {
            flow.warnings.push(format!(
                "line {}: unexpected indented header line ignored",
                line.line_no
            ));
            idx += 1;
            continue;
        }
        let Some((key, rest)) = split_key_value(&line.content) else {
            flow.warnings.push(format!(
                "line {}: expected 'key: value' in Maestro header; ignored",
                line.line_no
            ));
            idx += 1;
            continue;
        };
        match key.as_str() {
            "appId" => {
                if !rest.trim().is_empty() {
                    match parse_inline_value(&rest)
                        .map_err(|e| format!("line {}: {}", line.line_no, e))?
                    {
                        YamlValue::Scalar(s) => flow.app = s,
                        YamlValue::Null => {}
                        _ => flow.warnings.push(format!(
                            "line {}: appId must be a scalar; ignored",
                            line.line_no
                        )),
                    }
                }
                idx += 1;
            }
            "name" => {
                if !rest.trim().is_empty() {
                    match parse_inline_value(&rest)
                        .map_err(|e| format!("line {}: {}", line.line_no, e))?
                    {
                        YamlValue::Scalar(s) => flow.name = s,
                        YamlValue::Null => {}
                        _ => flow.warnings.push(format!(
                            "line {}: name must be a scalar; ignored",
                            line.line_no
                        )),
                    }
                }
                idx += 1;
            }
            "env" => {
                idx += 1;
                let block_start = idx;
                while idx < header.len() && header[idx].indent > 0 {
                    idx += 1;
                }
                let block = &header[block_start..idx];
                if !rest.trim().is_empty() {
                    let value = parse_inline_value(&rest)
                        .map_err(|e| format!("line {}: {}", line.line_no, e))?;
                    match value {
                        YamlValue::Map(entries) => insert_env_entries(entries, flow),
                        YamlValue::Null => {}
                        _ => flow.warnings.push(format!(
                            "line {}: env must be a map; ignored",
                            line.line_no
                        )),
                    }
                    if !block.is_empty() {
                        flow.warnings.push(format!(
                            "line {}: indented env entries ignored after inline env map",
                            line.line_no
                        ));
                    }
                } else if !block.is_empty() {
                    let value = parse_block_value(block)?;
                    match value {
                        YamlValue::Map(entries) => insert_env_entries(entries, flow),
                        _ => flow.warnings.push(format!(
                            "line {}: env must be a map; ignored",
                            line.line_no
                        )),
                    }
                }
            }
            _ => {
                flow.warnings.push(format!(
                    "line {}: unsupported top-level field '{}' ignored",
                    line.line_no, key
                ));
                idx += 1;
                while idx < header.len() && header[idx].indent > 0 {
                    idx += 1;
                }
            }
        }
    }
    Ok(())
}

fn insert_env_entries(entries: Vec<(String, YamlValue)>, flow: &mut ImportedFlow) {
    for (key, value) in entries {
        let key = key.trim().to_string();
        if key.is_empty() {
            continue;
        }
        match value {
            YamlValue::Scalar(s) => {
                flow.params.insert(key, s);
            }
            YamlValue::Null => {
                flow.params.insert(key, String::new());
            }
            _ => flow.warnings.push(format!(
                "env param '{}' must be a scalar; ignored",
                key
            )),
        }
    }
}

fn parse_step_value(
    line_no: usize,
    rest: &str,
    nested: &[RawLine],
) -> Result<YamlValue, String> {
    if !rest.trim().is_empty() {
        parse_inline_value(rest).map_err(|e| format!("line {}: {}", line_no, e))
    } else if nested.is_empty() {
        Ok(YamlValue::Null)
    } else {
        parse_block_value(nested)
    }
}

fn point_tap_action(point: &str) -> String {
    let trimmed = point.trim();
    if trimmed.contains('%') {
        let cleaned = trimmed
            .split(',')
            .map(|part| part.trim().trim_end_matches('%').trim())
            .collect::<Vec<_>>()
            .join(",");
        format!("tap_pct:{}", cleaned)
    } else {
        format!("tap:{}", trimmed)
    }
}

fn metadata_scalar(
    value: &YamlValue,
    field: &str,
    warnings: &mut Vec<String>,
) -> Option<String> {
    match value {
        YamlValue::Scalar(s) => Some(s.clone()),
        YamlValue::Null => None,
        _ => {
            warnings.push(format!("field '{}' must be a scalar; ignored", field));
            None
        }
    }
}

fn parse_scroll_direction(
    raw: &str,
    warnings: &mut Vec<String>,
    line_no: usize,
) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.contains("up") {
        "up".to_string()
    } else if lower.is_empty() || lower.contains("down") {
        "down".to_string()
    } else {
        warnings.push(format!(
            "line {}: unknown scroll direction '{}'; defaulting to down",
            line_no,
            raw.trim()
        ));
        "down".to_string()
    }
}

fn process_step(
    flow: &mut ImportedFlow,
    first: &RawLine,
    nested: &[RawLine],
    last_tap_index: &mut Option<usize>,
) -> Result<(), String> {
    let line_no = first.line_no;
    let after_dash = first.content.strip_prefix('-').unwrap_or("").trim_start();
    if after_dash.is_empty() {
        flow.warnings.push(format!(
            "line {}: empty Maestro step skipped",
            line_no
        ));
        *last_tap_index = None;
        return Ok(());
    }
    let (command, rest) = match split_key_value(after_dash) {
        Some((key, value)) => (key, value),
        None => (after_dash.trim().to_string(), String::new()),
    };
    let command_lower = command.to_ascii_lowercase();

    match command_lower.as_str() {
        "tapon" => {
            let value = parse_step_value(line_no, &rest, nested)?;
            let parsed = parse_selector_value(&value);
            let mut warnings = parsed.warnings;
            if !parsed.selector.is_empty() {
                if parsed.point.is_some() {
                    warnings.push(format!(
                        "line {}: tapOn point ignored because another selector is present",
                        line_no
                    ));
                }
                flow.steps.push(ImportedStep {
                    action: format!("click:{}", parsed.selector),
                    expect: None,
                    locators: parsed.locators,
                    warnings,
                });
                *last_tap_index = Some(flow.steps.len() - 1);
            } else if let Some(point) = parsed.point {
                flow.steps.push(ImportedStep {
                    action: point_tap_action(&point),
                    expect: None,
                    locators: parsed.locators,
                    warnings,
                });
                *last_tap_index = None;
            } else {
                warnings.push(format!(
                    "line {}: tapOn has no usable selector; step skipped",
                    line_no
                ));
                flow.warnings.extend(warnings);
                *last_tap_index = None;
            }
        }
        "longpresson" => {
            let value = parse_step_value(line_no, &rest, nested)?;
            let parsed = parse_selector_value(&value);
            let mut warnings = parsed.warnings;
            if !parsed.selector.is_empty() {
                if parsed.point.is_some() {
                    warnings.push(format!(
                        "line {}: longPressOn point ignored because another selector is present",
                        line_no
                    ));
                }
                flow.steps.push(ImportedStep {
                    action: format!("long_click:{}", parsed.selector),
                    expect: None,
                    locators: parsed.locators,
                    warnings,
                });
            } else if parsed.point.is_some() {
                warnings.push(format!(
                    "line {}: longPressOn point is not supported by Octodroid; step skipped",
                    line_no
                ));
                flow.warnings.extend(warnings);
            } else {
                warnings.push(format!(
                    "line {}: longPressOn has no usable selector; step skipped",
                    line_no
                ));
                flow.warnings.extend(warnings);
            }
            *last_tap_index = None;
        }
        "inputtext" => {
            let value = parse_step_value(line_no, &rest, nested)?;
            let mut warnings = Vec::new();
            let raw_text = match value {
                YamlValue::Scalar(s) => Some(s),
                YamlValue::Map(entries) => {
                    let mut found = None;
                    for (key, val) in entries {
                        if key.eq_ignore_ascii_case("text") {
                            match val {
                                YamlValue::Scalar(s) => found = Some(s),
                                _ => warnings.push(format!(
                                    "line {}: inputText.text must be a scalar; ignored",
                                    line_no
                                )),
                            }
                        } else {
                            warnings.push(format!(
                                "line {}: inputText option '{}' ignored",
                                line_no, key
                            ));
                        }
                    }
                    found
                }
                YamlValue::Null => None,
                _ => {
                    warnings.push(format!(
                        "line {}: inputText value must be a string or map; ignored",
                        line_no
                    ));
                    None
                }
            };
            let Some(raw_text) = raw_text else {
                warnings.push(format!(
                    "line {}: inputText is missing text; step skipped",
                    line_no
                ));
                flow.warnings.extend(warnings);
                *last_tap_index = None;
                return Ok(());
            };
            let text = convert_maestro_params(&raw_text);
            let mut merged = false;
            if let Some(idx) = *last_tap_index {
                if let Some(prev) = flow.steps.get_mut(idx) {
                    if let Some(selector) = prev.action.strip_prefix("click:").map(|s| s.to_string())
                    {
                        prev.action = format!("fill:{}={}", fill_selector_for(&selector), text);
                        prev.warnings.extend(std::mem::take(&mut warnings));
                        merged = true;
                    }
                }
            }
            if !merged {
                warnings.push(format!(
                    "line {}: inputText has no immediately preceding tapOn; step skipped",
                    line_no
                ));
                flow.warnings.extend(warnings);
            }
            *last_tap_index = None;
        }
        "erasetext" => {
            flow.warnings.push(format!(
                "line {}: eraseText is not supported by Octodroid; step skipped",
                line_no
            ));
            *last_tap_index = None;
        }
        "assertvisible" => {
            let value = parse_step_value(line_no, &rest, nested)?;
            let parsed = parse_selector_value(&value);
            let mut warnings = parsed.warnings;
            if parsed.selector.is_empty() {
                warnings.push(format!(
                    "line {}: assertVisible has no usable selector; step skipped",
                    line_no
                ));
                flow.warnings.extend(warnings);
            } else {
                let expect = format!("visible:{}", parsed.selector);
                flow.steps.push(ImportedStep {
                    action: format!("wait_for:{}", parsed.selector),
                    expect: Some(expect),
                    locators: parsed.locators,
                    warnings,
                });
            }
            *last_tap_index = None;
        }
        "assertnotvisible" => {
            let value = parse_step_value(line_no, &rest, nested)?;
            let parsed = parse_selector_value(&value);
            let mut warnings = parsed.warnings;
            if parsed.selector.is_empty() {
                warnings.push(format!(
                    "line {}: assertNotVisible has no usable selector; step skipped",
                    line_no
                ));
                flow.warnings.extend(warnings);
            } else {
                let expect = format!("gone:{}", parsed.selector);
                flow.steps.push(ImportedStep {
                    action: format!("wait_gone:{}", parsed.selector),
                    expect: Some(expect),
                    locators: parsed.locators,
                    warnings,
                });
            }
            *last_tap_index = None;
        }
        "launchapp" => {
            let value = parse_step_value(line_no, &rest, nested)?;
            let mut warnings = Vec::new();
            let mut app = flow.app.clone();
            match value {
                YamlValue::Null => {}
                YamlValue::Scalar(s) => {
                    let app_id = convert_maestro_params(s.trim());
                    if !app_id.is_empty() {
                        app = app_id;
                    }
                }
                YamlValue::Map(entries) => {
                    let mut app_id = None;
                    for (key, val) in entries {
                        if key.eq_ignore_ascii_case("appId") {
                            if let Some(s) = metadata_scalar(&val, &key, &mut warnings) {
                                let converted = convert_maestro_params(s.trim());
                                if !converted.is_empty() {
                                    app_id = Some(converted);
                                }
                            }
                        } else {
                            warnings.push(format!(
                                "line {}: launchApp option '{}' ignored",
                                line_no, key
                            ));
                        }
                    }
                    if let Some(app_id) = app_id {
                        app = app_id;
                    }
                }
                YamlValue::List(_) => warnings.push(format!(
                    "line {}: launchApp value must be a string or map; ignored",
                    line_no
                )),
            }
            if app.trim().is_empty() {
                warnings.push(format!(
                    "line {}: launchApp has no appId and the flow has no appId",
                    line_no
                ));
            }
            flow.steps.push(ImportedStep {
                action: format!("launch:{}", app.trim()),
                expect: None,
                locators: Vec::new(),
                warnings,
            });
            *last_tap_index = None;
        }
        "stopapp" => {
            flow.warnings.push(format!(
                "line {}: stopApp is not supported by Octodroid; step skipped",
                line_no
            ));
            *last_tap_index = None;
        }
        "back" => {
            let mut warnings = Vec::new();
            if !rest.trim().is_empty() || !nested.is_empty() {
                warnings.push(format!(
                    "line {}: back arguments ignored",
                    line_no
                ));
            }
            flow.steps.push(ImportedStep {
                action: "back".to_string(),
                expect: None,
                locators: Vec::new(),
                warnings,
            });
            *last_tap_index = None;
        }
        "presskey" => {
            let value = parse_step_value(line_no, &rest, nested)?;
            let mut warnings = Vec::new();
            let key = match value {
                YamlValue::Scalar(s) => Some(s),
                YamlValue::Map(entries) => {
                    let mut found = None;
                    for (k, v) in entries {
                        if k.eq_ignore_ascii_case("key") {
                            if let Some(s) = metadata_scalar(&v, &k, &mut warnings) {
                                found = Some(s);
                            }
                        } else {
                            warnings.push(format!(
                                "line {}: pressKey option '{}' ignored",
                                line_no, k
                            ));
                        }
                    }
                    found
                }
                YamlValue::Null => None,
                _ => {
                    warnings.push(format!(
                        "line {}: pressKey value must be a string; ignored",
                        line_no
                    ));
                    None
                }
            };
            let Some(key) = key else {
                warnings.push(format!(
                    "line {}: pressKey is missing a key; step skipped",
                    line_no
                ));
                flow.warnings.extend(warnings);
                *last_tap_index = None;
                return Ok(());
            };
            let normalized = key.trim().to_ascii_lowercase();
            let action = match normalized.as_str() {
                "back" => Some("back"),
                "home" => Some("home"),
                "enter" | "return" => Some("press_enter"),
                "app_switch" | "recents" | "overview" => Some("recents"),
                _ => None,
            };
            if let Some(action) = action {
                flow.steps.push(ImportedStep {
                    action: action.to_string(),
                    expect: None,
                    locators: Vec::new(),
                    warnings,
                });
            } else {
                warnings.push(format!(
                    "line {}: pressKey '{}' is not supported; step skipped",
                    line_no,
                    key.trim()
                ));
                flow.warnings.extend(warnings);
            }
            *last_tap_index = None;
        }
        "scroll" => {
            let value = parse_step_value(line_no, &rest, nested)?;
            let mut warnings = Vec::new();
            let direction = match value {
                YamlValue::Null => "down".to_string(),
                YamlValue::Scalar(s) => parse_scroll_direction(&s, &mut warnings, line_no),
                YamlValue::Map(entries) => {
                    let mut direction = None;
                    for (k, v) in entries {
                        if k.eq_ignore_ascii_case("direction") {
                            match v {
                                YamlValue::Scalar(s) => {
                                    direction = Some(parse_scroll_direction(
                                        &s,
                                        &mut warnings,
                                        line_no,
                                    ));
                                }
                                _ => warnings.push(format!(
                                    "line {}: scroll direction must be a scalar; ignored",
                                    line_no
                                )),
                            }
                        } else {
                            warnings.push(format!(
                                "line {}: scroll option '{}' ignored",
                                line_no, k
                            ));
                        }
                    }
                    direction.unwrap_or_else(|| "down".to_string())
                }
                YamlValue::List(_) => {
                    warnings.push(format!(
                        "line {}: scroll value must be a string or map; defaulting to down",
                        line_no
                    ));
                    "down".to_string()
                }
            };
            flow.steps.push(ImportedStep {
                action: format!("scroll:{}", direction),
                expect: None,
                locators: Vec::new(),
                warnings,
            });
            *last_tap_index = None;
        }
        "scrolluntilvisible" => {
            let value = parse_step_value(line_no, &rest, nested)?;
            let mut warnings = Vec::new();
            let mut element: Option<YamlValue> = None;
            match &value {
                YamlValue::Null => {}
                YamlValue::Scalar(_) => {
                    element = Some(value.clone());
                }
                YamlValue::Map(entries) => {
                    for (k, v) in entries {
                        let k_lower = k.to_ascii_lowercase();
                        match k_lower.as_str() {
                            "element" => {
                                element = Some(v.clone());
                            }
                            "direction" => {
                                if let Some(s) = metadata_scalar(v, k, &mut warnings) {
                                    let dir = s.trim().to_ascii_lowercase();
                                    if dir.contains("up") {
                                        warnings.push(format!(
                                            "line {}: scrollUntilVisible direction '{}' ignored; Octodroid scrolls down",
                                            line_no,
                                            s.trim()
                                        ));
                                    }
                                }
                            }
                            "timeout" | "speed" | "centerelement" | "visibilitypercentage"
                            | "waittosettletimeoutms" => {}
                            _ => warnings.push(format!(
                                "line {}: scrollUntilVisible option '{}' ignored",
                                line_no, k
                            )),
                        }
                    }
                }
                YamlValue::List(_) => warnings.push(format!(
                    "line {}: scrollUntilVisible value must be a string or map; ignored",
                    line_no
                )),
            }
            if let Some(element_value) = element {
                let parsed = parse_selector_value(&element_value);
                warnings.extend(parsed.warnings);
                if !parsed.selector.is_empty() {
                    flow.steps.push(ImportedStep {
                        action: format!("scroll_to:{}", parsed.selector),
                        expect: None,
                        locators: parsed.locators,
                        warnings,
                    });
                } else {
                    warnings.push(format!(
                        "line {}: scrollUntilVisible element has no usable selector; step skipped",
                        line_no
                    ));
                    flow.warnings.extend(warnings);
                }
            } else {
                warnings.push(format!(
                    "line {}: scrollUntilVisible is missing element; step skipped",
                    line_no
                ));
                flow.warnings.extend(warnings);
            }
            *last_tap_index = None;
        }
        "extendedwaituntil" => {
            let value = parse_step_value(line_no, &rest, nested)?;
            let mut base_warnings = Vec::new();
            let mut visible: Option<YamlValue> = None;
            let mut not_visible: Option<YamlValue> = None;
            match &value {
                YamlValue::Map(entries) => {
                    for (k, v) in entries {
                        let k_lower = k.to_ascii_lowercase();
                        match k_lower.as_str() {
                            "visible" => visible = Some(v.clone()),
                            "notvisible" => not_visible = Some(v.clone()),
                            "timeout" => {}
                            "optional" => {
                                if let Some(s) = metadata_scalar(v, k, &mut base_warnings) {
                                    base_warnings.push(format!(
                                        "line {}: extendedWaitUntil option 'optional: {}' ignored (best-effort)",
                                        line_no,
                                        s.trim()
                                    ));
                                }
                            }
                            _ => base_warnings.push(format!(
                                "line {}: extendedWaitUntil option '{}' ignored",
                                line_no, k
                            )),
                        }
                    }
                }
                YamlValue::Null => {}
                _ => base_warnings.push(format!(
                    "line {}: extendedWaitUntil value must be a map; ignored",
                    line_no
                )),
            }
            if visible.is_none() && not_visible.is_none() {
                base_warnings.push(format!(
                    "line {}: extendedWaitUntil has neither visible nor notVisible; step skipped",
                    line_no
                ));
                flow.warnings.extend(base_warnings);
                *last_tap_index = None;
                return Ok(());
            }
            if visible.is_some() && not_visible.is_some() {
                base_warnings.push(format!(
                    "line {}: extendedWaitUntil has both visible and notVisible; emitting both waits",
                    line_no
                ));
            }
            let mut emitted_any = false;
            if let Some(visible_value) = visible {
                let parsed = parse_selector_value(&visible_value);
                let mut warnings = base_warnings.clone();
                warnings.extend(parsed.warnings);
                if parsed.selector.is_empty() {
                    warnings.push(format!(
                        "line {}: extendedWaitUntil visible has no usable selector; condition skipped",
                        line_no
                    ));
                    flow.warnings.extend(warnings);
                } else {
                    let expect = format!("visible:{}", parsed.selector);
                    flow.steps.push(ImportedStep {
                        action: format!("wait_for:{}", parsed.selector),
                        expect: Some(expect),
                        locators: parsed.locators,
                        warnings,
                    });
                    emitted_any = true;
                }
            }
            if let Some(not_visible_value) = not_visible {
                let parsed = parse_selector_value(&not_visible_value);
                let mut warnings = base_warnings.clone();
                warnings.extend(parsed.warnings);
                if parsed.selector.is_empty() {
                    warnings.push(format!(
                        "line {}: extendedWaitUntil notVisible has no usable selector; condition skipped",
                        line_no
                    ));
                    flow.warnings.extend(warnings);
                } else {
                    let expect = format!("gone:{}", parsed.selector);
                    flow.steps.push(ImportedStep {
                        action: format!("wait_gone:{}", parsed.selector),
                        expect: Some(expect),
                        locators: parsed.locators,
                        warnings,
                    });
                    emitted_any = true;
                }
            }
            if emitted_any {
                *last_tap_index = None;
            } else {
                *last_tap_index = None;
            }
        }
        "hidekeyboard" => {
            let mut warnings = Vec::new();
            if !rest.trim().is_empty() || !nested.is_empty() {
                warnings.push(format!("line {}: hideKeyboard arguments ignored", line_no));
            }
            flow.steps.push(ImportedStep {
                action: "hide_keyboard".to_string(),
                expect: None,
                locators: Vec::new(),
                warnings,
            });
            *last_tap_index = None;
        }
        "waitforanimationtoend" => {
            let value = parse_step_value(line_no, &rest, nested)?;
            let mut warnings = Vec::new();
            match value {
                YamlValue::Null | YamlValue::Scalar(_) => {}
                YamlValue::Map(entries) => {
                    for (k, _v) in entries {
                        if !k.eq_ignore_ascii_case("timeout") {
                            warnings.push(format!(
                                "line {}: waitForAnimationToEnd option '{}' ignored",
                                line_no, k
                            ));
                        }
                    }
                }
                YamlValue::List(_) => warnings.push(format!(
                    "line {}: waitForAnimationToEnd value must be a map; ignored",
                    line_no
                )),
            }
            flow.steps.push(ImportedStep {
                action: "wait".to_string(),
                expect: None,
                locators: Vec::new(),
                warnings,
            });
            *last_tap_index = None;
        }
        "doubletapon" => {
            let value = parse_step_value(line_no, &rest, nested)?;
            let parsed = parse_selector_value(&value);
            let mut warnings = parsed.warnings;
            warnings.push(format!(
                "line {}: doubleTapOn emitted as two taps",
                line_no
            ));
            if !parsed.selector.is_empty() {
                let action = format!("click:{}", parsed.selector);
                for _ in 0..2 {
                    flow.steps.push(ImportedStep {
                        action: action.clone(),
                        expect: None,
                        locators: parsed.locators.clone(),
                        warnings: warnings.clone(),
                    });
                }
            } else if let Some(point) = parsed.point {
                let action = point_tap_action(&point);
                for _ in 0..2 {
                    flow.steps.push(ImportedStep {
                        action: action.clone(),
                        expect: None,
                        locators: Vec::new(),
                        warnings: warnings.clone(),
                    });
                }
            } else {
                warnings.push(format!(
                    "line {}: doubleTapOn has no usable selector; step skipped",
                    line_no
                ));
                flow.warnings.extend(warnings);
            }
            *last_tap_index = None;
        }
        "swipe" => {
            let value = parse_step_value(line_no, &rest, nested)?;
            let mut warnings = Vec::new();
            let mut emitted: Option<String> = None;
            match value {
                YamlValue::Scalar(s) => {
                    let t = s.trim().to_ascii_lowercase();
                    let coords = match t.as_str() {
                        "up" => Some("50,75;50,25"),
                        "down" => Some("50,25;50,75"),
                        "left" => Some("75,50;25,50"),
                        "right" => Some("25,50;75,50"),
                        _ => None,
                    };
                    if let Some(c) = coords {
                        emitted = Some(format!("drag_pct:{c}"));
                    } else {
                        warnings.push(format!(
                            "line {}: swipe value '{}' is not a direction; step skipped",
                            line_no,
                            s.trim()
                        ));
                    }
                }
                YamlValue::Map(entries) => {
                    let mut direction: Option<String> = None;
                    let mut start: Option<String> = None;
                    let mut end: Option<String> = None;
                    let mut duration: Option<u64> = None;
                    for (k, v) in entries {
                        let lower = k.to_ascii_lowercase();
                        match lower.as_str() {
                            "direction" => {
                                if let Some(s) = metadata_scalar(&v, &k, &mut warnings) {
                                    direction = Some(s.trim().to_ascii_lowercase());
                                }
                            }
                            "start" => {
                                if let Some(s) = metadata_scalar(&v, &k, &mut warnings) {
                                    start = Some(convert_maestro_params(s.trim()));
                                }
                            }
                            "end" => {
                                if let Some(s) = metadata_scalar(&v, &k, &mut warnings) {
                                    end = Some(convert_maestro_params(s.trim()));
                                }
                            }
                            "duration" => {
                                if let Some(s) = metadata_scalar(&v, &k, &mut warnings) {
                                    duration = s.trim().parse::<u64>().ok();
                                }
                            }
                            "from" => warnings.push(format!(
                                "line {}: swipe on element ('from') is not supported; step skipped",
                                line_no
                            )),
                            _ => {}
                        }
                    }
                    let suffix = duration
                        .filter(|d| *d > 0)
                        .map(|d| format!("@{d}"))
                        .unwrap_or_default();
                    if let (Some(s), Some(e)) = (start, end) {
                        let is_pct = s.contains('%') || e.contains('%');
                        let clean = |raw: &str| {
                            raw.split(',')
                                .map(|p| p.trim().trim_end_matches('%').trim().to_string())
                                .collect::<Vec<_>>()
                                .join(",")
                        };
                        let verb = if is_pct { "drag_pct" } else { "drag" };
                        emitted = Some(format!("{verb}:{};{}{suffix}", clean(&s), clean(&e)));
                    } else if let Some(dir) = direction.as_deref() {
                        let coords = match dir {
                            "up" => Some("50,75;50,25"),
                            "down" => Some("50,25;50,75"),
                            "left" => Some("75,50;25,50"),
                            "right" => Some("25,50;75,50"),
                            _ => None,
                        };
                        if let Some(c) = coords {
                            emitted = Some(format!("drag_pct:{c}{suffix}"));
                        } else {
                            warnings.push(format!(
                                "line {}: unknown swipe direction '{}'; step skipped",
                                line_no, dir
                            ));
                        }
                    } else {
                        warnings.push(format!(
                            "line {}: swipe requires direction or start/end; step skipped",
                            line_no
                        ));
                    }
                }
                _ => warnings.push(format!(
                    "line {}: swipe value must be a string or map; step skipped",
                    line_no
                )),
            }
            if let Some(action) = emitted {
                flow.steps.push(ImportedStep {
                    action,
                    expect: None,
                    locators: Vec::new(),
                    warnings,
                });
            } else {
                flow.warnings.extend(warnings);
            }
            *last_tap_index = None;
        }
        "killapp" | "clearstate" => {
            flow.warnings.push(format!(
                "line {}: {} is not supported by Octodroid; step skipped",
                line_no, command
            ));
            *last_tap_index = None;
        }
        "asserttrue" | "evalscript" => {
            flow.warnings.push(format!(
                "line {}: {} requires JavaScript evaluation and is not supported; step skipped",
                line_no, command
            ));
            *last_tap_index = None;
        }
        "takescreenshot" => {
            flow.warnings.push(format!(
                "line {}: takeScreenshot is not supported by Octodroid; step skipped",
                line_no
            ));
            *last_tap_index = None;
        }
        "openlink" => {
            let value = parse_step_value(line_no, &rest, nested)?;
            let mut warnings = Vec::new();
            match value {
                YamlValue::Scalar(s) => {
                    let url = convert_maestro_params(s.trim());
                    if url.is_empty() {
                        warnings.push(format!(
                            "line {}: openLink is missing a URL; step skipped",
                            line_no
                        ));
                        flow.warnings.extend(warnings);
                    } else {
                        flow.steps.push(ImportedStep {
                            action: format!("open_url:{}", url),
                            expect: None,
                            locators: Vec::new(),
                            warnings,
                        });
                    }
                }
                _ => {
                    warnings.push(format!(
                        "line {}: openLink value must be a string; step skipped",
                        line_no
                    ));
                    flow.warnings.extend(warnings);
                }
            }
            *last_tap_index = None;
        }
        _ => {
            flow.warnings.push(format!(
                "line {}: unsupported Maestro command '{}' skipped",
                line_no, command
            ));
            *last_tap_index = None;
        }
    }
    Ok(())
}

// ------------------------- export -------------------------

#[derive(Debug, Default)]
struct ExportSelectorFields {
    id: Option<String>,
    text: Option<String>,
    accessibility: Option<String>,
    point: Option<String>,
}

impl ExportSelectorFields {
    fn has_any(&self) -> bool {
        self.id.is_some()
            || self.text.is_some()
            || self.accessibility.is_some()
            || self.point.is_some()
    }

    fn only_text(&self) -> bool {
        self.text.is_some()
            && self.id.is_none()
            && self.accessibility.is_none()
            && self.point.is_none()
    }
}

fn export_selector_fields(selector: &str, locators: &[ImportedLocator]) -> ExportSelectorFields {
    let mut fields = ExportSelectorFields::default();
    let selector_trimmed = selector.trim();
    for locator in locators {
        let value = locator.value.trim();
        if value.is_empty() {
            continue;
        }
        match locator.kind.as_str() {
            "res_id" => {
                if fields.id.is_none() {
                    fields.id = Some(strip_id_selector_prefix(value));
                }
            }
            "text" => {
                if fields.text.is_none() {
                    let stripped = strip_role_selector_prefix(value);
                    let normalized = if stripped != value
                        && selector_trimmed.eq_ignore_ascii_case(value)
                    {
                        stripped
                    } else {
                        value.to_string()
                    };
                    fields.text = Some(normalized);
                }
            }
            "accessibility" => {
                if fields.accessibility.is_none() {
                    fields.accessibility = Some(value.to_string());
                }
            }
            "point" => {
                if fields.point.is_none() {
                    fields.point = Some(value.to_string());
                }
            }
            _ => {}
        }
    }
    if !fields.has_any() && !selector_trimmed.is_empty() {
        if let Some(rest) = strip_prefix_ci(selector_trimmed, "id:") {
            if !rest.trim().is_empty() {
                fields.id = Some(rest.trim().to_string());
            }
        } else if let Some(rest) = strip_prefix_ci(selector_trimmed, "point:") {
            if !rest.trim().is_empty() {
                fields.point = Some(rest.trim().to_string());
            }
        } else if let Some((role, query)) = selector_trimmed.split_once(':') {
            let role_lower = role.trim().to_ascii_lowercase();
            if matches!(
                role_lower.as_str(),
                "btn" | "button" | "edit" | "input" | "text" | "exact"
            ) {
                fields.text = Some(query.trim().to_string());
            } else {
                fields.text = Some(selector_trimmed.to_string());
            }
        } else {
            fields.text = Some(selector_trimmed.to_string());
        }
    }
    fields.id = fields.id.filter(|s| !s.is_empty());
    fields.text = fields.text.filter(|s| !s.is_empty());
    fields.accessibility = fields.accessibility.filter(|s| !s.is_empty());
    fields.point = fields.point.filter(|s| !s.is_empty());
    fields
}

fn emit_selector_command(
    lines: &mut Vec<String>,
    command: &str,
    selector: &str,
    locators: &[ImportedLocator],
) {
    let fields = export_selector_fields(selector, locators);
    if !fields.has_any() {
        if !selector.trim().is_empty() {
            lines.push(format!(
                "- {}: {}",
                command,
                yaml_quote(&to_maestro_params(selector.trim()))
            ));
        } else {
            lines.push(format!("# skipped empty {} step", command));
        }
        return;
    }
    if fields.only_text() {
        lines.push(format!(
            "- {}: {}",
            command,
            yaml_quote(&to_maestro_params(fields.text.as_deref().unwrap_or("")))
        ));
        return;
    }
    lines.push(format!("- {}:", command));
    if let Some(v) = fields.id.as_deref() {
        lines.push(format!("    id: {}", yaml_quote(&to_maestro_params(v))));
    }
    if let Some(v) = fields.text.as_deref() {
        lines.push(format!("    text: {}", yaml_quote(&to_maestro_params(v))));
    }
    if let Some(v) = fields.accessibility.as_deref() {
        lines.push(format!(
            "    accessibility: {}",
            yaml_quote(&to_maestro_params(v))
        ));
    }
    if let Some(v) = fields.point.as_deref() {
        lines.push(format!(
            "    point: {}",
            yaml_quote(&to_maestro_params(v))
        ));
    }
}

fn emit_selector_field(
    lines: &mut Vec<String>,
    indent: &str,
    key: &str,
    selector: &str,
    locators: &[ImportedLocator],
) {
    let fields = export_selector_fields(selector, locators);
    if !fields.has_any() {
        if !selector.trim().is_empty() {
            lines.push(format!(
                "{}{}: {}",
                indent,
                key,
                yaml_quote(&to_maestro_params(selector.trim()))
            ));
        } else {
            lines.push(format!("{}# skipped empty {}", indent, key));
        }
        return;
    }
    if fields.only_text() {
        lines.push(format!(
            "{}{}: {}",
            indent,
            key,
            yaml_quote(&to_maestro_params(fields.text.as_deref().unwrap_or("")))
        ));
        return;
    }
    lines.push(format!("{}{}:", indent, key));
    let inner_indent = format!("{}  ", indent);
    if let Some(v) = fields.id.as_deref() {
        lines.push(format!(
            "{}id: {}",
            inner_indent,
            yaml_quote(&to_maestro_params(v))
        ));
    }
    if let Some(v) = fields.text.as_deref() {
        lines.push(format!(
            "{}text: {}",
            inner_indent,
            yaml_quote(&to_maestro_params(v))
        ));
    }
    if let Some(v) = fields.accessibility.as_deref() {
        lines.push(format!(
            "{}accessibility: {}",
            inner_indent,
            yaml_quote(&to_maestro_params(v))
        ));
    }
    if let Some(v) = fields.point.as_deref() {
        lines.push(format!(
            "{}point: {}",
            inner_indent,
            yaml_quote(&to_maestro_params(v))
        ));
    }
}

fn coords_to_percent(coords: &str) -> String {
    let parts: Vec<&str> = coords.split(',').map(|part| part.trim()).collect();
    if parts.len() == 2 {
        format!(
            "{}%,{}%",
            parts[0].trim_end_matches('%'),
            parts[1].trim_end_matches('%')
        )
    } else {
        coords.trim().to_string()
    }
}

fn is_plain_yaml_key(key: &str) -> bool {
    let mut chars = key.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
}

pub fn export_maestro_flow(flow: &ImportedFlow) -> String {
    let mut lines = Vec::new();
    lines.push(format!("appId: {}", yaml_quote(&flow.app)));
    lines.push(format!("name: {}", yaml_quote(&flow.name)));
    if !flow.params.is_empty() {
        lines.push("env:".to_string());
        for (key, value) in &flow.params {
            let rendered_key = if is_plain_yaml_key(key) {
                key.clone()
            } else {
                yaml_quote(key)
            };
            lines.push(format!("  {}: {}", rendered_key, yaml_quote(value)));
        }
    }
    lines.push("---".to_string());

    for step in &flow.steps {
        let raw = step.action.trim();
        if raw.is_empty() {
            continue;
        }
        let lower = raw.to_ascii_lowercase();
        if lower.starts_with("click:") {
            let selector = raw[6..].trim();
            emit_selector_command(&mut lines, "tapOn", selector, &step.locators);
        } else if lower.starts_with("long_click:") {
            let selector = raw[11..].trim();
            emit_selector_command(&mut lines, "longPressOn", selector, &step.locators);
        } else if lower.starts_with("fill:") {
            let rest = raw[5..].trim();
            if let Some((selector, value)) = rest.split_once('=') {
                emit_selector_command(&mut lines, "tapOn", selector.trim(), &step.locators);
                lines.push(format!(
                    "- inputText: {}",
                    yaml_quote(&to_maestro_params(value))
                ));
            } else {
                lines.push(format!(
                    "# unsupported fill step for Maestro: {}",
                    to_maestro_params(raw)
                ));
            }
        } else if lower.starts_with("wait_for:") || lower.starts_with("wait_text:") {
            let prefix_len = if lower.starts_with("wait_for:") { 9 } else { 10 };
            let selector = raw[prefix_len..].trim();
            emit_selector_command(&mut lines, "assertVisible", selector, &step.locators);
        } else if lower.starts_with("assert_visible:") {
            let selector = raw[15..].trim();
            emit_selector_command(&mut lines, "assertVisible", selector, &step.locators);
        } else if lower.starts_with("wait_gone:") || lower.starts_with("assert_gone:") {
            let prefix_len = if lower.starts_with("wait_gone:") { 10 } else { 13 };
            let selector = raw[prefix_len..].trim();
            lines.push("- extendedWaitUntil:".to_string());
            emit_selector_field(
                &mut lines,
                "    ",
                "notVisible",
                selector,
                &step.locators,
            );
            lines.push("    timeout: 5000".to_string());
        } else if lower.starts_with("scroll_to:") {
            let selector = raw[10..].trim();
            lines.push("- scrollUntilVisible:".to_string());
            emit_selector_field(&mut lines, "    ", "element", selector, &step.locators);
            lines.push("    direction: DOWN".to_string());
        } else if lower.starts_with("launch:") {
            let app = raw[7..].trim();
            lines.push("- launchApp:".to_string());
            lines.push(format!(
                "    appId: {}",
                yaml_quote(&to_maestro_params(app))
            ));
        } else if lower.starts_with("open_url:") {
            let url = raw[9..].trim();
            lines.push(format!(
                "- openLink: {}",
                yaml_quote(&to_maestro_params(url))
            ));
        } else if lower == "back" {
            lines.push("- back".to_string());
        } else if lower == "home" {
            lines.push("- pressKey: Home".to_string());
        } else if lower == "press_enter" {
            lines.push("- pressKey: Enter".to_string());
        } else if lower == "scroll" || lower.starts_with("scroll:") {
            if lower.contains("up") {
                lines.push("- scroll:".to_string());
                lines.push("    direction: UP".to_string());
            } else {
                lines.push("- scroll".to_string());
            }
        } else if lower.starts_with("tap_pct:") {
            let coords = raw[8..].trim();
            let point = step
                .locators
                .iter()
                .find(|l| l.kind == "point")
                .map(|l| l.value.clone())
                .unwrap_or_else(|| coords_to_percent(coords));
            lines.push("- tapOn:".to_string());
            lines.push(format!(
                "    point: {}",
                yaml_quote(&to_maestro_params(&point))
            ));
        } else if lower.starts_with("tap:") {
            let coords = raw[4..].trim();
            let point = step
                .locators
                .iter()
                .find(|l| l.kind == "point")
                .map(|l| l.value.clone())
                .unwrap_or_else(|| coords.to_string());
            lines.push("- tapOn:".to_string());
            lines.push(format!(
                "    point: {}",
                yaml_quote(&to_maestro_params(&point))
            ));
        } else {
            lines.push(format!(
                "# unsupported step for Maestro: {}",
                to_maestro_params(raw)
            ));
        }
    }
    lines.join("\n") + "\n"
}

// ------------------------- tests -------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_multi_step_maestro_flow() {
        let yaml = r#"
appId: "com.example.shop"
name: "Checkout Flow"
env:
  email: "buyer@example.com"
  item: "Blue Shirt"
  note: '${literal}'
---
# search and login
- tapOn: "Search"
- tapOn:
    id: "com.example.shop:id/search_button"
- inputText: "${item}"
- assertVisible: "Results"
- launchApp:
    appId: "com.example.shop"
- back
- extendedWaitUntil:
    visible: "Ready"
    timeout: 5000
"#;
        let flow = import_maestro(yaml, None).unwrap();
        assert_eq!(flow.app, "com.example.shop");
        assert_eq!(flow.name, "Checkout Flow");
        assert_eq!(
            flow.params.get("email").map(String::as_str),
            Some("buyer@example.com")
        );
        assert_eq!(flow.params.get("item").map(String::as_str), Some("Blue Shirt"));
        assert_eq!(flow.params.get("note").map(String::as_str), Some("${literal}"));
        assert!(flow.warnings.is_empty(), "{:?}", flow.warnings);

        let actions: Vec<&str> = flow.steps.iter().map(|s| s.action.as_str()).collect();
        assert_eq!(
            actions,
            vec![
                "click:Search",
                "fill:id:com.example.shop:id/search_button=$item",
                "wait_for:Results",
                "launch:com.example.shop",
                "back",
                "wait_for:Ready",
            ]
        );

        // tapOn text locator
        assert_eq!(
            flow.steps[0].locators,
            vec![ImportedLocator {
                kind: "text".into(),
                value: "Search".into()
            }]
        );
        // tapOn id locator survives the inputText merge
        assert_eq!(
            flow.steps[1].locators,
            vec![ImportedLocator {
                kind: "res_id".into(),
                value: "com.example.shop:id/search_button".into()
            }]
        );
        assert_eq!(
            flow.steps[2].expect.as_deref(),
            Some("visible:Results")
        );
        assert_eq!(
            flow.steps[2].locators,
            vec![ImportedLocator {
                kind: "text".into(),
                value: "Results".into()
            }]
        );
        assert_eq!(flow.steps[3].locators, vec![]);
        assert_eq!(
            flow.steps[5].expect.as_deref(),
            Some("visible:Ready")
        );
        assert!(flow.steps.iter().all(|s| s.warnings.is_empty()));
    }

    #[test]
    fn supports_compact_maps_and_name_override() {
        let yaml = r#"
appId: com.app
name: Original
---
- tapOn: { text: "Login", id: "login_btn" }
- tapOn: { text: "${label}" }
- inputText: { text: "${email}" }
- assertVisible: { id: "welcome", text: "Welcome" }
"#;
        let flow = import_maestro(yaml, Some("  Override Name  ")).unwrap();
        assert_eq!(flow.name, "Override Name");
        assert_eq!(flow.app, "com.app");
        assert!(flow.warnings.is_empty(), "{:?}", flow.warnings);
        assert_eq!(
            flow.steps[0].action,
            "click:id:login_btn"
        );
        assert_eq!(
            flow.steps[0].locators,
            vec![
                ImportedLocator {
                    kind: "res_id".into(),
                    value: "login_btn".into()
                },
                ImportedLocator {
                    kind: "text".into(),
                    value: "Login".into()
                },
            ]
        );
        assert_eq!(flow.steps[1].action, "fill:edit:$label=$email");
        assert_eq!(flow.steps[2].action, "wait_for:id:welcome");
        assert_eq!(flow.steps[2].expect.as_deref(), Some("visible:id:welcome"));
        assert_eq!(
            flow.steps[2].locators,
            vec![
                ImportedLocator {
                    kind: "res_id".into(),
                    value: "welcome".into()
                },
                ImportedLocator {
                    kind: "text".into(),
                    value: "Welcome".into()
                },
            ]
        );
    }

    #[test]
    fn merges_input_text_only_with_immediately_preceding_click_and_warns_otherwise() {
        let yaml = r#"
appId: com.app
name: Form
---
- inputText: "orphan"
- tapOn: "Email"
- inputText: "me@example.com"
- assertVisible: "Inbox"
- inputText: "not-merged"
- tapOn: { text: "Search", enabled: false }
- inputText:
    text: "shoes"
"#;
        let flow = import_maestro(yaml, None).unwrap();
        let actions: Vec<&str> = flow.steps.iter().map(|s| s.action.as_str()).collect();
        assert_eq!(
            actions,
            vec![
                "fill:edit:Email=me@example.com",
                "wait_for:Inbox",
                "fill:edit:Search=shoes",
            ]
        );
        assert!(flow
            .warnings
            .iter()
            .any(|w| w.contains("inputText") && w.contains("preceding")));
        // The assertVisible broke adjacency, so the following inputText was skipped.
        assert!(flow
            .warnings
            .iter()
            .filter(|w| w.contains("inputText"))
            .count()
            >= 2);
        // The merged warning from the tapOn survives on the step.
        assert!(flow.steps[2]
            .warnings
            .iter()
            .any(|w| w.contains("enabled: false")));
    }

    #[test]
    fn unsupported_commands_and_options_warn_and_never_panic() {
        let yaml = r#"
appId: com.app
name: Unsupported
unknownTopLevel: true
---
- stopApp
- takeScreenshot: "shot"
- eraseText: 4
- runFlow:
    file: other.yaml
- repeat:
    times: 2
    commands:
      - tapOn: "Loop"
- evalScript: "console.log(1)"
- includeTags: [smoke]
- tapOn:
    text: "Email"
    enabled: false
    below: "Password"
    index: 1
- pressKey: VolumeUp
- tapOn: ""
"#;
        let flow = import_maestro(yaml, None).unwrap();
        let all_warnings: Vec<&str> = flow
            .warnings
            .iter()
            .chain(flow.steps.iter().flat_map(|s| s.warnings.iter()))
            .map(String::as_str)
            .collect();
        for needle in [
            "unknownTopLevel",
            "stopApp",
            "takeScreenshot",
            "eraseText",
            "runFlow",
            "repeat",
            "evalScript",
            "includeTags",
            "enabled: false",
            "below",
            "index",
            "pressKey",
        ] {
            assert!(
                all_warnings.iter().any(|w| w.contains(needle)),
                "missing warning containing '{}': {:?}",
                needle,
                all_warnings
            );
        }
        // Only the best-effort tapOn map step survives.
        assert_eq!(flow.steps.len(), 1);
        assert_eq!(flow.steps[0].action, "click:Email");
        assert_eq!(
            flow.steps[0].locators,
            vec![ImportedLocator {
                kind: "text".into(),
                value: "Email".into()
            }]
        );
    }

    #[test]
    fn imports_controls_assertions_scroll_and_point_variants() {
        let yaml = r#"
appId: com.app
name: Controls
---
- launchApp
- launchApp: "com.other"
- longPressOn: "Item"
- assertNotVisible:
    text: "Spinner"
- pressKey: Back
- pressKey: HOME
- pressKey: Enter
- scroll
- scroll:
    direction: UP
- scrollUntilVisible:
    element:
      text: "Settings"
    direction: DOWN
- tapOn:
    point: "50%,50%"
- tapOn:
    point: "500,820"
- openLink: "https://example.com/${path}"
"#;
        let flow = import_maestro(yaml, None).unwrap();
        assert!(flow.warnings.is_empty(), "{:?}", flow.warnings);
        let actions: Vec<&str> = flow.steps.iter().map(|s| s.action.as_str()).collect();
        assert_eq!(
            actions,
            vec![
                "launch:com.app",
                "launch:com.other",
                "long_click:Item",
                "wait_gone:Spinner",
                "back",
                "home",
                "press_enter",
                "scroll:down",
                "scroll:up",
                "scroll_to:Settings",
                "tap_pct:50,50",
                "tap:500,820",
                "open_url:https://example.com/$path",
            ]
        );
        assert_eq!(
            flow.steps[3].expect.as_deref(),
            Some("gone:Spinner")
        );
        assert_eq!(
            flow.steps[10].locators,
            vec![ImportedLocator {
                kind: "point".into(),
                value: "50%,50%".into()
            }]
        );
        assert_eq!(
            flow.steps[11].locators,
            vec![ImportedLocator {
                kind: "point".into(),
                value: "500,820".into()
            }]
        );
    }

    #[test]
    fn extended_wait_until_not_visible_and_other_commands() {
        let yaml = r#"
appId: com.app
name: Waits
---
- extendedWaitUntil:
    notVisible: "Loading"
    timeout: 3000
- extendedWaitUntil:
    visible: { id: "done" }
- scrollUntilVisible: "Footer"
- inputText: {}
- assertVisible: ""
"#;
        let flow = import_maestro(yaml, None).unwrap();
        assert_eq!(flow.steps.len(), 3);
        assert_eq!(flow.steps[0].action, "wait_gone:Loading");
        assert_eq!(flow.steps[0].expect.as_deref(), Some("gone:Loading"));
        assert_eq!(flow.steps[1].action, "wait_for:id:done");
        assert_eq!(flow.steps[1].expect.as_deref(), Some("visible:id:done"));
        assert_eq!(flow.steps[2].action, "scroll_to:Footer");
        assert!(flow.warnings.iter().any(|w| w.contains("inputText")));
        assert!(flow.warnings.iter().any(|w| w.contains("assertVisible")));
    }

    #[test]
    fn errors_on_malformed_quoted_value() {
        let yaml = r#"
appId: com.app
name: Broken
---
- tapOn: "unterminated
"#;
        let err = import_maestro(yaml, None).unwrap_err();
        assert!(err.contains("line 5"), "{err}");
        assert!(err.contains("unterminated"), "{err}");
    }

    #[test]
    fn exports_and_round_trips_basic_flow() {
        let yaml = r#"
appId: "com.example.app"
name: "Login Flow"
env:
  email: "me@example.com"
  label: "Sign in"
---
- launchApp:
    appId: "com.example.app"
- tapOn: { text: "Email", id: "email_field" }
- inputText: "${email}"
- tapOn: "Sign in"
- assertVisible: "Welcome"
- extendedWaitUntil:
    notVisible: "Spinner"
    timeout: 5000
- scroll
- back
"#;
        let flow = import_maestro(yaml, None).unwrap();
        assert!(flow.warnings.is_empty(), "{:?}", flow.warnings);
        let exported = export_maestro_flow(&flow);
        assert!(exported.contains("appId: \"com.example.app\""), "{exported}");
        assert!(exported.contains("name: \"Login Flow\""), "{exported}");
        assert!(exported.contains("env:"), "{exported}");
        assert!(exported.contains("email: \"me@example.com\""), "{exported}");
        assert!(exported.contains("tapOn:"), "{exported}");
        assert!(exported.contains("id: \"email_field\""), "{exported}");
        assert!(exported.contains("text: \"Email\""), "{exported}");
        assert!(exported.contains("inputText: \"${email}\""), "{exported}");
        assert!(exported.contains("assertVisible: \"Welcome\""), "{exported}");
        assert!(exported.contains("launchApp:"), "{exported}");
        assert!(exported.contains("- back"), "{exported}");
        assert!(exported.contains("- scroll"), "{exported}");
        assert!(exported.contains("extendedWaitUntil:"), "{exported}");
        assert!(exported.contains("notVisible: \"Spinner\""), "{exported}");

        let round = import_maestro(&exported, None).unwrap();
        assert_eq!(round.app, flow.app);
        assert_eq!(round.name, flow.name);
        assert_eq!(round.params, flow.params);
        assert_eq!(round.steps.len(), flow.steps.len());
        assert!(round.warnings.is_empty(), "{:?}", round.warnings);
        for (expected, actual) in flow.steps.iter().zip(round.steps.iter()) {
            assert_eq!(actual.action, expected.action);
            assert_eq!(actual.expect, expected.expect);
            assert_eq!(actual.locators, expected.locators);
            assert!(actual.warnings.is_empty(), "{:?}", actual.warnings);
        }
    }

    #[test]
    fn export_omits_warnings_and_handles_fill_round_trip() {
        let flow = ImportedFlow {
            name: "Manual".to_string(),
            app: "com.app".to_string(),
            params: [("q".to_string(), "shoes".to_string())]
                .into_iter()
                .collect(),
            steps: vec![ImportedStep {
                action: "fill:edit:Search=$q".to_string(),
                expect: None,
                locators: vec![ImportedLocator {
                    kind: "text".to_string(),
                    value: "Search".to_string(),
                }],
                warnings: vec!["warning omitted".to_string()],
            }],
            warnings: vec!["flow warning omitted".to_string()],
        };
        let yaml = export_maestro_flow(&flow);
        assert!(yaml.contains("- tapOn: \"Search\""), "{yaml}");
        assert!(yaml.contains("- inputText: \"${q}\""), "{yaml}");
        assert!(!yaml.contains("warning omitted"), "{yaml}");
        let round = import_maestro(&yaml, None).unwrap();
        assert_eq!(round.steps.len(), 1);
        assert_eq!(round.steps[0].action, "fill:edit:Search=$q");
        assert!(round.steps[0].warnings.is_empty());
    }

    #[test]
    fn quote_and_param_helpers_are_safe() {
        assert_eq!(convert_maestro_params("hi ${name}!"), "hi $name!");
        assert_eq!(convert_maestro_params("$name"), "$name");
        assert_eq!(to_maestro_params("hi $name!"), "hi ${name}!");
        assert_eq!(to_maestro_params("${name}"), "${name}");
        assert_eq!(yaml_quote("a \"b\"\n\\c"), "\"a \\\"b\\\"\\n\\\\c\"");
    }
}
