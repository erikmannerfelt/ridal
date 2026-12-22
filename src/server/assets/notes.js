/* Notes and tasks on radargrams, groups and the project (#587).
 *
 * One script for both pages that show notes. On the viewer it fills the
 * notes box beside the title (`#notes-box`); on the catalog it fills the
 * badges on cards and group headings (`[data-notes-badge]`) and opens a
 * dialog for a group's or the project's thread (`[data-notes-open]`).
 *
 * Everything starts hidden in the templates and stays hidden for someone
 * the server will not show notes to: whether they may read is the
 * project's setting, so the page asks rather than guessing, and a refusal
 * is the answer "not for you", not an error to report.
 *
 * Inside an IIFE: it shares the page with viewer.js, picker.js and
 * index.js, whose top-level names are taken. */
(function () {
  "use strict";

  /* While a thread is open and the tab is in front, how often it is read
   * again. Notes arrive at human speed, so this is about not missing a
   * reply in the next minute, not about being live. */
  const POLL_MS = 30000;
  const OPEN_KEY = "ridal-notes-open";

  // Fields rather than `dateStyle`/`timeStyle`, which refuse to be
  // combined with `timeZoneName`, and the zone is the point.
  const absolute = new Intl.DateTimeFormat(undefined, {
    year: "numeric",
    month: "short",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
    timeZoneName: "short",
  });

  function el(tag, className, text) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text != null) node.textContent = text;
    return node;
  }

  function button(label, onClick, className) {
    const node = el("button", className || "notes-action", label);
    node.type = "button";
    node.addEventListener("click", onClick);
    return node;
  }

  /* Stored per browser, and allowed to fail: a private window may refuse. */
  function remember(key, value) {
    try {
      if (value == null || value === "") localStorage.removeItem(key);
      else localStorage.setItem(key, value);
    } catch {
      /* Nothing to keep it in; the page works without it. */
    }
  }

  function recall(key) {
    try {
      return localStorage.getItem(key);
    } catch {
      return null;
    }
  }

  /* "3 min ago", with the date and time in the reader's own zone on hover.
   * Times are stored in UTC; each reader sees them in theirs. */
  function timeOf(iso) {
    const node = el("time", "notes-time");
    node.dateTime = iso;
    const when = new Date(iso);
    node.title = absolute.format(when);
    const seconds = (Date.now() - when.getTime()) / 1000;
    if (seconds < 60) node.textContent = "just now";
    else if (seconds < 3600) node.textContent = `${Math.floor(seconds / 60)} min ago`;
    else if (seconds < 86400) node.textContent = `${Math.floor(seconds / 3600)} h ago`;
    else if (seconds < 7 * 86400) node.textContent = `${Math.floor(seconds / 86400)} d ago`;
    else node.textContent = when.toLocaleDateString();
    return node;
  }

  const shortRevision = (revision) => (revision ? String(revision).slice(0, 8) : "");

  function snippet(text, length = 80) {
    const flat = String(text || "").replace(/\s+/g, " ").trim();
    return flat.length > length ? `${flat.slice(0, length - 1)}…` : flat;
  }

  function threadUrl(key, ...rest) {
    return RIDAL.apiPath("notes", "threads", key, ...rest);
  }

  /* What a thread is called where it is not obvious from the page. */
  function threadLabel(key) {
    if (key === "project") return "Project";
    const [kind, id] = key.split(":");
    return kind === "group" ? `Group ${id}` : id;
  }

  /* The viewer with a radargram's notes open, at `entry` when given. */
  function threadLink(key, entry) {
    if (!key.startsWith("radargram:")) return null;
    return `${RIDAL.pagePath("view", key.slice("radargram:".length))}#${entry == null ? "notes" : `note-${entry}`}`;
  }

  /* -- Symbols ------------------------------------------------------------ */

  /* Drawn here rather than taken from an icon set: a handful of strokes in
   * the text's own colour, so they follow the theme. 24-unit boxes. */
  const ICONS = {
    note: '<path d="M4 5h16v11H9l-5 4z"/>',
    task: '<rect x="4" y="4" width="16" height="16" rx="3"/><path d="M8 12l3 3 5-6"/>',
    pin: '<path d="M12 22c-4-5.5-7-9-7-13a7 7 0 0 1 14 0c0 4-3 7.5-7 13z"/><circle cx="12" cy="9" r="2.5"/>',
    check: '<circle cx="12" cy="12" r="9"/><path d="M8 12.5l3 3 5-6"/>',
    reply: '<path d="M10 7L5 12l5 5"/><path d="M5 12h9a5 5 0 0 1 5 5v1"/>',
    more: '<circle cx="5" cy="12" r="1.3"/><circle cx="12" cy="12" r="1.3"/><circle cx="19" cy="12" r="1.3"/>',
    close: '<path d="M6 6l12 12M18 6L6 18"/>',
    revision: '<path d="M19 8a8 8 0 0 0-14 1"/><path d="M19 3v5h-5"/><path d="M5 16a8 8 0 0 0 14-1"/><path d="M5 21v-5h5"/>',
    reopen: '<path d="M4 12a8 8 0 1 0 3-6.2"/><path d="M4 3v5h5"/>',
    convert: '<path d="M4 8h13l-3-3"/><path d="M20 16H7l3 3"/>',
    rename: '<path d="M4 20h4L19 9l-4-4L4 16z"/>',
    removed: '<path d="M5 7h14"/><path d="M10 7V4h4v3"/><path d="M7 7l1 13h8l1-13"/>',
    restored: '<path d="M4 7h16v13H4z"/><path d="M12 17v-6"/><path d="M9 13l3-3 3 3"/>',
  };

  function icon(name, className) {
    const span = el("span", `notes-icon${className ? ` ${className}` : ""}`);
    span.setAttribute("aria-hidden", "true");
    span.innerHTML = `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">${ICONS[name]}</svg>`;
    return span;
  }

  /* A button that is only a symbol says what it does on hover and to a
   * screen reader. */
  function iconButton(name, label, onClick, className) {
    const node = button("", onClick, `note-icon-button${className ? ` ${className}` : ""}`);
    node.append(icon(name));
    node.title = label;
    node.setAttribute("aria-label", label);
    return node;
  }

  /* 32-bit FNV-1a, salted, so one name gives two unrelated numbers. */
  function hash(text, salt) {
    let value = (0x811c9dc5 ^ salt) >>> 0;
    for (const char of text) {
      value ^= char.codePointAt(0);
      value = Math.imul(value, 0x01000193);
    }
    return value >>> 0;
  }

  /* Someone's colour: the hue of their picture, which their name in a
   * quote shares so the two read as the same person. */
  const hueOf = (name) => hash(name || "", 0x9e3779b9) % 360;

  /* Someone's picture, made from their account name as GitHub's default
   * one is: a colour and a 5×5 pattern mirrored left to right, both from a
   * hash. The same name gives the same picture on every page and visit;
   * nothing is stored. */
  function avatar(name) {
    const span = el("span", "note-avatar");
    span.setAttribute("aria-hidden", "true");
    if (!name) return span;
    let bits = hash(name, 0) & 0x7fff;
    // An empty or full grid is no pattern at all.
    if (bits === 0 || bits === 0x7fff) bits = hash(name, 7) & 0x7fff || 0x2a95;
    const hue = hueOf(name);
    const cells = [];
    for (let column = 0; column < 3; column += 1) {
      for (let row = 0; row < 5; row += 1) {
        if (!(bits & (1 << (column * 5 + row)))) continue;
        cells.push(`<rect x="${column + 0.5}" y="${row + 0.5}" width="1" height="1"/>`);
        if (column < 2) cells.push(`<rect x="${4 - column + 0.5}" y="${row + 0.5}" width="1" height="1"/>`);
      }
    }
    span.innerHTML = `<svg viewBox="0 0 6 6" shape-rendering="crispEdges" fill="hsl(${hue} 55% 50%)">${cells.join("")}</svg>`;
    span.title = name;
    return span;
  }

  /* -- A thread ----------------------------------------------------------- */

  /* What an event is drawn with. */
  function eventIcon(event) {
    switch (event && event.type) {
      case "resolved":
        return "check";
      case "reopened":
        return "reopen";
      case "converted":
        return "convert";
      case "renamed":
        return "rename";
      case "removed":
        return "removed";
      case "restored":
        return "restored";
      default:
        return "revision";
    }
  }

  /* One event, as a sentence: a list of strings and nodes. `byId` finds the
   * entry an event is about, and `jump`, when given, makes that entry a
   * link to it. */
  function eventText(entry, byId, jump) {
    const who = entry.by || "Someone";
    const event = entry.event || {};
    const about = (id) => {
      const target = byId.get(id);
      const words = !target ? "a task" : target.text ? `“${snippet(target.text, 50)}”` : "a deleted entry";
      if (!jump || !target) return words;
      const link = button(words, () => jump(id), "notes-link");
      link.title = "Show it";
      return link;
    };
    switch (event.type) {
      case "revised":
        if (event.how === "added") return [`${who} added the radargram (revision ${shortRevision(event.to)})`];
        if (event.how === "discovered") {
          return [`A new revision appeared outside Ridal's server, such as from the command line (${shortRevision(event.to)})`];
        }
        return [`${who} reprocessed the radargram (${shortRevision(event.from)} → ${shortRevision(event.to)})`];
      case "renamed":
        return [`${who} changed its id from ${event.from}`];
      case "removed":
        return [`${who} removed the radargram`];
      case "restored":
        return [`${who} restored these notes from the archive`];
      case "resolved":
        return [`${who} resolved `, about(event.entry)];
      case "reopened":
        return [`${who} reopened `, about(event.entry)];
      case "converted":
        return [`${who} made `, about(event.entry), ` a ${event.to}`];
      default:
        return [`${who} changed something`];
    }
  }

  function eventLine(entry, byId, jump) {
    const line = el("p", "notes-event");
    line.dataset.entry = String(entry.id);
    line.append(icon(eventIcon(entry.event)), timeOf(entry.at), " ", ...eventText(entry, byId, jump));
    return line;
  }

  /* A run of reprocessings with nothing said between them, in one line:
   * "Erik reprocessed 4 times · latest 14:32 → 1a2b3c4d", expandable. */
  function revisionRun(run, byId) {
    const people = [...new Set(run.map((entry) => entry.by || "Someone"))];
    const last = run[run.length - 1];
    const box = el("details", "notes-event notes-run");
    const summary = el("summary");
    const names = people.length > 2 ? `${people.slice(0, 2).join(", ")} and others` : people.join(" and ");
    summary.append(
      icon("revision"),
      `${names} reprocessed ${run.length} times · latest `,
      timeOf(last.at),
      ` → ${shortRevision(last.event.to)}`,
    );
    box.append(summary);
    const list = el("ul");
    for (const entry of run) {
      const item = el("li");
      item.append(timeOf(entry.at), " ", ...eventText(entry, byId));
      list.append(item);
    }
    box.append(list);
    return box;
  }

  /* The revision the radargram is on now, as the thread last recorded it. */
  function currentRevision(entries) {
    for (let i = entries.length - 1; i >= 0; i -= 1) {
      const event = entries[i].event;
      if (event && event.type === "revised") return event.to;
    }
    return null;
  }

  /* The quote over a reply, or over the composer while writing one: who
   * said what, cut short, and quieter than the reply itself, as a chat app
   * draws it. `holder` takes the author's colour for its bar. */
  function quoteOf(target, holder) {
    const box = el("span", "note-quote-text");
    if (!target) {
      box.append(el("em", null, "An earlier entry"));
    } else if (target.deleted) {
      box.append(el("em", null, `Deleted by ${target.deleted.by}`));
    } else {
      holder.style.setProperty("--person-hue", String(hueOf(target.by)));
      box.append(el("span", "note-quote-who", target.by || "Someone"), el("span", "note-quote-said", snippet(target.text, 200)));
    }
    return box;
  }

  /* An entry's ⋯ menu. Placed fixed, from its button, because the list it
   * sits in scrolls and would clip it otherwise. */
  function entryMenu(items, symbol = "more", title = "More") {
    const menu = el("details", "ui-menu note-menu");
    const summary = el("summary", "note-icon-button");
    summary.append(icon(symbol));
    summary.title = title;
    summary.setAttribute("aria-label", title);
    const list = el("ul", "ui-menu__list");
    for (const [label, onClick] of items) {
      const item = el("li");
      item.append(
        button(label, () => {
          menu.open = false;
          onClick();
        }, "note-menu-item"),
      );
      list.append(item);
    }
    menu.append(summary, list);
    menu.addEventListener("toggle", () => {
      if (!menu.open) return;
      const at = summary.getBoundingClientRect();
      list.style.position = "fixed";
      list.style.right = "auto";
      list.style.left = `${Math.max(8, at.right - list.offsetWidth)}px`;
      const below = at.bottom + 4;
      list.style.top = `${below + list.offsetHeight > window.innerHeight - 8 ? Math.max(8, at.top - 4 - list.offsetHeight) : below}px`;
    });
    return menu;
  }

  // One listener for every entry menu: app.js only knows the menus that
  // were on the page when it loaded.
  document.addEventListener(
    "click",
    (event) => {
      for (const menu of document.querySelectorAll("details.note-menu[open]")) {
        if (!menu.contains(event.target)) menu.open = false;
      }
    },
    true,
  );
  document.addEventListener(
    "scroll",
    (event) => {
      // A fixed menu would float away from its entry.
      if (event.target.closest && event.target.closest(".note-menu")) return;
      for (const menu of document.querySelectorAll("details.note-menu[open]")) menu.open = false;
    },
    true,
  );

  /* One thread, drawn into `host`: one feed, oldest first, and a composer.
   *
   * `options.readOnly` draws an archived thread with no composer and no
   * actions. `options.onChange` is told after every change, so a catalog
   * badge or the viewer's one-line glance can follow, and `options.onLoad`
   * after every read. `options.places` is the viewer's `RIDAL_PLACES` with
   * the box's own way of making room for the map (#593); without it a place
   * is named and leads nowhere. */
  function Thread(host, key, options = {}) {
    let data = null;
    let onlyOpen = false;
    let editing = null;
    // What is being edited, kept outside the form because the feed is drawn
    // again by every poll. `place` is undefined while it is unchanged.
    let edit = null;
    let drawn = false;
    const draftKey = `ridal-notes-draft:${RIDAL.apiBase}:${key}`;
    const replyKey = `${draftKey}:reply`;
    let replyTo = Number(recall(replyKey)) || null;
    const places = options.readOnly ? null : options.places;
    const placeKey = `${draftKey}:place`;
    let place = places ? recallPlace() : null;

    const list = el("div", "notes-list");
    const filterRow = el("label", "notes-filter checkbox");
    const filter = el("input");
    filter.type = "checkbox";
    filter.addEventListener("change", () => {
      onlyOpen = filter.checked;
      render();
    });
    filterRow.append(filter, " Open tasks only");
    const problem = el("p", "warning notes-problem");
    problem.hidden = true;
    problem.setAttribute("role", "status");

    const composer = el("form", "notes-composer");
    const replyLine = el("div", "note-quote notes-reply-to");
    replyLine.hidden = true;
    const blindLine = el(
      "p",
      "hint notes-blind",
      "Only the people who read notes here will see this, and you will not see their replies. Use it to flag something they can fix.",
    );
    blindLine.hidden = true;
    const text = el("textarea", "notes-text");
    text.rows = 3;
    text.placeholder = "Write a note… Markdown works. Ctrl+Enter posts it.";
    text.value = recall(draftKey) || "";
    text.addEventListener("input", () => remember(draftKey, text.value));
    const post = el("button", "notes-post", "Post");
    post.type = "submit";
    const asTask = button("Create task", () => send("task"), "notes-create-task");
    asTask.title = "Post it as a task, which someone can resolve";
    const status = el("span", "pick-status");
    const row = el("div", "notes-composer-row");
    row.append(post, asTask);
    if (places) row.append(placeMenu(setPlace));
    row.append(status);
    const placeLine = el("div", "notes-place-line");
    composer.append(replyLine, blindLine, text, placeLine, row);
    composer.addEventListener("submit", (event) => {
      event.preventDefault();
      send("note");
    });

    // Typing here must not reach the page's shortcuts: picker.js takes
    // Ctrl+Z, Ctrl+S and Escape at the document, and a note is not a pick.
    host.addEventListener("keydown", (event) => {
      if (event.key === "Escape") {
        const menu = host.querySelector("details.note-menu[open]");
        if (menu) {
          menu.open = false;
          menu.querySelector("summary").focus();
        } else if (editing != null) {
          editing = null;
          render();
        }
      } else if (event.target.matches && event.target.matches("textarea")) {
        if (event.key === "Enter" && (event.ctrlKey || event.metaKey)) {
          event.preventDefault();
          if (event.target === text) send("note");
          else event.target.form?.requestSubmit();
        }
      }
      event.stopPropagation();
    });

    host.replaceChildren(problem, filterRow, list);
    if (!options.readOnly) host.append(composer);

    function showProblem(message) {
      problem.textContent = message;
      problem.hidden = !message;
    }

    /* A place kept with the draft, unless it is on a revision that is no
     * longer the one shown: the server would refuse it. */
    function recallPlace() {
      try {
        const kept = JSON.parse(recall(placeKey) || "null");
        return kept && kept.revision === window.RIDAL_VIEWER.revisionId ? kept : null;
      } catch {
        return null;
      }
    }

    function setPlace(value) {
      place = value;
      remember(placeKey, value ? JSON.stringify(value) : "");
      drawPlaceLine();
    }

    /* The place being attached, with a cross to leave it out. */
    function placeChip(value, onRemove) {
      const chip = el("span", "notes-place notes-place-draft");
      chip.append(icon("pin"), places.describe(value), iconButton("close", "No place", onRemove, "notes-place-remove"));
      return chip;
    }

    function drawPlaceLine() {
      placeLine.replaceChildren();
      placeLine.hidden = !place;
      if (place) placeLine.append(placeChip(place, () => setPlace(null)));
    }

    /* Attach a point, a box or the view as it is. */
    function placeMenu(onPlace) {
      const ask = async (kind) => {
        const marked = await options.withMap(() => places.mark(kind));
        if (marked) onPlace(marked);
      };
      return entryMenu(
        [
          ["Point on the radargram", () => ask("point")],
          ["Box on the radargram", () => ask("box")],
          [
            "This view",
            () => {
              const view = places.currentView();
              if (view) onPlace(view);
              else showProblem("The radargram is not in view.");
            },
          ],
        ],
        "pin",
        "Attach a place on the radargram",
      );
    }

    /* The place an entry is about: pressed, it is shown on the radargram. */
    function placeButton(entry) {
      const at = entry.place;
      if (!places) {
        const [first, last] = at.traces.map((trace) => Math.max(0, Math.round(trace)));
        const chip = el("span", "notes-place notes-place-draft");
        chip.append(icon("pin"), first === last ? `Trace ${first}` : `Traces ${first}–${last}`);
        return chip;
      }
      const why = places.whyNot(at);
      const node = button("", () => options.withMap(() => places.show(entry.id), false), "notes-place");
      node.append(icon("pin"), places.describe(at));
      node.disabled = Boolean(why);
      node.title = why || (at.current && at.current.message) || "Show it on the radargram";
      if (why) node.append(el("span", "notes-place-why", at.current && at.current.status === "outside" ? "not on this revision" : "cannot be shown"));
      return node;
    }

    async function load() {
      try {
        data = options.load ? await options.load() : await RIDAL.fetchJson(threadUrl(key));
        showProblem("");
      } catch (error) {
        showProblem(`Could not load the notes: ${error.message}`);
        return null;
      }
      render();
      if (options.onLoad) options.onLoad(data);
      return data;
    }

    /* Mark everything shown as read. Not for an archived thread. */
    async function markSeen() {
      if (!data || options.readOnly) return;
      const last = data.entries.length ? data.entries[data.entries.length - 1].id : 0;
      if (last <= data.seen) return;
      try {
        await RIDAL.fetchJson(threadUrl(key, "seen"), {
          method: "PUT",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ entry: last }),
        });
        data.seen = last;
        if (options.onChange) options.onChange(data);
      } catch {
        /* Only the unread marker depends on it; try again next time. */
      }
    }

    async function act(url, method, body) {
      try {
        await RIDAL.fetchJson(url, {
          method,
          headers: body ? { "Content-Type": "application/json" } : undefined,
          body: body ? JSON.stringify(body) : undefined,
        });
        showProblem("");
      } catch (error) {
        showProblem(error.message);
        return false;
      }
      await load();
      if (options.onChange) options.onChange(data);
      return true;
    }

    function setReplyTo(id) {
      replyTo = id;
      remember(replyKey, id == null ? "" : String(id));
    }

    async function send(kind) {
      const value = text.value.trim();
      if (!value || !data) return;
      post.disabled = true;
      asTask.disabled = true;
      status.textContent = "Posting…";
      const body = { text: value, kind };
      if (replyTo != null) body.reply_to = replyTo;
      if (place) body.place = place;
      const posted = await act(threadUrl(key), "POST", body);
      post.disabled = false;
      asTask.disabled = false;
      status.textContent = "";
      if (posted) {
        text.value = "";
        remember(draftKey, "");
        setReplyTo(null);
        setPlace(null);
        render();
        list.scrollTop = list.scrollHeight;
        await markSeen();
      }
    }

    /* Show entry `id`, wherever it is in the feed, and mark it for a
     * moment so the eye finds it. */
    function jump(id) {
      let node = list.querySelector(`[data-entry="${id}"]`);
      if (!node && onlyOpen) {
        onlyOpen = false;
        filter.checked = false;
        render();
        node = list.querySelector(`[data-entry="${id}"]`);
      }
      if (!node) return;
      node.scrollIntoView({ block: "center", behavior: "smooth" });
      node.classList.remove("note-flash");
      void node.offsetWidth;
      node.classList.add("note-flash");
    }

    function entryUrl(entry, ...rest) {
      return threadUrl(key, "entries", String(entry.id), ...rest);
    }

    /* A task's ✓: green while open and pressed to resolve, grey once
     * resolved and pressed to reopen. Shown to everyone, pressable by
     * whoever may. */
    function resolveToggle(entry) {
      const may = data.may;
      const mine = entry.by === data.you;
      if (!entry.resolved) {
        const node = iconButton("check", "Resolve", () => act(entryUrl(entry, "resolve"), "POST"), "note-resolve");
        if (!may.resolve || options.readOnly) {
          node.disabled = true;
          node.title = "Open task";
        }
        return node;
      }
      const node = iconButton("check", "Reopen", () => act(entryUrl(entry, "reopen"), "POST"), "note-resolve note-resolve-done");
      const by = `Resolved by ${entry.resolved.by}`;
      if (!(may.resolve || mine) || options.readOnly) {
        node.disabled = true;
        node.title = by;
      } else {
        node.title = `${by}. Reopen`;
      }
      node.setAttribute("aria-label", node.title);
      return node;
    }

    function actionsFor(entry) {
      const may = data.may;
      const mine = entry.by === data.you;
      const box = el("div", "notes-actions");
      if (entry.kind === "task" && !entry.deleted) box.append(resolveToggle(entry));
      if (options.readOnly || entry.deleted) return box;
      if (may.post) {
        const reply = button("", () => {
          setReplyTo(entry.id);
          render();
          text.focus();
        }, "notes-action notes-reply");
        reply.append(icon("reply"), "Reply");
        box.append(reply);
      }
      const items = [];
      if (mine && (may.post || may.blind)) {
        items.push([
          "Edit",
          () => {
            editing = entry.id;
            edit = { text: entry.text, place: undefined };
            render();
          },
        ]);
      }
      if (mine || may.moderate) {
        const to = entry.kind === "task" ? "note" : "task";
        items.push([`Make it a ${to}`, () => act(entryUrl(entry, "convert"), "POST", { kind: to })]);
        items.push([
          "Delete",
          () => {
            if (window.confirm("Delete this entry? A line saying you deleted it stays.")) {
              act(entryUrl(entry), "DELETE");
            }
          },
        ]);
      }
      if (items.length) box.append(entryMenu(items));
      return box;
    }

    /* Editing in place: the text becomes a box, and Save and Cancel take
     * the place of the entry's actions until it is done. */
    function editorFor(entry) {
      const form = el("form", "notes-edit");
      const area = el("textarea", "notes-text");
      area.rows = 3;
      area.value = edit.text;
      area.addEventListener("input", () => {
        edit.text = area.value;
      });
      const save = el("button", "notes-post", "Save");
      save.type = "submit";
      const row = el("div", "notes-edit-row");
      row.append(
        save,
        button("Cancel", () => {
          editing = null;
          render();
        }, "notes-cancel"),
      );
      form.append(area);
      if (places) {
        const setEdited = (value) => {
          edit.place = value;
          render();
        };
        const now = edit.place === undefined ? entry.place : edit.place;
        if (now) {
          const line = el("div", "notes-place-line");
          line.append(placeChip(now, () => setEdited(null)));
          form.append(line);
        }
        row.append(placeMenu(setEdited));
      }
      form.append(row);
      form.addEventListener("submit", async (event) => {
        event.preventDefault();
        const body = { text: edit.text };
        if (edit.place !== undefined) body.place = edit.place;
        if (await act(entryUrl(entry), "PATCH", body)) {
          editing = null;
          render();
        }
      });
      queueMicrotask(() => {
        area.focus();
        form.scrollIntoView({ block: "nearest" });
      });
      return form;
    }

    function noteNode(entry, current, byId) {
      const classes = ["note"];
      if (entry.kind === "task") classes.push("note-task");
      if (entry.resolved) classes.push("note-resolved");
      const isNew = !options.readOnly && entry.id > data.seen && entry.by !== data.you;
      if (isNew) classes.push("note-new");
      const node = el("article", classes.join(" "));
      node.dataset.entry = String(entry.id);

      const head = el("div", "note-head");
      const who = el("span", "note-who");
      const kind = icon(entry.kind === "task" ? "task" : "note", `note-kind note-kind-${entry.kind}`);
      kind.title = entry.kind === "task" ? "Task" : "Note";
      kind.removeAttribute("aria-hidden");
      kind.setAttribute("role", "img");
      kind.setAttribute("aria-label", kind.title);
      who.append(avatar(entry.by), el("strong", null, entry.by || "Someone"), kind, timeOf(entry.at));
      if (isNew) who.append(el("span", "note-tag note-tag-new", "New"));
      if (entry.blind) {
        const tag = el("span", "note-tag", "Flagged");
        tag.title = "Posted by someone who does not read the notes here. They do not see replies.";
        who.append(tag);
      }
      if (entry.edited_at) {
        const tag = el("span", "note-tag note-tag-quiet", "edited");
        tag.title = absolute.format(new Date(entry.edited_at));
        who.append(tag);
      }
      if (current && entry.revision && entry.revision !== current && !entry.deleted) {
        const tag = el("span", "note-tag note-tag-quiet", "earlier revision");
        tag.title = `Written on revision ${shortRevision(entry.revision)}; the radargram has been reprocessed since.`;
        who.append(tag);
      }
      head.append(who);
      if (editing !== entry.id) head.append(actionsFor(entry));
      node.append(head);

      if (entry.reply_to != null) {
        const quote = button("", () => jump(entry.reply_to), "note-quote");
        quote.title = "Show the original";
        quote.append(quoteOf(byId.get(entry.reply_to), quote));
        node.append(quote);
      }
      if (entry.deleted) {
        node.append(el("p", "note-deleted", `Deleted by ${entry.deleted.by}`));
      } else if (editing === entry.id) {
        node.append(editorFor(entry));
      } else {
        const body = el("div", "note-body");
        // Rendered by the server from Markdown with raw HTML escaped and
        // unsafe link targets removed, as the project description is.
        body.innerHTML = entry.html;
        node.append(body);
        if (entry.place) node.append(placeButton(entry));
      }
      return node;
    }

    function render() {
      if (!data) return;
      // A feed that was read to its end stays at its end when it is drawn
      // again; one scrolled back stays where it was.
      const atEnd = !drawn || list.scrollHeight - list.scrollTop - list.clientHeight < 24;
      const scrolled = list.scrollTop;
      const entries = data.entries;
      const byId = new Map(entries.map((entry) => [entry.id, entry]));
      const current = currentRevision(entries);
      filterRow.hidden = !entries.some((entry) => entry.kind === "task");

      list.replaceChildren();
      let run = [];
      const flush = () => {
        if (run.length === 1) list.append(eventLine(run[0], byId, jump));
        else if (run.length > 1) list.append(revisionRun(run, byId));
        run = [];
      };
      for (const entry of entries) {
        if (onlyOpen && !(entry.kind === "task" && !entry.resolved && !entry.deleted)) continue;
        if (entry.kind === "event") {
          if (entry.event && entry.event.type === "revised" && entry.event.how !== "added") {
            run.push(entry);
            continue;
          }
          flush();
          list.append(eventLine(entry, byId, options.readOnly ? null : jump));
          continue;
        }
        flush();
        list.append(noteNode(entry, current, byId));
      }
      flush();
      if (!list.childElementCount) {
        list.append(
          el(
            "p",
            "empty",
            onlyOpen ? "No open tasks." : data.may.read ? "Nothing here yet." : "You have not flagged anything here.",
          ),
        );
      }
      list.scrollTop = atEnd ? list.scrollHeight : scrolled;
      drawn = true;

      // The composer says what posting here will do.
      const may = data.may;
      composer.hidden = options.readOnly || !(may.post || may.blind);
      blindLine.hidden = !may.blind;
      const target = replyTo != null ? byId.get(replyTo) : null;
      if (target && !target.deleted && target.kind !== "event") {
        replyLine.style.removeProperty("--person-hue");
        replyLine.replaceChildren(
          quoteOf(target, replyLine),
          iconButton("close", "Not a reply", () => {
            setReplyTo(null);
            render();
          }, "note-quote-close"),
        );
        replyLine.hidden = false;
      } else {
        if (replyTo != null) setReplyTo(null);
        replyLine.hidden = true;
      }
    }

    drawPlaceLine();
    return { load, markSeen, jump, get data() { return data; } };
  }

  /* The one-line view of a thread: counts and the latest thing said. */
  function glance(data) {
    const said = data.entries.filter((entry) => entry.kind !== "event" && !entry.deleted);
    const open = said.filter((entry) => entry.kind === "task" && !entry.resolved);
    const unread = said.some((entry) => entry.id > data.seen && entry.by !== data.you);
    const parts = [];
    if (!said.length) parts.push(data.may.read ? "No notes yet" : "Nothing flagged");
    else parts.push(`${said.length} ${said.length === 1 ? "note" : "notes"}`);
    if (open.length) parts.push(`${open.length} open ${open.length === 1 ? "task" : "tasks"}`);
    const box = el("span");
    box.append(parts.join(" · "));
    if (unread) box.append(" ", el("span", "note-tag note-tag-new", "New"));
    const latest = said[said.length - 1];
    if (latest) box.append(el("span", "notes-latest", ` — ${latest.by}: ${snippet(latest.text, 60)}`));
    return box;
  }

  /* The viewer's box, beside the title. */
  async function mountBox(box) {
    const key = box.dataset.notesThread;
    const toggle = el("button", "notes-toggle", "Notes");
    toggle.type = "button";
    toggle.setAttribute("aria-expanded", "false");
    const line = el("span", "notes-glance");
    // On a phone the open box is a sheet over the page, like a chat: the
    // feed scrolls on its own and the page under it stays put.
    const close = iconButton("close", "Close the notes", () => setOpen(false), "notes-sheet-close");
    const bar = el("div", "notes-bar");
    bar.append(toggle, line, close);
    const body = el("div", "notes-body");
    body.hidden = true;
    box.replaceChildren(bar, body);

    let first;
    try {
      first = await RIDAL.fetchJson(threadUrl(key));
    } catch (error) {
      // Refused: this person does not see notes here, which is a setting,
      // not a fault.
      if (error.status === 401 || error.status === 403 || error.status === 409) return;
      throw error;
    }
    if (!first.may.read && !first.may.blind) return;
    toggle.textContent = first.may.read ? "Notes" : "Flag a problem";

    const phone = window.matchMedia("(max-width: 40rem)");
    const places = window.RIDAL_PLACES;
    /* Run `task` with the radargram in sight: on a phone the open box covers
     * it, so it closes first, and opens again after when `reopen`. */
    async function withMap(task, reopen = true) {
      const covers = phone.matches && !body.hidden;
      if (covers) await setOpen(false);
      const result = await task();
      if (covers && reopen) await setOpen(true);
      return result;
    }
    const onLoad = (data) => places && places.setEntries(data.entries, openAt);
    const thread = Thread(body, key, {
      onChange: (data) => line.replaceChildren(glance(data)),
      onLoad,
      places,
      withMap,
    });
    line.replaceChildren(glance(first));
    box.hidden = false;

    /* Open the box at one entry, as a pin or a link does. */
    async function openAt(id) {
      if (body.hidden) await setOpen(true);
      thread.jump(id);
    }
    let timer = null;
    async function refresh() {
      const data = await thread.load();
      if (data) {
        line.replaceChildren(glance(data));
        await thread.markSeen();
      }
    }
    async function setOpen(open) {
      body.hidden = !open;
      toggle.setAttribute("aria-expanded", String(open));
      box.classList.toggle("notes-box-open", open);
      document.documentElement.classList.toggle("notes-sheet-open", open);
      if (!phone.matches) remember(OPEN_KEY, open ? "1" : "");
      clearInterval(timer);
      timer = null;
      if (!open) return;
      await refresh();
      timer = setInterval(() => {
        if (!document.hidden) refresh();
      }, POLL_MS);
    }
    toggle.addEventListener("click", () => setOpen(body.hidden));
    document.addEventListener("visibilitychange", () => {
      if (!document.hidden && !body.hidden) refresh();
    });
    // Remembered open only where it sits beside the radargram: on a phone
    // it would cover it on every visit.
    const linked = /^#note-(\d+)$/.exec(window.location.hash);
    onLoad(first);
    if (linked) {
      const id = Number(linked[1]);
      await openAt(id);
      box.scrollIntoView({ block: "nearest" });
      const entry = first.entries.find((e) => e.id === id);
      if (places && entry && entry.place && !places.whyNot(entry.place)) {
        await withMap(() => places.show(id), false);
      }
    } else if (window.location.hash === "#notes" || (!phone.matches && recall(OPEN_KEY) === "1")) {
      await setOpen(true);
      if (window.location.hash === "#notes") box.scrollIntoView({ block: "nearest" });
    }
  }

  /* -- The catalog -------------------------------------------------------- */

  let dialog = null;

  /* The badge for one thread: open tasks if any, else how many notes, and
   * a dot when someone else said something since you last looked. */
  function fillBadge(node, summary) {
    if (!summary || (!summary.notes && !summary.open_tasks)) {
      node.hidden = true;
      return;
    }
    node.replaceChildren();
    const words = summary.open_tasks
      ? `${summary.open_tasks} open`
      : `${summary.notes} ${summary.notes === 1 ? "note" : "notes"}`;
    node.append(words);
    node.classList.toggle("notes-badge-unread", summary.unread);
    node.classList.toggle("notes-badge-tasks", summary.open_tasks > 0);
    node.title = [
      `${summary.notes} ${summary.notes === 1 ? "note" : "notes"}`,
      `${summary.open_tasks} open ${summary.open_tasks === 1 ? "task" : "tasks"}`,
      summary.unread ? "something new since you last looked" : null,
      summary.orphaned ? "about something no longer in the catalog" : null,
    ]
      .filter(Boolean)
      .join(", ");
    node.hidden = false;
  }

  async function refreshCatalog() {
    let summary;
    try {
      summary = await RIDAL.fetchJson(RIDAL.apiPath("notes", "summary"));
    } catch (error) {
      if (error.status === 401 || error.status === 403 || error.status === 409) return null;
      throw error;
    }
    const byThread = new Map(summary.threads.map((thread) => [thread.thread, thread]));
    for (const node of document.querySelectorAll("[data-notes-badge]")) {
      fillBadge(node, byThread.get(node.dataset.notesBadge));
    }
    // Group and project threads are for the people who read notes: a blind
    // post goes to a radargram.
    for (const node of document.querySelectorAll("[data-notes-open]")) {
      node.hidden = !summary.may.read;
    }
    // The catalog filters and counts by it.
    document.dispatchEvent(new CustomEvent("ridal:notes-summary", { detail: summary }));
    return summary;
  }

  function recentList(entries) {
    const box = el("ol", "notes-recent");
    if (!entries.length) box.append(el("li", "empty", "Nothing yet."));
    const byThread = new Map();
    for (const { thread, entry } of entries) {
      if (!byThread.has(thread)) byThread.set(thread, new Map());
      byThread.get(thread).set(entry.id, entry);
    }
    for (const { thread, entry } of entries) {
      const item = el("li");
      const href = threadLink(thread, entry.id);
      const where = href ? el("a", "notes-recent-thread", threadLabel(thread)) : el("span", "notes-recent-thread", threadLabel(thread));
      if (href) where.href = href;
      item.append(timeOf(entry.at), " ", where, " ");
      if (entry.kind === "event") {
        const words = el("span", "notes-event-inline");
        words.append(icon(eventIcon(entry.event)), ...eventText(entry, byThread.get(thread)));
        item.append(words);
      } else if (entry.deleted) {
        item.append(el("span", "note-deleted", `Deleted by ${entry.deleted.by}`));
      } else {
        const kind = icon(entry.kind === "task" ? "task" : "note", `note-kind note-kind-${entry.kind}`);
        if (entry.resolved) kind.classList.add("note-kind-done");
        kind.title = entry.kind === "task" ? (entry.resolved ? "Resolved task" : "Open task") : "Note";
        item.append(avatar(entry.by), el("strong", null, entry.by), kind, ` ${snippet(entry.text, 120)}`);
        if (entry.place) {
          const pin = icon("pin", "notes-recent-pin");
          pin.title = "Marked on the radargram";
          item.append(" ", pin);
        }
      }
      box.append(item);
    }
    return box;
  }

  /* The radargrams of a group's section on the page that have notes, with
   * their counts, newest activity first. */
  function groupRadargrams(section, summary) {
    const byThread = new Map(((summary && summary.threads) || []).map((thread) => [thread.thread, thread]));
    const rows = [];
    for (const badge of section.querySelectorAll('[data-notes-badge^="radargram:"]')) {
      const thread = byThread.get(badge.dataset.notesBadge);
      if (!thread || !(thread.notes || thread.open_tasks)) continue;
      const title = badge.closest(".radargram")?.querySelector(".radargram-title")?.textContent.trim();
      rows.push({ thread, href: badge.href, title: title || threadLabel(thread.thread) });
    }
    if (!rows.length) return el("p", "empty", "No radargram in this group has notes.");
    rows.sort((a, b) => String(b.thread.last_activity || "").localeCompare(String(a.thread.last_activity || "")));
    const box = el("ul", "notes-recent notes-group-radargrams");
    for (const { thread, href, title } of rows) {
      const item = el("li");
      const link = el("a", "notes-recent-thread", title);
      link.href = href;
      const badge = el("span", "notes-badge");
      fillBadge(badge, thread);
      item.append(link, " ", badge);
      if (thread.last_activity) item.append(" ", timeOf(thread.last_activity));
      box.append(item);
    }
    return box;
  }

  function archiveTable(archived, onView, onRestore) {
    if (!archived.length) return el("p", "empty", "No removed radargram has notes in the archive.");
    const rows = archived.map((item) => {
      const row = el("tr");
      const removal = item.removal.replace(/T(\d\d)-(\d\d)-(\d\d)/, "T$1:$2:$3");
      const when = el("td");
      when.append(Number.isNaN(Date.parse(removal)) ? item.removal : timeOf(removal));
      const actions = el("td");
      actions.append(button("View", () => onView(item)), " ", button("Restore", () => onRestore(item)));
      row.append(el("td", null, item.radargram_id), when, el("td", null, String(item.notes)), el("td", null, String(item.open_tasks)), actions);
      return row;
    });
    const head = el("thead");
    const headRow = el("tr");
    for (const name of ["Radargram", "Removed", "Notes", "Open tasks", ""]) headRow.append(el("th", null, name));
    head.append(headRow);
    const body = el("tbody");
    body.append(...rows);
    return RIDAL.scrollingTable("notes-archive", head, body);
  }

  /* The dialog for a group's or the project's notes. The project's also
   * has the recent activity of every thread and, for an administrator, the
   * archive of removed radargrams' notes. */
  function openDialog(key, title, summary, options = {}) {
    if (!dialog) {
      dialog = el("dialog", "notes-dialog");
      dialog.addEventListener("close", () => refreshCatalog());
      // As in the box: typing must not reach the page's shortcuts. Escape
      // still closes the dialog: that is the browser's default action, which
      // stopping propagation leaves alone.
      dialog.addEventListener("keydown", (event) => event.stopPropagation());
      document.body.append(dialog);
    }
    const heading = el("h2", null, title);
    const tabs = el("div", "notes-tabs");
    const panel = el("div", "notes-panel");
    const close = button("Close", () => dialog.close(), "notes-close");
    dialog.replaceChildren(heading, tabs, panel, close);

    const show = (name, draw) => {
      for (const tab of tabs.children) tab.setAttribute("aria-pressed", String(tab.dataset.tab === name));
      panel.replaceChildren();
      draw(panel);
    };
    const tab = (name, label, draw) => {
      const node = button(label, () => show(name, draw), "notes-tab");
      node.dataset.tab = name;
      tabs.append(node);
    };
    const drawThread = async (host) => {
      const thread = Thread(host, key);
      await thread.load();
      await thread.markSeen();
    };
    tab("thread", key === "project" ? "Project notes" : "Notes", drawThread);
    if (key.startsWith("group:") && options.section) {
      tab("radargrams", "Radargrams", (host) => {
        host.append(el("p", "hint", "Notes on the radargrams in this group. Each opens in the viewer."));
        host.append(groupRadargrams(options.section, summary));
      });
    }
    if (key === "project") {
      tab("recent", "Recent", async (host) => {
        host.append(el("p", "hint", "The latest in every thread you can read, newest first. Radargram threads open in the viewer."));
        try {
          const recent = await RIDAL.fetchJson(`${RIDAL.apiPath("notes", "recent")}?limit=100`);
          host.append(recentList(recent.entries));
        } catch (error) {
          host.append(el("p", "warning", `Could not load recent notes: ${error.message}`));
        }
      });
      if (summary && summary.may.moderate) {
        const drawArchive = async (host) => {
          host.replaceChildren(
            el("p", "hint", "Notes of radargrams that were removed. Restore them once the radargram is back; they go before anything written there since."),
          );
          const problem = el("p", "warning");
          problem.hidden = true;
          host.append(problem);
          let archive;
          try {
            archive = await RIDAL.fetchJson(RIDAL.apiPath("notes", "archive"));
          } catch (error) {
            problem.textContent = `Could not load the archive: ${error.message}`;
            problem.hidden = false;
            return;
          }
          const preview = el("div", "notes-archive-preview");
          host.append(
            archiveTable(
              archive.archived,
              async (item) => {
                preview.replaceChildren(el("h3", null, `${item.radargram_id}, as it was removed`));
                const body = el("div");
                preview.append(body);
                const thread = Thread(body, `radargram:${item.radargram_id}`, {
                  readOnly: true,
                  load: async () => {
                    const archived = await RIDAL.fetchJson(RIDAL.apiPath("notes", "archive", item.radargram_id, item.removal));
                    return { entries: archived.entries, seen: 0, you: null, may: { read: true } };
                  },
                });
                await thread.load();
              },
              async (item) => {
                try {
                  await RIDAL.fetchJson(RIDAL.apiPath("notes", "archive", item.radargram_id, item.removal, "restore"), { method: "POST" });
                } catch (error) {
                  problem.textContent = error.message;
                  problem.hidden = false;
                  return;
                }
                await drawArchive(host);
              },
            ),
            preview,
          );
        };
        tab("archive", "Archived", drawArchive);
      }
    }
    if (tabs.children.length < 2) tabs.hidden = true;
    show("thread", drawThread);
    dialog.showModal();
  }

  async function mountCatalog() {
    const summary = await refreshCatalog();
    if (!summary) return;
    for (const node of document.querySelectorAll("[data-notes-open]")) {
      node.addEventListener("click", async () => {
        const key = node.dataset.notesOpen;
        const title = node.dataset.notesTitle ? `Notes on ${node.dataset.notesTitle}` : "Project notes";
        openDialog(key, title, await refreshCatalog(), { section: node.closest(".group") });
      });
    }
  }

  const box = document.getElementById("notes-box");
  if (box) mountBox(box).catch((error) => console.error(error));
  if (document.querySelector("[data-notes-badge], [data-notes-open]")) {
    mountCatalog().catch((error) => console.error(error));
  }
})();
