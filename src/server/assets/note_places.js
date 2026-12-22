/* Where on the radargram a note is about (#593): marking a place, showing
 * one, and the pins that show them all.
 *
 * Loaded by the viewer before notes.js, which holds the notes and calls this
 * through `window.RIDAL_PLACES`. This file knows the map and nothing about
 * threads; notes.js knows threads and nothing about the map.
 *
 * Nothing is drawn unasked: someone else's "what is this?" at a reflector
 * steers whoever has not picked it yet. The pins start off on every load and
 * are switched on in the layer panel; pressing a note's own place shows that
 * one. */
(function () {
  "use strict";

  const CFG = window.RIDAL_VIEWER;
  const map = window.RIDAL_MAP;
  const container = map.getContainer();
  const PANE = "note-places";
  // Above the picks' lines (402) and below their handles (600), so a pin
  // never covers what is being edited.
  map.createPane(PANE).style.zIndex = 550;
  const layer = L.layerGroup().addTo(map);

  let entries = [];
  let onOpen = null;
  let pins = false;
  let shown = null;
  let before = null;
  let banner = null;
  let cancelMarking = null;

  const clamp = (value, low, high) => Math.min(Math.max(value, low), high);
  // Index `i` is the centre of a pixel, so `n` of them reach from -0.5 to
  // n - 0.5 (#509).
  const clip = ([a, b], n) => [clamp(Math.min(a, b), -0.5, n - 0.5), clamp(Math.max(a, b), -0.5, n - 0.5)];

  /* An entry's place on the revision this page shows, or null when it has
   * none here. A page left open through a reprocessing shows the old one. */
  function placeOf(entry) {
    const current = entry && entry.place && entry.place.current;
    return current && current.traces && current.revision === CFG.revisionId ? current : null;
  }

  const number = (value) => Math.round(value).toLocaleString("en").replace(/,/g, " ");

  /* "Point at trace 1 204", for a stored place or one being written. */
  function describe(place) {
    const at = place.current && place.current.traces ? place.current : place;
    const [first, last] = at.traces;
    if (place.shape === "point") return `Point at trace ${number(first)}`;
    return `${place.display ? "View" : "Box"}, traces ${number(Math.max(0, first))}–${number(last)}`;
  }

  /* Why a place cannot be shown, or null when it can. */
  function whyNot(place) {
    if (placeOf({ place })) return null;
    if (place.current && place.current.revision !== CFG.revisionId) {
      return "The radargram has been reprocessed since this page was opened. Reload the page to see this place.";
    }
    return (place.current && place.current.message) || "This place cannot be shown.";
  }

  // --- Drawing -------------------------------------------------------------

  /* An extent's outline. Its top and bottom are samples, so in the
   * topographic view they follow the surface and need more than corners. */
  function outline({ traces: [t0, t1], samples: [s0, s1] }) {
    const steps = window.RIDAL_GEOMETRY.view === "topo" ? clamp(Math.ceil(t1 - t0), 1, 200) : 1;
    const along = Array.from({ length: steps + 1 }, (_, i) => t0 + ((t1 - t0) * i) / steps);
    return [
      ...along.map((t) => window.RIDAL_TO_LATLNG(t, s0)),
      ...along.reverse().map((t) => window.RIDAL_TO_LATLNG(t, s1)),
    ];
  }

  /* The window a view was taken from: level, as `extentBetween` read it at
   * the middle trace, where the outline follows the surface. */
  function windowOf({ traces: [t0, t1], samples }) {
    const [top, bottom] = samples.map((s) => window.RIDAL_TO_LATLNG((t0 + t1) / 2, s).lat);
    const [left, right] = [t0, t1].map((t) => window.RIDAL_TO_LATLNG(t, samples[0]).lng);
    return L.latLngBounds([top, left], [bottom, right]);
  }

  function drawEntry(entry, isShown) {
    const at = placeOf(entry);
    if (!at) return;
    const state = isShown ? " is-shown" : "";
    const point = entry.place.shape === "point";
    if (!point) {
      // Not interactive: a box over the picks must not take their clicks.
      L.polygon(outline(at), {
        pane: PANE,
        className: `note-place-box${state}`,
        interactive: false,
        fill: false,
      }).addTo(layer);
    }
    const label = `${entry.kind === "task" ? "Task" : "Note"} by ${entry.by || "someone"}: ${entry.text}`;
    const marker = L.marker(window.RIDAL_TO_LATLNG(at.traces[0], at.samples[0]), {
      pane: PANE,
      keyboard: true,
      title: label.length > 160 ? `${label.slice(0, 159)}…` : label,
      alt: label.slice(0, 80),
      icon: L.divIcon({
        className: `note-pin note-pin-${entry.kind}${entry.resolved ? " note-pin-done" : ""}${state}`,
        html: '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M12 23C7 16 4 12.5 4 9a8 8 0 0 1 16 0c0 3.5-3 7-8 14z"/><circle cx="12" cy="9" r="3"/></svg>',
        iconSize: [24, 24],
        iconAnchor: [12, 23],
      }),
    });
    marker.on("click", () => onOpen && onOpen(entry.id));
    marker.addTo(layer);
  }

  function redraw() {
    layer.clearLayers();
    for (const entry of entries) {
      if (entry.id === shown) continue;
      if (pins) drawEntry(entry, false);
    }
    const entry = entries.find((e) => e.id === shown);
    if (entry) drawEntry(entry, true);
  }

  // --- The banner ----------------------------------------------------------

  function setBanner(text, buttons) {
    if (banner) banner.remove();
    banner = null;
    if (!text) return;
    banner = document.createElement("div");
    banner.className = "figure-draw-banner note-place-banner";
    banner.setAttribute("role", "status");
    const words = document.createElement("span");
    words.textContent = text;
    banner.append(words);
    for (const [label, onClick] of buttons) {
      const node = document.createElement("button");
      node.type = "button";
      node.textContent = label;
      node.addEventListener("click", onClick);
      banner.append(node);
    }
    L.DomEvent.disableClickPropagation(banner);
    container.append(banner);
  }

  // --- How the radargram is displayed --------------------------------------

  const profileSelect = document.getElementById("profile-select");
  const scaleSelect = document.getElementById("xscale-select");
  const change = (select) => select.dispatchEvent(new Event("change"));

  function display() {
    return {
      profile: profileSelect.value,
      x_scale: Number(scaleSelect.value) || 1,
      topographic: window.RIDAL_GEOMETRY.view === "topo",
      ...window.RIDAL_DISPLAY.get(),
    };
  }

  /* Display the radargram as `wanted` says. Returns what could not be done,
   * as sentences. The adjustment is applied without being remembered: it is
   * the note's, not this reader's. */
  async function applyDisplay(wanted) {
    const problems = [];
    const has = [...profileSelect.options].some((o) => o.value === wanted.profile);
    if (!has) {
      problems.push(`The render profile '${wanted.profile}' is not available to you, so yours is kept.`);
    } else if (profileSelect.value !== wanted.profile) {
      profileSelect.value = wanted.profile;
      change(profileSelect);
    }
    if (has) window.RIDAL_DISPLAY.set(wanted);
    const scale = [...scaleSelect.options].find((o) => Math.abs(Number(o.value) - wanted.x_scale) < 1e-9);
    if (scale && !scale.selected) {
      scaleSelect.value = scale.value;
      change(scaleSelect);
    }
    if (!(await window.RIDAL_SET_TOPO(wanted.topographic))) {
      problems.push("Topographic correction is not available.");
    }
    return problems;
  }

  // --- Showing one place ---------------------------------------------------

  function forget() {
    shown = null;
    before = null;
    setBanner(null);
    redraw();
  }

  async function goBack() {
    const was = before;
    forget();
    if (!was) return;
    if (was.display) await applyDisplay(was.display);
    window.RIDAL_EXACTLY(() => map.setView(was.center, was.zoom, { animate: false }));
  }

  async function show(id) {
    const entry = entries.find((e) => e.id === id);
    const at = placeOf(entry);
    if (!at) return;
    if (cancelMarking) cancelMarking();
    const view = entry.place.display;
    // From one place to the next, Back still goes to where the reader was
    // before the first.
    if (!before) before = { center: map.getCenter(), zoom: map.getZoom(), display: null };
    if (view && !before.display) before.display = display();
    shown = id;
    const problems = view ? await applyDisplay(view) : [];
    if (entry.place.shape === "point") {
      const point = window.RIDAL_TO_LATLNG(at.traces[0], at.samples[0]);
      window.RIDAL_EXACTLY(() => map.setView(point, map.getZoom(), { animate: false }));
    } else {
      const bounds = view ? windowOf(at) : L.latLngBounds(outline(at)).pad(0.15);
      window.RIDAL_EXACTLY(() => map.fitBounds(bounds, { animate: false }));
    }
    redraw();
    const words = [`${describe(entry.place)}, by ${entry.by || "someone"}.`, at.message, ...problems];
    setBanner(words.filter(Boolean).join(" "), [
      ["Back", () => goBack()],
      ["Close", forget],
    ]);
    container.scrollIntoView({ block: "nearest" });
  }

  // --- Marking a place -----------------------------------------------------

  /* A place on what the map shows between two of its corners. Samples are
   * taken at the middle trace: in the topographic view a level line crosses
   * a different sample at each. Null when that is off the radargram. */
  function extentBetween(a, b, shownAs) {
    const middle = (a.lng + b.lng) / 2;
    const index = window.RIDAL_TO_INDEX;
    const traces = clip([index(a)[0], index(b)[0]], CFG.sourceWidth);
    const samples = clip([index(L.latLng(a.lat, middle))[1], index(L.latLng(b.lat, middle))[1]], CFG.sourceHeight);
    if (!(traces[1] > traces[0]) || !(samples[1] > samples[0])) return null;
    return { shape: "extent", revision: CFG.revisionId, traces, samples, ...(shownAs ? { display: shownAs } : {}) };
  }

  function pointAt(latlng) {
    const [trace, sample] = window.RIDAL_TO_INDEX(latlng);
    const inside = (value, n) => value >= -0.5 && value <= n - 0.5;
    if (!inside(trace, CFG.sourceWidth) || !inside(sample, CFG.sourceHeight)) return null;
    return { shape: "point", revision: CFG.revisionId, traces: [trace, trace], samples: [sample, sample] };
  }

  function currentView() {
    const bounds = map.getBounds();
    return extentBetween(bounds.getNorthWest(), bounds.getSouthEast(), display());
  }

  /* Ask for a point or a box on the radargram. Resolves to the place, or to
   * null when it was called off.
   *
   * A sheet over the map takes the pointer rather than a mode the picker and
   * the trace panel would each have to know about: they never see the press,
   * so marking works beside a line that is half drawn. The wheel still
   * reaches the map, to zoom in on what is being marked. */
  function mark(kind) {
    if (cancelMarking) cancelMarking();
    setBanner(null);
    return new Promise((resolve) => {
      const sheet = document.createElement("div");
      sheet.className = "note-place-sheet";
      const ask =
        kind === "point" ? "Press where on the radargram the note is about." : "Drag a box around what the note is about.";
      let start = null;
      let box = null;

      const finish = (place) => {
        document.removeEventListener("keydown", key, true);
        cancelMarking = null;
        sheet.remove();
        if (box) box.remove();
        setBanner(null);
        resolve(place);
      };
      const cancel = () => finish(null);
      cancelMarking = cancel;
      const key = (event) => {
        if (event.key !== "Escape") return;
        // Captured, so it does not also abandon a line being picked.
        event.preventDefault();
        event.stopPropagation();
        cancel();
      };
      const say = (text) => setBanner(text, [["Cancel", cancel]]);
      const at = (event) => map.mouseEventToLatLng(event);
      const again = () => say(`That is not on the radargram. ${ask}`);

      for (const type of ["mousedown", "mouseup", "click", "dblclick", "touchstart", "touchend", "pointerdown", "pointerup"]) {
        sheet.addEventListener(type, (event) => event.stopPropagation());
      }
      sheet.addEventListener("pointerdown", (event) => {
        if (!event.isPrimary || event.button !== 0) return;
        event.preventDefault();
        sheet.setPointerCapture(event.pointerId);
        start = { latlng: at(event), x: event.clientX, y: event.clientY };
      });
      sheet.addEventListener("pointermove", (event) => {
        if (!start || !event.isPrimary || kind === "point") return;
        const bounds = [start.latlng, at(event)];
        if (box) box.setBounds(bounds);
        else {
          box = L.rectangle(bounds, { pane: PANE, className: "note-place-box is-shown", interactive: false, fill: false }).addTo(map);
        }
      });
      sheet.addEventListener("pointercancel", () => {
        start = null;
        if (box) box.remove();
        box = null;
      });
      sheet.addEventListener("pointerup", (event) => {
        if (!start || !event.isPrimary) return;
        const from = start;
        start = null;
        if (box) box.remove();
        box = null;
        if (kind === "box" && Math.min(Math.abs(event.clientX - from.x), Math.abs(event.clientY - from.y)) < 4) {
          say(ask);
          return;
        }
        const place = kind === "point" ? pointAt(at(event)) : extentBetween(from.latlng, at(event));
        // After the click that follows this press, which would otherwise
        // land on the map once the sheet is gone.
        if (place) setTimeout(() => finish(place), 0);
        else again();
      });
      document.addEventListener("keydown", key, true);
      container.append(sheet);
      say(ask);
      container.scrollIntoView({ block: "nearest" });
    });
  }

  window.RIDAL_REDRAW_PLACES = redraw;
  window.RIDAL_PLACES = {
    describe,
    whyNot,
    mark,
    currentView,
    show,
    /* The entries to show, and what pressing a pin does. */
    setEntries(list, open) {
      const count = this.count;
      entries = list.filter((entry) => entry.place && !entry.deleted);
      onOpen = open;
      if (shown != null && !entries.some((entry) => entry.id === shown)) forget();
      else redraw();
      if (this.count !== count && window.RIDAL_RENDER_LAYER_PANEL) window.RIDAL_RENDER_LAYER_PANEL();
    },
    /* How many there are to show on this revision. */
    get count() {
      return entries.filter(placeOf).length;
    },
    get pins() {
      return pins;
    },
    set pins(on) {
      pins = on;
      redraw();
    },
  };
})();
