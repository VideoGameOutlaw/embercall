"use strict";
const samples = window.EMBERCALL_SAMPLES || [];
const state = { sample: 0, fn: 0, tab: "source", irView: "after", arch: "x64" };
const tabs = [
  ["source", "Source"],
  ["bytecode", "Bytecode"],
  ["ir", "IR"],
  ["regs", "Registers"],
  ["code", "Machine code"],
];
const CALLEE = { x64: ["rbx", "r12", "r15"], a64: ["x21", "x22", "x23", "x24", "x25", "x26", "x27", "x28"] };
const $ = (id) => document.getElementById(id);

function el(tag, attrs, text) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs || {})) e.setAttribute(k, v);
  if (text !== undefined) e.textContent = text;
  return e;
}

function toggle(parent, items, current, onPick, label) {
  const g = el("div", { class: "sub", role: "group", "aria-label": label });
  for (const [key, name] of items) {
    const b = el("button", { type: "button", "aria-pressed": String(key === current) }, name);
    b.addEventListener("click", () => onPick(key));
    g.appendChild(b);
  }
  parent.appendChild(g);
}

function renderControls() {
  const chips = $("samples");
  chips.textContent = "";
  samples.forEach((s, i) => {
    const b = el("button", { type: "button", "aria-pressed": String(i === state.sample) }, s.name);
    b.addEventListener("click", () => { state.sample = i; state.fn = defaultFn(); render(); });
    chips.appendChild(b);
  });
  const sel = $("fn");
  sel.textContent = "";
  samples[state.sample].functions.forEach((f, i) => {
    const o = el("option", { value: String(i) }, f.name === "main" ? "main (top level)" : f.name);
    if (i === state.fn) o.selected = true;
    sel.appendChild(o);
  });
  const t = $("tabs");
  t.textContent = "";
  for (const [key, name] of tabs) {
    const b = el("button", { type: "button", role: "tab", "aria-selected": String(key === state.tab) }, name);
    b.addEventListener("click", () => { state.tab = key; render(); });
    t.appendChild(b);
  }
}

function defaultFn() {
  const fns = samples[state.sample].functions;
  const i = fns.findIndex((f) => f.name !== "main");
  return i < 0 ? 0 : i;
}

function pre(parent, text) {
  parent.appendChild(el("pre", {}, text));
}

function render() {
  renderControls();
  const s = samples[state.sample];
  const f = s.functions[state.fn];
  const p = $("panel");
  p.textContent = "";
  if (state.tab === "source") {
    p.appendChild(el("h2", {}, s.name + ".ec"));
    pre(p, s.source);
    p.appendChild(el("h2", { style: "margin-top:12px" }, "Output"));
    pre(p, s.output);
  } else if (state.tab === "bytecode") {
    p.appendChild(el("h2", {}, "Register bytecode of " + f.name));
    pre(p, f.bytecode.join("\n"));
  } else if (state.tab === "ir") {
    const count = (l) => l.filter((x) => x.startsWith("  ")).length;
    p.appendChild(el("p", { class: "note" }, `${count(f.irBefore)} IR instructions before optimisation, ${count(f.irAfter)} after constant folding and dead-code elimination.`));
    toggle(p, [["before", "Before"], ["after", "After"]], state.irView, (k) => { state.irView = k; render(); }, "IR version");
    pre(p, (state.irView === "before" ? f.irBefore : f.irAfter).join("\n"));
  } else if (state.tab === "regs") {
    toggle(p, [["x64", "x86-64"], ["a64", "AArch64"]], state.arch, (k) => { state.arch = k; render(); }, "Architecture");
    p.appendChild(el("p", { class: "note" }, `${f.intervals.length} live intervals over the optimised IR. Bars run from definition to last use (side exits count as uses).`));
    const c = el("canvas", { role: "img", "aria-label": "Live intervals chart" });
    p.appendChild(c);
    const lg = el("div", { class: "legend" });
    for (const [cls, name] of [["--caller", "caller-saved register"], ["--callee", "callee-saved register"], ["--spill", "stack spill"]]) {
      const span = el("span");
      const sw = el("i");
      sw.style.background = getComputedStyle(document.documentElement).getPropertyValue(cls);
      span.appendChild(sw);
      span.appendChild(document.createTextNode(name));
      lg.appendChild(span);
    }
    p.appendChild(lg);
    drawIntervals(c, f);
  } else {
    toggle(p, [["x64", "x86-64"], ["a64", "AArch64"]], state.arch, (k) => { state.arch = k; render(); }, "Architecture");
    const rows = f[state.arch];
    const size = rows.reduce((n, r) => n + r[1].split(" ").length, 0);
    p.appendChild(el("p", { class: "note" }, `${rows.length} instructions, ${size} bytes. Mnemonics come from the encoder's own listing, not a disassembler.`));
    const list = el("div", { class: "asm" });
    for (const [off, bytes, text] of rows) {
      const d = el("div");
      d.appendChild(el("span", { class: "off" }, off.toString(16).padStart(4, "0")));
      d.appendChild(el("span", { class: "bytes" }, bytes));
      d.appendChild(el("span", { class: "text" }, text));
      list.appendChild(d);
    }
    p.appendChild(list);
  }
}

function colorFor(loc, arch) {
  const css = getComputedStyle(document.documentElement);
  if (loc.startsWith("spill")) return css.getPropertyValue("--spill");
  return css.getPropertyValue(CALLEE[arch].includes(loc) ? "--callee" : "--caller");
}

function drawIntervals(canvas, f) {
  const ivs = f.intervals;
  const width = Math.max(200, canvas.parentElement.clientWidth - 24);
  const rowH = 18;
  const top = 22;
  const left = 44;
  const height = top + Math.max(1, ivs.length) * rowH + 6;
  const dpr = window.devicePixelRatio || 1;
  canvas.width = Math.round(width * dpr);
  canvas.height = Math.round(height * dpr);
  canvas.style.height = height + "px";
  const g = canvas.getContext("2d");
  g.scale(dpr, dpr);
  g.clearRect(0, 0, width, height);
  const maxPos = Math.max(1, ...ivs.map((i) => i[2]));
  const span = width - left - 8;
  const x = (pos) => left + (pos / maxPos) * span;
  g.font = "11px ui-monospace, Menlo, monospace";
  g.fillStyle = "#6b645b";
  g.textBaseline = "middle";
  const step = Math.max(1, Math.ceil(maxPos / Math.max(2, Math.floor(span / 40))));
  for (let t = 0; t <= maxPos; t += step) {
    g.fillRect(x(t), top - 6, 1, 4);
    g.fillText(String(t), Math.min(x(t) - 3, width - g.measureText(String(t)).width - 1), top - 14);
  }
  if (ivs.length === 0) {
    g.fillText("no values: this function has no IR values", left, top + 9);
  }
  ivs.forEach((iv, row) => {
    const [v, start, end, locX, locA, call] = iv;
    const loc = state.arch === "x64" ? locX : locA;
    const y = top + row * rowH;
    g.fillStyle = "#6b645b";
    g.fillText("v" + v, 2, y + rowH / 2);
    g.fillStyle = colorFor(loc, state.arch);
    const x0 = x(start);
    const w = Math.max(4, x(end) - x0);
    g.fillRect(x0, y + 3, w, rowH - 6);
    if (call) {
      g.strokeStyle = "#23201c";
      g.strokeRect(x0 + 0.5, y + 3.5, w - 1, rowH - 7);
    }
    const label = loc;
    const tw = g.measureText(label).width;
    g.fillStyle = "#23201c";
    if (x0 + w + 4 + tw < width) g.fillText(label, x0 + w + 4, y + rowH / 2);
    else g.fillText(label, Math.max(left, x0 - tw - 4), y + rowH / 2);
  });
}

$("fn").addEventListener("change", (e) => { state.fn = Number(e.target.value); render(); });
window.addEventListener("resize", () => { if (state.tab === "regs") render(); });
if (samples.length) {
  state.fn = defaultFn();
  render();
}
