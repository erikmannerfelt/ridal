/* Layers, their exclusivity groups, derived items and the pick manager (the
 * /layers page).
 *
 * First-party, embedded via assets.rs and loaded after app.js, so `RIDAL`
 * exists. Deliberately NOT under assets/vendor/ -- scripts/vendor_leaflet.sh
 * does `rm -rf` on that directory.
 *
 * One section shows at a time: its rows in the middle, and the chosen row at
 * the right, where it is changed. Changes are kept here until Save, which
 * stores two documents: the layers with their groups, and the derived items.
 * Each is written whole. The layers carry the ETag this page last read, which
 * is what stops it from silently discarding a change made in another tab
 * between load and save. What is done to stored picks applies at once.
 */

// Server-side values, as JSON the template puts in an attribute (#517).
window.RIDAL_LAYERS = JSON.parse(document.getElementById("layers-config").dataset.config);
const WRITABLE = window.RIDAL_LAYERS.writable;
const MANAGES_PICKS = document.querySelector('[data-section-link="picks"]') !== null;

const byId = (id) => document.getElementById(id);
const errorBox = byId("page-error");
const saveBar = byId("save-bar");

/** An element with a class and a text. Text goes in via textContent, never
 * innerHTML: names and descriptions are free text that someone typed. */
function make(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text != null) node.textContent = text;
  return node;
}

function button(label, onClick, className = "") {
  const node = make("button", className, label);
  node.type = "button";
  node.addEventListener("click", onClick);
  return node;
}

function swatch(color) {
  const node = make("span", "ui-swatch");
  node.style.setProperty("--swatch", color || "#888888");
  return node;
}

const plural = (count, word) => `${count} ${word}${count === 1 ? "" : "s"}`;

let layers = [];
// Mutually exclusive layer groups (#208).
let groups = [];
let derivedItems = [];
let derivedUnusable = [];
let derivedCanAuthor = false;
let derivedCanRelease = false;
let etag = null;
let usage = { counts: {}, undefined: {} };

/** How many items that this person may not see use each derived item. The
 * server counts them, and without them its refusal to delete the item would
 * look arbitrary. */
const usedUnseen = new Map();

/** Rows that are not stored yet, whose id can still be chosen. `idEdited`
 * says that it was, so that it no longer follows the name. */
const added = new WeakMap();

function showError(message) {
  RIDAL.setMessage(errorBox, message);
  errorBox.hidden = false;
  errorBox.scrollIntoView({ block: "nearest" });
}

function clearError() {
  errorBox.hidden = true;
  errorBox.textContent = "";
}

const layerById = (id) => layers.find((layer) => layer.id === id);

// ---------------------------------------------------------------------------
// What is stored, and what is not saved yet

/** One relation has two forms in the file (#208): a group's `members`, and
 * every layer that lists the group in `layer.groups`. A hand-edited file may
 * use either, so both are read, into `members`, which is what is written.
 *
 * A reference to a group that is not defined is kept rather than dropped: it
 * is a relation the file expressed deliberately, and erasing it would change
 * which layers conflict. */
function gatherMembers() {
  const defined = new Set(groups.map((group) => group.id));
  for (const group of groups) {
    group.members = [...(group.members || [])];
    for (const layer of layers) {
      if ((layer.groups || []).includes(group.id) && !group.members.includes(layer.id)) {
        group.members.push(layer.id);
      }
    }
  }
  for (const layer of layers) {
    if (!layer.groups) continue;
    layer.groups = layer.groups.filter((id) => !defined.has(id));
    if (layer.groups.length === 0) delete layer.groups;
  }
}

/** The members of a derived item that are stored, without what the server
 * works out for each. */
const storedDerived = (item) => ({
  id: item.id,
  name: item.name,
  expression: item.expression,
  unit: item.unit,
  color: item.color,
  show: item.show,
  listed: item.listed,
  fill_to: item.fill_to,
  scope: item.scope,
  audience: item.audience,
});

/** What is compared to tell whether a row was changed. */
const CONTENT = {
  layers: (l) => [l.id, l.name || "", l.color || "", l.description || "", Boolean(l.allow_overhangs)],
  groups: (g) => [g.id, g.name || "", g.members],
  derived: (d) => Object.values(storedDerived(d)).map((value) => value ?? null),
};
const listOf = (name) => ({ layers, groups, derived: derivedItems })[name];
const stored = { layers: new Map(), groups: new Map(), derived: new Map() };

const content = (name, row) => JSON.stringify(CONTENT[name](row));

function remember(name) {
  stored[name] = new Map(listOf(name).map((row) => [row.id, content(name, row)]));
}

/** How many rows of a section were changed, added or deleted. */
function changesIn(name) {
  if (!stored[name]) return 0;
  const rows = listOf(name);
  const kept = rows.filter((row) => !added.has(row));
  return (
    rows.length -
    kept.length +
    kept.filter((row) => stored[name].get(row.id) !== content(name, row)).length +
    [...stored[name].keys()].filter((id) => !kept.some((row) => row.id === id)).length
  );
}

const unsaved = () => ["layers", "groups", "derived"].reduce((sum, name) => sum + changesIn(name), 0);

let saving = false;

function showUnsaved() {
  for (const link of document.querySelectorAll("[data-section-link]")) {
    link.toggleAttribute("data-unsaved", changesIn(link.dataset.sectionLink) > 0);
  }
  if (saving) return;
  const count = unsaved();
  saveBar.toggleAttribute("data-unsaved", count > 0);
  byId("save-state").textContent = count
    ? `${count} unsaved ${count === 1 ? "change" : "changes"}`
    : section === "picks"
      ? picksSummary()
      : WRITABLE
        ? "All changes saved"
        : "";
}

/** After a change to the chosen row, whose form keeps the focus. */
function changed() {
  renderRows();
  showUnsaved();
}

/** The first row that cannot be saved as `[section, row, message]`, or null.
 *
 * Specific rather than generic: "the id cannot contain a space" is
 * actionable, "please match the requested format" is not, and an id is not
 * something anyone can guess the rules for. */
function rejection() {
  for (const name of ["layers", "groups", "derived"]) {
    const rows = listOf(name);
    for (const row of rows) {
      if (!row.name) return [name, row, "It needs a name."];
      if (!added.has(row)) continue;
      if (!row.id) return [name, row, "It needs an id."];
      // The server's rule for a new id (`is_valid_identifier`): it must work
      // as a variable name in a derived item's expression, so no "-" (#348).
      if (!/^[a-z][a-z0-9_]*$/.test(row.id)) {
        const others = rows.filter((other) => other !== row).map((other) => other.id);
        const bad = [...row.id].find((c) => !/[a-z0-9_]/.test(c));
        const problem =
          bad === undefined
            ? "The id must start with a lowercase letter."
            : `The id cannot contain "${bad}".`;
        return [
          name,
          row,
          `${problem} Use lowercase letters, digits and "_", since the id is a ` +
            "variable name in the expressions of derived items. Try " +
            `"${RIDAL.sanitizeIdentifier(row.id, others)}"?`,
        ];
      }
      if (rows.some((other) => other !== row && other.id === row.id)) {
        return [name, row, `Another row has the id "${row.id}".`];
      }
    }
  }
  return null;
}

async function saveLayers() {
  const headers = { "Content-Type": "application/json" };
  // Refuses rather than clobbers if another tab saved in between. An empty
  // vocabulary has no ETag, and without a condition two pages that both
  // started from nothing would both succeed, the later one discarding the
  // other's layers.
  if (etag) headers["If-Match"] = etag;
  else headers["If-None-Match"] = "*";
  const response = await fetch(RIDAL.apiPath("layers"), {
    method: "PUT",
    headers,
    // A partial overlay, not a bare array: the server merges it onto the
    // stored document, so `default_reducer` and any field this page does
    // not know survive an edit.
    body: JSON.stringify({ layers, groups }),
  });
  if (response.status === 412) {
    throw new Error(
      "The layers were changed somewhere else while this page was open, so " +
        "nothing was saved. Reload the page to see them, then make your change again.",
    );
  }
  if (!response.ok) {
    const body = await response.json().catch(() => null);
    throw new Error(body?.error?.message || RIDAL.upstreamMessage(response.status));
  }
  etag = response.headers.get("ETag");
  takeLayers(await response.json());
}

function saveDerived() {
  // The server's message is shown as it is: it names the item whose
  // expression is wrong, or the one that depends on a deleted item.
  return RIDAL.fetchJson(RIDAL.apiPath("derived"), {
    method: "PUT",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({
      schema: "ridal-derived",
      schema_version: "1",
      items: derivedItems.map(storedDerived),
    }),
  });
}

async function save() {
  if (saving || unsaved() === 0) return;
  clearError();
  const rejected = rejection();
  if (rejected) {
    const [name, row, message] = rejected;
    chosen[name] = row;
    showSection(name);
    RIDAL.showTab("chosen");
    showError(message);
    return;
  }
  saving = true;
  byId("save-state").textContent = "Saving…";
  byId("save-changes").disabled = true;
  try {
    // The layers first, since a new expression may use a new layer. What
    // fails stays in the page, to be corrected and saved again.
    if (changesIn("layers") + changesIn("groups") > 0) await saveLayers();
    if (changesIn("derived") > 0) {
      await saveDerived();
      await loadDerived();
    }
    await loadUsage();
  } catch (error) {
    showError(`Could not save: ${error.message}`);
  } finally {
    saving = false;
    byId("save-changes").disabled = false;
  }
  render();
}

function takeLayers(body) {
  layers = body.layers || [];
  groups = body.groups || [];
  gatherMembers();
  remember("layers");
  remember("groups");
}

async function loadUsage() {
  try {
    usage = await RIDAL.fetchJson(RIDAL.apiPath("layers", "usage"));
  } catch (error) {
    // Usage is advisory. Losing it must not stop the page working, so it
    // degrades to zero counts with a console note rather than an error box.
    console.warn(`Could not load layer usage: ${error.message}`);
    usage = { counts: {}, undefined: {} };
  }
}

async function loadDerived() {
  const body = await RIDAL.fetchJson(RIDAL.apiPath("derived"));
  derivedItems = body.items || [];
  derivedUnusable = body.layers_unusable_in_expressions || [];
  derivedCanAuthor = Boolean(body.can_author);
  derivedCanRelease = Boolean(body.can_release);
  remember("derived");
  usedUnseen.clear();
  for (const item of derivedItems) {
    usedUnseen.set(item.id, Math.max(0, (item.used_by || 0) - usersOf(item).length));
  }
}

async function load() {
  clearError();
  try {
    const response = await fetch(RIDAL.apiPath("layers"));
    if (!response.ok) {
      const body = await response.json().catch(() => null);
      throw new Error(body?.error?.message || RIDAL.upstreamMessage(response.status));
    }
    etag = response.headers.get("ETag") || null;
    takeLayers(await response.json());
    await loadUsage();
  } catch (error) {
    showError(`Could not load layers: ${error.message}`);
  }
  // A separate document; a failure of one must not stop the other.
  try {
    await loadDerived();
  } catch (error) {
    showError(`Could not load derived items: ${error.message}`);
  }
  await loadPicks();
  render();
}

// ---------------------------------------------------------------------------
// The sections: their rows in the middle

const groupsOf = (layer) => groups.filter((group) => group.members.includes(layer.id));

/** The other derived items whose expression uses this one. */
function usersOf(item) {
  const name = new RegExp(`(^|[^A-Za-z0-9_])${item.id}($|[^A-Za-z0-9_])`);
  return derivedItems.filter(
    (other) => other !== item && name.test((other.expression || "").replace(/"[^"]*"/g, "")),
  );
}

function named(color, name) {
  const cell = make("span", "layers-named");
  cell.append(swatch(color), make("b", null, name || "New"));
  return cell;
}

const code = (text) => make("code", null, text);

function memberList(ids) {
  const cell = make("span", "layers-members");
  for (const id of ids) {
    const layer = layerById(id);
    const one = make("span", "layers-named");
    one.append(swatch(layer?.color), make("span", null, layer ? layer.name || id : `${id} (not defined)`));
    cell.append(one);
  }
  return cell;
}

function expressionOf(item) {
  const node = make("code");
  // Same token colours as the editor; `highlight` escapes every token.
  node.innerHTML = RIDAL.derivedEditor.highlight(item.expression || "");
  return node;
}

const linesUsing = (layer) => {
  const count = usage.counts[layer.id] || 0;
  return count === 0 ? "no picks" : plural(count, "line");
};

/* `columns` are `[heading, cell, class]`; `ui-wide` leaves a column out on a
 * phone, where the row says it when it is chosen. */
const SECTIONS = {
  layers: {
    intro: "A layer is what a picked line belongs to.",
    empty: "No layers yet.",
    columns: [
      ["Name", (l) => named(l.color, l.name)],
      ["ID", (l) => code(l.id), "ui-wide"],
      ["Description", (l) => l.description || "", "ui-wide"],
      ["Used by", linesUsing],
    ],
  },
  groups: {
    intro:
      "Layers in one group cannot be in the same place. Useful when several " +
      "describe the same thing, such as a clear and an unclear bed.",
    empty: "No groups yet.",
    columns: [
      ["Name", (g) => make("b", null, g.name || "New")],
      ["ID", (g) => code(g.id), "ui-wide"],
      ["Layers", (g) => memberList(g.members)],
    ],
  },
  derived: {
    intro: "Lines and values worked out from the layers, such as median(bed) for a consensus.",
    empty: "No derived items yet.",
    columns: [
      ["Name", (d) => named(d.color, d.name)],
      ["ID", (d) => code(d.id), "ui-wide"],
      ["Expression", expressionOf],
      ["Kind", (d) => (d.kind ? `${d.kind}, ${d.unit}` : d.unit), "ui-wide"],
      [
        "In the viewer",
        (d) => `${d.show ? "drawn" : "not drawn"}${d.listed === false ? ", unlisted" : ""}`,
        "ui-wide",
      ],
      ["Made from", (d) => (d.audience === "released" ? "everyone's picks" : "one's own picks"), "ui-wide"],
    ],
  },
  picks: {
    intro: "Coverage is the share of a radargram's traces with a picked line over them.",
  },
};

let section = "layers";
/** The chosen row of each section. */
const chosen = {};

const rowsOf = (name) => (name === "picks" ? filteredPicks() : listOf(name));

function cellWith(value, className) {
  const cell = make("td", className);
  if (value instanceof Node) cell.append(value);
  else cell.textContent = value;
  return cell;
}

function renderRows() {
  const rows = rowsOf(section);
  // After a save or a reload the rows are new objects, and the one that was
  // chosen is the one with its id.
  const key = section === "picks" ? rowKey : (row) => row.id;
  const before = chosen[section];
  chosen[section] =
    rows.find((row) => row === before) || (before && rows.find((row) => key(row) === key(before))) || rows[0];

  const columns = section === "picks" ? pickColumns() : SECTIONS[section].columns;
  document.querySelector("#rows thead tr").replaceChildren(
    ...columns.map(([heading, , className, sort]) => {
      const th = make("th", className, sort ? null : heading);
      th.scope = "col";
      if (sort) {
        const sorted = picksSort.key === sort;
        th.setAttribute("aria-sort", sorted ? (picksSort.descending ? "descending" : "ascending") : "none");
        th.append(button(heading, () => sortPicks(sort)));
      }
      return th;
    }),
  );
  document.querySelector("#rows tbody").replaceChildren(
    ...rows.map((row) => {
      const tr = make("tr", "ui-table__row");
      tr.tabIndex = 0;
      tr.setAttribute("aria-selected", String(row === chosen[section]));
      tr.append(...columns.map(([, cell, className]) => cellWith(cell(row), className)));
      tr.addEventListener("click", (event) => {
        if (!event.target.closest("a")) choose(row, tr);
      });
      tr.addEventListener("keydown", (event) => {
        if (event.target !== tr) return;
        if (event.key === "Enter") choose(row, tr);
        const next = { ArrowDown: tr.nextElementSibling, ArrowUp: tr.previousElementSibling }[event.key];
        if (!next) return;
        event.preventDefault();
        next.focus();
        choose(rows[[...tr.parentNode.children].indexOf(next)], next, false);
      });
      return tr;
    }),
  );
  document.getElementById("rows").hidden = rows.length === 0;
  const empty = byId("rows-empty");
  empty.hidden = rows.length > 0;
  empty.textContent = section === "picks" ? picksEmptyText() : SECTIONS[section].empty;
  for (const link of document.querySelectorAll("[data-section-link]")) {
    const name = link.dataset.sectionLink;
    link.querySelector("small").textContent = name === "picks" ? picks.interpretations.length : listOf(name).length;
  }
}

function choose(row, tr, show = true) {
  chosen[section] = row;
  for (const other of tr.parentNode.children) other.setAttribute("aria-selected", String(other === tr));
  renderChosen();
  if (show) RIDAL.showTab("chosen");
}

function renderUndefined() {
  const box = byId("undefined-labels");
  const names = Object.keys(usage.undefined).filter((name) => !layerById(name));
  box.hidden = section !== "layers" || names.length === 0;
  if (box.hidden) return;
  const list = make("ul");
  for (const name of names) {
    const item = make("li");
    item.append(code(name), ` ${plural(usage.undefined[name], "line")} `);
    if (WRITABLE && /^[a-z][a-z0-9_]*$/.test(name)) {
      item.append(button("Define it", () => addRow("layers", { id: name, name, color: "#e6194b" }), "ui-link"));
    }
    list.append(item);
  }
  box.replaceChildren(
    make("h2", "ui-heading", "Picked, but not defined"),
    make("p", "ui-hint", "These layers are in stored picks, which the viewer draws without a colour until the layer is defined."),
    list,
  );
}

// ---------------------------------------------------------------------------
// The chosen row, at the right

function field(label, control, help) {
  const node = make("label", "ui-field");
  node.append(make("span", "ui-label", label), control);
  if (help) node.append(make("small", "ui-hint", help));
  return node;
}

function textInput(value, onInput) {
  const input = make("input");
  input.type = "text";
  input.autocomplete = "off";
  input.value = value || "";
  input.addEventListener("input", () => onInput(input.value));
  return input;
}

function tick(label, checked, onChange, help) {
  const node = make("label", "ui-check");
  const input = make("input");
  input.type = "checkbox";
  input.checked = checked;
  input.addEventListener("change", () => onChange(input.checked));
  node.append(input, label);
  const box = make("div", "ui-field");
  box.append(node);
  if (help) box.append(make("small", "ui-hint", help));
  return box;
}

/** Name and id. A new row's id follows its name until it is edited by hand;
 * a stored one never changes, because picks, groups and expressions refer to
 * it and would silently lose what they mean. */
function nameAndId(name, row) {
  const rows = listOf(name);
  const fresh = added.get(row);
  let idInput = null;
  const setId = (id) => {
    if (name === "layers") {
      for (const group of groups) group.members = group.members.map((m) => (m === row.id ? id : m));
    }
    row.id = id;
  };
  const nameInput = textInput(row.name, (value) => {
    row.name = value.trim();
    if (fresh && !fresh.idEdited) {
      const taken = rows.filter((other) => other !== row).map((other) => other.id);
      setId(row.name ? RIDAL.sanitizeIdentifier(row.name, taken) : "");
      idInput.value = row.id;
    }
    byId("chosen-title").textContent = row.name || "New";
    changed();
  });
  nameInput.id = "chosen-name";
  if (fresh) {
    idInput = textInput(row.id, (value) => {
      fresh.idEdited = true;
      setId(value.trim());
      changed();
    });
    idInput.spellcheck = false;
  }
  const what = { layers: "written into every pick", groups: "what the layers refer to" }[name];
  return [
    field("Name", nameInput, "Only for display, so renaming is safe."),
    field("ID", idInput || code(row.id), `It is ${what}, so it cannot change once saved.`),
  ];
}

function layerForm(layer) {
  const color = make("input");
  color.type = "color";
  color.value = layer.color || "#888888";
  color.addEventListener("input", () => {
    layer.color = color.value;
    changed();
  });
  const description = make("textarea");
  description.rows = 2;
  description.value = layer.description || "";
  description.addEventListener("input", () => {
    layer.description = description.value.trim() || undefined;
    changed();
  });
  const inGroups = make("div", "ui-field");
  inGroups.append(make("span", "ui-label", "Exclusivity groups"));
  inGroups.append(make("span", "ui-hint", groupsOf(layer).map((group) => group.name || group.id).join(", ") || "none"));
  return [
    ...nameAndId("layers", layer),
    field("Colour", color),
    field("Description", description),
    tick(
      "Lines may double back",
      Boolean(layer.allow_overhangs),
      (on) => {
        layer.allow_overhangs = on;
        changed();
      },
      "For what has more than one depth in a place. Such a layer is exported as it was drawn rather than at even spacing.",
    ),
    inGroups,
  ];
}

function groupForm(group) {
  const box = make("fieldset", "ui-field");
  box.append(make("legend", null, "Layers"));
  const names = [...layers.map((layer) => layer.id)];
  // A group is a statement about layers that may be added later, so a member
  // with no definition is shown, not dropped.
  for (const id of group.members) if (!names.includes(id)) names.push(id);
  const note = make("p", "ui-hint", "A group needs at least two layers to mean anything.");
  const tell = () => {
    note.hidden = group.members.filter(layerById).length > 1;
  };
  for (const id of names) {
    const layer = layerById(id);
    const label = make("label", "ui-check");
    const input = make("input");
    input.type = "checkbox";
    input.checked = group.members.includes(id);
    input.addEventListener("change", () => {
      group.members = input.checked ? [...group.members, id] : group.members.filter((m) => m !== id);
      tell();
      changed();
    });
    label.append(input, swatch(layer?.color), layer ? layer.name || id : `${id} (not defined)`);
    box.append(label);
  }
  tell();
  box.append(note);
  return [...nameAndId("groups", group), box];
}

function facts(pairs) {
  const list = make("dl", "ui-facts");
  for (const [term, value] of pairs) {
    if (value == null || value === "") continue;
    const dd = make("dd");
    dd.append(value);
    list.append(make("dt", null, term), dd);
  }
  return list;
}

/** A row as text, for someone who cannot change it. */
const FACTS = {
  layers: (l) => [
    ["ID", code(l.id)],
    ["Colour", swatch(l.color)],
    ["Description", l.description],
    ["Lines may double back", l.allow_overhangs ? "yes" : "no"],
    ["Exclusivity groups", groupsOf(l).map((group) => group.name || group.id).join(", ") || "none"],
    ["Used by", linesUsing(l)],
  ],
  groups: (g) => [
    ["ID", code(g.id)],
    ["Layers", memberList(g.members)],
  ],
  derived: (d) => [
    ["ID", code(d.id)],
    ["Expression", expressionOf(d)],
    ["Unit", d.unit],
    ["Drawn when a radargram opens", d.show ? "yes" : "no"],
    ["In the viewer's layer list", d.listed === false ? "no" : "yes"],
    ["Made from", d.audience === "released" ? "everyone's picks" : "one's own picks"],
  ],
};

/** Ask in the place of the buttons, where the click was. */
function askInPlace(question, choices) {
  const answer = make("p", "chosen-buttons");
  for (const [label, onClick] of choices) answer.append(button(label, onClick, "ui-link ui-link--danger"));
  answer.append(button("Cancel", renderChosen, "ui-link"));
  byId("chosen-actions").replaceChildren(make("p", null, question), answer);
}

function addRow(name, row) {
  added.set(row, { idEdited: Boolean(row.id) });
  listOf(name).push(row);
  chosen[name] = row;
  render();
  RIDAL.showTab("chosen");
  const input = byId(name === "derived" ? "derived-name" : "chosen-name");
  input.focus();
  input.select();
}

function deleteRow(name, row) {
  const rows = listOf(name);
  const at = rows.indexOf(row);
  rows.splice(at, 1);
  // A deleted layer must not linger as a group's undefined member: that is
  // for a hand-edited file, not for something this page just did.
  if (name === "layers") {
    for (const group of groups) group.members = group.members.filter((id) => id !== row.id);
  }
  chosen[name] = rows[at] || rows[at - 1];
  render();
}

function deleteButton(name, row) {
  const count = name === "layers" ? usage.counts[row.id] || 0 : 0;
  const users = name === "derived" ? usersOf(row) : [];
  const remove = button(
    "Delete",
    () =>
      count
        ? askInPlace(
            `${plural(count, "picked line")} ${count === 1 ? "uses" : "use"} this layer. They stay, but have no colour until a layer has this id again.`,
            [["Delete anyway", () => deleteRow(name, row)]],
          )
        : deleteRow(name, row),
    "ui-link ui-link--danger",
  );
  const names = users.map((other) => other.name || other.id);
  const unseen = name === "derived" && !added.has(row) ? usedUnseen.get(row.id) || 0 : 0;
  if (unseen) names.push(plural(unseen, "item") + " you cannot see");
  if (!names.length) return [remove];
  remove.disabled = true;
  return [remove, make("span", "ui-hint", `Used by ${names.join(", ")}.`)];
}

function renderChosen() {
  const row = chosen[section];
  const title = byId("chosen-title");
  const body = byId("chosen-body");
  const derivedBody = byId("chosen-derived");
  const actions = byId("chosen-actions");
  const editable = section === "derived" ? derivedCanAuthor : WRITABLE && section !== "picks";
  derivedBody.hidden = section !== "derived" || !editable || !row;
  body.hidden = !derivedBody.hidden;
  title.hidden = !row;
  actions.replaceChildren();
  if (!row) {
    body.replaceChildren(make("p", "ui-hint", "The row you choose is shown here."));
    return;
  }
  if (section === "picks") {
    renderChosenPicks(row, title, body, actions);
    return;
  }
  title.textContent = row.name || "New";
  if (!editable) {
    body.replaceChildren(facts(FACTS[section](row)));
    return;
  }
  if (section === "derived") {
    RIDAL.derivedEditor.mount(derivedBody, {
      item: row,
      isNew: added.has(row),
      items: derivedItems,
      layerIds: layers.map((layer) => layer.id),
      unusable: derivedUnusable,
      canRelease: derivedCanRelease,
      // No radargram on this page, so no live preview; the editor says so.
      preview: null,
      onChange: (item) => {
        // What the server worked out is about the expression as it was.
        if (item.expression !== row.expression) delete row.kind;
        Object.assign(row, item);
        title.textContent = row.name || "New";
        changed();
      },
    });
  } else {
    body.replaceChildren(...(section === "layers" ? layerForm(row) : groupForm(row)));
  }
  const line = make("p", "chosen-buttons");
  line.append(...deleteButton(section, row));
  actions.append(line);
}

function render() {
  for (const node of document.querySelectorAll("[data-for]")) node.hidden = node.dataset.for !== section;
  for (const link of document.querySelectorAll("[data-section-link]")) {
    if (link.dataset.sectionLink === section) link.setAttribute("aria-current", "true");
    else link.removeAttribute("aria-current");
  }
  byId("section-choice").value = section;
  byId("section-intro").textContent = SECTIONS[section].intro;
  if (MANAGES_PICKS) renderPicksTools();
  renderRows();
  renderUndefined();
  renderChosen();
  showUnsaved();
}

function showSection(name) {
  section = name;
  history.replaceState(null, "", `#${name}`);
  RIDAL.showTab("list");
  render();
}

const sectionInHash = () => {
  const name = location.hash.slice(1);
  return document.querySelector(`[data-section-link="${CSS.escape(name)}"]`) ? name : null;
};

for (const link of document.querySelectorAll("[data-section-link]")) {
  link.addEventListener("click", (event) => {
    event.preventDefault();
    clearError();
    showSection(link.dataset.sectionLink);
  });
  byId("section-choice").append(new Option(link.querySelector("span").textContent, link.dataset.sectionLink));
}
byId("section-choice").addEventListener("change", (event) => showSection(event.target.value));
window.addEventListener("hashchange", () => {
  const name = sectionInHash();
  if (name && name !== section) showSection(name);
});
section = sectionInHash() || "layers";

if (WRITABLE) {
  byId("add-layer").addEventListener("click", () => addRow("layers", { id: "", name: "", color: "#e6194b" }));
  byId("add-group").addEventListener("click", () => addRow("groups", { id: "", name: "", members: [] }));
  byId("add-derived").addEventListener("click", () =>
    addRow("derived", {
      id: "",
      name: "",
      expression: "",
      unit: "meters",
      color: null,
      show: false,
      listed: true,
      fill_to: null,
      scope: "project",
      audience: "own_picks",
    }),
  );
}
byId("save-changes").addEventListener("click", save);
byId("discard-changes").addEventListener("click", load);
window.addEventListener("keydown", (event) => {
  if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "s" && WRITABLE) {
    event.preventDefault();
    save();
  }
});
/* A page with unsaved changes does not leave without asking: they are in the
 * page and nowhere else until Save. */
window.addEventListener("beforeunload", (event) => {
  if (unsaved() > 0) event.preventDefault();
});

// ---------------------------------------------------------------------------
// Pick manager (#178)
//
// Every stored interpretation the caller may know about, as statistics. The
// server decides whose rows these are (an operator's are everyone's) and
// never sends a coordinate; the actions offered on a row are the existing
// routes', so what one may open or download is decided where it always was.

const picksFilterUser = byId("picks-filter-user");
const picksFilterLayer = byId("picks-filter-layer");
const picksFilterState = byId("picks-filter-state");
const picksFilterText = byId("picks-filter-text");
const picksDownloadShown = byId("picks-download-shown");

const PICK_STATES = {
  live: { label: "Current", title: "Drawn on the radargram as it is now." },
  stale: {
    label: "Older revision",
    title:
      "Drawn on an earlier revision of the radargram. The viewer shows it carried onto the current one.",
  },
  ignored: {
    label: "Ignored",
    title: "The radargram is ignored, so it is not served. Lifting the ignore brings these back.",
  },
  orphaned: {
    label: "No radargram",
    title:
      "No radargram with this id is served, and these were not archived by a removal: the file was moved or deleted on the server.",
  },
  archived: {
    label: "Archived",
    title: "Kept when the radargram was removed.",
  },
};

let picks = {
  interpretations: [],
  everyone: false,
  may_download: false,
  may_archive: false,
  unreadable: [],
};
let picksSort = { key: "radargram", descending: false };

/** A removal's directory name, `2026-10-14T10-00-00Z` with perhaps a `-2`,
 * read back as the time it names. */
function removalTime(removal) {
  const match = /^(\d{4}-\d{2}-\d{2})T(\d{2})-(\d{2})/.exec(removal || "");
  return match ? `${match[1]} ${match[2]}:${match[3]}` : removal || "";
}

function radargramLabel(row) {
  return row.display_name || row.radargram_id;
}

function rowKey(row) {
  return `${row.radargram_id}/${row.removal || ""}/${row.user}`;
}

/** Whether `row` is something the caller drew. Without accounts everyone is
 * the local `default` user, which the server reports as the current user. */
function isOwn(row) {
  const current = window.RIDAL_LAYERS.currentUser;
  return current !== null && row.user === current;
}

/** Whether the radargram behind `row` can be opened and its picks fetched
 * through the ordinary routes. */
function isServed(row) {
  return row.state === "live" || row.state === "stale";
}

function formatCoverage(value) {
  if (value == null) return "—";
  // One decimal below 10 %, where a whole number would round a short line
  // to nothing; whole percent above.
  return value < 10 && value > 0 ? `${value.toFixed(1)} %` : `${Math.round(value)} %`;
}

function sortValue(row, key) {
  switch (key) {
    case "user":
      return row.user;
    case "features":
      return row.features;
    case "coverage":
      return row.coverage == null ? -1 : row.coverage;
    case "modified":
      return row.date_modified || "";
    case "state":
      return Object.keys(PICK_STATES).indexOf(row.state);
    default:
      return radargramLabel(row).toLowerCase();
  }
}

function filteredPicks() {
  const user = picksFilterUser.value;
  const layer = picksFilterLayer.value;
  const state = picksFilterState.value;
  const text = picksFilterText.value.trim().toLowerCase();
  const rows = picks.interpretations.filter(
    (row) =>
      (!user || row.user === user) &&
      (!layer || row.layers.some((l) => (l.layer || "") === layer)) &&
      (!state || row.state === state) &&
      (!text ||
        row.radargram_id.toLowerCase().includes(text) ||
        (row.display_name || "").toLowerCase().includes(text)),
  );
  const direction = picksSort.descending ? -1 : 1;
  return rows.sort((a, b) => {
    const left = sortValue(a, picksSort.key);
    const right = sortValue(b, picksSort.key);
    if (left < right) return -direction;
    if (left > right) return direction;
    return rowKey(a).localeCompare(rowKey(b));
  });
}

/** The layers someone picked in. With `counts`, how much in each. */
function pickedLayers(row, counts) {
  const cell = make("span", "layers-members");
  for (const entry of row.layers) {
    const defined = entry.layer ? layerById(entry.layer) : null;
    const name = entry.layer ? defined?.name || entry.layer : "no layer";
    const one = make("span", "layers-named");
    one.append(swatch(defined?.color), make("span", null, name + (entry.layer && !defined ? " (not defined)" : "")));
    if (counts) {
      const share = entry.coverage == null ? "" : `, ${formatCoverage(entry.coverage)}`;
      one.append(make("span", "ui-hint", `${plural(entry.features, "line")}${share}`));
    }
    cell.append(one);
  }
  return cell;
}

/** Picks drawn on an earlier revision are measured as the viewer draws them,
 * carried onto the current one. When they cannot be carried, the number is of
 * the picks as stored, which this says. */
const COVERAGE_BASIS = {
  carried: "Measured after carrying these picks onto the current revision, as the viewer shows them.",
  drawn:
    "These picks cannot be carried onto the current revision, so this is measured against the earlier one they were drawn on.",
  uncarried:
    "These picks cannot be carried onto the current revision, and the one they were drawn on was not kept, so this is measured with the picks where they are stored. It is only right if reprocessing did not change which trace is which.",
};

function coverage(row) {
  const cell = make("span", "coverage");
  if (row.coverage == null) {
    cell.textContent = "—";
    return cell;
  }
  const bar = make("span", "ui-meter");
  const fill = make("span");
  fill.style.setProperty("--part", `${Math.min(100, row.coverage)}%`);
  bar.append(fill);
  cell.append(bar, formatCoverage(row.coverage));
  return cell;
}

function coverageHelp(row) {
  if (row.coverage == null) {
    return isServed(row)
      ? "The revision these were drawn on was not kept, so there is nothing to measure against."
      : "There is no radargram to measure against.";
  }
  const share = `${formatCoverage(row.coverage)} of ${row.traces} traces have a picked line over them.`;
  const basis = COVERAGE_BASIS[row.coverage_basis];
  return basis ? `${share} ${basis}` : share;
}

function radargramName(row) {
  if (!isServed(row)) return make("b", null, radargramLabel(row));
  const link = make("a", "ui-link", radargramLabel(row));
  link.href = RIDAL.pagePath("view", row.radargram_id);
  return link;
}

const stateOf = (row) => PICK_STATES[row.state] || { label: row.state, title: "" };

/** Only what differs from the ordinary is marked. */
const stateTag = (row) =>
  ({ live: "", archived: "ui-tag" })[row.state] ?? "ui-tag ui-tag--warning";

/* As in SECTIONS, with what sorts by a column last. */
function pickColumns() {
  return [
    ["Radargram", radargramName, "", "radargram"],
    ...(picks.everyone ? [["Contributor", (row) => row.user, "", "user"]] : []),
    ["Layers", (row) => pickedLayers(row, false), "ui-wide"],
    ["Lines", (row) => String(row.features), "ui-number", "features"],
    ["Coverage", coverage, "", "coverage"],
    ["Modified", (row) => make("time", null, row.date_modified ? row.date_modified.slice(0, 10) : "—"), "ui-wide", "modified"],
    ["State", (row) => make("span", stateTag(row), stateOf(row).label), "ui-wide", "state"],
  ];
}

function sortPicks(key) {
  picksSort =
    picksSort.key === key
      ? { key, descending: !picksSort.descending }
      : // Numbers read best largest first; names alphabetically.
        { key, descending: ["features", "coverage", "modified"].includes(key) };
  renderRows();
}

function renderChosenPicks(row, title, body, actions) {
  title.textContent = radargramLabel(row);
  const archived = row.state === "archived";
  const state = make("span");
  state.append(
    make("span", stateTag(row), archived ? `Archived ${removalTime(row.removal)}` : stateOf(row).label),
    make("small", "ui-hint", stateOf(row).title),
  );
  const share = make("span");
  share.append(coverage(row), make("small", "ui-hint", coverageHelp(row)));
  body.replaceChildren(
    facts([
      ["ID", code(row.radargram_id)],
      ["Contributor", row.user],
      ["Modified", row.date_modified ? row.date_modified.slice(0, 16).replace("T", " ") : null],
      ["Lines", `${row.features}, with ${plural(row.vertices, "vertex").replace("vertexs", "vertices")}`],
      ["Layers", pickedLayers(row, true)],
      ["Coverage", share],
      ["State", state],
    ]),
  );

  const line = make("p", "chosen-buttons");
  if (isServed(row)) {
    const open = make("a", "ui-link", "Open the radargram");
    open.href = RIDAL.pagePath("view", row.radargram_id);
    line.append(open);
  }
  if (picks.may_download) {
    // Live picks are stored under the radargram's id whether or not it is
    // served, so the ordinary download reaches orphaned ones too.
    const download = make("a", "ui-link", "Download");
    download.href = archived
      ? RIDAL.apiPath("interpretations", "archived", row.radargram_id, row.removal, row.user)
      : RIDAL.apiPath("datasets", row.radargram_id, "interpretations", row.user, "raw");
    download.download = archived
      ? `${row.radargram_id}.${row.user}.archived-${row.removal}.gprinterp.json`
      : `${row.radargram_id}.${row.user}.gprinterp.json`;
    line.append(download);
  }
  const danger = "ui-link ui-link--danger";
  if (!archived && isOwn(row) && row.version) {
    line.append(button("Delete…", () => confirmDeletePicks(row), danger));
  }
  // Someone else's picks are archived, never deleted (#178): no one edits
  // another person's interpretation, and the archive keeps it attributed.
  if (!archived && !isOwn(row) && picks.may_archive && row.version) {
    line.append(button("Archive…", () => confirmArchivePicks(row), danger));
  }
  // Back onto the radargram it was archived from (#435), when that is in
  // the catalog and its contributor has not drawn on it since. Picks on an
  // earlier revision come back as such, for the viewer to carry.
  if (archived && picks.may_archive && row.restorable) {
    line.append(button("Restore", () => restoreArchived(row), "ui-link"));
  }
  if (archived && picks.may_archive) line.append(button("Purge…", () => confirmPurge(row), danger));
  actions.append(line);
}

function confirmDeletePicks(row) {
  askInPlace(
    `Delete your ${plural(row.features, "line")} on '${radargramLabel(row)}'? This cannot be undone.`,
    [["Delete", () => deletePicks(row)]],
  );
}

function deletePicks(row) {
  // Conditional on the version this page listed, so picks saved in
  // another tab since then are not deleted unseen.
  return changePicks("delete", "deleted", () =>
    fetch(RIDAL.apiPath("datasets", row.radargram_id, "interpretations", row.user), {
      method: "DELETE",
      headers: { "If-Match": `"${row.version}"` },
    }),
  );
}

function confirmArchivePicks(row) {
  askInPlace(
    `Archive ${row.user}'s ${plural(row.features, "line")} on '${radargramLabel(row)}'? ` +
      "They stop being shown, counted and exported, and are kept in the archive until purged.",
    [["Archive", () => archivePicks(row)]],
  );
}

/** Send `request` and reload the list, reporting a refusal at
 * the top of the page. `verb` and `done` name the action ("delete",
 * "deleted") for the message. */
async function changePicks(verb, done, request) {
  clearError();
  try {
    const response = await request();
    if (!response.ok) {
      const body = await response.json().catch(() => null);
      const message = body?.error?.message || RIDAL.upstreamMessage(response.status);
      showError(
        response.status === 412
          ? `These picks were changed after this page loaded, so nothing was ${done}. The list has been reloaded.`
          : `Could not ${verb}: ${message}`,
      );
    }
  } catch (error) {
    showError(`Could not ${verb}: ${error.message}`);
  }
  // The error stays: it is about what was asked for, not about the list.
  await loadPicks();
  render();
}

function archivePicks(row) {
  return changePicks("archive", "archived", () =>
    fetch(RIDAL.apiPath("datasets", row.radargram_id, "interpretations", row.user, "archive"), {
      method: "POST",
      headers: { "If-Match": `"${row.version}"` },
    }),
  );
}

function confirmPurge(row) {
  // Everything archived by the same removal, so a whole removal can go at
  // once: "the picks from before we reprocessed it" (#162).
  const siblings = picks.interpretations.filter(
    (other) =>
      other.state === "archived" &&
      other.radargram_id === row.radargram_id &&
      other.removal === row.removal,
  );
  const when = removalTime(row.removal);
  const choices = [["Purge", () => purgeArchived(row, false)]];
  if (siblings.length > 1) {
    const users = siblings.map((other) => other.user).join(", ");
    choices.push([
      `Purge all ${siblings.length} (${users})`,
      () => purgeArchived(row, true),
    ]);
  }
  askInPlace(
    `Permanently delete ${row.user}'s ${plural(row.features, "line")} on '${row.radargram_id}', archived ${when}? This cannot be undone.`,
    choices,
  );
}

function purgeArchived(row, wholeRemoval) {
  const segments = ["interpretations", "archived", row.radargram_id, row.removal];
  if (!wholeRemoval) segments.push(row.user);
  return changePicks("purge", "purged", () => fetch(RIDAL.apiPath(...segments), { method: "DELETE" }));
}

function restoreArchived(row) {
  return changePicks("restore", "restored", () =>
    fetch(
      RIDAL.apiPath(
        "interpretations",
        "archived",
        row.radargram_id,
        row.removal,
        row.user,
        "restore",
      ),
      { method: "POST" },
    ),
  );
}

/** Download the files behind the rows the filters show, as one zip. Which
 * rows those are is this page's decision, so they are named rather than
 * the filters sent. */
async function downloadShown() {
  clearError();
  const items = filteredPicks().map((row) => ({
    radargram_id: row.radargram_id,
    user: row.user,
    removal: row.removal || null,
  }));
  picksDownloadShown.disabled = true;
  try {
    const response = await fetch(RIDAL.apiPath("interpretations", "download"), {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ items }),
    });
    if (!response.ok) {
      const body = await response.json().catch(() => null);
      showError(
        `Could not download: ${body?.error?.message || RIDAL.upstreamMessage(response.status)}`,
      );
      return;
    }
    const disposition = response.headers.get("Content-Disposition") || "";
    const name = /filename="([^"]+)"/.exec(disposition)?.[1] || "picks.zip";
    const url = URL.createObjectURL(await response.blob());
    const link = document.createElement("a");
    link.href = url;
    link.download = name;
    document.body.appendChild(link);
    link.click();
    link.remove();
    setTimeout(() => URL.revokeObjectURL(url), 0);
  } catch (error) {
    showError(`Could not download: ${error.message}`);
  } finally {
    picksDownloadShown.disabled = false;
  }
}

const picksEmptyText = () =>
  picks.interpretations.length > 0
    ? "Nothing matches these filters."
    : picks.everyone
      ? "No one has picked anything yet."
      : "You have not picked anything yet.";

function picksSummary() {
  const all = picks.interpretations;
  if (all.length === 0) return "";
  const served = all.filter(isServed);
  const lines = served.reduce((sum, row) => sum + row.features, 0);
  const radargrams = new Set(served.map((row) => row.radargram_id)).size;
  const rows = filteredPicks().length;
  const shown = rows === all.length ? "" : `, showing ${rows} of ${all.length} rows`;
  return `${plural(lines, "line")} on ${plural(radargrams, "radargram")} in the catalog${shown}`;
}

function fillSelect(select, values, labelOf) {
  const current = select.value;
  const first = select.options[0];
  select.replaceChildren(first);
  for (const value of values) {
    const option = document.createElement("option");
    option.value = value;
    option.textContent = labelOf(value);
    select.appendChild(option);
  }
  // Keep the choice if it is still there.
  select.value = values.includes(current) ? current : "";
}

function renderPicksTools() {
  const showing = section === "picks";
  const rows = picks.interpretations;
  picksFilterUser.hidden = !showing || !picks.everyone;
  // How many radargrams each contributor has picked, which is what #178
  // asks to see at a glance.
  const picked = (user) =>
    new Set(rows.filter((r) => r.user === user && isServed(r)).map((r) => r.radargram_id)).size;
  fillSelect(
    picksFilterUser,
    [...new Set(rows.map((r) => r.user))].sort(),
    (user) => `${user}: ${plural(picked(user), "radargram")}`,
  );
  const layerIds = [...new Set(rows.flatMap((r) => r.layers.map((l) => l.layer || "")))].sort();
  fillSelect(picksFilterLayer, layerIds.filter(Boolean), (id) => layerById(id)?.name || id);
  const states = Object.keys(PICK_STATES).filter((s) => rows.some((r) => r.state === s));
  fillSelect(picksFilterState, states, (s) => PICK_STATES[s].label);

  const count = filteredPicks().length;
  picksDownloadShown.hidden = !showing || !picks.may_download || count === 0;
  picksDownloadShown.textContent = count === rows.length ? `Download all ${count}` : `Download ${count} shown`;

  byId("picks-unreadable").hidden = !showing || picks.unreadable.length === 0;
  byId("picks-unreadable-list").replaceChildren(
    ...picks.unreadable.map((item) => {
      const li = make("li");
      li.append(code(item.path), `: ${item.reason}`);
      return li;
    }),
  );
}

async function loadPicks() {
  if (!MANAGES_PICKS) return;
  try {
    picks = await RIDAL.fetchJson(RIDAL.apiPath("interpretations"));
  } catch (error) {
    showError(`Could not load picks: ${error.message}`);
    picks = { interpretations: [], everyone: false, may_download: false, may_archive: false, unreadable: [] };
  }
}

if (MANAGES_PICKS) {
  for (const control of [picksFilterUser, picksFilterLayer, picksFilterState]) {
    control.addEventListener("change", render);
  }
  picksFilterText.addEventListener("input", render);
  picksDownloadShown.addEventListener("click", downloadShown);
}

load();
