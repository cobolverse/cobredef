//! Reaching definitions over the bytes of overlaid storage.
//!
//! The bytes of every overlaid root are cut into *atoms* at every item
//! boundary. A write makes one definition per atom it covers, carrying the
//! item that wrote it and what the bytes hold. A strong write kills every
//! other definition of its atoms.
//!
//! That is a gen/kill problem, so a PERFORM can be summarised exactly as
//! one gen/kill pair (the union of its paths' gens, the intersection of
//! their kills): a performed paragraph is analysed once, and every call
//! site gets back what it put in, changed only by the paragraph. The
//! states *inside* a paragraph are the union over its callers.

use crate::cfg::{Cfg, Content, Kind, BC};
use crate::layout::Layout;
use cobfront::diag::Pos;
use std::collections::HashMap;

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Bits(Vec<u64>);

impl Bits {
    pub fn new(n: usize) -> Bits {
        Bits(vec![0; n.div_ceil(64)])
    }
    pub fn set(&mut self, i: usize) {
        self.0[i / 64] |= 1 << (i % 64);
    }
    pub fn get(&self, i: usize) -> bool {
        self.0[i / 64] >> (i % 64) & 1 == 1
    }
    fn or(&mut self, o: &Bits) -> bool {
        let mut ch = false;
        for (a, b) in self.0.iter_mut().zip(&o.0) {
            let n = *a | b;
            ch |= n != *a;
            *a = n;
        }
        ch
    }
    fn and(&mut self, o: &Bits) {
        for (a, b) in self.0.iter_mut().zip(&o.0) {
            *a &= b;
        }
    }
    fn minus(&mut self, o: &Bits) {
        for (a, b) in self.0.iter_mut().zip(&o.0) {
            *a &= !b;
        }
    }
    pub fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        self.0.iter().enumerate().flat_map(|(w, &x)| (0..64).filter(move |b| x >> b & 1 == 1).map(move |b| w * 64 + b))
    }
}

/// `x -> gen ∪ (x − kill)`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct GenKill {
    pub gen: Bits,
    pub kill: Bits,
}

impl GenKill {
    fn identity(n: usize) -> GenKill {
        GenKill { gen: Bits::new(n), kill: Bits::new(n) }
    }
    fn apply(&self, x: &Bits) -> Bits {
        let mut r = x.clone();
        r.minus(&self.kill);
        r.or(&self.gen);
        r
    }
    /// `self` then `next`.
    fn then(&self, next: &GenKill) -> GenKill {
        let mut gen = self.gen.clone();
        gen.minus(&next.kill);
        gen.or(&next.gen);
        let mut kill = self.kill.clone();
        kill.or(&next.kill);
        GenKill { gen, kill }
    }
    /// Union of paths: returns whether `self` changed.
    fn join(&mut self, o: &GenKill) -> bool {
        let before = self.clone();
        self.gen.or(&o.gen);
        self.kill.and(&o.kill);
        *self != before
    }
}

#[derive(Debug, Clone)]
pub struct Atom {
    pub root: usize,
    pub lo: u32,
    pub hi: u32,
}

#[derive(Debug, Clone)]
pub struct Def {
    pub atom: usize,
    /// The item whose view wrote the bytes; None for a group's VALUE.
    pub writer: usize,
    pub content: Content,
    pub pos: Pos,
    pub what: String,
    /// A MOVE copied these bytes from that item.
    pub copy_of: Option<usize>,
    /// The node that wrote it (None: initial value).
    pub node: Option<usize>,
    /// Concrete offset where the write starts.
    pub start: u32,
}

pub struct Analysis {
    pub atoms: Vec<Atom>,
    pub defs: Vec<Def>,
    /// Atoms of each overlaid field (smashed coordinates).
    pub field_atoms: HashMap<usize, Vec<usize>>,
    /// Defs of each atom.
    pub atom_defs: Vec<Bits>,
    /// Per effect: the defs each of its writes makes, and the transfer.
    eff_tf: Vec<GenKill>,
    /// State at each node, union over contexts (None: unreachable).
    pub state: Vec<Option<Bits>>,
}

impl Analysis {
    /// `reentrant`: a called program without IS INITIAL starts each CALL with
    /// the storage the last one left.
    pub fn run(l: &Layout, cfg: &Cfg, init: &[(usize, Content, Pos, String, bool)], reentrant: bool) -> Analysis {
        // atoms
        let mut atoms = vec![];
        let mut root_atoms: HashMap<usize, Vec<usize>> = HashMap::new();
        for (r, root) in l.roots.iter().enumerate() {
            let _ = root;
            let mut cuts = vec![];
            for (f, x) in l.fields.iter().enumerate() {
                if x.root == r && !x.is_cond() {
                    for (a, b) in l.field_ranges(f) {
                        cuts.push(a);
                        cuts.push(b);
                    }
                }
            }
            cuts.sort();
            cuts.dedup();
            for w in cuts.windows(2) {
                root_atoms.entry(r).or_default().push(atoms.len());
                atoms.push(Atom { root: r, lo: w[0], hi: w[1] });
            }
        }
        let atoms_in = |r: usize, ranges: &[(u32, u32)]| -> Vec<usize> {
            root_atoms
                .get(&r)
                .map(|v| v.iter().copied().filter(|&a| ranges.iter().any(|&(s, e)| atoms[a].lo >= s && atoms[a].hi <= e)).collect())
                .unwrap_or_default()
        };
        let mut field_atoms = HashMap::new();
        for (f, x) in l.fields.iter().enumerate() {
            if !x.is_cond() {
                field_atoms.insert(f, atoms_in(x.root, &l.field_ranges(f)));
            }
        }
        // defs: initial values, then every write
        let mut defs: Vec<Def> = vec![];
        let make = |defs: &mut Vec<Def>, field: usize, range: Option<(u32, u32)>, content: &Content, pos: Pos, what: &str, copy_of: Option<usize>, node: Option<usize>| -> Vec<usize> {
            let x = &l.fields[field];
            let (start, ranges) = match range {
                Some((a, b)) => (a, l.abs_ranges(x.root, a, b)),
                None => (x.offset, l.field_ranges(field)),
            };
            let mut out = vec![];
            for a in atoms_in(x.root, &ranges) {
                let at = &atoms[a];
                // bytes only line up when the write doesn't cross tables
                let c = match content {
                    Content::Bytes(v) => {
                        let s = at.lo.checked_sub(start).map(|d| d as usize);
                        match s {
                            Some(s) if ranges.len() == 1 && s + ((at.hi - at.lo) as usize) <= v.len() => {
                                Content::Bytes(v[s..s + (at.hi - at.lo) as usize].to_vec())
                            }
                            _ => Content::Bytes(vec![BC::Unknown; (at.hi - at.lo) as usize]),
                        }
                    }
                    c => c.clone(),
                };
                out.push(defs.len());
                defs.push(Def { atom: a, writer: field, content: c, pos, what: what.to_string(), copy_of, node, start });
            }
            out
        };
        let mut init_defs = vec![];
        for (f, c, pos, what, _) in init {
            init_defs.extend(make(&mut defs, *f, None, c, *pos, what, None, None));
        }
        let mut eff_node = vec![0; cfg.effects.len()];
        for (i, n) in cfg.nodes.iter().enumerate() {
            if let Kind::Eff(e) = n.kind {
                eff_node[e] = i;
            }
        }
        let mut eff_writes: Vec<Vec<(Vec<usize>, bool)>> = vec![];
        for (ei, e) in cfg.effects.iter().enumerate() {
            let mut ws = vec![];
            for w in &e.writes {
                let ds = make(&mut defs, w.field, w.range, &w.content, e.pos, &e.what, w.copy_of, Some(eff_node[ei]));
                ws.push((ds, w.strong));
            }
            eff_writes.push(ws);
        }
        let n = defs.len();
        let mut atom_defs = vec![Bits::new(n); atoms.len()];
        for (i, d) in defs.iter().enumerate() {
            atom_defs[d.atom].set(i);
        }
        let eff_tf: Vec<GenKill> = eff_writes
            .iter()
            .map(|ws| {
                let mut tf = GenKill::identity(n);
                for (ds, strong) in ws {
                    let mut step = GenKill::identity(n);
                    for &d in ds {
                        step.gen.set(d);
                        if *strong {
                            step.kill.or(&atom_defs[defs[d].atom]);
                        }
                    }
                    tf = tf.then(&step);
                }
                tf
            })
            .collect();
        let mut a = Analysis { atoms, defs, field_atoms, atom_defs, eff_tf, state: vec![] };
        let sums = a.summaries(cfg, n);
        let mut init_bits = Bits::new(n);
        for d in init_defs {
            init_bits.set(d);
        }
        loop {
            a.state = a.states(cfg, &sums, init_bits.clone(), n);
            if !reentrant {
                break;
            }
            let mut changed = false;
            for &r in &cfg.returns {
                if let Some(st) = &a.state[r] {
                    let mut out = st.clone();
                    if let Kind::Eff(e) = cfg.nodes[r].kind {
                        out = a.eff_tf[e].apply(&out);
                    }
                    changed |= init_bits.or(&out);
                }
            }
            if !changed {
                break;
            }
        }
        a
    }

    fn node_tf(&self, cfg: &Cfg, node: usize, sums: &[Option<GenKill>], n: usize) -> Option<GenKill> {
        match cfg.nodes[node].kind {
            Kind::Nop => Some(GenKill::identity(n)),
            Kind::Eff(e) => Some(self.eff_tf[e].clone()),
            Kind::Call(r) => sums[r].clone(),
        }
    }

    /// Gen/kill summary of every PERFORM range (None: never returns).
    fn summaries(&self, cfg: &Cfg, n: usize) -> Vec<Option<GenKill>> {
        let mut sums: Vec<Option<GenKill>> = vec![None; cfg.ranges.len()];
        loop {
            let mut changed = false;
            for (ri, r) in cfg.ranges.iter().enumerate() {
                // val[node]: function from range entry to entry of node
                let mut val: Vec<Option<GenKill>> = vec![None; cfg.nodes.len()];
                val[r.entry] = Some(GenKill::identity(n));
                let mut work = vec![r.entry];
                while let Some(x) = work.pop() {
                    if x == r.exit {
                        continue;
                    }
                    let Some(v) = val[x].clone() else { continue };
                    let Some(tf) = self.node_tf(cfg, x, &sums, n) else { continue };
                    let out = v.then(&tf);
                    for &s in &cfg.nodes[x].succ {
                        let ch = match &mut val[s] {
                            Some(old) => old.join(&out),
                            slot @ None => {
                                *slot = Some(out.clone());
                                true
                            }
                        };
                        if ch {
                            work.push(s);
                        }
                    }
                }
                let new = val[r.exit].clone();
                if new != sums[ri] {
                    sums[ri] = new;
                    changed = true;
                }
            }
            if !changed {
                return sums;
            }
        }
    }

    /// States at each node: the main flow from the program's entry, plus one
    /// flow per PERFORM range from its callers' states, stopping at its exit.
    fn states(&self, cfg: &Cfg, sums: &[Option<GenKill>], init: Bits, n: usize) -> Vec<Option<Bits>> {
        let nctx = cfg.ranges.len() + 1;
        let mut st: Vec<Vec<Option<Bits>>> = vec![vec![None; cfg.nodes.len()]; nctx];
        let mut entry_in: Vec<Option<Bits>> = vec![None; cfg.ranges.len()];
        st[0][cfg.entry] = Some(init);
        loop {
            let mut changed = false;
            for c in 0..nctx {
                let (start, stop) = if c == 0 {
                    (cfg.entry, None)
                } else {
                    let r = &cfg.ranges[c - 1];
                    match &entry_in[c - 1] {
                        Some(b) => {
                            let slot = &mut st[c][r.entry];
                            match slot {
                                Some(old) => {
                                    old.or(b);
                                }
                                None => *slot = Some(b.clone()),
                            }
                        }
                        None => continue,
                    }
                    (r.entry, Some(r.exit))
                };
                let mut work: Vec<usize> = (0..cfg.nodes.len()).filter(|&i| st[c][i].is_some()).collect();
                if !work.contains(&start) {
                    work.push(start);
                }
                while let Some(x) = work.pop() {
                    if Some(x) == stop {
                        continue;
                    }
                    let Some(inb) = st[c][x].clone() else { continue };
                    let out = match cfg.nodes[x].kind {
                        Kind::Nop => Some(inb),
                        Kind::Eff(e) => Some(self.eff_tf[e].apply(&inb)),
                        Kind::Call(r) => {
                            let ch = match &mut entry_in[r] {
                                Some(old) => old.or(&inb),
                                slot @ None => {
                                    *slot = Some(inb.clone());
                                    true
                                }
                            };
                            changed |= ch;
                            sums[r].as_ref().map(|s| s.apply(&inb))
                        }
                    };
                    let Some(out) = out else { continue };
                    for &s in &cfg.nodes[x].succ {
                        let ch = match &mut st[c][s] {
                            Some(old) => old.or(&out),
                            slot @ None => {
                                *slot = Some(out.clone());
                                true
                            }
                        };
                        if ch {
                            work.push(s);
                        }
                    }
                }
            }
            if !changed {
                break;
            }
        }
        (0..cfg.nodes.len())
            .map(|i| {
                let mut acc: Option<Bits> = None;
                for c in &st {
                    if let Some(b) = &c[i] {
                        match &mut acc {
                            Some(a) => {
                                a.or(b);
                            }
                            None => acc = Some(b.clone()),
                        }
                    }
                }
                let _ = n;
                acc
            })
            .collect()
    }
}
