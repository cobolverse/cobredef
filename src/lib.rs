//! cobredef: a REDEFINES checker for COBOL.
//!
//! COBOL lets two items share bytes (REDEFINES, `01 X REDEFINES Y`, several
//! records under one FD). Writing one view and reading another is fine for
//! text, and is how you look at a number's bytes. Reading a *number* through
//! a view whose bytes were last written as something else is how invalid
//! data gets into arithmetic: text in a DISPLAY number, a zoned value read
//! as packed, spaces where digits belong. Compilers then disagree about what
//! the program means, and none of them has to tell you.
//!
//! cobredef follows every path through the procedure division (GO TO,
//! PERFORM ... THRU, fall-through, loops) and, at each numeric read of an
//! overlaid item, looks at every write that can have put those bytes there:
//!
//! - **error** `invalid-data`: on every path the bytes are not a valid value
//!   for the reader (text in a number, a different number format).
//! - **warning** `may-be-invalid`: on some path they may not be (text we
//!   can't see, like STRING or ACCEPT output).
//! - **note** `reinterpret` (with `--puns`): a binary or float item reads
//!   bytes another view wrote; every bit pattern is a value, but it is
//!   reinterpreted, not converted.
//!
//! `IF X IS NUMERIC` (and `NOT NUMERIC` on the else side) is a check: after
//! it, X holds a valid number.

pub mod cfg;
pub mod flow;
pub mod layout;

use cfg::{Builder, Content, Kind, BC};
use cobfront::ast::*;
use cobfront::diag::Pos;
use flow::Analysis;
use layout::{Layout, Repr, SignPos};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Note,
    Warning,
    Error,
}

#[derive(Debug, Clone)]
pub struct Finding {
    pub level: Level,
    pub code: &'static str,
    pub pos: Pos,
    pub message: String,
    /// The program the read is in.
    pub program: String,
    /// The item read.
    pub item: String,
    /// Where the offending writes are: (position, description).
    pub writes: Vec<(Pos, String)>,
}

impl Finding {
    pub fn render(&self, files: &[String]) -> String {
        let f = files.get(self.pos.file as usize).map(|s| s.as_str()).unwrap_or("?");
        let lv = match self.level {
            Level::Error => "error",
            Level::Warning => "warning",
            Level::Note => "note",
        };
        format!("{}:{}:{}: {}: {} [{}]", f, self.pos.line, self.pos.col, lv, self.message, self.code)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum V {
    Ok,
    Pun,
    Maybe,
    Bad,
}

/// A program's USING parameters: (name, representation, size, shape).
pub type Params = HashMap<String, Vec<(String, Repr, u32, String)>>;

/// The parameters of every program in the unit, by PROGRAM-ID.
pub fn unit_params(u: &SourceUnit) -> Params {
    let mut m = Params::new();
    fn rec(p: &Program, m: &mut Params) {
        if let Some(pd) = &p.procedure {
            let l = Layout::build(p);
            let ps = pd
                .using
                .iter()
                .map(|u| match l.lookup(&u.name.name, &u.name.qualifiers) {
                    Some(f) => {
                        let x = &l.fields[f];
                        (x.label(), x.repr.clone(), x.size * x.occurs, x.shape.clone())
                    }
                    None => (u.name.name.clone(), Repr::Other, 0, String::new()),
                })
                .collect();
            m.insert(p.name.to_uppercase(), ps);
        }
        for n in &p.nested {
            rec(n, m);
        }
    }
    for p in &u.programs {
        rec(p, &mut m);
    }
    m
}

/// Check every program (and nested program) in a parsed source unit.
pub fn check_unit(u: &SourceUnit) -> Vec<Finding> {
    let mut out = vec![];
    let params = unit_params(u);
    for (i, p) in u.programs.iter().enumerate() {
        check_program_rec(p, i > 0, &params, &mut out);
    }
    out.sort_by_key(|f| (f.pos.file, f.pos.line, f.pos.col));
    out
}

fn check_program_rec(p: &Program, called: bool, params: &Params, out: &mut Vec<Finding>) {
    out.extend(check_program(p, called, params));
    for n in &p.nested {
        check_program_rec(n, true, params, out);
    }
}

/// Add the callee's view of every argument whose shape differs from the
/// parameter it is passed to (callee in the same source file, BY REFERENCE
/// or BY CONTENT).
fn call_views(p: &Program, l: &mut Layout, params: &Params) -> HashMap<(Pos, usize), usize> {
    let mut m = HashMap::new();
    for st in p.statements() {
        let Stmt::Call { program: Operand::Literal { lit }, using, .. } = &st.stmt else { continue };
        let Some(ps) = params.get(&lit.value.to_uppercase()) else { continue };
        for (i, (a, (pname, prepr, psize, pshape))) in using.iter().zip(ps).enumerate() {
            let (PassMode::Reference | PassMode::Content, Some(Operand::Ident { ident })) = (&a.mode, &a.value) else { continue };
            if !prepr.is_numeric() || ident.refmod.is_some() {
                continue;
            }
            let Some(f) = l.lookup(&ident.name, &ident.qualifiers) else { continue };
            let x = &l.fields[f];
            if x.elementary && x.repr == *prepr && x.size == *psize {
                continue;
            }
            let label = format!("{} of {}", pname, lit.value);
            let v = l.add_view(f, label, prepr.clone(), *psize, pshape.clone());
            m.insert((st.pos, i), v);
        }
    }
    m
}

/// A program that can be CALLed more than once and keeps its storage:
/// not the first program in the file (unless it takes parameters), and
/// not IS INITIAL.
fn reentrant(p: &Program, called: bool) -> bool {
    let takes_args = p.procedure.as_ref().is_some_and(|pd| !pd.using.is_empty());
    (called || takes_args) && !p.attributes.iter().any(|a| a == "INITIAL")
}

/// Every numeric read of an overlaid item that the checker looked at:
/// (statement position, read position, item, verdict or None when fine).
/// For testing the checker against a run of the program.
pub fn audit_unit(u: &SourceUnit) -> Vec<(Pos, Pos, String, Option<Level>)> {
    let mut out = vec![];
    let params = unit_params(u);
    fn rec(p: &Program, called: bool, params: &Params, out: &mut Vec<(Pos, Pos, String, Option<Level>)>) {
        audit_program(p, called, params, out);
        for n in &p.nested {
            rec(n, true, params, out);
        }
    }
    for (i, p) in u.programs.iter().enumerate() {
        rec(p, i > 0, &params, &mut out);
    }
    out
}

fn audit_program(p: &Program, called: bool, params: &Params, out: &mut Vec<(Pos, Pos, String, Option<Level>)>) {
    let mut l = Layout::build(p);
    let views = call_views(p, &mut l, params);
    if !l.roots.iter().any(|r| r.overlaid) {
        return;
    }
    let cfg = Builder::build(p, &l, &views);
    let a = Analysis::run(&l, &cfg, &initial_values(&l), reentrant(p, called));
    let taint = taints(&l, &a);
    for (ni, node) in cfg.nodes.iter().enumerate() {
        let Kind::Eff(ei) = node.kind else { continue };
        let Some(state) = &a.state[ni] else { continue };
        let e = &cfg.effects[ei];
        for r in &e.reads {
            if !r.plain || l.fields[r.field].in_table {
                continue;
            }
            let v = judge(&l, &a, &taint, state, r.field, r.pos, &p.name).map(|f| f.level);
            out.push((e.pos, r.pos, l.fields[r.field].label(), v));
        }
    }
}

/// Check one program (not its nested programs). `called`: it is a
/// subprogram, so a second CALL sees what the first one left.
pub fn check_program(p: &Program, called: bool, params: &Params) -> Vec<Finding> {
    let mut l = Layout::build(p);
    let views = call_views(p, &mut l, params);
    if !l.roots.iter().any(|r| r.overlaid) {
        return vec![];
    }
    let cfg = Builder::build(p, &l, &views);
    let init = initial_values(&l);
    let a = Analysis::run(&l, &cfg, &init, reentrant(p, called));
    let taint = taints(&l, &a);
    let mut out = vec![];
    let mut seen = std::collections::HashSet::new();
    for (ni, node) in cfg.nodes.iter().enumerate() {
        let Kind::Eff(ei) = node.kind else { continue };
        let Some(state) = &a.state[ni] else { continue };
        for r in &cfg.effects[ei].reads {
            if !seen.insert((r.pos, r.field)) {
                continue;
            }
            if let Some(f) = judge(&l, &a, &taint, state, r.field, r.pos, &p.name) {
                out.push(f);
            }
        }
    }
    out
}

/// What the bytes hold when the program starts: VALUE clauses, and
/// GnuCOBOL's default initialisation (numbers 0, text spaces) for the
/// first definition of each area. LINKAGE and file records come from outside.
fn initial_values(l: &Layout) -> Vec<(usize, Content, Pos, String, bool)> {
    let mut out = vec![];
    for (f, x) in l.fields.iter().enumerate() {
        if x.parent.is_some() || x.is_cond() {
            continue;
        }
        let root = &l.roots[x.root];
        if root.file.is_some() || root.linkage {
            out.push((f, Content::External, x.pos, "the caller or a file".into(), true));
        } else if !x.redefining {
            init_item(l, f, &mut out);
        }
    }
    out
}

fn init_item(l: &Layout, f: usize, out: &mut Vec<(usize, Content, Pos, String, bool)>) {
    let x = &l.fields[f];
    let what = || if x.value.is_some() { "VALUE".to_string() } else { "initial value".to_string() };
    if let Some(v) = &x.value {
        let c = if x.elementary && x.repr.is_numeric() {
            Content::Valid
        } else {
            match v {
                Value::Literal { lit } => cfg::text_from_literal(lit, x.size, x.justified),
                Value::Figurative { fig, .. } => cfg::fill(cfg::fig_byte(*fig), x.size),
                Value::AllLiteral { lit } => {
                    let pat: Vec<u8> = lit.value.bytes().collect();
                    if pat.is_empty() {
                        Content::Any
                    } else {
                        Content::Bytes((0..x.size as usize).map(|i| BC::Known(pat[i % pat.len()])).collect())
                    }
                }
            }
        };
        out.push((f, c, x.pos, what(), true));
        return;
    }
    if x.elementary {
        let c = if x.repr == Repr::Text { cfg::fill(b' ', x.size) } else { Content::Valid };
        out.push((f, c, x.pos, what(), true));
        return;
    }
    for &c in &x.children {
        let cx = &l.fields[c];
        if cx.is_cond() || (cx.redefining && !x.redefining) {
            continue;
        }
        init_item(l, c, out);
    }
}

fn sign_byte(off: u32, size: u32, r: &Repr) -> Option<(u32, bool)> {
    match r {
        Repr::Zoned { sign, .. } => match sign {
            SignPos::None => None,
            SignPos::TrailingEmbedded => Some((off + size - 1, false)),
            SignPos::LeadingEmbedded => Some((off, false)),
            SignPos::TrailingSeparate => Some((off + size - 1, true)),
            SignPos::LeadingSeparate => Some((off, true)),
        },
        _ => None,
    }
}

fn verdict(l: &Layout, a: &Analysis, reader: usize, d: &flow::Def, at: &flow::Atom, taint: V) -> V {
    let base = match (&d.content, d.copy_of) {
        (Content::Any, Some(src)) if l.fields[src].repr == Repr::Text => resolve_copy(l, a, reader, d, at, src).unwrap_or_else(|| base_verdict(l, reader, d, at)),
        _ => base_verdict(l, reader, d, at),
    };
    base.max(taint)
}

/// What a byte of `src` can hold at `state`, from the definitions reaching it.
fn byte_options(l: &Layout, a: &Analysis, state: &flow::Bits, src: usize, o: u32) -> Vec<BC> {
    let mut opts = vec![];
    let Some(atoms) = a.field_atoms.get(&src) else { return vec![BC::Unknown] };
    for &at in atoms {
        let atom = &a.atoms[at];
        if o < atom.lo || o >= atom.hi {
            continue;
        }
        for d in a.atom_defs[at].iter().filter(|&d| state.get(d)) {
            let def = &a.defs[d];
            let w = &l.fields[def.writer];
            let bc = match &def.content {
                Content::Bytes(bs) => bs[(o - atom.lo) as usize],
                Content::Valid => match w.repr {
                    Repr::Zoned { sign: SignPos::None, .. } => BC::Digit,
                    _ => BC::Unknown,
                },
                _ => BC::Unknown,
            };
            if !opts.contains(&bc) {
                opts.push(bc);
            }
        }
    }
    if opts.is_empty() {
        opts.push(BC::Unknown);
    }
    opts
}

/// A text item copied by MOVE into an overlay: judge the reader against
/// what the source can hold where the MOVE happens.
fn resolve_copy(l: &Layout, a: &Analysis, reader: usize, d: &flow::Def, at: &flow::Atom, src: usize) -> Option<V> {
    let state = a.state[d.node?].as_ref()?;
    let rx = &l.fields[reader];
    let sx = &l.fields[src];
    if !matches!(rx.repr, Repr::Zoned { .. } | Repr::Packed { .. }) || l.fields[d.writer].justified {
        return None;
    }
    let mut v = V::Ok;
    for o in at.lo..at.hi {
        if o < rx.offset || o >= rx.offset + rx.size || o < d.start {
            continue;
        }
        let k = o - d.start;
        let opts = if k < sx.size { byte_options(l, a, state, src, sx.offset + k) } else { vec![BC::Known(b' ')] };
        let vs: Vec<V> = opts.iter().map(|&b| byte_ok(&rx.repr, o - rx.offset, rx.size, b)).collect();
        let bv = if vs.iter().all(|&x| x == V::Bad) {
            V::Bad
        } else if vs.iter().all(|&x| x == V::Ok) {
            V::Ok
        } else {
            V::Maybe
        };
        v = v.max(bv);
    }
    Some(v)
}

fn base_verdict(l: &Layout, reader: usize, d: &flow::Def, at: &flow::Atom) -> V {
    let rx = &l.fields[reader];
    if d.writer == reader {
        return V::Ok;
    }
    let wx = &l.fields[d.writer];
    let reader_strict = matches!(rx.repr, Repr::Zoned { .. } | Repr::Packed { .. });
    match &d.content {
        Content::External => V::Ok,
        Content::Any => {
            if reader_strict {
                V::Maybe
            } else {
                V::Pun
            }
        }
        Content::Valid => {
            let same_extent = wx.offset == rx.offset && wx.size == rx.size;
            match (&rx.repr, &wx.repr) {
                (Repr::Zoned { .. }, Repr::Zoned { .. }) => {
                    let ws = sign_byte(wx.offset, wx.size, &wx.repr);
                    let rs = sign_byte(rx.offset, rx.size, &rx.repr);
                    let inside = |b: u32| b >= at.lo && b < at.hi;
                    let mut v = V::Ok;
                    if let Some((b, sep)) = ws {
                        if inside(b) && b >= rx.offset && b < rx.offset + rx.size && rs != ws {
                            v = v.max(if sep { V::Bad } else { V::Maybe });
                        }
                    }
                    if let Some((b, true)) = rs {
                        if inside(b) && b >= wx.offset && b < wx.offset + wx.size && rs != ws {
                            v = v.max(V::Bad);
                        }
                    }
                    v
                }
                (Repr::Packed { .. }, Repr::Packed { .. }) => {
                    if same_extent {
                        V::Ok
                    } else {
                        V::Bad
                    }
                }
                (Repr::Binary { signed: a }, Repr::Binary { signed: b }) => {
                    if same_extent && a == b {
                        V::Ok
                    } else {
                        V::Pun
                    }
                }
                (Repr::Float, Repr::Float) if same_extent => V::Ok,
                (Repr::Zoned { .. } | Repr::Packed { .. }, Repr::Text) => V::Maybe,
                (Repr::Zoned { .. } | Repr::Packed { .. }, _) => V::Bad,
                _ => V::Pun,
            }
        }
        Content::Bytes(bs) => {
            if !reader_strict {
                return V::Pun;
            }
            let mut v = V::Ok;
            for (k, b) in bs.iter().enumerate() {
                let o = at.lo + k as u32;
                if o < rx.offset || o >= rx.offset + rx.size {
                    continue;
                }
                let i = o - rx.offset;
                v = v.max(byte_ok(&rx.repr, i, rx.size, *b));
            }
            v
        }
    }
}

/// Is byte `b` at index `i` of a reader of `size` bytes valid for its representation?
fn byte_ok(r: &Repr, i: u32, size: u32, b: BC) -> V {
    match r {
        Repr::Zoned { sign, .. } => {
            let last = size - 1;
            let role = match sign {
                SignPos::LeadingSeparate if i == 0 => 2,
                SignPos::TrailingSeparate if i == last => 2,
                SignPos::LeadingEmbedded if i == 0 => 1,
                SignPos::TrailingEmbedded if i == last => 1,
                _ => 0,
            };
            match (role, b) {
                (_, BC::Unknown) => V::Maybe,
                (2, BC::Known(b'+' | b'-')) => V::Ok,
                (2, _) => V::Bad,
                (_, BC::Digit) => V::Ok,
                (_, BC::Known(c)) if c.is_ascii_digit() => V::Ok,
                (1, BC::Known(c)) if (b'p'..=b'y').contains(&c) => V::Ok,
                _ => V::Bad,
            }
        }
        Repr::Packed { signed_nibble, .. } => {
            let last = i == size - 1 && *signed_nibble;
            match b {
                BC::Unknown => V::Maybe,
                BC::Digit => {
                    if last {
                        V::Bad
                    } else {
                        V::Ok
                    }
                }
                BC::Known(c) => {
                    let (hi, lo) = (c >> 4, c & 15);
                    let lo_ok = if last { matches!(lo, 12 | 13 | 15) } else { lo <= 9 };
                    if hi <= 9 && lo_ok {
                        V::Ok
                    } else {
                        V::Bad
                    }
                }
            }
        }
        _ => V::Pun,
    }
}

fn judge_copies(l: &Layout, reader: usize, pos: Pos, prog: &str, sites: Vec<Site>) -> Option<Finding> {
    let rx = &l.fields[reader];
    let bad = sites.iter().any(|s| s.3 == V::Bad);
    let list: Vec<String> = sites
        .iter()
        .take(3)
        .map(|(p, what, w, _, _)| {
            let _ = w;
            format!("{} at line {}", what, p.line)
        })
        .collect();
    let (level, code) = if bad { (Level::Warning, "copied-invalid") } else { (Level::Note, "copied-maybe") };
    Some(Finding {
        level,
        code,
        pos,
        message: format!("{} ({}) is read as a number, and on some paths its bytes are a copy of a value that {} valid: {}", rx.label(), rx.shape, if bad { "wasn't" } else { "may not have been" }, list.join("; ")),
        program: prog.to_string(),
        item: rx.label(),
        writes: sites.iter().map(|s| (s.0, s.1.clone())).collect(),
    })
}

/// How bad each copied definition is: as bad as the source it was copied
/// from, read where the MOVE was. Iterated, since copies chain.
fn taints(l: &Layout, a: &Analysis) -> Vec<V> {
    let mut t = vec![V::Ok; a.defs.len()];
    loop {
        let mut changed = false;
        for (i, d) in a.defs.iter().enumerate() {
            let (Some(src), Some(node)) = (d.copy_of, d.node) else { continue };
            let Some(state) = &a.state[node] else { continue };
            let (mut worst, mut definite, sites) = assess(l, a, state, src, &t);
            if !l.roots[l.fields[src].root].overlaid {
                // outside overlays only what was itself copied from a bad value counts
                worst = sites.iter().filter(|s| s.4).map(|s| s.3).max().unwrap_or(V::Ok);
                definite &= worst == V::Bad && sites.iter().all(|s| s.4);
            }
            let v = match worst {
                V::Ok | V::Pun => V::Ok,
                _ if definite => V::Bad,
                _ => V::Maybe,
            };
            if v > t[i] {
                t[i] = v;
                changed = true;
            }
        }
        if !changed {
            return t;
        }
    }
}

type Site = (Pos, String, usize, V, bool);

/// Worst verdict over the defs reaching `reader`'s bytes, whether some atom
/// is bad on every path, and the offending writes (with: copied?).
fn assess(l: &Layout, a: &Analysis, state: &flow::Bits, reader: usize, taint: &[V]) -> (V, bool, Vec<Site>) {
    let mut worst = V::Ok;
    let mut definite = false;
    let mut sites: Vec<Site> = vec![];
    let Some(atoms) = a.field_atoms.get(&reader) else { return (worst, definite, sites) };
    for &at in atoms {
        let mut n = 0;
        let mut nbad = 0;
        for d in a.atom_defs[at].iter().filter(|&d| state.get(d)) {
            n += 1;
            let def = &a.defs[d];
            let base = verdict(l, a, reader, def, &a.atoms[at], V::Ok);
            let v = verdict(l, a, reader, def, &a.atoms[at], taint[d]);
            if v == V::Bad {
                nbad += 1;
            }
            if v > V::Ok {
                worst = worst.max(v);
                let copied = v > base;
                match sites.iter_mut().find(|s| s.0 == def.pos && s.2 == def.writer) {
                    Some(s) => {
                        s.3 = s.3.max(v);
                        s.4 &= copied;
                    }
                    None => sites.push((def.pos, def.what.clone(), def.writer, v, copied)),
                }
            }
        }
        if n > 0 && nbad == n {
            definite = true;
        }
    }
    (worst, definite, sites)
}

fn judge(l: &Layout, a: &Analysis, taint: &[V], state: &flow::Bits, reader: usize, pos: Pos, prog: &str) -> Option<Finding> {
    let (worst, definite, mut bad_sites) = assess(l, a, state, reader, taint);
    if worst == V::Ok {
        return None;
    }
    let copied_only = bad_sites.iter().all(|s| s.4);
    // outside overlaid storage only copies of bad values are news: a plain
    // group MOVE into a record is how COBOL saves and restores records
    if !l.roots[l.fields[reader].root].overlaid && !copied_only {
        bad_sites.retain(|s| s.4);
        if bad_sites.is_empty() {
            return None;
        }
        return judge_copies(l, reader, pos, prog, bad_sites);
    }
    let rx = &l.fields[reader];
    bad_sites.sort_by_key(|s| std::cmp::Reverse(s.3));
    let sites: Vec<String> = bad_sites
        .iter()
        .take(3)
        .map(|(p, what, w, _, copied)| {
            let wx = &l.fields[*w];
            let how = if *w == reader { "itself".to_string() } else { wx.label() };
            if *copied {
                format!("{} at line {}", what, p.line)
            } else {
                format!("{} through {} at line {}", what, how, p.line)
            }
        })
        .collect();
    let more = if bad_sites.len() > 3 { format!(" and {} more", bad_sites.len() - 3) } else { String::new() };
    let first_w = &l.fields[bad_sites[0].2];
    let item = format!("{} ({})", rx.label(), rx.shape);
    let (level, code, message) = match worst {
        V::Pun => (
            Level::Note,
            "reinterpret",
            format!(
                "{} reads bytes last written as {} ({}{}): the value is reinterpreted, not converted",
                item,
                first_w.repr.describe(),
                sites.join("; "),
                more
            ),
        ),
        V::Maybe if copied_only => (
            Level::Note,
            "copied-maybe",
            format!("{} is read as a number, and its bytes are a copy of a value that may not have been valid: {}{}", item, sites.join("; "), more),
        ),
        _ if copied_only => (
            if definite { Level::Error } else { Level::Warning },
            "copied-invalid",
            format!("{} is read as a number, but its bytes {} a copy of a value that wasn't valid: {}{}", item, if definite { "are" } else { "may be" }, sites.join("; "), more),
        ),
        _ if definite => (
            Level::Error,
            "invalid-data",
            format!("{} is read as a number, but on every path here its bytes are not a valid value: last written by {}{}", item, sites.join("; "), more),
        ),
        _ => (
            Level::Warning,
            "may-be-invalid",
            format!("{} is read as a number, but its bytes may not be a valid value: last written by {}{}", item, sites.join("; "), more),
        ),
    };
    Some(Finding {
        level,
        code,
        pos,
        message,
        program: prog.to_string(),
        item: rx.label(),
        writes: bad_sites.iter().map(|s| (s.0, s.1.clone())).collect(),
    })
}
