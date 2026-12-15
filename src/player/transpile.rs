//! Pure-Rust transpiler: JS decipher function  ->  native Rust ops.
//!
//! Phase 1 (classic player pattern, pre-VM-obfuscation):
//!   function d(a){ a=a.split(""); o.p(a,3); o.q(a); o.r(a,2); return a.join("") }
//!   var o={ p:function(a,b){a.splice(0,b)}, q:function(a){a.reverse()},
//!           r:function(a,b){var c=a[0];a[0]=a[b%a.length];a[b%a.length]=c} };
//!   => [DropFirst(3), Reverse, Swap(0,2)] executed natively on Vec<char>.
//! This is O(n) with zero interpreter overhead and is cacheable per player id.
//!
//! Phase 2 (roadmap): lift the current player (VM/`g.d[...]` dispatch style)
//! decipher + `n` challenge functions to the same native-op IR via the full
//! AST evaluator in this crate. Detection already identifies candidates;
//! unsupported shapes fail loudly instead of silently.

use anyhow::{bail, Result};
use std::collections::HashMap;

use super::js::{Expr, Stmt};

#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    Reverse,
    DropFirst(usize),
    DropLast(usize),
    Swap(usize, usize), // indices resolved at apply-time for %(len)
    SwapMod(usize, usize), // (fixed_index, value) where value % len — same as Swap after mod
}

pub fn apply_ops(ops: &[Op], input: &str) -> String {
    let mut v: Vec<char> = input.chars().collect();
    for op in ops {
        match op {
            Op::Reverse => v.reverse(),
            Op::DropFirst(n) => { let n = (*n).min(v.len()); v.drain(0..n); }
            Op::DropLast(n) => { let n = (*n).min(v.len()); let l = v.len() - n; v.truncate(l); }
            Op::Swap(i, j) => {
                if !v.is_empty() {
                    let (i, j) = (*i % v.len(), *j % v.len());
                    v.swap(i, j);
                }
            }
            Op::SwapMod(i, j) => {
                if !v.is_empty() { let l = v.len(); v.swap(*i % l, *j % l); }
            }
        }
    }
    v.into_iter().collect()
}

type FnDef = (Vec<String>, Vec<Stmt>);

pub struct Program {
    pub functions: HashMap<String, FnDef>,
    pub objects: HashMap<String, HashMap<String, FnDef>>,
}

fn collect_from_stmts(stmts: &[Stmt], prog: &mut Program) {
    for s in stmts {
        match s {
            Stmt::Var(decls) => {
                for (name, init) in decls {
                    if let Some(e) = init { collect_from_expr(name, e, prog); }
                }
            }
            Stmt::FuncDecl(name, params, body) => {
                if !name.is_empty() { prog.functions.insert(name.clone(), (params.clone(), body.clone())); }
                collect_from_stmts(body, prog);
            }
            Stmt::Block(inner) => collect_from_stmts(inner, prog),
            Stmt::If(_, t, e) => { collect_from_stmts(t, prog); collect_from_stmts(e, prog); }
            Stmt::For { body, .. } => collect_from_stmts(body, prog),
            Stmt::While(_, body) => collect_from_stmts(body, prog),
            Stmt::Expr(_) | Stmt::Return(_) | Stmt::Empty => {}
        }
    }
}

fn collect_from_expr(name: &str, e: &Expr, prog: &mut Program) {
    match e {
        Expr::Func { params, body } => {
            prog.functions.insert(name.to_string(), (params.clone(), body.clone()));
            collect_from_stmts(body, prog);
        }
        Expr::Object(props) => {
            let mut methods = HashMap::new();
            for (mname, mval) in props {
                if let Expr::Func { params, body } = mval {
                    methods.insert(mname.clone(), (params.clone(), body.clone()));
                }
            }
            if !methods.is_empty() { prog.objects.insert(name.to_string(), methods); }
        }
        _ => {}
    }
}

pub fn build_program(stmts: &[Stmt]) -> Program {
    let mut prog = Program { functions: HashMap::new(), objects: HashMap::new() };
    collect_from_stmts(stmts, &mut prog);
    // also handle `name = function(){}` and `obj.name = function(){}` expr stmts
    fn scan_exprs(stmts: &[Stmt], prog: &mut Program) {
        for s in stmts {
            match s {
                Stmt::Expr(Expr::Assign(target, val)) => {
                    if let (Expr::Ident(name), Expr::Func { params, body }) = (&**target, &**val) {
                        prog.functions.insert(name.clone(), (params.clone(), body.clone()));
                    }
                    if let (Expr::Member(obj, m), Expr::Func { params, body }) = (&**target, &**val) {
                        if let Expr::Ident(oname) = &**obj {
                            prog.objects.entry(oname.clone()).or_default()
                                .insert(m.clone(), (params.clone(), body.clone()));
                        }
                    }
                }
                Stmt::Block(b) => scan_exprs(b, prog),
                Stmt::If(_, t, e) => { scan_exprs(t, prog); scan_exprs(e, prog); }
                _ => {}
            }
        }
    }
    scan_exprs(stmts, &mut prog);
    prog
}

fn expr_contains_call(e: &Expr, member: &str) -> bool {
    match e {
        Expr::Call(callee, args) => {
            let hit = matches!(&**callee, Expr::Member(_, m) if m == member);
            hit || expr_contains_call(callee, member) || args.iter().any(|a| expr_contains_call(a, member))
        }
        Expr::Member(o, _) => expr_contains_call(o, member),
        Expr::Index(o, i) => expr_contains_call(o, member) || expr_contains_call(i, member),
        Expr::Binary(_, a, b) => expr_contains_call(a, member) || expr_contains_call(b, member),
        Expr::Unary(_, a) | Expr::Postfix(_, a) => expr_contains_call(a, member),
        Expr::Assign(a, b) => expr_contains_call(a, member) || expr_contains_call(b, member),
        Expr::Array(v) => v.iter().any(|x| expr_contains_call(x, member)),
        Expr::Ternary(a, b, c) => expr_contains_call(a, member) || expr_contains_call(b, member) || expr_contains_call(c, member),
        Expr::Object(v) => v.iter().any(|(_, x)| expr_contains_call(x, member)),
        Expr::Func { body, .. } => body.iter().any(|s| stmt_contains_call(s, member)),
        _ => false,
    }
}
fn stmt_contains_call(s: &Stmt, member: &str) -> bool {
    match s {
        Stmt::Var(ds) => ds.iter().any(|(_, i)| i.as_ref().map(|e| expr_contains_call(e, member)).unwrap_or(false)),
        Stmt::Expr(e) => expr_contains_call(e, member),
        Stmt::Return(Some(e)) => expr_contains_call(e, member),
        Stmt::Block(b) => b.iter().any(|x| stmt_contains_call(x, member)),
        _ => false,
    }
}

/// Find the decipher function: a function calling both .split("") and .join("").
pub fn find_decipher(prog: &Program) -> Option<String> {
    prog.functions.iter()
        .filter(|(_, (_, body))| body.iter().any(|s| stmt_contains_call(s, "split")) && body.iter().any(|s| stmt_contains_call(s, "join")))
        .map(|(n, _)| n.clone())
        .next()
}

fn num_arg(e: &Expr, env: &HashMap<String, i64>) -> Option<i64> {
    match e {
        Expr::Num(n) => Some(*n as i64),
        Expr::Ident(n) => env.get(n).copied(),
        Expr::Unary(op, inner) if op == "-" => num_arg(inner, env).map(|v| -v),
        _ => None,
    }
}

/// Classify a helper-method body (params: arr[, num]) into a native Op.
fn classify_helper(params: &[String], body: &[Stmt], call_args: &[Expr], outer_env: &HashMap<String, i64>) -> Result<Op> {
    // env: helper param name -> concrete value from call site
    let mut env: HashMap<String, i64> = HashMap::new();
    for (i, p) in params.iter().enumerate() {
        if let Some(a) = call_args.get(i) {
            if let Some(v) = num_arg(a, outer_env) { env.insert(p.clone(), v); }
        }
    }
    let arr_param = params.first().cloned().unwrap_or_default();
    // flatten body statements (ignore var temp decl in swap pattern)
    let flat: Vec<&Stmt> = body.iter().collect();
    // reverse: arr.reverse()
    for s in &flat {
        if let Stmt::Expr(Expr::Call(callee, _)) = s {
            if let Expr::Member(obj, m) = &**callee {
                if m == "reverse" && matches!(&**obj, Expr::Ident(n) if *n == arr_param) { return Ok(Op::Reverse); }
                // splice handled below via generic expr matching
            }
        }
    }
    // splice via generic expr matching
    for s in &flat {
        if let Stmt::Expr(e) = s {
            if let Some(op) = classify_array_stmt(e, &arr_param, &env) { return Ok(op); }
        }
    }
    // swap pattern: var t=a[0]; a[0]=a[b%a.length]; a[b%a.length]=t
    let exprs: Vec<&Expr> = flat.iter().filter_map(|s| if let Stmt::Expr(e) = s { Some(e) } else { None }).collect();
    if exprs.len() >= 2 {
        if let Expr::Assign(target, val) = exprs[0] {
            if let (Expr::Index(_, idx0), Expr::Index(_, idx1)) = (&**target, &**val) {
                // a[i] = a[expr]
                if let (Some(i), Some(j)) = (num_arg(idx0, &env), eval_mod_expr(idx1, &env)) {
                    return Ok(Op::SwapMod(i as usize, j as usize));
                }
            }
        }
    }
    bail!("cannot classify helper body (params={:?})", params)
}

fn eval_mod_expr(e: &Expr, env: &HashMap<String, i64>) -> Option<i64> {
    // (b % a.length) -> b ; we store raw value and mod at apply time
    match e {
        Expr::Binary(op, l, _) if op == "%" => num_arg(l, env),
        _ => num_arg(e, env),
    }
}

fn classify_array_stmt(e: &Expr, arr: &str, env: &HashMap<String, i64>) -> Option<Op> {
    if let Expr::Call(callee, args) = e {
        if let Expr::Member(obj, m) = &**callee {
            if let Expr::Ident(n) = &**obj {
                if n == arr {
                    match m.as_str() {
                        "reverse" => return Some(Op::Reverse),
                        "splice" if args.len() >= 2 => {
                            let from = num_arg(&args[0], env)?;
                            let count = num_arg(&args[1], env)?;
                            if from == 0 { return Some(Op::DropFirst(count as usize)); }
                            if count < 0 { return Some(Op::DropLast((-count) as usize)); }
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    if let Expr::Assign(target, val) = e {
        if let (Expr::Index(_, i0), Expr::Index(_, i1)) = (&**target, &**val) {
            let i = num_arg(i0, env)?;
            let j = eval_mod_expr(i1, env)?;
            return Some(Op::SwapMod(i as usize, j as usize));
        }
    }
    None
}

/// Transpile decipher function (by name) to native ops.
pub fn transpile_decipher(prog: &Program, fname: &str) -> Result<Vec<Op>> {
    let (params, body) = prog.functions.get(fname)
        .ok_or_else(|| anyhow::anyhow!("decipher function '{}' not found", fname))?;
    let arr_param = params.first().cloned().unwrap_or_default();
    let mut ops = Vec::new();
    let env: HashMap<String, i64> = HashMap::new();
    for s in body {
        match s {
            Stmt::Var(decls) => {
                for (_, init) in decls {
                    if let Some(e) = init {
                        if let Some(op) = classify_array_stmt(e, &arr_param, &env) { ops.push(op); }
                    }
                }
            }
            Stmt::Expr(e) => {
                // helper call: obj.method(arr, args...)
                if let Expr::Call(callee, args) = e {
                    if let Expr::Member(obj, method) = &**callee {
                        if let Expr::Ident(oname) = &**obj {
                            if let Some(methods) = prog.objects.get(oname) {
                                if let Some((hparams, hbody)) = methods.get(method) {
                                    let op = classify_helper(hparams, hbody, args, &env)?;
                                    ops.push(op);
                                    continue;
                                }
                            }
                        }
                        // direct array method on the param var
                        if let Expr::Ident(n) = &**obj {
                            if *n == arr_param {
                                if let Some(op) = classify_array_stmt(e, &arr_param, &env) { ops.push(op); continue; }
                            }
                        }
                        bail!("unsupported call in decipher body: {}.{}", oname_or(obj), method);
                    }
                    // direct function call f(arr, ...)
                    if let Expr::Ident(fname2) = &**callee {
                        if let Some((hparams, hbody)) = prog.functions.get(fname2) {
                            ops.push(classify_helper(hparams, hbody, args, &env)?);
                            continue;
                        }
                        bail!("unsupported function call '{}' in decipher body", fname2);
                    }
                    bail!("unsupported call in decipher body");
                }
                // assignment a = a.split("")  -> skip (binding)
                if let Expr::Assign(_, rhs) = e {
                    if expr_contains_call(rhs, "split") { continue; }
                }
                if let Some(op) = classify_array_stmt(e, &arr_param, &env) { ops.push(op); continue; }
                // splice/reverse wrapped in assignment etc: try generic
                bail!("unsupported statement in decipher body: {:?}", std::mem::discriminant(e));
            }
            Stmt::Return(_) => break,
            Stmt::Block(inner) => {
                // recurse one level by treating as body (rare in decipher)
                let sub = Program { functions: prog.functions.clone(), objects: prog.objects.clone() };
                let _ = sub;
                for inner_s in inner {
                    if let Stmt::Expr(e) = inner_s {
                        if let Some(op) = classify_array_stmt(e, &arr_param, &env) { ops.push(op); }
                    }
                }
            }
            _ => bail!("unsupported statement kind in decipher body"),
        }
    }
    if ops.is_empty() { bail!("decipher function '{}' produced no native ops (unsupported shape)", fname); }
    Ok(ops)
}

fn oname_or(e: &Expr) -> String {
    if let Expr::Ident(n) = e { n.clone() } else { "?".into() }
}

/// Decipher a signature string using a parsed player program.
pub fn decipher(prog: &Program, signature: &str) -> Result<String> {
    let fname = find_decipher(prog)
        .ok_or_else(|| anyhow::anyhow!("no classic split/join decipher function found in player (modern obfuscated player needs Phase-2 transpiler)"))?;
    let ops = transpile_decipher(prog, &fname)?;
    Ok(apply_ops(&ops, signature))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn classic_decipher() {
        let js = r#"
            var o={p:function(a,b){a.splice(0,b)},q:function(a){a.reverse()},r:function(a,b){var c=a[0];a[0]=a[b%a.length];a[b%a.length]=c}};
            function d(a){a=a.split("");o.p(a,3);o.q(a);o.r(a,2);return a.join("")}
        "#;
        let stmts = super::super::js::parse(js).unwrap();
        let prog = build_program(&stmts);
        let out = decipher(&prog, "0123456789ABC").unwrap();
        // splice 0..3 -> "3456789ABC"; reverse -> "CBA9876543"; swap(0, 2%10=2) -> "ABC9876543" wait swap idx0<->2
        assert_eq!(out, "ABC9876543".replace("ABC9876543", &{
            let mut v: Vec<char> = "3456789ABC".chars().collect(); v.reverse(); v.swap(0, 2); v.into_iter().collect::<String>()
        }));
    }
    #[test]
    fn direct_reverse() {
        let js = r#"function d(a){a=a.split("");a.reverse();return a.join("")}"#;
        let stmts = super::super::js::parse(js).unwrap();
        let prog = build_program(&stmts);
        assert_eq!(decipher(&prog, "abcd").unwrap(), "dcba");
    }
}
