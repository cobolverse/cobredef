//! Storage layout: where every data item lives, how big it is, and how its
//! bytes are represented. Sizes follow GnuCOBOL's defaults (binary-size
//! 1-2-4-8, no SYNC slack bytes).
//!
//! Items that share storage (REDEFINES, `01 X REDEFINES Y`, several records
//! under one FD) get the same storage *root*. Only roots where two items
//! overlap are tracked by the checker; everything else can't be read
//! through a different view.
//!
//! Tables are smashed: every element of an OCCURS item is represented by
//! the first one, so offsets here are the concrete offsets with every
//! subscript 1, and an item that spans whole tables is mapped onto their
//! first elements ([`Layout::abs_ranges`]).

use cobfront::ast::*;
use cobfront::diag::Pos;
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignPos {
    None,
    TrailingEmbedded,
    LeadingEmbedded,
    TrailingSeparate,
    LeadingSeparate,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Repr {
    /// Alphanumeric, alphabetic, edited, national, group: bytes are bytes.
    Text,
    /// USAGE DISPLAY numeric: one digit per byte, sign as described.
    Zoned { digits: u32, scale: i32, sign: SignPos },
    /// COMP-3 / PACKED-DECIMAL (`signed_nibble` false for COMP-6).
    Packed { digits: u32, signed_nibble: bool },
    Binary { signed: bool },
    Float,
    /// INDEX, POINTER...: not checked.
    Other,
}

impl Repr {
    pub fn is_numeric(&self) -> bool {
        matches!(self, Repr::Zoned { .. } | Repr::Packed { .. } | Repr::Binary { .. } | Repr::Float)
    }
    pub fn describe(&self) -> &'static str {
        match self {
            Repr::Text => "text",
            Repr::Zoned { .. } => "a DISPLAY number",
            Repr::Packed { .. } => "a packed number",
            Repr::Binary { .. } => "a binary number",
            Repr::Float => "a floating-point number",
            Repr::Other => "an index or pointer",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Field {
    pub name: Option<String>,
    pub level: u8,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    pub root: usize,
    /// Byte offset in the root, every subscript 1.
    pub offset: u32,
    /// Size of one occurrence.
    pub size: u32,
    pub occurs: u32,
    /// This item or an ancestor has OCCURS (more than 1): access is per element.
    pub in_table: bool,
    pub elementary: bool,
    pub repr: Repr,
    /// Written as the PICTURE says, for messages: `PIC S9(5) COMP-3`.
    pub shape: String,
    /// This item is a REDEFINES of something, or under one.
    pub redefining: bool,
    pub value: Option<Value>,
    pub justified: bool,
    /// Level 88 entries: their values; `parent` is the conditional variable.
    pub cond_values: Vec<CondValue>,
    pub pos: Pos,
}

impl Field {
    pub fn is_cond(&self) -> bool {
        self.level == 88
    }
    pub fn label(&self) -> String {
        self.name.clone().unwrap_or_else(|| "FILLER".into())
    }
}

#[derive(Debug, Clone)]
pub struct Root {
    pub name: String,
    pub size: u32,
    /// Two items in this root overlap.
    pub overlaid: bool,
    /// Top-level OCCURS items (no OCCURS ancestor), for table smashing.
    pub tables: Vec<usize>,
    /// File records: READ fills them from outside.
    pub file: Option<String>,
    /// LINKAGE SECTION: the caller's storage.
    pub linkage: bool,
}

#[derive(Debug, Default)]
pub struct Layout {
    pub fields: Vec<Field>,
    pub roots: Vec<Root>,
    by_name: HashMap<String, Vec<usize>>,
    /// File name -> root.
    pub file_roots: HashMap<String, usize>,
}

fn binary_size(digits: u32) -> u32 {
    match digits {
        0..=2 => 1,
        3..=4 => 2,
        5..=9 => 4,
        _ => 8,
    }
}

fn count9(p: &Picture) -> u32 {
    p.expanded.chars().filter(|c| *c == '9').count() as u32
}

impl Layout {
    pub fn build(p: &Program) -> Layout {
        let mut l = Layout::default();
        let dd = &p.data;
        for fd in &dd.files {
            let root = l.new_root(&fd.name, Some(fd.name.clone()));
            l.file_roots.insert(fd.name.clone(), root);
            let mut size = 0;
            for r in &fd.records {
                let id = l.place(r, None, root, 0, None, false, false);
                size = size.max(l.fields[id].size * l.fields[id].occurs);
            }
            l.roots[root].size = size;
            if fd.records.len() > 1 {
                l.roots[root].overlaid = true;
            }
        }
        for (si, sec) in [&dd.working_storage, &dd.local_storage, &dd.linkage].into_iter().enumerate() {
            let mut last_root: HashMap<String, usize> = HashMap::new();
            for it in sec.iter() {
                if it.level == 88 || it.level == 66 || it.level == 78 {
                    continue;
                }
                let target = it.redefines.as_ref().and_then(|r| last_root.get(r).copied());
                let root = match target {
                    Some(r) => {
                        l.roots[r].overlaid = true;
                        r
                    }
                    None => {
                        let r = l.new_root(it.name.as_deref().unwrap_or("FILLER"), None);
                        l.roots[r].linkage = si == 2;
                        r
                    }
                };
                let id = l.place(it, None, root, 0, None, target.is_some(), false);
                let sz = l.fields[id].size * l.fields[id].occurs;
                l.roots[root].size = l.roots[root].size.max(sz);
                if let Some(n) = &it.name {
                    last_root.insert(n.clone(), root);
                }
            }
            // RENAMES makes a second view too
            for it in sec.iter() {
                if it.level == 66 {
                    if let Some((a, _)) = &it.renames {
                        if let Some(f) = l.lookup(&a.name, &a.qualifiers) {
                            let r = l.fields[f].root;
                            l.roots[r].overlaid = true;
                        }
                    }
                }
            }
        }
        // top-level tables per root
        for i in 0..l.fields.len() {
            let f = &l.fields[i];
            if f.occurs > 1 && !l.has_table_ancestor(i) {
                let r = f.root;
                l.roots[r].tables.push(i);
            }
        }
        l
    }

    fn new_root(&mut self, name: &str, file: Option<String>) -> usize {
        self.roots.push(Root { name: name.to_string(), size: 0, overlaid: false, tables: vec![], file, linkage: false });
        self.roots.len() - 1
    }

    fn has_table_ancestor(&self, i: usize) -> bool {
        let mut p = self.fields[i].parent;
        while let Some(x) = p {
            if self.fields[x].occurs > 1 {
                return true;
            }
            p = self.fields[x].parent;
        }
        false
    }

    /// Lay out `it` at `offset`; returns its field id.
    #[allow(clippy::too_many_arguments)]
    fn place(
        &mut self,
        it: &DataItem,
        parent: Option<usize>,
        root: usize,
        offset: u32,
        usage: Option<&Usage>,
        redefining: bool,
        in_table: bool,
    ) -> usize {
        let usage = it.usage.as_ref().or(usage);
        let occurs = it.occurs.as_ref().map(|o| o.max.max(1)).unwrap_or(1)
            * it.inner_occurs.iter().map(|o| o.max.max(1)).product::<u32>();
        let in_table = in_table || occurs > 1;
        let redefining = redefining || it.redefines.is_some();
        let id = self.fields.len();
        let kids: Vec<&DataItem> = it.children.iter().filter(|c| c.level != 88 && c.level != 66 && c.level != 78).collect();
        let elementary = kids.is_empty();
        let (repr, size, shape) = if elementary { elementary_repr(it, usage) } else { (Repr::Text, 0, "group".into()) };
        self.fields.push(Field {
            name: it.name.clone(),
            level: it.level,
            parent,
            children: vec![],
            root,
            offset,
            size,
            occurs,
            in_table,
            elementary,
            repr,
            shape,
            redefining,
            value: it.value.clone(),
            justified: it.justified,
            cond_values: vec![],
            pos: it.pos,
        });
        if let Some(n) = &it.name {
            self.by_name.entry(n.clone()).or_default().push(id);
        }
        if !elementary {
            let mut cursor = offset;
            let mut end = offset;
            let mut placed: HashMap<String, usize> = HashMap::new();
            for c in &kids {
                let (off, redef) = match c.redefines.as_ref().and_then(|r| placed.get(r)) {
                    Some(&t) => (self.fields[t].offset, true),
                    None => (cursor, false),
                };
                let cid = self.place(c, Some(id), root, off, usage, redefining || redef, in_table);
                self.fields[id].children.push(cid);
                let ext = self.fields[cid].size * self.fields[cid].occurs;
                if redef {
                    self.roots[root].overlaid = true;
                } else {
                    cursor = off + ext;
                }
                end = end.max(off + ext);
                if let Some(n) = &c.name {
                    placed.insert(n.clone(), cid);
                }
            }
            self.fields[id].size = end - offset;
        }
        // level 88s: fields of their own, parent = this item
        for c in it.children.iter().filter(|c| c.level == 88) {
            let cid = self.fields.len();
            self.fields.push(Field {
                name: c.name.clone(),
                level: 88,
                parent: Some(id),
                children: vec![],
                root,
                offset,
                size: 0,
                occurs: 1,
                in_table,
                elementary: true,
                repr: Repr::Other,
                shape: String::new(),
                redefining,
                value: None,
                justified: false,
                cond_values: c.condition_values.clone(),
                pos: c.pos,
            });
            if let Some(n) = &c.name {
                self.by_name.entry(n.clone()).or_default().push(cid);
            }
        }
        id
    }

    /// Another program's view of these bytes: a CALL parameter whose shape
    /// differs from the argument passed. It overlays the argument.
    pub fn add_view(&mut self, over: usize, label: String, repr: Repr, size: u32, shape: String) -> usize {
        let o = self.fields[over].clone();
        self.roots[o.root].overlaid = true;
        self.fields.push(Field {
            name: Some(label),
            level: 1,
            parent: None,
            children: vec![],
            root: o.root,
            offset: o.offset,
            size: size.min(o.size.max(1) * if o.in_table { 1 } else { o.occurs }),
            occurs: 1,
            in_table: o.in_table,
            elementary: true,
            repr,
            shape,
            redefining: true,
            value: None,
            justified: false,
            cond_values: vec![],
            pos: o.pos,
        });
        self.fields.len() - 1
    }

    /// Find a data item by name and OF/IN qualifiers. None when unknown or ambiguous.
    pub fn lookup(&self, name: &str, qualifiers: &[String]) -> Option<usize> {
        let cands = self.by_name.get(name)?;
        let ok: Vec<usize> = cands
            .iter()
            .copied()
            .filter(|&c| {
                // each qualifier must name an ancestor (or the FD), in order going up
                let mut p = self.fields[c].parent;
                let mut q = qualifiers.iter();
                let mut want = q.next();
                while let (Some(w), Some(x)) = (want, p) {
                    if self.fields[x].name.as_deref() == Some(w.as_str()) {
                        want = q.next();
                    }
                    p = self.fields[x].parent;
                }
                if let Some(w) = want {
                    let r = &self.roots[self.fields[c].root];
                    if r.file.as_deref() == Some(w.as_str()) {
                        want = q.next();
                    }
                }
                want.is_none()
            })
            .collect();
        if ok.len() == 1 {
            Some(ok[0])
        } else {
            None
        }
    }

    /// Elementary items under `f` (or `f` itself), in order.
    pub fn leaves(&self, f: usize, out: &mut Vec<usize>) {
        let x = &self.fields[f];
        if x.is_cond() {
            return;
        }
        if x.elementary {
            out.push(f);
        } else {
            for &c in &x.children {
                self.leaves(c, out);
            }
        }
    }

    /// The whole extent of `f`, all occurrences, as smashed byte ranges.
    pub fn field_ranges(&self, f: usize) -> Vec<(u32, u32)> {
        let x = &self.fields[f];
        let r = x.root;
        let end = if x.in_table { x.offset + x.size } else { x.offset + x.size * x.occurs };
        self.abs_ranges(r, x.offset, end)
    }

    /// Map a concrete byte range onto smashed coordinates.
    pub fn abs_ranges(&self, root: usize, a: u32, b: u32) -> Vec<(u32, u32)> {
        let mut out = vec![];
        self.map_range(&self.roots[root].tables, a, b, &mut out);
        out.sort();
        let mut merged: Vec<(u32, u32)> = vec![];
        for (s, e) in out {
            if let Some(last) = merged.last_mut() {
                if s <= last.1 {
                    last.1 = last.1.max(e);
                    continue;
                }
            }
            merged.push((s, e));
        }
        merged
    }

    fn map_range(&self, tables: &[usize], a: u32, b: u32, out: &mut Vec<(u32, u32)>) {
        if a >= b {
            return;
        }
        for &t in tables {
            let tf = &self.fields[t];
            let (t0, stride) = (tf.offset, tf.size);
            let t1 = t0 + stride * tf.occurs;
            if a < t1 && b > t0 && !(a >= t0 && b <= t0 + stride) {
                // the parts outside this table, then the table's first element
                self.map_range(tables, a, t0.max(a).min(b), out);
                self.map_range(tables, t1.min(b).max(a), b, out);
                let inner = self.inner_tables(t);
                let (s, e) = if a <= t0 && b >= t1 || b - a >= stride {
                    (t0, t0 + stride)
                } else {
                    // part of the table: every element's matching bytes, smashed
                    let s = t0 + (a.max(t0) - t0) % stride;
                    let e = s + (b.min(t1) - a.max(t0));
                    if e <= t0 + stride {
                        (s, e)
                    } else {
                        (t0, t0 + stride)
                    }
                };
                self.map_range(&inner, s, e, out);
                return;
            }
        }
        out.push((a, b));
    }

    fn inner_tables(&self, t: usize) -> Vec<usize> {
        let mut v = vec![];
        fn walk(l: &Layout, f: usize, v: &mut Vec<usize>) {
            for &c in &l.fields[f].children {
                if l.fields[c].occurs > 1 {
                    v.push(c);
                } else {
                    walk(l, c, v);
                }
            }
        }
        walk(self, t, &mut v);
        v
    }

    /// Writes to this item replace every byte it maps to (no subscripts,
    /// no partial coverage of a table).
    pub fn strong(&self, f: usize) -> bool {
        let x = &self.fields[f];
        if x.in_table {
            return false;
        }
        let (a, b) = (x.offset, x.offset + x.size * x.occurs);
        self.roots[x.root].tables.iter().all(|&t| {
            let tf = &self.fields[t];
            let (t0, t1) = (tf.offset, tf.offset + tf.size * tf.occurs);
            b <= t0 || a >= t1 || (a <= t0 && b >= t1)
        })
    }

    /// Two groups with the same elementary layout (offsets relative to
    /// the group, sizes and representations).
    pub fn same_shape(&self, a: usize, b: usize) -> bool {
        let (mut la, mut lb) = (vec![], vec![]);
        self.leaves(a, &mut la);
        self.leaves(b, &mut lb);
        let key = |l: &Vec<usize>, base: u32| -> Vec<(u32, u32, Repr)> {
            l.iter()
                .map(|&f| (self.fields[f].offset - base, self.fields[f].size, self.fields[f].repr.clone()))
                .collect()
        };
        self.fields[a].size == self.fields[b].size && key(&la, self.fields[a].offset) == key(&lb, self.fields[b].offset)
    }
}

fn elementary_repr(it: &DataItem, usage: Option<&Usage>) -> (Repr, u32, String) {
    let pic = it.picture.as_ref();
    let mut shape = pic.map(|p| format!("PIC {}", p.text)).unwrap_or_default();
    let mut add = |s: &str| {
        if !shape.is_empty() {
            shape.push(' ');
        }
        shape.push_str(s);
    };
    let n9 = pic.map(count9).unwrap_or(0);
    let numeric_pic = pic.map(|p| p.category == PicCategory::Numeric).unwrap_or(false);
    match usage {
        None | Some(Usage::Display) => {
            let p = match pic {
                Some(p) => p,
                None => return (Repr::Other, 0, shape),
            };
            match p.category {
                PicCategory::Numeric => {
                    let sign = match (&it.sign, p.signed) {
                        (_, false) => SignPos::None,
                        (None, true) => SignPos::TrailingEmbedded,
                        (Some(s), true) => match (s.leading, s.separate) {
                            (true, true) => SignPos::LeadingSeparate,
                            (true, false) => SignPos::LeadingEmbedded,
                            (false, true) => SignPos::TrailingSeparate,
                            (false, false) => SignPos::TrailingEmbedded,
                        },
                    };
                    let sep = matches!(sign, SignPos::LeadingSeparate | SignPos::TrailingSeparate) as u32;
                    if sep == 1 {
                        add("SIGN SEPARATE");
                    }
                    (Repr::Zoned { digits: n9, scale: p.scale, sign }, n9 + sep, shape)
                }
                PicCategory::National | PicCategory::NationalEdited => (Repr::Text, p.size * 2, shape),
                _ => (Repr::Text, p.size, shape),
            }
        }
        Some(Usage::Packed) => {
            add("COMP-3");
            (Repr::Packed { digits: n9, signed_nibble: true }, n9 / 2 + 1, shape)
        }
        Some(Usage::PackedUnsigned) => {
            add("COMP-6");
            (Repr::Packed { digits: n9, signed_nibble: false }, n9.div_ceil(2).max(1), shape)
        }
        Some(Usage::Binary) => {
            add("BINARY");
            let signed = pic.map(|p| p.signed).unwrap_or(false);
            (Repr::Binary { signed }, binary_size(n9), shape)
        }
        Some(Usage::NativeBinary { word }) => {
            add(word);
            let signed = pic.map(|p| p.signed).unwrap_or(false);
            let size = if !numeric_pic { pic.map(|p| p.size).unwrap_or(4) } else { binary_size(n9) };
            (Repr::Binary { signed }, size, shape)
        }
        Some(Usage::FixedBinary { word, signed }) => {
            add(word);
            let size = match word.as_str() {
                "BINARY-CHAR" => 1,
                "BINARY-SHORT" => 2,
                "BINARY-LONG" => 4,
                _ => 8,
            };
            (Repr::Binary { signed: *signed }, size, shape)
        }
        Some(Usage::Float { word }) => {
            add(word);
            let size = match word.as_str() {
                "COMP-1" | "COMPUTATIONAL-1" | "FLOAT-SHORT" => 4,
                "FLOAT-DECIMAL-34" | "FLOAT-EXTENDED" => 16,
                _ => 8,
            };
            (Repr::Float, size, shape)
        }
        Some(Usage::Index) => {
            add("INDEX");
            (Repr::Other, 4, shape)
        }
        Some(Usage::Pointer { word }) => {
            add(word);
            (Repr::Other, 8, shape)
        }
        Some(Usage::National) => (Repr::Text, pic.map(|p| p.size * 2).unwrap_or(0), shape),
        Some(Usage::Other { word }) => {
            add(word);
            (Repr::Other, pic.map(|p| p.size).unwrap_or(0), shape)
        }
    }
}
