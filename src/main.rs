use cobredef::{check_unit, Level};
use std::path::PathBuf;
use std::process::exit;

const USAGE: &str = "cobredef: a REDEFINES checker for COBOL

Usage: cobredef [OPTIONS] FILE...

Flags numeric reads of storage that was last written through a different
view (REDEFINES, 01 ... REDEFINES, several records under one FD).

Options:
  -I DIR        look for copybooks in DIR (repeatable)
  --all         also print notes: binary/float items reading another view's
                bytes, and copies of values that may not have been valid
  --quiet       print nothing; only the exit status
  --summary     one line per file: errors, warnings, notes
  -h, --help    this text

Exit status: 0 clean, 1 errors (or warnings with --strict), 2 a file could not be read or parsed.
  --strict      warnings fail too
  --audit       list every numeric read of an overlaid item and its verdict
                (statement line, read line:col, item, verdict), for testing";

fn main() {
    let mut includes: Vec<PathBuf> = vec![];
    let mut files: Vec<PathBuf> = vec![];
    let (mut puns, mut quiet, mut summary, mut strict, mut audit) = (false, false, false, false, false);
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                return;
            }
            "-I" => includes.push(args.next().unwrap_or_else(|| die("-I needs a directory")).into()),
            "--puns" | "--all" => puns = true,
            "--quiet" => quiet = true,
            "--summary" => summary = true,
            "--strict" => strict = true,
            "--audit" => audit = true,
            s if s.starts_with("-I") => includes.push(s[2..].into()),
            s if s.starts_with('-') => die(&format!("unknown option {s}")),
            _ => files.push(a.into()),
        }
    }
    if files.is_empty() {
        die("no input files (cobredef --help)");
    }
    let mut status = 0;
    let opts = cobfront::Options { resolve_names: false, ..Default::default() };
    for f in &files {
        let parsed = match cobfront::parse_file(f, &includes, &opts) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("{}: {}", f.display(), e);
                status = 2;
                continue;
            }
        };
        if parsed.has_errors() {
            for d in parsed.render_diagnostics() {
                eprintln!("{d}");
            }
            status = 2;
            continue;
        }
        if audit {
            // every checked read: statement line, read line:col, item, verdict
            for (st, rp, item, v) in cobredef::audit_unit(&parsed.unit) {
                let v = match v {
                    None => "ok",
                    Some(Level::Note) => "note",
                    Some(Level::Warning) => "warning",
                    Some(Level::Error) => "error",
                };
                println!("{}\t{}:{}\t{}\t{}", st.line, rp.line, rp.col, item, v);
            }
            continue;
        }
        let findings: Vec<_> = check_unit(&parsed.unit).into_iter().filter(|x| puns || x.level != Level::Note).collect();
        let count = |l| findings.iter().filter(|x| x.level == l).count();
        let (e, w, n) = (count(Level::Error), count(Level::Warning), count(Level::Note));
        if !quiet {
            if summary {
                println!("{}: {} errors, {} warnings, {} notes", f.display(), e, w, n);
            } else {
                for x in &findings {
                    println!("{}", x.render(&parsed.pre.files));
                }
            }
        }
        if (e > 0 || (strict && w > 0)) && status == 0 {
            status = 1;
        }
    }
    exit(status);
}

fn die(m: &str) -> ! {
    eprintln!("cobredef: {m}");
    exit(2)
}
