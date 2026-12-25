// Lightweight Code Mode interpreter for the LLM agent loop.
//
// The model emits a small JavaScript-like program per turn. Programs can call
// device tools directly, inspect the fresh indexed UI tree, loop, branch and
// complete the task without returning to the model for every action.
use super::backend::AgentBackend;
use super::ui::ScreenState;
use serde_json::{json, Value as Json};
use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Ident(String),
    Num(f64),
    Str(String),
    Template(String),
    Sym(String),
    Eof,
}

fn tokenize(src: &str) -> Result<Vec<Tok>, String> {
    let chars: Vec<char> = src.chars().collect();
    let mut i = 0usize;
    let mut out = Vec::new();
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i = (i + 2).min(chars.len());
            continue;
        }
        if c == '"' || c == '\'' || c == '`' {
            let quote = c;
            i += 1;
            let mut s = String::new();
            let mut closed = false;
            while i < chars.len() {
                let ch = chars[i];
                if ch == '\\' && i + 1 < chars.len() {
                    i += 1;
                    let esc = chars[i];
                    match esc {
                        'n' => s.push('\n'),
                        't' => s.push('\t'),
                        'r' => s.push('\r'),
                        '\\' => s.push('\\'),
                        '\'' => s.push('\''),
                        '"' => s.push('"'),
                        '`' => s.push('`'),
                        other => {
                            s.push('\\');
                            s.push(other);
                        }
                    }
                    i += 1;
                    continue;
                }
                if ch == quote {
                    closed = true;
                    i += 1;
                    break;
                }
                s.push(ch);
                i += 1;
            }
            if !closed {
                return Err("Unterminated string literal".to_string());
            }
            if quote == '`' {
                out.push(Tok::Template(s));
            } else {
                out.push(Tok::Str(s));
            }
            continue;
        }
        if c.is_ascii_digit() || (c == '.' && i + 1 < chars.len() && chars[i + 1].is_ascii_digit())
        {
            let start = i;
            let mut seen_dot = false;
            while i < chars.len() {
                let ch = chars[i];
                if ch.is_ascii_digit() {
                    i += 1;
                } else if ch == '.' && !seen_dot {
                    seen_dot = true;
                    i += 1;
                } else {
                    break;
                }
            }
            let raw: String = chars[start..i].iter().collect();
            let n = raw
                .parse::<f64>()
                .map_err(|_| format!("Invalid number literal '{raw}'"))?;
            out.push(Tok::Num(n));
            continue;
        }
        if c.is_ascii_alphabetic() || c == '_' || c == '$' {
            let start = i;
            i += 1;
            while i < chars.len()
                && (chars[i].is_ascii_alphanumeric() || chars[i] == '_' || chars[i] == '$')
            {
                i += 1;
            }
            let raw: String = chars[start..i].iter().collect();
            out.push(Tok::Ident(raw));
            continue;
        }
        // multi-char symbols
        let three: String = chars[i..(i + 3).min(chars.len())].iter().collect();
        if three == "===" || three == "!==" || three == ">>>" {
            out.push(Tok::Sym(three));
            i += 3;
            continue;
        }
        let two: String = chars[i..(i + 2).min(chars.len())].iter().collect();
        if two == "=>" {
            return Err(
                "Unsupported syntax: arrow function (=>). Example: for (const x of list) { log(x); }"
                    .to_string(),
            );
        }
        if [
            "==", "!=", "<=", ">=", "&&", "||", "+=", "-=", "*=", "/=", "++", "--",
        ]
        .contains(&two.as_str())
        {
            out.push(Tok::Sym(two));
            i += 2;
            continue;
        }
        if "+-*/%!(){}[],;:.?=<>".contains(c) {
            out.push(Tok::Sym(c.to_string()));
            i += 1;
            continue;
        }
        return Err(format!("Unexpected character '{c}'"));
    }
    out.push(Tok::Eof);
    Ok(out)
}

#[derive(Debug, Clone)]
enum TemplatePart {
    Text(String),
    Expr(Expr),
}

#[derive(Debug, Clone)]
enum Expr {
    Num(f64),
    Str(String),
    Template(Vec<TemplatePart>),
    Bool(bool),
    Null,
    Var(String),
    Array(Vec<Expr>),
    Unary(String, Box<Expr>),
    Binary(String, Box<Expr>, Box<Expr>),
    Ternary(Box<Expr>, Box<Expr>, Box<Expr>),
    Call(String, Vec<Expr>),
    MethodCall(Box<Expr>, String, Vec<Expr>),
    Index(Box<Expr>, Box<Expr>),
    Member(Box<Expr>, String),
}

#[derive(Debug, Clone)]
enum Stmt {
    Let(String, Expr),
    Assign(String, String, Expr),
    Update(String, f64),
    Expr(Expr),
    If(Expr, Vec<Stmt>, Vec<Stmt>),
    While(Expr, Vec<Stmt>),
    For(Option<Box<Stmt>>, Option<Expr>, Option<Box<Stmt>>, Vec<Stmt>),
    ForOf(String, Expr, Vec<Stmt>),
    ForIn(String, Expr, Vec<Stmt>),
    Break,
    Continue,
    Return(Option<Expr>),
    Block(Vec<Stmt>),
    Empty,
}

fn expr_source(expr: &Expr) -> String {
    match expr {
        Expr::Num(n) => format!("{n}"),
        Expr::Str(s) => format!("\"{}\"", s.replace('"', "\\\"")),
        Expr::Template(_) => "`...`".to_string(),
        Expr::Bool(v) => v.to_string(),
        Expr::Null => "null".to_string(),
        Expr::Var(name) => name.clone(),
        Expr::Array(items) => {
            let mut parts: Vec<String> = Vec::new();
            for item in items {
                parts.push(expr_source(item));
            }
            format!("[{}]", parts.join(", "))
        }
        Expr::Unary(op, inner) => format!("{}{}", op, expr_source(inner)),
        Expr::Binary(op, left, right) => {
            format!("{} {} {}", expr_source(left), op, expr_source(right))
        }
        Expr::Ternary(cond, yes, no) => format!(
            "{} ? {} : {}",
            expr_source(cond),
            expr_source(yes),
            expr_source(no)
        ),
        Expr::Call(name, args) => {
            let mut parts: Vec<String> = Vec::new();
            for arg in args {
                parts.push(expr_source(arg));
            }
            format!("{}({})", name, parts.join(", "))
        }
        Expr::MethodCall(obj, name, args) => {
            let mut parts: Vec<String> = Vec::new();
            for arg in args {
                parts.push(expr_source(arg));
            }
            format!("{}.{}({})", expr_source(obj), name, parts.join(", "))
        }
        Expr::Index(obj, key) => format!("{}[{}]", expr_source(obj), expr_source(key)),
        Expr::Member(obj, name) => format!("{}.{}", expr_source(obj), name),
    }
}

fn parse_template(raw: &str) -> Result<Vec<TemplatePart>, String> {
    let chars: Vec<char> = raw.chars().collect();
    let mut parts = Vec::new();
    let mut text = String::new();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '$' && i + 1 < chars.len() && chars[i + 1] == '{' {
            if !text.is_empty() {
                parts.push(TemplatePart::Text(std::mem::take(&mut text)));
            }
            i += 2;
            let start = i;
            let mut depth = 1usize;
            while i < chars.len() && depth > 0 {
                if chars[i] == '{' {
                    depth += 1;
                } else if chars[i] == '}' {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                i += 1;
            }
            if depth != 0 {
                return Err("Unterminated template expression ${...}".to_string());
            }
            let expr_src: String = chars[start..i].iter().collect();
            let toks = tokenize(&expr_src)?;
            let mut parser = Parser::new(toks);
            let expr = parser.parse_expr()?;
            parts.push(TemplatePart::Expr(expr));
            i += 1;
            continue;
        }
        text.push(chars[i]);
        i += 1;
    }
    if !text.is_empty() {
        parts.push(TemplatePart::Text(text));
    }
    Ok(parts)
}

fn stmt_source(stmt: &Stmt) -> String {
    let text = match stmt {
        Stmt::Let(name, expr) => format!("let {name} = {};", expr_source(expr)),
        Stmt::Assign(name, op, expr) => format!("{name} {op} {};", expr_source(expr)),
        Stmt::Update(name, delta) => {
            if *delta >= 0.0 {
                format!("{name}++;")
            } else {
                format!("{name}--;")
            }
        }
        Stmt::Expr(expr) => format!("{};", expr_source(expr)),
        Stmt::If(cond, _, _) => format!("if {} {{ ... }}", expr_source(cond)),
        Stmt::While(cond, _) => format!("while {} {{ ... }}", expr_source(cond)),
        Stmt::For(_, cond, _, _) => match cond {
            Some(cond) => format!("for (...; {}; ...) {{ ... }}", expr_source(cond)),
            None => "for (...) { ... }".to_string(),
        },
        Stmt::ForOf(name, iter, _) => format!("for (const {name} of {}) {{ ... }}", expr_source(iter)),
        Stmt::ForIn(name, obj, _) => format!("for (const {name} in {}) {{ ... }}", expr_source(obj)),
        Stmt::Break => "break;".to_string(),
        Stmt::Continue => "continue;".to_string(),
        Stmt::Return(expr) => match expr {
            Some(expr) => format!("return {};", expr_source(expr)),
            None => "return;".to_string(),
        },
        Stmt::Block(_) => "{ ... }".to_string(),
        Stmt::Empty => ";".to_string(),
    };
    text.chars().take(140).collect()
}

pub fn is_side_effect_free_statement(source: &str) -> bool {
    let Ok(tokens) = tokenize(source) else {
        return true;
    };
    for token in tokens {
        if let Tok::Ident(name) = token {
            match name.as_str() {
                "click" | "long_click" | "fill" | "tap" | "tap_pct" | "drag" | "swipe"
                | "launch" | "open_url" | "press" | "press_key" | "ask_human" | "complete" => {
                    return false;
                }
                _ => {}
            }
        }
    }
    true
}

fn is_ident_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$'
}

fn lookahead_after_brace(src: &str, from: usize) -> Option<bool> {
    let bytes = src.as_bytes();
    let mut index = from;
    let mut in_line = false;
    let mut in_block = false;
    while index < bytes.len() {
        let byte = bytes[index];
        if in_line {
            if byte == b'\n' {
                in_line = false;
            }
            index += 1;
            continue;
        }
        if in_block {
            if byte == b'*' && index + 1 < bytes.len() && bytes[index + 1] == b'/' {
                in_block = false;
                index += 2;
            } else {
                index += 1;
            }
            continue;
        }
        if byte.is_ascii_whitespace() {
            index += 1;
            continue;
        }
        if byte == b'/' && index + 1 < bytes.len() && bytes[index + 1] == b'/' {
            in_line = true;
            index += 2;
            continue;
        }
        if byte == b'/' && index + 1 < bytes.len() && bytes[index + 1] == b'*' {
            in_block = true;
            index += 2;
            continue;
        }
        if byte == b';' {
            return Some(false);
        }
        if is_ident_char(byte) {
            let start = index;
            while index < bytes.len() && is_ident_char(bytes[index]) {
                index += 1;
            }
            let token = &src[start..index];
            if token == "else" {
                return Some(true);
            }
            if "else".starts_with(token) && index == bytes.len() {
                return None;
            }
            return Some(false);
        }
        return Some(false);
    }
    None
}

fn next_statement_end(src: &str, final_chunk: bool) -> Option<usize> {
    let bytes = src.as_bytes();
    let mut index = 0usize;
    let mut quote: Option<u8> = None;
    let mut escape = false;
    let mut line_comment = false;
    let mut block_comment = false;
    let mut parens = 0i32;
    let mut brackets = 0i32;
    let mut braces = 0i32;
    while index < bytes.len() {
        let byte = bytes[index];
        if line_comment {
            if byte == b'\n' {
                line_comment = false;
            }
            index += 1;
            continue;
        }
        if block_comment {
            if byte == b'*' && index + 1 < bytes.len() && bytes[index + 1] == b'/' {
                block_comment = false;
                index += 2;
            } else {
                index += 1;
            }
            continue;
        }
        if let Some(active) = quote {
            if escape {
                escape = false;
            } else if byte == b'\\' {
                escape = true;
            } else if byte == active {
                quote = None;
            }
            index += 1;
            continue;
        }
        if byte == b'/' && index + 1 < bytes.len() && bytes[index + 1] == b'/' {
            line_comment = true;
            index += 2;
            continue;
        }
        if byte == b'/' && index + 1 < bytes.len() && bytes[index + 1] == b'*' {
            block_comment = true;
            index += 2;
            continue;
        }
        if byte == b'"' || byte == b'\'' || byte == b'`' {
            quote = Some(byte);
            index += 1;
            continue;
        }
        match byte {
            b'(' => parens += 1,
            b')' => parens -= 1,
            b'[' => brackets += 1,
            b']' => brackets -= 1,
            b'{' => braces += 1,
            b'}' => {
                braces -= 1;
                if parens <= 0 && brackets <= 0 && braces <= 0 {
                    parens = 0;
                    brackets = 0;
                    braces = 0;
                    match lookahead_after_brace(src, index + 1) {
                        Some(true) => {}
                        Some(false) => return Some(index + 1),
                        None => {
                            if final_chunk {
                                return Some(index + 1);
                            }
                            return None;
                        }
                    }
                }
            }
            b';' => {
                if parens <= 0 && brackets <= 0 && braces <= 0 {
                    return Some(index + 1);
                }
            }
            _ => {}
        }
        index += 1;
    }
    if final_chunk && !src.trim().is_empty() {
        return Some(src.len());
    }
    None
}

#[derive(Default)]
pub struct StatementSplitter {
    buffer: String,
}

impl StatementSplitter {
    pub fn new() -> Self {
        Self::default()
    }

    fn drain(&mut self, final_chunk: bool) -> Vec<String> {
        let mut out = Vec::new();
        loop {
            let trimmed = self.buffer.trim_start();
            if trimmed.len() != self.buffer.len() {
                self.buffer = trimmed.to_string();
            }
            if self.buffer.trim().is_empty() {
                self.buffer.clear();
                break;
            }
            let Some(end) = next_statement_end(&self.buffer, final_chunk) else {
                break;
            };
            let statement = self.buffer[..end].trim().to_string();
            let rest = self.buffer[end..].trim_start().to_string();
            self.buffer = rest;
            if !statement.is_empty() && statement != ";" {
                out.push(statement);
            }
        }
        out
    }

    pub fn push(&mut self, chunk: &str) -> Vec<String> {
        self.buffer.push_str(chunk);
        self.drain(false)
    }

    pub fn finish(&mut self) -> Vec<String> {
        self.drain(true)
    }
}

struct Parser {
    toks: Vec<Tok>,
    pos: usize,
}

impl Parser {
    fn new(toks: Vec<Tok>) -> Self {
        Self { toks, pos: 0 }
    }
    fn peek(&self) -> &Tok {
        self.toks.get(self.pos).unwrap_or(&Tok::Eof)
    }
    fn peek_at(&self, offset: usize) -> &Tok {
        self.toks.get(self.pos + offset).unwrap_or(&Tok::Eof)
    }
    fn bump(&mut self) -> Tok {
        let t = self.peek().clone();
        if self.pos < self.toks.len() {
            self.pos += 1;
        }
        t
    }
    fn is_sym(&self, s: &str) -> bool {
        matches!(self.peek(), Tok::Sym(x) if x == s)
    }
    fn eat_sym(&mut self, s: &str) -> bool {
        if self.is_sym(s) {
            self.pos += 1;
            true
        } else {
            false
        }
    }
    fn expect_sym(&mut self, s: &str) -> Result<(), String> {
        if self.eat_sym(s) {
            Ok(())
        } else {
            Err(format!("Expected '{s}', found {:?}", self.peek()))
        }
    }
    fn is_kw(&self, kw: &str) -> bool {
        matches!(self.peek(), Tok::Ident(x) if x == kw)
    }
    fn eat_kw(&mut self, kw: &str) -> bool {
        if self.is_kw(kw) {
            self.pos += 1;
            true
        } else {
            false
        }
    }
    fn expect_ident(&mut self) -> Result<String, String> {
        match self.bump() {
            Tok::Ident(name)
                if !matches!(
                    name.as_str(),
                    "let" | "const" | "if" | "else" | "while" | "for" | "break" | "continue"
                        | "return" | "true" | "false" | "null"
                ) =>
            {
                Ok(name)
            }
            other => Err(format!("Expected identifier, found {other:?}")),
        }
    }
    fn opt_semi(&mut self) {
        self.eat_sym(";");
    }

    fn parse_program(&mut self) -> Result<Vec<Stmt>, String> {
        let mut out = Vec::new();
        while !matches!(self.peek(), Tok::Eof) {
            if self.eat_sym(";") {
                continue;
            }
            out.push(self.parse_stmt()?);
        }
        Ok(out)
    }

    fn parse_block(&mut self) -> Result<Vec<Stmt>, String> {
        self.expect_sym("{")?;
        let mut out = Vec::new();
        while !self.is_sym("}") {
            if matches!(self.peek(), Tok::Eof) {
                return Err("Missing '}'".to_string());
            }
            if self.eat_sym(";") {
                continue;
            }
            out.push(self.parse_stmt()?);
        }
        self.expect_sym("}")?;
        Ok(out)
    }

    fn parse_body(&mut self) -> Result<Vec<Stmt>, String> {
        if self.is_sym("{") {
            self.parse_block()
        } else {
            Ok(vec![self.parse_stmt()?])
        }
    }

    fn parse_stmt(&mut self) -> Result<Stmt, String> {
        if self.is_sym(";") {
            self.pos += 1;
            return Ok(Stmt::Empty);
        }
        if self.is_kw("function") {
            return Err(
                "Unsupported syntax: function declarations. Example: for (const x of list) { click(x); }"
                    .to_string(),
            );
        }
        if self.is_kw("class") {
            return Err(
                "Unsupported syntax: class declarations. Example: let x = find(\"Settings\");"
                    .to_string(),
            );
        }
        if self.is_kw("try") || self.is_kw("catch") {
            return Err(
                "Unsupported syntax: try/catch. Example: let x = find(\"Settings\"); if (x) { click(x); }"
                    .to_string(),
            );
        }
        if self.is_kw("switch") {
            return Err(
                "Unsupported syntax: switch statements. Example: if (x == 1) { log(\"one\"); } else { log(\"other\"); }"
                    .to_string(),
            );
        }
        if self.eat_kw("let") {
            return self.parse_let();
        }
        if self.is_kw("const") {
            self.pos += 1;
            return self.parse_let();
        }
        if self.eat_kw("if") {
            self.expect_sym("(")?;
            let cond = self.parse_expr()?;
            self.expect_sym(")")?;
            let then = self.parse_body()?;
            let els = if self.eat_kw("else") {
                self.parse_body()?
            } else {
                Vec::new()
            };
            return Ok(Stmt::If(cond, then, els));
        }
        if self.eat_kw("while") {
            self.expect_sym("(")?;
            let cond = self.parse_expr()?;
            self.expect_sym(")")?;
            let body = self.parse_body()?;
            return Ok(Stmt::While(cond, body));
        }
        if self.eat_kw("for") {
            self.expect_sym("(")?;
            let saved = self.pos;
            let _ = self.eat_kw("let") || self.eat_kw("const");
            if let Tok::Ident(var_name) = self.peek().clone() {
                if matches!(self.peek_at(1), Tok::Ident(k) if k == "of" || k == "in") {
                    let is_of = matches!(self.peek_at(1), Tok::Ident(k) if k == "of");
                    self.pos += 2;
                    let iterable = self.parse_expr()?;
                    self.expect_sym(")")?;
                    let body = self.parse_body()?;
                    if is_of {
                        return Ok(Stmt::ForOf(var_name, iterable, body));
                    }
                    return Ok(Stmt::ForIn(var_name, iterable, body));
                }
            }
            self.pos = saved;
            let init = if self.is_sym(";") {
                None
            } else {
                Some(Box::new(self.parse_for_clause()?))
            };
            self.eat_sym(";");
            let cond = if self.is_sym(";") {
                None
            } else {
                Some(self.parse_expr()?)
            };
            self.expect_sym(";")?;
            let update = if self.is_sym(")") {
                None
            } else {
                Some(Box::new(self.parse_for_clause()?))
            };
            self.expect_sym(")")?;
            let body = self.parse_body()?;
            return Ok(Stmt::For(init, cond, update, body));
        }
        if self.eat_kw("break") {
            self.opt_semi();
            return Ok(Stmt::Break);
        }
        if self.eat_kw("continue") {
            self.opt_semi();
            return Ok(Stmt::Continue);
        }
        if self.eat_kw("return") {
            let val = if self.is_sym(";") || self.is_sym("}") || matches!(self.peek(), Tok::Eof) {
                None
            } else {
                Some(self.parse_expr()?)
            };
            self.opt_semi();
            return Ok(Stmt::Return(val));
        }
        if self.is_sym("{") {
            return Ok(Stmt::Block(self.parse_block()?));
        }
        self.parse_for_clause()
    }

    fn parse_let(&mut self) -> Result<Stmt, String> {
        let name = self.expect_ident()?;
        self.expect_sym("=")?;
        let expr = self.parse_expr()?;
        self.opt_semi();
        Ok(Stmt::Let(name, expr))
    }

    /// Simple statement/clause: assignment, ++/--, or expression.
    fn parse_for_clause(&mut self) -> Result<Stmt, String> {
        if self.is_kw("function") {
            return Err(
                "Unsupported syntax: function declarations. Example: for (const x of list) { click(x); }"
                    .to_string(),
            );
        }
        if self.is_kw("class") {
            return Err(
                "Unsupported syntax: class declarations. Example: let x = find(\"Settings\");"
                    .to_string(),
            );
        }
        if self.is_kw("try") || self.is_kw("catch") {
            return Err(
                "Unsupported syntax: try/catch. Example: let x = find(\"Settings\"); if (x) { click(x); }"
                    .to_string(),
            );
        }
        if self.is_kw("switch") {
            return Err(
                "Unsupported syntax: switch statements. Example: if (x == 1) { log(\"one\"); } else { log(\"other\"); }"
                    .to_string(),
            );
        }
        if self.eat_kw("let") {
            return self.parse_let();
        }
        if self.is_kw("const") {
            self.pos += 1;
            return self.parse_let();
        }
        if matches!(self.peek(), Tok::Ident(_)) {
            if let Tok::Ident(name) = self.peek().clone() {
                match self.peek_at(1) {
                    Tok::Sym(op) if op == "=" || op == "+=" || op == "-=" => {
                        let op = op.clone();
                        self.pos += 2;
                        let expr = self.parse_expr()?;
                        if !self.is_sym(")") {
                            self.opt_semi();
                        }
                        return Ok(Stmt::Assign(name, op, expr));
                    }
                    Tok::Sym(op) if op == "++" || op == "--" => {
                        let delta = if op == "++" { 1.0 } else { -1.0 };
                        self.pos += 2;
                        if !self.is_sym(")") {
                            self.opt_semi();
                        }
                        return Ok(Stmt::Update(name, delta));
                    }
                    _ => {}
                }
            }
        }
        let expr = self.parse_expr()?;
        if !self.is_sym(")") {
            self.opt_semi();
        }
        Ok(Stmt::Expr(expr))
    }

    fn parse_expr(&mut self) -> Result<Expr, String> {
        self.parse_ternary()
    }

    fn parse_ternary(&mut self) -> Result<Expr, String> {
        let cond = self.parse_or()?;
        if self.eat_sym("?") {
            let then = self.parse_expr()?;
            self.expect_sym(":")?;
            let els = self.parse_expr()?;
            return Ok(Expr::Ternary(
                Box::new(cond),
                Box::new(then),
                Box::new(els),
            ));
        }
        Ok(cond)
    }

    fn parse_or(&mut self) -> Result<Expr, String> {
        let mut left = self.parse_and()?;
        while self.eat_sym("||") {
            let right = self.parse_and()?;
            left = Expr::Binary("||".into(), Box::new(left), Box::new(right));
        }
        Ok(left)
    }
    fn parse_and(&mut self) -> Result<Expr, String> {
        let mut left = self.parse_equality()?;
        while self.eat_sym("&&") {
            let right = self.parse_equality()?;
            left = Expr::Binary("&&".into(), Box::new(left), Box::new(right));
        }
        Ok(left)
    }
    fn parse_equality(&mut self) -> Result<Expr, String> {
        let mut left = self.parse_relational()?;
        loop {
            let op = match self.peek() {
                Tok::Sym(s) if matches!(s.as_str(), "==" | "!=" | "===" | "!==") => s.clone(),
                _ => break,
            };
            self.pos += 1;
            let right = self.parse_relational()?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }
    fn parse_relational(&mut self) -> Result<Expr, String> {
        let mut left = self.parse_additive()?;
        loop {
            let op = match self.peek() {
                Tok::Sym(s) if matches!(s.as_str(), "<" | "<=" | ">" | ">=") => s.clone(),
                _ => break,
            };
            self.pos += 1;
            let right = self.parse_additive()?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }
    fn parse_additive(&mut self) -> Result<Expr, String> {
        let mut left = self.parse_multiplicative()?;
        loop {
            let op = match self.peek() {
                Tok::Sym(s) if s == "+" || s == "-" => s.clone(),
                _ => break,
            };
            self.pos += 1;
            let right = self.parse_multiplicative()?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }
    fn parse_multiplicative(&mut self) -> Result<Expr, String> {
        let mut left = self.parse_unary()?;
        loop {
            let op = match self.peek() {
                Tok::Sym(s) if s == "*" || s == "/" || s == "%" => s.clone(),
                _ => break,
            };
            self.pos += 1;
            let right = self.parse_unary()?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }
    fn parse_unary(&mut self) -> Result<Expr, String> {
        if self.eat_sym("!") {
            return Ok(Expr::Unary("!".into(), Box::new(self.parse_unary()?)));
        }
        if self.eat_sym("-") {
            return Ok(Expr::Unary("-".into(), Box::new(self.parse_unary()?)));
        }
        if self.eat_sym("+") {
            return Ok(Expr::Unary("+".into(), Box::new(self.parse_unary()?)));
        }
        self.parse_postfix()
    }
    fn parse_postfix(&mut self) -> Result<Expr, String> {
        let mut expr = self.parse_primary()?;
        loop {
            if self.eat_sym("[") {
                let idx = self.parse_expr()?;
                self.expect_sym("]")?;
                expr = Expr::Index(Box::new(expr), Box::new(idx));
            } else if self.eat_sym(".") {
                let name = self.expect_ident()?;
                if self.eat_sym("(") {
                    let mut args = Vec::new();
                    if !self.is_sym(")") {
                        loop {
                            args.push(self.parse_expr()?);
                            if !self.eat_sym(",") {
                                break;
                            }
                        }
                    }
                    self.expect_sym(")")?;
                    expr = Expr::MethodCall(Box::new(expr), name, args);
                } else {
                    expr = Expr::Member(Box::new(expr), name);
                }
            } else {
                break;
            }
        }
        Ok(expr)
    }
    fn parse_primary(&mut self) -> Result<Expr, String> {
        match self.bump() {
            Tok::Num(n) => Ok(Expr::Num(n)),
            Tok::Str(s) => Ok(Expr::Str(s)),
            Tok::Template(raw) => Ok(Expr::Template(parse_template(&raw)?)),
            Tok::Ident(name) => match name.as_str() {
                "function" => Err(
                    "Unsupported syntax: function expression. Example: for (const x of list) { log(x); }"
                        .to_string(),
                ),
                "true" => Ok(Expr::Bool(true)),
                "false" => Ok(Expr::Bool(false)),
                "null" | "undefined" => Ok(Expr::Null),
                _ => {
                    if self.eat_sym("(") {
                        let mut args = Vec::new();
                        if !self.is_sym(")") {
                            loop {
                                args.push(self.parse_expr()?);
                                if !self.eat_sym(",") {
                                    break;
                                }
                            }
                        }
                        self.expect_sym(")")?;
                        Ok(Expr::Call(name, args))
                    } else {
                        Ok(Expr::Var(name))
                    }
                }
            },
            Tok::Sym(s) if s == "(" => {
                let e = self.parse_expr()?;
                self.expect_sym(")")?;
                Ok(e)
            }
            Tok::Sym(s) if s == "[" => {
                let mut items = Vec::new();
                if !self.is_sym("]") {
                    loop {
                        items.push(self.parse_expr()?);
                        if !self.eat_sym(",") {
                            break;
                        }
                    }
                }
                self.expect_sym("]")?;
                Ok(Expr::Array(items))
            }
            other => Err(format!("Unexpected token in expression: {other:?}")),
        }
    }
}

#[derive(Debug, Clone)]
enum SVal {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Array(Vec<SVal>),
    Object(BTreeMap<String, SVal>),
}

impl SVal {
    fn truthy(&self) -> bool {
        match self {
            SVal::Null => false,
            SVal::Bool(b) => *b,
            SVal::Num(n) => *n != 0.0 && !n.is_nan(),
            SVal::Str(s) => !s.is_empty(),
            SVal::Array(a) => !a.is_empty(),
            SVal::Object(o) => !o.is_empty(),
        }
    }
    fn as_num(&self) -> Result<f64, String> {
        match self {
            SVal::Num(n) => Ok(*n),
            SVal::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
            SVal::Null => Ok(0.0),
            _ => Err(format!("Expected number, got {}", self.display())),
        }
    }
    fn display(&self) -> String {
        match self {
            SVal::Null => "null".to_string(),
            SVal::Bool(b) => b.to_string(),
            SVal::Num(n) => format_num(*n),
            SVal::Str(s) => s.clone(),
            SVal::Array(_) | SVal::Object(_) => serde_json::to_string(&self.to_json())
                .unwrap_or_else(|_| "null".to_string()),
        }
    }
    fn to_json(&self) -> Json {
        match self {
            SVal::Null => Json::Null,
            SVal::Bool(b) => json!(b),
            SVal::Num(n) => json!(n),
            SVal::Str(s) => json!(s),
            SVal::Array(a) => Json::Array(a.iter().map(|v| v.to_json()).collect()),
            SVal::Object(o) => {
                let mut map = serde_json::Map::new();
                for (k, v) in o {
                    map.insert(k.clone(), v.to_json());
                }
                Json::Object(map)
            }
        }
    }
}

fn format_num(n: f64) -> String {
    if n.is_finite() && n.fract() == 0.0 && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

fn action_str<'a>(action: &'a Json, key: &str) -> &'a str {
    action.get(key).and_then(Json::as_str).unwrap_or("")
}

fn action_num(action: &Json, key: &str) -> String {
    action
        .get(key)
        .and_then(Json::as_f64)
        .map(format_num)
        .unwrap_or_else(|| "0".to_string())
}

/// Convert a bridge action JSON into the Octodroid step DSL for skill compilation.
fn step_from_action(action: &Json) -> String {
    let kind = action_str(action, "type");
    match kind {
        "click" | "long_click" | "wait_for" | "wait_gone" | "scroll_to" | "launch"
        | "open_url" | "hitl" => format!("{kind}:{}", action_str(action, "selector")),
        "fill" => format!(
            "fill:{}={}",
            action_str(action, "selector"),
            action_str(action, "text")
        ),
        "scroll" => format!("scroll:{}", action_str(action, "direction")),
        "tap" => format!("tap:{},{}", action_num(action, "x"), action_num(action, "y")),
        "tap_pct" => format!(
            "tap_pct:{},{}",
            action_num(action, "xPct"),
            action_num(action, "yPct")
        ),
        "drag" | "drag_pct" => {
            let path = action_str(action, "path");
            let ms = action
                .get("durationMs")
                .and_then(Json::as_u64)
                .unwrap_or(300);
            format!("{kind}:{path}@{ms}")
        }
        "back" | "home" | "recents" | "press_enter" | "hide_keyboard" | "dismiss" => kind.to_string(),
        _ => String::new(),
    }
}

fn values_equal(a: &SVal, b: &SVal) -> bool {
    match (a, b) {
        (SVal::Null, SVal::Null) => true,
        (SVal::Bool(x), SVal::Bool(y)) => x == y,
        (SVal::Num(x), SVal::Num(y)) => x == y,
        (SVal::Str(x), SVal::Str(y)) => x == y,
        (SVal::Bool(x), SVal::Num(y)) | (SVal::Num(y), SVal::Bool(x)) => {
            (*x as u8 as f64) == *y
        }
        (SVal::Array(_), SVal::Array(_)) | (SVal::Object(_), SVal::Object(_)) => {
            a.to_json() == b.to_json()
        }
        _ => false,
    }
}

#[derive(Debug, Clone)]
enum Flow {
    Normal,
    Break,
    Continue,
    Return(SVal),
}

#[derive(Debug, Clone)]
pub struct ActionRecord {
    pub tool: String,
    pub action: Json,
    pub result: Json,
    pub step: String,
    pub target: Option<Json>,
}

#[derive(Debug, Clone, Default)]
pub struct CodeOutcome {
    pub ok: bool,
    pub error: Option<String>,
    pub failed_statement: Option<String>,
    pub logs: Vec<Json>,
    pub actions: Vec<ActionRecord>,
    pub completed: Option<(bool, String)>,
    pub observations: u32,
    pub skip_diff: bool,
}

#[derive(Debug, Clone)]
struct PendingAction {
    tool: String,
    action: Json,
    step: String,
    target: Option<Json>,
}

fn is_action_builtin(name: &str) -> bool {
    matches!(
        name,
        "click"
            | "long_click"
            | "fill"
            | "tap"
            | "tap_pct"
            | "drag"
            | "swipe"
            | "scroll"
            | "launch"
            | "open_url"
            | "press"
            | "press_key"
            | "ask_human"
    )
}

fn is_batchable_action(action: &Json) -> bool {
    let kind = action.get("type").and_then(Json::as_str).unwrap_or("");
    matches!(
        kind,
        "click"
            | "long_click"
            | "fill"
            | "tap"
            | "tap_pct"
            | "drag"
            | "scroll"
            | "back"
            | "home"
            | "recents"
            | "press_enter"
            | "hide_keyboard"
    )
}

struct Runtime<'a> {
    backend: &'a mut dyn AgentBackend,
    state: Option<ScreenState>,
    dirty: bool,
    actions: Vec<ActionRecord>,
    logs: Vec<Json>,
    completion: Option<(bool, String)>,
    max_actions: usize,
    observations: u32,
    max_observations: u32,
    ticks: u64,
    max_ticks: u64,
    deadline: Instant,
    timeout_ms: u64,
    consecutive_failures: u32,
    batch: bool,
    pending: Vec<PendingAction>,
    defer_action: bool,
    failed_statement: Option<String>,
}

const MAX_TICKS: u64 = 50_000;
const MAX_LOOP_ITERS: u64 = 200;
pub const MAX_OBSERVATIONS: u32 = 40;
pub const MAX_SCRIPT_MS: u64 = 20_000;
const MAX_CONSECUTIVE_FAILURES: u32 = 2;

impl<'a> Runtime<'a> {
    fn tick(&mut self) -> Result<(), String> {
        self.ticks += 1;
        if self.ticks > self.max_ticks {
            return Err(format!(
                "Script exceeded execution limit ({})",
                self.max_ticks
            ));
        }
        if Instant::now() >= self.deadline {
            return Err(format!(
                "Script timed out after {} ms",
                self.timeout_ms
            ));
        }
        Ok(())
    }

    fn ensure_state(&mut self) -> Result<(), String> {
        if self.state.is_some() && !self.dirty && self.pending.is_empty() {
            return Ok(());
        }
        self.flush_batch();
        self.observe_fresh()
    }

    fn observe_fresh(&mut self) -> Result<(), String> {
        self.flush_batch();
        if self.observations >= self.max_observations {
            return Err(format!(
                "Observation limit reached ({}) in one script",
                self.max_observations
            ));
        }
        let state = self.backend.observe()?;
        self.state = Some(state);
        self.dirty = false;
        self.observations += 1;
        Ok(())
    }

    fn flush_batch(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.pending);
        let mut actions = Vec::with_capacity(pending.len());
        for item in &pending {
            actions.push(item.action.clone());
        }
        let response = match self.backend.act_batch(&actions, true) {
            Ok(value) => value,
            Err(e) => json!({ "ok": false, "error": e, "outcomes": [] }),
        };
        let outcomes = response
            .get("outcomes")
            .and_then(Json::as_array)
            .cloned()
            .unwrap_or_default();
        let mut failed_index = response
            .get("failedIndex")
            .and_then(Json::as_u64)
            .map(|value| value as usize);
        if failed_index.is_none() {
            for (index, outcome) in outcomes.iter().enumerate() {
                if outcome.get("ok").and_then(Json::as_bool) != Some(true) {
                    failed_index = Some(index);
                    break;
                }
            }
        }
        let top_diff = response
            .get("diffText")
            .and_then(Json::as_str)
            .unwrap_or("")
            .to_string();
        let response_ok = response.get("ok").and_then(Json::as_bool).unwrap_or(false);
        let response_error = response.get("error").cloned().unwrap_or(Json::Null);
        let total = pending.len();
        for (index, item) in pending.into_iter().enumerate() {
            let mut result = if let Some(outcome) = outcomes.get(index) {
                let ok = outcome.get("ok").and_then(Json::as_bool).unwrap_or(false);
                let code = outcome
                    .get("code")
                    .and_then(Json::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| {
                        if ok {
                            "ok".to_string()
                        } else {
                            "device_error".to_string()
                        }
                    });
                let error = outcome.get("error").cloned().unwrap_or(Json::Null);
                let diff = outcome.get("diffText").and_then(Json::as_str).unwrap_or("");
                json!({ "ok": ok, "code": code, "error": error, "diffText": diff })
            } else if failed_index.map(|failed| index > failed).unwrap_or(false) {
                let failed = failed_index.unwrap_or(0);
                json!({
                    "ok": false,
                    "code": "skipped",
                    "error": format!("Skipped after batch failure at index {failed}"),
                    "diffText": "",
                })
            } else if response_ok {
                json!({ "ok": true, "code": "ok", "error": null, "diffText": "" })
            } else {
                json!({ "ok": false, "code": "device_error", "error": response_error.clone(), "diffText": "" })
            };
            if index + 1 == total {
                let has_diff = result
                    .get("diffText")
                    .and_then(Json::as_str)
                    .map(|s| !s.is_empty())
                    .unwrap_or(false);
                if !has_diff && !top_diff.is_empty() {
                    result["diffText"] = json!(top_diff.chars().take(300).collect::<String>());
                }
            }
            let ok = result.get("ok").and_then(Json::as_bool).unwrap_or(false);
            let code = result
                .get("code")
                .and_then(Json::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(if ok { "ok" } else { "device_error" });
            let err = result
                .get("error")
                .and_then(Json::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let diff = result
                .get("diffText")
                .and_then(Json::as_str)
                .map(|s| s.chars().take(300).collect::<String>());
            self.logs.push(json!({
                "action": item.tool,
                "ok": ok,
                "code": code,
                "error": err,
                "diffText": diff,
            }));
            self.actions.push(ActionRecord {
                tool: item.tool,
                action: item.action,
                result,
                step: item.step,
                target: item.target,
            });
        }
        self.dirty = true;
    }

    fn node_value(n: &super::ui::UiNode) -> SVal {
        let mut map = BTreeMap::new();
        map.insert("index".into(), SVal::Num(n.id as f64));
        map.insert("label".into(), SVal::Str(n.label.clone()));
        map.insert("desc".into(), SVal::Str(n.desc.clone()));
        map.insert("id".into(), SVal::Str(n.res_id.clone()));
        map.insert("class".into(), SVal::Str(n.short_class().to_string()));
        map.insert("clickable".into(), SVal::Bool(n.clickable));
        map.insert("editable".into(), SVal::Bool(n.editable));
        map.insert("scrollable".into(), SVal::Bool(n.scrollable));
        map.insert("focused".into(), SVal::Bool(n.focused));
        map.insert(
            "checked".into(),
            match n.checked {
                Some(v) => SVal::Bool(v),
                None => SVal::Null,
            },
        );
        map.insert("x".into(), SVal::Num(n.bounds.center_x() as f64));
        map.insert("y".into(), SVal::Num(n.bounds.center_y() as f64));
        SVal::Object(map)
    }

    fn ui_value(&self) -> SVal {
        let mut map = BTreeMap::new();
        let Some(st) = &self.state else {
            return SVal::Null;
        };
        map.insert("package".into(), SVal::Str(st.package_name.clone()));
        map.insert("width".into(), SVal::Num(st.screen_width as f64));
        map.insert("height".into(), SVal::Num(st.screen_height as f64));
        map.insert("count".into(), SVal::Num(st.nodes.len() as f64));
        // Include every node (not just labeled ones) so array position + 1
        // matches the node index the model sees, up to the same cap as the
        // phone snapshot.
        let nodes: Vec<SVal> = st
            .nodes
            .iter()
            .take(200)
            .map(Self::node_value)
            .collect();
        map.insert("nodes".into(), SVal::Array(nodes));
        SVal::Object(map)
    }

    fn label_matches(node: &super::ui::UiNode, needle_lower: &str) -> bool {
        super::ui::node_matches_text(node, needle_lower)
    }

    fn find_index(&mut self, needle: &str) -> Result<f64, String> {
        self.ensure_state()?;
        let needle_lower = needle.to_lowercase();
        let found = self
            .state
            .as_ref()
            .and_then(|st| {
                // Prefer non-editable nodes so searching for the text currently
                // typed into a search box selects the result, not the input.
                st.nodes
                    .iter()
                    .find(|n| !n.editable && Self::label_matches(n, &needle_lower))
                    .or_else(|| {
                        st.nodes
                            .iter()
                            .find(|n| Self::label_matches(n, &needle_lower))
                    })
                    .map(|n| n.id as f64)
            })
            .unwrap_or(-1.0);
        Ok(found)
    }

    fn action(&mut self, tool: &str, action: Json) -> Result<bool, String> {
        let step = step_from_action(&action);
        self.action_with_step(tool, action, step, None)
    }

    fn action_with_step(
        &mut self,
        tool: &str,
        action: Json,
        step: String,
        target: Option<Json>,
    ) -> Result<bool, String> {
        if self.actions.len() + self.pending.len() >= self.max_actions {
            return Err(format!(
                "Action limit reached ({}) for this code block",
                self.max_actions
            ));
        }
        if self.batch && self.defer_action && is_batchable_action(&action) {
            self.pending.push(PendingAction {
                tool: tool.to_string(),
                action,
                step,
                target,
            });
            return Ok(true);
        }
        self.flush_batch();
        let result = match self.backend.act(&action) {
            Ok(v) => v,
            Err(e) => json!({ "ok": false, "error": e }),
        };
        let ok = result.get("ok").and_then(Json::as_bool).unwrap_or(false);
        let code = result
            .get("code")
            .and_then(Json::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| if ok { "ok".to_string() } else { "device_error".to_string() });
        let mut err = result
            .get("error")
            .and_then(Json::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        if !ok && (tool == "scroll" || tool == "scroll_to") {
            let reason = err.as_deref().unwrap_or("no_change");
            let needs_format = !reason.contains("scroll_failed reason=");
            if needs_format {
                let s_code = match reason.to_lowercase().as_str() {
                    r if r.contains("no_scrollable") || r.contains("no scrollable") => "no_scrollable_node",
                    r if r.contains("end_of_list") || r.contains("end of list") => "end_of_list",
                    r if r.contains("gesture") => "gesture_failed",
                    _ => "no_change",
                };
                if let Some(st) = &self.state {
                    err = Some(format_scroll_failure(s_code, st));
                }
            }
        }
        let diff = result
            .get("diffText")
            .and_then(Json::as_str)
            .map(|s| s.chars().take(300).collect::<String>());
        self.logs.push(json!({
            "action": tool,
            "ok": ok,
            "code": code,
            "error": err,
            "diffText": diff,
        }));
        self.actions.push(ActionRecord {
            tool: tool.to_string(),
            action,
            result,
            step,
            target,
        });
        self.dirty = true;
        if ok {
            self.consecutive_failures = 0;
        } else {
            self.consecutive_failures += 1;
            if self.consecutive_failures >= MAX_CONSECUTIVE_FAILURES {
                return Err(err.unwrap_or_else(|| {
                    format!("Stopped after {MAX_CONSECUTIVE_FAILURES} consecutive failed actions")
                }));
            }
        }
        Ok(ok)
    }

    fn indexed_action(
        &mut self,
        tool: &str,
        index: f64,
        text: Option<&str>,
    ) -> Result<bool, String> {
        let idx = index as u64;
        if (idx as f64 - index).abs() > 0.0001 || idx == 0 {
            return Err(format!("{tool} index must be a positive integer"));
        }
        let reuse_state = self.batch && !self.pending.is_empty() && self.state.is_some();
        if !reuse_state {
            self.ensure_state()?;
        }
        let info = self.state.as_ref().and_then(|st| {
            let n = st.nodes.iter().find(|n| u64::from(n.id) == idx)?;
            let res_count = if n.res_id.trim().is_empty() {
                0
            } else {
                st.nodes
                    .iter()
                    .filter(|other| other.res_id == n.res_id)
                    .count()
            };
            Some((
                n.id,
                n.cls.clone(),
                n.res_id.clone(),
                n.label.clone(),
                n.desc.clone(),
                n.clickable,
                n.editable,
                n.bounds.center_x(),
                n.bounds.center_y(),
                res_count,
                st.screen_width,
                st.screen_height,
            ))
        });
        let Some((
            id,
            cls,
            res_id,
            label_raw,
            desc_raw,
            clickable,
            editable,
            cx,
            cy,
            res_count,
            sw,
            sh,
        )) = info
        else {
            self.logs.push(json!({
                "action": tool,
                "ok": false,
                "code": "not_found",
                "error": format!("Index {idx} is not present in the latest UI state; call ui() or find() again"),
            }));
            return Ok(false);
        };
        let canvas_node = matches!(cls.as_str(), "OCR" | "VisualBox" | "Template" | "Icon");
        let label = {
            let l = label_raw.trim();
            if l.is_empty() {
                desc_raw.trim().to_string()
            } else {
                l.to_string()
            }
        };
        let safe_label = !label.is_empty()
            && !label.contains(['|', '=', '\n', '\r'])
            && label.chars().count() <= 80;
        let safe_res = !res_id.trim().is_empty()
            && !res_id.contains(['|', '=', '\n', '\r']);
        let role = if editable {
            "edit"
        } else if clickable {
            "btn"
        } else {
            "exact"
        };
        let selector = if safe_res && res_count == 1 {
            format!("id:{}", res_id.trim())
        } else if safe_label {
            format!("{role}:{label}")
        } else if safe_res {
            format!("id:{}", res_id.trim())
        } else {
            format!("#{id}")
        };
        let (action, step) = if canvas_node && tool != "fill" {
            (
                json!({ "type": "tap", "x": cx, "y": cy }),
                format!("tap:{cx},{cy}"),
            )
        } else {
            match tool {
                "click" => (
                    json!({ "type": "click", "selector": selector }),
                    format!("click:{selector}"),
                ),
                "long_click" => (
                    json!({ "type": "long_click", "selector": selector }),
                    format!("long_click:{selector}"),
                ),
                "fill" => {
                    let value = text.unwrap_or("");
                    (
                        json!({ "type": "fill", "selector": selector, "text": value }),
                        format!("fill:{selector}={value}"),
                    )
                }
                _ => return Err(format!("Unknown indexed action '{tool}'")),
            }
        };
        let target = json!({
            "index": id,
            "resId": res_id,
            "label": label_raw,
            "desc": desc_raw,
            "class": cls,
            "clickable": clickable,
            "editable": editable,
            "x": cx,
            "y": cy,
            "screenWidth": sw,
            "screenHeight": sh,
        });
        self.action_with_step(tool, action, step, Some(target))
    }

    fn call_builtin(&mut self, name: &str, args: Vec<SVal>) -> Result<SVal, String> {
        let str_arg = |idx: usize| -> Result<String, String> {
            match args.get(idx) {
                Some(SVal::Str(s)) => Ok(s.clone()),
                Some(other) => Ok(other.display()),
                None => Err(format!("{name} requires argument {}", idx + 1)),
            }
        };
        let num_arg = |idx: usize| -> Result<f64, String> {
            match args.get(idx) {
                Some(v) => v.as_num(),
                None => Err(format!("{name} requires argument {}", idx + 1)),
            }
        };
        match name {
            "ui" | "observe" => {
                self.observe_fresh()?;
                Ok(self.ui_value())
            }
            "find" => {
                let needle = str_arg(0)?;
                Ok(SVal::Num(self.find_index(&needle)?))
            }
            "find_all" => {
                let needle = str_arg(0)?.to_lowercase();
                self.ensure_state()?;
                let ids: Vec<SVal> = self
                    .state
                    .as_ref()
                    .map(|st| {
                        let matches: Vec<&super::ui::UiNode> = st
                            .nodes
                            .iter()
                            .filter(|n| Self::label_matches(n, &needle))
                            .collect();
                        let mut ordered: Vec<&super::ui::UiNode> = matches
                            .iter()
                            .copied()
                            .filter(|n| !n.editable)
                            .collect();
                        ordered.extend(matches.iter().copied().filter(|n| n.editable));
                        ordered
                            .into_iter()
                            .map(|n| SVal::Num(n.id as f64))
                            .collect()
                    })
                    .unwrap_or_default();
                Ok(SVal::Array(ids))
            }
            "click" => match args.first() {
                Some(SVal::Str(label)) => {
                    let sel = label.trim().to_string();
                    if sel.is_empty() {
                        return Err("click requires non-empty selector".to_string());
                    }
                    Ok(SVal::Bool(
                        self.action("click", json!({ "type": "click", "selector": sel }))?,
                    ))
                }
                _ => {
                    let idx = num_arg(0)?;
                    Ok(SVal::Bool(self.indexed_action("click", idx, None)?))
                }
            },
            "long_click" => match args.first() {
                Some(SVal::Str(label)) => {
                    let sel = label.trim().to_string();
                    if sel.is_empty() {
                        return Err("long_click requires non-empty selector".to_string());
                    }
                    Ok(SVal::Bool(self.action(
                        "long_click",
                        json!({ "type": "long_click", "selector": sel }),
                    )?))
                }
                _ => {
                    let idx = num_arg(0)?;
                    Ok(SVal::Bool(self.indexed_action("long_click", idx, None)?))
                }
            },
            "fill" => {
                let text = str_arg(1)?;
                match args.first() {
                    Some(SVal::Str(label)) => {
                        let sel = label.trim().to_string();
                        if sel.is_empty() {
                            return Err("fill requires non-empty selector".to_string());
                        }
                        Ok(SVal::Bool(self.action(
                            "fill",
                            json!({ "type": "fill", "selector": sel, "text": text }),
                        )?))
                    }
                    _ => {
                        let idx = num_arg(0)?;
                        Ok(SVal::Bool(self.indexed_action("fill", idx, Some(&text))?))
                    }
                }
            }
            "scroll_to" => {
                let target = str_arg(0)?;
                let dir = args
                    .get(1)
                    .map(|v| v.display())
                    .unwrap_or_else(|| "down".to_string());
                Ok(SVal::Bool(self.action(
                    "scroll_to",
                    json!({ "type": "scroll_to", "selector": target, "direction": dir }),
                )?))
            }
            "tap" => {
                let x = num_arg(0)?;
                let y = num_arg(1)?;
                Ok(SVal::Bool(
                    self.action("tap", json!({ "type": "tap", "x": x, "y": y }))?,
                ))
            }
            "tap_pct" => {
                let x = num_arg(0)?;
                let y = num_arg(1)?;
                Ok(SVal::Bool(
                    self.action("tap_pct", json!({ "type": "tap_pct", "xPct": x, "yPct": y }))?,
                ))
            }
            "drag" => {
                let x1 = num_arg(0)?;
                let y1 = num_arg(1)?;
                let x2 = num_arg(2)?;
                let y2 = num_arg(3)?;
                let ms = args
                    .get(4)
                    .and_then(|v| v.as_num().ok())
                    .unwrap_or(300.0)
                    .clamp(50.0, 10_000.0);
                Ok(SVal::Bool(self.action(
                    "drag",
                    json!({
                        "type": "drag",
                        "path": format!("{x1},{y1};{x2},{y2}"),
                        "durationMs": ms as u64
                    }),
                )?))
            }
            "swipe" | "scroll" => {
                let first_num = args.first().and_then(|v| v.as_num().ok());
                if name == "drag" || (args.len() >= 4 && first_num.is_some()) {
                    let x1 = num_arg(0)?;
                    let y1 = num_arg(1)?;
                    let x2 = num_arg(2)?;
                    let y2 = num_arg(3)?;
                    let ms = args
                        .get(4)
                        .and_then(|v| v.as_num().ok())
                        .unwrap_or(300.0)
                        .clamp(50.0, 10_000.0);
                    return Ok(SVal::Bool(self.action(
                        "drag",
                        json!({
                            "type": "drag",
                            "path": format!("{x1},{y1};{x2},{y2}"),
                            "durationMs": ms as u64
                        }),
                    )?));
                }
                let dir = str_arg(0)?.to_lowercase();
                if dir != "up" && dir != "down" {
                    return Err("scroll direction must be 'up' or 'down'".to_string());
                }
                Ok(SVal::Bool(self.action(
                    "scroll",
                    json!({ "type": "scroll", "direction": dir }),
                )?))
            }
            "launch" => {
                let app = str_arg(0)?;
                Ok(SVal::Bool(
                    self.action("launch", json!({ "type": "launch", "selector": app }))?,
                ))
            }
            "open_url" => {
                let url = str_arg(0)?;
                Ok(SVal::Bool(
                    self.action("open_url", json!({ "type": "open_url", "selector": url }))?,
                ))
            }
            "press" | "press_key" => {
                let key = str_arg(0)?.to_lowercase();
                let kind = match key.as_str() {
                    "back" => "back",
                    "home" => "home",
                    "recents" => "recents",
                    "enter" => "press_enter",
                    "hide_keyboard" => "hide_keyboard",
                    other => return Err(format!("Unsupported key '{other}'")),
                };
                Ok(SVal::Bool(
                    self.action(kind, json!({ "type": kind }))?,
                ))
            }
            "ask_human" => {
                let reason = args
                    .first()
                    .map(|v| v.display())
                    .unwrap_or_else(|| "Needs human input".to_string());
                Ok(SVal::Bool(self.action(
                    "hitl",
                    json!({ "type": "hitl", "selector": reason }),
                )?))
            }
            "wait" => {
                self.flush_batch();
                let ms = args
                    .first()
                    .and_then(|v| v.as_num().ok())
                    .unwrap_or(1000.0)
                    .clamp(50.0, 10_000.0) as u64;
                let remaining_dur = self.deadline.saturating_duration_since(Instant::now());
                if remaining_dur.is_zero() {
                    return Err(format!("Script timed out after {} ms", self.timeout_ms));
                }
                let remaining_ms = ((remaining_dur.as_nanos() + 999_999) / 1_000_000) as u64;
                let sleep_for = ms.min(remaining_ms);
                self.backend.sleep_ms(sleep_for);
                if Instant::now() >= self.deadline {
                    return Err(format!("Script timed out after {} ms", self.timeout_ms));
                }
                Ok(SVal::Bool(true))
            }
            "wait_for_text" => {
                self.flush_batch();
                let needle = str_arg(0)?.to_lowercase();
                let timeout_ms = args
                    .get(1)
                    .and_then(|v| v.as_num().ok())
                    .unwrap_or(5000.0)
                    .clamp(100.0, 30_000.0);
                let deadline = Instant::now() + Duration::from_millis(timeout_ms as u64);
                loop {
                    self.tick()?;
                    if self.observations >= self.max_observations {
                        self.dirty = true;
                        return Err(format!(
                            "Observation limit reached ({}) in one script",
                            self.max_observations
                        ));
                    }
                    let matched = self.backend.observe_text(&needle)?;
                    self.observations += 1;
                    if let Some(st) = matched {
                        self.state = Some(st);
                        self.dirty = false;
                        return Ok(SVal::Bool(true));
                    }
                    self.dirty = true;
                    if Instant::now() >= deadline {
                        return Ok(SVal::Bool(false));
                    }
                    self.backend.sleep_ms(250);
                }
            }
            "log" | "print" => {
                let val = args.first().cloned().unwrap_or(SVal::Null);
                self.logs.push(val.to_json());
                Ok(SVal::Null)
            }
            "complete" => {
                let success = args.first().map(|v| v.truthy()).unwrap_or(false);
                let message = args
                    .get(1)
                    .map(|v| v.display())
                    .unwrap_or_default();
                self.completion = Some((success, message));
                Ok(SVal::Null)
            }
            "lower" => Ok(SVal::Str(str_arg(0)?.to_lowercase())),
            "upper" => Ok(SVal::Str(str_arg(0)?.to_uppercase())),
            "contains" | "includes" => {
                let hay = str_arg(0)?.to_lowercase();
                let needle = str_arg(1)?.to_lowercase();
                Ok(SVal::Bool(hay.contains(&needle)))
            }
            "len" => match args.first() {
                Some(SVal::Array(a)) => Ok(SVal::Num(a.len() as f64)),
                Some(SVal::Str(s)) => Ok(SVal::Num(s.chars().count() as f64)),
                Some(SVal::Object(o)) => Ok(SVal::Num(o.len() as f64)),
                _ => Ok(SVal::Num(0.0)),
            },
            _ => Err(format!("Unknown function '{name}'")),
        }
    }

    fn eval_expr(
        &mut self,
        expr: &Expr,
        vars: &mut HashMap<String, SVal>,
    ) -> Result<SVal, String> {
        self.tick()?;
        match expr {
            Expr::Num(n) => Ok(SVal::Num(*n)),
            Expr::Str(s) => Ok(SVal::Str(s.clone())),
            Expr::Template(parts) => {
                let mut out = String::new();
                for part in parts {
                    match part {
                        TemplatePart::Text(t) => out.push_str(t),
                        TemplatePart::Expr(e) => out.push_str(&self.eval_expr(e, vars)?.display()),
                    }
                }
                Ok(SVal::Str(out))
            }
            Expr::Bool(b) => Ok(SVal::Bool(*b)),
            Expr::Null => Ok(SVal::Null),
            Expr::Var(name) => vars
                .get(name)
                .cloned()
                .ok_or_else(|| format!("Unknown variable '{name}'")),
            Expr::Array(items) => {
                let mut out = Vec::with_capacity(items.len());
                for it in items {
                    out.push(self.eval_expr(it, vars)?);
                }
                Ok(SVal::Array(out))
            }
            Expr::Unary(op, inner) => {
                let v = self.eval_expr(inner, vars)?;
                match op.as_str() {
                    "!" => Ok(SVal::Bool(!v.truthy())),
                    "-" => Ok(SVal::Num(-v.as_num()?)),
                    "+" => Ok(SVal::Num(v.as_num()?)),
                    other => Err(format!("Unsupported unary operator '{other}'")),
                }
            }
            Expr::Binary(op, left, right) => {
                if op == "&&" {
                    let l = self.eval_expr(left, vars)?;
                    return if l.truthy() {
                        self.eval_expr(right, vars)
                    } else {
                        Ok(l)
                    };
                }
                if op == "||" {
                    let l = self.eval_expr(left, vars)?;
                    return if l.truthy() {
                        Ok(l)
                    } else {
                        self.eval_expr(right, vars)
                    };
                }
                let l = self.eval_expr(left, vars)?;
                let r = self.eval_expr(right, vars)?;
                match op.as_str() {
                    "+" => {
                        if matches!(l, SVal::Str(_)) || matches!(r, SVal::Str(_)) {
                            Ok(SVal::Str(format!("{}{}", l.display(), r.display())))
                        } else {
                            Ok(SVal::Num(l.as_num()? + r.as_num()?))
                        }
                    }
                    "-" => Ok(SVal::Num(l.as_num()? - r.as_num()?)),
                    "*" => Ok(SVal::Num(l.as_num()? * r.as_num()?)),
                    "/" => {
                        let rn = r.as_num()?;
                        if rn == 0.0 {
                            Err("Division by zero".to_string())
                        } else {
                            Ok(SVal::Num(l.as_num()? / rn))
                        }
                    }
                    "%" => {
                        let rn = r.as_num()?;
                        if rn == 0.0 {
                            Err("Division by zero".to_string())
                        } else {
                            Ok(SVal::Num(l.as_num()? % rn))
                        }
                    }
                    "==" | "===" => Ok(SVal::Bool(values_equal(&l, &r))),
                    "!=" | "!==" => Ok(SVal::Bool(!values_equal(&l, &r))),
                    "<" | "<=" | ">" | ">=" => {
                        let ord = match (&l, &r) {
                            (SVal::Str(a), SVal::Str(b)) => a.partial_cmp(b),
                            _ => l.as_num()?.partial_cmp(&r.as_num()?),
                        };
                        let res = match (op.as_str(), ord) {
                            ("<", Some(std::cmp::Ordering::Less)) => true,
                            ("<=", Some(std::cmp::Ordering::Less | std::cmp::Ordering::Equal)) => true,
                            (">", Some(std::cmp::Ordering::Greater)) => true,
                            (">=", Some(std::cmp::Ordering::Greater | std::cmp::Ordering::Equal)) => true,
                            _ => false,
                        };
                        Ok(SVal::Bool(res))
                    }
                    other => Err(format!("Unsupported operator '{other}'")),
                }
            }
            Expr::Ternary(cond, yes, no) => {
                if self.eval_expr(cond, vars)?.truthy() {
                    self.eval_expr(yes, vars)
                } else {
                    self.eval_expr(no, vars)
                }
            }
            Expr::Call(name, args) => {
                let mut values = Vec::with_capacity(args.len());
                for a in args {
                    values.push(self.eval_expr(a, vars)?);
                }
                self.call_builtin(name, values)
            }
            Expr::Index(obj, idx) => {
                let base = self.eval_expr(obj, vars)?;
                let key = self.eval_expr(idx, vars)?;
                match (base, key) {
                    (SVal::Array(a), k) => {
                        let i = k.as_num()? as i64;
                        if i < 0 || i as usize >= a.len() {
                            Ok(SVal::Null)
                        } else {
                            Ok(a[i as usize].clone())
                        }
                    }
                    (SVal::Object(o), k) => Ok(o.get(&k.display()).cloned().unwrap_or(SVal::Null)),
                    (SVal::Str(s), k) => {
                        let i = k.as_num()? as i64;
                        Ok(s.chars()
                            .nth(i.max(0) as usize)
                            .map(|c| SVal::Str(c.to_string()))
                            .unwrap_or(SVal::Null))
                    }
                    _ => Ok(SVal::Null),
                }
            }
            Expr::MethodCall(obj, method, args) => {
                let mut values = Vec::with_capacity(args.len());
                for a in args {
                    values.push(self.eval_expr(a, vars)?);
                }
                let base = self.eval_expr(obj, vars)?;
                let m = method.as_str();
                match base {
                    SVal::Array(mut arr) => match m {
                        "push" => {
                            arr.extend(values);
                            let len = arr.len() as f64;
                            if let Expr::Var(name) = obj.as_ref() {
                                vars.insert(name.clone(), SVal::Array(arr));
                            }
                            Ok(SVal::Num(len))
                        }
                        "join" => {
                            let sep = values
                                .first()
                                .map(|v| v.display())
                                .unwrap_or_else(|| ",".to_string());
                            Ok(SVal::Str(
                                arr.iter().map(|v| v.display()).collect::<Vec<_>>().join(&sep),
                            ))
                        }
                        "includes" => {
                            let needle = values.first().cloned().unwrap_or(SVal::Null);
                            Ok(SVal::Bool(arr.iter().any(|v| values_equal(v, &needle))))
                        }
                        "indexOf" => {
                            let needle = values.first().cloned().unwrap_or(SVal::Null);
                            let idx = arr
                                .iter()
                                .position(|v| values_equal(v, &needle))
                                .map(|i| i as f64)
                                .unwrap_or(-1.0);
                            Ok(SVal::Num(idx))
                        }
                        "slice" => {
                            let start = values
                                .first()
                                .and_then(|v| v.as_num().ok())
                                .unwrap_or(0.0)
                                .max(0.0) as usize;
                            let end = values
                                .get(1)
                                .and_then(|v| v.as_num().ok())
                                .map(|n| n.max(0.0) as usize)
                                .unwrap_or(arr.len());
                            let slice: Vec<SVal> =
                                arr.iter().skip(start).take(end.saturating_sub(start)).cloned().collect();
                            Ok(SVal::Array(slice))
                        }
                        "pop" => {
                            let popped = arr.pop().unwrap_or(SVal::Null);
                            if let Expr::Var(name) = obj.as_ref() {
                                vars.insert(name.clone(), SVal::Array(arr));
                            }
                            Ok(popped)
                        }
                        other => Err(format!("Unsupported array method '{other}'")),
                    },
                    SVal::Str(s) => match m {
                        "toLowerCase" => Ok(SVal::Str(s.to_lowercase())),
                        "toUpperCase" => Ok(SVal::Str(s.to_uppercase())),
                        "trim" => Ok(SVal::Str(s.trim().to_string())),
                        "includes" | "contains" => {
                            let needle = values
                                .first()
                                .map(|v| v.display())
                                .unwrap_or_default()
                                .to_lowercase();
                            Ok(SVal::Bool(s.to_lowercase().contains(&needle)))
                        }
                        "indexOf" => {
                            let needle = values
                                .first()
                                .map(|v| v.display())
                                .unwrap_or_default();
                            Ok(SVal::Num(s.find(&needle).map(|i| i as f64).unwrap_or(-1.0)))
                        }
                        "startsWith" => {
                            let needle = values.first().map(|v| v.display()).unwrap_or_default();
                            Ok(SVal::Bool(s.starts_with(&needle)))
                        }
                        "endsWith" => {
                            let needle = values.first().map(|v| v.display()).unwrap_or_default();
                            Ok(SVal::Bool(s.ends_with(&needle)))
                        }
                        "split" => {
                            let sep = values
                                .first()
                                .map(|v| v.display())
                                .unwrap_or_else(|| ",".to_string());
                            Ok(SVal::Array(
                                s.split(&sep).map(|p| SVal::Str(p.to_string())).collect(),
                            ))
                        }
                        other => Err(format!("Unsupported string method '{other}'")),
                    },
                    SVal::Object(o) => match m {
                        "hasOwnProperty" | "includes" => {
                            let key = values.first().map(|v| v.display()).unwrap_or_default();
                            Ok(SVal::Bool(o.contains_key(&key)))
                        }
                        "keys" => Ok(SVal::Array(
                            o.keys().map(|k| SVal::Str(k.clone())).collect(),
                        )),
                        other => Err(format!("Unsupported object method '{other}'")),
                    },
                    other => Err(format!(
                        "Cannot call method '{m}' on {}",
                        other.display()
                    )),
                }
            }
            Expr::Member(obj, name) => {
                let base = self.eval_expr(obj, vars)?;
                match base {
                    SVal::Object(o) => {
                        if name == "length" {
                            Ok(SVal::Num(o.len() as f64))
                        } else {
                            Ok(o.get(name).cloned().unwrap_or(SVal::Null))
                        }
                    }
                    SVal::Array(a) => {
                        if name == "length" {
                            Ok(SVal::Num(a.len() as f64))
                        } else {
                            Err(format!("Unsupported array property '{name}'"))
                        }
                    }
                    SVal::Str(s) => {
                        if name == "length" {
                            Ok(SVal::Num(s.chars().count() as f64))
                        } else {
                            Err(format!("Unsupported string property '{name}' (use lower/contains)"))
                        }
                    }
                    other => Err(format!(
                        "Cannot read property '{name}' of {}",
                        other.display()
                    )),
                }
            }
        }
    }

    fn exec_block(
        &mut self,
        stmts: &[Stmt],
        vars: &mut HashMap<String, SVal>,
    ) -> Result<Flow, String> {
        for stmt in stmts {
            if self.completion.is_some() {
                return Ok(Flow::Return(SVal::Null));
            }
            let bare_action = self.batch
                && matches!(stmt, Stmt::Expr(Expr::Call(name, _)) if is_action_builtin(name));
            if self.batch && !bare_action {
                self.flush_batch();
            }
            let flow = if bare_action {
                self.defer_action = true;
                let result = self.exec_stmt(stmt, vars);
                self.defer_action = false;
                result?
            } else {
                self.exec_stmt(stmt, vars)?
            };
            if !matches!(flow, Flow::Normal) {
                return Ok(flow);
            }
            if self.completion.is_some() {
                return Ok(Flow::Return(SVal::Null));
            }
        }
        Ok(Flow::Normal)
    }

    fn exec_stmt(&mut self, stmt: &Stmt, vars: &mut HashMap<String, SVal>) -> Result<Flow, String> {
        self.tick()?;
        let result = self.exec_stmt_body(stmt, vars);
        if result.is_err() && self.failed_statement.is_none() {
            self.failed_statement = Some(stmt_source(stmt));
        }
        result
    }

    fn exec_stmt_body(&mut self, stmt: &Stmt, vars: &mut HashMap<String, SVal>) -> Result<Flow, String> {
        match stmt {
            Stmt::Let(name, expr) => {
                let val = self.eval_expr(expr, vars)?;
                vars.insert(name.clone(), val);
                Ok(Flow::Normal)
            }
            Stmt::Assign(name, op, expr) => {
                let rhs = self.eval_expr(expr, vars)?;
                let current = vars.get(name).cloned().unwrap_or(SVal::Null);
                let next = match op.as_str() {
                    "=" => rhs,
                    "+=" => match (&current, &rhs) {
                        (SVal::Str(_), _) | (_, SVal::Str(_)) => {
                            SVal::Str(format!("{}{}", current.display(), rhs.display()))
                        }
                        _ => SVal::Num(current.as_num()? + rhs.as_num()?),
                    },
                    "-=" => SVal::Num(current.as_num()? - rhs.as_num()?),
                    _ => return Err(format!("Unsupported assignment operator '{op}'")),
                };
                vars.insert(name.clone(), next);
                Ok(Flow::Normal)
            }
            Stmt::Update(name, delta) => {
                let current = vars
                    .get(name)
                    .cloned()
                    .ok_or_else(|| format!("Unknown variable '{name}'"))?;
                let next = current.as_num()? + delta;
                vars.insert(name.clone(), SVal::Num(next));
                Ok(Flow::Normal)
            }
            Stmt::Expr(expr) => {
                self.eval_expr(expr, vars)?;
                Ok(Flow::Normal)
            }
            Stmt::If(cond, then, els) => {
                if self.eval_expr(cond, vars)?.truthy() {
                    self.exec_block(then, vars)
                } else {
                    self.exec_block(els, vars)
                }
            }
            Stmt::While(cond, body) => {
                let mut iters = 0u64;
                loop {
                    self.tick()?;
                    iters += 1;
                    if iters > MAX_LOOP_ITERS {
                        return Err(format!("Loop iteration limit reached ({MAX_LOOP_ITERS})"));
                    }
                    if self.completion.is_some() {
                        return Ok(Flow::Normal);
                    }
                    if !self.eval_expr(cond, vars)?.truthy() {
                        break;
                    }
                    match self.exec_block(body, vars)? {
                        Flow::Break => break,
                        Flow::Continue | Flow::Normal => {}
                        Flow::Return(v) => return Ok(Flow::Return(v)),
                    }
                }
                Ok(Flow::Normal)
            }
            Stmt::For(init, cond, update, body) => {
                if let Some(init) = init {
                    let _ = self.exec_stmt(init, vars)?;
                }
                let mut iters = 0u64;
                loop {
                    self.tick()?;
                    iters += 1;
                    if iters > MAX_LOOP_ITERS {
                        return Err(format!("Loop iteration limit reached ({MAX_LOOP_ITERS})"));
                    }
                    if self.completion.is_some() {
                        return Ok(Flow::Normal);
                    }
                    if let Some(cond) = cond {
                        if !self.eval_expr(cond, vars)?.truthy() {
                            break;
                        }
                    }
                    match self.exec_block(body, vars)? {
                        Flow::Break => break,
                        Flow::Return(v) => return Ok(Flow::Return(v)),
                        Flow::Continue | Flow::Normal => {}
                    }
                    if let Some(update) = update {
                        let _ = self.exec_stmt(update, vars)?;
                    }
                }
                Ok(Flow::Normal)
            }
            Stmt::ForOf(name, iter_expr, body) => {
                let val = self.eval_expr(iter_expr, vars)?;
                let items: Vec<SVal> = match val {
                    SVal::Array(arr) => arr,
                    SVal::Str(s) => s.chars().map(|c| SVal::Str(c.to_string())).collect(),
                    _ => return Err("for...of requires an array or string".to_string()),
                };
                let mut iters = 0u64;
                for item in items {
                    self.tick()?;
                    iters += 1;
                    if iters > MAX_LOOP_ITERS {
                        return Err(format!("Loop iteration limit reached ({MAX_LOOP_ITERS})"));
                    }
                    if self.completion.is_some() {
                        return Ok(Flow::Normal);
                    }
                    vars.insert(name.clone(), item);
                    match self.exec_block(body, vars)? {
                        Flow::Break => break,
                        Flow::Return(v) => return Ok(Flow::Return(v)),
                        Flow::Continue | Flow::Normal => {}
                    }
                }
                Ok(Flow::Normal)
            }
            Stmt::ForIn(name, obj_expr, body) => {
                let val = self.eval_expr(obj_expr, vars)?;
                let keys: Vec<String> = match val {
                    SVal::Object(map) => map.into_keys().collect(),
                    SVal::Array(arr) => (0..arr.len()).map(|i| i.to_string()).collect(),
                    _ => return Err("for...in requires an object or array".to_string()),
                };
                let mut iters = 0u64;
                for key in keys {
                    self.tick()?;
                    iters += 1;
                    if iters > MAX_LOOP_ITERS {
                        return Err(format!("Loop iteration limit reached ({MAX_LOOP_ITERS})"));
                    }
                    if self.completion.is_some() {
                        return Ok(Flow::Normal);
                    }
                    vars.insert(name.clone(), SVal::Str(key));
                    match self.exec_block(body, vars)? {
                        Flow::Break => break,
                        Flow::Return(v) => return Ok(Flow::Return(v)),
                        Flow::Continue | Flow::Normal => {}
                    }
                }
                Ok(Flow::Normal)
            }
            Stmt::Break => Ok(Flow::Break),
            Stmt::Continue => Ok(Flow::Continue),
            Stmt::Return(expr) => {
                let val = match expr {
                    Some(e) => self.eval_expr(e, vars)?,
                    None => SVal::Null,
                };
                Ok(Flow::Return(val))
            }
            Stmt::Block(stmts) => self.exec_block(stmts, vars),
            Stmt::Empty => Ok(Flow::Normal),
        }
    }
}

pub struct CodeSession<'a> {
    rt: Runtime<'a>,
    vars: HashMap<String, SVal>,
    error: Option<String>,
}

impl<'a> CodeSession<'a> {
    pub fn new(
        backend: &'a mut dyn AgentBackend,
        initial_state: &ScreenState,
        max_actions: u32,
        max_observations: u32,
        batch: bool,
    ) -> Self {
        let rt = Runtime {
            backend,
            state: Some(initial_state.clone()),
            dirty: false,
            actions: Vec::new(),
            logs: Vec::new(),
            completion: None,
            max_actions: max_actions.max(1) as usize,
            observations: 0,
            max_observations: max_observations.max(1),
            ticks: 0,
            max_ticks: MAX_TICKS,
            deadline: Instant::now() + Duration::from_millis(MAX_SCRIPT_MS),
            timeout_ms: MAX_SCRIPT_MS,
            consecutive_failures: 0,
            batch,
            pending: Vec::new(),
            defer_action: false,
            failed_statement: None,
        };
        Self {
            rt,
            vars: HashMap::new(),
            error: None,
        }
    }

    fn exec_source_inner(&mut self, source: &str) -> Result<SVal, String> {
        let tokens = tokenize(source).map_err(|e| format!("Syntax error: {e}"))?;
        let mut parser = Parser::new(tokens);
        let program = parser
            .parse_program()
            .map_err(|e| format!("Syntax error: {e}"))?;
        if program.len() == 1 {
            if let Stmt::Expr(expr) = &program[0] {
                self.rt.tick()?;
                let result = self.rt.eval_expr(expr, &mut self.vars);
                if result.is_err() && self.rt.failed_statement.is_none() {
                    self.rt.failed_statement = Some(stmt_source(&program[0]));
                }
                return result;
            }
        }
        match self.rt.exec_block(&program, &mut self.vars)? {
            Flow::Return(value) => Ok(value),
            _ => Ok(SVal::Null),
        }
    }

    fn exec_source(&mut self, source: &str) -> Result<SVal, String> {
        match self.exec_source_inner(source) {
            Ok(value) => Ok(value),
            Err(error) => {
                if self.error.is_none() {
                    self.error = Some(error.clone());
                }
                Err(error)
            }
        }
    }

    pub fn exec_stream_statement(&mut self, source: &str) -> Result<bool, String> {
        let value = self.exec_source(source)?;
        match value {
            SVal::Bool(false) => Ok(false),
            _ => Ok(true),
        }
    }

    pub fn fail(&mut self, error: String, statement: Option<String>) {
        if self.error.is_none() {
            self.error = Some(error);
        }
        if self.rt.failed_statement.is_none() {
            self.rt.failed_statement = statement;
        }
    }

    pub fn is_completed(&self) -> bool {
        self.rt.completion.is_some()
    }

    pub fn finish(mut self) -> CodeOutcome {
        if self.error.is_none() {
            if let Some(value) = self.vars.get("result") {
                self.rt.logs.push(value.to_json());
            }
        }
        self.rt.flush_batch();
        let skip_diff = self.rt.actions.iter().any(|a| {
            let act = a.action.get("type").and_then(serde_json::Value::as_str).unwrap_or("");
            act == "launch" || act == "open_url"
        });
        CodeOutcome {
            ok: self.error.is_none(),
            error: self.error,
            failed_statement: self.rt.failed_statement,
            logs: self.rt.logs,
            actions: self.rt.actions,
            completed: self.rt.completion,
            observations: self.rt.observations,
            skip_diff,
        }
    }
}

pub fn format_scroll_failure(reason: &str, screen: &ScreenState) -> String {
    let hint = match reason {
        "no_scrollable_node" => "no scrollable view on screen; try tapping a tab or going back",
        "end_of_list" => "already at the end; try another target or scroll the other way",
        "gesture_failed" => "scroll gesture was rejected; try drag or wait",
        _ => "screen did not move; already at the end or scroll area missed",
    };
    let mut labels: Vec<String> = Vec::new();
    for node in &screen.nodes {
        let text = if !node.label.trim().is_empty() {
            node.label.trim()
        } else {
            node.desc.trim()
        };
        if !text.is_empty() && !labels.iter().any(|existing| existing == text) {
            labels.push(text.to_string());
            if labels.len() >= 20 {
                break;
            }
        }
    }
    let label_str = if labels.is_empty() {
        "(none)".to_string()
    } else {
        labels.join(", ")
    };
    format!("scroll_failed reason={reason} hint=\"{hint}\" visible=[{label_str}]")
}

#[cfg(test)]
pub fn execute_code(
    backend: &mut dyn AgentBackend,
    initial_state: &ScreenState,
    code: &str,
    max_actions: u32,
) -> CodeOutcome {
    execute_code_opts(backend, initial_state, code, max_actions, false)
}

#[cfg(test)]
pub fn execute_code_opts(
    backend: &mut dyn AgentBackend,
    initial_state: &ScreenState,
    code: &str,
    max_actions: u32,
    batch: bool,
) -> CodeOutcome {
    execute_code_with_limits(
        backend,
        initial_state,
        code,
        max_actions,
        MAX_OBSERVATIONS,
        batch,
    )
}

pub fn execute_code_with_limits(
    backend: &mut dyn AgentBackend,
    initial_state: &ScreenState,
    code: &str,
    max_actions: u32,
    max_observations: u32,
    batch: bool,
) -> CodeOutcome {
    execute_code_with_options(
        backend,
        initial_state,
        code,
        max_actions,
        max_observations,
        MAX_SCRIPT_MS,
        batch,
    )
}

pub fn execute_code_with_options(
    backend: &mut dyn AgentBackend,
    initial_state: &ScreenState,
    code: &str,
    max_actions: u32,
    max_observations: u32,
    timeout_ms: u64,
    batch: bool,
) -> CodeOutcome {
    let clamped = timeout_ms.clamp(50, 300_000);
    let mut session = CodeSession::new(
        backend,
        initial_state,
        max_actions,
        max_observations,
        batch,
    );
    session.rt.timeout_ms = clamped;
    session.rt.deadline = Instant::now() + Duration::from_millis(clamped);
    let _ = session.exec_source(code);
    session.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::ui::{NodeBounds, UiNode};
    use std::collections::VecDeque;

    fn node(id: u32, cls: &str, label: &str, clickable: bool) -> UiNode {
        UiNode {
            id,
            cls: cls.into(),
            label: label.into(),
            bounds: NodeBounds {
                left: 0,
                top: id as i32 * 100,
                right: 200,
                bottom: id as i32 * 100 + 80,
            },
            clickable,
            editable: cls.contains("EditText"),
            ..Default::default()
        }
    }

    fn screen(labels: &[&str]) -> ScreenState {
        ScreenState {
            package_name: "com.test".into(),
            screen_width: 1080,
            screen_height: 2400,
            nodes: labels
                .iter()
                .enumerate()
                .map(|(i, l)| node(i as u32 + 1, "android.widget.TextView", l, true))
                .collect(),
            truncated_count: 0,
            snapshot_id: String::new(),
        }
    }

    struct Fake {
        states: VecDeque<ScreenState>,
        actions: Vec<Json>,
        waits: Vec<u64>,
    }
    impl AgentBackend for Fake {
        fn observe(&mut self) -> Result<ScreenState, String> {
            Ok(self.states.pop_front().unwrap_or_else(|| screen(&["Done"])))
        }
        fn act(&mut self, action: &Json) -> Result<Json, String> {
            self.actions.push(action.clone());
            Ok(json!({ "ok": true, "error": null, "diffText": "diff" }))
        }
        fn sleep_ms(&mut self, ms: u64) {
            self.waits.push(ms);
        }
    }

    fn fake(states: Vec<ScreenState>) -> Fake {
        Fake {
            states: states.into(),
            actions: vec![],
            waits: vec![],
        }
    }

    #[test]
    fn runs_loops_conditions_observations_and_actions_in_one_program() {
        let st = screen(&["Settings", "Search settings", "Wi-Fi"]);
        let mut backend = fake(vec![st.clone(), screen(&["Search settings", "About phone"])]);
        let code = r#"
            let ui = ui();
            let count = 0;
            for (let i = 0; i < ui.nodes.length; i++) {
                if (lower(ui.nodes[i].label) == "settings") {
                    count = count + 1;
                }
            }
            let idx = find("settings");
            click(idx);
            let after = ui().nodes.length;
            if (after == 2) {
                log("after=" + after + " count=" + count);
            }
            complete(true, "looped " + count);
        "#;
        let out = execute_code(&mut backend, &st, code, 10);
        assert!(out.ok, "{:?}", out.error);
        assert_eq!(out.actions.len(), 1);
        assert_eq!(out.actions[0].action["type"], "click");
        assert_eq!(out.actions[0].action["selector"], "btn:Settings");
        assert_eq!(out.actions[0].step, "click:btn:Settings");
        assert_eq!(out.completed, Some((true, "looped 1".into())));
        assert!(out.observations >= 1);
        assert!(out.logs.iter().any(|l| l.as_str().unwrap_or("") == "after=2 count=1"));
    }

    #[test]
    fn supports_array_and_string_methods() {
        let st = screen(&["Go"]);
        let mut backend = fake(vec![st.clone()]);
        let code = r#"
            let out = [];
            out.push("a");
            out.push("b");
            log(out.join("|") + ":" + out.includes("b") + ":" + out.indexOf("a"));
            log("  Hi  ".trim().toLowerCase() + ":" + "abc".startsWith("a"));
            log("a,b,c".split(",").join("-"));
        "#;
        let out = execute_code(&mut backend, &st, code, 5);
        assert!(out.ok, "{:?}", out.error);
        assert_eq!(out.logs[0], json!("a|b:true:0"));
        assert_eq!(out.logs[1], json!("hi:true"));
        assert_eq!(out.logs[2], json!("a-b-c"));
    }

    #[test]
    fn supports_while_break_continue_arrays_and_ternary() {
        let st = screen(&["Go"]);
        let mut backend = fake(vec![st.clone()]);
        let code = r#"
            let sum = 0;
            let i = 0;
            while (i < 10) {
                i++;
                if (i % 2 == 0) { continue; }
                if (i > 5) { break; }
                sum += i;
            }
            let arr = [1, 2, 3];
            let label = sum > 5 ? "big" : "small";
            log(sum + ":" + arr.length + ":" + label + ":" + contains("Hello", "ell"));
        "#;
        let out = execute_code(&mut backend, &st, code, 5);
        assert!(out.ok, "{:?}", out.error);
        // 1 + 3 + 5 = 9
        assert_eq!(out.logs[0], json!("9:3:big:true"));
    }

    #[test]
    fn reports_syntax_runtime_and_action_limit_cleanly() {
        let st = screen(&["Go"]);
        let mut backend = fake(vec![st.clone()]);
        let out = execute_code(&mut backend, &st, "let x = ;", 5);
        assert!(!out.ok);
        assert!(out.error.unwrap().contains("Syntax error"));

        let mut backend = fake(vec![st.clone()]);
        let out = execute_code(&mut backend, &st, "let x = unknown;", 5);
        assert!(!out.ok);
        assert!(out.error.unwrap().contains("Unknown variable"));

        let mut backend = fake(vec![st.clone()]);
        let code = "for (let i = 0; i < 10; i++) { click(1); }";
        let out = execute_code(&mut backend, &st, code, 2);
        assert!(!out.ok, "action limit should stop the script");
        assert_eq!(out.actions.len(), 2);
        assert!(out.error.unwrap().contains("Action limit reached"));
    }

    #[test]
    fn ui_nodes_keep_all_indices_and_find_skips_editable_for_results() {
        let mut st = screen(&["Settings", "About phone"]);
        st.nodes[0].editable = false;
        // Search screen: editable box contains the same text as a result below it.
        let mut editable = node(1, "android.widget.EditText", "About emulated device", true);
        editable.editable = true;
        let mut result = node(2, "android.widget.TextView", "About emulated device", true);
        result.editable = false;
        let mut filler = node(3, "android.widget.FrameLayout", "", false);
        filler.clickable = false;
        let st = ScreenState {
            package_name: "com.google.android.settings.intelligence".into(),
            screen_width: 1080,
            screen_height: 2400,
            nodes: vec![editable, result, filler],
            truncated_count: 0,
            snapshot_id: String::new(),
        };
        let mut backend = fake(vec![st.clone()]);
        let code = r#"
            let s = ui();
            log("count=" + s.nodes.length + " idx0=" + s.nodes[0].index + " idx2=" + s.nodes[2].index);
            let hit = find("About emulated device");
            log("hit=" + hit);
            click(hit);
        "#;
        let out = execute_code(&mut backend, &st, code, 5);
        assert!(out.ok, "{:?}", out.error);
        // All nodes included, indices preserved 1..3.
        assert_eq!(out.logs[0], json!("count=3 idx0=1 idx2=3"));
        // find prefers the non-editable result (index 2), not the editable box (index 1).
        assert_eq!(out.logs[1], json!("hit=2"));
        assert_eq!(out.actions[0].action["selector"], "btn:About emulated device");
    }

    #[test]
    fn wait_for_text_and_invalid_index_are_safe() {
        let first = screen(&["Loading"]);
        let second = screen(&["Loading"]);
        let third = screen(&["Ready", "Continue"]);
        let mut backend = fake(vec![first.clone(), second, third]);
        let code = r#"
            let bad = click(99);
            if (!bad) { log("bad rejected"); }
            let ok = wait_for_text("ready", 2000);
            if (ok) { let i = find("continue"); click(i); }
            complete(true, "done");
        "#;
        let out = execute_code(&mut backend, &first, code, 10);
        assert!(out.ok, "{:?}", out.error);
        assert!(out.actions.len() == 1);
        assert_eq!(out.actions[0].action["selector"], "btn:Continue");
        assert_eq!(out.completed, Some((true, "done".into())));
        assert!(out.logs.iter().any(|l| l.as_str() == Some("bad rejected")));
    }

    struct BatchFake {
        batch_calls: Vec<Vec<Json>>,
        act_calls: Vec<Json>,
        fail_at: Option<usize>,
    }

    impl AgentBackend for BatchFake {
        fn observe(&mut self) -> Result<ScreenState, String> {
            Ok(screen(&["Go"]))
        }

        fn act(&mut self, action: &Json) -> Result<Json, String> {
            self.act_calls.push(action.clone());
            Ok(json!({ "ok": true, "error": null, "diffText": "changed" }))
        }

        fn act_batch(&mut self, actions: &[Json], _fast_batch: bool) -> Result<Json, String> {
            self.batch_calls.push(actions.to_vec());
            let mut outcomes = Vec::new();
            let mut failed_index = Json::Null;
            for (index, _) in actions.iter().enumerate() {
                if self.fail_at == Some(index) {
                    outcomes.push(json!({ "ok": false, "error": "Element not found", "diffText": "" }));
                    failed_index = json!(index);
                    break;
                }
                outcomes.push(json!({ "ok": true, "error": null, "diffText": "" }));
            }
            Ok(json!({
                "ok": failed_index.is_null(),
                "error": if failed_index.is_null() { Json::Null } else { json!("Element not found") },
                "outcomes": outcomes,
                "failedIndex": failed_index,
                "diffText": "batch diff",
            }))
        }

        fn sleep_ms(&mut self, _ms: u64) {}
    }

    #[test]
    fn runtime_error_reports_failed_statement_and_limits_are_configurable() {
        let st = screen(&["Go"]);
        let mut backend = fake(vec![st.clone()]);
        let out = execute_code(&mut backend, &st, "let x = unknown;", 5);
        assert!(!out.ok);
        assert!(out.error.as_deref().unwrap_or("").contains("Unknown variable"));
        assert!(
            out.failed_statement
                .as_deref()
                .unwrap_or("")
                .contains("let x = unknown")
        );

        let mut backend = fake(vec![st.clone()]);
        let out = execute_code_with_limits(
            &mut backend,
            &st,
            "let a = ui(); let b = ui();",
            5,
            1,
            false,
        );
        assert!(!out.ok);
        assert!(out.error.as_deref().unwrap_or("").contains("Observation limit reached (1)"));
        assert!(
            out.failed_statement
                .as_deref()
                .unwrap_or("")
                .contains("let b = ui()")
        );
    }

    #[test]
    fn batch_groups_ten_actions_into_one_request() {
        let st = screen(&["Go"]);
        let mut backend = BatchFake {
            batch_calls: Vec::new(),
            act_calls: Vec::new(),
            fail_at: None,
        };
        let code = r#"
            let s = ui();
            for (let i = 0; i < 10; i++) {
                tap(10 + i, 20);
            }
            complete(true, "done");
        "#;
        let out = execute_code_opts(&mut backend, &st, code, 20, true);
        assert!(out.ok, "{:?}", out.error);
        assert_eq!(backend.batch_calls.len(), 1);
        assert_eq!(backend.batch_calls[0].len(), 10);
        assert!(backend.act_calls.is_empty());
        assert_eq!(out.actions.len(), 10);
        assert_eq!(out.actions[9].result["diffText"], "batch diff");
        assert_eq!(out.completed, Some((true, "done".into())));
    }

    #[test]
    fn batch_records_failed_index_and_skipped_actions() {
        let st = screen(&["Go"]);
        let mut backend = BatchFake {
            batch_calls: Vec::new(),
            act_calls: Vec::new(),
            fail_at: Some(2),
        };
        let code = r#"
            tap(1, 1);
            tap(2, 2);
            tap(3, 3);
            tap(4, 4);
            log("after");
            complete(true, "done");
        "#;
        let out = execute_code_opts(&mut backend, &st, code, 20, true);
        assert!(out.ok, "{:?}", out.error);
        assert_eq!(backend.batch_calls.len(), 1);
        assert_eq!(out.actions.len(), 4);
        assert_eq!(out.actions[0].result["ok"], true);
        assert_eq!(out.actions[2].result["ok"], false);
        assert_eq!(out.actions[2].result["error"], "Element not found");
        assert!(out.actions[3].result["error"]
            .as_str()
            .unwrap_or("")
            .contains("Skipped after batch failure at index 2"));
        assert_eq!(out.completed, Some((true, "done".into())));
    }

    #[test]
    fn octoscript_for_of_for_in_while_break_continue_and_templates() {
        let st = screen(&["Alpha", "Beta", "Gamma"]);
        let mut backend = BatchFake {
            batch_calls: Vec::new(),
            act_calls: Vec::new(),
            fail_at: None,
        };
        let code = r#"
            const items = ["a", "b", "c"];
            let seen = [];
            for (const x of items) {
                if (x == "b") { continue; }
                seen.push(x);
            }
            const joined = seen.join("-");
            log(`seen=${joined} len=${seen.length} hasA=${items.includes("a")} idxB=${items.indexOf("b")} slice=${items.slice(1, 3).join(",")}`);
            let info = observe();
            let keys = [];
            for (const k in info) {
                keys.push(k);
            }
            log(`hasPkg=${keys.includes("package")}`);
            let n = 0;
            while (n < 10) {
                n++;
                if (n == 3) { break; }
            }
            log(`stopped=${n}`);
            let s = "  Hello  ";
            log(s.trim().toLowerCase());
        "#;
        let out = execute_code_opts(&mut backend, &st, code, 20, false);
        assert!(out.ok, "{:?}", out.error);
        assert_eq!(out.logs[0], json!("seen=a-c len=2 hasA=true idxB=1 slice=b,c"));
        assert_eq!(out.logs[1], json!("hasPkg=true"));
        assert_eq!(out.logs[2], json!("stopped=3"));
        assert_eq!(out.logs[3], json!("hello"));
    }

    #[test]
    fn octoscript_loop_limit_and_unsupported_syntax_errors() {
        let st = screen(&["Go"]);
        let mut backend = BatchFake {
            batch_calls: Vec::new(),
            act_calls: Vec::new(),
            fail_at: None,
        };
        let out_loop = execute_code_opts(&mut backend, &st, "while (true) { let x = 1; }", 20, false);
        assert!(!out_loop.ok);
        assert!(out_loop.error.as_deref().unwrap_or("").contains("Loop iteration limit"));

        for (src, needle) in [
            ("const f = x => x + 1;", "arrow function"),
            ("function helper() { return 1; }", "function"),
            ("class Foo {}", "class"),
            ("try { log(1); } catch (e) { log(2); }", "try/catch"),
            ("switch (x) { case 1: break; }", "switch"),
        ] {
            let out = execute_code_opts(&mut backend, &st, src, 20, false);
            assert!(!out.ok, "expected error for: {src}");
            let msg = out.error.unwrap_or_default();
            assert!(msg.contains(needle), "expected '{needle}' in '{msg}'");
            assert!(msg.contains("Example:"), "expected Example in '{msg}'");
        }
    }

    #[test]
    fn scroll_failure_formats_all_reasons_and_caps_labels_at_20() {
        let mut labels: Vec<String> = Vec::new();
        for i in 1..=25 {
            labels.push(format!("Item{i}"));
        }
        let refs: Vec<&str> = labels.iter().map(|s| s.as_str()).collect();
        let st = screen(&refs);

        for (reason, hint_part) in [
            ("no_scrollable_node", "no scrollable view"),
            ("end_of_list", "already at the end"),
            ("no_change", "did not move"),
            ("gesture_failed", "rejected"),
        ] {
            let msg = format_scroll_failure(reason, &st);
            assert!(msg.contains(&format!("reason={reason}")), "got: {msg}");
            assert!(msg.contains(hint_part), "got: {msg}");
            assert!(msg.contains("Item1"), "got: {msg}");
            assert!(msg.contains("Item20"), "got: {msg}");
            assert!(!msg.contains("Item21"), "should cap at 20 labels: {msg}");
        }
    }

    #[test]
    fn string_selectors_send_directly_to_act_with_zero_observes() {
        struct CountingFake {
            observes: usize,
            acts: Vec<Json>,
        }
        impl AgentBackend for CountingFake {
            fn observe(&mut self) -> Result<ScreenState, String> {
                self.observes += 1;
                Ok(screen(&[]))
            }
            fn act(&mut self, action: &Json) -> Result<Json, String> {
                self.acts.push(action.clone());
                Ok(json!({ "ok": true, "error": null, "diffText": "" }))
            }
            fn sleep_ms(&mut self, _ms: u64) {}
        }
        let st = screen(&[]);
        let mut backend = CountingFake {
            observes: 0,
            acts: Vec::new(),
        };
        let code = r#"
            click("A");
            click("B");
            fill("Search", "wifi");
            long_click("Item");
            scroll_to("About", "down");
        "#;
        let out = execute_code_opts(&mut backend, &st, code, 10, false);
        assert!(out.ok, "{:?}", out.error);
        assert_eq!(backend.observes, 0, "string selectors must not fetch /nodes");
        assert_eq!(backend.acts.len(), 5);
        assert_eq!(backend.acts[0]["selector"], "A");
        assert_eq!(backend.acts[2]["selector"], "Search");
        assert_eq!(backend.acts[2]["text"], "wifi");
        assert_eq!(backend.acts[3]["type"], "long_click");
        assert_eq!(backend.acts[4]["type"], "scroll_to");
    }

    #[test]
    fn script_timeout_stops_execution_cleanly() {
        let st = screen(&["Go"]);
        let mut backend = fake(vec![st.clone()]);
        let mut session = CodeSession::new(&mut backend, &st, 10, 10, false);
        session.rt.deadline = Instant::now();
        let err = session.exec_source("while (true) { wait(10000); }").unwrap_err();
        assert!(err.contains("timed out"), "got: {err}");
    }

    #[test]
    fn two_consecutive_failures_abort_and_single_failure_recovers() {
        struct SeqFake {
            results: VecDeque<(bool, &'static str, &'static str)>,
        }
        impl AgentBackend for SeqFake {
            fn observe(&mut self) -> Result<ScreenState, String> {
                Ok(screen(&["A", "B", "C"]))
            }
            fn act(&mut self, _action: &Json) -> Result<Json, String> {
                let (ok, code, err) = self
                    .results
                    .pop_front()
                    .unwrap_or((true, "ok", ""));
                Ok(json!({
                    "ok": ok,
                    "code": code,
                    "error": if err.is_empty() { Json::Null } else { json!(err) },
                    "diffText": "",
                }))
            }
            fn sleep_ms(&mut self, _ms: u64) {}
        }

        let st = screen(&["A", "B", "C"]);
        let mut abort_backend = SeqFake {
            results: VecDeque::from([
                (false, "not_found", "missing A"),
                (false, "timeout", "timed out B"),
                (true, "ok", ""),
            ]),
        };
        let out = execute_code_with_options(
            &mut abort_backend,
            &st,
            "click(\"A\"); click(\"B\"); click(\"C\");",
            10,
            10,
            5_000,
            false,
        );
        assert!(!out.ok);
        assert_eq!(out.actions.len(), 2);
        assert_eq!(out.logs[0]["code"], "not_found");
        assert_eq!(out.logs[1]["code"], "timeout");
        assert!(out.error.unwrap_or_default().contains("timed out B"));

        let mut recover_backend = SeqFake {
            results: VecDeque::from([
                (false, "not_found", "missing A"),
                (true, "ok", ""),
                (false, "scroll_failed", "scroll_failed reason=end_of_list"),
                (true, "ok", ""),
            ]),
        };
        let recovered = execute_code_with_options(
            &mut recover_backend,
            &st,
            "if (!click(\"A\")) { click(\"B\"); } if (!scroll(\"down\")) { click(\"C\"); }",
            10,
            10,
            5_000,
            false,
        );
        assert!(recovered.ok, "{:?}", recovered.error);
        assert_eq!(recovered.actions.len(), 4);
        assert_eq!(recovered.logs[0]["code"], "not_found");
        assert_eq!(recovered.logs[1]["code"], "ok");
        assert_eq!(recovered.logs[2]["code"], "scroll_failed");
        assert_eq!(recovered.logs[3]["code"], "ok");
    }

    #[test]
    fn execute_code_with_options_respects_custom_timeout() {
        struct SleepingFake;
        impl AgentBackend for SleepingFake {
            fn observe(&mut self) -> Result<ScreenState, String> {
                Ok(screen(&["Go"]))
            }
            fn act(&mut self, _action: &Json) -> Result<Json, String> {
                Ok(json!({ "ok": true, "code": "ok", "error": null, "diffText": "" }))
            }
            fn sleep_ms(&mut self, ms: u64) {
                std::thread::sleep(Duration::from_millis(ms));
            }
        }
        let st = screen(&["Go"]);
        let mut backend = SleepingFake;
        let out = execute_code_with_options(
            &mut backend,
            &st,
            "wait(10000);",
            10,
            10,
            50,
            false,
        );
        assert!(!out.ok);
        assert!(
            out.error.as_deref().unwrap_or("").contains("50 ms"),
            "expected custom timeout message: {:?}",
            out.error
        );
    }
}
