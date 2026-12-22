/* Ridal web GUI shared constants and helpers (#115, #121).
 *
 * First-party, embedded in the binary via assets.rs, loaded from
 * base.html.jinja after leaflet.js so both `L` and `RIDAL` are defined
 * before any per-page script runs. A classic script defining one frozen
 * global -- no modules, no build step (#120: production must not require a
 * separate Node dev server).
 *
 * Deliberately NOT under assets/vendor/ -- scripts/vendor_leaflet.sh does
 * `rm -rf` on that directory.
 *
 * These colours are literal hex rather than CSS custom properties on
 * purpose: they are drawn onto satellite imagery, which looks the same in
 * either page theme, so they must not follow prefers-color-scheme.
 */

/* Rhai keywords and expression built-ins, from `src/identity.rs`. Shared
 * between the expression highlighter and `sanitizeIdentifier` so a derived
 * item and a generated id agree on what needs a suffix. */
const IDENTIFIER_KEYWORDS = ["if", "else", "true", "false", "NaN"];
/** Functions that collapse every contributor into one value per position, the
 * "reduce" class (#241). `median(bed) - median(surface)` and
 * `median(bed - surface)` are different quantities, so the editor colours
 * these separately from the element-wise functions. Must match the
 * `UserArray -> f64` registrations in `interp::derive`. */
const IDENTIFIER_REDUCERS = [
  "count", "median", "mean", "std", "nmad",
  "min", "max", "percentile",
];
/** Every built-in, for autocomplete and for keeping a generated id from
 * shadowing one. `concatenate` is deliberately not a reducer: it pools two
 * layers' contributors and stays per-contributor. `abs` and `is_nan` come
 * from Rhai's standard library; they are functions like the rest and must
 * be coloured as such rather than as layer ids. */
const IDENTIFIER_BUILTINS = [
  ...IDENTIFIER_REDUCERS,
  "concatenate", "shallowest", "deepest", "clamp", "where", "abs", "is_nan",
  "only", "without",
];

/** Turn a human display name into a valid, non-colliding identifier.
 *
 * The client-side twin of `sanitize_to_identifier` in `src/identity.rs`:
 * lowercase, letters transliterated, every run of punctuation or whitespace
 * collapsed to `_`, leading/trailing `_` trimmed, `l_` prefixed when the
 * result is empty or starts with a digit, `_layer` appended for a keyword or
 * expression built-in, and `_2`, `_3`, ... appended until the result is not
 * in `taken`.
 *
 * Here rather than on the server because it is shown while typing. Group ids
 * use it with the group ids already in use as `taken`; like layer ids, a
 * group id is immutable once written, because `layer.groups` refers to it. */
function sanitizeIdentifier(name, taken = []) {
  const translit = {
    ø: "o", å: "a", ä: "a", ö: "o", æ: "ae", ü: "u", ß: "ss",
    é: "e", è: "e", ê: "e", à: "a", á: "a", ô: "o", ó: "o",
    í: "i", ñ: "n", ç: "c",
  };
  let out = "";
  let lastSep = false;
  for (const character of String(name).toLowerCase()) {
    if (translit[character] !== undefined) {
      out += translit[character];
      lastSep = false;
    } else if (/[a-z0-9]/.test(character)) {
      out += character;
      lastSep = false;
    } else if (/[\x00-\x7f]/.test(character) && !lastSep && out) {
      out += "_";
      lastSep = true;
    }
  }
  out = out.replace(/_+$/, "");
  if (!out || /^[0-9]/.test(out)) out = `l_${out}`;
  if (IDENTIFIER_BUILTINS.includes(out) || IDENTIFIER_KEYWORDS.includes(out)) {
    out += "_layer";
  }
  if (taken.includes(out)) {
    const base = out;
    let n = 2;
    while (taken.includes(`${base}_${n}`)) n += 1;
    out = `${base}_${n}`;
  }
  return out;
}

const RIDAL = Object.freeze({
  // A radargram's own track, on the index group maps and the viewer.
  trackColor: "#e63",
  trackWeight: 3,
  // The viewer draws its *own* track heavier than the index does, to
  // distinguish it from the sibling tracks beside it. Previously this was
  // an accidental 3-vs-4 discrepancy between two copy-pasted blocks; it is
  // now a named, intentional distinction.
  trackFocusWeight: 4,
  // The radargram chosen in the catalog, on its map.
  trackChosenColor: "#1a4fd6",

  // Other radargrams in the same group, shown for context on the viewer.
  siblingColor: "#bbb",
  siblingWeight: 3,
  siblingOpacity: 0.7,
  // Weight while a sibling's track is hovered or its popup is open --
  // mirrors trackFocusWeight's role for the index page's own tracks.
  siblingFocusWeight: 5,
  // A sibling whose popup is open, i.e. the one that was clicked. Orange
  // rather than `trackColor`'s red-orange, so it does not read as this
  // radargram's own track, and fully opaque so it stands out.
  siblingSelectedColor: "#f90",
  siblingSelectedOpacity: 1,

  // An unlisted radargram, which only an operator or admin sees (#192). It
  // is drawn muted and dashed, and does not define the map bounds, so it
  // reads as "still here, but out of focus" rather than as a peer of the
  // listed tracks.
  unlistedColor: "#8899aa",
  unlistedWeight: 2,
  unlistedOpacity: 0.6,
  unlistedDashArray: "4 6",

  // Marker tracking the cursor's trace position along the track.
  cursorColor: "#ff3b30",
  cursorRadius: 6,

  /* Where this page's URLs live, written on the body by the server (#214).
   * `apiBase` is project-scoped, `siteApiBase` is not, and `pageBase` is the
   * prefix for project pages (`""` at the root, `/p/{key}` on a site). Kept
   * on the page rather than spelled out in each script so relocating the
   * routes -- a project key in the path, or Ridal under a reverse-proxy
   * subpath -- is a server change. The literals are the fallback for a page
   * rendered without the attributes. */
  apiBase: document.body.dataset.apiBase || "/api/v1",
  siteApiBase: document.body.dataset.siteApiBase || "/api/v1",
  pageBase: document.body.dataset.pageBase || "",

  /* Where the documentation lives, written on the body by the server
   * (#293). The dialog is built in JS, so it cannot interpolate the
   * template global; it reads this instead. The literal is the fallback
   * for a page rendered by an older template, and must match the global
   * in `templates.rs`. */
  docsBase:
    document.body.dataset.docsBase || "https://ridal.readthedocs.io/en/stable/",

  /* The basemaps this page may draw on, as the server resolved them (#177):
   * the project's own, with Ridal's built-in ESRI World Imagery first unless
   * the project switched it off. Every optional value arrives resolved, so
   * there are no defaults here to drift from the ones in basemaps.rs.
   *
   * Delivered as a body attribute rather than an inline script, so a name or
   * URL containing `</script>` is inert -- minijinja escapes an attribute
   * value, and the browser un-escapes it before JSON.parse sees it.
   *
   * The literal below is the fallback for a page with no attribute at all:
   * the settings and layers pages have no map, and a page rendered by an
   * older template would otherwise have no basemap whatsoever. It is the
   * one place the built-in is written twice, which the Rust test
   * `the_built_in_matches_the_fallback_in_app_js` pins. */
  basemaps: (function readBasemaps() {
    const BUILT_IN = [
      {
        id: "esri-world-imagery",
        name: "ESRI World Imagery",
        url: "https://server.arcgisonline.com/ArcGIS/rest/services/World_Imagery/MapServer/tile/{z}/{y}/{x}",
        attribution: "Esri",
        attribution_url: null,
        tile_size: 256,
        max_zoom: 18,
        zoom_offset: 0,
        subdomains: null,
      },
    ];
    const raw = document.body.dataset.basemaps;
    if (!raw) return BUILT_IN;
    try {
      const parsed = JSON.parse(raw);
      // An empty list would leave every map blank, which is a worse answer
      // to a broken config than ignoring it.
      return Array.isArray(parsed) && parsed.length > 0 ? parsed : BUILT_IN;
    } catch {
      return BUILT_IN;
    }
  })(),

  /* Which of them a map opens with: the server's cascade of this person's
   * preference, the project default and the first offered. Empty on a page
   * that carries no basemaps, where `basemap()` falls back to the first. */
  activeBasemap: document.body.dataset.basemap || "",

  /* The vector overlays this project defines (#177), in the order the layer
   * control should list them. Empty unless a project defined some, which is
   * every project until someone does.
   *
   * Delivered the same way the basemaps are, and read the same way: a
   * broken attribute costs the overlays rather than the page. */
  overlays: (function readOverlays() {
    const raw = document.body.dataset.overlays;
    if (!raw) return [];
    try {
      const parsed = JSON.parse(raw);
      return Array.isArray(parsed) ? parsed : [];
    } catch {
      return [];
    }
  })(),

  /** The one time the links or passwords of several new accounts are shown
   * (`mode` is "invites" or "passwords"), to print or to keep as a file. */
  bulkResult(box, result, mode) {
    const passwords = mode === "passwords";
    const make = (tag, text, className = "") => {
      const node = document.createElement(tag);
      node.textContent = text;
      if (className) node.className = className;
      return node;
    };
    const columns = passwords ? ["Name", "Password"] : ["Name", "Invite link"];
    const users = (result.users || []).map((user) => [
      user.name,
      passwords ? user.password : window.location.origin + user.invite_path,
    ]);
    const scroller = RIDAL.scrollingTable("bulk-table");
    for (const [tag, cells] of [["th", columns], ...users.map((user) => ["td", user])]) {
      const row = document.createElement("tr");
      row.append(...cells.map((text) => make(tag, text)));
      scroller.firstElementChild.append(row);
    }
    const button = (text, action) => {
      const node = make("button", text);
      node.type = "button";
      node.addEventListener("click", action);
      return node;
    };
    const actions = make("div", "", "ui-actions bulk-actions");
    actions.append(
      button("Print", () => window.print()),
      button("Download CSV", () => {
        const csv = [columns, ...users]
          .map((row) => row.map((value) => `"${String(value).replaceAll('"', '""')}"`).join(","))
          .join("\n");
        const link = document.createElement("a");
        link.href = URL.createObjectURL(new Blob([csv], { type: "text/csv" }));
        link.download = `ridal-${mode}.csv`;
        link.click();
        URL.revokeObjectURL(link.href);
      }),
    );
    box.replaceChildren(
      make("h3", passwords ? "Generated passwords" : "Invite links"),
      make(
        "p",
        passwords
          ? `${result.advisory} These passwords are shown once and are not stored.`
          : "Each link works once. Send each person only their own link.",
        "ui-hint",
      ),
      scroller,
      actions,
    );
    box.hidden = false;
  },

  /** A page made of sections (`section[data-page]`) of which one is shown.
   *
   * Which one is in the address (`#members`), so it can be linked to and
   * the Back button works; the id of anything inside a section finds that
   * section. The left side links to them with `data-page-link`, in panels
   * that also make the groups of `#page-choice`, which stands in for the
   * left side on a phone. Both may change: call `refresh` when they have.
   * `onShow(name)` runs each time one is shown.
   */
  pages(onShow = () => {}) {
    const choice = document.getElementById("page-choice");
    let shown = null;
    const find = (name) => {
      const sections = [...document.querySelectorAll("section[data-page]")];
      return (
        sections.find((section) => section.dataset.page === name) ||
        (name && document.getElementById(name)?.closest("section[data-page]")) ||
        sections[0]
      );
    };
    const show = (wanted) => {
      const section = find(wanted);
      if (!section) return;
      const name = section.dataset.page;
      for (const other of document.querySelectorAll("section[data-page]")) {
        other.hidden = other !== section;
      }
      for (const link of document.querySelectorAll("[data-page-link]")) {
        if (link.dataset.pageLink === name) link.setAttribute("aria-current", "true");
        else link.removeAttribute("aria-current");
      }
      choice.value = name;
      const changed = shown !== null && shown !== name;
      shown = name;
      if (changed) section.closest(".ui-well").scrollTop = 0;
      onShow(name);
    };
    const refresh = () => {
      const groups = [];
      for (const panel of document.querySelectorAll("nav[data-page-links] .ui-panel")) {
        const group = document.createElement("optgroup");
        group.label = panel.querySelector("h2").textContent;
        for (const link of panel.querySelectorAll("[data-page-link]")) {
          group.append(new Option(link.firstChild.textContent.trim(), link.dataset.pageLink));
        }
        if (group.childElementCount) groups.push(group);
      }
      choice.replaceChildren(...groups);
      if (shown) choice.value = shown;
    };
    const fromAddress = () => show(decodeURIComponent(location.hash.slice(1)));
    choice.addEventListener("change", () => {
      location.hash = choice.value;
    });
    window.addEventListener("hashchange", fromAddress);
    // The address does not change when it is the one shown already, which
    // still has to end a search that shows several.
    document.addEventListener("click", (event) => {
      const link = event.target.closest?.("[data-page-link]");
      if (link && !event.ctrlKey && !event.metaKey && !event.shiftKey) show(link.dataset.pageLink);
    });
    refresh();
    return {
      show,
      refresh,
      fromAddress,
      get shown() {
        return shown;
      },
    };
  },

  /** What this browser remembers under `key`, or null: storage can be off. */
  remembered(key) {
    try {
      return localStorage.getItem(key);
    } catch (_) {
      return null;
    }
  },

  /** Remember `value` in this browser, or forget it when it is null. */
  remember(key, value) {
    try {
      if (value === null) localStorage.removeItem(key);
      else localStorage.setItem(key, value);
    } catch (_) {
      // Only the memory of it is lost.
    }
  },

  /** Show one of the page's tabs by name, on a narrow screen or in a side
   * panel. Nothing happens where that part is always in view. */
  showTab(name) {
    for (const nav of document.querySelectorAll("nav[data-tabs], nav[data-panes]")) {
      nav.dispatchEvent(new CustomEvent("ridal:show-tab", { detail: name }));
    }
  },

  /** Call `changed(true)` when `element` comes into view and
   * `changed(false)` when it leaves it, by scrolling or by a tab. */
  whileShown(element, changed) {
    let shown = false;
    new IntersectionObserver((entries) => {
      const now = entries[entries.length - 1].isIntersecting;
      if (now !== shown) changed((shown = now));
    }).observe(element);
  },

  /** Let `handle` set the width of what is to the right of it: dragged,
   * moved with the arrow keys, and put back with a double click. The browser
   * remembers it under `key`.
   *
   * `limits()` gives the least and the most it may be, `width()` what it is,
   * and `apply(px)` sets it, or with null goes back to the default. Returns
   * a function that applies it again after the room for it changed. */
  widthHandle(handle, key, { limits, width, apply }) {
    let wanted = Number(RIDAL.remembered(key)) || null;
    const fit = () => {
      if (wanted === null) return apply(null);
      const [least, most] = limits();
      apply(Math.max(least, Math.min(most, wanted)));
    };
    const set = (px) => {
      wanted = px;
      fit();
      if (px !== null) wanted = width();
      RIDAL.remember(key, wanted === null ? null : String(Math.round(wanted)));
    };
    let from = null;
    handle.addEventListener("pointerdown", (event) => {
      if (event.button !== 0) return;
      from = { x: event.clientX, width: width() };
      handle.setPointerCapture(event.pointerId);
      event.preventDefault();
    });
    handle.addEventListener("pointermove", (event) => {
      if (from) set(from.width - (event.clientX - from.x));
    });
    for (const type of ["pointerup", "pointercancel"]) {
      handle.addEventListener(type, () => {
        from = null;
      });
    }
    handle.addEventListener("keydown", (event) => {
      const step = { ArrowLeft: 24, ArrowRight: -24 }[event.key];
      if (!step) return;
      event.preventDefault();
      set(width() + step);
    });
    handle.addEventListener("dblclick", () => set(null));
    fit();
    return fit;
  },

  /** Save what `chosen()` returns as this person's own settings when the
   * button `id` is pressed. Settings it does not name are left alone. */
  saveDefaults(id, chosen) {
    const save = document.getElementById(id);
    const said = document.getElementById(`${id}-said`);
    save?.addEventListener("click", async () => {
      save.disabled = true;
      try {
        await RIDAL.fetchJson(RIDAL.apiPath("preferences"), {
          method: "PUT",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify(chosen()),
        });
        said.textContent = "Saved";
        setTimeout(() => {
          said.textContent = "";
        }, 2500);
      } catch (error) {
        said.textContent = error.message;
      } finally {
        save.disabled = false;
      }
    });
  },

  /** Keep a Leaflet map right when its element changes size, is shown or is
   * hidden: it measures itself only when it is made. */
  followSize(map) {
    if (!("ResizeObserver" in window)) return;
    new ResizeObserver(() => map.invalidateSize({ pan: false })).observe(map.getContainer());
  },

  /** Put `message` into `element`, honouring blank-line paragraph breaks.
   *
   * `element.textContent = message` is right for a sentence and wrong for
   * anything longer: a blank line between paragraphs collapses to a single
   * space, so a message written to hold apart what happened, who can fix it,
   * and what the reader should do next arrives as one undifferentiated block
   * (#248). Assigning `innerHTML` instead would mean trusting every caller's
   * message as markup, and several carry a server-supplied string.
   *
   * A single paragraph sets one text node, exactly as before, so this is a
   * no-op for the short messages that make up nearly every call.
   *
   * Lines indented by two spaces are shown as they are, in a monospaced
   * block, as in Markdown: that is how a step or id-pattern error quotes
   * the text it is about and underlines the wrong part with `^^^`, which
   * only lines up if the spaces and the font are kept.
   *
   * The host must be able to hold block children -- `.warning` as a <div>,
   * not as a <p>. A <p> cannot legally contain one. */
  setMessage(element, message) {
    element.replaceChildren();
    const text = message == null ? "" : String(message);
    const paragraphs = text.split("\n\n");
    if (paragraphs.length === 1 && !text.includes("\n  ")) {
      element.textContent = text;
      return;
    }
    for (const paragraph of paragraphs) {
      const lines = paragraph.split("\n");
      const quoted = lines.findIndex((l, i) => i > 0 && l.startsWith("  "));
      const line = document.createElement("p");
      line.textContent = (quoted < 0 ? lines : lines.slice(0, quoted)).join("\n");
      element.appendChild(line);
      if (quoted >= 0) {
        const block = document.createElement("pre");
        block.className = "message-quote";
        block.textContent = lines.slice(quoted).map((l) => l.replace(/^ {2}/, "")).join("\n");
        element.appendChild(block);
      }
    }
  },

  /** A data table that pans sideways on a narrow screen (#465).
   *
   * Returns a `.table-scroll` wrapper holding a table of `children`, styled
   * as the layers page's with `className` added; reach the table itself as
   * the wrapper's `firstElementChild`. Every table a script builds goes through
   * here, because a table outside the wrapper widens the whole page on a
   * phone and nothing shows it on a wide screen (#295). A test in
   * templates.rs refuses a table built any other way. */
  scrollingTable(className = "", ...children) {
    const table = document.createElement("table");
    table.className = className ? `layers-table ${className}` : "layers-table";
    table.append(...children);
    const wrapper = document.createElement("div");
    wrapper.className = "table-scroll";
    wrapper.append(table);
    return wrapper;
  },

  /** A table of site-audit entries, most recent first, in its scrolling
   * wrapper.
   *
   * The server sends the entries already reversed; this lays them out. The
   * action is a snake_case enum, shown as words, and the detail column
   * carries the role/download or a free-text note when there is one. */
  historyTable(entries) {
    const wrapper = RIDAL.scrollingTable();
    const table = wrapper.firstElementChild;
    const header = document.createElement("tr");
    for (const label of ["When", "Who", "What", "About", "Project", "Detail"]) {
      const th = document.createElement("th");
      th.scope = "col";
      th.textContent = label;
      header.appendChild(th);
    }
    table.appendChild(header);
    if (entries.length === 0) {
      const row = document.createElement("tr");
      const cell = document.createElement("td");
      cell.colSpan = 6;
      cell.className = "hint";
      cell.textContent = "Nothing has been recorded yet.";
      row.appendChild(cell);
      table.appendChild(row);
      return wrapper;
    }
    for (const entry of entries) {
      const row = document.createElement("tr");
      const detail = [];
      if (entry.role) detail.push(`${entry.role} · ${entry.download || ""}`);
      if (entry.note) detail.push(entry.note);
      // Seconds precision and a space instead of the T: this is read at a
      // glance, and the timezone is always UTC.
      const when = String(entry.at || "").replace("T", " ").slice(0, 19);
      for (const [text, klass] of [
        [when, ""],
        [entry.actor || "", ""],
        [String(entry.action || "").replaceAll("_", " "), ""],
        [entry.subject || "", ""],
        [entry.project || "", ""],
        [detail.join(" — "), "hint"],
      ]) {
        const cell = document.createElement("td");
        cell.textContent = text;
        if (klass) cell.className = klass;
        row.appendChild(cell);
      }
      table.appendChild(row);
    }
    return wrapper;
  },

  /** The message for an error response that Ridal did not write.
   *
   * Every Ridal route answers a failure with the same envelope (#120), so a
   * failure carrying no envelope came from something *between* the browser
   * and Ridal. That is almost always the reverse proxy the documentation recommends
   * putting in front of a served project, and the status says which way it
   * went wrong:
   *
   * - 413: the proxy's own request body limit is below the size of a
   *   radargram, so the upload was refused before Ridal saw a byte of it
   *   (#248). nginx defaults this to 1 MB, which every radargram exceeds.
   * - 502/503/504: the proxy is answering, but Ridal behind it is not.
   *
   * Whoever hits this is typically someone uploading a radargram, with no
   * reason to know what a reverse proxy is. "Could not add it (413)." sends
   * them to every wrong conclusion available -- that the file is corrupt,
   * that it needs re-exporting, trimming, or simply retrying -- and none of
   * those can resolve it, because nothing about the request was wrong.
   *
   * So the message names the one action that does resolve it: hand it to
   * whoever runs the server. The administrator's jargon is kept, since they
   * need it to act, but it is quarantined in its own paragraph addressed to
   * them. Read without that paragraph, the first and last still carry the
   * whole thing -- this is the server's setup rather than anything you did,
   * and here is whether trying again is worth your time. */
  upstreamMessage(status) {
    // The third element is the closing advice, which cannot be shared: a
    // 413 is settled until somebody changes the configuration, while a 502
    // is often a restart in progress and worth another try in a minute.
    // Telling someone to stop retrying something that would succeed on the
    // next attempt is its own wrong answer.
    const [what, fix, next] =
      status === 413
        ? [
            "rejected it as too large",
            "the maximum request body size is smaller than a radargram and " +
              "needs raising (in nginx, client_max_body_size)",
            "Retrying, re-exporting or shrinking the file will not help.",
          ]
        : status === 502 || status === 503 || status === 504
          ? [
              "could not reach Ridal itself",
              "Ridal is not answering the proxy. It may be stopped or " +
                "restarting, or the address the proxy forwards to may be wrong",
              "This one may be temporary, so it is worth trying again in a " +
                "minute. If it keeps happening, it needs fixing on the server.",
            ]
          : [
              `refused it (HTTP ${status})`,
              "it is rejecting requests before they reach Ridal",
              "Trying again is unlikely to help until that is changed.",
            ];
    return (
      "This is a problem with how this Ridal server is set up, not with " +
      `anything you did. The web server in front of Ridal ${what}, so your ` +
      "request never reached Ridal.\n\n" +
      "Please pass this on to whoever administers this Ridal server: " +
      `${fix}.\n\n${next}`
    );
  },

  /** Fetch JSON, turning a non-2xx response into a rejection carrying
   * the server's own message.
   *
   * Every API route answers failures with the same envelope (#120):
   * `{"error": {"code", "message"}}`. A bare `fetch(...).then(r =>
   * r.json())` throws that away -- a 500 parses as JSON perfectly well,
   * so the caller silently proceeds with an object that has no `track`
   * or `entries` field and fails later, somewhere unrelated. This
   * surfaces the message the server already took the trouble to write.
   *
   * The `code` is attached to the Error so a caller can branch on it
   * without string-matching the human-readable message. */
  async fetchJson(url, options) {
    let response;
    try {
      response = await fetch(url, options);
    } catch (networkError) {
      // fetch() rejects only on network-level failure, where there is no
      // response and therefore no envelope to read.
      throw new Error(`network request failed (${networkError.message})`);
    }

    // 204/205 (a delete, a save that returns nothing) have no body, and
    // parsing one would throw on a request that succeeded.
    if (response.ok && (response.status === 204 || response.status === 205)) {
      return null;
    }

    let body = null;
    try {
      const text = await response.text();
      if (response.ok && text === '') {
        return null;
      }
      body = JSON.parse(text);
    } catch {
      // A non-JSON body is itself the problem when the status is bad;
      // when the status is fine it means the route broke its contract.
      if (!response.ok) {
        // Ridal always answers a failure with an envelope, so a bad status
        // that did not parse as JSON was written by something in front of
        // it rather than by a route here (#248).
        const error = new Error(RIDAL.upstreamMessage(response.status));
        error.code = 'upstream';
        error.status = response.status;
        throw error;
      }
      throw new Error('response was not valid JSON');
    }

    if (!response.ok) {
      const envelope = body && body.error;
      const error = new Error(
        (envelope && envelope.message) || `HTTP ${response.status}`,
      );
      error.code = (envelope && envelope.code) || null;
      error.status = response.status;
      throw error;
    }
    return body;
  },

  /** Show `message` over the element with id `hostId`, as a dismissible
   * overlay.
   *
   * Failures used to be invisible: a failed `/track` left a blank map
   * that reads as "no data here" rather than "the request failed". The
   * overlay sits on the element that would otherwise be mysteriously
   * empty, so the explanation is where the user is already looking. */
  reportError(hostId, message) {
    const host = document.getElementById(hostId);
    if (!host) {
      console.error(message);
      return;
    }
    // The host is usually a Leaflet container, which is positioned;
    // guard the case where it is not so the overlay cannot escape it.
    if (getComputedStyle(host).position === 'static') {
      host.style.position = 'relative';
    }
    const box = document.createElement('div');
    box.className = 'error-overlay';
    box.setAttribute('role', 'status');

    const text = document.createElement('span');
    text.textContent = message;

    const dismiss = document.createElement('button');
    dismiss.type = 'button';
    dismiss.className = 'error-overlay-dismiss';
    dismiss.textContent = '×';
    dismiss.setAttribute('aria-label', 'Dismiss');
    dismiss.addEventListener('click', () => box.remove());

    box.append(text, dismiss);
    host.appendChild(box);
  },

  /** Show `message` as a dismissible box inside `hostId`.
   *
   * The sibling of `reportError`, for hosts that are not maps. That one
   * positions itself absolutely over a container that would otherwise be
   * mysteriously empty; this one is an ordinary block that pushes the page
   * down, because the things it reports on -- a download that did not
   * happen -- have no empty container to sit over.
   *
   * `tone` is 'problem' or 'note': a download that failed, or one that
   * succeeded with a caveat worth reading. */
  reportProblem(hostId, message, tone) {
    const host = document.getElementById(hostId);
    if (!host) {
      console.error(message);
      return;
    }
    const box = document.createElement('div');
    box.className = 'warning page-problem';
    box.setAttribute('role', 'status');
    if (tone === 'note') box.classList.add('page-problem-note');

    const text = document.createElement('span');
    text.textContent = message;

    const dismiss = document.createElement('button');
    dismiss.type = 'button';
    dismiss.className = 'error-overlay-dismiss';
    dismiss.textContent = '×';
    dismiss.setAttribute('aria-label', 'Dismiss');
    dismiss.addEventListener('click', () => box.remove());

    box.append(text, dismiss);
    host.replaceChildren(box);
  },

  /** Download `url`, reporting a failure into `hostId` instead of
   * navigating to it.
   *
   * `window.location.href = url` is the obvious way to start a download
   * and it has one bad failure mode: when the server refuses, the browser
   * leaves the page and renders the JSON error envelope as the document.
   * Asking for layer points of a radargram nobody has interpreted yet
   * threw away the viewer and replaced it with `{"error":{...}}`, which
   * is a poor way to learn something as ordinary as "there are no picks
   * here".
   *
   * Fetching instead keeps the page, so the refusal can be shown where
   * the user already is -- and lets the `Warning` header be read, which a
   * navigation silently discarded. The server sets it on a merged export
   * that omitted radargrams nobody has picked yet, and "this file looks
   * complete and is not" is exactly the thing worth surfacing.
   *
   * Deliberately not used for the radargram NetCDF: those reach 145 MB
   * and are streamed by the server precisely so nothing has to hold them
   * whole, which a blob here would undo. That download has no failure
   * mode a person can act on anyway -- the permission cases are gone from
   * the menu before they can be clicked. */
  async download(url, hostId) {
    let response;
    try {
      response = await fetch(url);
    } catch (networkError) {
      RIDAL.reportProblem(
        hostId,
        `Could not reach the server: ${networkError.message}`,
      );
      return;
    }

    if (!response.ok) {
      let message = `The download failed (${response.status}).`;
      try {
        const body = await response.json();
        if (body && body.error && body.error.message) message = body.error.message;
      } catch {
        // A non-JSON body from a failing download is not worth reporting
        // over the status code it came with.
      }
      RIDAL.reportProblem(hostId, message);
      return;
    }

    const blob = await response.blob();
    const href = URL.createObjectURL(blob);
    const anchor = document.createElement('a');
    anchor.href = href;
    anchor.download = RIDAL.filenameFrom(response.headers.get('content-disposition'));
    document.body.appendChild(anchor);
    anchor.click();
    anchor.remove();
    // Next tick: revoking synchronously cancels the download in Safari.
    setTimeout(() => URL.revokeObjectURL(href), 0);

    const caveat = response.headers.get('warning');
    if (caveat) {
      // Said to have downloaded, because the box otherwise reads as a
      // failure: the caveat alone gives no clue that a file just arrived.
      RIDAL.reportProblem(
        hostId,
        `Downloaded. ${RIDAL.warningText(caveat)}`,
        'note',
      );
    }
  },

  /** The filename a `Content-Disposition` asks for, or '' to let the
   * browser derive one from the URL.
   *
   * Every one Ridal sends is built from validated slugs, so this does not
   * try to handle the quoting and encoding the header allows in general. */
  filenameFrom(disposition) {
    const match = /filename="([^"]*)"/.exec(disposition || '');
    return match ? match[1] : '';
  },

  /** The human part of an HTTP `Warning` header, as a sentence.
   *
   * Ridal sends `199 ridal "<text>"`; the code and agent are ceremony the
   * reader does not need. The capital is applied here rather than at the
   * source because one of these texts is shared with the CLI, which
   * prints it mid-sentence after a prefix of its own. */
  warningText(header) {
    const match = /^\s*\d{3}\s+\S+\s+"(.*)"\s*$/.exec(header);
    const text = match ? match[1] : header;
    return text.charAt(0).toUpperCase() + text.slice(1);
  },

  /** The recording a raw file belongs to: its name without the extension,
   * where `ridal coords`' `<name>.coords.csv` belongs to `<name>` (#13),
   * and so does a sidecar, `<name>.ridal.toml` (#527), as
   * `formats::resolve_input` reads them. A SkyHub `<stamp>-position.csv`
   * belongs to its `<stamp>-gpr.sgy` (#561). */
  recordingStem(name) {
    for (const suffix of [/\.coords\.csv$/i, /\.ridal\.toml$/i]) {
      if (suffix.test(name)) return name.replace(suffix, '');
    }
    const skyhub = /^(.+)-position\.csv$/i.exec(name);
    if (skyhub) return `${skyhub[1]}-gpr`;
    const dot = name.lastIndexOf('.');
    return dot > 0 ? name.slice(0, dot) : name;
  },

  /** Whether a raw file is left out rather than uploaded: a SkyHub
   * `-system.log`, which Ridal does not read and which SkyHub also writes
   * for sessions without a recording. */
  ignoredRawFile(name) {
    return /-system\.log$/i.test(name);
  },

  /** The recordings a file shared between several belongs to, or `null`
   * for a file of one: the `<stem>.txt` of a SkyHub recording cut into
   * parts holds the positions of every part `<stem>_NNN.sgy`, so it is a
   * file of each recording whose stem `belongsTo` accepts (#561). */
  sharedBy(name) {
    const txt = /^(.+)\.txt$/i.exec(name);
    if (!txt) return null;
    const base = txt[1].toLowerCase();
    return (stem) => {
      const part = /^(.+)_\d+$/.exec(stem);
      return part !== null && part[1].toLowerCase() === base;
    };
  },

  /** The stored files a source names for one recording: all of them, but
   * the recording's own positions file when a `.coords.csv` replaces it,
   * since a source names only what a radargram is made from. */
  sourceFiles(stored) {
    if (!stored.some((f) => /\.coords\.csv$/i.test(f.name))) return stored;
    return stored.filter((f) => !/(\.(cor|gp2|dzg|txt)|-position\.csv)$/i.test(f.name));
  },

  /** Derive an id from a display name, the way Ridal derives one from a
   * filename.
   *
   * The client-side twin of `sanitize_to_slug` in `src/identity.rs`, and
   * deliberately the same rules: lowercase, accented Latin letters
   * transliterated (Drønbreen -> dronbreen, München -> munchen), runs of
   * anything else collapsed to `-`, separators trimmed off both ends. An
   * all-punctuation name gives `""`, which the caller must treat as "no id
   * could be derived" rather than as an id.
   *
   * Here rather than on the server because it is shown while typing: the
   * settings page puts the derived id in the id box's placeholder, so what
   * gets stored is what was on screen. `no_two_scripts_on_a_page_declare_
   * the_same_global` in assets.rs keeps this from colliding with anything. */
  slugify(name) {
    const latin = {
      "ø": "o", "æ": "ae", "å": "aa", "ä": "a", "ö": "o", "ü": "u",
      "ß": "ss", "é": "e", "è": "e", "ê": "e", "à": "a", "á": "a",
      "ô": "o", "ó": "o", "í": "i", "ñ": "n", "ç": "c",
    };
    let out = "";
    let lastWasSeparator = false;
    for (const character of String(name).toLowerCase()) {
      if (latin[character]) {
        out += latin[character];
        lastWasSeparator = false;
      } else if (/[a-z0-9_-]/.test(character)) {
        out += character;
        lastWasSeparator = character === "-" || character === "_";
      } else if (!lastWasSeparator) {
        out += "-";
        lastWasSeparator = true;
      }
    }
    return out.replace(/^[-_]+/, "").replace(/[-_]+$/, "");
  },

  /** `sanitizeIdentifier` is the one the group editor and the derived-item
   * editor share; exposed here so per-page scripts reach it the same way they
   * reach every other helper. */
  sanitizeIdentifier,

  /** Text as HTML, for the two places Leaflet insists on markup.
   *
   * Leaflet's attribution control writes its content with `innerHTML`, so a
   * credit line is a scripting primitive unless it is escaped -- and a
   * project's basemaps are editable by an `operator`, a role below `admin`.
   * Escaping here rather than refusing angle brackets server-side keeps
   * "Kartverket <kartverket.no>" a legal thing to write. */
  escapeHtml(text) {
    return String(text)
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;")
      .replace(/'/g, "&#39;");
  },

  /** One basemap's attribution, as the markup Leaflet wants.
   *
   * A link when the provider's terms ask for one -- OpenStreetMap's do --
   * built here from a scheme-checked URL rather than accepted as markup.
   * New tab, so reading the terms does not take someone out of the viewer
   * mid-pick. */
  attributionHtml(entry) {
    if (!entry.attribution) return "";
    const text = RIDAL.escapeHtml(entry.attribution);
    if (!entry.attribution_url) return text;
    const href = RIDAL.escapeHtml(entry.attribution_url);
    return `<a href="${href}" target="_blank" rel="noopener noreferrer">${text}</a>`;
  },

  /** Add this page's basemaps to `map` and return it.
   *
   * Every offered basemap becomes a layer, but only the active one is added:
   * the others exist so the control can switch to them, and adding them all
   * would have every map fetching every provider's tiles at once.
   *
   * The control appears only when there is something to switch between. A
   * project that never defined a basemap therefore looks exactly as it did
   * before #177, rather than growing a menu with one item in it. */
  basemap(map, hostId) {
    // A null-prototype dictionary, not `{}`: these keys are free-text
    // names, and a basemap called `__proto__` would hit the prototype
    // setter instead of becoming an entry -- the layer would simply not be
    // in the control, with nothing anywhere saying why.
    const layers = Object.create(null);
    const labels = new Set();
    let active = null;

    for (const entry of RIDAL.basemaps) {
      const layer = L.tileLayer(entry.url, {
        maxZoom: entry.max_zoom,
        tileSize: entry.tile_size,
        zoomOffset: entry.zoom_offset,
        // Leaflet's own default, restated: passing null would make `{s}`
        // resolve to nothing rather than to a host.
        subdomains: entry.subdomains || "abc",
        attribution: RIDAL.attributionHtml(entry),
        // The page's own policy (`same-origin`) sends tile servers no
        // Referer at all, and some refuse a request without one
        // (OpenStreetMap's). The origin alone is what they ask for, and
        // never a path: an invite link's token is in its path (#516).
        referrerPolicy: "strict-origin-when-cross-origin",
      });
      const label = RIDAL.uniqueLabel(labels, entry);
      layers[label] = layer;
      if (active === null || entry.id === RIDAL.activeBasemap) active = layer;
    }

    if (active) active.addTo(map);

    const overlays = RIDAL.overlayLayers(map, hostId);
    // The control appears when there is something to choose: a second
    // basemap, or any overlay. A project that defined neither looks exactly
    // as it did before #177, rather than growing a menu with one item.
    if (Object.keys(layers).length > 1 || Object.keys(overlays).length > 0) {
      L.control.layers(layers, overlays, { collapsed: true }).addTo(map);
    }
    return map;
  },

  /** This page's overlays, as layers keyed by the name to show in the
   * control (#177).
   *
   * Empty and lazy: each one is an `L.layerGroup` with nothing in it until
   * somebody switches it on, at which point the GeoJSON is fetched once and
   * its features are added. An overlay nobody looks at therefore costs a
   * page one empty object, which is what makes a project able to define
   * several without making every map slow.
   *
   * None of them is added to the map here -- overlays start off, because the
   * maps exist to show where the radargrams are and an overlay is context
   * around that. */
  overlayLayers(map, hostId) {
    const layers = Object.create(null);
    const labels = new Set();

    for (const overlay of RIDAL.overlays) {
      const group = L.layerGroup();
      let state = "empty";

      group.on("add", () => {
        if (state !== "empty") return;
        state = "loading";
        RIDAL.loadOverlay(overlay)
          .then((features) => {
            state = "loaded";
            features.addTo(group);
          })
          .catch((error) => {
            // Back to empty, so switching the overlay off and on again is a
            // retry rather than a silent no-op -- a CORS failure or a
            // moved file is exactly the kind of thing someone fixes and
            // tries again.
            state = "empty";
            RIDAL.reportError(
              hostId || map.getContainer().id,
              `Could not draw "${overlay.name}": ${error.message}`,
            );
          });
      });

      layers[RIDAL.uniqueLabel(labels, overlay)] = group;
    }
    return layers;
  },

  /** A layer-control label for `entry` that is escaped, unique, and taken.
   *
   * Two things at once, because both are about the same string:
   *
   * Leaflet writes a layer's name into the control with `innerHTML` (see
   * `_addItem` in the vendored build), so a project naming a basemap
   * `<img src=x onerror=...>` would run it on every map. The name is
   * escaped for the same reason the attribution is.
   *
   * And the control is keyed by that label, so two entries sharing one
   * would silently become one layer. Disambiguating with the id is not
   * enough on its own -- `A`/`one`, `A`/`two` and a third entry actually
   * named `A (two)` all collide -- so this keeps suffixing until the label
   * is genuinely unused, and records what it took. */
  uniqueLabel(taken, entry) {
    const name = RIDAL.escapeHtml(entry.name);
    let label = name;
    if (taken.has(label)) label = `${name} (${RIDAL.escapeHtml(entry.id)})`;
    let attempt = 2;
    while (taken.has(label)) {
      label = `${name} (${RIDAL.escapeHtml(entry.id)} ${attempt})`;
      attempt += 1;
    }
    taken.add(label);
    return label;
  },

  /** Fetch one overlay's GeoJSON and build its layer.
   *
   * Fetched by the browser rather than proxied by Ridal, which keeps an
   * HTTP client out of the binary and keeps the server from making requests
   * to addresses a project member typed. The cost is that a host which does
   * not allow cross-origin reads cannot be used, and that is said plainly
   * rather than left as an empty layer. */
  async loadOverlay(overlay) {
    let response;
    try {
      response = await fetch(overlay.url);
    } catch (networkError) {
      // A CORS refusal reaches script as an indistinguishable network
      // error, so the message has to name both possibilities rather than
      // guess. `${networkError.message}` is usually "Failed to fetch",
      // which on its own tells nobody anything.
      throw new Error(
        "the file could not be fetched. Either it is unreachable, or the " +
          "site hosting it does not allow this page to read it (CORS).",
      );
    }
    if (!response.ok) {
      throw new Error(`the file could not be fetched (HTTP ${response.status}).`);
    }

    let data;
    try {
      data = await response.json();
    } catch {
      throw new Error("the file is not valid JSON, so it is not GeoJSON.");
    }
    if (!data || typeof data !== "object" || !data.type) {
      throw new Error("the file is JSON but not GeoJSON: it has no `type`.");
    }

    const wrongCrs = RIDAL.nonWgs84Reason(data);
    if (wrongCrs) throw new Error(wrongCrs);

    return L.geoJSON(data, {
      style: () => ({ color: overlay.color, weight: 3, fillOpacity: 0.15 }),
      // Points as circle markers rather than Leaflet's default pin: the pin
      // needs an image asset and points here are usually stakes or samples,
      // which read better as small marks than as map pins.
      pointToLayer: (_feature, latlng) =>
        L.circleMarker(latlng, {
          radius: 5,
          color: overlay.color,
          weight: 2,
          fillColor: overlay.color,
          fillOpacity: 0.6,
        }),
      onEachFeature: (feature, layer) => {
        const content = RIDAL.overlayPopup(overlay, feature);
        if (content) layer.bindPopup(content);
      },
    });
  },

  /** Why this GeoJSON cannot be drawn as it is, or `null` if it can.
   *
   * Leaflet reads GeoJSON as RFC 7946 does: longitude and latitude in
   * WGS84. A projected file is not detected by Leaflet at all -- it draws
   * eastings as degrees and puts Svalbard somewhere past the date line,
   * with nothing on screen to say why. Ridal does not reproject (yet), so
   * the least confusing thing it can do is refuse and say what is wrong.
   *
   * Two checks, because a file can be wrong in two ways: it may *declare* a
   * CRS (the pre-2016 GeoJSON member, which RFC 7946 removed but exporters
   * still write), or it may simply carry coordinates no degree can hold. */
  nonWgs84Reason(data) {
    const convert =
      " Reproject it to WGS84 first, for example with " +
      "`ogr2ogr -t_srs EPSG:4326 wgs84.geojson yours.geojson`.";

    // Both forms the 2008 spec allowed: a named CRS, and a link to one.
    // An exporter that writes only the `href` would otherwise walk past
    // this check and be drawn as degrees.
    const properties = (data.crs && data.crs.properties) || {};
    const declared = properties.name || properties.href;
    if (declared && !/(CRS84|EPSG:*0*4326)/i.test(String(declared))) {
      return `the file declares the coordinate system ${declared}, and Ridal draws WGS84 only.${convert}`;
    }

    // Every coordinate, not just the first: a file can open with a
    // plausible point and carry a projected one further in, and "Ridal
    // draws WGS84 only" should be a property of the file rather than of
    // its first vertex. Stops at the first bad one, so a good file costs
    // one pass and a bad one usually much less.
    const outlier = RIDAL.firstCoordinateOutsideDegrees(data);
    if (outlier) {
      return (
        `it has coordinates that are not degrees -- ${outlier[0]}, ` +
        `${outlier[1]} -- so the file is in a projected coordinate ` +
        `system, and Ridal draws WGS84 only.${convert}`
      );
    }
    return null;
  },

  /** The first `[x, y]` in a GeoJSON object that no degree can hold, or
   * null if every coordinate could be WGS84.
   *
   * Walks the nested arrays a geometry can be rather than switching on
   * every geometry type, so a GeometryCollection inside a Feature inside a
   * FeatureCollection is handled without knowing those exist. */
  firstCoordinateOutsideDegrees(data) {
    const walk = (node) => {
      if (!node || typeof node !== "object") return null;
      if (Array.isArray(node)) {
        if (typeof node[0] === "number" && typeof node[1] === "number") {
          return Math.abs(node[0]) > 180 || Math.abs(node[1]) > 90
            ? [node[0], node[1]]
            : null;
        }
        for (const child of node) {
          const found = walk(child);
          if (found) return found;
        }
        return null;
      }
      for (const key of ["coordinates", "geometry", "geometries", "features"]) {
        if (node[key]) {
          const found = walk(node[key]);
          if (found) return found;
        }
      }
      return null;
    };
    return walk(data);
  },

  /** One overlay feature's popup, as DOM nodes, or null when there is
   * nothing to say about it.
   *
   * `name_field` names the property holding the feature's name -- the
   * generalisation of PFA_website's hardcoded `properties.Stake` -- and is
   * inserted as text, so a name containing markup is shown rather than run.
   *
   * `description_field` is deliberately the opposite: it is documented as
   * HTML, because a description that cannot carry a link or a table is not
   * much of a description. It is scrubbed first (see `cleanHtml`). The
   * scrub is defence in depth, not the guarantee -- the guarantee is that
   * an operator chose the URL. */
  overlayPopup(overlay, feature) {
    const properties = (feature && feature.properties) || {};
    const name = overlay.name_field ? properties[overlay.name_field] : null;
    const description = overlay.description_field
      ? properties[overlay.description_field]
      : null;
    if (
      (name === undefined || name === null || name === "") &&
      (description === undefined || description === null || description === "")
    ) {
      return null;
    }

    const box = document.createElement("div");
    box.className = "overlay-popup";
    if (name !== undefined && name !== null && name !== "") {
      const heading = document.createElement("strong");
      heading.textContent = String(name);
      box.appendChild(heading);
    }
    if (description !== undefined && description !== null && description !== "") {
      const body = document.createElement("div");
      body.className = "overlay-popup-body";
      body.append(...RIDAL.cleanHtml(String(description)));
      box.appendChild(body);
    }
    return box;
  },

  /** Parse `html` and return its nodes with the obvious ways to run
   * something removed.
   *
   * Parsed with `DOMParser` rather than assigned to `innerHTML`, so nothing
   * is ever live in this document while it is being inspected: a
   * `<img onerror>` in a detached parse does not fire. Then the elements
   * that execute (`script`, `iframe`, and friends), every `on*` handler and
   * every non-`http(s)` URL are dropped.
   *
   * An allowlist would be stricter, and a sanitiser library stricter still.
   * This is the proportionate version: the HTML comes from a file whose
   * address a project operator typed, which is a person who can already
   * change the project's settings. */
  cleanHtml(html) {
    const parsed = new DOMParser().parseFromString(html, "text/html");
    const forbidden = "script,style,iframe,object,embed,link,meta,base,form";
    parsed.body.querySelectorAll(forbidden).forEach((node) => node.remove());
    parsed.body.querySelectorAll("*").forEach((node) => {
      for (const attribute of [...node.attributes]) {
        const name = attribute.name.toLowerCase();
        const value = attribute.value.trim().toLowerCase();
        const isUrl = name === "href" || name === "src" || name === "xlink:href";
        if (
          name.startsWith("on") ||
          (isUrl && !/^(https?:|mailto:|#|\/|\.)/.test(value))
        ) {
          node.removeAttribute(attribute.name);
        }
      }
      if (node.tagName === "A") {
        // A link out of a popup opens beside the viewer rather than
        // replacing it, and does not hand the destination this page.
        node.setAttribute("target", "_blank");
        node.setAttribute("rel", "noopener noreferrer");
      }
    });
    return [...parsed.body.childNodes];
  },

  /** Latitude/longitude pairs for every vertex, per track segment. */
  trackToLatLngs(track) {
    return track.segments.map((seg) => seg.vertices.map((v) => [v.lat, v.lon]));
  },

  /** One track's popup content: a link wrapping both the label and a
   * lazy-loaded overview thumbnail, so clicking the image navigates just
   * like clicking the label does -- matching PFA_website's
   * overview_map.js, but with the image inside the anchor rather than
   * beside it. The near-opaque popup background that makes this legible
   * over arbitrary basemap imagery comes from app.css's
   * .leaflet-popup-content-wrapper rule, not from anything here. */
  /** A track popup: the radargram's label, a thumbnail, and a link to it.
   *
   * `profile` applies to *both* -- the link, so arriving at the radargram
   * keeps the profile being browsed in, and the thumbnail, which is a
   * render and otherwise comes back in the default profile regardless of
   * what the rest of the page is showing.
   *
   * Callers should pass this to `bindPopup` as a function rather than a
   * string, so the profile is read when the popup opens. The viewer's
   * profile can change without a page reload, and a popup built at load
   * time would keep showing the profile that was active then. */
  /** Build an API path with every segment percent-encoded.
   *
   * The values that reach these today are server-rendered slugs --
   * validated `RadargramId`, `GroupId`, `UserId`, and a profile name from
   * a select whose options the server wrote. So this is not closing a
   * live hole. It is that an un-encoded URL segment is a latent bug
   * rather than a safe assumption: one containing a slash, `?` or `#`
   * silently addresses a different resource than intended, and the next
   * value routed through here may not come from the server.
   *
   * Encoding at construction means no caller has to know where its value
   * came from, which is the only version of this that stays true.
   */
  apiPath(...segments) {
    return `${RIDAL.apiBase}/${segments.map((s) => encodeURIComponent(s)).join("/")}`;
  },

  /** The same for a site-level endpoint (accounts, auth). Separate from
   * [`apiPath`] because a site's project data lives under a key while its
   * accounts and login do not (#214). */
  siteApiPath(...segments) {
    return `${RIDAL.siteApiBase}/${segments.map((s) => encodeURIComponent(s)).join("/")}`;
  },

  /** A project page path, for the links that used to be spelled out
   * (the old root /view/{id}, /layers and /settings). Segments are encoded
   * like [`apiPath`]'s. */
  pagePath(...segments) {
    const suffix = segments.map((s) => encodeURIComponent(s)).join("/");
    return suffix ? `${RIDAL.pageBase}/${suffix}` : `${RIDAL.pageBase}/`;
  },

  /** Who is processing a radargram, as `GET /processing/activity` says,
   * in a sentence (#382). */
  describeActivity(a) {
    if (a.kind === "draft") {
      return a.mine ? "Your draft of it is being processed" : `${a.by} is processing this`;
    }
    const whose = a.mine ? "you" : a.by;
    return a.waiting
      ? `Waiting in a batch ${whose} started`
      : `Being processed by a batch ${whose} started`;
  },

  /** A byte count as something a person reads. `null`/`undefined` is an
   * ellipsis rather than "NaN B". */
  formatBytes(bytes) {
    if (bytes === null || bytes === undefined) return "\u2026";
    const units = ["B", "KiB", "MiB", "GiB", "TiB"];
    let value = Number(bytes);
    let unit = 0;
    while (value >= 1024 && unit < units.length - 1) {
      value /= 1024;
      unit += 1;
    }
    const digits = unit === 0 ? 0 : value >= 100 ? 0 : value >= 10 ? 1 : 2;
    return `${value.toFixed(digits)} ${units[unit]}`;
  },

  /** POST one file with upload progress and cancellation (#175).
   *
   * `fetch` cannot observe request-body progress, so this uses XHR. Returns
   * `{ promise, abort }`: `promise` resolves with `{ status, ok, json }`,
   * leaving the caller's existing status and error-envelope handling
   * unchanged, and rejects on a transport failure or after `abort()`.
   * `onProgress(loaded, total)` is called as bytes go out. */
  postFile(url, file, onProgress) {
    const xhr = new XMLHttpRequest();
    const promise = new Promise((resolve, reject) => {
      xhr.open("POST", url);
      xhr.setRequestHeader("Content-Type", "application/octet-stream");
      xhr.upload.addEventListener("progress", (event) => {
        if (event.lengthComputable && onProgress) {
          onProgress(event.loaded, event.total);
        }
      });
      xhr.addEventListener("load", () => {
        let json = null;
        try {
          json = JSON.parse(xhr.responseText);
        } catch (error) {
          json = null;
        }
        resolve({
          status: xhr.status,
          ok: xhr.status >= 200 && xhr.status < 300,
          json,
        });
      });
      xhr.addEventListener("error", () => reject(new Error("network error")));
      xhr.addEventListener("abort", () => reject(new Error("upload cancelled")));
      xhr.send(file);
    });
    return { promise, abort: () => xhr.abort() };
  },

  /** Send one file to `url` as `postFile` does, and in chunks when it is
   * large (#396). The same `{ promise, abort }`, resolving with
   * `{ status, ok, json }`.
   *
   * A file over 64 MiB goes to `/uploads` 32 MiB at a time, and the
   * finished upload is then named to `url` as `?upload=` in place of a
   * body. A chunk that fails is retried from where the server got to,
   * after a wait, a few times in a row. The upload's id is kept in
   * `localStorage` under the file's name, size and modification time, so
   * the same file chosen again after a reload, or after giving up, goes on
   * from there. `abort()` deletes the upload. */
  uploadFile(url, file, onProgress) {
    const CHUNKED_ABOVE = 64 * 1024 * 1024;
    // Under the 100 MB a proxy such as Cloudflare lets through in one
    // request, and the server's 64 MiB.
    const CHUNK = 32 * 1024 * 1024;
    const WAITS = [1000, 2000, 5000, 10000, 30000];
    // Refusals that mean "ask how far the upload got and go on".
    const RESUMABLE = new Set([
      "offset_mismatch",
      "range_mismatch",
      "upload_interrupted",
      "upload_busy",
    ]);
    if (file.size <= CHUNKED_ABOVE) return RIDAL.postFile(url, file, onProgress);

    // Under the project's API path, so that two projects on a site do not
    // share an id.
    const key = `ridal-upload:${RIDAL.apiPath("uploads")}:${file.name}:${file.size}:${file.lastModified}`;
    const remembered = () => {
      try {
        return localStorage.getItem(key);
      } catch (error) {
        return null;
      }
    };
    const remember = (id) => {
      try {
        if (id) localStorage.setItem(key, id);
        else localStorage.removeItem(key);
      } catch (error) {
        // Resuming after a reload is a convenience; without storage the
        // upload still resumes within the page.
      }
    };

    let xhr = null;
    let cancelled = false;
    let id = null;
    // One request, answered as `postFile` answers.
    const send = (method, target, body, headers = {}, progress = null) =>
      new Promise((resolve, reject) => {
        if (cancelled) {
          reject(new Error("upload cancelled"));
          return;
        }
        xhr = new XMLHttpRequest();
        xhr.open(method, target);
        for (const [name, value] of Object.entries(headers)) {
          xhr.setRequestHeader(name, value);
        }
        if (progress) {
          xhr.upload.addEventListener("progress", (event) => progress(event.loaded));
        }
        xhr.addEventListener("load", () => {
          let json = null;
          try {
            json = JSON.parse(xhr.responseText);
          } catch (error) {
            json = null;
          }
          resolve({ status: xhr.status, ok: xhr.status >= 200 && xhr.status < 300, json });
        });
        xhr.addEventListener("error", () => reject(new Error("network error")));
        xhr.addEventListener("abort", () => reject(new Error("upload cancelled")));
        xhr.send(body);
      });
    const discard = () => {
      if (id) fetch(RIDAL.apiPath("uploads", id), { method: "DELETE" }).catch(() => {});
      remember(null);
    };

    const run = async () => {
      let offset = 0;
      const known = remembered();
      if (known) {
        const status = await send("GET", RIDAL.apiPath("uploads", known), null);
        if (status.ok && status.json?.size === file.size) {
          id = known;
          offset = status.json.offset;
          onProgress?.(offset, file.size);
        }
      }
      if (!id) {
        const started = await send(
          "POST",
          RIDAL.apiPath("uploads"),
          JSON.stringify({ name: file.name, size: file.size }),
          { "Content-Type": "application/json" },
        );
        if (!started.ok) return started;
        id = started.json.id;
        remember(id);
      }
      const upload = RIDAL.apiPath("uploads", id);
      let failures = 0;
      while (offset < file.size) {
        const start = offset;
        const end = Math.min(start + CHUNK, file.size);
        let response = null;
        try {
          response = await send(
            "PUT",
            upload,
            file.slice(start, end),
            {
              "Content-Type": "application/octet-stream",
              "Content-Range": `bytes ${start}-${end - 1}/${file.size}`,
            },
            (loaded) => onProgress?.(start + loaded, file.size),
          );
        } catch (error) {
          if (cancelled) throw error;
        }
        if (response?.ok) {
          offset = end;
          failures = 0;
          continue;
        }
        const resumable = response === null
          || response.status >= 500
          || RESUMABLE.has(response.json?.error?.code);
        if (!resumable) {
          // Refused for good, such as a full project: the space it holds
          // is given back now rather than in a day.
          discard();
          return response;
        }
        if (failures === WAITS.length) {
          // Kept, so that choosing the file again goes on from here.
          if (response) return response;
          throw new Error("network error");
        }
        await new Promise((resolve) => setTimeout(resolve, WAITS[failures]));
        failures += 1;
        try {
          const status = await send("GET", upload, null);
          if (status.ok) offset = status.json.offset;
          else if (status.status === 404) {
            remember(null);
            return status;
          }
        } catch (error) {
          if (cancelled) throw error;
        }
      }
      const separator = url.includes("?") ? "&" : "?";
      const used = await send("POST", `${url}${separator}upload=${encodeURIComponent(id)}`, null);
      // Used whatever the answer, as a body would be.
      remember(null);
      return used;
    };
    return {
      // Cancelled while the upload was being started, it is deleted once
      // its id is known.
      promise: run().catch((error) => {
        if (cancelled) discard();
        throw error;
      }),
      abort: () => {
        cancelled = true;
        xhr?.abort();
        discard();
      },
    };
  },

  /** Build a track popup as DOM nodes rather than an HTML string.
   *
   * Leaflet assigns a string popup with `innerHTML` and appends an element
   * with `appendChild` (see `_updateContent` in the vendored build), so
   * returning a node means nothing here is ever parsed as HTML. That
   * removes the escaping question rather than answering it: `label` is
   * free text from a radargram's metadata, and the profile comes from a
   * <select> whose value a scanner cannot prove is constrained.
   *
   * Callers should pass this to `bindPopup` as a function rather than a
   * string, so the profile is read when the popup opens. The viewer's
   * profile can change without a page reload, and a popup built at load
   * time would keep showing the profile that was active then. */
  popupContent(radargramId, label, profile, overview = profile) {
    const query = profile ? `?profile=${encodeURIComponent(profile)}` : "";

    const link = document.createElement("a");
    link.className = "popup-link";
    link.href = `${RIDAL.pagePath("view", radargramId)}${query}`;
    // A text node: markup in a display name is shown, never run.
    link.appendChild(document.createTextNode(label));

    const thumb = document.createElement("img");
    thumb.className = "popup-thumb";
    const drawn = overview ? `?profile=${encodeURIComponent(overview)}` : "";
    thumb.src = `${RIDAL.apiPath("datasets", radargramId, "views", "standard", "overview")}${drawn}`;
    thumb.loading = "lazy";
    thumb.alt = "";
    link.appendChild(thumb);

    return link;
  },

  /** Wire up a track's hover/popup highlighting, and -- if `card` is
   * given -- two-way highlighting with its catalog card: hovering either
   * the track or the card highlights both, and the track's own popup
   * being open counts as "highlighted" too (PFA_website's
   * popupopen/popupclose pattern), so the two highlight sources agree
   * rather than fighting over the layer's weight when one ends before
   * the other. `layers` is an array because one track can be several
   * polyline segments. */
  /** How wide, in pixels, the invisible strip along a line that accepts a
   * tap or hover.
   *
   * A Leaflet polyline is only interactive within its own stroke, so a 3px
   * track has a 3px target -- unusable with a finger and fiddly with a
   * mouse. Every interactive line therefore gets a transparent companion of
   * this width. Roughly a fingertip on touch, a comfortable aim otherwise. */
  hitWidth: window.matchMedia("(pointer: coarse)").matches ? 34 : 14,

  /** A transparent, interactive companion for `latlngs`.
   *
   * Add it *before* the visible line so the visible one draws on top, and
   * put every handler on this rather than on the line it shadows -- a
   * visible line left interactive would swallow events aimed at the easier
   * target. */
  hitLine(latlngs, pane) {
    return L.polyline(latlngs, {
      className: "hit-line",
      weight: RIDAL.hitWidth,
      opacity: 0,
      interactive: true,
      // The picker passes its own line pane so the wide tap target shares the
      // same z-order as the line it shadows; everywhere else keeps the
      // default. See `viewer.js`'s pane setup (#209).
      pane: pane || "overlayPane",
    });
  },

  /** Two-way hover/popup highlighting for a set of track lines.
   *
   * Takes `{ visible, hit }` pairs: events come from the wide companion,
   * while the weight change is applied to the line that can actually be
   * seen.
   *
   * `selectedStyle`, if given, is applied to the visible lines while the
   * popup is open, so a clicked track is told apart from a hovered one. The
   * lines' own values for those keys come back when it closes. */
  bindTrackHighlight(pairs, card, baseWeight, focusWeight, selectedStyle = null) {
    let hovered = false;
    let popupOpen = false;
    const ownStyles = selectedStyle
      ? pairs.map(({ visible }) =>
          Object.fromEntries(
            Object.keys(selectedStyle).map((key) => [key, visible.options[key]]),
          ),
        )
      : null;
    const apply = () => {
      const on = hovered || popupOpen;
      pairs.forEach(({ visible, hit }, i) => {
        visible.setStyle({ weight: on ? focusWeight : baseWeight });
        if (selectedStyle) {
          visible.setStyle(popupOpen ? selectedStyle : ownStyles[i]);
        }
        if (on) {
          // Order matters: the companion first, so the visible line still
          // ends up above it.
          hit.bringToFront();
          visible.bringToFront();
        }
      });
      if (card) card.classList.toggle("is-hovered", on);
    };
    pairs.forEach(({ hit }) => {
      const layer = hit;
      layer.on("mouseover", () => { hovered = true; apply(); });
      layer.on("mouseout", () => { hovered = false; apply(); });
      layer.on("popupopen", () => { popupOpen = true; apply(); });
      layer.on("popupclose", () => { popupOpen = false; apply(); });
    });
    if (card) {
      card.addEventListener("mouseenter", () => { hovered = true; apply(); });
      card.addEventListener("mouseleave", () => { hovered = false; apply(); });
    }
  },

  /** The derived-item editor, shared by the viewer and the /layers page.
   *
   * One form, which is a dialog in the viewer (`open`) and a part of the page
   * on /layers (`mount`). Two editors that drift apart is a worse outcome
   * than one that is slightly awkward in both places.
   *
   * The one thing that cannot be shared is the live preview, which needs a
   * radargram: the caller passes `preview`, and when it is absent the hint
   * simply describes what the item is rather than promising a preview.
   *
   * `open({ item, items, unusable, canRelease, preview, onSaved, onClose })`
   * where `item` is an existing item or `null`, `items` is every item the
   * caller can see (the save is a full PUT of that set), and `preview` is
   * `async (expression, unit) => ({ kind, unit })` or `null`.
   *
   * `audience` is a permission control, not a display option: the release
   * checkbox is shown only to a caller who may set it, and labelled as
   * publishing other contributors' work. `put_derived` requires `Role::Admin`
   * for it, and that server check is the real gate; a 403 it returns is shown
   * verbatim rather than folded into a generic failure.
   */
  derivedEditor: (function () {
    // Must match `interp::derive`'s registered functions, or the highlighter
    // colours a name the evaluator does not know. Shared with
    // `sanitizeIdentifier` so both agree on what needs a `_layer` suffix.
    const BUILTINS = IDENTIFIER_BUILTINS;
    const REDUCERS = IDENTIFIER_REDUCERS;
    const KEYWORDS = IDENTIFIER_KEYWORDS;
    // What the colour picker shows for an item that has none of its own.
    // Mirrors the `value` in the markup below rather than interpolating into
    // it: that block is deliberately static so it is trivial to audit, and
    // `open` assigns the picker on every open anyway.
    const NEW_ITEM_COLOR = "#ffcc00";
    const HEX_COLOR = /^#[0-9a-fA-F]{6}$/;
    const UNITS = [
      ["meters", "metres"],
      ["nanoseconds", "nanoseconds"],
      ["samples", "samples"],
      ["dimensionless", "dimensionless"],
    ];

    let dialog = null;
    let fields = null;
    let options = null;
    let editingId = null;
    let originalAudience = "own_picks";
    let originalScope = "project";
    let previewTimer = null;
    // Bumped whenever a preview must no longer be trusted (a save started or
    // failed), so a slower in-flight preview cannot overwrite a save error.
    let previewGeneration = 0;

    /* The form itself, in the dialog or in a panel of the page. Static markup
     * only; every value that comes from a document is set through
     * `.value`/`.textContent` below, never interpolated here. */
    function buildForm(host) {
      host.innerHTML = `
      <div class="derived-form">
        <p class="ui-hint" id="derived-editor-hint"></p>
        <label class="ui-field"><span class="ui-label">Name</span>
          <input id="derived-name" type="text" autocomplete="off"></label>
        <label class="ui-field"><span class="ui-label">ID</span>
          <input id="derived-id" type="text" autocomplete="off" spellcheck="false"></label>
        <div class="derived-form__wide">
          <label class="ui-label" for="derived-expression">Expression</label>
          <div class="editor-input">
            <pre id="derived-highlight" aria-hidden="true"></pre>
            <textarea id="derived-expression" rows="4" spellcheck="false"
                      list="derived-suggestions" autocomplete="off"></textarea>
            <datalist id="derived-suggestions"></datalist>
          </div>
          <p class="editor-status" id="derived-status" role="status" aria-live="polite"></p>
          <p class="ui-hint">
            <span class="tok-reduce">Highlighted functions</span> combine every
            contributor into one number; the rest work on each contributor
            separately. <a href="${RIDAL.docsBase}reference/expressions.html"
               target="_blank" rel="noopener">All functions</a>
          </p>
          <p class="ui-message ui-message--warning" id="derived-unusable" hidden></p>
        </div>
        <label class="ui-field"><span class="ui-label">Unit</span>
          <select id="derived-unit">${UNITS.map(
            ([value, label]) => `<option value="${value}">${label}</option>`,
          ).join("")}</select></label>
        <div class="ui-field">
          <span class="ui-label">Colour</span>
          <span class="derived-form__color">
            <input id="derived-color-picker" type="color" value="#ffcc00" aria-label="Colour">
            <input id="derived-color" type="text" placeholder="#rrggbb" autocomplete="off" aria-label="Colour as #rrggbb">
          </span>
          <label class="ui-check"><input id="derived-no-color" type="checkbox"> No colour</label>
        </div>
        <div class="derived-form__wide">
          <label class="ui-check"><input id="derived-listed" type="checkbox" checked> Show in the viewer's layer list</label>
          <label class="ui-check"><input id="derived-show" type="checkbox"> Draw it when the viewer opens</label>
          <label class="ui-check"><input id="derived-range" type="checkbox"> Fill the space to another item</label>
        </div>
        <fieldset class="derived-form__wide derived-form" id="derived-range-fields">
          <label class="ui-field"><span class="ui-label">Fill to</span>
            <select id="derived-range-target"></select></label>
          <label class="ui-field"><span class="ui-label">Opacity</span>
            <input id="derived-range-opacity" type="number" min="0" max="1" step="0.05" value="0.25"></label>
          <div class="ui-field">
            <span class="ui-label">Fill colour</span>
            <span class="derived-form__color">
              <input id="derived-range-picker" type="color" value="#888888" aria-label="Fill colour">
              <input id="derived-range-color" type="text" placeholder="as the line" autocomplete="off" aria-label="Fill colour as #rrggbb">
            </span>
          </div>
        </fieldset>
        <label class="ui-check derived-form__wide" id="derived-audience-row" hidden>
          <input id="derived-release" type="checkbox">
          <span>Visible to everyone (publishes every contributor's picks in aggregate)</span>
        </label>
      </div>`;
      fields = {
        hint: host.querySelector("#derived-editor-hint"),
        name: host.querySelector("#derived-name"),
        id: host.querySelector("#derived-id"),
        unit: host.querySelector("#derived-unit"),
        show: host.querySelector("#derived-show"),
        listed: host.querySelector("#derived-listed"),
        expression: host.querySelector("#derived-expression"),
        highlight: host.querySelector("#derived-highlight"),
        status: host.querySelector("#derived-status"),
        unusable: host.querySelector("#derived-unusable"),
        suggestions: host.querySelector("#derived-suggestions"),
        color: host.querySelector("#derived-color"),
        colorPicker: host.querySelector("#derived-color-picker"),
        noColor: host.querySelector("#derived-no-color"),
        range: host.querySelector("#derived-range"),
        rangeFields: host.querySelector("#derived-range-fields"),
        rangeTarget: host.querySelector("#derived-range-target"),
        rangeColor: host.querySelector("#derived-range-color"),
        rangePicker: host.querySelector("#derived-range-picker"),
        rangeOpacity: host.querySelector("#derived-range-opacity"),
        audienceRow: host.querySelector("#derived-audience-row"),
        release: host.querySelector("#derived-release"),
      };

      fields.name.addEventListener("input", () => {
        if (!editingId) fields.id.value = RIDAL.sanitizeIdentifier(fields.name.value);
      });
      fields.color.addEventListener("input", () => {
        if (HEX_COLOR.test(fields.color.value.trim())) {
          fields.colorPicker.value = fields.color.value.trim();
        }
      });
      fields.colorPicker.addEventListener("input", () => {
        fields.color.value = fields.colorPicker.value;
        fields.noColor.checked = false;
      });
      fields.rangePicker.addEventListener("input", () => {
        fields.rangeColor.value = fields.rangePicker.value;
      });
      fields.noColor.addEventListener("change", syncColorEnabled);
      fields.range.addEventListener("change", syncRangeEnabled);
      fields.expression.addEventListener("input", () => {
        syncHighlight();
        schedulePreview();
      });
      fields.expression.addEventListener("scroll", syncHighlight);
      fields.unit.addEventListener("change", schedulePreview);
    }

    function buildDialog() {
      dialog = document.createElement("dialog");
      dialog.id = "derived-editor";
      dialog.className = "ui-dialog ui-dialog--small";
      dialog.setAttribute("aria-labelledby", "derived-editor-title");
      dialog.innerHTML = `
        <div class="ui-dialog__head"><h2 id="derived-editor-title"></h2></div>
        <div class="ui-dialog__body"></div>
        <div class="ui-dialog__foot">
          <span class="ui-push"></span>
          <button id="derived-cancel" class="ui-button" type="button">Cancel</button>
          <button id="derived-save" class="ui-button ui-button--main" type="button">Save</button>
        </div>`;
      document.body.appendChild(dialog);
      buildForm(dialog.querySelector(".ui-dialog__body"));
      dialog.querySelector("#derived-save").addEventListener("click", save);
      dialog.querySelector("#derived-cancel").addEventListener("click", close);
      // Native Escape close; make sure the preview line goes with it.
      dialog.addEventListener("close", clearPreview);
    }

    /* Enable or disable the colour inputs to match the "No colour" box.
     *
     * Wired to the checkbox, not only called when the dialog opens: an item
     * with no colour opens with the box checked and both inputs disabled, so
     * without a listener here unchecking it left them greyed out for the rest
     * of the dialog's life and the item could never be given a colour at all.
     *
     * Seeding the text field from the picker when it is empty is the other
     * half of that: `save` reads the *text* field, so unchecking the box and
     * pressing Save without touching the picker would otherwise write no
     * colour back while the picker sat there showing one.
     */
    function syncColorEnabled() {
      const on = !fields.noColor.checked;
      fields.color.disabled = !on;
      fields.colorPicker.disabled = !on;
      if (on && fields.color.value.trim() === "") {
        fields.color.value = fields.colorPicker.value;
      }
    }

    function syncRangeEnabled() {
      const on = fields.range.checked;
      fields.rangeFields.hidden = !on;
      fields.rangeTarget.disabled = !on;
      fields.rangeColor.disabled = !on;
      fields.rangePicker.disabled = !on;
      fields.rangeOpacity.disabled = !on;
    }

    function highlight(expression) {
      // A string is a username for only()/without() (#326). Unterminated
      // while it is being typed, so the closing quote is optional.
      const token = /("[^"]*"?)|([A-Za-z_][A-Za-z0-9_]*)|(\d+(?:\.\d+)?)|([+\-*/<>=!]+)|([()[\]{},])|(\s+)|(.)/g;
      let out = "";
      let match;
      while ((match = token.exec(expression)) !== null) {
        const [text, string, identifier, number, operator] = match;
        if (string) {
          out += `<span class="tok-string">${RIDAL.escapeHtml(string)}</span>`;
        } else if (identifier) {
          const kind = REDUCERS.includes(identifier)
            ? "tok-reduce"
            : BUILTINS.includes(identifier)
              ? "tok-builtin"
              : KEYWORDS.includes(identifier)
                ? "tok-keyword"
                : "tok-layer";
          out += `<span class="${kind}">${RIDAL.escapeHtml(identifier)}</span>`;
        } else if (number) {
          out += `<span class="tok-number">${RIDAL.escapeHtml(number)}</span>`;
        } else if (operator) {
          out += `<span class="tok-op">${RIDAL.escapeHtml(text)}</span>`;
        } else {
          out += RIDAL.escapeHtml(text);
        }
      }
      return out;
    }

    function syncHighlight() {
      fields.highlight.innerHTML = `${highlight(fields.expression.value)}\n`;
      fields.highlight.scrollTop = fields.expression.scrollTop;
      fields.highlight.scrollLeft = fields.expression.scrollLeft;
    }

    function clearPreview() {
      if (previewTimer) {
        clearTimeout(previewTimer);
        previewTimer = null;
      }
      // The caller's way to drop its preview line. Called here rather than in
      // `close` so an invalid expression clears it too, not just a close.
      if (options && options.onClose) options.onClose();
    }

    function schedulePreview() {
      if (previewTimer) clearTimeout(previewTimer);
      if (!options || !options.preview) return;
      const generation = ++previewGeneration;
      previewTimer = setTimeout(() => runPreview(generation), 300);
    }

    async function runPreview(generation) {
      if (!options || !options.preview) return;
      const expression = fields.expression.value.trim();
      if (!expression) {
        fields.status.textContent = "";
        fields.status.classList.remove("editor-error");
        if (options.onClose) options.onClose();
        return;
      }
      let body;
      try {
        body = await options.preview(expression, fields.unit.value);
      } catch (error) {
        // An invalid expression clears the previous preview rather than
        // leaving a stale line on screen pretending to be the current one.
        if (generation !== previewGeneration) return;
        clearPreview();
        fields.status.textContent = error.message;
        fields.status.classList.add("editor-error");
        return;
      }
      if (generation !== previewGeneration) return;
      fields.status.classList.remove("editor-error");
      const kindLabel = body.kind === "layer" ? "layer (a line)" : "attribute";
      // The contributor count answers "does this combine everyone?" where the
      // expression is being read (#241). A preview evaluated over no
      // contributors shows nothing rather than "over 0 contributors".
      const contributors =
        Number.isInteger(body.contributors) && body.contributors > 0
          ? ` · over ${body.contributors} ${
              body.contributors === 1 ? "contributor" : "contributors"
            }`
          : "";
      // A name in only()/without() that matches nobody is not an error, so
      // a typo is pointed out here instead (#326). The server sends these
      // only to a caller who sees everyone's picks.
      const unknown = Array.isArray(body.unknown_users) ? body.unknown_users : [];
      const unknownNote = unknown.length
        ? ` · no picks here from ${unknown.map((name) => `"${name}"`).join(", ")}`
        : "";
      // Picks that could not be carried onto this revision still count, at
      // the indices they were stored at (#434); the line under them is
      // drawn dashed, and this says the result leans on them.
      const stale = Array.isArray(body.not_carried) ? body.not_carried : [];
      const staleNote = stale.length
        ? ` · ${stale.join(", ")} used as stored, not carried to this revision`
        : "";
      fields.status.textContent = `${kindLabel} · ${body.unit || "no unit"}${contributors}${unknownNote}${staleNote}`;
    }

    function buildSuggestions() {
      const names = [
        ...(options.layerIds || []),
        ...options.items.map((item) => item.id),
        ...BUILTINS,
      ];
      fields.suggestions.replaceChildren(
        ...names.map((name) => {
          const option = document.createElement("option");
          option.value = name;
          return option;
        }),
      );
    }

    function buildTargets(current) {
      // `"layer"` is what `Kind` serialises to -- an item that is a line on
      // the radargram, as opposed to an `"attribute"`, which has no position
      // to fill toward. There has never been a `"position"`, so this filter
      // used to match nothing and the dropdown offered only `None`.
      const targets = options.items.filter(
        (item) => item.kind === "layer" && item.id !== editingId,
      );
      const choices = [["", "None"]].concat(
        targets.map((item) => [item.id, item.name || item.id]),
      );
      // A target the caller cannot see (or a non-position one) is not offered,
      // but an existing one is kept as an option so saving does not silently
      // drop the range.
      if (current && !choices.some(([value]) => value === current)) {
        choices.push([current, `${current} (current)`]);
      }
      fields.rangeTarget.replaceChildren(
        ...choices.map(([value, label]) => {
          const option = document.createElement("option");
          option.value = value;
          option.textContent = label;
          return option;
        }),
      );
    }

    /* Fill the form in. `isNew` is for an item that is not stored yet, whose
     * id still follows its name. */
    function fill(newOptions) {
      options = newOptions;
      const item = newOptions.item;
      editingId = item && !newOptions.isNew ? item.id : null;
      originalAudience = item ? item.audience : "own_picks";
      originalScope = item ? item.scope : "project";

      fields.hint.textContent = newOptions.preview
        ? "An expression over this project's layers and derived items, such as median(bed). It is previewed on the radargram as you type, without saving."
        : "An expression over this project's layers and derived items, such as median(bed). It is checked when you save. The viewer previews one while you write it.";
      fields.name.value = item ? item.name : "";
      fields.id.value = item ? item.id : "";
      // Ids are immutable (#206): shown but not editable when editing.
      fields.id.readOnly = Boolean(editingId);
      fields.unit.value = item ? item.unit : "meters";
      fields.show.checked = item ? Boolean(item.show) : false;
      fields.listed.checked = item ? item.listed !== false : true;
      fields.expression.value = item ? item.expression : "";
      fields.color.value = item && item.color ? item.color : "";
      fields.noColor.checked = !(item && item.color);
      // The dialog is built once and reused, so the picker keeps whatever
      // the last item left in it unless it is reset here. Left alone, the
      // swatch disagreed with the text field, and clicking it overwrote the
      // item's real colour with the previous item's.
      fields.colorPicker.value =
        item && item.color && HEX_COLOR.test(item.color)
          ? item.color
          : NEW_ITEM_COLOR;
      syncColorEnabled();
      const fill = item && item.fill_to ? item.fill_to : null;
      fields.range.checked = Boolean(fill);
      fields.rangeColor.value = fill && fill.color ? fill.color : "";
      fields.rangeOpacity.value = fill && fill.opacity != null ? fill.opacity : 0.25;
      buildTargets(fill ? fill.target : null);
      fields.rangeTarget.value = fill ? fill.target : "";
      syncRangeEnabled();
      fields.release.checked = originalAudience === "released";
      fields.audienceRow.hidden = !newOptions.canRelease;
      fields.unusable.hidden = !newOptions.unusable || newOptions.unusable.length === 0;
      fields.unusable.textContent =
        newOptions.unusable && newOptions.unusable.length
          ? `These layer ids cannot be used in an expression (a hyphen parses as a minus): ${newOptions.unusable.join(", ")}.`
          : "";
      previewGeneration++;
      fields.status.textContent = "";
      fields.status.classList.remove("editor-error");
      buildSuggestions();
      syncHighlight();
    }

    /* The form in `host`, a panel of the page, whose own Save stores what is
     * in it: `onChange` gets the item after every change. */
    function mount(host, newOptions) {
      if (!fields || !host.contains(fields.name)) {
        buildForm(host);
        const changed = () => options.onChange(editorItem());
        host.addEventListener("input", changed);
        host.addEventListener("change", changed);
      }
      fill(newOptions);
    }

    function open(newOptions) {
      if (!dialog) buildDialog();
      fill(newOptions);
      const item = newOptions.item;
      dialog.querySelector("#derived-editor-title").textContent = item
        ? `Edit '${item.name || item.id}'`
        : "New derived item";
      if (typeof dialog.showModal === "function") dialog.showModal();
      else dialog.setAttribute("open", "");
      if (newOptions.preview) schedulePreview();
    }

    function close() {
      if (!dialog) return;
      // The `close` event does the cleanup, so an Escape and this button take
      // exactly the same path.
      if (typeof dialog.close === "function") {
        dialog.close();
      } else {
        clearPreview();
        dialog.removeAttribute("open");
      }
    }

    function editorItem() {
      const name = fields.name.value.trim();
      const id = (fields.id.value.trim() || RIDAL.sanitizeIdentifier(name)).trim();
      const noColor = fields.noColor.checked;
      const color = noColor ? null : fields.color.value.trim() || null;
      const fill =
        fields.range.checked && fields.rangeTarget.value
          ? {
              target: fields.rangeTarget.value,
              color: fields.rangeColor.value.trim() || null,
              opacity:
                fields.rangeOpacity.value === ""
                  ? 0.25
                  : Number(fields.rangeOpacity.value),
            }
          : null;
      return {
        id,
        name: name || id,
        expression: fields.expression.value.trim(),
        unit: fields.unit.value,
        color,
        show: fields.show.checked,
        listed: fields.listed.checked,
        fill_to: fill,
        scope: originalScope,
        audience: options.canRelease
          ? fields.release.checked
            ? "released"
            : "own_picks"
          : originalAudience,
      };
    }

    async function save() {
      // Any preview still in flight must not overwrite the result of this
      // save, success or failure.
      previewGeneration++;
      if (previewTimer) {
        clearTimeout(previewTimer);
        previewTimer = null;
      }
      const item = editorItem();
      if (!item.expression) {
        fields.status.textContent = "The expression is empty.";
        fields.status.classList.add("editor-error");
        return;
      }
      const next = options.items.map((existing) => ({
        id: existing.id,
        name: existing.name,
        expression: existing.expression,
        unit: existing.unit,
        color: existing.color,
        show: existing.show,
        listed: existing.listed,
        fill_to: existing.fill_to,
        scope: existing.scope,
        audience: existing.audience,
      }));
      const index = next.findIndex((existing) => existing.id === editingId);
      if (index >= 0) next[index] = { ...next[index], ...item };
      else next.push(item);
      try {
        await RIDAL.fetchJson(RIDAL.apiPath("derived"), {
          method: "PUT",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({
            schema: "ridal-derived",
            schema_version: "1",
            items: next,
          }),
        });
      } catch (error) {
        // The server's message, verbatim -- including a 403 on releasing,
        // which must not be folded into a generic failure.
        fields.status.textContent = error.message;
        fields.status.classList.add("editor-error");
        return;
      }
      close();
      await options.onSaved();
    }

    // `highlight` is exposed so the /layers derived list can render the same
    // token colours as the editor, rather than a second tokenizer drifting
    // from it. It returns sanitised HTML (every token escaped).
    return { open, mount, close, highlight };
  })(),

  /** Step help in a steps box (#423): the steps coloured as they are
   * typed, and under the box the step at the caret, with its arguments, a
   * line about it and a link to its entry in the documentation.
   *
   * `RIDAL.stepsEditor(textarea, { preProfile })` turns a plain textarea
   * into one, in place. With `preProfile`, the box holds a radargram's own
   * steps, run before its profile's, and a step that may not run there is
   * marked as it is typed rather than refused when the job is started.
   *
   * What it knows about steps is the registry's, written into the page by
   * process_dialog.html.jinja; without it the box stays plain. It only
   * colours and explains: the server still parses and checks the steps.
   *
   * `RIDAL.stepsEditor.highlight(text, preProfile)` gives the same colours
   * as HTML, for steps that are shown rather than edited, and
   * `RIDAL.stepsEditor.lines(text)` the steps a box holds, comments left
   * out. */
  stepsEditor: (function () {
    let catalog = null;
    function steps() {
      if (catalog === null) {
        const source = document.getElementById("step-catalog");
        try {
          catalog = source ? JSON.parse(source.dataset.steps) : [];
        } catch (_) {
          catalog = [];
        }
      }
      return catalog;
    }

    /* The structure of a step list, as src/processing/steps/parse.rs reads it: steps
     * separated by commas or new lines, each a word with its arguments in
     * parentheses, and the arguments separated by spaces or commas and
     * optionally named (`q=0.5`). A `#` starts a comment that runs to the
     * end of its line, as in a steps file (#569). Enough to colour it and
     * to tell which step and argument the caret is in, and no more. */
    function scan(text) {
      const tokens = [];
      const list = [];
      let depth = 0;
      let step = null;
      let i = 0;
      while (i < text.length) {
        const c = text[i];
        if (c === "#") {
          const end = text.indexOf("\n", i);
          const j = end < 0 ? text.length : end;
          tokens.push({ kind: "comment", start: i, end: j });
          i = j;
          continue;
        }
        if ("(),=".includes(c)) {
          tokens.push({ kind: "punct", start: i, end: i + 1 });
          if (c === "(") depth += 1;
          if (c === ")") depth = Math.max(depth - 1, 0);
          if (c === "," && depth === 0) step = null;
          if (step && (depth > 0 || c === ")")) step.end = i + 1;
          i += 1;
          continue;
        }
        if (/\s/.test(c)) {
          if (c === "\n" && depth === 0) step = null;
          i += 1;
          continue;
        }
        let j = i;
        while (j < text.length && !/[\s(),=#]/.test(text[j])) j += 1;
        const word = text.slice(i, j);
        if (depth === 0) {
          step = { name: word, start: i, end: j, args: [] };
          list.push(step);
          tokens.push({ kind: "step", start: i, end: j, step });
        } else if (text[j] === "=") {
          tokens.push({ kind: "name", start: i, end: j, step });
          if (step) step.args.push({ name: word, start: i, end: j });
        } else {
          let k = i - 1;
          while (k >= 0 && /\s/.test(text[k])) k -= 1;
          const named = text[k] === "=" && step && step.args.length > 0;
          if (named) step.args[step.args.length - 1].end = j;
          else if (step) step.args.push({ name: null, start: i, end: j });
          tokens.push({ kind: /^-?\d/.test(word) ? "number" : "value", start: i, end: j });
        }
        if (step && depth > 0) step.end = j;
        i = j;
      }
      return { tokens, list };
    }

    /* The steps in a box as the pages send them: one per line, without
     * comments or empty lines, which is how `tools::read_text` reads a
     * steps file. Also `stepsEditor.lines`. */
    const lines = (text) =>
      text
        .split("\n")
        .map((line) => line.split("#")[0].trim())
        .filter((line) => line !== "");

    const preProfileNames = () =>
      steps()
        .filter((s) => s.pre_profile)
        .map((s) => `<code>${RIDAL.escapeHtml(s.name)}</code>`)
        .join(" and ");

    /* What is wrong with a step as written, or null. HTML. */
    function problem(step, info, preProfile) {
      const name = `<code>${RIDAL.escapeHtml(step.name)}</code>`;
      if (!info) {
        const near = steps()
          .filter((s) => s.name.startsWith(step.name))
          .slice(0, 6)
          .map((s) => `<code>${RIDAL.escapeHtml(s.name)}</code>`);
        return near.length
          ? `No step is called ${name}. Did you mean ${near.join(", ")}?`
          : `No step is called ${name}.`;
      }
      if (preProfile && !info.pre_profile) {
        return `${name} cannot run before the profile's steps: only ${preProfileNames()} can. Anything else goes in the steps below.`;
      }
      return null;
    }

    /* The argument the caret is on: named if it was written by name,
     * otherwise by position, where a list argument takes every value after
     * it. Past the end of one argument the caret is on the next. */
    function currentArgument(step, info, caret) {
      if (caret <= step.start + step.name.length) return null;
      let positional = 0;
      for (const arg of step.args) {
        if (arg.start > caret) break;
        if (caret <= arg.end) {
          if (arg.name) return info.arguments.findIndex((a) => a.name === arg.name);
          break;
        }
        if (!arg.name) positional += 1;
      }
      const last = info.arguments.length - 1;
      if (last >= 0 && positional > last && info.arguments[last].many) return last;
      return positional <= last ? positional : null;
    }

    function helpFor(step, info, caret, preProfile) {
      const wrong = problem(step, info, preProfile);
      if (wrong) return `<p class="steps-help-problem">${wrong}</p>`;
      const current = currentArgument(step, info, caret);
      const args = info.arguments
        .map((arg, index) => {
          const default_ = arg.default !== null
            ? ` (default <code>${RIDAL.escapeHtml(arg.default)}</code>)`
            : arg.required
              ? " (required)"
              : "";
          const cls = index === current ? ' class="is-current"' : "";
          return `<li${cls}><code>${RIDAL.escapeHtml(arg.name)}${arg.many ? "…" : ""}</code>${default_}: ${RIDAL.escapeHtml(arg.help)}</li>`;
        })
        .join("");
      const docs = `${RIDAL.docsBase}reference/steps.html#step-${encodeURIComponent(info.name)}`;
      // Clap keeps a doc comment's first line without its full stop.
      const summary = /[.!?]$/.test(info.summary) || !info.summary ? info.summary : `${info.summary}.`;
      return `<p><code class="steps-help-signature">${RIDAL.escapeHtml(info.signature)}</code> ${RIDAL.escapeHtml(summary)} <a href="${docs}" target="_blank" rel="noopener">More in the documentation</a></p>${args ? `<ul>${args}</ul>` : ""}`;
    }

    /* The steps as HTML, every token escaped and coloured, a step that does
     * not exist or may not run here marked. Also `stepsEditor.highlight`,
     * for steps shown rather than edited. */
    function highlight(text, preProfile) {
      const byName = new Map(steps().map((s) => [s.name, s]));
      const { tokens } = scan(text);
      let html = "";
      let at = 0;
      for (const token of tokens) {
        html += RIDAL.escapeHtml(text.slice(at, token.start));
        const word = RIDAL.escapeHtml(text.slice(token.start, token.end));
        let kind = {
          punct: "tok-op",
          name: "tok-keyword",
          number: "tok-number",
          value: "tok-string",
          comment: "tok-comment",
        }[token.kind];
        // Without the catalog (a page for someone who cannot process, which
        // has no process dialog) a step is coloured but not judged.
        if (token.kind === "step") {
          const info = byName.get(token.step.name);
          const wrong = byName.size > 0 && problem(token.step, info, preProfile);
          kind = wrong ? "tok-error" : "tok-builtin";
        }
        // An argument the step does not have, named. The step's help lists
        // the ones it does.
        if (token.kind === "name" && token.step) {
          const info = byName.get(token.step.name);
          const name = text.slice(token.start, token.end);
          if (info && !info.arguments.some((a) => a.name === name)) kind = "tok-error";
        }
        html += `<span class="${kind}">${word}</span>`;
        at = token.end;
      }
      return html + RIDAL.escapeHtml(text.slice(at));
    }

    let count = 0;

    function attach(textarea, options = {}) {
      if (!textarea || steps().length === 0) return;
      const preProfile = Boolean(options.preProfile);
      const byName = new Map(steps().map((s) => [s.name, s]));

      const wrapper = document.createElement("div");
      wrapper.className = "editor-input steps-editor";
      const overlay = document.createElement("pre");
      overlay.className = "steps-highlight";
      overlay.setAttribute("aria-hidden", "true");
      textarea.before(wrapper);
      wrapper.append(overlay, textarea);
      textarea.classList.add("steps-input");
      const help = document.createElement("div");
      count += 1;
      help.id = `steps-help-${count}`;
      help.className = "steps-help";
      textarea.setAttribute("aria-describedby", help.id);
      // After the label rather than in it: a label holds one control and its
      // name, and the help is neither.
      (textarea.closest("label") || wrapper).after(help);

      function refresh() {
        const text = textarea.value;
        const { list } = scan(text);
        // The trailing newline keeps a last empty line as tall as the
        // textarea's, so the two stay aligned as it scrolls.
        overlay.innerHTML = `${highlight(text, preProfile)}\n`;
        overlay.scrollTop = textarea.scrollTop;

        const caret = textarea.selectionStart;
        const here = list.find((s) => s.start <= caret && caret <= s.end);
        if (here) {
          help.innerHTML = helpFor(here, byName.get(here.name), caret, preProfile);
          return;
        }
        // Not in a step: the first one that is wrong, if any, since that is
        // what would stop the job; otherwise where to find them all.
        const wrong = list.find((s) => problem(s, byName.get(s.name), preProfile));
        help.innerHTML = wrong
          ? `<p class="steps-help-problem">${problem(wrong, byName.get(wrong.name), preProfile)}</p>`
          : `<p>Steps run in order, one per line; <code>#</code> starts a comment. <a href="${RIDAL.docsBase}reference/steps.html" target="_blank" rel="noopener">Every step in the documentation</a></p>`;
      }

      // The pages also fill these boxes themselves (a profile's steps, the
      // defaults), which fires no `input`. Hooking the setter keeps the
      // colours from going stale without each of those places having to
      // remember to say so.
      const value = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value");
      Object.defineProperty(textarea, "value", {
        configurable: true,
        get() {
          return value.get.call(this);
        },
        set(next) {
          value.set.call(this, next);
          refresh();
        },
      });
      for (const type of ["input", "keyup", "click", "focus"]) {
        textarea.addEventListener(type, refresh);
      }
      textarea.addEventListener("scroll", () => {
        overlay.scrollTop = textarea.scrollTop;
      });
      refresh();
    }

    attach.highlight = highlight;
    attach.lines = lines;
    return attach;
  })(),

  /** Every override a recording can be given (#564), as one editor that
   * both forms taking raw data use: the Process dialog and Add raw data in
   * bulk.
   *
   * `RIDAL.overridesEditor(container, { only, intro })` fills `container`
   * with a box for each key of `OVERRIDE_KEYS` (src/sidecar.rs, written
   * into the page as `#override-keys`) that `only` keeps. Nothing here
   * names a key: a key added there appears here, with its label, unit,
   * description and the input its kind needs. Two places for a box:
   *
   * - up front, a key the recordings could not be read without, which
   *   `needs` lifts there with the server's reason. Reading decides which,
   *   not format knowledge here. Once lifted it stays, so a box being
   *   filled in does not move away under the cursor.
   * - every other key, under "More settings", folded.
   *
   * `inherit` says what the recordings' sidecars set for a key, so a
   * value is not overridden unknowingly, and `disable` turns off a key
   * that applies to none of them, saying why. `values()` is what the
   * server takes, by key, and throws an Error naming the box that is
   * wrong.
   *
   * `RIDAL.overridesEditor.keys()` is the list, `.parse(key, text)` reads
   * one typed value, and `.inherited(key, sets)` says what a list of
   * sidecar `[overrides]` set for `key`. */
  overridesEditor: (function () {
    let known = null;
    function keys() {
      if (known === null) {
        const source = document.getElementById("override-keys");
        try {
          known = source ? JSON.parse(source.dataset.keys) : [];
        } catch (_) {
          known = [];
        }
      }
      return known;
    }

    /** `text` as the server takes `key`: null when empty, else a number
     * or a `YYYY-MM-DD`, held to the key's kind. */
    function parse(key, text) {
      const typed = String(text ?? "").trim();
      if (typed === "") return null;
      if (key.kind === "date") {
        if (!/^\d{4}-\d{2}-\d{2}$/.test(typed)) throw new Error(`${key.label} must be a date, YYYY-MM-DD.`);
        return typed;
      }
      const value = Number(typed);
      const ok = {
        positive: Number.isFinite(value) && value > 0,
        non_negative: Number.isFinite(value) && value >= 0,
        number: Number.isFinite(value),
      }[key.kind];
      if (!ok) {
        const must = { positive: "a number above 0", non_negative: "a number of 0 or more" }[key.kind] || "a number";
        throw new Error(`${key.label} must be ${must}, or empty to use what the files say.`);
      }
      return value;
    }

    /** `50 MHz`, `2014-04-05`. */
    const show = (key, value) => (key.kind === "date" ? String(value) : `${value} ${key.unit}`);

    /** What `sets`, the `[overrides]` of each recording's sidecar (null
     * for one without), set for `key`, as a sentence; null for nothing. */
    function inherited(key, sets) {
      const values = sets.map((set) => set?.[key.name]).filter((v) => v !== null && v !== undefined);
      if (values.length === 0) return null;
      const distinct = [...new Set(values.map(String))];
      const which = values.length === sets.length
        ? (sets.length === 1 ? "Its sidecar sets" : "Every recording's sidecar sets")
        : `The sidecars of ${values.length} of ${sets.length} recordings set`;
      const listed = distinct.slice(0, 3).map((v) => show(key, v)).join(", ") + (distinct.length > 3 ? ", …" : "");
      return `${which} ${listed}. A value here takes precedence.`;
    }

    function attach(container, options = {}) {
      const own = keys().filter(options.only || (() => true));
      const needed = document.createElement("div");
      needed.className = "overrides-needed";
      const more = document.createElement("details");
      more.className = "overrides-more";
      const summary = document.createElement("summary");
      more.append(summary);
      if (options.intro) {
        const intro = document.createElement("p");
        intro.className = "hint";
        intro.textContent = options.intro;
        more.append(intro);
      }
      container.replaceChildren(needed, more);

      const fields = new Map();
      for (const key of own) {
        const field = document.createElement("div");
        field.className = "override-field";
        field.dataset.key = key.name;
        const label = document.createElement("label");
        // A date input shows its own format: the unit would repeat it.
        label.append(key.kind === "date" ? key.label : `${key.label} (${key.unit})`);
        const input = document.createElement("input");
        input.autocomplete = "off";
        if (key.kind === "date") {
          input.type = "date";
        } else {
          input.type = "number";
          input.step = "any";
          if (key.kind !== "number") input.min = "0";
          input.placeholder = "Not set";
        }
        label.append(" ", input);
        const note = (className) => {
          const p = document.createElement("p");
          p.className = `hint ${className}`;
          p.hidden = true;
          return p;
        };
        const why = note("override-why");
        const off = note("override-off");
        const from = note("override-inherited");
        const about = document.createElement("p");
        about.className = "hint override-about";
        about.textContent = key.description;
        if (key.per_recording) {
          about.textContent +=
            " It usually differs between recordings: a sidecar uploaded with each " +
            "(<name>.ridal.toml) gives each its own.";
        }
        field.append(label, why, off, from, about);
        input.addEventListener("input", () => {
          let problem = "";
          try {
            parse(key, input.value);
          } catch (error) {
            problem = error.message;
          }
          input.setCustomValidity(problem);
          count();
        });
        fields.set(key.name, { key, field, input, why, off, from, lifted: false, reason: null });
        more.append(field);
      }

      /** The summary says what is set in it, as it stays folded. */
      function count() {
        const set = [...fields.values()]
          .filter((f) => !f.lifted && f.input.value.trim() !== "")
          .map((f) => f.key.label);
        summary.textContent = set.length ? `More settings (${set.join(", ")})` : "More settings";
        more.hidden = [...fields.values()].every((f) => f.lifted);
      }
      count();

      const editor = {
        keys: own,
        /** Each key with a value, as the server takes it. `lenient`
         * leaves out a box that is wrong rather than throwing, for a page
         * that asks again on every edit and marks the box itself. */
        values({ lenient = false } = {}) {
          const out = {};
          for (const { key, input } of fields.values()) {
            if (input.dataset.offReason) continue;
            let value;
            try {
              value = parse(key, input.value);
            } catch (error) {
              if (lenient) continue;
              throw error;
            }
            if (value !== null) out[key.name] = value;
          }
          return out;
        },
        /** Show `values`, by key; a key it does not give is emptied. */
        set(values) {
          for (const { key, input } of fields.values()) {
            const value = values?.[key.name];
            input.value = value === null || value === undefined ? "" : String(value);
            input.setCustomValidity("");
          }
          count();
        },
        /** Lift each key of `reasons` up front with its reason, and focus
         * the first. Keys lifted before stay, with no reason now. */
        needs(reasons, { focus = true } = {}) {
          let first = null;
          for (const f of fields.values()) {
            const reason = reasons[f.key.name];
            if (reason && !f.lifted) {
              f.lifted = true;
              needed.append(f.field);
            }
            f.why.textContent = reason || "";
            f.why.hidden = !reason;
            if (reason && first === null) first = f.input;
          }
          count();
          if (focus && first) first.focus();
          return first !== null;
        },
        /** Put every key back under More settings. */
        clearNeeds() {
          for (const f of fields.values()) {
            f.lifted = false;
            f.why.hidden = true;
            more.append(f.field);
          }
          count();
        },
        /** What the sidecars set, by key: a sentence, or null. */
        inherit(sentences) {
          for (const f of fields.values()) {
            const text = sentences?.[f.key.name] || null;
            f.from.textContent = text || "";
            f.from.hidden = !text;
          }
        },
        /** Turn off each key of `reasons`, saying why; the others on. */
        disable(reasons) {
          for (const f of fields.values()) {
            const reason = reasons?.[f.key.name] || null;
            f.input.dataset.offReason = reason || "";
            if (!editor.busy.on) f.input.disabled = Boolean(reason);
            f.off.textContent = reason ? `Does not apply here. ${reason}` : "";
            f.off.hidden = !reason;
          }
        },
        /** Every box off while a change is saved, then back as they were. */
        busy(on) {
          editor.busy.on = on;
          for (const f of fields.values()) f.input.disabled = on || Boolean(f.input.dataset.offReason);
        },
        onChange(listener) {
          for (const f of fields.values()) f.input.addEventListener("change", listener);
        },
      };
      editor.busy.on = false;
      return editor;
    }

    attach.keys = keys;
    attach.parse = parse;
    attach.show = show;
    attach.inherited = inherited;
    return attach;
  })(),
});

(function setupPanels() {
  /* The parts of a page beside its main one (docs/project/gui-design.md).
   *
   * On a narrow screen they are tabs: a `<nav data-tabs>` of buttons, each
   * naming in `value` the `[data-tab]` parts it shows. ui.css hides the rest,
   * and shows every part where there is room, so this never needs to know how
   * wide the window is.
   *
   * A `<nav data-panes="KEY">` does the same for `[data-pane]` parts that
   * share a side panel on a wide screen, and is remembered. A tab that is
   * `hidden` is not offered, and can be shown later.
   *
   * On a wide one a `[data-toggle-side]` button closes that side of the page,
   * and the browser remembers it under the button's `data-toggle-key`. */
  function setupTabs(nav, attribute, mark, key) {
    const buttons = [...nav.querySelectorAll("button")];
    const parts = [...document.querySelectorAll(`[${attribute}]`)];
    const show = (name) => {
      if (!buttons.some((button) => button.value === name && !button.hidden)) return;
      for (const button of buttons) {
        button.setAttribute("aria-selected", String(button.value === name));
      }
      for (const part of parts) part.toggleAttribute(mark, part.getAttribute(attribute) === name);
    };
    for (const button of buttons) {
      button.addEventListener("click", () => {
        show(button.value);
        if (key) RIDAL.remember(key, button.value);
      });
    }
    nav.addEventListener("ridal:show-tab", (event) => show(event.detail));
    const offered = buttons.filter((button) => !button.hidden);
    const first = offered.find((button) => button.getAttribute("aria-selected") === "true");
    show((first || offered[0]).value);
    if (key) show(RIDAL.remembered(key));
  }
  for (const nav of document.querySelectorAll("nav[data-tabs]")) {
    setupTabs(nav, "data-tab", "data-shown");
  }
  for (const nav of document.querySelectorAll("nav[data-panes]")) {
    setupTabs(nav, "data-pane", "data-open", `ridal.pane.${nav.dataset.panes}`);
  }

  // A part of a side panel stays folded as it was left.
  for (const part of document.querySelectorAll("details[data-fold]")) {
    const key = `ridal.folded.${part.dataset.fold}`;
    if (RIDAL.remembered(key) === "1") part.open = false;
    part.addEventListener("toggle", () => RIDAL.remember(key, part.open ? null : "1"));
  }

  for (const button of document.querySelectorAll("button[data-toggle-side]")) {
    const main = document.querySelector(".ui-main");
    const attribute = `data-closed-${button.dataset.toggleSide}`;
    const key = `ridal.closed.${button.dataset.toggleKey}.${button.dataset.toggleSide}`;
    const set = (closed) => {
      main.toggleAttribute(attribute, closed);
      button.setAttribute("aria-pressed", String(!closed));
    };
    set(RIDAL.remembered(key) === "1");
    button.addEventListener("click", () => {
      const closed = !main.hasAttribute(attribute);
      set(closed);
      RIDAL.remember(key, closed ? "1" : null);
    });
  }
})();

/* Dismiss any menu on Escape or a click outside it.
 *
 * `<details>` gives the disclosure, the keyboard behaviour and the open
 * state for free, but it stays open until its own summary is clicked again,
 * which is wrong for a menu: tapping the page elsewhere should close it.
 * That is the only reason this file knows menus exist.
 *
 * Applies to every `.ui-menu` rather than one by id, so the header menu
 * and the viewer's download menu behave the same and a third would too.
 *
 * The outside-click listener runs in the capture phase, which no handler
 * can opt out of. That is insurance rather than a fix for an observed
 * failure: several handlers in the viewer call `stopPropagation`, and the
 * obvious worry is that one of them hides a click from the document. In
 * practice the one most likely to -- the picker's, on every picked line --
 * does not, measured by counting document listeners in both phases. Capture
 * costs nothing and removes the question. */
(function setupMenus() {
  const open = () => document.querySelectorAll("details.ui-menu[open]");

  document.addEventListener(
    "click",
    (event) => {
      for (const menu of open()) {
        if (!menu.contains(event.target)) menu.open = false;
      }
    },
    true,
  );

  // Choosing something in a menu closes it.
  document.addEventListener("click", (event) => {
    const chosen = event.target.closest?.(".ui-menu__list button, .ui-menu__list a");
    if (chosen) chosen.closest("details.ui-menu").open = false;
  });

  document.addEventListener("keydown", (event) => {
    if (event.key !== "Escape") return;
    for (const menu of open()) {
      menu.open = false;
      // For the page's own use of Escape: this one was for the menu.
      event.preventDefault();
      // Return focus to the control that opened it, or the close is
      // invisible to a keyboard user.
      menu.querySelector("summary").focus();
    }
  });

  // A panel that hangs from its button runs off the right of the page when
  // the button sits near that edge. Nudged back on screen as it opens, rather
  // than given a per-menu side, which is right at one width and wrong at the
  // next once the row wraps. Never past the left edge. `toggle` does not
  // bubble, but it can be captured.
  const GUTTER = 8;
  document.addEventListener(
    "toggle",
    (event) => {
      const menu = event.target;
      if (!menu.matches?.("details.ui-menu")) return;
      const panel = menu.querySelector(":scope > .ui-menu__list");
      if (!panel) return;
      panel.style.translate = "";
      if (!menu.open) return;
      const box = panel.getBoundingClientRect();
      const overflow = box.right + GUTTER - document.documentElement.clientWidth;
      if (overflow > 0) {
        panel.style.translate = `${-Math.min(overflow, Math.max(box.left - GUTTER, 0))}px 0`;
      }
    },
    true,
  );
})();

/* A batch the visitor started has finished (#382). Told on the next page
 * of the project they open, with how it went and a link to its report;
 * gone once they follow the link or dismiss it, on every device, since
 * the server remembers. */
(function setupBatchBanner() {
  const banner = document.getElementById("batch-banner");
  if (!banner) return;
  const seen = (batch) =>
    fetch(RIDAL.apiPath("processing", "batches", batch.id, "seen"), {
      method: "POST",
      keepalive: true,
    }).catch(() => {});
  const count = (n, one, many) => `${n} ${n === 1 ? one : many}`;
  (async function announce() {
    let batches;
    try {
      batches = (await RIDAL.fetchJson(RIDAL.apiPath("processing", "batches", "unseen"))).batches;
    } catch {
      return;
    }
    if (!batches.length) return;
    const lines = batches.map((batch) => {
      const by = {};
      for (const item of batch.items) by[item.outcome] = (by[item.outcome] || 0) + 1;
      const moved = batch.items.filter((i) => (i.picks_not_carried || []).length).length;
      const parts = [];
      if (by.committed) parts.push(`${by.committed} applied`);
      if (moved) parts.push(`${count(moved, "radargram", "radargrams")} with picks that did not carry`);
      if (by.failed) parts.push(`${by.failed} failed`);
      if (by.interrupted) parts.push(`${by.interrupted} interrupted`);
      if (by.skipped) parts.push(`${by.skipped} skipped`);
      const line = document.createElement("p");
      const ended = batch.finished_at ? "has finished" : "was stopped by a restart";
      line.append(
        `Your batch for processing profile ${batch.profile} (version ${batch.version}) ${ended}` +
          (parts.length ? `: ${parts.join(", ")}. ` : ". "),
      );
      const link = document.createElement("a");
      link.href = `${RIDAL.pagePath("processing")}#batch-${batch.id}`;
      link.textContent = "See the report";
      link.addEventListener("click", () => seen(batch));
      line.append(link);
      return line;
    });
    const dismiss = document.createElement("button");
    dismiss.type = "button";
    dismiss.textContent = "Dismiss";
    dismiss.addEventListener("click", () => {
      for (const batch of batches) seen(batch);
      banner.hidden = true;
    });
    lines[lines.length - 1].append(dismiss);
    banner.replaceChildren(...lines);
    banner.hidden = false;
  })();
})();

/* Someone is processing the radargram in view (#382). Asked on load and
 * then every half minute while it says something, so the line goes once
 * they are done. A draft says only whose it is. */
(function setupProcessingActivity() {
  const line = document.getElementById("processing-activity");
  if (!line) return;
  const id = line.dataset.radargram;
  (async function look() {
    let activity;
    try {
      activity = (
        await RIDAL.fetchJson(
          `${RIDAL.apiPath("processing", "activity")}?radargram_id=${encodeURIComponent(id)}`,
        )
      ).activity;
    } catch {
      return;
    }
    line.textContent = activity.map((a) => `${RIDAL.describeActivity(a)}.`).join(" ");
    line.hidden = activity.length === 0;
    if (activity.length) setTimeout(look, 30000);
  })();
})();
