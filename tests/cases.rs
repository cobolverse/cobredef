//! Every tests/cases/*.cbl must give exactly the findings in its .out file
//! (`cobredef --all`). Regenerate: for f in tests/cases/*.cbl; do
//! cargo run -q -- --all $f > ${f%.cbl}.out; done

use std::path::Path;

#[test]
fn cases() {
    let mut n = 0;
    let mut dir: Vec<_> = std::fs::read_dir("tests/cases").unwrap().map(|e| e.unwrap().path()).collect();
    dir.sort();
    for p in dir {
        if p.extension().and_then(|e| e.to_str()) != Some("cbl") {
            continue;
        }
        let parsed = cobfront::parse_file(Path::new(&p), &[], &cobfront::Options { resolve_names: false, ..Default::default() }).unwrap();
        assert!(!parsed.has_errors(), "{}: {:?}", p.display(), parsed.render_diagnostics());
        let got: String = cobredef::check_unit(&parsed.unit).iter().map(|f| f.render(&parsed.pre.files) + "\n").collect();
        let want = std::fs::read_to_string(p.with_extension("out")).unwrap();
        assert_eq!(got, want, "{}", p.display());
        n += 1;
    }
    assert!(n >= 5);
}
