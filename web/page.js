"use strict";
// Everything is looked up here, in the browser. Names come from drives, so they're only ever
// shown as text and never as part of the page.
const $ = (s) => document.querySelector(s);
const el = (tag, cls, text) => {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text !== undefined) e.textContent = text;
  return e;
};
const DIR = 0;
const size = (n) => {
  const u = ["bytes", "KB", "MB", "GB", "TB", "PB"];
  let i = 0;
  while (n >= 1000 && i < 5) { n /= 1000; i++; }
  return i ? `${n >= 100 ? n.toFixed(0) : n.toPrecision(3)} ${u[i]}` : `${n} bytes`;
};
const many = (n, one, more) => `${n.toLocaleString()} ${n === 1 ? one : more}`;
const day = (t) => new Date(t * 1000).toLocaleDateString(undefined, { year: "numeric", month: "short", day: "numeric" });

let D, P, S, sets, made;
const state = { page: "projects", status: -1, open: new Set(), picked: "", drive: -1, limit: 300 };

// ----- getting the list -----

async function get(path) {
  const r = await fetch(path, { credentials: "same-origin", redirect: "error" });
  if (!r.ok) throw new Error(String(r.status));
  return r;
}

async function load() {
  for (let tries = 0; ; tries++) {
    try {
      const m = await (await get("/data/now")).json();
      const parts = [];
      for (let i = 0; i < m.pieces; i++) parts.push(await (await get(`/data/${m.id}-${i}`)).arrayBuffer());
      const text = new Blob(parts).stream().pipeThrough(new DecompressionStream("gzip"));
      const d = await new Response(text).json();
      D = d.drives; P = d.projects; S = d.statuses; sets = d.sets; made = m.at;
      return;
    } catch (e) {
      // A new list may be on its way up. That's over within a minute.
      if (tries >= 4) throw e;
      $("#wait").textContent = "The index is being updated. Trying again";
      await new Promise((r) => setTimeout(r, 4000 * (tries + 1)));
    }
  }
}

// ----- looking things up -----

const kids = (d) => {
  const x = D[d];
  if (!x.kids) {
    x.kids = new Map();
    x.p.forEach((p, i) => { const k = x.kids.get(p); k ? k.push(i) : x.kids.set(p, [i]); });
  }
  return x.kids;
};
const path = (d, i) => {
  const v = [];
  for (; i >= 0; i = D[d].p[i]) v.unshift(D[d].n[i]);
  return v.join("/");
};
// When the part of it that was verified longest ago was verified. 0: not all of it was.
const oldest = (d, i) => {
  if (D[d].k[i] !== DIR) return D[d].c[i];
  let min = Infinity;
  const todo = [i];
  while (todo.length) {
    for (const c of kids(d).get(todo.pop()) || []) {
      if (D[d].k[c] === DIR) todo.push(c);
      else if (!D[d].c[c]) return 0;
      else min = Math.min(min, D[d].c[c]);
    }
  }
  return min === Infinity ? 0 : min;
};
let groups;
const same = (d, i) => {
  const g = D[d].g[i];
  if (!g) return [[d, i]];
  if (!groups) {
    groups = new Map();
    D.forEach((x, a) => x.g.forEach((n, b) => { if (n) { const v = groups.get(n); v ? v.push([a, b]) : groups.set(n, [[a, b]]); } }));
  }
  return groups.get(g);
};
// Which of several copies stands for all of them. An empty folder never hides a full one.
const first = (a, b) => !D[a[0]].f[a[1]] - !D[b[0]].f[b[1]] || D[a[0]].backup - D[b[0]].backup || D[b[0]].s[b[1]] - D[a[0]].s[a[1]];
// What's in folders with the same name, together: each can hold things the others don't.
const together = (at) => {
  const rows = [];
  const by = new Map();
  for (const [d, i] of at) {
    const x = D[d];
    for (const c of kids(d).get(i) || []) {
      const key = `${x.k[c]}/${x.k[c] === DIR ? "" : x.s[c]}/${x.n[c].toLowerCase()}`;
      const r = by.get(key);
      if (r) r.push([d, c]);
      else { const n = [[d, c]]; by.set(key, n); rows.push(n); }
    }
  }
  const words = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" });
  rows.forEach((r) => r.sort(first));
  const kind = (r) => D[r[0][0]].k[r[0][1]] !== DIR;
  const name = (r) => D[r[0][0]].n[r[0][1]];
  return rows.sort((a, b) => kind(a) - kind(b) || words.compare(name(a), name(b)));
};
const main = (p) => {
  const v = p.at.filter((a) => a[1] >= 0);
  return v.sort(first)[0];
};
const real = (p) => p.at.filter((a) => a[1] >= 0).sort(first);
const places = (v) => [...new Set(v.map((a) => D[a[0]].name))].join(", ");

// ----- rows -----

const status = (t) => el("span", `st s${t}`, t < 0 ? "Empty" : S[t][0]);

function row({ key, name, under, t, where, bytes, depth = 0, folder, pick }) {
  const r = el("div", "row");
  r.tabIndex = 0;
  r.dataset.key = key;
  if (state.picked === key) r.classList.add("picked");
  const n = el("div", "name");
  n.style.paddingLeft = `${depth * 20}px`;
  if (folder) {
    const b = el("button", "tw");
    b.setAttribute("aria-expanded", state.open.has(key));
    b.setAttribute("aria-label", `Show what's in ${name}`);
    b.onclick = (e) => { e.stopPropagation(); toggle(key); };
    n.append(b);
  } else n.append(el("span", "gap"));
  const box = el("div");
  box.append(el("span", "", name));
  box.firstChild.title = name;
  if (under) box.append(el("small", "", under));
  n.append(box);
  r.append(n, status(t), el("span", "dim where", where), el("span", "size", bytes === null ? "" : size(bytes)));
  r.querySelector(".where").title = where;
  r.onclick = () => { state.picked = key; draw(); pick(); };
  r.ondblclick = () => folder && toggle(key);
  r.onkeydown = (e) => {
    if (e.target !== r) return;
    if (e.key === "Enter") r.onclick();
    else if (e.key === "ArrowRight" && folder && !state.open.has(key)) toggle(key);
    else if (e.key === "ArrowLeft" && state.open.has(key)) toggle(key);
    else if (e.key === "ArrowDown") r.nextElementSibling?.focus();
    else if (e.key === "ArrowUp") r.previousElementSibling?.focus();
    else return;
    e.preventDefault();
  };
  return r;
}

function toggle(key) {
  if (!state.open.delete(key)) state.open.add(key);
  draw();
}

function item(at, depth, under) {
  const [d, i] = at[0];
  const x = D[d];
  // The same contents anywhere, and the same name in the same folder on other drives.
  const all = same(d, i).concat(at.filter((a) => !same(d, i).some((b) => a[0] === b[0] && a[1] === b[1])));
  return row({
    key: `${d}:${i}`, name: x.n[i], under, t: x.t[i], depth, bytes: x.s[i],
    where: places(all), folder: x.k[i] === DIR && at.some((a) => kids(a[0]).has(a[1])), pick: () => about(d, i, all),
  });
}

function tree(out, at, depth) {
  const v = together(at);
  const key = `all:${at[0]}`;
  const n = state.open.has(key) ? v.length : 500;
  for (const r of v.slice(0, n)) {
    out.push(item(r, depth));
    if (state.open.has(`${r[0][0]}:${r[0][1]}`)) tree(out, r, depth + 1);
  }
  if (v.length > n) out.push(more(`Show ${many(v.length - n, "more", "more")}`, () => toggle(key)));
}

function more(text, go) {
  const b = el("button", "more", text);
  b.onclick = go;
  return b;
}

// ----- pages -----

function projects(out) {
  const chips = el("div", "chips");
  const chip = (t, name, n) => {
    const b = el("button", t < 0 ? "" : `st s${t}`, name);
    b.append(el("b", "", n.toLocaleString()));
    b.setAttribute("aria-pressed", state.status === t);
    b.title = t < 0 ? "" : S[t][1];
    b.onclick = () => { state.status = t; draw(); };
    chips.append(b);
  };
  chip(-1, "Everything", P.length);
  S.forEach((s, t) => { const n = P.filter((p) => p.t === t).length; if (n) chip(t, s[0], n); });
  out.push(chips);
  P.forEach((p, k) => {
    if (state.status >= 0 && p.t !== state.status) return;
    const at = main(p);
    const key = `p${k}`;
    const [d, i] = at || [-1, -1];
    out.push(row({
      key, name: p.name, t: p.t, where: places(p.at), bytes: at ? D[d].s[i] : null,
      folder: at && D[d].k[i] === DIR && real(p).some((a) => kids(a[0]).has(a[1])), pick: () => project(p),
    }));
    if (at && state.open.has(key)) tree(out, real(p), 1);
  });
  if (!P.length) out.push(el("p", "dim", "The index is empty."));
}

function found(out, words) {
  const hits = [];
  P.forEach((p, k) => { if (!main(p) && words.every((w) => p.name.toLowerCase().includes(w))) hits.push([k]); });
  D.forEach((x, d) => {
    x.low ||= x.n.map((n) => n.toLowerCase());
    x.low.forEach((n, i) => { if (words.every((w) => n.includes(w))) hits.push([d, i]); });
  });
  // Folders first, then the biggest.
  hits.sort((a, b) => a.length - b.length || (a.length > 1 &&
    ((D[b[0]].k[b[1]] === DIR) - (D[a[0]].k[a[1]] === DIR) || D[b[0]].s[b[1]] - D[a[0]].s[a[1]])) || 0);
  out.push(el("p", "dim", hits.length ? many(hits.length, "result", "results") : "Nothing found on any drive."));
  for (const h of hits.slice(0, state.limit)) {
    if (h.length === 1) {
      const p = P[h[0]];
      out.push(row({ key: `p${h[0]}`, name: p.name, t: p.t, where: places(p.at), bytes: null, pick: () => project(p) }));
      continue;
    }
    const [d, i] = h;
    const up = D[d].p[i];
    out.push(item([h], 0, up >= 0 ? `${D[d].name}: ${path(d, up)}` : D[d].name));
    if (state.open.has(`${d}:${i}`)) tree(out, [h], 1);
  }
  if (hits.length > state.limit) out.push(more("Show more", () => { state.limit += 300; draw(); }));
}

function drives(out) {
  if (state.drive >= 0) {
    const x = D[state.drive];
    const b = el("button", "back", "All drives");
    b.onclick = () => { state.drive = -1; draw(); };
    out.push(b, el("h2", "", x.name));
    if (x.kept) out.push(el("p", "dim", `Kept: ${x.kept}`));
    tree(out, [[state.drive, -1]], 0);
    if (x.listed.length) {
      out.push(el("p", "dim", x.scanned ? "On the imported list, but not found on the drive:" : "From the imported list. This drive hasn't been scanned yet:"));
      x.listed.forEach((n) => out.push(el("div", "row", n)));
    }
    return;
  }
  const cards = el("div", "cards");
  const whole = (d) => {
    const x = D[d];
    const c = el("button", "card");
    c.append(el("h2", "", x.name), el("div", "dim", x.backup ? "Backup drive" : "Working drive"));
    if (x.kept) c.append(el("div", "", `Kept: ${x.kept}`));
    if (x.total) c.append(bar(1 - x.free / x.total), el("div", "dim", `${size(x.free)} free of ${size(x.total)}`));
    c.append(el("div", "dim", x.scanned
      ? `${many(x.k.reduce((n, k, i) => n + (k === DIR ? 0 : x.f[i]), 0), "file", "files")}, indexed ${day(x.scanned)}`
      : `Not scanned yet, ${many(x.listed.length, "name", "names")} from a list`));
    if (x.errors) c.append(el("div", "bad", "Had errors. Its copies don't count"));
    c.onclick = () => { state.drive = d; draw(); $("#list").scrollTop = 0; };
    return c;
  };
  for (const [name, ds] of sets) {
    if (!name) { cards.append(whole(ds[0])); continue; }
    const box = el("details", "card set");
    box.open = state.open.has(`set:${name}`);
    const s = el("summary");
    s.append(el("h2", "", name), el("div", "dim", `Backup set, ${many(ds.length, "drive", "drives")}`));
    box.append(s, ...ds.map(whole));
    box.ontoggle = () => { box.open ? state.open.add(`set:${name}`) : state.open.delete(`set:${name}`); };
    cards.append(box);
  }
  out.push(cards);
}

function bar(part) {
  const make = (tag, v) => {
    const e = document.createElementNS("http://www.w3.org/2000/svg", tag);
    for (const k in v) e.setAttribute(k, v[k]);
    return e;
  };
  const g = make("svg", { class: "bar", viewBox: "0 0 100 7", preserveAspectRatio: "none" });
  g.append(make("rect", { width: 100 * part, height: 7, fill: "#6cbec4" }));
  return g;
}

// ----- details -----

function panel(name, t, facts, copies) {
  const a = $("#about");
  const close = el("button", "close", "Close");
  close.onclick = () => { a.hidden = true; state.picked = ""; draw(); };
  const v = [close, el("h2", "", name), status(t)];
  if (t >= 0) v.push(el("p", "dim", S[t][1]));
  for (const f of facts) v.push(el("p", "", f));
  v.push(el("h3", "", "Where it is"));
  const real = copies.slice().sort((x, y) => D[x[0]].backup - D[y[0]].backup || x[0] - y[0]);
  for (const [d, i] of real) {
    const c = el("div", "copy");
    const x = D[d];
    c.append(el("strong", "", x.name), el("span", "dim", x.backup ? "  Backup" : "  Working drive"));
    if (i >= 0) c.append(el("div", "", path(d, i)));
    if (x.kept) c.append(el("div", "dim", `Kept: ${x.kept}`));
    const at = i >= 0 ? oldest(d, i) : 0;
    if (i < 0) c.append(el("div", "dim", "From the imported list, not scanned yet"));
    else if (at) c.append(el("div", "s0", `Verified ${day(at)}`));
    else c.append(el("div", "dim", "Not verified"));
    v.push(c);
  }
  a.replaceChildren(...v);
  a.hidden = false;
  a.scrollTop = 0;
}

const facts = (d, i) => {
  const x = D[d];
  const v = [x.k[i] === DIR || x.f[i] > 1 ? `${size(x.s[i])}, ${many(x.f[i], "file", "files")}` : size(x.s[i])];
  if (x.k[i] !== DIR && x.m[i]) v.push(`Changed ${day(x.m[i])}`);
  return v;
};
const about = (d, i, all) => panel(D[d].n[i], D[d].t[i], facts(d, i), all);
const project = (p) => { const m = main(p); panel(p.name, p.t, m ? facts(...m) : [], p.at); };

// ----- putting it on screen -----

function draw() {
  if (!D) return;
  const list = $("#list");
  const at = list.scrollTop;
  const had = document.activeElement?.dataset?.key;
  const words = $("#search").value.toLowerCase().split(/\s+/).filter(Boolean);
  const out = [];
  if (words.length) found(out, words);
  else if (state.page === "drives") drives(out);
  else projects(out);
  for (const p of ["projects", "drives"]) $(`#tab-${p}`).setAttribute("aria-pressed", !words.length && state.page === p);
  list.replaceChildren(...out);
  list.scrollTop = at;
  if (had) list.querySelector(`[data-key="${CSS.escape(had)}"]`)?.focus({ preventScroll: true });
}

function ago(t) {
  const m = Math.round((Date.now() / 1000 - t) / 60);
  if (m < 2) return "just now";
  if (m < 60) return `${m} minutes ago`;
  if (m < 60 * 36) return many(Math.round(m / 60), "hour ago", "hours ago");
  return `on ${day(t)}`;
}

for (const p of ["projects", "drives"]) {
  $(`#tab-${p}`).onclick = () => {
    Object.assign(state, { page: p, drive: -1 });
    $("#search").value = "";
    $("#about").hidden = true;
    draw();
    $("#list").scrollTop = 0;
  };
}
let wait;
$("#search").oninput = () => {
  clearTimeout(wait);
  wait = setTimeout(() => { state.limit = 300; draw(); $("#list").scrollTop = 0; }, 150);
};
addEventListener("keydown", (e) => { if (e.key === "Escape") { $("#about").hidden = true; } });

load().then(() => {
  const n = D.reduce((a, x) => a + x.n.length, 0);
  const foot = () => { $("#foot").textContent = `View only. Updated ${ago(made)}. ${many(D.length, "drive", "drives")}, ${many(n, "item", "items")}.`; };
  foot();
  setInterval(foot, 60000);
  draw();
}, (e) => {
  $("#list").replaceChildren(el("p", "", e.message === "404"
    ? "Nothing was uploaded yet. Press Update now in DITTO."
    : "The index couldn't be opened. Reload the page. You may have to sign in again."));
});
