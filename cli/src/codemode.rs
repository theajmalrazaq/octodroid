// Lightweight Code Mode interpreter for the LLM agent loop.
//
// The model emits a small JavaScript-like program per turn. Programs can call
// device tools directly, inspect the fresh indexed UI tree, loop, branch and
// complete the task without returning to the model for every action.
use crate::agent::AgentBackend;
use crate::ui::ScreenState;
use serde_json::{json, Value as Json};
use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Ident(String),
    Num(f64),
    Str(String),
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
            out.push(Tok::Str(s));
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
        if [
            "==", "!=", "<=", ">=", "&&", "||", "+=", "-=", "*=", "/=", "++", "--", "=>",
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
enum Expr {
    Num(f64),
    Str(String),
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
    Break,
    Continue,
    Return(Option<Expr>),
    Block(Vec<Stmt>),
    Empty,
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
            Tok::Ident(name) => match name.as_str() {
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
    /// Semantic Octodroid step DSL recorded from the observed node when the
    /// action was indexed, used to compile a replayable skill after a task.
    pub step: String,
    /// Snapshot of the target node at action time (for building locators).
    pub target: Option<Json>,
}

#[derive(Debug, Clone, Default)]
pub struct CodeOutcome {
    pub ok: bool,
    pub error: Option<String>,
    pub logs: Vec<Json>,
    pub actions: Vec<ActionRecord>,
    pub completed: Option<(bool, String)>,
    pub observations: u32,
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
    ticks: u64,
    max_ticks: u64,
}

const MAX_TICKS: u64 = 50_000;
const MAX_OBSERVATIONS: u32 = 40;

impl<'a> Runtime<'a> {
    fn tick(&mut self) -> Result<(), String> {
        self.ticks += 1;
        if self.ticks > self.max_ticks {
            return Err(format!(
                "Script exceeded execution limit ({})",
                self.max_ticks
            ));
        }
        Ok(())
    }

    fn ensure_state(&mut self) -> Result<(), String> {
        if self.state.is_some() && !self.dirty {
            return Ok(());
        }
        self.observe_fresh()
    }

    fn observe_fresh(&mut self) -> Result<(), String> {
        if self.observations >= MAX_OBSERVATIONS {
            return Err(format!(
                "Observation limit reached ({MAX_OBSERVATIONS}) in one script"
            ));
        }
        let state = self.backend.observe()?;
        self.state = Some(state);
        self.dirty = false;
        self.observations += 1;
        Ok(())
    }

    fn node_value(n: &crate::ui::UiNode) -> SVal {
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

    fn label_matches(node: &crate::ui::UiNode, needle_lower: &str) -> bool {
        let combined = node.combined_label().to_lowercase();
        combined.contains(needle_lower)
            || node.res_id.to_lowercase().contains(needle_lower)
            || node.cls.to_lowercase().contains(needle_lower)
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
        if self.actions.len() >= self.max_actions {
            return Err(format!(
                "Action limit reached ({}) for this code block",
                self.max_actions
            ));
        }
        let result = match self.backend.act(&action) {
            Ok(v) => v,
            Err(e) => json!({ "ok": false, "error": e }),
        };
        let ok = result.get("ok").and_then(Json::as_bool).unwrap_or(false);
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
            "action": tool,
            "ok": ok,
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
        self.ensure_state()?;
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
                "error": format!("Index {idx} is not present in the latest UI state; call ui() or find() again"),
            }));
            return Ok(false);
        };
        let canvas_node = matches!(cls.as_str(), "OCR" | "VisualBox" | "Template");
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
                        let matches: Vec<&crate::ui::UiNode> = st
                            .nodes
                            .iter()
                            .filter(|n| Self::label_matches(n, &needle))
                            .collect();
                        let mut ordered: Vec<&crate::ui::UiNode> = matches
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
            "click" => {
                let idx = num_arg(0)?;
                Ok(SVal::Bool(self.indexed_action("click", idx, None)?))
            }
            "long_click" => {
                let idx = num_arg(0)?;
                Ok(SVal::Bool(self.indexed_action("long_click", idx, None)?))
            }
            "fill" => {
                let idx = num_arg(0)?;
                let text = str_arg(1)?;
                Ok(SVal::Bool(self.indexed_action("fill", idx, Some(&text))?))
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
                let ms = args
                    .first()
                    .and_then(|v| v.as_num().ok())
                    .unwrap_or(1000.0)
                    .clamp(50.0, 10_000.0);
                self.backend.sleep_ms(ms as u64);
                Ok(SVal::Bool(true))
            }
            "wait_for_text" => {
                let needle = str_arg(0)?.to_lowercase();
                let timeout_ms = args
                    .get(1)
                    .and_then(|v| v.as_num().ok())
                    .unwrap_or(5000.0)
                    .clamp(100.0, 30_000.0);
                let deadline = Instant::now() + Duration::from_millis(timeout_ms as u64);
                loop {
                    self.tick()?;
                    let st = self.backend.observe()?;
                    self.state = Some(st);
                    self.dirty = false;
                    self.observations += 1;
                    let found = self
                        .state
                        .as_ref()
                        .map(|st| st.nodes.iter().any(|n| Self::label_matches(n, &needle)))
                        .unwrap_or(false);
                    if found {
                        return Ok(SVal::Bool(true));
                    }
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
            let flow = self.exec_stmt(stmt, vars)?;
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
                loop {
                    self.tick()?;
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
                loop {
                    self.tick()?;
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

pub fn execute_code(
    backend: &mut dyn AgentBackend,
    initial_state: &ScreenState,
    code: &str,
    max_actions: u32,
) -> CodeOutcome {
    let tokens = match tokenize(code) {
        Ok(t) => t,
        Err(e) => {
            return CodeOutcome {
                ok: false,
                error: Some(format!("Syntax error: {e}")),
                ..Default::default()
            }
        }
    };
    let mut parser = Parser::new(tokens);
    let program = match parser.parse_program() {
        Ok(p) => p,
        Err(e) => {
            return CodeOutcome {
                ok: false,
                error: Some(format!("Syntax error: {e}")),
                ..Default::default()
            }
        }
    };
    let mut rt = Runtime {
        backend,
        state: Some(initial_state.clone()),
        dirty: false,
        actions: Vec::new(),
        logs: Vec::new(),
        completion: None,
        max_actions: max_actions.max(1) as usize,
        observations: 0,
        ticks: 0,
        max_ticks: MAX_TICKS,
    };
    let mut vars: HashMap<String, SVal> = HashMap::new();
    let mut result = Ok(());
    match rt.exec_block(&program, &mut vars) {
        Ok(_) => {
            if let Some(v) = vars.get("result") {
                rt.logs.push(v.to_json());
            }
        }
        Err(e) => result = Err(e),
    }
    CodeOutcome {
        ok: result.is_ok(),
        error: result.err(),
        logs: rt.logs,
        actions: rt.actions,
        completed: rt.completion,
        observations: rt.observations,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{NodeBounds, UiNode};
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
}
