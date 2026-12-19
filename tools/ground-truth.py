#!/usr/bin/env python3
"""Check cobredef against what programs actually do.

For every numeric read of an overlaid item that cobredef looks at
(`cobredef --audit`), insert before its statement

    IF NOT (ITEM IS NUMERIC) DISPLAY "@@BAD line item" UPON SYSERR END-IF
    DISPLAY "@@HIT line item" UPON SYSERR

then compile with GnuCOBOL and run. A read *went bad* when its item failed
the NUMERIC test at least once. Per read site:

  caught     flagged (error or warning) and went bad
  missed     not flagged and went bad          (should be 0: unsound)
  quiet-bad  flagged, ran, never went bad      (false positive on this run)
  ok         not flagged, never went bad
  not run    the statement never ran

Usage: tools/ground-truth.py [--cobredef BIN] [--cobc cobc] [-v] FILE...
Only fixed-format programs with one statement per line (crustsmith's
output) are supported.
"""
import argparse, collections, os, re, subprocess, sys, tempfile

ap = argparse.ArgumentParser()
ap.add_argument("--cobredef", default="cobredef")
ap.add_argument("--cobc", default="cobc")
ap.add_argument("-v", "--verbose", action="store_true")
ap.add_argument("--fail-on-missed", action="store_true", help="exit 1 if any read went bad unflagged")
ap.add_argument("files", nargs="+")
a = ap.parse_args()

totals = collections.Counter()
prog_totals = collections.Counter()
for path in a.files:
    audit = subprocess.run([a.cobredef, "--audit", path], capture_output=True, text=True)
    if audit.returncode == 2:
        totals["parse failed"] += 1
        continue
    sites = {}  # (stmt line, item) -> verdict
    for ln in audit.stdout.splitlines():
        st, _rp, item, v = ln.split("\t")
        key = (int(st), item)
        rank = ["ok", "note", "warning", "error"]
        if key not in sites or rank.index(v) > rank.index(sites[key]):
            sites[key] = v
    if not sites:
        continue
    src = open(path, encoding="latin-1").read().split("\n")
    by_line = collections.defaultdict(list)
    for (st, item) in sites:
        by_line[st].append(item)
    out = []
    for i, line in enumerate(src, 1):
        for item in sorted(by_line.get(i, [])):
            out.append(f"           IF NOT ({item} IS NUMERIC)")
            out.append(f"               DISPLAY \"@@BAD {i} {item}\" UPON SYSERR")
            out.append("           END-IF")
            out.append(f"           DISPLAY \"@@HIT {i} {item}\" UPON SYSERR")
        out.append(line)
    with tempfile.TemporaryDirectory() as d:
        cbl = os.path.join(d, "p.cbl")
        open(cbl, "w", encoding="latin-1").write("\n".join(out))
        exe = os.path.join(d, "p")
        c = subprocess.run([a.cobc, "-x", "-w", "-o", exe, cbl], capture_output=True, text=True, cwd=d)
        if c.returncode != 0:
            totals["compile failed"] += 1
            if a.verbose:
                print(f"{path}: compile failed\n{c.stderr[:400]}", file=sys.stderr)
            continue
        try:
            r = subprocess.run([exe], capture_output=True, stdin=subprocess.DEVNULL, timeout=20, cwd=d)
            err = r.stderr.decode("latin-1")
        except subprocess.TimeoutExpired as t:
            err = (t.stderr or b"").decode("latin-1")
            totals["timed out"] += 1
    bad, hit = set(), set()
    for ln in err.splitlines():
        m = re.match(r"@@(BAD|HIT) (\d+) (\S+)", ln)
        if m:
            (bad if m[1] == "BAD" else hit).add((int(m[2]), m[3]))
    kinds = collections.Counter()
    for key, v in sites.items():
        flagged = v in ("warning", "error")
        if key not in hit:
            k = "not run"
        elif key in bad:
            k = "caught" if flagged else ("caught by a note" if v == "note" else "missed")
        else:
            k = "quiet-bad" if flagged else "ok"
        kinds[k + (f" ({v})" if flagged else "")] += 1
        if a.verbose and k in ("missed", "quiet-bad"):
            print(f"{path}:{key[0]}: {key[1]} {v} -> {k}")
    totals.update(kinds)
    prog_totals["programs"] += 1
    flagged_prog = any(v in ("warning", "error") for v in sites.values())
    went_bad = bool(bad)
    prog_totals[("flagged" if flagged_prog else "clean") + "/" + ("went bad" if went_bad else "never bad")] += 1

print("read sites:", dict(sorted(totals.items())))
print("programs:  ", dict(sorted((str(k), v) for k, v in prog_totals.items())))
if a.fail_on_missed and totals["missed"]:
    sys.exit(1)
