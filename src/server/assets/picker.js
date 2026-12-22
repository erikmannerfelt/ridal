/* Picking reflectors on the radargram (#102).
 *
 * First-party, embedded via assets.rs, loaded after viewer.js so `L`,
 * `RIDAL` and `window.RIDAL_VIEWER` all exist. Deliberately NOT under
 * assets/vendor/ -- scripts/vendor_leaflet.sh does `rm -rf` on that
 * directory.
 *
 * Built directly on Leaflet rather than on Leaflet.Draw. The interaction a
 * horizon picker needs is narrow -- extend a line, drag a vertex, undo,
 * finish, reassign, split -- while Leaflet.Draw brings a shape palette and
 * a modal toolbar that would mostly be hidden, and has been unmaintained
 * since before Leaflet 1.9.
 *
 * Coordinates: the map is L.CRS.Simple over the *viewer raster*, while
 * picks are stored in source trace/sample index space, an index being the
 * centre of its pixel (#509). The conversion is viewer.js's, reached
 * through `window.RIDAL_TO_INDEX`/`RIDAL_TO_LATLNG`, since both are plain
 * scripts with no module boundary between them (#120: no build step).
 *
 * Touch first: the field device is a phone. Vertex handles are `L.marker`s,
 * not `L.circleMarker`s, because only markers are draggable and only they
 * get a real touch target. Every gesture works with one finger -- there is
 * no right-click and no hover anywhere in here.
 */

/* Everything below is wrapped in an IIFE. This is load-bearing, not style:
 * classic scripts share one global scope, so a top-level `const CFG` here
 * collided with viewer.js's own `const CFG` and made this entire file fail
 * to parse -- silently, taking every picking control with it. Nothing in
 * here may be declared at top level; reach other scripts through explicit
 * `window.*` properties instead. `assets.rs` has a test that catches a
 * recurrence. */
(function () {
  "use strict";

  const CFG = window.RIDAL_VIEWER;

  /** Split a line's coordinates at an interior vertex.
   *
   * Returns `[head, tail]`, or `null` if the index is not interior.
   *
   * The split vertex belongs to **both** halves. A horizon split into two
   * lines should still cover every position it covered before; dropping the
   * shared vertex from one side would leave a gap exactly where the user
   * tapped. So the vertex count goes up by one -- that is the split, not a
   * duplicated line.
   *
   * Splitting at an end is refused rather than clamped, because it would
   * leave a one-vertex "line", which is not a line and cannot be exported.
   */
  function splitCoordinates(coordinates, vertexIndex) {
    if (vertexIndex <= 0 || vertexIndex >= coordinates.length - 1) return null;
    return [
      coordinates.slice(0, vertexIndex + 1),
      coordinates.slice(vertexIndex),
    ];
  }

  /** Split a line at a new vertex inside segment `segmentIndex` (#360).
   *
   * `vertex` is inserted between `coordinates[segmentIndex]` and the vertex
   * after it, and becomes the vertex both halves share -- exactly as if it
   * had been there and `splitCoordinates` had been asked to split at it. So
   * the vertex count goes up by two: one for the insert, one for the split.
   *
   * Returns `null` for a segment the line does not have. The new vertex is
   * always interior, so there is no end to refuse.
   */
  function splitCoordinatesOnSegment(coordinates, segmentIndex, vertex) {
    if (segmentIndex < 0 || segmentIndex >= coordinates.length - 1) return null;
    return splitCoordinates(
      [
        ...coordinates.slice(0, segmentIndex + 1),
        vertex,
        ...coordinates.slice(segmentIndex + 1),
      ],
      segmentIndex + 1,
    );
  }

  /** Every place a line passes through `trace`, as
   * `[{ segmentIndex, vertex: [trace, sample] }]` (#360).
   *
   * The sample is interpolated between the segment's stored vertices, so the
   * vertex lies on the line as it is stored and exported -- not on the line
   * as drawn, which a display shift (`shiftAt`) can bend away from it.
   *
   * One entry for a line that is a function of trace; more for one that
   * doubles back, which only a layer allowing overhangs can hold. A segment
   * at a single trace is skipped: every sample on it is at that trace, so
   * the trace alone cannot say where on it a split belongs.
   */
  function crossingsAtTrace(coordinates, trace) {
    const crossings = [];
    for (let i = 0; i < coordinates.length - 1; i++) {
      const [t0, s0] = coordinates[i];
      const [t1, s1] = coordinates[i + 1];
      if (t0 === t1) continue;
      if (trace < Math.min(t0, t1) || trace > Math.max(t0, t1)) continue;
      const sample = s0 + ((trace - t0) / (t1 - t0)) * (s1 - s0);
      crossings.push({ segmentIndex: i, vertex: [trace, sample] });
    }
    return crossings;
  }

  /** Join two lines end to end.
   *
   * `aAtStart` / `bAtStart` say which end of each line is being joined.
   * Each line is oriented so the meeting ends face each other, then `a`'s
   * own endpoint is dropped and `b`'s is kept -- the two are near each
   * other but not identical, and keeping one of them is what makes this a
   * join rather than a line with a tiny kink in it.
   *
   * The result therefore has `a.length + b.length - 1` vertices. Anything
   * else means a vertex was duplicated or lost.
   *
   * The inverse of `splitCoordinates`, and deliberately as literal about
   * it: splitting at vertex `i` and rejoining the halves returns the
   * original line.
   */
  function joinCoordinates(a, b, aAtStart, bAtStart) {
    // Orient `a` so its joining end is last, and `b` so its joining end is
    // first. Reversing a line is not a change of interpretation -- it is
    // the same reflector recorded in the other direction.
    const head = aAtStart ? a.slice().reverse() : a.slice();
    const tail = bAtStart ? b.slice() : b.slice().reverse();
    return [...head.slice(0, -1), ...tail];
  }

  /** Every vertex at which a line stops advancing in trace.
   *
   * The client-side twin of `overhang_at` in `src/interp/checks.rs`, which
   * returns only the first. This returns all of them, because they are
   * drawn: a line that doubles back three times gets three markers, so the
   * problem is visible rather than merely described.
   *
   * Direction comes from the first and last vertex, matching the server, so
   * a line drawn right-to-left is not an overhang -- it is the same
   * interpretation recorded in the opposite order.
   */
  function overhangIndices(coordinates) {
    const traces = coordinates.map((c) => c[0]);
    if (traces.length < 2) return [];
    const descending = traces[traces.length - 1] < traces[0];
    const offending = [];
    for (let i = 1; i < traces.length; i++) {
      const advances = descending
        ? traces[i] < traces[i - 1]
        : traces[i] > traces[i - 1];
      if (!advances) offending.push(i);
    }
    return offending;
  }

  /** How close two samples at one trace must be to count as lines that
   * merely touch rather than a genuine duplicate (#207).
   *
   * The client-side twin of `TOUCH_TOLERANCE_SAMPLES` in
   * `src/interp/checks.rs`. */
  const TOUCH_TOLERANCE_SAMPLES = 1.0;

  /** Every vertex that shares its trace with another value on the same
   * layer (#207).
   *
   * The client-side twin of `duplicate_values` in `src/interp/checks.rs`,
   * which is the authority; this exists so the offending vertices can be
   * marked as they are drawn, the way `overhangIndices` marks an overhang.
   *
   * `lines` is `[{ coordinates, label }]`, and `warnsOnDuplicates(label)`
   * decides whether a layer participates. Two features that merely touch at
   * a shared endpoint are allowed -- their samples are within rounding --
   * but a single feature repeating a trace, or samples further apart than
   * `TOUCH_TOLERANCE_SAMPLES`, is a genuine second depth. Returns one entry
   * per offending vertex, so each can be marked.
   */
  function duplicateValues(lines, warnsOnDuplicates) {
    const byLayer = new Map();
    lines.forEach((line, lineIndex) => {
      if (!warnsOnDuplicates(line.label)) return;
      line.coordinates.forEach(([trace, sample], vertexIndex) => {
        if (typeof trace !== "number" || typeof sample !== "number") return;
        if (!byLayer.has(line.label)) byLayer.set(line.label, []);
        byLayer.get(line.label).push({ lineIndex, vertexIndex, trace, sample });
      });
    });

    const offending = [];
    for (const vertices of byLayer.values()) {
      const byTrace = new Map();
      for (const vertex of vertices) {
        if (!byTrace.has(vertex.trace)) byTrace.set(vertex.trace, []);
        byTrace.get(vertex.trace).push(vertex);
      }
      for (const [trace, group] of byTrace) {
        if (group.length < 2) continue;
        const oneFeature = group.every(
          (vertex) => vertex.lineIndex === group[0].lineIndex,
        );
        const samples = group.map((vertex) => vertex.sample);
        const spread = Math.max(...samples) - Math.min(...samples);
        if (!oneFeature && spread <= TOUCH_TOLERANCE_SAMPLES) continue;
        for (const vertex of group) {
          offending.push({
            lineIndex: vertex.lineIndex,
            vertexIndex: vertex.vertexIndex,
            trace,
            samples,
          });
        }
      }
    }
    return offending;
  }

  /** How much two features' trace spans may overlap before it is a violation
   * (#207).
   *
   * The client-side twin of `OVERLAP_TOLERANCE_TRACES` in
   * `src/interp/checks.rs`. One trace is allowed: a hand-drawn junction is
   * rarely exact, and a shared endpoint trace belongs to both lines. */
  const OVERLAP_TOLERANCE_TRACES = 1.0;

  /** Pairs of lines that cover the same traces where only one of them may:
   * two lines on one layer (#207), or two lines on mutually exclusive layers
   * (#208).
   *
   * The client-side twin of `overlapping_spans` in `src/interp/checks.rs`.
   * `duplicateValues` compares picked *vertices*; two lines drawn over the
   * same horizon rarely put a vertex on the exact same trace, so it stays
   * silent while the layer has two values over a range of positions. This
   * compares spans instead, which is the case that actually happens.
   *
   * `lines` is `[{ coordinates, label }]`. `participates(label)` decides
   * whether a layer is subject to the same-layer rule, and `exclusive(a, b)`
   * whether two distinct layers share an exclusivity group. The latter
   * ignores `participates`, as the server does: exclusivity is about which
   * layer covers a trace, not how many values it has there. Returns one entry
   * per offending pair: `{ lineIndexA, lineIndexB, fromTrace, toTrace,
   * exclusive }`, where `exclusive` says which rule it broke.
   */
  function overlappingSpans(lines, participates, exclusive) {
    const spans = [];
    lines.forEach((line, lineIndex) => {
      let min = Infinity;
      let max = -Infinity;
      for (const coordinate of line.coordinates) {
        const trace = coordinate[0];
        if (typeof trace !== "number") continue;
        if (trace < min) min = trace;
        if (trace > max) max = trace;
      }
      if (min > max) return;
      spans.push({ lineIndex, label: line.label, min, max });
    });

    const offending = [];
    spans.sort((a, b) => a.min - b.min);
    for (let i = 0; i < spans.length; i++) {
      for (let j = i + 1; j < spans.length; j++) {
        // Sorted by start: once one begins past this one's end there is
        // nothing further to compare it with.
        if (spans[j].min >= spans[i].max - OVERLAP_TOLERANCE_TRACES) break;
        const fromTrace = spans[j].min;
        const toTrace = Math.min(spans[i].max, spans[j].max);
        if (toTrace - fromTrace <= OVERLAP_TOLERANCE_TRACES) continue;
        const [a, b] = [spans[i].label, spans[j].label];
        let isExclusive;
        if (a === b) {
          if (!participates(a)) continue;
          isExclusive = false;
        } else if (a && b && exclusive(a, b)) {
          isExclusive = true;
        } else {
          continue;
        }
        offending.push({
          lineIndexA: spans[i].lineIndex,
          lineIndexB: spans[j].lineIndex,
          fromTrace,
          toTrace,
          exclusive: isExclusive,
        });
      }
    }
    return offending;
  }

  /** The sample a line has at `trace`, interpolated along the segment that
   * spans it, or null. */
  function sampleAtTrace(coordinates, trace) {
    for (let i = 0; i < coordinates.length - 1; i++) {
      const [t0, s0] = coordinates[i];
      const [t1, s1] = coordinates[i + 1];
      if (typeof t0 !== "number" || typeof t1 !== "number") continue;
      if (trace < Math.min(t0, t1) || trace > Math.max(t0, t1)) continue;
      if (t1 === t0) return (s0 + s1) / 2;
      return s0 + ((trace - t0) / (t1 - t0)) * (s1 - s0);
    }
    return null;
  }

  /** The part of a line between two traces, as `[trace, sample]` points.
   *
   * Segment by segment, so a line that doubles back contributes each piece
   * it has in the range rather than one wrong interpolation across the whole
   * span. Endpoints are interpolated so the drawn band starts and ends
   * exactly at `from` and `to`. */
  function clipToTrace(coordinates, from, to) {
    const clipped = [];
    for (let i = 0; i < coordinates.length - 1; i++) {
      const [t0] = coordinates[i];
      const [t1] = coordinates[i + 1];
      if (typeof t0 !== "number" || typeof t1 !== "number") continue;
      const low = Math.min(t0, t1);
      const high = Math.max(t0, t1);
      if (high < from || low > to) continue;
      const start = Math.max(low, from);
      const end = Math.min(high, to);
      const forward = t0 <= t1;
      const first = forward ? start : end;
      const last = forward ? end : start;
      for (const trace of [first, last]) {
        const sample = sampleAtTrace(coordinates.slice(i, i + 2), trace);
        if (sample === null) continue;
        clipped.push([trace, sample]);
      }
    }
    return clipped;
  }

  if (CFG.writable) {
    initPicker();
  }

  function initPicker() {
    const DEFAULT_COLOR = "#ffcc00";
    /** The overlap band and its marker. Distinct from the overhang red and
     * the duplicate violet, since it is a third kind of violation. */
    const OVERLAP_COLOR = "#e8590c";

    const map = window.RIDAL_MAP;

    const layerSelect = document.getElementById("pick-layer");
    const toggleButton = document.getElementById("pick-toggle");
    const undoButton = document.getElementById("pick-undo");
    const saveButton = document.getElementById("pick-save");
    const statusEl = document.getElementById("pick-status");
    const errorBox = document.getElementById("pick-error");
    const errorText = document.getElementById("pick-error-text");
    const selectionBox = document.getElementById("pick-selection");
    const selectedLayer = document.getElementById("pick-selected-layer");
    const deleteButton = document.getElementById("pick-delete");
    const selectionHint = document.getElementById("pick-selection-hint");
    const selectionHelp = document.getElementById("pick-selection-help");
    const layerSwatch = document.getElementById("pick-layer-swatch");
    const selectedSwatch = document.getElementById("pick-selected-swatch");
    const visibilityButton = document.getElementById("pick-visibility");
    const vertexTooltipsBox = document.getElementById("pick-vertex-tooltips");

    /** The line "Delete line" is asking about, or null when it is not.
     *
     * Deleting used to happen on the first press, and the only way back was
     * reloading the last save (#375). The question replaces the button in
     * the panel, as the layer panel's delete does, rather than popping up on
     * the map: the press landed in the panel, so that is where the answer
     * is looked for. Held as the feature rather than its index, so that
     * selecting another line -- which redraws the panel -- withdraws the
     * question instead of moving it to a line it was never asked about. */
    let deleteAskedFor = null;
    const deletePrompt = document.createElement("span");
    deletePrompt.className = "pick-confirm";
    deletePrompt.hidden = true;
    {
      const text = document.createElement("span");
      text.textContent = "Delete this line?";
      const yes = document.createElement("button");
      yes.type = "button";
      yes.id = "pick-delete-confirm";
      yes.className = "danger";
      yes.textContent = "Delete";
      yes.addEventListener("click", () => {
        const asked = deleteAskedFor;
        withdrawDelete();
        if (asked !== null && features[selected] === asked) deleteSelected();
      });
      const no = document.createElement("button");
      no.type = "button";
      no.id = "pick-delete-cancel";
      no.textContent = "Cancel";
      no.addEventListener("click", withdrawDelete);
      deletePrompt.append(text, yes, no);
      deleteButton.after(deletePrompt);
    }

    /** Stored features, as gprinterp features in index space. */
    let features = [];
    /** ETag of the document these came from, or null if none is stored yet. */
    let etag = null;
    /** The document as it was read, so members this editor does not model
     * survive a save. gprinterp requires unknown fields to round-trip, and
     * rebuilding the document from its handful of known keys deleted them
     * silently on the first browser edit. */
    let loaded = null;
    let layers = [];
    /** Mutually exclusive layer groups (#208), as the layers endpoint
     * serves them. */
    let groups = [];
    let dirty = false;
    /** The line being drawn: array of [trace, sample], or null.
     *
     * `null` means no line is in progress, which is the whole of the drawing
     * state: there is no separate "picking" mode. Pressing Add line sets this
     * to an empty array, and every tap extends it until Finish line commits
     * it and returns to selection. A tap over an existing line is ignored
     * only while this is set, so lines are holes in the drawing surface only
     * mid-line, not for the whole session. */
    let draft = null;
    /** Index into `features` of the selected line, or null. */
    let selected = null;

    let drawnLines = [];
    /** Layer ids switched off in the layer panel (#209).
     *
     * Picker.js owns the caller's *editable* lines, so the panel hides one of
     * these rather than drawing a second read-only copy of the same pick. A
     * layer not in the set is visible. */
    const hiddenLayers = new Set();
    let draftLine = null;
    let handles = [];
    let overhangMarkers = [];
    let duplicateMarkers = [];
    let overlapBands = [];
    let overlapMarkers = [];
    /** Every reason a violation marker on screen gives. */
    let violationReasons = new Set();
    let nextId = 1;
    /** Whether the stored lines are drawn at all (#143).
     *
     * Starts from this person's settings and changes from the toolbar
     * without saving: hiding the picks to read the radargram underneath is
     * something you do for a minute, not a preference you are declaring.
     * The setting is what it *starts* as.
     *
     * Only the stored lines are affected. The draft, its handles and the
     * overhang markers belong to an edit in progress, and an edit in
     * progress forces this back on -- see `revealPicks`. */
    let picksVisible = CFG.showPicks !== false;

    /** Whether the handles of a line being edited carry their tooltips
     * (#363).
     *
     * They are instructions -- "Drag to move, tap for options", "Add vertex
     * here" -- which help in the first few minutes and sit on top of the
     * vertex being aimed at after that. Unlike `picksVisible` this one is
     * saved as soon as it changes: hiding them once is meant to be for good,
     * and a setting that came back on every page would be the annoyance it
     * exists to remove. The line's own tooltip and the violation markers'
     * keep theirs, since those carry information rather than instructions. */
    let vertexTooltips = CFG.showVertexTooltips !== false;

    /** The reason the toast is explaining, when it was opened from a
     * violation marker; null otherwise. `redrawMarkers` closes the toast once
     * no marker gives that reason any more, so fixing an overlap also clears
     * its explanation (#352). */
    let toastViolation = null;
    const showError = (message) => {
      toastViolation = null;
      RIDAL.setMessage(errorText, message);
      errorBox.classList.remove("toast-info");
      errorBox.hidden = false;
    };
    /** Same toast, said calmly.
     *
     * Worth having because the toast is `position: fixed` -- it costs no
     * layout, so an explanation can appear exactly when it is relevant and
     * vanish when it is not, without moving anything. */
    const showInfo = (message) => {
      toastViolation = null;
      errorText.textContent = message;
      errorBox.classList.add("toast-info");
      errorBox.hidden = false;
    };
    const clearError = () => {
      toastViolation = null;
      errorBox.hidden = true;
      errorText.textContent = "";
      errorBox.classList.remove("toast-info");
    };
    document
      .getElementById("pick-error-dismiss")
      .addEventListener("click", clearError);

    // --- Coordinate conversion ----------------------------------------------
    //
    // viewer.js's, the one definition of where a stored (trace, sample)
    // is on screen: the centre of its pixel (#509), through the corrected
    // view's shear and the horizontal scale. Called, not captured, so a
    // topographic toggle or a scale change applies to the next call
    // (#168): a captured mapping would draw existing markers through one
    // mapping while new picks are stored through another.
    const toIndex = (latlng) => window.RIDAL_TO_INDEX(latlng);
    const toLatLng = (trace, sample) => window.RIDAL_TO_LATLNG(trace, sample);

    /** Show the colour a layer's lines are actually drawn in.
     *
     * Deliberately `colorFor` rather than the layer's stored colour: an
     * undefined layer has no colour and falls back to the picking default,
     * and the swatch should say what will appear on the radargram rather
     * than what the vocabulary happens to record. */
    function paintSwatch(element, label) {
      if (!element) return;
      element.style.background = colorFor(label);
    }

    /* Is this position on the raster?
     *
     * Indices are pixel centres (#509), so the raster reaches half a pixel
     * either side of the first and last index: `[-0.5, n - 0.5)`. Exclusive
     * at the top, so that a position on the far edge is not stored as the
     * next pixel's, which level 2 would clamp onto the last while keeping
     * the out-of-range index -- a point that looks real and is not.
     *
     * Used by the click and the drag paths alike. The map can be panned
     * beyond the raster, so a vertex can be dropped outside it. */
    const inBounds = (trace, sample) =>
      trace >= -0.5 &&
      trace < CFG.sourceWidth - 0.5 &&
      sample >= -0.5 &&
      sample < CFG.sourceHeight - 0.5;

    const layerFor = (label) => layers.find((l) => l.id === label);
    const colorFor = (label) => (layerFor(label) || {}).color || DEFAULT_COLOR;
    const allowsOverhangs = (label) =>
      Boolean((layerFor(label) || {}).allow_overhangs);
    /** Whether more than one value at one trace is worth pointing out on
     * `label`. Absent means on: `warn_on_duplicates` defaults to true and is
     * only serialized when false, so `!== false` is the test, not truthiness.
     * An undefined layer has not opted out of anything. */
    const warnsOnDuplicates = (label) =>
      (layerFor(label) || {}).warn_on_duplicates !== false;
    /** Whether a layer's lines must not cover the same traces (#207).
     *
     * A layer that is multi-valued (warn_on_duplicates off) or whose lines
     * may double back (allow_overhangs) is exempt, exactly as the server's
     * `overlapping_spans` skips it. */
    const participatesInOverlap = (label) =>
      warnsOnDuplicates(label) && !allowsOverhangs(label);
    /** The exclusivity groups a layer is in (#208), from both `group.members`
     * and the layer's own `groups` list, as `LayerSet::groups_of` reads them.
     * A group may name a layer the vocabulary does not define, so this does
     * not require `label` to be one. */
    const groupsOf = (label) => {
      const ids = new Set((layerFor(label) || {}).groups || []);
      for (const group of groups) {
        if ((group.members || []).includes(label)) ids.add(group.id);
      }
      return ids;
    };
    /** Whether two layers share an exclusivity group (#208). Not transitive:
     * sharing a group is the whole test, as in `LayerSet::conflicts`. */
    const exclusiveLayers = (a, b) => {
      const ofB = groupsOf(b);
      return [...groupsOf(a)].some((id) => ofB.has(id));
    };

    /** What to call a layer in the interface.
     *
     * Picks store the layer *id* -- `bed_no_temperate` -- while the person
     * reads `name`. Falls back to the id for a label the vocabulary does not
     * define, which is a real case: `allowsOverhangs` treats it as one, and a
     * document can name a layer this project has since removed. */
    const layerName = (label) => {
      const layer = layerFor(label);
      return (layer && layer.name) || label || "unlabelled";
    };

    function newFeature(coordinates, label) {
      return {
        type: "Feature",
        geometry: { type: "LineString", coordinates },
        properties: { id: `f-${Date.now()}-${nextId++}`, label },
      };
    }

    // --- Handles -------------------------------------------------------------

    /** A draggable vertex handle.
     *
     * `L.marker` with a `divIcon` rather than `L.circleMarker`: circle
     * markers cannot be dragged at all, and an SVG circle is a poor touch
     * target. The icon is sized in CSS so it can grow on coarse pointers.
     */
    function makeHandle(coordinates, index, label, kind, onTap, featureIndex) {
      const [trace, sample] = coordinates[index];
      const marker = L.marker(toLatLng(trace, sample), {
        draggable: true,
        keyboard: false,
        icon: L.divIcon({
          className: `pick-handle pick-handle-${kind}`,
          iconSize: [HANDLE_PX, HANDLE_PX],
          iconAnchor: [HANDLE_PX / 2, HANDLE_PX / 2],
        }),
      }).addTo(map);
      marker.setZIndexOffset(1000);

      marker.on("dragend", () => {
        const before = coordinates[index];
        const dropped = marker.getLatLng();

        // Dropped onto one of its own neighbours: the two would be on top
        // of each other, so the intent is to get rid of this one. Checked
        // before the join below because a neighbour on the same line is the
        // nearer, more local target -- joining is about a *different* line.
        if (droppedOnNeighbour(coordinates, index, dropped)) {
          removeVertex(coordinates, index, "Vertex removed -- it was dropped onto its neighbour.");
          return;
        }

        // Dragging an end of a stored line onto the end of another is how
        // two lines are joined back together -- the inverse of tapping a
        // line to split it.
        const isEnd = index === 0 || index === coordinates.length - 1;
        if (featureIndex !== undefined && featureIndex !== null && isEnd) {
          const target = findJoinTarget(featureIndex, dropped);
          if (target) {
            confirmJoinWith(featureIndex, index === 0, target, dropped);
            return;
          }
        }

        const [newTrace, newSample] = toIndex(dropped);
        if (!inBounds(newTrace, newSample)) {
          // Dropped off the radargram. Put the marker back rather than
          // storing a position outside the data.
          redraw();
          return;
        }
        // A line that is already illegal must stay editable, or the only way
        // to fix an overlap is to delete the line: while it still overlaps
        // anything, every corrective move is itself a move onto an overlap.
        // So an edit to a line that already overlaps is allowed to remain
        // overlapping; a clean line is still refused a move that creates one.
        // The draft is checked as it is when a vertex is added to it (#290);
        // a stored line leaves itself out of the comparison.
        const isDraft = kind === "draft";
        const isStored = featureIndex !== undefined && featureIndex !== null;
        const overlapOf = () =>
          isDraft
            ? draftOverlap(label, coordinates)
            : isStored
              ? firstOverlap(label, coordinates, featureIndex)
              : null;
        const wasOverlapping = overlapOf() !== null;

        // Preserve any third element GeoJSON allows, rather than truncating
        // a position this viewer did not author.
        coordinates[index] = [newTrace, newSample, ...before.slice(2)];

        const overlap = wasOverlapping ? null : overlapOf();
        if (!allowsOverhangs(label) && overhangIndices(coordinates).length > 0) {
          coordinates[index] = before;
          showError(
            "Moving that vertex there would make the line double back, so it " +
              "would have two depths at one position. Move it somewhere the " +
              "line keeps advancing, or allow overhangs on this layer.",
          );
        } else if (overlap) {
          coordinates[index] = before;
          showError(
            `Moving that vertex there would put this line over traces ` +
              `${overlap.fromTrace.toFixed(1)} to ${overlap.toTrace.toFixed(1)}, ` +
              `where ${takenBy(label, overlap)}. ${ruleFor(overlap)}`,
          );
        } else {
          clearError();
          markDirty();
        }
        redraw();
      });

      marker.on("click", (event) => {
        L.DomEvent.stopPropagation(event);
        // The second click of a double-click finishes the line. It lands on
        // the handle the first click just placed, and a Leaflet marker does
        // not bubble mouse events to the map, so the map's own `dblclick`
        // handler never sees it -- the handle has to act. On a stored line
        // there is no draft and `finishLine` does nothing.
        if (event.originalEvent && event.originalEvent.detail > 1) {
          finishLine();
          return;
        }
        onTap();
      });
      return marker;
    }

    /** How near, in screen pixels, a vertex has to be dropped to a
     * neighbour to be removed, and an endpoint to another line's endpoint
     * to be joined. Screen pixels rather than trace indices: the tolerance
     * should be a fingertip regardless of zoom or horizontal stretch. */
    const SNAP_RADIUS_PX = 24;

    const COARSE_POINTER = window.matchMedia("(pointer: coarse)").matches;

    /* Marker sizes live here, not in CSS.
     *
     * Leaflet writes `iconAnchor` as an *inline* margin, so a stylesheet
     * rule cannot move the anchor -- but `width: ... !important` does beat
     * Leaflet's inline size. Overriding the size in a media query therefore
     * grew each marker from its top-left while it stayed anchored as if it
     * were still the smaller size, leaving every handle a few pixels below
     * the line it belonged to. Sizing them here lets Leaflet derive the
     * anchor from the size, which is the only way the two stay consistent. */
    const HANDLE_PX = COARSE_POINTER ? 24 : 16;
    const MIDPOINT_PX = COARSE_POINTER ? 36 : 26;
    const VIOLATION_PX = COARSE_POINTER ? 26 : 18;

    /** A segment shorter than this on screen gets no midpoint handle.
     *
     * Erik's suggestion, and it is better than the fixed vertex cap it
     * replaces: midpoints appear only where there is room to use them, so
     * zooming out thins them out on its own and they never crowd the
     * vertices they sit between. Roughly two handle widths, so a midpoint
     * and its two neighbours cannot overlap. */
    const MIN_SEGMENT_PX_FOR_MIDPOINT = COARSE_POINTER ? 72 : 44;

    function pixelsApart(latlng, [trace, sample]) {
      return map
        .latLngToContainerPoint(latlng)
        .distanceTo(map.latLngToContainerPoint(toLatLng(trace, sample)));
    }

    /** Whether `latlng` lands on the vertex before or after `index`. */
    function droppedOnNeighbour(coordinates, index, latlng) {
      return [index - 1, index + 1].some(
        (i) =>
          i >= 0 &&
          i < coordinates.length &&
          pixelsApart(latlng, coordinates[i]) <= SNAP_RADIUS_PX,
      );
    }

    /** Drop a vertex from a line.
     *
     * Refused rather than clamped when it would leave fewer than two
     * vertices: one point is not a line, cannot be exported, and there is
     * no way back from it. Deleting the whole line is a separate,
     * deliberate button.
     *
     * Says what happened, because a vertex vanishing under a finger is
     * otherwise indistinguishable from a mis-drag -- and there is no undo.
     * `message` says how it was removed. */
    function removeVertex(coordinates, index, message) {
      if (coordinates.length <= 2) {
        showError(
          "A line needs at least two vertices, so this one cannot be removed. " +
            "Use Delete line if you meant to remove the whole line.",
        );
        redraw();
        return;
      }
      coordinates.splice(index, 1);
      markDirty();
      redraw();
      showInfo(message);
    }

    /** The small handle between two vertices that inserts a third.
     *
     * Leaflet.Draw's pattern, and the reason it works is that one gesture
     * covers both intents: a tap drops a vertex at the midpoint, while
     * pressing and dragging creates it and positions it in the same motion,
     * with no intermediate state to undo.
     *
     * The insert itself can never create an overhang -- the midpoint of two
     * points is strictly between them -- so only the drag needs validating.
     */
    function makeMidpoint(coordinates, index, label) {
      const [aTrace, aSample] = coordinates[index];
      const [bTrace, bSample] = coordinates[index + 1];
      const midpoint = [(aTrace + bTrace) / 2, (aSample + bSample) / 2];

      // The touch target is the full icon; the dot inside it is what you
      // see. They were the same element before, at 18px on a phone against
      // a vertex handle's 24px, and a finger drag whose first sample lands
      // a few pixels off then goes to the map instead of the marker --
      // which is why a midpoint could be tapped but not dragged. A tap is
      // one point and forgiving; a drag is not.
      const marker = L.marker(toLatLng(midpoint[0], midpoint[1]), {
        draggable: true,
        keyboard: false,
        icon: L.divIcon({
          className: "pick-midpoint",
          html: '<i class="pick-midpoint-dot"></i>',
          iconSize: [MIDPOINT_PX, MIDPOINT_PX],
          iconAnchor: [MIDPOINT_PX / 2, MIDPOINT_PX / 2],
        }),
      }).addTo(map);
      // Below the real vertices, so where the two overlap the vertex wins.
      marker.setZIndexOffset(900);
      // Hover-only affordance: on a touch screen the tooltip opens on the
      // same tap that adds the vertex, so it is noise at best.
      if (!COARSE_POINTER && vertexTooltips) {
        marker.bindTooltip("Add vertex here");
      }

      // Inserted on `dragstart` so the drag is already moving a real
      // vertex, exactly as if it had been there all along. Deliberately no
      // redraw until the drag ends -- rebuilding the handles mid-drag would
      // destroy the marker being dragged.
      let dragging = false;
      marker.on("dragstart", () => {
        dragging = true;
        // The tooltip sits exactly where the vertex is being aimed, so it
        // is hidden for the duration. Closing it is not enough: Leaflet
        // reopens a bound tooltip on `mouseover` and the pointer stays over
        // the marker for the whole drag, so it is unbound instead. `redraw`
        // on `dragend` rebuilds the marker, tooltip and all.
        marker.unbindTooltip();
        coordinates.splice(index + 1, 0, midpoint.slice());
      });

      marker.on("dragend", () => {
        const [trace, sample] = toIndex(marker.getLatLng());
        // Inserting the midpoint on dragstart cannot change the span, so the
        // line's overlap status here is the one it had before the drag. An
        // already-overlapping line stays editable; see `makeHandle`.
        const wasOverlapping =
          firstOverlap(label, coordinates, selected) !== null;
        coordinates[index + 1] = [trace, sample];
        const overlap = wasOverlapping
          ? null
          : firstOverlap(label, coordinates, selected);
        if (!allowsOverhangs(label) && overhangIndices(coordinates).length > 0) {
          coordinates.splice(index + 1, 1);
          showError(
            "A vertex there would make the line double back, so it would have " +
              "two depths at one position. Nothing was added.",
          );
        } else if (overlap) {
          coordinates.splice(index + 1, 1);
          showError(
            "A vertex there would put this line over traces where " +
              `${takenBy(label, overlap)}. Nothing was added.`,
          );
        } else {
          clearError();
          markDirty();
        }
        dragging = false;
        redraw();
      });

      marker.on("click", (event) => {
        L.DomEvent.stopPropagation(event);
        // Leaflet can fire a click after a drag; the drag already did the
        // work.
        if (dragging) return;
        // The second click of a double-click finishes, exactly as on a
        // vertex handle; without this it would add a vertex instead.
        if (event.originalEvent && event.originalEvent.detail > 1) {
          finishLine();
          return;
        }
        coordinates.splice(index + 1, 0, midpoint.slice());
        clearError();
        markDirty();
        redraw();
      });

      return marker;
    }

    // --- Editing a stored line ----------------------------------------------

    function select(index) {
      selected = index;
      redraw();
    }

    function deselect() {
      if (selected === null) return;
      selected = null;
      redraw();
    }

    /** The nearest joinable endpoint to `latlng`, or null.
     *
     * Restricted to the same layer: joining a "bed" line to an "internal"
     * one would have to silently pick a label for the result, and picking
     * either is wrong. Restricted to *other* lines: dragging a line's start
     * onto its own end would close a loop, which is never a function of
     * trace. */
    function findJoinTarget(featureIndex, latlng) {
      return nearestEndpoint(
        features[featureIndex].properties?.label,
        latlng,
        featureIndex,
      );
    }

    /** The nearest endpoint of a stored `label` line to `latlng`, within
     * `SNAP_RADIUS_PX`, as `{ index, atStart, distance }`, or null.
     * `exclude` is a feature index to leave out. A line on a layer switched
     * off in the panel is not drawn, so it is not a target either. */
    function nearestEndpoint(label, latlng, exclude) {
      const point = map.latLngToContainerPoint(latlng);
      let best = null;
      features.forEach((feature, index) => {
        if (index === exclude) return;
        if ((feature.properties?.label ?? null) !== (label ?? null)) return;
        if (hiddenLayers.has(feature.properties?.label)) return;
        const coordinates = feature.geometry.coordinates;
        for (const atStart of [true, false]) {
          const [trace, sample] = atStart
            ? coordinates[0]
            : coordinates[coordinates.length - 1];
          const distance = point.distanceTo(
            map.latLngToContainerPoint(toLatLng(trace, sample)),
          );
          if (distance <= SNAP_RADIUS_PX && (!best || distance < best.distance)) {
            best = { index, atStart, distance };
          }
        }
      });
      return best;
    }

    /** The stored lines the draft continues: `start` and `end`, each
     * `{ index, atStart }` or null.
     *
     * Read from the draft's geometry rather than remembered from the click
     * that placed the vertex. A tap near an endpoint copies it exactly (see
     * the map's click handler), so equality is the test, and undoing,
     * removing or dragging that vertex ends the join without any state to
     * keep in step. The two ends never join the same line: that closes a
     * loop, which is never a function of trace. */
    function draftJoins(label, coordinates) {
      const at = ([trace, sample], exclude) => {
        let found = null;
        features.forEach((feature, index) => {
          if (found || index === exclude) return;
          if ((feature.properties?.label ?? null) !== (label ?? null)) return;
          const line = feature.geometry.coordinates;
          for (const atStart of [true, false]) {
            const end = atStart ? line[0] : line[line.length - 1];
            if (end[0] === trace && end[1] === sample) {
              found = { index, atStart };
              return;
            }
          }
        });
        return found;
      };
      if (!coordinates.length) return { start: null, end: null };
      const start = at(coordinates[0]);
      const end =
        coordinates.length > 1
          ? at(coordinates[coordinates.length - 1], start?.index)
          : null;
      return { start, end };
    }

    /** The draft `coordinates` with the lines it continues joined on, by
     * `joinCoordinates`, so the result runs from one stored line through the
     * draft into the other. */
    function joinedDraft(coordinates, joins) {
      let merged = coordinates;
      if (joins.start) {
        const other = features[joins.start.index].geometry.coordinates;
        merged = joinCoordinates(other, merged, joins.start.atStart, true);
      }
      if (joins.end) {
        const other = features[joins.end.index].geometry.coordinates;
        merged = joinCoordinates(merged, other, false, joins.end.atStart);
      }
      return merged;
    }

    /** Merge the dragged line into the one whose endpoint it was dropped on.
     *
     * Two features out, one in, via a `splice` pair that removes the higher
     * index first so the lower one is still valid -- the same discipline as
     * `splitSelected`, and for the same reason: a merge written as "add
     * the joined line, then remove the two originals" leaves an original
     * behind whenever a removal is skipped. */
    function joinWith(featureIndex, draggedAtStart, target) {
      const source = features[featureIndex];
      const other = features[target.index];
      const label = source.properties?.label;

      const merged = joinCoordinates(
        source.geometry.coordinates,
        other.geometry.coordinates,
        draggedAtStart,
        target.atStart,
      );

      if (!allowsOverhangs(label) && overhangIndices(merged).length > 0) {
        showError(
          "Joining those two lines would double back, so the result would have " +
            "two depths at one position. They probably need joining at their " +
            "other ends, or they overlap along the profile.",
        );
        redraw();
        return;
      }

      // The merged line must not cover traces a third line of the layer, or
      // of a layer exclusive with it, already covers. The two being joined are ignored, since they are
      // replaced -- and either one already being illegal grandfathers the
      // merge, for the same reason a drag is grandfathered: otherwise there
      // is no way to fix an overlap except deleting a line.
      const ignore = [featureIndex, target.index];
      const wasOverlapping =
        firstOverlap(label, source.geometry.coordinates, ignore) !== null ||
        firstOverlap(label, other.geometry.coordinates, ignore) !== null;
      const overlap = wasOverlapping ? null : firstOverlap(label, merged, ignore);
      if (overlap) {
        showError(
          "Joining those two lines would leave one line over traces where " +
            `${takenBy(label, overlap)}. ${ruleFor(overlap)}`,
        );
        redraw();
        return;
      }

      const low = Math.min(featureIndex, target.index);
      const high = Math.max(featureIndex, target.index);
      features.splice(high, 1);
      features.splice(low, 1, newFeature(merged, label));

      // Select the result rather than dropping the selection: the user is
      // looking at what they just made, and its vertices are what they will
      // want to adjust next.
      selected = low;
      clearError();
      markDirty();
      redraw();
    }

    /** The confirmation both destructive line edits ask for.
     *
     * Splitting and joining are each triggered by a gesture aimed at the
     * line -- a tap that could have been the start of a drag or meant to
     * select, or a drop that could have been a plain move -- and each is
     * awkward to undo by hand on a long horizon. So both ask, and they ask
     * identically.
     *
     * A popup where the line will change rather than a prompt in the
     * selection panel above the map: the gesture landed here, and a question that appears
     * above the radargram is a question that gets answered without being
     * read. Not `window.confirm`, which blocks the Chromium harness and
     * reads as a browser dialog rather than part of the page -- the same
     * reason the layer panel builds its delete confirmation by hand.
     *
     * A standalone popup, not `marker.bindPopup`: binding also installs
     * Leaflet's own click-to-toggle on the marker, so a second tap on a
     * handle closed the popup this had just opened and the prompt never
     * reappeared. `openOn` also closes any popup already up, so two vertices
     * cannot both be asking at once.
     *
     * `onDismiss` runs whenever the popup goes away without the action being
     * taken -- Cancel, a click on the map, Escape. The join needs it: its
     * drag has already moved the marker while `coordinates` still holds the
     * old position, so anything short of a confirmation has to put it back.
     *
     * A tapped vertex has more than one thing it can do (#371), so instead
     * of `verb` and `onConfirm` a caller may pass `actions`, each
     * `{ id, verb, run }`, shown in order before Cancel. Either way a
     * button's id is `pick-<name>-<id>`, the single action's id being
     * `confirm`.
     */
    function confirmAt(latlng, { name, question, verb, onConfirm, actions, onDismiss }) {
      let confirmed = false;
      const content = document.createElement("div");
      content.className = "pick-confirm";
      const text = document.createElement("span");
      text.textContent = question;
      content.append(text);
      for (const action of actions || [{ id: "confirm", verb, run: onConfirm }]) {
        const button = document.createElement("button");
        button.type = "button";
        button.id = `pick-${name}-${action.id}`;
        button.textContent = action.verb;
        button.addEventListener("click", () => {
          confirmed = true;
          map.closePopup();
          action.run();
        });
        content.append(button);
      }
      const no = document.createElement("button");
      no.type = "button";
      no.id = `pick-${name}-cancel`;
      no.textContent = "Cancel";
      no.addEventListener("click", () => map.closePopup());
      content.append(no);
      // Leaflet caps a popup at 300 px and wraps what does not fit, which
      // broke the vertex prompt's three buttons over two lines each.
      const popup = L.popup({ closeButton: false, autoPan: false, maxWidth: 420 })
        .setLatLng(latlng)
        .setContent(content)
        .openOn(map);
      if (onDismiss) {
        popup.on("remove", () => {
          if (!confirmed) onDismiss();
        });
      }
    }

    /** Ask before splitting the selected line, anchored where it will split.
     *
     * `halvesOf` is called on confirmation with the line's coordinates and
     * returns the two halves, or `null` for a place that cannot be split.
     *
     * The line is remembered as the object it is now, not as `selected`: the
     * popup does not stop a tap on another line from selecting it, and a
     * Split pressed after that would otherwise cut the newly selected line
     * at an index meant for this one. */
    function confirmSplit(latlng, halvesOf) {
      const feature = features[selected];
      confirmAt(latlng, {
        name: "split",
        question: "Split the line here?",
        verb: "Split",
        onConfirm: () => {
          if (features[selected] !== feature) return;
          splitSelected(halvesOf(feature.geometry.coordinates));
        },
      });
    }

    /** What a tapped vertex of the selected line can do (#371).
     *
     * An interior vertex can split the line or be removed; an end can only
     * be removed, and only while the line keeps two vertices, so a tapped
     * end of a two-vertex line offers nothing and opens nothing. Dragging
     * a vertex onto its neighbour still removes it too: this is the way
     * that does not depend on aiming a drop.
     *
     * Both actions check that the line and the vertex are still the ones
     * that were tapped. The popup does not stop a tap from selecting
     * another line, or a drag from removing or inserting a vertex, and an
     * index taken before either would act on the wrong one. */
    function offerVertexActions(vertexIndex, marker) {
      const feature = features[selected];
      const coordinates = feature.geometry.coordinates;
      const vertex = coordinates[vertexIndex];
      const interior = vertexIndex > 0 && vertexIndex < coordinates.length - 1;
      const stillThere = () =>
        features[selected] === feature && coordinates[vertexIndex] === vertex;
      const actions = [];
      if (interior) {
        actions.push({
          id: "split",
          verb: "Split here",
          run: () => {
            if (stillThere()) splitSelected(splitCoordinates(coordinates, vertexIndex));
          },
        });
      }
      if (coordinates.length > 2) {
        actions.push({
          id: "remove",
          verb: "Remove vertex",
          run: () => {
            if (stillThere()) removeVertex(coordinates, vertexIndex, "Vertex removed.");
          },
        });
      }
      if (!actions.length) return;
      confirmAt(marker.getLatLng(), {
        name: "vertex",
        question: interior ? "This vertex:" : "This end:",
        actions,
      });
    }

    /** Ask before splitting the selected line where it was tapped (#360).
     *
     * At the tapped *trace*, not the point on the line nearest the tap: a
     * split decides where along the profile one half ends and the other
     * begins, so that is the coordinate to honour. The nearest point on a
     * steep segment can be traces away from where the finger went, and the
     * line's wide hit target means the tap's height above or below the line
     * is imprecise anyway. Where the line passes the trace more than once
     * (an overhang), the crossing nearest the tap on screen is meant.
     *
     * A segment at a single trace has no answer by trace, and a tap past an
     * end of the line has no crossing at all; for those the nearest point on
     * the line on screen stands in.
     *
     * A tap that lands on an existing vertex splits there rather than
     * inserting a second vertex on top of it -- the result the user meant,
     * without a near-duplicate vertex nobody can see.
     *
     * Nothing changes until the split is confirmed, so dismissing the
     * prompt has nothing to undo. */
    function confirmSplitOnLine(latlng) {
      const coordinates = features[selected].geometry.coordinates;
      const tap = map.latLngToContainerPoint(latlng);
      const onScreen = ([trace, sample]) =>
        map.latLngToContainerPoint(toLatLng(trace, sample));

      let place = null;
      let placeDistance = Infinity;
      for (const crossing of crossingsAtTrace(coordinates, toIndex(latlng)[0])) {
        const distance = onScreen(crossing.vertex).distanceTo(tap);
        if (distance < placeDistance) {
          place = crossing;
          placeDistance = distance;
        }
      }
      if (place === null) place = nearestOnLine(coordinates, tap);

      const { segmentIndex, vertex } = place;
      for (const index of [segmentIndex, segmentIndex + 1]) {
        if (onScreen(coordinates[index]).distanceTo(onScreen(vertex)) > SNAP_RADIUS_PX) {
          continue;
        }
        if (index === 0 || index === coordinates.length - 1) {
          showError(
            "That is the end of the line, so there is nothing to split off. " +
              "Tap further along the line to split it.",
          );
          return;
        }
        confirmSplit(toLatLng(...coordinates[index]), (current) =>
          splitCoordinates(current, index),
        );
        return;
      }
      confirmSplit(toLatLng(vertex[0], vertex[1]), (current) =>
        splitCoordinatesOnSegment(current, segmentIndex, vertex),
      );
    }

    /** The point on a line nearest `tap` on screen, as
     * `{ segmentIndex, vertex }`.
     *
     * Measured on screen, where "nearest" means what it looks like, but the
     * vertex is placed by interpolating the stored vertices at the same
     * fraction of the segment, so it lies on the line as stored. */
    function nearestOnLine(coordinates, tap) {
      let best = null;
      for (let i = 0; i < coordinates.length - 1; i++) {
        const a = map.latLngToContainerPoint(toLatLng(...coordinates[i]));
        const b = map.latLngToContainerPoint(toLatLng(...coordinates[i + 1]));
        const along = b.subtract(a);
        const lengthSquared = along.x * along.x + along.y * along.y;
        const t =
          lengthSquared === 0
            ? 0
            : Math.min(
                1,
                Math.max(
                  0,
                  ((tap.x - a.x) * along.x + (tap.y - a.y) * along.y) /
                    lengthSquared,
                ),
              );
        const distance = a.add(along.multiplyBy(t)).distanceTo(tap);
        if (best === null || distance < best.distance) {
          const [t0, s0] = coordinates[i];
          const [t1, s1] = coordinates[i + 1];
          best = {
            segmentIndex: i,
            vertex: [t0 + t * (t1 - t0), s0 + t * (s1 - s0)],
            distance,
          };
        }
      }
      return best;
    }

    /** Ask before joining, anchored where the end was dropped.
     *
     * Nothing has been written when this is called -- the dragged vertex's
     * new position is not stored until the move is applied, and a join
     * replaces both lines outright -- so dismissing only has to redraw for
     * the marker to snap back to where it came from. */
    function confirmJoinWith(featureIndex, draggedAtStart, target, droppedAt) {
      confirmAt(droppedAt, {
        name: "join",
        question: "Join these two lines?",
        verb: "Join",
        onConfirm: () => joinWith(featureIndex, draggedAtStart, target),
        onDismiss: redraw,
      });
    }

    /** Replace the selected line with the two halves of a split.
     *
     * One `splice` that removes exactly one feature and inserts exactly
     * two. Written this way on purpose: a split implemented as "add both
     * halves, then remove the original" leaves the original behind whenever
     * the removal is skipped or the handler fires twice, which is how a
     * split turns into duplicate overlapping lines. */
    function splitSelected(halves) {
      if (halves === null) {
        showError(
          "Tap the line away from its ends to split it -- splitting at an " +
            "end would leave a line with a single vertex.",
        );
        return;
      }
      const feature = features[selected];
      const label = feature.properties && feature.properties.label;
      features.splice(
        selected,
        1,
        newFeature(halves[0], label),
        newFeature(halves[1], label),
      );
      selected = null;
      clearError();
      markDirty();
      redraw();
    }

    /** Delete the selected line.
     *
     * Does nothing without a selection, rather than deleting a line the
     * user cannot see. `features.splice(null, 1)` coerces `null` to `0` and
     * quietly removes the *first* line, which is what this did when the
     * panel was reachable with nothing selected -- once per press.
     *
     * Deleting "the last line" instead was the alternative, but a
     * destructive action needs a visible target: there is no way to show
     * which line "the last one" is, so a confirmation could not name what
     * was about to be lost. Every control in a panel headed "Selected line"
     * acts on the selection, or not at all. */
    function deleteSelected() {
      if (selected === null) return;
      features.splice(selected, 1);
      selected = null;
      markDirty();
      redraw();
    }

    function askDelete() {
      if (selected === null) return;
      deleteAskedFor = features[selected];
      deleteButton.hidden = true;
      deletePrompt.hidden = false;
      document.getElementById("pick-delete-cancel").focus();
    }

    function withdrawDelete() {
      deleteAskedFor = null;
      deletePrompt.hidden = true;
      deleteButton.hidden = false;
    }

    // --- Rendering -----------------------------------------------------------

    function redraw() {
      drawnLines.forEach((line) => map.removeLayer(line));
      drawnLines = [];
      // Hidden means not drawn, rather than drawn transparently: a
      // zero-opacity line still swallows taps aimed at the radargram, and
      // "let me see the data" should not leave invisible obstacles on it.
      // The features themselves are untouched, so showing them again is a
      // redraw and nothing more.
      const shown = picksVisible ? features : [];
      shown.forEach((feature, index) => {
        const label = feature.properties && feature.properties.label;
        // A layer switched off in the panel is not drawn at all, for the same
        // reason hiding the picks is not drawn transparently: a zero-opacity
        // line still swallows taps aimed at the radargram.
        if (hiddenLayers.has(label)) return;
        const isSelected = index === selected;
        const points = feature.geometry.coordinates.map(([t, s]) => toLatLng(t, s));

        // The wide, invisible companion goes down first so the visible line
        // draws over it, and carries all the interaction: the visible line
        // is non-interactive, so it cannot swallow a tap meant for the
        // easier target.
        const hit = RIDAL.hitLine(points, "radargram-lines").addTo(map);
        // A text node, not a string: Leaflet assigns a string tooltip with
        // innerHTML, and `label` is free text from the stored document.
        // `layerName` rather than `label` so a line in `bed_no_temperate`
        // reads as "Glacier bed", the way the layer dropdown names it.
        hit.bindTooltip(
          document.createTextNode(
            `${layerName(label)} (${feature.geometry.coordinates.length} vertices)`,
          ),
        );
        hit.on("click", (event) => {
          // While a line is in progress, a tap over an existing line is
          // still a new vertex -- lines must not become holes in the drawing
          // surface. Outside that, a tap selects the line it lands on, and a
          // tap on the line already selected offers to split it there
          // (#360). It used to deselect, which ended the edit for a tap
          // that was aimed at the line; a tap off it still does.
          if (draft) return;
          L.DomEvent.stopPropagation(event);
          if (index === selected) confirmSplitOnLine(event.latlng);
          else select(index);
        });

        const line = L.polyline(points, {
          color: colorFor(label),
          weight: isSelected ? 5 : 3,
          opacity: isSelected ? 1 : 0.85,
          interactive: false,
          pane: "radargram-lines",
        }).addTo(map);

        drawnLines.push(hit, line);
      });
      redrawHandles();
      redrawMarkers();
      updateSelectionPanel();
      updateStatus();
    }

    /** Handles for whichever line is being edited: the draft, or the
     * selected stored line. Only one set exists at a time, so a tap on a
     * handle is never ambiguous. */
    function redrawHandles() {
      if (draftLine) {
        map.removeLayer(draftLine);
        draftLine = null;
      }
      handles.forEach((handle) => map.removeLayer(handle));
      handles = [];

      // `draft` rather than `draft.length`: an empty draft is still a line in
      // progress (the button says Finish line), and it must not fall through
      // to drawing the selected line's handles underneath it.
      if (draft) {
        const label = layerSelect.value;
        if (draft.length > 1) {
          draftLine = L.polyline(
            draft.map(([t, s]) => toLatLng(t, s)),
            {
              color: colorFor(label),
              weight: 3,
              dashArray: "6 4",
              pane: "radargram-lines",
            },
          ).addTo(map);
        }
        handles = draft.map((_, index) =>
          makeHandle(draft, index, label, "draft", () => {
            // Tap removes. There is no right-click on a phone, and Undo
            // only ever reaches the last vertex.
            draft.splice(index, 1);
            clearError();
            redrawHandles();
            redrawMarkers();
            updateStatus();
          }),
        );
        // An end that continues another line is marked, so a snap is seen
        // as it happens rather than discovered when the line is finished.
        const joins = draftJoins(label, draft);
        if (joins.start) L.DomUtil.addClass(handles[0].getElement(), "pick-handle-join");
        if (joins.end) {
          L.DomUtil.addClass(handles[handles.length - 1].getElement(), "pick-handle-join");
        }
        return;
      }

      if (selected === null) return;
      const feature = features[selected];
      const label = feature.properties && feature.properties.label;
      const coordinates = feature.geometry.coordinates;
      handles = coordinates.map((_, index) => {
        const interior = index > 0 && index < coordinates.length - 1;
        const handle = makeHandle(
          coordinates,
          index,
          label,
          interior ? "interior" : "end",
          // `handle` is assigned by the time a tap can reach this.
          () => offerVertexActions(index, handle),
          selected,
        );
        if (vertexTooltips) {
          handle.bindTooltip(
            interior || coordinates.length > 2
              ? "Drag to move, tap for options"
              : "Drag to move",
          );
        }
        // Once the handle is being dragged the tooltip sits exactly where
        // the vertex is being aimed, and what is happening is already
        // obvious. Unbound rather than closed for the same reason as the
        // midpoint: `mouseover` would reopen it mid-drag. `dragend` calls
        // `redraw`, which rebuilds every handle with its tooltip.
        handle.on("dragstart", () => handle.unbindTooltip());
        return handle;
      });

      // A midpoint per segment, but only where one is usable: long enough
      // on screen to aim at, and actually in view. A horizon with hundreds
      // of vertices therefore costs nothing until it is zoomed into, and
      // then only for the part being looked at.
      const view = map.getBounds();
      for (let index = 0; index < coordinates.length - 1; index++) {
        const a = toLatLng(coordinates[index][0], coordinates[index][1]);
        const b = toLatLng(coordinates[index + 1][0], coordinates[index + 1][1]);
        if (!view.intersects(L.latLngBounds(a, b))) continue;
        const lengthPx = map
          .latLngToContainerPoint(a)
          .distanceTo(map.latLngToContainerPoint(b));
        if (lengthPx < MIN_SEGMENT_PX_FOR_MIDPOINT) continue;
        handles.push(makeMidpoint(coordinates, index, label));
      }
    }

    /** A marker for one geometry violation, carrying its reason.
     *
     * A click handler as well as a tooltip: there is no hover on a touch
     * screen, so a tooltip alone leaves the reason unreachable on a phone,
     * and that gap gets worse once a marker can mean more than one thing.
     * Clicking shows the same text in the toast. */
    function violationMarker(trace, sample, className, reason) {
      const marker = L.marker(toLatLng(trace, sample), {
        keyboard: false,
        icon: L.divIcon({
          className,
          iconSize: [VIOLATION_PX, VIOLATION_PX],
          iconAnchor: [VIOLATION_PX / 2, VIOLATION_PX / 2],
        }),
      }).addTo(map);
      // A reason is a sentence or three, and one naming two exclusive layers
      // is longer still; Leaflet's tooltips never wrap, so without the class
      // it ran off the map and could not be read (#208).
      marker.bindTooltip(document.createTextNode(reason), {
        className: "violation-tooltip",
      });
      marker.on("click", (event) => {
        L.DomEvent.stopPropagation(event);
        showInfo(reason);
        toastViolation = reason;
      });
      violationReasons.add(reason);
      return marker;
    }

    /** The lines a violation marker is drawn for.
     *
     * Hidden means hidden (#143): a marker and its tooltip left floating
     * over a radargram whose picks were switched off is exactly the view the
     * toggle exists to give. The draft is not a stored pick and is always
     * marked -- and starting to draw one reveals the rest anyway. */
    function markerLines() {
      const lines = (picksVisible ? features : []).map((f) => ({
        coordinates: f.geometry.coordinates,
        label: (f.properties && f.properties.label) || null,
      }));
      if (draft && draft.length) {
        lines.push({ coordinates: draft, label: layerSelect.value || null });
      }
      return lines;
    }

    /** The first overlap `coordinates` would create on `label`, or null.
     *
     * `ignore` is one feature index or a list of them to leave out -- the
     * line being edited, and for a join the two it replaces. Uses the same
     * span rule as the marker: more than one trace of overlap is a second
     * value over a range of positions, on this layer or on one exclusive
     * with it. The result also carries `otherLabel`, the layer of the line
     * it collides with. */
    function firstOverlap(label, coordinates, ignore = []) {
      const ignored = Array.isArray(ignore) ? ignore : [ignore];
      const lines = [{ coordinates, label: label || null }];
      features.forEach((feature, index) => {
        if (ignored.includes(index)) return;
        lines.push({
          coordinates: feature.geometry.coordinates,
          label: (feature.properties && feature.properties.label) || null,
        });
      });
      const overlap = overlappingSpans(
        lines,
        participatesInOverlap,
        exclusiveLayers,
      ).find((overlap) => overlap.lineIndexA === 0 || overlap.lineIndexB === 0);
      if (!overlap) return null;
      const other = overlap.lineIndexA === 0 ? overlap.lineIndexB : overlap.lineIndexA;
      return { ...overlap, otherLabel: lines[other].label };
    }

    /** The first stored line a lone vertex at `trace` on `label` sits inside,
     * or null, in the shape `firstOverlap` returns (#290).
     *
     * A single vertex spans no traces, so `overlappingSpans` never flags it,
     * and a line's first vertex used to be accepted wherever it landed. Yet
     * one more than the tolerance inside another line's span, every line
     * that starts there overlaps it, whichever way it goes. Near an end it
     * is still allowed: a line can start at a junction and head outward. */
    function firstCovering(label, trace) {
      for (const feature of features) {
        const otherLabel = (feature.properties && feature.properties.label) || null;
        if (otherLabel === (label || null)) {
          if (!participatesInOverlap(otherLabel)) continue;
        } else if (!(label && otherLabel && exclusiveLayers(label, otherLabel))) {
          continue;
        }
        const traces = feature.geometry.coordinates
          .map((coordinate) => coordinate[0])
          .filter((t) => typeof t === "number");
        if (!traces.length) continue;
        const min = Math.min(...traces);
        const max = Math.max(...traces);
        if (trace > min + OVERLAP_TOLERANCE_TRACES && trace < max - OVERLAP_TOLERANCE_TRACES) {
          return {
            fromTrace: min,
            toTrace: max,
            exclusive: otherLabel !== (label || null),
            otherLabel,
          };
        }
      }
      return null;
    }

    /** The first overlap the draft `coordinates` would create on `label`, or
     * null: `firstCovering` for its first vertex, `firstOverlap` after. */
    function draftOverlap(label, coordinates) {
      if (!coordinates.length) return null;
      if (coordinates.length === 1) return firstCovering(label, coordinates[0][0]);
      return firstOverlap(label, coordinates);
    }

    /** Who already covers the traces `overlap` names, as the end of a
     * sentence: "where <this> ...". `label` is the layer being drawn, and
     * `overlap` is what `firstOverlap` returned for it. */
    function takenBy(label, overlap) {
      return overlap.exclusive
        ? `"${layerName(overlap.otherLabel)}" is already there, and it is ` +
            `mutually exclusive with "${layerName(label)}"`
        : `"${layerName(label)}" already has one`;
    }

    /** The rule `overlap` breaks, as a sentence. */
    function ruleFor(overlap) {
      return overlap.exclusive
        ? "One user may have only one layer of an exclusivity group at a position."
        : "One user may have one value per layer per position.";
    }

    /** A marker at every vertex where a line doubles back, and at every
     * vertex that shares its trace with another value on its layer (#207).
     *
     * Overhangs are drawn for *all* lines, including layers that allow them:
     * an intentional overhang is still worth seeing, and a line saved before
     * the rule existed would otherwise look fine while quietly failing to
     * export at even spacing.
     *
     * Each kind has its own shape -- a circle for an overhang, a diamond for
     * a duplicate -- because a marker that says where but not what has to be
     * opened to find out. */
    function redrawMarkers() {
      overhangMarkers.forEach((marker) => map.removeLayer(marker));
      overhangMarkers = [];
      duplicateMarkers.forEach((marker) => map.removeLayer(marker));
      duplicateMarkers = [];
      overlapBands.forEach((band) => map.removeLayer(band));
      overlapBands = [];
      overlapMarkers.forEach((marker) => map.removeLayer(marker));
      overlapMarkers = [];
      violationReasons = new Set();

      const lines = markerLines();

      for (const { coordinates, label } of lines) {
        const allowed = allowsOverhangs(label);
        for (const index of overhangIndices(coordinates)) {
          const [trace, sample] = coordinates[index];
          overhangMarkers.push(
            violationMarker(
              trace,
              sample,
              `pick-overhang${allowed ? " pick-overhang-allowed" : ""}`,
              allowed
                ? `Overhang at vertex ${index}, allowed on ` +
                    `"${layerName(label)}". This layer exports as picked ` +
                    "vertices, not evenly spaced."
                : `Overhang at vertex ${index}: the line doubles back here, ` +
                    "so it has two depths at one position.",
            ),
          );
        }
      }

      // Duplicates last, so where one lands on the same vertex as an overhang
      // -- a vertical segment is both -- its own shape is the one seen.
      for (const violation of duplicateValues(lines, warnsOnDuplicates)) {
        const { coordinates, label } = lines[violation.lineIndex];
        const [trace, sample] = coordinates[violation.vertexIndex];
        const samples = violation.samples.map((s) => s.toFixed(1)).join(", ");
        duplicateMarkers.push(
          violationMarker(
            trace,
            sample,
            "pick-duplicate",
            `Layer '${layerName(label)}' has ${violation.samples.length} ` +
              `values at trace ${violation.trace}: samples ${samples}. One ` +
              "user may have one value per layer per position; set a reducer " +
              "to choose between them, or turn off duplicate warnings on " +
              "this layer.",
          ),
        );
      }

      // A span, not a point: the band shows the extent of the shared traces,
      // on both lines, and one marker in the middle carries the reason. The
      // band is non-interactive so it cannot swallow a tap aimed at the
      // radargram underneath.
      for (const overlap of overlappingSpans(
        lines,
        participatesInOverlap,
        exclusiveLayers,
      )) {
        const label = lines[overlap.lineIndexA].label;
        const otherLabel = lines[overlap.lineIndexB].label;
        for (const lineIndex of [overlap.lineIndexA, overlap.lineIndexB]) {
          const points = clipToTrace(
            lines[lineIndex].coordinates,
            overlap.fromTrace,
            overlap.toTrace,
          );
          if (points.length < 2) continue;
          overlapBands.push(
            L.polyline(
              points.map(([trace, sample]) => toLatLng(trace, sample)),
              {
                color: OVERLAP_COLOR,
                weight: 8,
                opacity: 0.45,
                interactive: false,
                className: "pick-overlap-band",
                pane: "radargram-lines",
              },
            ).addTo(map),
          );
        }
        const mid = (overlap.fromTrace + overlap.toTrace) / 2;
        const sample = sampleAtTrace(
          lines[overlap.lineIndexA].coordinates,
          mid,
        );
        if (sample === null) continue;
        overlapMarkers.push(
          violationMarker(
            mid,
            sample,
            "pick-overlap",
            overlap.exclusive
              ? `Layers '${layerName(label)}' and '${layerName(otherLabel)}' ` +
                  "are mutually exclusive, but both have a line from trace " +
                  `${overlap.fromTrace.toFixed(1)} to ` +
                  `${overlap.toTrace.toFixed(1)}. One user may have only one ` +
                  "layer of an exclusivity group at a position; shorten one " +
                  "of them, or change its layer."
              : `Layer '${layerName(label)}' has two lines over the same traces, ` +
                  `from trace ${overlap.fromTrace.toFixed(1)} to ` +
                  `${overlap.toTrace.toFixed(1)}. One user may have one value per ` +
                  "layer per position; split or shorten them so only one line " +
                  "covers a trace.",
          ),
        );
      }

      if (toastViolation !== null && !violationReasons.has(toastViolation)) {
        clearError();
      }
    }

    function updateSelectionPanel() {
      const active = selected !== null;
      selectionBox.hidden = !active;
      // Not only hidden: a disabled button cannot be activated even if a
      // future style rule makes the panel visible again, which is the way
      // this failed the first time.
      deleteButton.disabled = !active;
      if (!active || features[selected] !== deleteAskedFor) withdrawDelete();
      if (!active) return;
      const feature = features[selected];
      const label = feature.properties && feature.properties.label;
      selectedLayer.value = label || "";
      paintSwatch(selectedSwatch, label);
      selectionHint.textContent =
        "Drag a vertex to move it, or onto its neighbour to remove it. " +
        "Tap a vertex to split the line there or remove it. " +
        "Tap a small handle between two vertices to add one. " +
        "Tap the line anywhere to split it there. " +
        "Drop an end onto another line's end in the same layer to join them.";
    }

    function countOverhangs() {
      let total = features.reduce(
        (sum, f) => sum + overhangIndices(f.geometry.coordinates).length,
        0,
      );
      if (draft) total += overhangIndices(draft).length;
      return total;
    }

    function updateStatus() {
      const parts = [
        `${features.length} line${features.length === 1 ? "" : "s"}`,
      ];
      if (draft && draft.length) parts.push(`drawing: ${draft.length}`);
      const overhangs = countOverhangs();
      if (overhangs) {
        parts.push(`${overhangs} overhang${overhangs === 1 ? "" : "s"}`);
      }
      parts.push(dirty ? "unsaved" : "saved");
      statusEl.textContent = parts.join(" · ");
      statusEl.classList.toggle("dirty", dirty);

      // A carried document has something to save even with nothing edited:
      // adopting it onto this revision is the whole action, and the button
      // says so rather than sitting greyed out next to a banner explaining
      // that the picks are from an earlier version.
      // `refused` has no carried document to adopt, so offering the
      // button there could only ever produce `cannot_be_carried`. A
      // control that can only fail is worse than an absent one.
      const adoptable =
        carriedReport &&
        carriedReport.severity !== "current" &&
        carriedReport.severity !== "refused";
      saveButton.disabled = !dirty && !adoptable;
      saveButton.querySelector("span").textContent =
        adoptable && !dirty ? "Adopt to this version…" : "Save";
      undoButton.disabled = !draft || draft.length === 0;
      // Read by the download menu in viewer.js, which owns downloading now:
      // a level 2 export is derived from what is *saved*, so offering one
      // over unsaved edits would hand back the wrong thing silently.
      window.RIDAL_PICKS_DIRTY = dirty;

      // One button, whose label is the state: there is no mode to be in, only
      // a line part-way through. Naming the count ties it to that line, which
      // "Finish line" on its own does not.
      const drawing = draft !== null;
      toggleButton.querySelector("span").textContent = drawing
        ? draft.length
          ? `Finish line (${draft.length})`
          : "Finish line"
        : "Add line";
      toggleButton.setAttribute("aria-pressed", String(drawing));
      document.getElementById("map").classList.toggle("picking", drawing);
      // A double-click finishes the line, so it must not also zoom the map.
      if (drawing) map.doubleClickZoom.disable();
      else map.doubleClickZoom.enable();
    }

    function markDirty() {
      dirty = true;
      updateStatus();
    }

    // --- Drawing --------------------------------------------------------------

    /** Draw the stored lines, or stop drawing them (#143). */
    function setPicksVisible(visible) {
      picksVisible = visible;
      visibilityButton.setAttribute("aria-pressed", String(visible));
      if (!visible) {
        // A selection you cannot see is a delete button pointed at
        // something invisible, so hiding clears it.
        deselect();
      }
      redraw();
    }

    /** Bring the picks back because something is about to change them.
     *
     * Called wherever an edit begins. Editing what is not on screen is the
     * one case where the toggle must lose: the person is no longer reading
     * the radargram, and a line that appears out of nowhere on save is
     * worse than one that reappears when picking starts. */
    function revealPicks() {
      if (!picksVisible) setPicksVisible(true);
    }

    /** Start a new line. The next tap on the radargram is its first vertex.
     *
     * There is no picking mode to leave: Add line arms the next tap, and
     * Finish line (or a double-click) commits the line and returns to
     * selection. A selection is cleared, because while a line is in progress
     * every tap is a vertex rather than a way to pick an existing line. */
    function startLine() {
      revealPicks();
      deselect();
      draft = [];
      clearError();
      redraw();
    }

    /** Commit the draft, or refuse if it would overlap another line.
     *
     * Returns false only for that refusal, so `save` can stop rather than
     * write the stored picks while a draft it could not finish is still on
     * screen. A shared endpoint is allowed; only a shared *span* is not. */
    function finishLine() {
      if (!draft) return true;
      if (draft.length < 2) {
        // Not a line yet. Drop it rather than storing something that cannot
        // be exported; the button was the only way to be here.
        draft = null;
        clearError();
        redraw();
        return true;
      }
      const label = layerSelect.value;
      const overlap = firstOverlap(label, draft);
      if (overlap) {
        showError(
          `This line covers traces ${overlap.fromTrace.toFixed(1)} to ` +
            `${overlap.toTrace.toFixed(1)}, where ` +
            `${takenBy(label, overlap)}. ${ruleFor(overlap)} ` +
            "Shorten it so it does not cover those traces.",
        );
        return false;
      }

      // A draft that starts or ends on another line's endpoint continues
      // that line, so it is stored as one line with it rather than as a
      // second line that merely touches it.
      const joins = draftJoins(label, draft);
      const joined = [joins.start, joins.end].filter(Boolean).map((j) => j.index);
      if (!joined.length) {
        features.push(newFeature(draft, label));
        draft = null;
        markDirty();
        redraw();
        return true;
      }
      const merged = joinedDraft(draft, joins);
      if (!allowsOverhangs(label) && overhangIndices(merged).length > 0) {
        showError(
          "Joining this line to the one it starts or ends on would double " +
            "back, so the result would have two depths at one position. Move " +
            "that end off the other line's endpoint to keep them separate.",
        );
        return false;
      }
      // No overlap check beyond the draft's: the draft was checked against
      // every line, the joined ones included, so the merged line covers
      // only traces the draft and the joined lines already did.
      const sorted = joined.slice().sort((a, b) => b - a);
      sorted.forEach((index) => features.splice(index, 1));
      features.push(newFeature(merged, label));
      draft = null;
      selected = features.length - 1;
      clearError();
      showInfo(
        joined.length === 2
          ? "The new line joins two lines into one."
          : "The new line was joined to the line it continues.",
      );
      markDirty();
      redraw();
      return true;
    }

    /** Throw the draft away without storing it. */
    function discardDraft() {
      draft = null;
      clearError();
      redraw();
    }

    map.on("click", (event) => {
      if (!draft) {
        deselect();
        return;
      }
      // The second click of a double-click lands on the same point as the
      // first and arrives just before `dblclick`, which finishes the line.
      // Adding it would leave a duplicate vertex behind, so it is dropped.
      if (event.originalEvent && event.originalEvent.detail > 1) return;
      if (!layerSelect.value) {
        showError("Choose a layer before picking.");
        return;
      }
      let [trace, sample] = toIndex(event.latlng);
      if (!inBounds(trace, sample)) return;

      // A tap near the end of another line on this layer lands exactly on
      // it, so the draft continues that line and is joined to it when
      // finished (`draftJoins`). Not the line the draft already starts on:
      // that would close a loop.
      const startsOn = draftJoins(layerSelect.value, draft).start;
      const snap = nearestEndpoint(
        layerSelect.value,
        event.latlng,
        draft.length ? startsOn?.index : undefined,
      );
      if (snap) {
        const line = features[snap.index].geometry.coordinates;
        [trace, sample] = snap.atStart ? line[0] : line[line.length - 1];
      }

      // Test the whole candidate line, not just this vertex against the
      // previous one. Direction is a property of the line as a whole, and
      // checking pairwise let one stray vertex flip the perceived direction
      // and then reject every later point as an overhang.
      // With the lines it continues joined on, since a draft that starts on
      // the end of a line pointing the other way doubles back only as one.
      const candidate = draft.concat([[trace, sample]]);
      if (
        !allowsOverhangs(layerSelect.value) &&
        overhangIndices(
          joinedDraft(candidate, draftJoins(layerSelect.value, candidate)),
        ).length > 0
      ) {
        showError(
          "That point would make the line double back, so it would have two " +
            "depths at one position. Carry on in the direction you started, " +
            "finish this line and begin another, or allow overhangs on this " +
            "layer.",
        );
        return;
      }
      // Refused here, at the vertex that causes it, rather than only when
      // the line is finished or saved (#290). A draft that already overlaps
      // -- its layer was changed mid-line -- is left alone, as an edit to an
      // overlapping stored line is: Finish still refuses it, with the reason.
      const overlap = draftOverlap(layerSelect.value, draft)
        ? null
        : draftOverlap(layerSelect.value, candidate);
      if (overlap) {
        showError(
          (candidate.length === 1
            ? `A line starting at trace ${trace.toFixed(1)} would overlap the ` +
              `line from trace ${overlap.fromTrace.toFixed(1)} to ` +
              `${overlap.toTrace.toFixed(1)}, `
            : `That point would put this line over traces ` +
              `${overlap.fromTrace.toFixed(1)} to ${overlap.toTrace.toFixed(1)}, `) +
            `where ${takenBy(layerSelect.value, overlap)}. ${ruleFor(overlap)} ` +
            "Nothing was added.",
        );
        return;
      }
      clearError();
      draft = candidate;
      redrawHandles();
      redrawMarkers();
      updateStatus();
    });

    // A double-click finishes the line, matching Leaflet.Draw. The second
    // click is suppressed above; `doubleClickZoom` is disabled while a line
    // is in progress (see `updateStatus`), so this does not also zoom.
    map.on("dblclick", () => {
      if (draft) finishLine();
    });

    document.addEventListener("keydown", (event) => {
      if (event.key === "Escape") {
        // Escape abandons the draft rather than finishing it: a draft that
        // cannot be finished because it overlaps must still be escapable.
        // Says it was used, so it does not also leave the full screen view.
        if (draft || selected !== null) event.preventDefault();
        if (draft) discardDraft();
        else deselect();
      }
      if (
        event.key === "z" &&
        (event.ctrlKey || event.metaKey) &&
        draft &&
        draft.length
      ) {
        event.preventDefault();
        draft.pop();
        redrawHandles();
        redrawMarkers();
        updateStatus();
      }
      if (event.key === "s" && (event.ctrlKey || event.metaKey)) {
        event.preventDefault();
        save();
      }
    });

    window.RIDAL_REDRAW_PICKS = redraw;

    /* Show or hide one of the caller's own layers (#209).
     *
     * The layer panel calls this so that toggling a layer removes the actual
     * editable lines from the map rather than drawing a read-only copy
     * underneath them. `window.*` because the panel is another classic script
     * with no module boundary. */
    window.RIDAL_SET_LAYER_VISIBLE = function (label, visible) {
      if (visible) {
        hiddenLayers.delete(label);
      } else {
        hiddenLayers.add(label);
      }
      redraw();
    };

    // Midpoint visibility depends on zoom and pan, so the handles are
    // rebuilt when the view settles. `moveend`/`zoomend` rather than
    // `move`/`zoom`: rebuilding markers on every frame of a pan would be
    // both wasteful and visibly jumpy.
    map.on("moveend zoomend", redrawHandles);

    /* The "Selected line" panel lives over the map, not in the controls
     * stack above it (#239).
     *
     * In flow it took vertical space the moment a line was selected, pushing
     * the radargram down and giving it back on deselect -- so a fixed point
     * on the data moved under the pointer. A Leaflet control is positioned
     * over the map, so showing it moves nothing by construction. It also
     * reads right: the panel acts on a line on the map.
     *
     * `bottomleft`: the layer panel is top right and the zoom control top
     * left. The error toast takes bottom right, below. */
    const SelectionPanel = L.Control.extend({
      options: { position: "bottomleft" },
      onAdd() {
        // Interacting with the panel must not reach the map: a tap on the
        // layer select would otherwise also deselect the line it is about.
        L.DomEvent.disableClickPropagation(selectionBox);
        L.DomEvent.disableScrollPropagation(selectionBox);
        return selectionBox;
      },
    });
    map.addControl(new SelectionPanel());

    /* The error toast is the other bottom corner.
     *
     * Fixed to the viewport bottom it sat under the selection panel: the
     * panel is wide on a wide screen (the editing help is expanded) and the
     * toast was centred, so the panel covered it. As a control in the map's
     * other bottom corner it shares the panel's row and the two are left and
     * right by construction. `attributionControl` is off, so the corner is
     * free. */
    const ErrorToast = L.Control.extend({
      options: { position: "bottomright" },
      onAdd() {
        L.DomEvent.disableClickPropagation(errorBox);
        L.DomEvent.disableScrollPropagation(errorBox);
        return errorBox;
      },
    });
    map.addControl(new ErrorToast());

    /* The two bottom controls share the map's bottom row, so each is capped
     * to half the map and they cannot meet. `vw` cannot express this: the
     * radargram map is narrower than the viewport (the overview map shares
     * the row) and how much narrower depends on the split, so it is measured
     * from the map itself and kept current on resize. */
    function fitBottomControlsToMap() {
      const half = Math.max(120, map.getSize().x / 2 - 12);
      selectionBox.style.maxWidth = `${half}px`;
      errorBox.style.maxWidth = `${half}px`;
    }
    map.on("resize", fitBottomControlsToMap);
    fitBottomControlsToMap();

    /* The editing help is a disclosure, open by default on a wide screen and
     * closed on a narrow one, where it would wrap to several lines and cover
     * the map. `open` is a property, not a style, so the breakpoint is read
     * here rather than expressed in CSS. Kept in step with the stylesheet's
     * `760px` so the layout and this agree on what "narrow" means. */
    const NARROW_SCREEN = window.matchMedia("(max-width: 760px)");
    const syncSelectionHelp = () => {
      selectionHelp.open = !NARROW_SCREEN.matches;
    };
    NARROW_SCREEN.addEventListener("change", syncSelectionHelp);
    syncSelectionHelp();

    // The template renders `aria-pressed` from the same
    // setting this reads, so the page is never briefly wrong -- including
    // with JavaScript disabled. Re-applied here anyway, because that
    // agreement is an invariant rather than a coincidence.
    visibilityButton.setAttribute("aria-pressed", String(picksVisible));
    visibilityButton.addEventListener("click", () => setPicksVisible(!picksVisible));

    // Rendered checked or not by the template from the same setting; set
    // again here for the same reason as the visibility button above.
    vertexTooltipsBox.checked = vertexTooltips;
    vertexTooltipsBox.addEventListener("change", async () => {
      vertexTooltips = vertexTooltipsBox.checked;
      redrawHandles();
      // Only this field: the endpoint leaves every setting it is not sent
      // alone, so this cannot undo a choice made on the settings page.
      try {
        await RIDAL.fetchJson(RIDAL.apiPath("preferences"), {
          method: "PUT",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ show_vertex_tooltips: vertexTooltips }),
        });
      } catch (error) {
        // The page keeps the choice either way; it is only not remembered.
        showError(
          `The vertex tooltips are ${vertexTooltips ? "shown" : "hidden"} on ` +
            `this page, but that could not be saved: ${error.message}`,
        );
      }
    });
    toggleButton.addEventListener("click", () => {
      if (draft) finishLine();
      else startLine();
    });
    undoButton.addEventListener("click", () => {
      if (draft && draft.length) {
        draft.pop();
        clearError();
        redrawHandles();
        redrawMarkers();
        updateStatus();
      }
    });
    saveButton.addEventListener("click", save);
    layerSelect.addEventListener("change", () => {
      paintSwatch(layerSwatch, layerSelect.value);
      redrawHandles();
      redrawMarkers();
      updateStatus();
    });
    deleteButton.addEventListener("click", askDelete);
    selectedLayer.addEventListener("change", () => {
      if (selected === null) return;
      const feature = features[selected];
      const previous = (feature.properties && feature.properties.label) || null;
      const next = selectedLayer.value || null;
      // Relabelling into a layer that already covers these traces would give
      // that layer two values at one position, and relabelling into one
      // exclusive with a layer that covers them would contradict it, so both
      // are refused like any other overlap and the select is put back.
      const overlap =
        next !== previous
          ? firstOverlap(next, feature.geometry.coordinates, selected)
          : null;
      if (overlap) {
        showError(
          overlap.exclusive
            ? `"${layerName(overlap.otherLabel)}" already has a line over ` +
                `these traces, and it is mutually exclusive with ` +
                `"${layerName(next)}".`
            : `"${layerName(next)}" already has a line over these traces, so ` +
                "moving this one there would give it two values at one position.",
        );
        selectedLayer.value = previous || "";
        return;
      }
      feature.properties.label = selectedLayer.value;
      paintSwatch(selectedSwatch, selectedLayer.value);
      markDirty();
      redraw();
    });

    window.addEventListener("beforeunload", (event) => {
      if (dirty) event.preventDefault();
    });

    // --- Persistence ----------------------------------------------------------

    const documentUrl = RIDAL.apiPath(
      "datasets",
      CFG.radargramId,
      "interpretations",
      CFG.user,
    );

    /** Adopt the carried view as this user's interpretation on this revision.
     *
     * Confirmed first, and once: it overwrites coordinates somebody drew
     * with coordinates derived from them. The archive makes that
     * reversible, and the confirmation is what makes it deliberate -- the
     * whole point is that a person looked and agreed, so the moment of
     * agreeing should be visible rather than implied by a Save click. */
    async function adopt() {
      const dropped =
        (carriedReport && carriedReport.dropped && carriedReport.dropped.length) || 0;
      const lost =
        dropped > 0
          ? `\n\n${dropped} line(s) fall outside this version and will not be ` +
            "included. They stay in the archived copy."
          : "";
      const edited = dirty ? "\n\nYour edits are included." : "";
      const agreed = window.confirm(
        "Adopt these picks onto the current version?\n\n" +
          "They were drawn on an earlier version and carried here for display. " +
          "Adopting records them as yours on this version, and notes in the file " +
          "that they were carried rather than drawn.\n\n" +
          "The version as drawn is archived first, so this can be undone." +
          edited +
          lost,
      );
      if (!agreed) return;
      // Adopting rewrites what is stored, so the picks come back into view
      // for the same reason picking does (#143): a change this consequential
      // should not land on a screen showing none of it.
      revealPicks();

      try {
        // What is on screen, edits and all -- an edit made over a carried
        // view is already in this revision's index space. `onto` says
        // which revision this page believes it is looking at, so a tab
        // left open across a replace fails loudly instead of writing
        // coordinates nobody validated against the file now on disk.
        // Conditional, exactly as a save is. Without it, adopting from a
        // page that loaded before another tab saved would overwrite the
        // newer document -- archived, but silently replaced -- where a
        // save in the same position returns 412 and says so.
        const headers = { "Content-Type": "application/json" };
        if (etag) headers["If-Match"] = etag;
        const response = await fetch(
          `${documentUrl}/promote?onto=${encodeURIComponent(CFG.revisionId)}`,
          { method: "POST", headers, body: JSON.stringify(buildBody()) },
        );
        if (response.status === 412) {
          showError(
            "These picks were changed somewhere else while this page was open. " +
              "Reload to see the saved version -- nothing here is lost until you do.",
          );
          return;
        }
        if (!response.ok) {
          const failure = await response.json().catch(() => null);
          showError(
            failure?.error?.message || RIDAL.upstreamMessage(response.status),
          );
          return;
        }
      } catch (error) {
        showError(`Could not adopt these picks: ${error.message}`);
        return;
      }
      // Reloaded rather than patched: the document now belongs to this
      // revision, so the banner, the etag and the save guard all change.
      dirty = false;
      window.location.reload();
    }

    /** The document as this page would store it: what is on screen.
     *
     * Shared by saving and adopting. Adopting used to rebuild the carried
     * coordinates on the server and ignore this, which threw away any edit
     * made on top of the carried view -- and an edit made on top is
     * already in *this* revision's index space, because it was made by
     * dragging a vertex over this revision. There is nothing to carry
     * about it. The person looked at the carried picks, adjusted them, and
     * both halves of that are what they meant.
     */
    function buildBody() {
      return {
          // Spread first, so anything this editor does not model is carried
          // through, then override only the fields it owns.
          ...(loaded || {}),
          schema: "gprinterp",
          schema_version: "0.1",
          key: CFG.radargramId,
          date_modified: new Date().toISOString(),
          source: {
            ...((loaded && loaded.source) || {}),
            id: CFG.radargramId,
            // The revision the picks were drawn against. Without it a
            // document authored here can never trigger the reprocessing
            // warning gprinterp SPEC 6.3 exists for: equal trace and sample
            // counts are explicitly not evidence that two revisions agree on
            // what an index means.
            revision_id: CFG.revisionId,
            n_traces: CFG.sourceWidth,
            n_samples: CFG.sourceHeight,
          },
          // What lets these picks be carried onto a differently processed
          // version of the same radargram (gprinterp SPEC 8.1). Without it a
          // consumer has a coordinate and no mapping to evaluate it through,
          // and 8.1 forbids falling back to the raw index -- so a document
          // with no axes is stuck on the one revision forever.
          //
          // Built by the server, which is the only thing that has read the
          // radargram. Null when it cannot describe its axes, and then the
          // key is left out entirely: half an axis block would invite a
          // consumer to believe it had a mapping.
          // The *axes* are replaced and the rest of `coordinates` is kept.
          // gprinterp puts `space` and `convention` in the same object, and
          // the editor's contract is to carry through what it does not model
          // -- overwriting the whole thing would drop a producer's
          // conventions on the first save made here.
          //
          // `undefined` when there are no axes, rather than omitting the key,
          // because the spread above carried through whatever the loaded
          // document had. Those axes describe the revision it was drawn on
          // and `source` two lines up now names this one, so keeping them
          // would pair one revision's mapping with another's id -- a worse
          // lie than having no mapping. JSON.stringify drops the key.
          coordinates: CFG.axes
            ? { ...((loaded && loaded.coordinates) || {}), axes: CFG.axes }
            : undefined,
          features,
      };
    }

    async function save() {
      // A draft that cannot be finished must not be dropped on the floor by a
      // save that writes the stored picks without it.
      if (!finishLine()) return;
      clearError();

      // Adopting comes first, and not only because a carried document
      // cannot be saved: with nothing edited there is no `dirty` to gate
      // on, and this is exactly the case where the button is offered.
      //
      // An *absent* revision is not a current one either. A document that
      // never said what it was drawn on -- written before the picker
      // recorded it, or produced by another tool -- must not be silently
      // relabelled with this one.
      const drawnOnRevision =
        (loaded && loaded.source && loaded.source.revision_id) || null;
      if (loaded && drawnOnRevision !== CFG.revisionId) {
        await adopt();
        return;
      }
      if (!dirty) return;

      // Past here the document belongs to the revision on screen, because
      // the branch above sends every other case to `adopt()`. That branch
      // is load-bearing: writing these coordinates under the current
      // revision's id without re-anchoring them is precisely the
      // cross-revision mistake the axes exist to prevent, and this editor
      // would be the source of it.
      const body = buildBody();
      const headers = { "Content-Type": "application/json" };
      // Conditional either way. Without the absent case, two tabs that both
      // loaded a document which did not exist yet would both save, and the
      // later one would silently discard the other's first edit.
      if (etag) {
        headers["If-Match"] = etag;
      } else {
        headers["If-None-Match"] = "*";
      }

      try {
        const response = await fetch(documentUrl, {
          method: "PUT",
          headers,
          body: JSON.stringify(body),
        });
        if (response.status === 412) {
          showError(
            "These picks were changed somewhere else while this page was open. " +
              "Reload to see the saved version -- nothing here is lost until you do.",
          );
          return;
        }
        if (!response.ok) {
          const failure = await response.json().catch(() => null);
          showError(
            failure?.error?.message || RIDAL.upstreamMessage(response.status),
          );
          return;
        }
        etag = response.headers.get("ETag");
        dirty = false;
        updateStatus();
        // The derived lines are computed from the *saved* picks, so they are
        // stale the moment this succeeds. Force a refetch rather than let the
        // panel redraw its cached values, which are the pre-save ones.
        if (window.RIDAL_REDRAW_DERIVED) window.RIDAL_REDRAW_DERIVED(true);
      } catch (error) {
        showError(`Could not save: ${error.message}`);
      }
    }

    /** Load whatever is already stored for this radargram.
     *
     * Runs on page load, unconditionally: opening a radargram shows the
     * picks that exist for it, rather than an empty canvas that would
     * invite redoing work someone has already done. */
    /* --- The carry banner (#148) ------------------------------------------
     *
     * Standing, not transient. It describes what is on screen right now,
     * and it stays for as long as that is true.
     */
    /** The last carry report, so adopting can say what it would leave out. */
    let carriedReport = null;

    const carryBanner = document.getElementById("carry-banner");
    const carryTier = document.getElementById("carry-tier");
    const carryHeadline = document.getElementById("carry-headline");
    const carryDetail = document.getElementById("carry-detail");
    const carryDetailBody = document.getElementById("carry-detail-body");

    const TIER_LABEL = {
      carried: "Carried from an earlier version",
      approximate: "Approximate",
      partial: "Incomplete",
      refused: "Cannot be shown here",
    };

    function hideCarryBanner() {
      if (carryBanner) carryBanner.hidden = true;
    }

    function showCarryBanner(report) {
      if (!carryBanner) return;
      carryBanner.hidden = false;
      carryBanner.classList.toggle("is-refused", report.severity === "refused");
      carryTier.textContent = TIER_LABEL[report.severity] || "Carried";
      // Warnings in the sentence rather than folded into the details: they
      // are about whether to trust what is on screen, which is the
      // headline's job (#370).
      carryHeadline.textContent = [report.headline || "", ...(report.warnings || [])]
        .filter(Boolean)
        .join(" ");

      // The numbers behind the sentence, for whoever wants them. Folded
      // away by default: the headline is what most people need, and a
      // banner that opens with a table of statistics is a banner people
      // learn to skip.
      const rows = [];
      if (report.from_revision) {
        rows.push(["Drawn on", report.from_revision]);
      }
      rows.push(["Showing on", report.to_revision]);
      if (report.x_anchor && report.y_anchor) {
        rows.push(["Carried through", `${report.x_anchor} and ${report.y_anchor}`]);
      }
      if (report.moved) {
        const m = report.moved;
        rows.push([
          "Moved (median)",
          `${m.median_traces.toFixed(2)} traces, ${m.median_samples.toFixed(2)} samples`,
        ]);
        rows.push([
          "Moved (worst)",
          `${m.worst_traces.toFixed(2)} traces, ${m.worst_samples.toFixed(2)} samples`,
        ]);
      }
      if (report.dropped && report.dropped.length > 0) {
        rows.push([
          "Left out",
          report.dropped
            .map((d) => d.label || d.id || `line ${d.index + 1}`)
            .join(", "),
        ]);
      }
      if (report.refusal) rows.push(["Reason", report.refusal]);

      const dl = document.createElement("dl");
      for (const [term, value] of rows) {
        const dt = document.createElement("dt");
        dt.textContent = term;
        const dd = document.createElement("dd");
        dd.textContent = value;
        dl.append(dt, dd);
      }
      carryDetailBody.replaceChildren(dl);
      carryDetail.hidden = rows.length === 0;
    }

    /** The stored picks as they should be drawn on this revision.
     *
     * Returns the document to draw, or `null` when there is nothing to
     * draw -- in which case the banner already says why, and the caller
     * should stop rather than fall back to the stored coordinates. Falling
     * back is precisely the raw-index mistake §8.1 forbids. */
    async function loadCarried() {
      try {
        const response = await fetch(`${documentUrl}/carried`);
        if (!response.ok) {
          showError(`Could not check this against the current version (${response.status}).`);
          return null;
        }
        const body = await response.json();
        carriedReport = body.report;
        showCarryBanner(body.report);
        if (!body.document) {
          features = [];
          redraw();
          return null;
        }
        return body.document;
      } catch (error) {
        showError(`Could not check this against the current version: ${error.message}`);
        return null;
      }
    }

    async function load() {
      try {
        const response = await fetch(documentUrl);
        if (response.status === 404) {
          features = [];
          etag = null;
          redraw();
          return;
        }
        if (!response.ok) {
          const failure = await response.json().catch(() => null);
          showError(
            failure?.error?.message || RIDAL.upstreamMessage(response.status),
          );
          return;
        }
        etag = response.headers.get("ETag");
        const body = await response.json();
        loaded = body;

        // Drawn on an earlier revision? Then what is stored indexes a grid
        // this radargram no longer has, and drawing it here would put the
        // picks wherever the two revisions happen to disagree -- the raw
        // index fallback gprinterp SPEC §8.1 forbids. Ask the server to
        // carry them across, and draw that instead.
        //
        // Nothing is written either way: the carried view is a view, and
        // the save guard below refuses a document whose revision is not
        // the one on screen. The banner says which is being shown.
        // Same rule as the save guard: an absent revision is not a
        // current one. The server only calls a document `current` on an
        // exact match, so anything else -- including nothing at all --
        // goes through the carry rather than being drawn straight against
        // this grid, which is the raw-index fallback §8.1 forbids.
        const drawnOn = (body.source && body.source.revision_id) || null;
        let shown = body;
        if (drawnOn !== CFG.revisionId) {
          const carried = await loadCarried();
          if (!carried) return;
          shown = carried;
        } else {
          carriedReport = null;
          hideCarryBanner();
        }

        const all = shown.features || [];
        features = all.filter(
          (f) => f.geometry && f.geometry.type === "LineString",
        );
        if (features.length !== all.length) {
          showError(
            "This interpretation contains geometry other than lines, which this " +
              "viewer cannot edit. Saving here would drop it, so editing is " +
              "disabled for safety.",
          );
          saveButton.disabled = true;
          toggleButton.disabled = true;
          return;
        }
        redraw();
      } catch (error) {
        showError(`Could not load picks: ${error.message}`);
      }
    }

    async function loadLayers() {
      try {
        const body = await RIDAL.fetchJson(RIDAL.apiPath("layers"));
        layers = body.layers || [];
        groups = body.groups || [];
      } catch (error) {
        console.warn(`Could not load layers: ${error.message}`);
        layers = [];
        groups = [];
      }
      // Plain text, deliberately. Putting the colour inside the list was
      // tried and reverted: an `<option>` cannot contain markup, so the
      // only ways in are tinting the whole label -- which several platforms
      // ignore -- or a square glyph, which renders as an empty box wherever
      // the font lacks it. Both leave the colour *less* legible than not
      // showing it at all. The swatch beside the select is the one that
      // works everywhere.
      const options = layers.length
        ? layers.map((layer) => {
            const option = document.createElement("option");
            option.value = layer.id;
            option.textContent = layer.name || layer.id;
            return option;
          })
        : [new Option("No layers defined - add one on the Layers page", "")];
      layerSelect.replaceChildren(...options);
      selectedLayer.replaceChildren(...options.map((o) => o.cloneNode(true)));
      paintSwatch(layerSwatch, layerSelect.value);
    }

    // Layers first: colours and overhang permissions are needed before the
    // stored picks can be drawn correctly.
    loadLayers().then(load);
  }
})();
