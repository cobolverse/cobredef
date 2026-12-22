# cobredef

**[cobolverse.github.io/cobredef](https://cobolverse.github.io/cobredef/)**: check your own program in the page.

A REDEFINES checker for COBOL, built on [cobfront](https://github.com/cobolverse/cobfront).

COBOL lets two items share bytes: `REDEFINES`, `01 X REDEFINES Y`, several records under
one FD, and a CALL whose parameter is a different shape from the argument. Writing one view
and reading another is fine for text, and it is how you look at a number's bytes. Reading a
**number** through a view whose bytes were last written as something else is how invalid
data gets into arithmetic: text in a DISPLAY number, zoned digits read as packed, a
separate sign byte read as a digit. Compilers then disagree about what the program means,
and none of them has to tell you.

cobredef follows every path through the procedure division and, at each numeric read of a
shared area, looks at every write that can have put those bytes there.

```
$ cobredef tests/cases/flow.cbl
tests/cases/flow.cbl:13:16: error: WS-N (PIC S9(5)V99) is read as a number, but on every path here its bytes
  are not a valid value: last written by MOVE "ABCDEFG" through WS-X at line 26 [invalid-data]
tests/cases/flow.cbl:23:20: warning: WS-N (PIC S9(5)V99) is read as a number, but its bytes may not be a
  valid value: last written by MOVE SPACE through WS-X at line 20 [may-be-invalid]
```

Line 13 is right after `PERFORM LOAD-TEXT`; line 23 is reached by a `GO TO` on one path and
by falling through on the other. A read after `PERFORM CLEAN THRU CLEAN-EXIT`, where every
path moves a number in, is not reported.

## What it reports

| Code | Level | When |
|---|---|---|
| `invalid-data` | error | On every path, the bytes are not a valid value for the reader: text in a DISPLAY or packed number, a different number format, a separate sign byte where a digit belongs. |
| `may-be-invalid` | warning | On some path they may not be: text we can't see (STRING, UNSTRING, ACCEPT, another field), or a negative embedded sign read by an unsigned view. |
| `copied-invalid` | error/warning | A MOVE copied a bad value into this item (the garbage travels). |
| `copied-maybe` | note | The same, from a value that only *may* have been bad. |
| `reinterpret` | note | A binary or float item reads bytes another view wrote. Every bit pattern is a value, so nothing is invalid, but the value is reinterpreted, not converted. |

Notes are printed with `--all`. The exit status is 1 when there are errors (`--strict`:
warnings too) and 2 when a file can't be read or parsed.

What is **not** reported, because it is fine:

- reading any view as text (that is what a hex dump through REDEFINES does);
- a date `9(8)` split into `9(4) 9(2) 9(2)`: digits read as digits;
- text that is all digits in the right places: `MOVE "0042" TO WS-TXT` then `ADD 1 TO WS-NUM`;
- a read after `IF WS-NUM IS NUMERIC` (or in the `ELSE` of `NOT NUMERIC`): the test is the check;
- a record after `READ`, and LINKAGE items: the bytes come from outside.

```
cobredef [-I copydir] [--all] [--strict] [--summary] [--quiet] FILE...
cobredef --audit FILE     # every checked read and its verdict (for testing)
```

## How it works

1. **Layout** (`src/layout.rs`). Every item's offset, size and representation, with
   GnuCOBOL's sizes (binary 1-2-4-8, packed `n/2+1`). Items that share bytes share a
   storage *root*. Tables are smashed onto their first element; a subscripted write is a
   weak update.
2. **Control flow** (`src/cfg.rs`). The procedure division as a graph: paragraphs and
   sections fall through, `GO TO` jumps, `PERFORM a THRU b` is a call that returns at the end
   of `b`, inline `PERFORM`, `IF`, `EVALUATE`, `SEARCH` and `ON SIZE ERROR`-style phrases
   branch, `EXIT PARAGRAPH/SECTION/PERFORM` go where they go. Each node lists the items it
   reads as numbers and the items it writes, with what the bytes hold after the write: the
   writer's own valid representation, known bytes (literals and figuratives, padded and
   truncated the way MOVE does), digits, unknown text, or data from outside.
3. **Reaching definitions** (`src/flow.rs`). The bytes are cut into atoms at every item
   boundary; a write makes one definition per atom. This is a gen/kill problem, so a
   performed range is summarised exactly as one gen/kill pair and every call site gets back
   its own state, changed only by the range. A subprogram called more than once (without
   `IS INITIAL`) starts each call with what the last one left.
4. **Judging a read** (`src/lib.rs`). For each atom of the item read, every reaching
   definition is checked byte by byte against the reader: zoned digits must be `0`-`9`
   (sign bytes `+`/`-` or overpunched), packed nibbles must be digits with a C, D or F sign.
   Text copied in by `MOVE X TO WS-RED` is looked up in `X` where the MOVE happens. A
   numeric `MOVE` carries the validity of its source on, so a bad value is followed through
   copies, also through records that aren't overlaid.

CALLs to a program in the same file are checked against its `PROCEDURE DIVISION USING`: an
argument passed to a parameter of another shape is the callee's view of the caller's bytes.

## Does it find the real thing?

**ourobol's mismatches.** ourobol (with its string and quotient-digit branches) and GnuCOBOL
3.1.2 disagree on 45 of 500 crustsmith programs in ourobol's narrow mix (`make demand`
flags, seeds 1-500), all because of arithmetic on text written into numbers through
REDEFINES. cobredef flags all 45 (11 with an error, 34 with warnings). Of the 455 programs
that agree, 133 have nothing reported.

**Every read, against a run.** `tools/ground-truth.py` puts
`IF NOT (X IS NUMERIC) DISPLAY "@@BAD ..."` before every numeric read that cobredef checks,
runs the program under GnuCOBOL, and compares (counted per read site; a site went bad when
the test failed at least once):

| crustsmith programs | reads that ran and went bad | of them flagged | errors that ran: went bad | warnings that ran: went bad |
|---|---|---|---|---|
| ourobol's narrow mix, seeds 1-500 (433 with checked reads) | 668 | 590 flagged + 78 by a `copied-maybe` note, **0 missed** | 53 of 53 | 537 of 1,112 (48%) |
| crustsmith's full mix (files, binary, 88s, CALLs), seeds 1000-1199 | 237 | 197 + 33 notes, 7 missed | 14 of 14 | 183 of 406 (45%) |

So an **error** has always been real when its statement ran. A **warning** means a path
where the bytes may not be valid; about half the time the program took that path with bad
bytes on this run. Many of the rest are UNSTRING receivers that the run never filled. Whole
programs: no program with nothing reported ever read bad data (66 and 38 such programs);
244 of 367 flagged programs in the narrow mix did on this run.

The 7 missed reads are LINKAGE items in a called subprogram reading the caller's argument.
In each case the CALL that passed the bad value is flagged in the caller.

**Real code.** ourobol's compiler source (`src/ourobol.cob`, which saves and restores
records with group MOVEs and has one REDEFINES) and its tests, including one that prints
every USAGE's bytes through REDEFINES, give no findings.

## Limits

- Strings are not evaluated: STRING, UNSTRING and INSPECT REPLACING into an overlay write
  unknown text, so later numeric reads are warnings, not errors.
- Tables are smashed: element 3 and element 5 of a table are the same bytes to cobredef.
- Values passed into a program by its caller are trusted inside it (the caller is checked).
  CALLs to programs in other files, ALTER, and USE declaratives are not followed.
- Sizes follow GnuCOBOL defaults; SYNC slack bytes and other binary-size settings are not
  modelled.
- Input must parse with cobfront (GnuCOBOL's dialect, COPY/REPLACE included).

## Building

```
cargo build --release
cargo test
```

CI runs the tests and the ground-truth check on 200 crustsmith programs with GnuCOBOL; any
read that goes bad unflagged fails the build.

## License

MIT
