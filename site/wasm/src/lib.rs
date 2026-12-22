//! cobredef in the browser: a program in, its findings out.

use cobredef::{audit_unit, check_unit, Level};
use serde_json::{json, Value};

fn level(l: Level) -> &'static str {
    match l {
        Level::Note => "note",
        Level::Warning => "warning",
        Level::Error => "error",
    }
}

/// `{"source": text}` to `{"findings": [...], "audit": [...]}` or `{"diagnostics": [...]}`.
fn answer(req: &Value) -> Value {
    let opts = cobfront::Options { resolve_names: false, ..Default::default() };
    let mut loader = cobfront::MemLoader::default();
    let parsed = cobfront::parse_source(req["source"].as_str().unwrap_or(""), "prog.cbl", &mut loader, &opts);
    if parsed.has_errors() {
        return json!({ "diagnostics": parsed.render_diagnostics() });
    }
    let findings: Vec<Value> = check_unit(&parsed.unit)
        .iter()
        .map(|f| {
            json!({ "level": level(f.level), "code": f.code, "line": f.pos.line, "col": f.pos.col, "item": f.item, "message": f.message,
                    "writes": f.writes.iter().map(|(p, what)| json!({ "line": p.line, "what": what })).collect::<Vec<_>>() })
        })
        .collect();
    let audit: Vec<Value> = audit_unit(&parsed.unit)
        .iter()
        .map(|(_, read, item, verdict)| json!({ "line": read.line, "item": item, "verdict": verdict.map_or("ok", level) }))
        .collect();
    json!({ "findings": findings, "audit": audit })
}

// The page's side of this is loadWasm() in ../../kit.js: alloc(n), write a JSON
// request there, run(ptr, n), then read out_len() bytes at out_ptr().
static mut OUT: Vec<u8> = Vec::new();

#[no_mangle]
pub extern "C" fn alloc(n: usize) -> *mut u8 {
    let mut v = Vec::<u8>::with_capacity(n.max(1));
    let p = v.as_mut_ptr();
    std::mem::forget(v);
    p
}

#[no_mangle]
pub extern "C" fn out_ptr() -> *const u8 {
    unsafe { (*std::ptr::addr_of!(OUT)).as_ptr() }
}

#[no_mangle]
pub extern "C" fn out_len() -> usize {
    unsafe { (*std::ptr::addr_of!(OUT)).len() }
}

/// # Safety
/// `p` must come from `alloc(n)`, filled with `n` bytes. The buffer is freed here.
#[no_mangle]
pub unsafe extern "C" fn run(p: *mut u8, n: usize) {
    let bytes = Vec::from_raw_parts(p, n, n.max(1));
    let reply = match serde_json::from_slice::<Value>(&bytes) {
        Ok(req) => answer(&req),
        Err(e) => json!({ "error": e.to_string() }),
    };
    *std::ptr::addr_of_mut!(OUT) = serde_json::to_vec(&reply).unwrap_or_default();
}
