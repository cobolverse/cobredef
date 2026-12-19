//! The procedure division as a control-flow graph whose nodes read and write
//! data items. Paragraphs and sections fall through; GO TO jumps; PERFORM of
//! a paragraph range is a call node (see [`crate::flow`] for how calls are
//! summarised); inline PERFORM, IF, EVALUATE, SEARCH and exception phrases
//! branch.

use crate::layout::{Layout, Repr};
use cobfront::ast::*;
use cobfront::diag::Pos;
use cobfront::printer;

/// What one byte holds after a write, as far as we can tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BC {
    Known(u8),
    /// Some character '0'-'9'.
    Digit,
    Unknown,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Content {
    /// The writer's own representation of a valid value (arithmetic, a
    /// numeric MOVE, VALUE, INITIALIZE...).
    Valid,
    /// Text, byte by byte from the start of the write.
    Bytes(Vec<BC>),
    /// Text we can't see (another field, STRING, ACCEPT...).
    Any,
    /// Filled from outside the program (READ, CALL BY REFERENCE).
    External,
}

#[derive(Debug, Clone)]
pub struct Write {
    pub field: usize,
    /// Concrete byte range, when narrower than the field (reference modification).
    pub range: Option<(u32, u32)>,
    pub content: Content,
    /// Replaces what was there on every path (false: one table element,
    /// a computed reference modification...).
    pub strong: bool,
    /// A MOVE copies this item's bytes: if they were bad, these are too.
    pub copy_of: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct Read {
    pub field: usize,
    pub pos: Pos,
    /// Written without subscripts.
    pub plain: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Effect {
    pub pos: Pos,
    /// Short description for messages: `MOVE "AB" TO WS-RED`.
    pub what: String,
    pub reads: Vec<Read>,
    pub writes: Vec<Write>,
}

#[derive(Debug, Clone)]
pub enum Kind {
    Nop,
    Eff(usize),
    Call(usize),
}

#[derive(Debug, Clone)]
pub struct Node {
    pub kind: Kind,
    pub succ: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Range {
    pub entry: usize,
    pub exit: usize,
    pub name: String,
}

#[derive(Debug, Default)]
pub struct Cfg {
    pub nodes: Vec<Node>,
    pub effects: Vec<Effect>,
    pub ranges: Vec<Range>,
    pub entry: usize,
    /// GOBACK and EXIT PROGRAM nodes: where a called program returns, its
    /// storage kept for the next CALL.
    pub returns: Vec<usize>,
}

struct ParaInfo {
    name: String,
    sect: usize,
    entry: usize,
    end: usize,
}

struct SectInfo {
    name: String,
    entry: usize,
    end: usize,
}

#[derive(Clone, Copy)]
struct Ctx {
    sect: usize,
    para: usize,
    next_sentence: usize,
    perform_exit: Option<usize>,
    perform_cycle: Option<usize>,
}

pub struct Builder<'a> {
    pub l: &'a Layout,
    /// (CALL position, argument index) -> the callee's view of the argument.
    pub call_views: &'a std::collections::HashMap<(Pos, usize), usize>,
    pub cfg: Cfg,
    paras: Vec<ParaInfo>,
    sects: Vec<SectInfo>,
}

impl<'a> Builder<'a> {
    pub fn build(p: &Program, l: &'a Layout, call_views: &'a std::collections::HashMap<(Pos, usize), usize>) -> Cfg {
        let mut b = Builder { l, call_views, cfg: Cfg::default(), paras: vec![], sects: vec![] };
        let pd = match &p.procedure {
            Some(pd) => pd,
            None => {
                b.cfg.entry = b.node(Kind::Nop, vec![]);
                return b.cfg;
            }
        };
        // declaratives are only entered by USE; analyse them as unreachable-but-present
        let all: Vec<&Section> = pd.sections.iter().chain(pd.declaratives.iter()).collect();
        // nodes for every section/paragraph entry and end, first
        for (si, s) in all.iter().enumerate() {
            let entry = b.node(Kind::Nop, vec![]);
            let end = b.node(Kind::Nop, vec![]);
            b.sects.push(SectInfo { name: s.name.clone(), entry, end });
            for p in &s.paragraphs {
                let entry = b.node(Kind::Nop, vec![]);
                let end = b.node(Kind::Nop, vec![]);
                b.paras.push(ParaInfo { name: p.name.clone(), sect: si, entry, end });
            }
        }
        // fall-through order: decls are not fallen into from the main code
        let n_main = pd.sections.len();
        let mut pi = 0;
        for (si, s) in all.iter().enumerate() {
            let first_para = pi;
            let next_sect = if si + 1 < n_main { Some(b.sects[si + 1].entry) } else { None };
            let send = b.sects[si].end;
            b.cfg.nodes[send].succ = next_sect.into_iter().collect();
            let sentry = b.sects[si].entry;
            b.cfg.nodes[sentry].succ = vec![if s.paragraphs.is_empty() { send } else { b.paras[first_para].entry }];
            for (k, p) in s.paragraphs.iter().enumerate() {
                let me = pi;
                pi += 1;
                let pend = b.paras[me].end;
                let after = if k + 1 < s.paragraphs.len() { b.paras[me + 1].entry } else { send };
                b.cfg.nodes[pend].succ = vec![after];
                let mut cont = pend;
                for se in p.sentences.iter().rev() {
                    let ctx = Ctx { sect: si, para: me, next_sentence: cont, perform_exit: None, perform_cycle: None };
                    cont = b.seq(&se.statements, cont, ctx);
                }
                let pentry = b.paras[me].entry;
                b.cfg.nodes[pentry].succ = vec![cont];
            }
        }
        b.cfg.entry = if n_main > 0 { b.sects[0].entry } else { b.node(Kind::Nop, vec![]) };
        b.cfg
    }

    fn node(&mut self, kind: Kind, succ: Vec<usize>) -> usize {
        self.cfg.nodes.push(Node { kind, succ });
        self.cfg.nodes.len() - 1
    }

    fn eff_node(&mut self, e: Effect, succ: Vec<usize>) -> usize {
        self.cfg.effects.push(e);
        let k = Kind::Eff(self.cfg.effects.len() - 1);
        self.node(k, succ)
    }

    fn seq(&mut self, stmts: &[Statement], cont: usize, ctx: Ctx) -> usize {
        let mut c = cont;
        for s in stmts.iter().rev() {
            c = self.stmt(s, c, ctx);
        }
        c
    }

    fn branch(&mut self, b: &Branch, cont: usize, ctx: Ctx) -> usize {
        match b {
            Branch::NextSentence => ctx.next_sentence,
            Branch::Statements { body } => self.seq(body, cont, ctx),
        }
    }

    // ---- procedure names -------------------------------------------------

    fn find_para(&self, name: &str, ctx: Ctx) -> Option<usize> {
        let (pn, sn) = match name.split_once(" OF ") {
            Some((p, s)) => (p, Some(s)),
            None => (name, None),
        };
        let hits: Vec<usize> = (0..self.paras.len())
            .filter(|&i| self.paras[i].name == pn && sn.is_none_or(|s| self.sects[self.paras[i].sect].name == s))
            .collect();
        hits.iter().copied().find(|&i| self.paras[i].sect == ctx.sect).or(if hits.len() == 1 { Some(hits[0]) } else { hits.first().copied() })
    }

    fn find_sect(&self, name: &str) -> Option<usize> {
        self.sects.iter().position(|s| s.name == name)
    }

    /// (entry, end) of a paragraph or section name.
    fn proc_name(&self, name: &str, ctx: Ctx) -> Option<(usize, usize)> {
        if let Some(p) = self.find_para(name, ctx) {
            return Some((self.paras[p].entry, self.paras[p].end));
        }
        self.find_sect(name).map(|s| (self.sects[s].entry, self.sects[s].end))
    }

    fn range(&mut self, t: &PerformTarget, ctx: Ctx) -> Option<usize> {
        let (entry, mut exit) = self.proc_name(&t.from, ctx)?;
        if let Some(th) = &t.thru {
            exit = self.proc_name(th, ctx)?.1;
        }
        let name = match &t.thru {
            Some(th) => format!("{} THRU {}", t.from, th),
            None => t.from.clone(),
        };
        let r = Range { entry, exit, name };
        if let Some(i) = self.cfg.ranges.iter().position(|x| x.entry == r.entry && x.exit == r.exit) {
            return Some(i);
        }
        self.cfg.ranges.push(r);
        Some(self.cfg.ranges.len() - 1)
    }

    // ---- statements --------------------------------------------------------

    fn stmt(&mut self, st: &Statement, cont: usize, ctx: Ctx) -> usize {
        let mut e = Effect { pos: st.pos, ..Default::default() };
        match &st.stmt {
            Stmt::If { cond, then, otherwise } => {
                let mut then_e = self.branch(then, cont, ctx);
                let mut else_e = match otherwise {
                    Some(b) => self.branch(b, cont, ctx),
                    None => cont,
                };
                let (pos_n, neg_n) = numeric_guards(cond);
                if let Some(n) = self.narrow(&pos_n, st.pos, then_e) {
                    then_e = n;
                }
                if let Some(n) = self.narrow(&neg_n, st.pos, else_e) {
                    else_e = n;
                }
                e.what = "IF".into();
                self.cond(cond, &mut e);
                self.eff_node(e, vec![then_e, else_e])
            }
            Stmt::Evaluate { subjects, whens, other } => {
                e.what = "EVALUATE".into();
                for s in subjects {
                    match s {
                        EvalSubject::Expr { expr } => self.expr(expr, &mut e),
                        EvalSubject::Cond { cond } => self.cond(cond, &mut e),
                        _ => {}
                    }
                }
                let mut succ = vec![];
                for w in whens {
                    for line in &w.conditions {
                        for o in line {
                            match o {
                                EvalObject::Cond { cond } => self.cond(cond, &mut e),
                                EvalObject::Value { from, thru, .. } => {
                                    self.expr(from, &mut e);
                                    if let Some(t) = thru {
                                        self.expr(t, &mut e);
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    succ.push(self.seq(&w.body, cont, ctx));
                }
                match other {
                    Some(o) => succ.push(self.seq(o, cont, ctx)),
                    None => succ.push(cont),
                }
                self.eff_node(e, succ)
            }
            Stmt::Perform { target, kind, body } => self.perform(st.pos, target.as_ref(), kind, body.as_deref(), cont, ctx),
            Stmt::GoTo { targets, depending } => {
                e.what = "GO TO".into();
                let mut succ: Vec<usize> = targets.iter().filter_map(|t| self.proc_name(t, ctx).map(|x| x.0)).collect();
                if let Some(d) = depending {
                    self.num_read(d, &mut e);
                    succ.push(cont);
                }
                self.eff_node(e, succ)
            }
            Stmt::Stop { kind: StopKind::Run { returning } } => {
                e.what = "STOP RUN".into();
                if let Some(r) = returning {
                    self.operand(r, &mut e);
                }
                self.eff_node(e, vec![])
            }
            Stmt::GoBack { returning } => {
                e.what = "GOBACK".into();
                if let Some(r) = returning {
                    self.operand(r, &mut e);
                }
                let n = self.eff_node(e, vec![]);
                self.cfg.returns.push(n);
                n
            }
            Stmt::Exit { kind } => match kind {
                ExitKind::Program { returning } => {
                    e.what = "EXIT PROGRAM".into();
                    if let Some(r) = returning {
                        self.operand(r, &mut e);
                    }
                    let n = self.eff_node(e, vec![]);
                    self.cfg.returns.push(n);
                    n
                }
                ExitKind::Function => self.node(Kind::Nop, vec![]),
                ExitKind::Perform { cycle: false } => ctx.perform_exit.unwrap_or(cont),
                ExitKind::Perform { cycle: true } => ctx.perform_cycle.unwrap_or(cont),
                ExitKind::Paragraph => self.paras[ctx.para].end,
                ExitKind::Section => self.sects[ctx.sect].end,
                ExitKind::Plain => cont,
            },
            Stmt::NextSentence => ctx.next_sentence,
            Stmt::Search { table, varying, at_end, whens, .. } => {
                e.what = "SEARCH".into();
                self.subscripts(table, &mut e);
                if let Some(v) = varying {
                    self.write(v, Src::Numeric, &mut e);
                }
                let mut succ = vec![];
                for w in whens {
                    self.cond(&w.cond, &mut e);
                    succ.push(match &w.body {
                        Some(b) => self.seq(b, cont, ctx),
                        None => ctx.next_sentence,
                    });
                }
                succ.push(match at_end {
                    Some(a) => self.seq(a, cont, ctx),
                    None => cont,
                });
                self.eff_node(e, succ)
            }
            Stmt::Sort { input, output, .. } => {
                e.what = "SORT".into();
                let mut c = cont;
                if let SortOutput::Procedure { target } = output {
                    if let Some(r) = self.range(target, ctx) {
                        c = self.node(Kind::Call(r), vec![c]);
                    }
                }
                if let SortInput::Procedure { target } = input {
                    if let Some(r) = self.range(target, ctx) {
                        c = self.node(Kind::Call(r), vec![c]);
                    }
                }
                self.eff_node(e, vec![c])
            }
            other => {
                let handlers = self.simple(other, &mut e);
                let mut succ = vec![cont];
                for h in handlers {
                    succ.push(self.seq(&h.body, cont, ctx));
                }
                self.eff_node(e, succ)
            }
        }
    }

    /// A node after which `idents` hold valid numbers (they passed IS NUMERIC).
    fn narrow(&mut self, idents: &[&Ident], pos: Pos, then: usize) -> Option<usize> {
        let mut e = Effect { pos, what: "IS NUMERIC test".into(), ..Default::default() };
        for id in idents {
            if let Some(f) = self.l.lookup(&id.name, &id.qualifiers) {
                if id.refmod.is_none() {
                    let strong = self.l.strong(f) && id.subscripts.is_empty();
                    e.writes.push(Write { field: f, range: None, content: Content::Valid, strong, copy_of: None });
                }
            }
        }
        if e.writes.is_empty() {
            return None;
        }
        Some(self.eff_node(e, vec![then]))
    }

    fn perform(&mut self, pos: Pos, target: Option<&PerformTarget>, kind: &PerformKind, body: Option<&[Statement]>, cont: usize, ctx: Ctx) -> usize {
        let mut head_e = Effect { pos, what: "PERFORM".into(), ..Default::default() };
        // the work: a call, or the inline body (which needs to know where the loop head is)
        let head = self.node(Kind::Nop, vec![]);
        let looped = !matches!(kind, PerformKind::Once);
        let after_body = if let PerformKind::Varying { clauses, .. } = kind {
            let mut step = Effect { pos, what: "PERFORM VARYING".into(), ..Default::default() };
            for c in clauses {
                self.num_read(&c.var, &mut step);
                self.expr(&c.by, &mut step);
                self.write_rmw(&c.var, &mut step);
            }
            self.eff_node(step, vec![head])
        } else if looped {
            head
        } else {
            cont
        };
        let work = match target {
            Some(t) => match self.range(t, ctx) {
                Some(r) => self.node(Kind::Call(r), vec![after_body]),
                None => after_body,
            },
            None => {
                let ictx = Ctx { perform_exit: Some(cont), perform_cycle: Some(after_body), ..ctx };
                self.seq(body.unwrap_or(&[]), after_body, ictx)
            }
        };
        match kind {
            PerformKind::Once => {
                self.cfg.nodes[head].succ = vec![work];
                head
            }
            PerformKind::Times { count } => {
                self.operand(count, &mut head_e);
                let h = self.eff_node(head_e, vec![work, cont]);
                self.cfg.nodes[head].succ = vec![h];
                h
            }
            PerformKind::Until { test_after, cond } => {
                self.cond(cond, &mut head_e);
                let h = self.eff_node(head_e, vec![work, cont]);
                self.cfg.nodes[head].succ = vec![h];
                if *test_after {
                    work
                } else {
                    h
                }
            }
            PerformKind::Varying { test_after, clauses } => {
                let mut init = Effect { pos, what: "PERFORM VARYING".into(), ..Default::default() };
                for c in clauses {
                    self.expr(&c.from, &mut init);
                    self.write(&c.var, Src::Numeric, &mut init);
                    self.cond(&c.until, &mut head_e);
                }
                let h = self.eff_node(head_e, vec![work, cont]);
                self.cfg.nodes[head].succ = vec![h];
                let first = if *test_after { work } else { h };
                self.eff_node(init, vec![first])
            }
            PerformKind::Forever => {
                self.cfg.nodes[head].succ = vec![work];
                head
            }
        }
    }

    /// Reads and writes of a statement without control flow of its own.
    /// Returns its exception phrases.
    fn simple<'s>(&mut self, s: &'s Stmt, e: &mut Effect) -> Vec<&'s Handler> {
        let mut hs: Vec<&Handler> = vec![];
        match s {
            Stmt::Move { corresponding, from, to } => {
                e.what = format!("MOVE {}", short(&printer::operand(from)));
                if *corresponding {
                    self.operand_subs(from, e);
                    for t in to {
                        self.corresponding(from, t, e);
                    }
                } else {
                    // a numeric sender is read as a number when some receiver is a number
                    let numeric_rcv = to.iter().any(|t| self.is_numeric_ref(t));
                    if numeric_rcv {
                        self.operand(from, e);
                    } else {
                        self.operand_subs(from, e);
                    }
                    for t in to {
                        self.write(t, Src::Op(from), e);
                    }
                }
            }
            Stmt::Add { corresponding, operands, to, giving, handlers } | Stmt::Subtract { corresponding, operands, from: to, giving, handlers } => {
                e.what = if matches!(s, Stmt::Add { .. }) { "ADD" } else { "SUBTRACT" }.into();
                hs.extend(handlers);
                for o in operands {
                    self.operand(o, e);
                }
                if *corresponding {
                    if let Some(Operand::Ident { ident }) = operands.first() {
                        for t in to {
                            self.corresponding(&Operand::Ident { ident: ident.clone() }, &t.ident, e);
                        }
                    }
                } else {
                    for t in to {
                        self.num_read(&t.ident, e);
                    }
                    // ADD A TO B computes from B's old bytes: if they were bad, so is the result
                    for t in to {
                        if giving.is_empty() {
                            self.write_rmw(&t.ident, e);
                        }
                    }
                    for t in giving {
                        self.write(&t.ident, Src::Numeric, e);
                    }
                }
            }
            Stmt::Multiply { operand, by, by_operand, giving, handlers } => {
                e.what = "MULTIPLY".into();
                hs.extend(handlers);
                self.operand(operand, e);
                if let Some(b) = by_operand {
                    self.operand(b, e);
                }
                for t in by {
                    self.num_read(&t.ident, e);
                    if giving.is_empty() {
                        self.write_rmw(&t.ident, e);
                    }
                }
                for t in giving {
                    self.write(&t.ident, Src::Numeric, e);
                }
            }
            Stmt::Divide { operand, targets, other, giving, remainder, handlers, .. } => {
                e.what = "DIVIDE".into();
                hs.extend(handlers);
                self.operand(operand, e);
                if let Some(o) = other {
                    self.operand(o, e);
                }
                for t in targets {
                    self.num_read(&t.ident, e);
                    if giving.is_empty() {
                        self.write_rmw(&t.ident, e);
                    }
                }
                for t in giving {
                    self.write(&t.ident, Src::Numeric, e);
                }
                if let Some(r) = remainder {
                    self.write(r, Src::Numeric, e);
                }
            }
            Stmt::Compute { targets, expr, handlers } => {
                e.what = "COMPUTE".into();
                hs.extend(handlers);
                self.expr(expr, e);
                for t in targets {
                    self.write(&t.ident, Src::Numeric, e);
                }
            }
            Stmt::Initialize { targets, with_filler, .. } => {
                e.what = "INITIALIZE".into();
                for t in targets {
                    self.subscripts(t, e);
                    if let Some(f) = self.l.lookup(&t.name, &t.qualifiers) {
                        let sub = !t.subscripts.is_empty();
                        self.initialize(f, *with_filler, sub, e, true);
                    }
                }
            }
            Stmt::Accept { target, handlers, .. } => {
                e.what = "ACCEPT".into();
                hs.extend(handlers);
                self.write(target, Src::Unknown, e);
            }
            Stmt::Display { items, handlers, .. } => {
                e.what = "DISPLAY".into();
                hs.extend(handlers);
                for o in items {
                    self.operand(o, e);
                }
            }
            Stmt::String { sources, into, pointer, handlers } => {
                e.what = "STRING".into();
                hs.extend(handlers);
                for s in sources {
                    for o in &s.items {
                        self.operand_subs(o, e);
                    }
                    if let Some(d) = &s.delimiter {
                        self.operand_subs(d, e);
                    }
                }
                if let Some(p) = pointer {
                    self.num_read(p, e);
                    self.write_rmw(p, e);
                }
                self.write_weak(into, Src::Unknown, e);
            }
            Stmt::Unstring { source, delimiters, into, pointer, tallying, counts, handlers } => {
                e.what = "UNSTRING".into();
                hs.extend(handlers);
                self.operand_subs(source, e);
                for d in delimiters {
                    if let Some(v) = &d.value {
                        self.operand_subs(v, e);
                    }
                }
                for p in pointer.iter().chain(tallying.iter()) {
                    self.num_read(p, e);
                    self.write_rmw(p, e);
                }
                for t in into {
                    // only the receivers that get a field are written
                    self.write_weak(&t.target, Src::Unknown, e);
                    if let Some(d) = &t.delimiter_in {
                        self.write_weak(d, Src::Unknown, e);
                    }
                    if let Some(c) = &t.count_in {
                        self.write_weak(c, Src::Numeric, e);
                    }
                }
                for c in counts {
                    self.write_weak(c, Src::Numeric, e);
                }
            }
            Stmt::Inspect { target, tallying, replacing, converting } => {
                e.what = "INSPECT".into();
                self.operand_subs(target, e);
                for t in tallying {
                    self.num_read(&t.counter, e);
                    for it in &t.items {
                        if let Some(v) = &it.value {
                            self.operand_subs(v, e);
                        }
                    }
                    self.write_rmw(&t.counter, e);
                }
                if !replacing.is_empty() || converting.is_some() {
                    if let Operand::Ident { ident } = target {
                        if self.is_numeric_ref(ident) {
                            self.write(ident, Src::Numeric, e);
                        } else {
                            self.write(ident, Src::Unknown, e);
                        }
                    }
                }
            }
            Stmt::Set { targets, action } => {
                e.what = "SET".into();
                match action {
                    SetAction::ToTrue | SetAction::ToFalse => {
                        for t in targets {
                            if let Operand::Ident { ident } = t {
                                self.set_condition(ident, matches!(action, SetAction::ToTrue), e);
                            }
                        }
                    }
                    SetAction::To { value } | SetAction::UpBy { value } | SetAction::DownBy { value } => {
                        self.operand(value, e);
                        let rmw = !matches!(action, SetAction::To { .. });
                        for t in targets {
                            if let Operand::Ident { ident } = t {
                                if rmw {
                                    self.num_read(ident, e);
                                    self.write_rmw(ident, e);
                                } else {
                                    self.write(ident, Src::Numeric, e);
                                }
                            }
                        }
                    }
                    _ => {
                        for t in targets {
                            if let Operand::Ident { ident } = t {
                                self.write(ident, Src::External, e);
                            }
                        }
                    }
                }
            }
            Stmt::Call { program, using, returning, handlers } => {
                e.what = format!("CALL {}", short(&printer::operand(program)));
                hs.extend(handlers);
                self.operand_subs(program, e);
                for (i, a) in using.iter().enumerate() {
                    if let (Some(&v), Some(Operand::Ident { ident })) = (self.call_views.get(&(e.pos, i)), &a.value) {
                        // the callee reads these bytes as its own parameter
                        e.reads.push(Read { field: v, pos: ident.pos, plain: false });
                    }
                    // a number passed on is used as one by the callee, which may
                    // also write it back through its own LINKAGE item of the same shape
                    if let Some(o) = &a.value {
                        self.operand(o, e);
                    }
                    if let (PassMode::Reference, Some(Operand::Ident { ident })) = (&a.mode, &a.value) {
                        self.write_weak(ident, Src::Unknown, e);
                    }
                }
                if let Some(r) = returning {
                    self.write(r, Src::External, e);
                }
            }
            Stmt::Read { file, into, key, handlers, .. } => {
                e.what = "READ".into();
                hs.extend(handlers);
                if let Some(k) = key {
                    self.operand_subs(&Operand::Ident { ident: k.clone() }, e);
                }
                self.read_file(file, into.as_ref(), e);
            }
            Stmt::Return { file, into, handlers } => {
                e.what = "RETURN".into();
                hs.extend(handlers);
                self.read_file(file, into.as_ref(), e);
            }
            Stmt::Write { record, from, handlers, .. } | Stmt::Rewrite { record, from, handlers } => {
                e.what = "WRITE".into();
                hs.extend(handlers);
                if let Some(f) = from {
                    self.operand_subs(f, e);
                    self.write(record, Src::Op(f), e);
                }
            }
            Stmt::Release { record, from } => {
                e.what = "RELEASE".into();
                if let Some(f) = from {
                    self.operand_subs(f, e);
                    self.write(record, Src::Op(f), e);
                }
            }
            Stmt::Delete { handlers, .. } | Stmt::Start { handlers, .. } => hs.extend(handlers),
            Stmt::Cancel { .. } | Stmt::Open { .. } | Stmt::Close { .. } | Stmt::Continue => {}
            Stmt::Allocate { target, returning, .. } => {
                for x in std::iter::once(target).chain(returning.iter()) {
                    self.write(x, Src::External, e);
                }
            }
            _ => {}
        }
        hs
    }

    fn read_file(&mut self, file: &str, into: Option<&Ident>, e: &mut Effect) {
        if let Some(&root) = self.l.file_roots.get(file) {
            // the record area is filled from outside: no view wrote it
            for (f, x) in self.l.fields.iter().enumerate() {
                if x.root == root && x.parent.is_none() {
                    e.writes.push(Write { field: f, range: None, content: Content::External, strong: true, copy_of: None });
                }
            }
        }
        if let Some(i) = into {
            self.write(i, Src::External, e);
        }
    }

    fn set_condition(&mut self, id: &Ident, truth: bool, e: &mut Effect) {
        self.subscripts(id, e);
        let Some(c) = self.l.lookup(&id.name, &id.qualifiers) else { return };
        let cf = &self.l.fields[c];
        if !cf.is_cond() {
            return;
        }
        let Some(parent) = cf.parent else { return };
        let v = if truth { cf.cond_values.first().map(|v| v.from.clone()) } else { None };
        let p = &self.l.fields[parent];
        let content = if p.repr.is_numeric() {
            Content::Valid
        } else {
            match v {
                Some(Value::Literal { lit }) => text_from_literal(&lit, p.size, p.justified),
                Some(Value::Figurative { fig, .. }) => fill(fig_byte(fig), p.size),
                _ => Content::Any,
            }
        };
        let strong = self.l.strong(parent) && id.subscripts.is_empty();
        e.writes.push(Write { field: parent, range: None, content, strong, copy_of: None });
    }

    fn initialize(&self, f: usize, filler: bool, sub: bool, e: &mut Effect, top: bool) {
        let x = &self.l.fields[f];
        if x.is_cond() || (!top && x.redefining && !self.l.fields[f].parent.is_some_and(|p| self.l.fields[p].redefining)) {
            return;
        }
        if !top && x.name.is_none() && !filler {
            return;
        }
        if x.elementary {
            let content = if x.repr == Repr::Text { fill(b' ', x.size) } else { Content::Valid };
            let strong = !sub && self.l.strong(f);
            e.writes.push(Write { field: f, range: None, content, strong, copy_of: None });
        } else {
            for &c in &x.children {
                self.initialize(c, filler, sub, e, false);
            }
        }
    }

    fn corresponding(&mut self, from: &Operand, to: &Ident, e: &mut Effect) {
        let Operand::Ident { ident: src } = from else { return };
        let (Some(a), Some(b)) = (self.l.lookup(&src.name, &src.qualifiers), self.l.lookup(&to.name, &to.qualifiers)) else {
            return;
        };
        for &cb in &self.l.fields[b].children.clone() {
            let nb = &self.l.fields[cb];
            if nb.name.is_none() || nb.is_cond() || nb.redefining {
                continue;
            }
            if self.l.fields[a].children.iter().any(|&ca| self.l.fields[ca].name == nb.name) {
                let content = if nb.repr.is_numeric() { Content::Valid } else { Content::Any };
                e.writes.push(Write { field: cb, range: None, content, strong: false, copy_of: None });
            }
        }
    }

    // ---- reads ------------------------------------------------------------

    fn is_numeric_ref(&self, id: &Ident) -> bool {
        id.refmod.is_none() && self.l.lookup(&id.name, &id.qualifiers).is_some_and(|f| self.l.fields[f].repr.is_numeric())
    }

    /// A data reference used as a value: a number read if it names a numeric item.
    fn num_read(&mut self, id: &Ident, e: &mut Effect) {
        self.subscripts(id, e);
        if id.refmod.is_some() {
            return;
        }
        if let Some(f) = self.l.lookup(&id.name, &id.qualifiers) {
            let x = &self.l.fields[f];
            if x.is_cond() {
                if let Some(p) = x.parent {
                    if self.l.fields[p].repr.is_numeric() {
                        e.reads.push(Read { field: p, pos: id.pos, plain: id.subscripts.is_empty() });
                    }
                }
            } else if x.elementary && x.repr.is_numeric() {
                e.reads.push(Read { field: f, pos: id.pos, plain: id.subscripts.is_empty() });
            }
        }
    }

    fn subscripts(&mut self, id: &Ident, e: &mut Effect) {
        for s in &id.subscripts {
            if let Subscript::Expr { expr } = s {
                self.expr(expr, e);
            }
        }
        if let Some(r) = &id.refmod {
            self.expr(&r.start, e);
            if let Some(l) = &r.length {
                self.expr(l, e);
            }
        }
    }

    fn operand(&mut self, o: &Operand, e: &mut Effect) {
        match o {
            Operand::Ident { ident } => self.num_read(ident, e),
            Operand::Function { call } => {
                for a in &call.args {
                    self.expr(a, e);
                }
            }
            Operand::LengthOf { ident } | Operand::AddressOf { ident } => self.subscripts(ident, e),
            _ => {}
        }
    }

    /// Only the subscripts and reference modifiers are read as numbers.
    fn operand_subs(&mut self, o: &Operand, e: &mut Effect) {
        match o {
            Operand::Ident { ident } | Operand::LengthOf { ident } | Operand::AddressOf { ident } => self.subscripts(ident, e),
            Operand::Function { .. } => self.operand(o, e),
            _ => {}
        }
    }

    fn expr(&mut self, x: &Expr, e: &mut Effect) {
        match x {
            Expr::Operand { operand } => self.operand(operand, e),
            Expr::Neg { expr } | Expr::Plus { expr } => self.expr(expr, e),
            Expr::Binary { left, right, .. } => {
                self.expr(left, e);
                self.expr(right, e);
            }
        }
    }

    fn cond(&mut self, c: &Cond, e: &mut Effect) {
        match c {
            Cond::Relation { left, right, .. } => {
                self.expr(left, e);
                self.expr(right, e);
            }
            // a class test is how you check a REDEFINES view: not a use
            Cond::Class { operand, .. } => {
                if let Expr::Operand { operand: o } = operand {
                    self.operand_subs(o, e);
                } else {
                    self.expr(operand, e);
                }
            }
            Cond::Sign { operand, .. } => self.expr(operand, e),
            Cond::Name { ident } => self.num_read(ident, e),
            Cond::Omitted { ident, .. } => self.subscripts(ident, e),
            Cond::Not { cond } => self.cond(cond, e),
            Cond::And { left, right } | Cond::Or { left, right } => {
                self.cond(left, e);
                self.cond(right, e);
            }
        }
    }

    // ---- writes -----------------------------------------------------------

    /// A number updated from its own old value (ADD TO, a counter): valid
    /// if it was, so the old bytes' definitions stay alongside.
    fn write_rmw(&mut self, id: &Ident, e: &mut Effect) {
        self.write_weak(id, Src::Numeric, e);
    }

    fn write_weak(&mut self, id: &Ident, src: Src, e: &mut Effect) {
        let n = e.writes.len();
        self.write(id, src, e);
        for w in &mut e.writes[n..] {
            w.strong = false;
        }
    }

    fn write(&mut self, id: &Ident, src: Src, e: &mut Effect) {
        self.subscripts(id, e);
        let Some(f) = self.l.lookup(&id.name, &id.qualifiers) else { return };
        let x = &self.l.fields[f];
        if x.is_cond() {
            return;
        }
        let strong = self.l.strong(f) && id.subscripts.is_empty();
        if let Src::External = src {
            e.writes.push(Write { field: f, range: None, content: Content::External, strong: false, copy_of: None });
            return;
        }
        if let Some(r) = &id.refmod {
            // text written into part of the item
            let start = lit_num(&r.start);
            let len = match &r.length {
                Some(l) => lit_num(l),
                None => start.map(|s| (x.size as i64) - s + 1),
            };
            match (start, len) {
                (Some(s), Some(n)) if s >= 1 && n >= 1 && s - 1 + n <= x.size as i64 => {
                    let a = x.offset + (s - 1) as u32;
                    let content = text_content(&src, n as u32, false, self.l);
                    e.writes.push(Write { field: f, range: Some((a, a + n as u32)), content, strong, copy_of: None });
                }
                _ => {
                    let content = match text_content(&src, x.size, false, self.l) {
                        Content::Bytes(_) => Content::Any,
                        c => c,
                    };
                    e.writes.push(Write { field: f, range: None, content, strong: false, copy_of: None });
                }
            }
            return;
        }
        // MOVE from an item: a number's bytes carry its validity on, and
        // text is looked up where the MOVE happens (see `resolve_copy`)
        let copy_of = match &src {
            Src::Op(Operand::Ident { ident: s }) if s.refmod.is_none() && s.subscripts.is_empty() => self
                .l
                .lookup(&s.name, &s.qualifiers)
                .filter(|&sf| self.l.fields[sf].elementary && !self.l.fields[sf].in_table && !self.l.fields[sf].is_cond()),
            _ => None,
        };
        if x.repr.is_numeric() || x.repr == Repr::Other {
            e.writes.push(Write { field: f, range: None, content: Content::Valid, strong, copy_of });
            return;
        }
        // text receiver: an elementary alphanumeric item or a group
        if !x.elementary {
            if let Src::Op(Operand::Ident { ident: s }) = &src {
                if let Some(sf) = self.l.lookup(&s.name, &s.qualifiers) {
                    if s.refmod.is_none() && !self.l.fields[sf].elementary && self.l.same_shape(sf, f) {
                        // record to record with the same layout: every field keeps its meaning
                        let (mut leaves, mut from) = (vec![], vec![]);
                        self.l.leaves(f, &mut leaves);
                        self.l.leaves(sf, &mut from);
                        for (lf, sl) in leaves.into_iter().zip(from) {
                            let lx = &self.l.fields[lf];
                            let content = if lx.repr == Repr::Text { Content::Any } else { Content::Valid };
                            let strong = strong && self.l.strong(lf);
                            let copy_of = if lx.repr.is_numeric() { Some(sl) } else { None };
                            e.writes.push(Write { field: lf, range: None, content, strong, copy_of });
                        }
                        return;
                    }
                }
            }
        }
        let content = text_content(&src, x.size, x.justified, self.l);
        e.writes.push(Write { field: f, range: None, content, strong, copy_of });
    }
}

/// Where the value written comes from.
pub enum Src<'s> {
    /// A computed number (arithmetic, a counter).
    Numeric,
    Op(&'s Operand),
    Unknown,
    External,
}

fn short(s: &str) -> String {
    if s.chars().count() > 40 {
        let t: String = s.chars().take(37).collect();
        format!("{}...", t)
    } else {
        s.to_string()
    }
}

fn lit_num(x: &Expr) -> Option<i64> {
    match x {
        Expr::Operand { operand: Operand::Literal { lit } } if lit.kind == LitKind::Numeric => lit.value.parse().ok(),
        _ => None,
    }
}

/// Identifiers a condition proves numeric when it is true, and when it is false.
fn numeric_guards(c: &Cond) -> (Vec<&Ident>, Vec<&Ident>) {
    match c {
        Cond::Class { operand: Expr::Operand { operand: Operand::Ident { ident } }, class: ClassTest::Numeric, not } => {
            if *not {
                (vec![], vec![ident])
            } else {
                (vec![ident], vec![])
            }
        }
        Cond::Not { cond } => {
            let (a, b) = numeric_guards(cond);
            (b, a)
        }
        Cond::And { left, right } => {
            let (mut a, _) = numeric_guards(left);
            a.extend(numeric_guards(right).0);
            (a, vec![])
        }
        Cond::Or { left, right } => {
            let (_, mut b) = numeric_guards(left);
            b.extend(numeric_guards(right).1);
            (vec![], b)
        }
        _ => (vec![], vec![]),
    }
}

pub fn fig_byte(f: Figurative) -> u8 {
    match f {
        Figurative::Zero => b'0',
        Figurative::Space => b' ',
        Figurative::HighValue => 0xff,
        Figurative::LowValue | Figurative::Null => 0,
        Figurative::Quote => b'"',
    }
}

pub fn fill(b: u8, n: u32) -> Content {
    Content::Bytes(vec![BC::Known(b); n as usize])
}

fn hex_decode(text: &str) -> Option<Vec<u8>> {
    let q = text.find(['"', '\''])?;
    let inner = &text[q + 1..text.len().saturating_sub(1)];
    if !inner.len().is_multiple_of(2) {
        return None;
    }
    (0..inner.len()).step_by(2).map(|i| u8::from_str_radix(&inner[i..i + 2], 16).ok()).collect()
}

fn place(bytes: Vec<BC>, n: u32, justified: bool) -> Content {
    let n = n as usize;
    let mut v = bytes;
    if justified {
        if v.len() > n {
            v.drain(..v.len() - n);
        }
        let mut out = vec![BC::Known(b' '); n - v.len()];
        out.extend(v);
        Content::Bytes(out)
    } else {
        v.truncate(n);
        v.resize(n, BC::Known(b' '));
        Content::Bytes(v)
    }
}

pub fn text_from_literal(lit: &Literal, n: u32, justified: bool) -> Content {
    let bytes: Option<Vec<u8>> = match lit.kind {
        LitKind::Alphanumeric | LitKind::NullTerminated => Some(lit.value.bytes().collect()),
        LitKind::Hex => hex_decode(&lit.text),
        // a numeric literal moved to text: its digits, as an unsigned integer
        LitKind::Numeric if lit.value.bytes().all(|b| b.is_ascii_digit()) => Some(lit.value.bytes().collect()),
        _ => None,
    };
    match bytes {
        Some(b) => place(b.into_iter().map(BC::Known).collect(), n, justified),
        None => Content::Any,
    }
}

fn text_content(src: &Src, n: u32, justified: bool, l: &Layout) -> Content {
    match src {
        Src::Numeric => Content::Any,
        Src::Unknown => Content::Any,
        Src::External => Content::External,
        Src::Op(o) => match o {
            Operand::Literal { lit } => text_from_literal(lit, n, justified),
            Operand::Figurative { fig } => fill(fig_byte(*fig), n),
            Operand::AllLiteral { lit } => {
                let pat: Vec<u8> = lit.value.bytes().collect();
                if pat.is_empty() {
                    Content::Any
                } else {
                    Content::Bytes((0..n as usize).map(|i| BC::Known(pat[i % pat.len()])).collect())
                }
            }
            Operand::Ident { ident } if ident.refmod.is_none() => {
                // a numeric integer moved to text: its digits
                match l.lookup(&ident.name, &ident.qualifiers).map(|f| &l.fields[f].repr) {
                    Some(Repr::Zoned { digits, scale: 0, .. }) | Some(Repr::Packed { digits, .. }) => {
                        place(vec![BC::Digit; *digits as usize], n, justified)
                    }
                    _ => Content::Any,
                }
            }
            _ => Content::Any,
        },
    }
}
