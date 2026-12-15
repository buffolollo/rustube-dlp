//! Minimal JS tokenizer + Pratt parser for the subset used by YouTube
//! player decipher/challenge functions. Pure Rust — no JS engine, no
//! external process. Produces an AST that `transpile` lifts to native ops.
//!
//! Supported: var/let/const decls, function exprs/decls, object/array
//! literals, member/index/call chains, assignments (+=,-=,...), ++/--,
//! binary/unary/ternary, if/for/while blocks, return, arrow functions
//! (single-expression and block bodies).

#[derive(Debug, Clone, PartialEq)]
pub enum Tok {
    Ident(String),
    Num(f64),
    Str(String),
    Punct(String),
}

pub fn tokenize(src: &str) -> Result<Vec<Tok>, String> {
    let b = src.as_bytes();
    let mut i = 0usize;
    let mut out = Vec::with_capacity(src.len() / 8 + 16);
    while i < b.len() {
        let c = b[i] as char;
        if c.is_whitespace() { i += 1; continue; }
        // comments
        if c == '/' && i + 1 < b.len() && b[i + 1] == b'/' { while i < b.len() && b[i] != b'\n' { i += 1; } continue; }
        if c == '/' && i + 1 < b.len() && b[i + 1] == b'*' { i += 2; while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') { i += 1; } i += 2; continue; }
        // strings
        if c == '"' || c == '\'' || c == '`' {
            let q = b[i]; i += 1;
            let mut s = String::new();
            while i < b.len() {
                let ch = b[i];
                if ch == b'\\' && i + 1 < b.len() {
                    // keep simple escapes; \uXXXX handled minimally
                    let n = b[i + 1] as char;
                    match n {
                        'n' => s.push('\n'), 't' => s.push('\t'), 'r' => s.push('\r'),
                        'u' if i + 5 < b.len() => {
                            let hex = std::str::from_utf8(&b[i+2..i+6]).unwrap_or("");
                            if let Ok(v) = u32::from_str_radix(hex, 16) { if let Some(ch2) = char::from_u32(v) { s.push(ch2); } }
                            i += 4;
                        }
                        _ => s.push(n),
                    }
                    i += 2; continue;
                }
                if ch == q { i += 1; break; }
                // template literal ${...} — flatten inner tokens as text (decipher fns don't use them)
                s.push(ch as char);
                i += 1;
                // NOTE: multibyte utf8 chars are pushed byte-wise as latin1 approximations;
                // decipher-relevant strings are ASCII, so this is acceptable for this subset.
            }
            out.push(Tok::Str(s)); continue;
        }
        // numbers
        if c.is_ascii_digit() || (c == '.' && i + 1 < b.len() && (b[i+1] as char).is_ascii_digit()) {
            let start = i;
            while i < b.len() && ((b[i] as char).is_ascii_alphanumeric() || b[i] == b'.' || b[i] == b'_') { i += 1; }
            let txt = &src[start..i];
            let v: f64 = txt.replace('_', "").parse().unwrap_or(0.0);
            out.push(Tok::Num(v)); continue;
        }
        // identifiers ($ allowed)
        if c.is_ascii_alphabetic() || c == '_' || c == '$' {
            let start = i;
            while i < b.len() && ((b[i] as char).is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'$') { i += 1; }
            out.push(Tok::Ident(src[start..i].to_string())); continue;
        }
        // regex literal heuristic: '/' not followed by / or * and previous token suggests expr start.
        // Player code contains regexes; skipping them correctly matters for parsing the rest.
        if c == '/' {
            let prev_is_value = match out.last() {
                Some(Tok::Ident(_)) | Some(Tok::Num(_)) | Some(Tok::Str(_)) => true,
                Some(Tok::Punct(p)) => matches!(p.as_str(), ")" | "]" | "++" | "--"),
                None => false,
            };
            if !prev_is_value {
                // regex: skip until unescaped '/' outside character class, then flags
                i += 1;
                let mut in_class = false;
                while i < b.len() {
                    let ch = b[i];
                    if ch == b'\\' { i += 2; continue; }
                    if ch == b'[' { in_class = true; }
                    if ch == b']' { in_class = false; }
                    if ch == b'/' && !in_class { i += 1; break; }
                    if ch == b'\n' { break; }
                    i += 1;
                }
                while i < b.len() && (b[i] as char).is_ascii_alphabetic() { i += 1; }
                out.push(Tok::Str(String::new())); // stand-in value
                continue;
            }
        }
        // punctuators (longest first)
        const PUNCTS: &[&str] = &["===", "!==", ">>>", "<<=", ">>=", "**=", "=>", "==", "!=", "<=", ">=", "&&", "||", "++", "--", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<", ">>", "**", "?.", "..."];
        let rest = &src[i..];
        let mut matched: Option<&str> = None;
        for p in PUNCTS { if rest.starts_with(p) { matched = Some(p); break; } }
        if let Some(p) = matched { out.push(Tok::Punct(p.to_string())); i += p.len(); continue; }
        out.push(Tok::Punct(c.to_string())); i += 1;
    }
    Ok(out)
}

#[derive(Debug, Clone)]
pub enum Expr {
    Num(f64),
    Str(String),
    Ident(String),
    Array(Vec<Expr>),
    Object(Vec<(String, Expr)>),
    Member(Box<Expr>, String),
    Index(Box<Expr>, Box<Expr>),
    Call(Box<Expr>, Vec<Expr>),
    Func { params: Vec<String>, body: Vec<Stmt> },
    Binary(String, Box<Expr>, Box<Expr>),
    Unary(String, Box<Expr>),
    Postfix(String, Box<Expr>),
    Assign(Box<Expr>, Box<Expr>),
    Ternary(Box<Expr>, Box<Expr>, Box<Expr>),
}

#[derive(Debug, Clone)]
pub enum Stmt {
    Var(Vec<(String, Option<Expr>)>),
    Expr(Expr),
    Return(Option<Expr>),
    Block(Vec<Stmt>),
    If(Expr, Vec<Stmt>, Vec<Stmt>),
    For { init: Vec<Stmt>, cond: Option<Expr>, step: Vec<Expr>, body: Vec<Stmt> },
    While(Expr, Vec<Stmt>),
    FuncDecl(String, Vec<String>, Vec<Stmt>),
    Empty,
}

pub struct Parser<'a> { toks: &'a [Tok], pos: usize }

impl<'a> Parser<'a> {
    pub fn new(toks: &'a [Tok]) -> Self { Self { toks, pos: 0 } }
    fn peek(&self) -> Option<&Tok> { self.toks.get(self.pos) }
    fn next(&mut self) -> Option<Tok> { let t = self.toks.get(self.pos).cloned(); if t.is_some() { self.pos += 1; } t }
    fn at_punct(&self, p: &str) -> bool { matches!(self.peek(), Some(Tok::Punct(x)) if x == p) }
    fn at_ident(&self, s: &str) -> bool { matches!(self.peek(), Some(Tok::Ident(x)) if x == s) }
    fn eat_punct(&mut self, p: &str) -> bool { if self.at_punct(p) { self.pos += 1; true } else { false } }
    fn eat_ident(&mut self, s: &str) -> bool { if self.at_ident(s) { self.pos += 1; true } else { false } }
    fn expect_punct(&mut self, p: &str) -> Result<(), String> {
        if self.eat_punct(p) { Ok(()) } else { Err(format!("expected '{}' at token {} {:?}", p, self.pos, self.peek())) }
    }

    pub fn parse_program(&mut self) -> Result<Vec<Stmt>, String> {
        let mut out = Vec::new();
        while self.pos < self.toks.len() {
            match self.parse_stmt() {
                Ok(s) => out.push(s),
                Err(e) => { /* resync: skip to next ; or } */ let _ = e; self.pos += 1; }
            }
        }
        Ok(out)
    }

    fn parse_block(&mut self) -> Result<Vec<Stmt>, String> {
        self.expect_punct("{")?;
        let mut out = Vec::new();
        while !self.at_punct("}") && self.pos < self.toks.len() {
            out.push(self.parse_stmt()?);
        }
        self.expect_punct("}")?;
        Ok(out)
    }

    fn parse_stmt(&mut self) -> Result<Stmt, String> {
        if self.eat_punct("{") {
            self.pos -= 1;
            return Ok(Stmt::Block(self.parse_block()?));
        }
        if self.at_ident("var") || self.at_ident("let") || self.at_ident("const") {
            self.next();
            let mut decls = Vec::new();
            loop {
                let name = match self.next() { Some(Tok::Ident(n)) => n, t => return Err(format!("expected var name, got {:?}", t)) };
                let init = if self.eat_punct("=") { Some(self.parse_expr(0)?) } else { None };
                decls.push((name, init));
                if !self.eat_punct(",") { break; }
            }
            self.eat_punct(";");
            return Ok(Stmt::Var(decls));
        }
        if self.eat_ident("return") {
            let v = if self.at_punct(";") || self.at_punct("}") { None } else { Some(self.parse_expr(0)?) };
            self.eat_punct(";");
            return Ok(Stmt::Return(v));
        }
        if self.eat_ident("if") {
            self.expect_punct("(")?;
            let cond = self.parse_expr(0)?;
            self.expect_punct(")")?;
            let then = self.parse_body();
            let mut els = Vec::new();
            if self.eat_ident("else") { els = self.parse_body(); }
            return Ok(Stmt::If(cond, then, els));
        }
        if self.eat_ident("for") {
            self.expect_punct("(")?;
            let mut init = Vec::new();
            if !self.at_punct(";") {
                if self.at_ident("var") || self.at_ident("let") || self.at_ident("const") {
                    init.push(self.parse_stmt()?);
                } else {
                    let e = self.parse_expr(0)?;
                    init.push(Stmt::Expr(e));
                    self.eat_punct(";");
                }
            } else { self.pos += 1; }
            let cond = if self.at_punct(";") { None } else { Some(self.parse_expr(0)?) };
            self.expect_punct(";")?;
            let mut step = Vec::new();
            if !self.at_punct(")") { loop { step.push(self.parse_expr(0)?); if !self.eat_punct(",") { break; } } }
            self.expect_punct(")")?;
            let body = self.parse_body();
            return Ok(Stmt::For { init, cond, step, body });
        }
        if self.eat_ident("while") {
            self.expect_punct("(")?;
            let cond = self.parse_expr(0)?;
            self.expect_punct(")")?;
            return Ok(Stmt::While(cond, self.parse_body()));
        }
        if self.eat_ident("function") {
            let name = match self.next() { Some(Tok::Ident(n)) => n, _ => String::new() };
            let (params, body) = self.parse_func_rest()?;
            self.eat_punct(";");
            return Ok(Stmt::FuncDecl(name, params, body));
        }
        if self.eat_punct(";") { return Ok(Stmt::Empty); }
        let e = self.parse_expr(0)?;
        self.eat_punct(";");
        Ok(Stmt::Expr(e))
    }

    fn parse_body(&mut self) -> Vec<Stmt> {
        if self.at_punct("{") { self.parse_block().unwrap_or_default() }
        else { self.parse_stmt().map(|s| vec![s]).unwrap_or_default() }
    }

    fn parse_func_rest(&mut self) -> Result<(Vec<String>, Vec<Stmt>), String> {
        self.expect_punct("(")?;
        let mut params = Vec::new();
        while !self.at_punct(")") {
            if let Some(Tok::Ident(n)) = self.next() { params.push(n); }
            if !self.eat_punct(",") { break; }
        }
        self.expect_punct(")")?;
        let body = self.parse_block()?;
        Ok((params, body))
    }

    fn parse_expr(&mut self, min_prec: i32) -> Result<Expr, String> {
        let mut lhs = self.parse_unary()?;
        loop {
            // ternary
            if min_prec == 0 && self.at_punct("?") {
                self.pos += 1;
                let t = self.parse_expr(0)?;
                self.expect_punct(":")?;
                let f = self.parse_expr(0)?;
                lhs = Expr::Ternary(Box::new(lhs), Box::new(t), Box::new(f));
                continue;
            }
            // arrow function: ident => ...  or (params) => ...
            if self.at_punct("=>") {
                self.pos += 1;
                let params = match &lhs { Expr::Ident(n) => vec![n.clone()], _ => vec![] };
                if self.at_punct("{") {
                    let body = self.parse_block()?;
                    lhs = Expr::Func { params, body };
                } else {
                    let e = self.parse_expr(0)?;
                    lhs = Expr::Func { params, body: vec![Stmt::Return(Some(e))] };
                }
                continue;
            }
            // assignment ops (right assoc, lowest prec)
            let assign_op = ["=", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<=", ">>="].iter()
                .find(|op| self.at_punct(op)).map(|s| s.to_string());
            if let Some(op) = assign_op {
                if min_prec > 1 { break; }
                self.pos += 1;
                let rhs = self.parse_expr(0)?;
                let rhs = if op == "=" { rhs } else {
                    Expr::Binary(op[..op.len()-1].to_string(), Box::new(lhs.clone()), Box::new(rhs))
                };
                lhs = Expr::Assign(Box::new(lhs), Box::new(rhs));
                continue;
            }
            let op_prec: Option<(String, i32)> = match self.peek() {
                Some(Tok::Punct(p)) => {
                    let prec = match p.as_str() {
                        "||" => 1, "&&" => 2, "|" => 3, "^" => 4, "&" => 5,
                        "==" | "!=" | "===" | "!==" => 6,
                        "<" | ">" | "<=" | ">=" => 7,
                        "<<" | ">>" | ">>>" => 8,
                        "+" | "-" => 9, "*" | "/" | "%" => 10, "**" => 11,
                        _ => return Ok(lhs),
                    };
                    Some((p.clone(), prec))
                }
                _ => return Ok(lhs),
            };
            let (op, prec) = op_prec.unwrap();
            if prec < min_prec { break; }
            self.pos += 1;
            let rhs = self.parse_expr(prec + 1)?;
            lhs = Expr::Binary(op, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_unary(&mut self) -> Result<Expr, String> {
        for op in ["!", "~", "-", "+"] {
            if self.at_punct(op) { self.pos += 1; let e = self.parse_unary()?; return Ok(Expr::Unary(op.into(), Box::new(e))); }
        }
        if self.at_ident("typeof") || self.at_ident("void") || self.at_ident("new") || self.at_ident("delete") {
            let op = match self.next() { Some(Tok::Ident(s)) => s, _ => unreachable!() };
            let e = self.parse_unary()?;
            return Ok(Expr::Unary(op, Box::new(e)));
        }
        self.parse_postfix()
    }

    fn parse_postfix(&mut self) -> Result<Expr, String> {
        let mut e = self.parse_primary()?;
        loop {
            if self.eat_punct(".") || self.at_punct("?.") {
                if self.at_punct("?.") { self.pos += 1; }
                let name = match self.next() { Some(Tok::Ident(n)) => n, Some(Tok::Str(s)) => s, t => return Err(format!("expected member name, got {:?}", t)) };
                e = Expr::Member(Box::new(e), name);
                continue;
            }
            if self.eat_punct("[") {
                let idx = self.parse_expr(0)?;
                self.expect_punct("]")?;
                e = Expr::Index(Box::new(e), Box::new(idx));
                continue;
            }
            if self.at_punct("(") {
                self.pos += 1;
                let mut args = Vec::new();
                while !self.at_punct(")") {
                    args.push(self.parse_expr(0)?);
                    if !self.eat_punct(",") { break; }
                }
                self.expect_punct(")")?;
                e = Expr::Call(Box::new(e), args);
                continue;
            }
            if self.at_punct("++") || self.at_punct("--") {
                let op = match self.next() { Some(Tok::Punct(p)) => p, _ => unreachable!() };
                e = Expr::Postfix(op, Box::new(e));
                continue;
            }
            break;
        }
        Ok(e)
    }

    fn parse_primary(&mut self) -> Result<Expr, String> {
        match self.next() {
            Some(Tok::Num(n)) => Ok(Expr::Num(n)),
            Some(Tok::Str(s)) => Ok(Expr::Str(s)),
            Some(Tok::Ident(name)) => {
                if name == "function" {
                    // anonymous or named function expr
                    if matches!(self.peek(), Some(Tok::Ident(_))) { self.next(); }
                    let (params, body) = self.parse_func_rest()?;
                    Ok(Expr::Func { params, body })
                } else if name == "class" {
                    // skip class body crudely
                    while self.pos < self.toks.len() && !self.at_punct("{") { self.pos += 1; }
                    let _ = self.parse_block();
                    Ok(Expr::Ident(name))
                } else {
                    Ok(Expr::Ident(name))
                }
            }
            Some(Tok::Punct(p)) if p == "(" => {
                // could be arrow params (a,b)=>x — try arrow lookahead handled in parse_expr via lhs;
                // parse as parenthesized expr or param list
                let first = self.parse_expr(0)?;
                if self.at_punct(",") && matches!(first, Expr::Ident(_)) {
                    // param list
                    let mut params = vec![];
                    if let Expr::Ident(n) = first { params.push(n); }
                    while self.eat_punct(",") {
                        if let Ok(Expr::Ident(n)) = self.parse_expr(0) { params.push(n); }
                    }
                    self.expect_punct(")")?;
                    return Ok(Expr::Ident(params.join(",")));
                }
                self.expect_punct(")")?;
                Ok(first)
            }
            Some(Tok::Punct(p)) if p == "[" => {
                let mut elems = Vec::new();
                while !self.at_punct("]") {
                    if self.eat_punct(",") { elems.push(Expr::Ident("void 0".into())); continue; }
                    elems.push(self.parse_expr(0)?);
                    if !self.eat_punct(",") { break; }
                }
                self.expect_punct("]")?;
                Ok(Expr::Array(elems))
            }
            Some(Tok::Punct(p)) if p == "{" => {
                let mut props = Vec::new();
                while !self.at_punct("}") {
                    let key = match self.next() {
                        Some(Tok::Ident(k)) => k,
                        Some(Tok::Str(k)) => k,
                        Some(Tok::Num(n)) => n.to_string(),
                        t => return Err(format!("expected object key, got {:?}", t)),
                    };
                    let val = if self.eat_punct(":") { self.parse_expr(0)? }
                        else if self.at_punct("(") { let (params, body) = self.parse_func_rest()?; Expr::Func { params, body } }
                        else { Expr::Ident(key.clone()) };
                    props.push((key, val));
                    if !self.eat_punct(",") { break; }
                }
                self.expect_punct("}")?;
                Ok(Expr::Object(props))
            }
            t => Err(format!("unexpected token {:?} at {}", t, self.pos)),
        }
    }
}

pub fn parse(src: &str) -> Result<Vec<Stmt>, String> {
    let toks = tokenize(src)?;
    let mut p = Parser::new(&toks);
    p.parse_program()
}
