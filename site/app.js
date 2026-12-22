import { $, $$, esc, editor, json, loadWasm } from "./kit.js";

// ---- four bytes, four ways to read them
const VIEWS = [
  ["PIC X(4)", (b, text) => [true, `“${text}”`, "text is always fine"]],
  ["PIC 9(4)", (b) => {
    const bad = b.findIndex((x) => x < 0x30 || x > 0x39);
    return bad < 0 ? [true, String.fromCharCode(...b), "four digits"] : [false, "not a number", `byte ${bad + 1} is ${hex(b[bad])}, and digits are 30 to 39`];
  }],
  ["PIC S9(7) COMP-3", (b) => {
    const nibbles = b.flatMap((x) => [x >> 4, x & 15]), sign = nibbles.pop(), bad = nibbles.findIndex((n) => n > 9);
    if (bad >= 0) return [false, "not a number", `half-byte ${bad + 1} is ${nibbles[bad].toString(16).toUpperCase()}, not a digit`];
    if (![12, 13, 15].includes(sign)) return [false, "not a number", `the last half-byte is ${sign.toString(16).toUpperCase()}, and a sign is C, D or F`];
    return [true, (sign === 13 ? "-" : "") + Number(nibbles.join("")), "packed decimal"];
  }],
  ["PIC 9(9) COMP", (b) => [true, (b.reduce((n, x) => n * 256 + x, 0)).toLocaleString("en"), "any four bytes are a binary number, though maybe not one you meant"]],
];
const hex = (x) => x.toString(16).toUpperCase().padStart(2, "0");
function look() {
  const text = $("#four").value.replace(/[^\x20-\x7e]/g, "?").padEnd(4, " "), bytes = [...text].map((c) => c.charCodeAt(0));
  $("#bytes").innerHTML = bytes.map((x) => `<span>${hex(x)}</span>`).join("");
  $("#views").innerHTML = VIEWS.map(([pic, read]) => {
    const [ok, value, why] = read(bytes, text);
    return `<li class="${ok ? "ok" : "no"}"><code>${pic}</code><span><b>${esc(value)}</b> <span class="dim">${esc(why)}</span></span></li>`;
  }).join("");
}
$("#four").addEventListener("input", look);
look();

// ---- the checker
const [site, cobredef] = await Promise.all([json("data/site.json"), loadWasm("cobredef.wasm")]);
$("[data-commit]").textContent = site.commit.slice(0, 7);
$("[data-commit]").href = `https://github.com/cobolverse/cobredef/commit/${site.commit}`;

let findings = [];
function choose(i) {
  const f = findings[i], wrote = new Set(f.writes.map((w) => w.line));
  $$("#found button").forEach((b, k) => b.setAttribute("aria-pressed", k === i));
  src.mark((n) => (n === f.line ? (f.level === "error" ? "read" : "maybe") : wrote.has(n) ? "wrote" : ""));
  src.show(Math.min(f.line, ...wrote));
}
const plural = (n, what) => `${n} ${what}${n === 1 ? "" : "s"}`;
const src = editor($("#src"), {
  label: "COBOL source",
  onChange(text) {
    const r = cobredef({ source: text });
    findings = (r.findings ?? []).filter((f) => f.level !== "note");
    const errors = findings.filter((f) => f.level === "error").length;
    $("#tally").textContent = r.diagnostics ? "The program doesn't parse yet:"
      : findings.length ? `${plural(errors, "error")} and ${plural(findings.length - errors, "warning")}, from ${plural(r.audit.length, "read")} of shared bytes.`
      : `Nothing to report. ${plural(r.audit.length, "read")} of shared bytes checked.`;
    $("#found").innerHTML = r.diagnostics ? r.diagnostics.map((d) => `<li class="dim"><code>${esc(d)}</code></li>`).join("")
      : findings.map((f) => `<li class="${f.level}"><button type="button" aria-pressed="false"><b>Line ${f.line}, ${f.level}.</b> ${esc(f.message)}</button></li>`).join("");
  },
});
$("#found").addEventListener("click", (e) => { const b = e.target.closest("button"); if (b) choose($$("#found button").indexOf(b)); });

const pick = $("#pick");
pick.innerHTML = site.programs.map((p, i) => `<option value="${i}">${esc(p.title)}</option>`).join("");
pick.onchange = () => { src.set(site.programs[pick.value].source); if (findings.length) choose(0); };
pick.onchange();
