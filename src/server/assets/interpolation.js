"use strict";

/* The interpolation page: a derived item between the radargrams, within an
 * outline.
 *
 * Every change of a setting asks the server for the surface again, and the
 * page draws what comes back. The settings are read from the form each time
 * and nothing is kept beside it, so what is downloaded is what is shown. An
 * empty box means "work it out", and shows as its placeholder what that came
 * to.
 *
 * A map that was saved is shown as it was then, with its settings in the form.
 * Touching any of them leaves it, and shows a new surface.
 *
 * The server sends the value of every pixel rather than its colour, which is
 * what lets the page tell what is under the cursor, and change the colours
 * without asking. */
(() => {
  const $ = (id) => document.getElementById(id);
  const form = $("settings");
  const OWN = "\u0000own";
  /* About what a saved map takes beside its two grids of numbers. */
  const MAP_FACTS = 400_000;
  const METHODS = {
    kriging: "Kriging",
    kriging_edge_trend: "Kriging, thicker away from the edge",
    spline: "Smooth spline",
  };
  const UNITS = { meters: "m", nanoseconds: "ns", samples: "samples", dimensionless: "" };
  /* Viridis for values, from low to high. The uncertainty has another ramp,
   * so that the two cannot be taken for each other. */
  const RAMPS = {
    values: ["#440154", "#482878", "#3e4989", "#31688e", "#26828e", "#1f9e89", "#35b779", "#6ece58", "#b5de2b", "#fde725"],
    uncertainty: ["#fcfdbf", "#feca8d", "#fd9668", "#f1605d", "#cd4071", "#9e2f7f", "#721f81", "#440f76", "#180f3d"],
  };

  let items = [];
  let result = null;
  let pixels = null;
  let shown = "values";
  /* The polygons clicked, by number, or null when they were not chosen by
   * hand. */
  let picked = null;
  let asking = null;
  let timer = null;
  /* Whether the map has yet to go to the surface within this outline. */
  let arriving = true;
  /* The area drawn, as longitude and latitude of each corner, and the one
   * being drawn. */
  let ring = null;
  let drawing = null;
  /* The saved map that is shown, or null when it is a new surface. */
  let opened = null;

  /* ---------- the map ---------- */

  const map = RIDAL.basemap(L.map("interpolation-map", { preferCanvas: true }), "interpolation-map");
  map.setView([78, 16], 6);
  RIDAL.followSize(map);
  L.control.scale({ imperial: false }).addTo(map);
  /* What is pointed at is SVG, where only the shapes catch the pointer: a
   * canvas is over the whole map, and would keep it from those beneath. */
  const pane = (name, z, renderer) => {
    map.createPane(name).style.zIndex = z;
    return { pane: name, renderer: renderer({ pane: name }) };
  };
  map.createPane("surface").style.zIndex = 350;
  map.getPane("surface").style.pointerEvents = "none";
  const polygonsAt = pane("polygons", 360, L.svg);
  const edgesAt = pane("edges", 370, L.canvas);
  const linesAt = pane("lines", 380, L.canvas);
  const meetingsAt = pane("meetings", 390, L.svg);
  for (const name of ["edges", "lines"]) map.getPane(name).style.pointerEvents = "none";
  const domainAt = pane("domain", 395, L.svg);
  map.getPane("domain").style.pointerEvents = "none";
  const outlineLayer = L.layerGroup().addTo(map);
  const domainLayer = L.layerGroup().addTo(map);
  const edgeLayer = L.layerGroup().addTo(map);
  const lineLayer = L.layerGroup().addTo(map);
  const meetingLayer = L.layerGroup().addTo(map);
  let picture = null;
  let polygons = null;

  /* On imagery in both themes, so not the theme's own colour. A canvas could
   * not read that one anyway: it is a `light-dark()`. */
  const OTHER = "#14657f";

  /* ---------- colours ---------- */

  const rgb = (hex) => [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16));
  const ramps = Object.fromEntries(
    Object.entries(RAMPS).map(([name, stops]) => [name, stops.map(rgb)]),
  );
  const colour = (ramp, part) => {
    const stops = ramps[ramp];
    const at = Math.max(0, Math.min(1, part)) * (stops.length - 1);
    const i = Math.min(Math.floor(at), stops.length - 2);
    return stops[i].map((v, c) => Math.round(v + (stops[i + 1][c] - v) * (at - i)));
  };
  /* What the ends of the colours are. */
  const span = () => {
    if (shown === "uncertainty") return [0, pixels.mostUncertain || 1];
    const { lowest, highest } = result;
    const low = lowest > 0 && lowest < highest * 0.4 ? 0 : lowest;
    return highest > low ? [low, highest] : [low, low + 1];
  };

  const numbers = (text) => {
    const bytes = Uint8Array.from(atob(text), (c) => c.charCodeAt(0));
    return new Float32Array(bytes.buffer);
  };

  /** A number with as many digits as mean something, and its unit. */
  const say = (value, unit = UNITS[result?.unit] ?? "") => {
    if (value === null || value === undefined || Number.isNaN(value)) return "–";
    const size = Math.abs(value);
    const digits = size >= 100 || size === 0 ? 0 : size >= 10 ? 1 : 2;
    return `${value.toFixed(digits)}${unit ? ` ${unit}` : ""}`;
  };

  function drawSurface() {
    if (picture) picture.remove();
    picture = null;
    if (!result) return;
    const { width, height, bounds } = result.picture;
    const canvas = document.createElement("canvas");
    canvas.width = width;
    canvas.height = height;
    const context = canvas.getContext("2d");
    const image = context.createImageData(width, height);
    const values = pixels[shown];
    const [low, high] = span();
    for (let i = 0; i < values.length; i += 1) {
      if (Number.isNaN(values[i])) continue;
      const [r, g, b] = colour(shown, (values[i] - low) / (high - low));
      image.data.set([r, g, b, 255], i * 4);
    }
    context.putImageData(image, 0, 0);
    picture = L.imageOverlay(canvas.toDataURL(), bounds, {
      pane: "surface",
      opacity: Number($("opacity").value) / 100,
    }).addTo(map);
  }

  function drawLines() {
    lineLayer.clearLayers();
    meetingLayer.clearLayers();
    edgeLayer.clearLayers();
    if (!result) return;
    for (const edge of result.edges) {
      edgeLayer.addLayer(
        L.polyline(edge.places, {
          ...edgesAt,
          interactive: false,
          color: "#1a1b1c",
          weight: 2,
          dashArray: edge.known ? null : "5 6",
        }),
      );
    }
    const [low, high] = shown === "values" ? span() : [result.lowest, result.highest];
    if ($("show-lines").checked) {
      for (const line of result.lines) {
        // White under them all first, so they stand out from a surface that
        // has the same colour.
        for (const [lat, lon] of line.values) {
          lineLayer.addLayer(
            L.circleMarker([lat, lon], { ...linesAt, interactive: false, radius: 3.4, stroke: false, fillColor: "#ffffff", fillOpacity: 1 }),
          );
        }
        for (const [lat, lon, value] of line.values) {
          const [r, g, b] = colour("values", (value - low) / (high - low || 1));
          lineLayer.addLayer(
            L.circleMarker([lat, lon], { ...linesAt, interactive: false, radius: 2.4, stroke: false, fillColor: `rgb(${r},${g},${b})`, fillOpacity: 1 }),
          );
        }
      }
    }
    if ($("show-meetings").checked) {
      for (const meeting of result.meetings) {
        const [a, b] = meeting.values;
        const text = document.createElement("div");
        const names = meeting.radargram_ids;
        text.append(
          `${names[0]}: ${say(a)}`,
          document.createElement("br"),
          `${names[1]}: ${say(b)}`,
          document.createElement("br"),
          `They differ by ${say(Math.abs(a - b))}`,
        );
        meetingLayer.addLayer(
          L.circleMarker(meeting.place, { ...meetingsAt, radius: 6, color: "#1a1b1c", weight: 2, fillColor: "#ffffff", fillOpacity: 0.25 }).bindTooltip(text),
        );
      }
    }
  }

  map.on("mousemove", (event) => {
    let value = NaN;
    let uncertainty = NaN;
    if (result) {
      const { bounds, width, height } = result.picture;
      const project = (lat, lon) => L.CRS.EPSG3857.project(L.latLng(lat, lon));
      const [low, high] = bounds.map(([lat, lon]) => project(lat, lon));
      const here = project(event.latlng.lat, event.latlng.lng);
      const x = Math.floor(((here.x - low.x) / (high.x - low.x)) * width);
      const y = Math.floor(((high.y - here.y) / (high.y - low.y)) * height);
      if (x >= 0 && y >= 0 && x < width && y < height) {
        value = pixels.values[y * width + x];
        uncertainty = pixels.uncertainty[y * width + x];
      }
    }
    $("here-value").textContent = say(value);
    $("here-uncertainty").textContent = Number.isNaN(uncertainty) ? "–" : `± ${say(uncertainty)}`;
    $("here-place").textContent = `${event.latlng.lat.toFixed(5)}, ${event.latlng.lng.toFixed(5)}`;
  });

  /* ---------- the outline ---------- */

  async function showOutline() {
    outlineLayer.clearLayers();
    polygons = null;
    arriving = true;
    const id = $("outline").value;
    stopDrawing();
    ring = remembered();
    listDomains();
    drawDomain();
    if ($("delete-outline")) $("delete-outline").hidden = !id;
    $("attributes").textContent = "";
    if (!id) return;
    const collection = await RIDAL.fetchJson(RIDAL.apiPath("outlines", id));
    if ($("outline").value !== id) return;
    const names = new Set(collection.features.flatMap((f) => Object.keys(f.properties)));
    names.delete("ridal_layer");
    $("attributes").textContent =
      `They have: ${[...names, "layer", "area_km2"].join(", ")}. The language is that of derived items.`;
    polygons = L.geoJSON(collection, {
      ...polygonsAt,
      style: styleOf,
      onEachFeature: (feature, layer) => {
        const properties = Object.entries(feature.properties).filter(([, v]) => v !== null && v !== "");
        const text = document.createElement("div");
        for (const [name, value] of properties.slice(0, 8)) {
          text.append(`${name === "ridal_layer" ? "layer" : name}: ${value}`, document.createElement("br"));
        }
        layer.bindTooltip(text, { sticky: true });
        layer.on("click", () => toggle(feature.id));
      },
    });
    outlineLayer.addLayer(polygons);
    // Without moving there, which would keep a surface that comes meanwhile
    // from being gone to.
    map.fitBounds(polygons.getBounds(), { padding: [20, 20], animate: false });
  }

  const inUse = () => new Set(picked ?? result?.polygons ?? []);
  function styleOf(feature) {
    const used = inUse().has(feature.id);
    return { color: OTHER, weight: used ? 0 : 1.5, fillColor: OTHER, fillOpacity: used ? 0.02 : 0.25 };
  }

  /* ---------- the part of it ---------- */

  /* The area drawn is of one outline, and only in this browser: one to share
   * is an outline of its own. */
  const domainKey = () => `ridal.interpolation.${window.location.pathname}.${$("outline").value}`;
  function remembered() {
    try {
      const corners = JSON.parse(RIDAL.remembered(domainKey()));
      return Array.isArray(corners) && corners.length >= 3 ? corners : null;
    } catch {
      return null;
    }
  }

  function listDomains() {
    const others = [...$("outline").options].filter((o) => o.value && !o.selected);
    const before = $("domain-outline").value;
    $("domain-outline").replaceChildren(...others.map((o) => new Option(o.textContent, o.value)));
    if (others.some((o) => o.value === before)) $("domain-outline").value = before;
    const option = $("domain").querySelector('[value="outline"]');
    option.disabled = !others.length;
    if (option.disabled && $("domain").value === "outline") $("domain").value = "";
    sayDomain();
  }

  function sayDomain() {
    for (const part of form.querySelectorAll("[data-domain]")) {
      part.hidden = part.dataset.domain !== $("domain").value;
    }
    $("drawing").textContent = drawing
      ? "Click each corner on the map. Click the first again to finish, or press Escape to stop."
      : "Drag a corner to move it. Lines outside the area are still used.";
    $("draw").hidden = Boolean(drawing);
  }

  function drawDomain() {
    domainLayer.clearLayers();
    if ($("domain").value !== "drawn") return;
    const corners = drawing ?? ring;
    if (!corners) return;
    const places = corners.map(([lon, lat]) => [lat, lon]);
    const style = { ...domainAt, interactive: false, color: "#ffffff", weight: 2.5, dashArray: "8 5", fill: false };
    const shape = drawing ? L.polyline(places, style) : L.polygon(places, style);
    domainLayer.addLayer(shape);
    corners.forEach((corner, i) => {
      const marker = L.marker([corner[1], corner[0]], {
        draggable: !drawing,
        interactive: !drawing,
        keyboard: false,
        icon: L.divIcon({ className: "interpolation-corner", iconSize: [12, 12] }),
      });
      marker.on("drag", () => {
        const { lat, lng } = marker.getLatLng();
        ring[i] = [lng, lat];
        shape.setLatLngs(ring.map(([lon, y]) => [y, lon]));
      });
      marker.on("dragend", () => {
        RIDAL.remember(domainKey(), JSON.stringify(ring));
        ask(0);
      });
      domainLayer.addLayer(marker);
    });
  }

  function startDrawing() {
    drawing = [];
    map.doubleClickZoom.disable();
    map.getContainer().classList.add("is-drawing");
    RIDAL.showTab("map");
    sayDomain();
    drawDomain();
  }

  /** Stop, keeping what was drawn when it is an area. */
  function stopDrawing(keep = false) {
    if (!drawing) return;
    const corners = drawing;
    drawing = null;
    map.doubleClickZoom.enable();
    map.getContainer().classList.remove("is-drawing");
    if (keep) {
      ring = corners;
      RIDAL.remember(domainKey(), JSON.stringify(ring));
    } else if (!ring) {
      $("domain").value = "";
    }
    sayDomain();
    drawDomain();
    ask(0);
  }

  map.on("click", ({ latlng }) => {
    if (!drawing) return;
    const at = ([lon, lat]) => map.latLngToContainerPoint([lat, lon]);
    const here = map.latLngToContainerPoint(latlng);
    if (drawing.length >= 3 && here.distanceTo(at(drawing[0])) < 14) {
      stopDrawing(true);
      return;
    }
    // The second click of a double-click is the corner that is there.
    if (drawing.length && here.distanceTo(at(drawing[drawing.length - 1])) < 4) return;
    drawing.push([latlng.lng, latlng.lat]);
    drawDomain();
  });
  document.addEventListener("keydown", (event) => {
    if (!drawing) return;
    if (event.key === "Escape") stopDrawing();
    if (event.key === "Enter" && drawing.length >= 3) stopDrawing(true);
  });

  function toggle(id) {
    if (drawing) return;
    const next = inUse();
    if (next.has(id)) next.delete(id);
    else next.add(id);
    picked = [...next];
    $("filter").value = "";
    ask(0);
  }

  function sayPolygons() {
    const box = $("chosen-polygons");
    box.replaceChildren();
    if (!$("outline").value || !polygons) return;
    const count = polygons.getLayers().length;
    const used = inUse().size;
    const by = picked ? "clicked on the map" : $("filter").value.trim() ? "by attribute" : "with values on them";
    box.append(`${used} of ${count} polygons, ${by}. Click one on the map to add or remove it. `);
    if (picked) {
      const back = document.createElement("button");
      back.type = "button";
      back.className = "ui-link";
      back.textContent = "Choose those with values";
      back.addEventListener("click", () => {
        picked = null;
        ask(0);
      });
      box.append(back);
    }
  }

  async function listOutlines(chosen) {
    const { outlines } = await RIDAL.fetchJson(RIDAL.apiPath("outlines"));
    const select = $("outline");
    select.replaceChildren(
      ...(outlines.length ? [] : [new Option("None yet", "")]),
      ...outlines.map((o) => new Option(o.name, o.id)),
    );
    select.disabled = !outlines.length;
    if (chosen) select.value = chosen;
  }

  async function addOutline(file) {
    const name = file.name.replace(/\.[^.]+$/, "");
    const id = RIDAL.slugify(name) || "outline";
    working("Reading the outline…");
    try {
      const query = new URLSearchParams({ name, filename: file.name });
      await RIDAL.fetchJson(`${RIDAL.apiPath("outlines", id)}?${query}`, {
        method: "PUT",
        headers: { "Content-Type": "application/octet-stream" },
        body: file,
      });
      picked = null;
      $("filter").value = "";
      await listOutlines(id);
      await showOutline();
      ask(0);
    } catch (error) {
      working("");
      problem(error.message);
    }
  }

  /* ---------- asking ---------- */

  const problem = (message) => {
    $("problem").hidden = !message;
    if (message) RIDAL.setMessage($("problem"), message);
  };
  const working = (message) => {
    $("working").textContent = message;
  };

  /** The settings as the server takes them. */
  function settings() {
    const body = { outline: $("outline").value };
    if ($("item").value === OWN) {
      body.expression = $("expression").value.trim();
      body.unit = $("unit").value;
    } else {
      body.item = $("item").value;
    }
    const boxes = [...document.querySelectorAll("#radargram-list input")];
    if (boxes.some((b) => !b.checked)) {
      body.radargrams = boxes.filter((b) => b.checked).map((b) => b.value);
    }
    const domain = $("domain").value;
    if (domain === "near_lines") {
      body.domain = { kind: domain };
      if ($("distance").value !== "") body.domain.distance = Number($("distance").value);
    } else if (domain === "outline") {
      body.domain = { kind: domain, outline: $("domain-outline").value };
    } else if (domain === "drawn" && ring) {
      body.domain = { kind: domain, ring };
    }
    const cell = $("resolution").value;
    if (cell === "other") {
      if ($("cell").value !== "") body.cell = Number($("cell").value);
    } else if (cell) {
      body.cell = Number(cell);
    }
    if (picked) body.polygons = picked;
    else if ($("filter").value.trim()) body.filter = $("filter").value.trim();
    const edge = form.elements.edge.value;
    if (edge === "limit") body.edge = { kind: "limit" };
    if (edge === "value") body.edge = { kind: "value", value: Number($("edge-value").value) || 0 };
    body.open_divides = $("open-divides").checked;
    body.fill_holes = $("fill-holes").checked;
    if ($("method").value) body.method = $("method").value;
    body.shape = $("shape").value;
    for (const name of ["error", "range", "least", "greatest"]) {
      if ($(name).value !== "") body[name] = Number($(name).value);
    }
    return body;
  }

  /** Ask for the surface once nothing has changed for `wait` milliseconds. */
  function ask(wait = 400) {
    clearTimeout(timer);
    timer = setTimeout(request, wait);
  }

  async function request() {
    asking?.abort();
    const body = settings();
    // Missing something to start with, which is said in its place.
    if (!body.outline || !(body.item || body.expression)) {
      show(null);
      return;
    }
    leave();
    const mine = (asking = new AbortController());
    working("Interpolating…");
    try {
      const answer = await RIDAL.fetchJson(RIDAL.apiPath("interpolation"), {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(body),
        signal: mine.signal,
      });
      if (asking !== mine) return;
      problem("");
      show(answer);
    } catch (error) {
      if (asking !== mine) return;
      // The last surface is of other settings, so it goes.
      show(null);
      problem(error.message);
    }
    working("");
  }

  function show(answer) {
    result = answer;
    if (result) {
      pixels = {
        values: numbers(result.picture.values),
        uncertainty: numbers(result.picture.uncertainty),
        mostUncertain: 0,
      };
      for (const v of pixels.uncertainty) {
        if (v > pixels.mostUncertain) pixels.mostUncertain = v;
      }
      if (arriving) map.fitBounds(result.picture.bounds, { padding: [30, 30], animate: false });
      arriving = false;
    }
    if ($("save-map")) $("save-map").disabled = !result || Boolean(opened);
    $("download").disabled = !result;
    $("download-uncertainty").disabled = !result;
    drawSurface();
    drawLines();
    polygons?.setStyle(styleOf);
    sayPolygons();
    sayPlaceholders();
    drawResult();
  }

  /** What an empty box came to. */
  function sayPlaceholders() {
    const unit = UNITS[result?.unit] ?? "";
    for (const place of form.querySelectorAll("[data-unit]")) place.textContent = unit;
    const came = {
      cell: result?.resolution.cell,
      distance: result?.suggested_distance,
      error: result && Number(result.error.size.toPrecision(2)),
      range: result?.variogram && Math.round(result.variogram.range),
      least: result?.least,
      greatest: result?.greatest,
    };
    for (const [name, value] of Object.entries(came)) $(name).placeholder = value ?? "";
    $("resolution").options[0].textContent = result
      ? `Recommended (${result.resolution.cell} m)`
      : "Recommended";
    for (const option of $("resolution").options) {
      option.disabled = Boolean(result) && Number(option.value) > 0 && Number(option.value) < result.resolution.finest;
    }
    $("resolution-why").textContent = result ? whyResolution(result) : "";
    $("edge-auto").textContent = !result
      ? "What suits the values"
      : result.unit === "dimensionless"
        ? "What suits the values (it only ends there)"
        : "What suits the values (0)";
  }

  function whyResolution({ resolution: best, grid }) {
    const change = say(best.change * (grid.cell / best.cell));
    const gap = Number(best.gap.toPrecision(2));
    const now = `The surface changes by about ${change} from one cell of ${grid.cell} m to the next, and a line may be off by ${say(best.error)}.`;
    const finest = ` The finest possible here is ${best.finest} m.`;
    if (grid.cell > best.cell) return `${now} Smaller cells would show more of what was measured.${finest}`;
    const lines = `The lines are about ${gap} m apart`;
    if (grid.cell < best.cell) return `${now} ${lines}: cells this small look smoother but tell no more.${finest}`;
    return `${now} ${lines}, so smaller cells tell no more.${finest}`;
  }

  /* ---------- the result ---------- */

  const element = (tag, options = {}, ...children) => {
    const made = Object.assign(document.createElement(tag), options);
    made.append(...children);
    return made;
  };
  const panel = (title, ...children) =>
    element(
      "section",
      { className: "ui-panel" },
      element("h2", { className: "ui-panel__title", textContent: title }),
      element("div", { className: "ui-panel__body" }, ...children),
    );
  const hint = (text) => element("p", { className: "ui-hint", textContent: text });
  const facts = (pairs) =>
    element(
      "dl",
      { className: "ui-facts" },
      ...pairs.flatMap(([name, value]) => [
        element("dt", { textContent: name }),
        element("dd", { textContent: value }),
      ]),
    );

  function drawResult() {
    const host = $("result");
    if (!result) {
      host.replaceChildren(panel("Result", start()));
      return;
    }
    const unit = UNITS[result.unit];
    host.replaceChildren(...(opened ? [aboutMap()] : []), legend(), summary(unit), accuracy(), meetings(), ...variogram(unit));
  }

  /** What is missing before there can be a surface. */
  function start() {
    const list = element("ol");
    const step = (done, text) => {
      list.append(element("li", { textContent: done ? `${text} Done.` : text }));
    };
    step(items.length || $("item").value === OWN, "Make a derived item, such as the ice thickness, on the Layers page.");
    step($("outline").value, "Add an outline of the glacier: a GeoPackage, a GeoJSON file or a zipped Shapefile.");
    return list;
  }

  function legend() {
    const [low, high] = span();
    const canvas = element("canvas", { width: 256, height: 1 });
    const context = canvas.getContext("2d");
    for (let i = 0; i < 256; i += 1) {
      context.fillStyle = `rgb(${colour(shown, i / 255).join(",")})`;
      context.fillRect(i, 0, 1, 1);
    }
    const ends = element("div");
    for (const part of [0, 0.5, 1]) {
      ends.append(element("span", { textContent: say(low + (high - low) * part) }));
    }
    const box = element("div", { className: "interpolation-legend" }, canvas, ends);
    const title = shown === "values" ? result.name : `Uncertainty of ${result.name}`;
    return panel(
      title,
      box,
      ...(shown === "uncertainty"
        ? [hint("One standard deviation, as the model sees it. The comparison below is the harder test.")]
        : []),
    );
  }

  function summary(unit) {
    const pairs = [
      ["Mean", say(result.mean)],
      ["From", `${say(result.lowest)} to ${say(result.highest)}`],
      ["Area", `${(result.area / 1e6).toFixed(2)} km²`],
    ];
    if (unit === "m") pairs.push(["Volume", `${((result.area * result.mean) / 1e9).toFixed(4)} km³`]);
    const { grid } = result;
    pairs.push(["Grid", `${grid.columns} × ${grid.rows} cells of ${grid.cell} m, ${result.crs}`]);
    const notes = [];
    if (result.outside) {
      notes.push(`${result.outside} of ${result.outside + result.used} values are outside the chosen polygons and are not used.`);
    }
    if (result.empty_parts) {
      notes.push(`${result.empty_parts} polygon${result.empty_parts > 1 ? "s have" : " has"} no value on ${result.empty_parts > 1 ? "them" : "it"} and ${result.empty_parts > 1 ? "are" : "is"} left empty.`);
    }
    const far = [];
    if (!$("domain").value && result.far >= 0.05) {
      const only = element("button", {
        type: "button",
        className: "ui-link",
        textContent: "Interpolate only near the lines",
      });
      only.addEventListener("click", () => {
        $("domain").value = "near_lines";
        $("distance").value = "";
        sayDomain();
        ask(0);
      });
      far.push(
        element("p", {
          className: "ui-message ui-message--warning",
          textContent: `${Math.round(result.far * 100)} % of the surface is more than ${result.suggested_distance} m from any line, where the lines say little about it.`,
        }),
        only,
      );
    }
    return panel("Surface", facts(pairs), ...notes.map(hint), ...far);
  }

  function accuracy() {
    if (!result.scores.length) {
      return panel("How well it predicts", hint("There are too few values to leave any out and see."));
    }
    const best = result.scores[0].method;
    const rows = result.scores.map((score) => {
      const name = element("td", { textContent: METHODS[score.method] });
      if (score.method === result.method) name.style.fontWeight = "600";
      const bias = `${score.bias > 0 ? "+" : ""}${say(score.bias)}`;
      return element(
        "tr",
        {},
        name,
        element("td", { className: "ui-number", textContent: say(score.rmse) }),
        element("td", { className: "ui-number", textContent: bias }),
      );
    });
    const head = element(
      "tr",
      {},
      element("th", { textContent: "Method" }),
      element("th", { className: "ui-number", textContent: "Error" }),
      element("th", { className: "ui-number", textContent: "Bias" }),
    );
    const table = RIDAL.scrollingTable("", element("thead", {}, head), element("tbody", {}, ...rows));
    const how = result.left_out_lines
      ? "Each line was left out in turn and predicted from the others. This is how far off that was."
      : "Parts of the lines were left out in turn, since there are fewer than three lines. This is how far off predicting them was.";
    return panel(
      "How well it predicts",
      table,
      hint(result.method === best ? how : `${how} ${METHODS[best]} does better here than the method chosen.`),
    );
  }

  function meetings() {
    const n = result.meetings.length;
    const set = $("error").value !== "";
    const size = say(result.error.size);
    if (!n) {
      return panel("Where lines meet", hint(`No lines cross, so nothing tells how far off they are. ${set ? "The line error given is" : "It is assumed to be"} ${size}.`));
    }
    const differences = result.meetings.map((m) => Math.abs(m.values[0] - m.values[1])).sort((a, b) => a - b);
    const text = Number($("error").value) === 0 && set
      ? "The line error is 0, so the surface goes through both values where lines disagree."
      : "Neither line is taken to be right. Each difference is split between the two, and fades out along them.";
    return panel(
      "Where lines meet",
      facts([
        ["Places", String(n)],
        ["Median difference", say(differences[Math.floor(n / 2)])],
        ["Largest", say(differences[n - 1])],
        ["Error of a line", `${size}${set ? " (given)" : ""}`],
      ]),
      hint(text),
    );
  }

  /** The semivariance against distance, and the model through it. */
  function variogram(unit) {
    const { variogram: v } = result;
    if (!v || !v.bins.length) return [];
    const [W, H, left, bottom, top] = [300, 150, 38, 26, 8];
    const far = v.curve[v.curve.length - 1][0];
    const high = Math.max(...v.bins.map((b) => b.semivariance), ...v.curve.map((c) => c[1])) * 1.05 || 1;
    const x = (h) => left + (h / far) * (W - left - 8);
    const y = (g) => H - bottom - (g / high) * (H - bottom - top);
    const make = (tag, attributes, text) => {
      const made = document.createElementNS("http://www.w3.org/2000/svg", tag);
      for (const [name, value] of Object.entries(attributes)) made.setAttribute(name, value);
      if (text) made.textContent = text;
      return made;
    };
    const chart = make("svg", { viewBox: `0 0 ${W} ${H}`, class: "interpolation-chart", role: "img", "aria-label": "Variogram" });
    chart.append(
      make("line", { x1: left, x2: W - 8, y1: y(0), y2: y(0) }),
      make("line", { x1: left, x2: left, y1: top, y2: y(0) }),
      make("text", { x: left, y: H - 13, "text-anchor": "middle" }, "0"),
      make("text", { x: W - 8, y: H - 13, "text-anchor": "end" }, `${Math.round(far)} m`),
      make("text", { x: (W + left) / 2, y: H - 3, "text-anchor": "middle" }, "distance between two values"),
      make("text", { x: left - 4, y: top + 8, "text-anchor": "end" }, String(Number(high.toPrecision(2)))),
      make("path", { d: v.curve.map(([h, g], i) => `${i ? "L" : "M"}${x(h).toFixed(1)} ${y(g).toFixed(1)}`).join("") }),
    );
    for (const bin of v.bins) {
      const dot = make("circle", { cx: x(bin.distance), cy: y(bin.semivariance), r: 3 });
      dot.append(make("title", {}, `${Math.round(bin.distance)} m: ${say(bin.semivariance, unit ? `${unit}²` : "")}, ${bin.pairs} pairs`));
      chart.append(dot);
    }
    const about = result.method === "kriging_edge_trend" ? " What the distance from the edge explains is taken out first." : "";
    return [
      panel(
        "Variogram",
        chart,
        hint(`Half the squared difference between values, by how far apart they are. The model levels out at ${Math.round(v.range)} m.${about}`),
      ),
    ];
  }

  /* ---------- downloading ---------- */

  const link = (href, name) => {
    const made = element("a", { href, download: name });
    document.body.append(made);
    made.click();
    made.remove();
  };
  const mapFile = (id, uncertainty = false) =>
    `${RIDAL.apiPath("interpolation", "maps", id, "geotiff")}${uncertainty ? "?uncertainty=true" : ""}`;

  async function download(uncertainty) {
    if (opened) {
      link(mapFile(opened.id, uncertainty), "");
      return;
    }
    working("Writing the file…");
    try {
      const response = await fetch(RIDAL.apiPath("interpolation", "geotiff"), {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ settings: settings(), uncertainty }),
      });
      if (!response.ok) {
        const body = await response.json().catch(() => null);
        throw new Error(body?.error?.message || RIDAL.upstreamMessage(response.status));
      }
      const href = URL.createObjectURL(await response.blob());
      link(href, RIDAL.filenameFrom(response.headers.get("content-disposition")));
      setTimeout(() => URL.revokeObjectURL(href), 0);
    } catch (error) {
      problem(error.message);
    }
    working("");
  }

  /* ---------- saved maps ---------- */

  const mapsPath = (...rest) => RIDAL.apiPath("interpolation", "maps", ...rest);
  const day = (at) => {
    const when = new Date(at);
    return Number.isNaN(when.getTime()) ? at : when.toLocaleDateString();
  };
  const action = (text, does, className = "ui-link") => {
    const made = element("button", { type: "button", className, textContent: text });
    made.addEventListener("click", does);
    return made;
  };

  /** Have the address name the map shown, so that it can be sent to someone. */
  function address() {
    const here = new URL(window.location.href);
    if (opened) here.searchParams.set("map", opened.id);
    else here.searchParams.delete("map");
    here.hash = "";
    window.history.replaceState(null, "", here);
  }

  function leave() {
    if (!opened) return;
    opened = null;
    address();
  }

  /** Put settings in the form as they were sent. */
  async function fill(s) {
    $("item").value = s.item ?? OWN;
    if (s.expression) $("expression").value = s.expression;
    if (s.unit) $("unit").value = s.unit;
    $("own-expression").hidden = $("item").value !== OWN;
    for (const box of document.querySelectorAll("#radargram-list input")) {
      box.checked = !s.radargrams || s.radargrams.includes(box.value);
    }
    sayRadargrams();
    $("outline").value = s.outline;
    picked = s.polygons ?? null;
    $("filter").value = s.filter ?? "";
    await showOutline();
    $("domain").value = s.domain?.kind ?? "";
    $("distance").value = s.domain?.distance ?? "";
    if (s.domain?.outline) $("domain-outline").value = s.domain.outline;
    if (s.domain?.ring) ring = s.domain.ring;
    sayDomain();
    drawDomain();
    const cell = s.cell ? String(s.cell) : "";
    const listed = [...$("resolution").options].some((o) => o.value === cell);
    $("resolution").value = listed ? cell : "other";
    $("cell").value = listed ? "" : cell;
    $("other-cell").hidden = listed;
    form.elements.edge.value = s.edge?.kind ?? "";
    $("edge-value").value = s.edge?.value ?? 0;
    $("open-divides").checked = s.open_divides ?? true;
    $("fill-holes").checked = Boolean(s.fill_holes);
    $("method").value = s.method ?? "";
    $("shape").value = s.shape ?? "matern";
    for (const name of ["error", "range", "least", "greatest"]) $(name).value = s[name] ?? "";
  }

  async function openMap(id) {
    clearTimeout(timer);
    asking?.abort();
    const mine = (asking = new AbortController());
    working("Opening the map…");
    try {
      const answer = await RIDAL.fetchJson(mapsPath(id), { signal: mine.signal });
      if (asking !== mine) return;
      await fill(answer.settings);
      if (asking !== mine) return;
      clearTimeout(timer);
      problem("");
      opened = { ...answer.map, changed: answer.changed };
      arriving = true;
      show(answer.surface);
      address();
      RIDAL.showTab("map");
    } catch (error) {
      if (asking !== mine) return;
      problem(error.message);
    }
    working("");
  }

  function aboutMap() {
    const map = opened;
    const notes = [];
    if (map.changed) {
      notes.push(
        element("p", {
          className: "ui-message ui-message--warning",
          textContent: "The picks or the outline have changed since. This is the map as it was saved.",
        }),
      );
    } else if (map.changed === null) {
      notes.push(hint("It is made of other picks than you see, so whether they have changed since is not known."));
    }
    const actions = element("div", { className: "ui-actions" });
    actions.append(action("Interpolate again", () => ask(0)));
    if (map.may_change) {
      actions.append(
        action("Change…", () => openSaving(map)),
        action("Delete", () => deleteMaps([map]), "ui-link ui-link--danger"),
      );
    }
    return panel(
      map.name,
      facts([
        ["Saved", `${day(map.at)} by ${map.by}`],
        ["Seen by", map.shared ? "everyone in the project" : `${map.by} and operators`],
        ["Size", RIDAL.formatBytes(map.bytes)],
      ]),
      ...notes,
      actions,
    );
  }

  let maps = [];

  async function listMaps() {
    const list = await RIDAL.fetchJson(mapsPath());
    maps = list.maps;
    const room = [
      maps.length
        ? `${maps.length} map${maps.length === 1 ? "" : "s"}, ${RIDAL.formatBytes(list.bytes)} together.`
        : "No map has been saved yet.",
    ];
    if (list.allowance !== null && $("save-map")) {
      room.push(`Yours take ${RIDAL.formatBytes(list.own_bytes)} of the ${RIDAL.formatBytes(list.allowance)} you may use.`);
    }
    $("maps-room").textContent = room.join(" ");
    drawMaps();
  }

  function drawMaps() {
    const order = $("maps-order").value;
    const sorted = [...maps];
    if (order === "bytes") sorted.sort((a, b) => b.bytes - a.bytes);
    if (order === "name" || order === "by") sorted.sort((a, b) => a[order].localeCompare(b[order]));
    const change = maps.some((m) => m.may_change);
    const head = element("tr", {}, ...(change ? [element("th")] : []));
    for (const name of ["Map", "Size", "Cell", "Saved", "Seen by", ""]) {
      head.append(element("th", { textContent: name, className: ["Cell", "Size"].includes(name) ? "ui-number" : "" }));
    }
    const rows = sorted.map((m) => {
      const row = element("tr");
      if (change) {
        const cell = element("td");
        if (m.may_change) {
          const box = element("input", { type: "checkbox", value: m.id });
          box.setAttribute("aria-label", `Choose ${m.name}`);
          box.addEventListener("change", sayChosen);
          cell.append(box);
        }
        row.append(cell);
      }
      const open = m.may_open
        ? action(m.name, () => {
            $("maps-dialog").close();
            openMap(m.id);
          })
        : element("span", { textContent: m.name, title: "Opening someone else's picks needs the download scope picks." });
      row.append(
        element("td", {}, open, element("small", { textContent: `${m.what}, ${m.outline}` })),
        element("td", { className: "ui-number", textContent: RIDAL.formatBytes(m.bytes) }),
        element("td", { className: "ui-number" }, `${m.cell} m`, element("small", { textContent: `${m.columns} × ${m.rows}` })),
        element("td", {}, day(m.at), element("small", { textContent: m.by })),
        element("td", { textContent: m.shared ? "Everyone" : "Owner, operators" }),
        element("td", {}, ...(m.may_open ? [element("a", { href: mapFile(m.id), download: "", textContent: "GeoTIFF" })] : [])),
      );
      return row;
    });
    $("maps-table").replaceChildren(
      ...(rows.length ? [RIDAL.scrollingTable("", element("thead", {}, head), element("tbody", {}, ...rows))] : []),
    );
    sayChosen();
  }

  const chosenMaps = () => {
    const ids = [...$("maps-table").querySelectorAll("input:checked")].map((b) => b.value);
    return maps.filter((m) => ids.includes(m.id));
  };
  const together = (some) => RIDAL.formatBytes(some.reduce((sum, m) => sum + m.bytes, 0));

  function sayChosen() {
    const chosen = chosenMaps();
    $("maps-delete").hidden = !chosen.length;
    $("maps-delete").textContent = `Delete ${chosen.length} (${together(chosen)})`;
  }

  async function deleteMaps(some) {
    const what = some.length === 1 ? `the map "${some[0].name}"` : `${some.length} maps`;
    if (!window.confirm(`Delete ${what} (${together(some)}), for everyone?`)) return;
    const failed = [];
    for (const map of some) {
      try {
        await RIDAL.fetchJson(mapsPath(map.id), { method: "DELETE" });
        // Its settings are still in the form, so a new surface takes its place.
        if (opened?.id === map.id) ask(0);
      } catch (error) {
        failed.push(error.message);
      }
    }
    if ($("maps-dialog").open) {
      await listMaps().catch((error) => failed.push(error.message));
      mapsProblem(failed.join("\n"));
    } else {
      problem(failed.join("\n"));
    }
  }

  const mapsProblem = (message) => {
    $("maps-problem").hidden = !message;
    if (message) RIDAL.setMessage($("maps-problem"), message);
  };

  function openMaps() {
    mapsProblem("");
    $("maps-dialog").showModal();
    listMaps().catch((error) => mapsProblem(error.message));
  }

  /** The dialog that saves what is shown, or changes `map`. */
  function openSaving(map = null) {
    $("save-title").textContent = map ? "Change map" : "Save map";
    $("save-name").value = map?.name ?? `${result.name}, ${$("outline").selectedOptions[0].textContent}`;
    $("save-shared").checked = Boolean(map?.shared);
    const released = items.find((i) => i.id === $("item").value)?.audience === "released";
    const mayShare = map ? map.may_share || map.shared : released || $("save-dialog").dataset.shares === "all";
    $("save-shared").disabled = !mayShare;
    $("save-problem").hidden = true;
    const { columns, rows } = result.grid;
    const why = mayShare ? "" : "Only an administrator can share a map of picks that are not yours and not released. ";
    $("save-hint").textContent = map
      ? why
      : `${why}It takes at most ${RIDAL.formatBytes(columns * rows * 8 + MAP_FACTS)}, and stays as it is when the picks change. Operators can see and delete every map.`;
    $("save-dialog").dataset.map = map?.id ?? "";
    $("save-dialog").showModal();
    $("save-name").select();
  }

  async function save(event) {
    event.preventDefault();
    const id = $("save-dialog").dataset.map;
    const body = { name: $("save-name").value, shared: $("save-shared").checked };
    if (!id) body.settings = settings();
    $("save-confirm").disabled = true;
    try {
      const map = await RIDAL.fetchJson(id ? mapsPath(id) : mapsPath(), {
        method: id ? "PATCH" : "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(body),
      });
      $("save-dialog").close();
      opened = { ...map, changed: id ? opened.changed : false };
      address();
      show(result);
    } catch (error) {
      $("save-problem").hidden = false;
      RIDAL.setMessage($("save-problem"), error.message);
    }
    $("save-confirm").disabled = false;
  }

  $("open-maps").addEventListener("click", openMaps);
  $("maps-close").addEventListener("click", () => $("maps-dialog").close());
  $("maps-order").addEventListener("change", drawMaps);
  $("maps-delete").addEventListener("click", () => deleteMaps(chosenMaps()));
  $("save-map")?.addEventListener("click", () => openSaving());
  $("save-cancel")?.addEventListener("click", () => $("save-dialog").close());
  $("save-form")?.addEventListener("submit", save);

  /* ---------- the form ---------- */

  form.addEventListener("submit", (event) => event.preventDefault());
  form.addEventListener("input", (event) => {
    if (event.target.id === "outline-file") return;
    if (event.target.id === "edge-value") form.elements.edge.value = "value";
    if (event.target.id === "filter") picked = null;
    if (event.target.id === "resolution") $("other-cell").hidden = $("resolution").value !== "other";
    if (event.target.id === "domain") {
      if ($("domain").value === "drawn" && !ring) {
        startDrawing();
        return;
      }
      stopDrawing();
      sayDomain();
      drawDomain();
    }
    $("own-expression").hidden = $("item").value !== OWN;
    if (event.target.closest("#radargram-list")) sayRadargrams();
    if (event.target.id === "outline") {
      picked = null;
      $("filter").value = "";
      showOutline().catch((error) => problem(error.message));
    }
    ask(["text", "number", "textarea"].includes(event.target.type) ? 600 : 50);
  });
  for (const button of $("shown").querySelectorAll("button")) {
    button.addEventListener("click", () => {
      shown = button.value;
      for (const other of $("shown").querySelectorAll("button")) {
        other.setAttribute("aria-pressed", String(other === button));
      }
      if (!result) return;
      drawSurface();
      drawLines();
      drawResult();
    });
  }
  for (const id of ["show-lines", "show-meetings"]) $(id).addEventListener("change", drawLines);
  $("opacity").addEventListener("input", () => picture?.setOpacity(Number($("opacity").value) / 100));
  $("download").addEventListener("click", () => download(false));
  $("download-uncertainty").addEventListener("click", () => download(true));
  $("add-outline")?.addEventListener("click", () => $("outline-file").click());
  $("outline-file")?.addEventListener("change", (event) => {
    const [file] = event.target.files;
    if (file) addOutline(file);
    event.target.value = "";
  });
  $("draw").addEventListener("click", startDrawing);
  $("delete-outline")?.addEventListener("click", async () => {
    const select = $("outline");
    const name = select.selectedOptions[0].textContent;
    if (!window.confirm(`Delete the outline "${name}" from the project, for everyone?`)) return;
    try {
      await RIDAL.fetchJson(RIDAL.apiPath("outlines", select.value), { method: "DELETE" });
      picked = null;
      await listOutlines();
      await showOutline();
      ask(0);
    } catch (error) {
      problem(error.message);
    }
  });

  function sayRadargrams() {
    const boxes = [...document.querySelectorAll("#radargram-list input")];
    const used = boxes.filter((b) => b.checked).length;
    $("radargrams").firstElementChild.textContent =
      `Radargrams: ${used === boxes.length ? "all" : `${used} of ${boxes.length}`}`;
  }

  (async function begin() {
    drawResult();
    try {
      const [derived, layers, datasets] = await Promise.all([
        RIDAL.fetchJson(RIDAL.apiPath("derived")),
        RIDAL.fetchJson(RIDAL.apiPath("layers")),
        RIDAL.fetchJson(RIDAL.apiPath("datasets")),
        listOutlines(),
      ]);
      items = derived.items;
      const group = element("optgroup", { label: "Derived items" });
      group.append(...items.map((item) => new Option(item.name, item.id)));
      $("item").replaceChildren(...(items.length ? [group] : []), new Option("An expression…", OWN));
      $("own-expression").hidden = $("item").value !== OWN;
      if (layers.layers.length) $("expression").placeholder = `median(${layers.layers[0].id})`;
      $("radargram-list").append(
        ...datasets.entries
          .filter((entry) => !entry.unlisted)
          .map((entry) =>
            element(
              "label",
              { className: "ui-check" },
              element("input", { type: "checkbox", value: entry.radargram_id, checked: true }),
              element("span", { textContent: entry.effective_label }),
            ),
          ),
      );
      const saved = new URLSearchParams(window.location.search).get("map");
      if (window.location.hash === "#maps") openMaps();
      if (saved) {
        await openMap(saved);
        if (opened) return;
        // Deleted, or not for this reader. The page says so over a new one.
        const why = $("problem").textContent;
        address();
        await showOutline();
        await request();
        problem(why);
        return;
      }
      await showOutline();
      request();
    } catch (error) {
      problem(error.message);
    }
  })();
})();
