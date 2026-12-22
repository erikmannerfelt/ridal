/* The settings page: my settings, the project's, and who may do what.
 *
 * First-party, embedded via assets.rs, loaded after app.js. Deliberately
 * NOT under assets/vendor/ -- scripts/vendor_leaflet.sh does `rm -rf` on
 * that directory.
 *
 * One page of the many is shown at a time, but there is one save bar for all
 * of them: each form is compared with what the server last said, whatever
 * differs is unsaved, and Save sends each form that has something to send.
 * What cannot wait, such as removing a member, applies at once and is not
 * part of that.
 *
 * Wrapped in an IIFE so it declares nothing globally; `assets.rs` has a
 * test that fails if any two scripts on a page collide.
 */
(function () {
  "use strict";

  const byId = (id) => document.getElementById(id);

  const pages = [...document.querySelectorAll("[data-page]")];
  if (pages.length === 0) return; // Not a project.

  const GIB = 1024 ** 3;
  /* Shared with the upload progress readout so both describe bytes the same
   * way (#173, #175). */
  const formatBytes = RIDAL.formatBytes;

  const errorBox = byId("settings-error");

  /* What the server last answered with. */
  let settings = {};
  let canEditProject = false;
  /* Two lists, as the settings endpoint answers them: `offeredBasemaps` is
   * what can be chosen (the project's, plus the built-in), and `basemaps` is
   * the project's own editable entries. Only the second is ever sent back. */
  let offeredBasemaps = [];
  let basemaps = [];
  let overlays = [];
  /* The render profiles by name, for the overview profile a Save writes back
   * into one: a profile is stored whole. */
  let renderProfiles = new Map();
  let personalProfiles = new Map();

  const showError = (message) => {
    RIDAL.setMessage(errorBox, message);
    errorBox.hidden = false;
    errorBox.scrollIntoView({ block: "nearest" });
  };
  const clearError = () => {
    errorBox.hidden = true;
    errorBox.textContent = "";
  };

  /* Send JSON and surface the server's own message on failure. */
  async function send(method, url, body) {
    const response = await fetch(url, {
      method,
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    });
    if (response.status === 204) return null;
    const parsed = await response.json().catch(() => null);
    if (!response.ok) {
      throw new Error(
        parsed?.error?.message || RIDAL.upstreamMessage(response.status),
      );
    }
    return parsed;
  }

  /* Take `?profile=` off this page's address and off the menu's links
   * (#432). The menu carries the page's profile through every link so that
   * one chosen on the catalog survives a trip round the menu. After a
   * profile is changed here, that same carrying would take the old one
   * back to the catalog and shadow the new default, which looks as if the
   * save did nothing. Changing the default is the clearer statement, so it
   * wins. */
  const dropProfileOverride = () => {
    const strip = (href) => {
      const url = new URL(href, location.href);
      if (!url.searchParams.has("profile") && !url.searchParams.has("overview")) return null;
      url.searchParams.delete("profile");
      url.searchParams.delete("overview");
      return url;
    };
    const page = strip(location.href);
    if (page) window.history.replaceState(window.history.state, "", page);
    for (const link of document.querySelectorAll("header a[href]")) {
      const target = strip(link.getAttribute("href"));
      if (target) link.href = target.pathname + target.search + target.hash;
    }
  };

  /* ---- Pages --------------------------------------------------------- *
   *
   * Which page is shown is in the address (`#members`), so it can be linked
   * to and the Back button works. */

  const pageLinks = [...document.querySelectorAll("[data-page-link]")];
  const pageChoice = byId("page-choice");
  const find = byId("find-setting");
  let shownPage = pages[0].dataset.page;

  function showPage(name) {
    if (!pages.some((page) => page.dataset.page === name)) name = pages[0].dataset.page;
    const changed = name !== shownPage;
    shownPage = name;
    for (const page of pages) page.hidden = page.dataset.page !== name;
    for (const link of pageLinks) {
      if (link.dataset.pageLink === name) link.setAttribute("aria-current", "true");
      else link.removeAttribute("aria-current");
    }
    pageChoice.value = name;
    byId("nothing-found").hidden = true;
    if (changed) document.querySelector(".ui-well").scrollTop = 0;
    if (name === "history") loadHistory();
    showUnsaved();
  }

  for (const title of document.querySelectorAll("nav[aria-label='Settings'] .ui-panel")) {
    const group = document.createElement("optgroup");
    group.label = title.querySelector("h2").textContent;
    for (const link of title.querySelectorAll("[data-page-link]")) {
      group.append(new Option(link.textContent.trim(), link.dataset.pageLink));
    }
    pageChoice.append(group);
  }
  pageChoice.addEventListener("change", () => {
    location.hash = pageChoice.value;
  });
  window.addEventListener("hashchange", () => {
    stopFinding();
    showPage(location.hash.slice(1));
  });

  /* Finding shows every page at once with only the settings that match, and
   * goes back to the one page when the box is emptied. */
  function stopFinding() {
    find.value = "";
    for (const row of document.querySelectorAll("[data-unfound]")) {
      row.removeAttribute("data-unfound");
    }
    document.body.classList.remove("is-finding");
  }

  find.addEventListener("input", () => {
    const wanted = find.value.trim().toLowerCase();
    if (!wanted) {
      stopFinding();
      showPage(shownPage);
      return;
    }
    document.body.classList.add("is-finding");
    let found = 0;
    for (const page of pages) {
      const title = page.querySelector(".ui-title");
      const whole = title.textContent.toLowerCase().includes(wanted);
      let here = whole ? 1 : 0;
      for (const row of page.querySelectorAll("[data-setting]")) {
        const hit = whole || row.firstElementChild.textContent.toLowerCase().includes(wanted);
        row.toggleAttribute("data-unfound", !hit);
        if (hit) here += 1;
      }
      page.toggleAttribute("data-found-whole", whole);
      page.hidden = here === 0;
      found += here;
    }
    byId("nothing-found").hidden = found > 0;
  });

  /* ---- What is unsaved ------------------------------------------------ *
   *
   * Each entry is a form the save bar is about. `values` is what it says
   * now, as a list to compare with the list it had when it was filled in;
   * `save` sends it. */

  const formValues = (form) =>
    [...form.elements]
      .filter((control) => control.matches("input, select, textarea"))
      .map((control) => (control.type === "checkbox" ? control.checked : control.value));

  const forms = [];
  function register(id, page, save, values) {
    const form = byId(id);
    if (!form) return;
    const entry = { form, page, save, values: values || (() => formValues(form)), saved: null };
    forms.push(entry);
    form.addEventListener("input", showUnsaved);
    form.addEventListener("change", showUnsaved);
    form.addEventListener("submit", (event) => {
      event.preventDefault();
      saveAll();
    });
  }

  const remember = () => {
    for (const entry of forms) entry.saved = entry.values().map(String);
    showUnsaved();
  };

  const changesIn = (entry) => {
    if (!entry.saved) return 0;
    const now = entry.values().map(String);
    let count = Math.abs(now.length - entry.saved.length);
    now.forEach((value, i) => {
      if (i < entry.saved.length && value !== entry.saved[i]) count += 1;
    });
    return count;
  };

  const saveBar = byId("save-bar");
  let saving = false;

  function showUnsaved() {
    showSources();
    const changed = new Map();
    let total = 0;
    for (const entry of forms) {
      const count = changesIn(entry);
      if (count) changed.set(entry.page, true);
      total += count;
    }
    for (const link of pageLinks) {
      link.toggleAttribute("data-unsaved", changed.has(link.dataset.pageLink));
    }
    if (!saveBar || saving) return total;
    saveBar.toggleAttribute("data-unsaved", total > 0);
    byId("save-state").textContent = total
      ? `${total} unsaved ${total === 1 ? "change" : "changes"}`
      : shownPage === "members"
        ? "Changes here apply at once"
        : "All changes saved";
    return total;
  }

  async function saveAll() {
    if (saving || !saveBar) return;
    const changed = forms.filter((entry) => changesIn(entry) > 0);
    if (changed.length === 0) return;
    clearError();
    saving = true;
    byId("save-state").textContent = "Saving…";
    byId("save-settings").disabled = true;
    let problem = null;
    for (const entry of changed) {
      try {
        await entry.save();
        entry.saved = entry.values().map(String);
      } catch (error) {
        // The rest are still tried: they are about other things, and stopping
        // would leave it unclear which of them were saved.
        problem ??= { entry, message: error.message };
      }
    }
    saving = false;
    byId("save-settings").disabled = false;
    if (problem) {
      if (problem.entry.page !== shownPage) {
        stopFinding();
        location.hash = problem.entry.page;
        showPage(problem.entry.page);
      }
      showUnsaved();
      showError(problem.message);
      return;
    }
    await load();
    byId("save-state").textContent = "Saved";
  }

  if (saveBar) {
    byId("save-settings").addEventListener("click", saveAll);
    byId("discard-settings").addEventListener("click", () => load());
  }

  /* A page with pending edits does not leave without asking. The same guard
   * picker.js puts on unsaved picks, for the same reason: the work is in
   * the page and nowhere else until Save. */
  window.addEventListener("beforeunload", (event) => {
    if (forms.some((entry) => changesIn(entry) > 0)) event.preventDefault();
  });

  /* Read the settings again after something that applied at once, and put
   * back what was being edited. */
  async function reload() {
    const edited = [];
    for (const entry of forms) {
      if (!changesIn(entry)) continue;
      for (const control of entry.form.querySelectorAll("[id]")) {
        if (!control.matches("input, select, textarea")) continue;
        edited.push([control.id, control.type === "checkbox" ? control.checked : control.value]);
      }
    }
    const lists = { basemaps, overlays };
    const listsChanged = ["basemap-form", "overlay-form"].some((id) => {
      const entry = forms.find((one) => one.form.id === id);
      return entry && changesIn(entry) > 0;
    });
    await load();
    if (listsChanged) {
      ({ basemaps, overlays } = lists);
      renderBasemaps();
      renderOverlays();
    }
    for (const [id, value] of edited) {
      const control = byId(id);
      if (!control) continue;
      if (control.type === "checkbox") control.checked = value;
      else control.value = value;
    }
    showUnsaved();
  }

  /* ---- Filling in ----------------------------------------------------- */

  const setValue = (id, value) => {
    const control = byId(id);
    if (!control) return;
    if (control.type === "checkbox") control.checked = value;
    else control.value = value;
  };

  /* Fill a <select>. `empty` names the "unset" choice, which is a real
   * option rather than a placeholder: choosing it clears the setting instead
   * of storing the name of the fallback, which is what lets a later change
   * to the layer below reach whoever never chose. */
  function fill(id, options, selected, empty) {
    const select = byId(id);
    if (!select) return;
    const entries = empty === undefined ? [] : [new Option(empty, "")];
    entries.push(...options.map(([value, label]) => new Option(label, value)));
    const wanted = selected === null || selected === undefined ? "" : String(selected);
    // A stored name that is no longer offered would otherwise show as the
    // first option. The server already falls back, and this is the page to
    // learn it on.
    if (wanted && !entries.some((option) => option.value === wanted)) {
      entries.push(new Option(`${wanted} (no longer offered)`, wanted));
    }
    select.replaceChildren(...entries);
    select.value = wanted;
  }

  const named = (names) => names.map((name) => [name, name.replace(/^personal-/, "")]);
  const listed = (options) => options.map((option) => [option.value, option.label]);
  const labelOf = (options, value, otherwise) =>
    options.find((option) => String(option.value) === String(value))?.label || otherwise;

  /* A yes/no setting shown as a dropdown, so that "as the project" can be
   * a third entry (#314): `true`/`false` as the option values, and "" for
   * unset. The maps setting has a fourth answer, "listed" (#447), which
   * shows only the maps of groups with a listed radargram. */
  const toChoice = (value) => (value === null || value === undefined ? "" : String(value));
  const fromChoice = (value) =>
    value === "" ? null : value === "true" ? true : value === "false" ? false : value;

  /* Beside a personal setting that is not the project's: a way back to it. */
  function showSources() {
    for (const cell of document.querySelectorAll("[data-source]")) {
      const control = byId(cell.dataset.source);
      if (!control || control.options.length === 0) continue;
      if (control.value === "") {
        cell.replaceChildren();
        delete cell.dataset.shows;
      } else if (cell.dataset.shows !== "own") {
        const back = document.createElement("button");
        back.type = "button";
        back.className = "ui-link";
        back.textContent = "Use the project’s";
        back.addEventListener("click", () => {
          control.value = "";
          control.focus();
          showUnsaved();
        });
        cell.replaceChildren(back);
        cell.dataset.shows = "own";
      }
    }
  }

  /* Read everything the page shows and redraw it. */
  async function load() {
    clearError();
    try {
      settings = await RIDAL.fetchJson(RIDAL.apiPath("settings"));
    } catch (error) {
      showError(`Could not load settings: ${error.message}`);
      return;
    }
    canEditProject = Boolean(settings.can_edit_project);
    const { xscales = [], spacings = [], formats = [], profiles = [] } = settings;
    offeredBasemaps = settings.basemaps || [];
    basemaps = structuredClone(settings.project_basemaps || []);
    overlays = structuredClone(settings.overlays || []);
    const shared = profiles.filter((name) => !name.startsWith("personal-"));
    const overviews = [["auto", "Auto"], ...named(settings.overview_profiles || [])];
    const scales = xscales.map((scale) => [scale.text, scale.label]);
    const maps = offeredBasemaps.map((map) => [map.id, map.name]);
    const theirs = (what) => `Project: ${what}`;

    fill("my-profile", named(profiles), settings.my_profile, theirs(settings.default_profile || "default"));
    fill(
      "my-overview",
      overviews,
      settings.my_overview_profile,
      theirs(settings.default_overview_profile || "Auto"),
    );
    fill(
      "my-xscale",
      scales,
      settings.my_xscale,
      theirs(labelOf(xscales, settings.default_xscale ?? 1, "1×")),
    );
    fill(
      "my-basemap",
      maps,
      settings.my_basemap,
      theirs((offeredBasemaps.find((map) => map.id === settings.default_basemap) || offeredBasemaps[0])?.name || "none"),
    );
    fill("my-spacing", listed(spacings), settings.my_spacing, theirs(labelOf(spacings, settings.default_spacing, spacings[0]?.label)));
    fill("my-format", listed(formats), settings.my_format, theirs(labelOf(formats, settings.default_format, formats[0]?.label)));
    for (const [id, value, theirsNow] of [
      ["my-show-group-radargrams", settings.my_show_group_radargrams, settings.default_show_group_radargrams],
      ["my-show-group-maps", settings.my_show_group_maps, settings.default_show_group_maps],
    ]) {
      const select = byId(id);
      if (!select) continue;
      // Unset is the first answer after "Project".
      const now = [...select.options].find((o) => o.value !== "" && o.value === toChoice(theirsNow)) || select.options[1];
      select.options[0].textContent = theirs(now.text);
      select.value = toChoice(value);
    }
    // Absent means shown, which is what the viewer did before the toggles
    // existed, so only an explicit `false` unticks these two. Of zoomed out,
    // only `true` is ever stored.
    setValue("my-show-picks", settings.my_show_picks !== false);
    setValue("my-show-vertex-tooltips", settings.my_show_vertex_tooltips !== false);
    setValue("my-open-zoomed-out", settings.my_open_zoomed_out === true);

    // A personal profile is one person's, so never the project's default.
    fill("default-profile", named(shared), settings.default_profile, "Ridal: default");
    fill("default-overview", overviews.slice(1), settings.default_overview_profile, "Auto");
    fill("default-xscale", scales, settings.default_xscale ?? 1);
    fill("default-spacing", listed(spacings), settings.default_spacing, `Ridal: ${spacings[0]?.label || ""}`);
    fill("default-format", listed(formats), settings.default_format, `Ridal: ${formats[0]?.label || ""}`);
    setValue("default-show-group-radargrams", toChoice(settings.default_show_group_radargrams));
    setValue("default-show-group-maps", toChoice(settings.default_show_group_maps));

    fill("default-basemap", maps, settings.default_basemap, "First in the list");
    setValue("built-in-basemap", settings.built_in_basemap !== false);
    showProblems("basemap-problems", "basemap", settings.basemap_problems || []);
    showProblems("overlay-problems", "overlay", settings.overlay_problems || []);
    renderBasemaps();
    renderOverlays();

    // Storage (#173). `size_bytes`/`max_bytes` are only present for an
    // operator or above, which is also exactly when the page is rendered.
    if (byId("storage-used")) {
      byId("storage-used").textContent = formatBytes(settings.size_bytes);
      byId("storage-cap").textContent = formatBytes(settings.max_bytes);
      byId("storage-meter").style.setProperty(
        "--part",
        `${Math.min(100, (100 * settings.size_bytes) / settings.max_bytes || 0)}%`,
      );
      setValue(
        "storage-max",
        settings.max_bytes === null || settings.max_bytes === undefined
          ? ""
          : String(Math.round((settings.max_bytes / GIB) * 100) / 100),
      );
    }

    // Description (#285). Only present for an administrator, which is also
    // when the form is rendered.
    setValue("description-short", settings.description || "");
    setValue("description-long", settings.description_long || "");

    await loadMyRenderProfiles();
    if (canEditProject) await loadRenderProfiles();
    if (settings.can_edit_access) await loadMembers(true);
    remember();
  }

  /* ---- Saving --------------------------------------------------------- */

  /* The theme is a site-wide, personal setting (#214), so it has its own
   * endpoint. Under `ridal gui` the site is this one project, and the same
   * endpoint keeps the theme with it. */
  const siteTheme = byId("site-theme");
  const drawTheme = (theme) => {
    if (theme) document.documentElement.dataset.theme = theme;
    else delete document.documentElement.dataset.theme;
  };
  register("my-site-settings-form", "mine", async () => {
    const saved = await send("PUT", RIDAL.siteApiPath("site", "preferences"), {
      theme: siteTheme.value || null,
    });
    savedTheme = saved.theme || "";
  });
  /* Shown at once, since it is chosen by looking; Discard puts it back. */
  let savedTheme = siteTheme ? siteTheme.value : "";
  if (siteTheme) {
    siteTheme.addEventListener("change", () => drawTheme(siteTheme.value));
    byId("discard-settings").addEventListener("click", () => {
      siteTheme.value = savedTheme;
      drawTheme(savedTheme);
    });
  }

  register("my-settings-form", "mine", async () => {
    const saved = await send("PUT", RIDAL.apiPath("preferences"), {
      render_profile: byId("my-profile").value || null,
      overview_profile: byId("my-overview").value || null,
      x_scale: Number(byId("my-xscale").value) || null,
      show_picks: byId("my-show-picks").checked,
      open_zoomed_out: byId("my-open-zoomed-out").checked,
      show_vertex_tooltips: byId("my-show-vertex-tooltips").checked,
      show_group_radargrams: fromChoice(byId("my-show-group-radargrams").value),
      show_group_maps: fromChoice(byId("my-show-group-maps").value),
      level2_spacing: byId("my-spacing").value || null,
      level2_format: byId("my-format").value || null,
      basemap: byId("my-basemap").value || null,
    });
    if ((saved.render_profile || null) !== (settings.my_profile || null)) dropProfileOverride();
  });

  if (!byId("default-profile")?.disabled) {
    register("settings-form", "defaults", async () => {
      const saved = await send("PUT", RIDAL.apiPath("settings"), {
        default_profile: byId("default-profile").value || null,
        default_overview_profile: byId("default-overview").value || null,
        default_xscale: Number(byId("default-xscale").value) || null,
        default_spacing: byId("default-spacing").value || null,
        default_format: byId("default-format").value || null,
        default_show_group_radargrams: fromChoice(byId("default-show-group-radargrams").value),
        default_show_group_maps: fromChoice(byId("default-show-group-maps").value),
      });
      if ((saved.default_profile || null) !== (settings.default_profile || null)) {
        dropProfileOverride();
      }
    });
  }

  register("storage-form", "storage", async () => {
    const raw = byId("storage-max").value.trim();
    const bytes = raw === "" ? null : Math.round(Number(raw) * GIB);
    if (bytes !== null && (!Number.isFinite(bytes) || bytes < 0)) {
      throw new Error("The size limit must be a number of gigabytes, or empty for Ridal’s own.");
    }
    await send("PUT", RIDAL.apiPath("settings"), { max_bytes: bytes });
  });

  register("description-form", "description", () =>
    send("PUT", RIDAL.apiPath("settings"), {
      description: byId("description-short").value,
      description_long: byId("description-long").value,
    }),
  );

  /* ---- Render profiles (#183) ----------------------------------------- *
   *
   * The built-ins, each with whether it is offered, then the project's own,
   * each with the overview profile that goes with it and a Delete button. A
   * delete applies at once, since it asks first. */

  /* What the colours of a profile look like, from its weakest to its
   * strongest. */
  function ramp(profile) {
    const bar = document.createElement("span");
    bar.className = "ui-ramp";
    const colour = (rgb) => `rgb(${rgb.join(" ")})`;
    const stops = profile.colormap?.stops || [
      { position: 0, color: [0, 0, 0] },
      { position: 1, color: [255, 255, 255] },
    ];
    bar.style.setProperty(
      "--ramp",
      `linear-gradient(to right, ${stops
        .map((stop) => `${colour(stop.color)} ${Math.round(stop.position * 1000) / 10}%`)
        .join(", ")})`,
    );
    return bar;
  }

  const cell = (...content) => {
    const td = document.createElement("td");
    td.append(...content);
    return td;
  };

  const groupRow = (text, columns) => {
    const row = document.createElement("tr");
    row.className = "ui-table__group";
    const td = document.createElement("td");
    td.colSpan = columns;
    td.textContent = text;
    row.append(td);
    return row;
  };

  /* A list of the profiles that may draw overviews, with what leaving it
   * alone means first. */
  function overviewSelect(profile, empty) {
    const select = document.createElement("select");
    select.dataset.overviewOf = profile.name;
    select.id = `overview-of-${profile.name}`;
    select.setAttribute("aria-label", `Overview profile of ${profile.name}`);
    select.autocomplete = "off";
    select.append(new Option(empty, ""));
    for (const [value, label] of named(settings.overview_profiles || [])) {
      if (value !== profile.name) select.append(new Option(label, value));
    }
    select.value = profile.thumbnail_profile || "";
    return select;
  }

  const removeButton = (label, onClick) => {
    const button = document.createElement("button");
    button.type = "button";
    button.className = "ui-link ui-link--danger";
    button.textContent = label;
    button.addEventListener("click", onClick);
    return button;
  };

  async function loadMyRenderProfiles() {
    const table = byId("my-render-profiles-table");
    if (!table) return;
    let list;
    try {
      list = await RIDAL.fetchJson(RIDAL.apiPath("preferences", "render-profiles"));
    } catch (error) {
      showError(`Could not load your render profiles: ${error.message}`);
      return;
    }
    const note = byId("my-render-profiles-note");
    note.dataset.allowed ??= note.textContent;
    note.textContent = list.allowed
      ? note.dataset.allowed
      : "This project does not let people keep render profiles of their own at " +
        "the moment. Yours are kept, unused, and come back if an operator " +
        "allows them again.";
    const profiles = list.profiles || [];
    personalProfiles = new Map(profiles.map((profile) => [profile.name, profile]));
    table.closest(".table-scroll").hidden = profiles.length === 0;
    table.querySelector("tbody").replaceChildren(
      ...profiles.map((profile) => {
        const row = document.createElement("tr");
        const bare = profile.name.replace(/^personal-/, "");
        row.append(
          cell(bare),
          cell(ramp(profile)),
          cell(overviewSelect(profile, "As the project’s viewer profile")),
          cell(removeButton("Delete…", () => deleteRenderProfile(profile.name, bare, ["preferences", "render-profiles"]))),
        );
        return row;
      }),
    );
  }

  async function loadRenderProfiles() {
    const table = byId("render-profiles-table");
    if (!table) return;
    setValue("personal-profiles", settings.personal_profiles !== false);
    let list;
    try {
      list = await RIDAL.fetchJson(RIDAL.apiPath("render-profiles"));
    } catch (error) {
      showError(`Could not load the render profiles: ${error.message}`);
      return;
    }
    renderProfiles = new Map(list.profiles.map((profile) => [profile.name, profile]));
    const own = list.profiles.filter((profile) => profile.scope === "project");
    const builtIn = list.profiles.filter((profile) => profile.scope === "built_in");
    const rows = [];
    if (own.length) {
      rows.push(groupRow("The project’s own", 5));
      rows.push(...own.map((profile) => renderProfileRow(profile, profile.name === list.default)));
    }
    rows.push(groupRow("Built in", 5));
    rows.push(...builtIn.map((profile) => renderProfileRow(profile, profile.name === list.default)));
    table.querySelector("tbody").replaceChildren(...rows);
  }

  function renderProfileRow(profile, isDefault) {
    const row = document.createElement("tr");
    const name = cell(profile.name);
    if (isDefault) {
      const note = document.createElement("small");
      note.textContent = "The default";
      name.append(note);
    }
    row.append(name, cell(ramp(profile)));
    if (profile.scope === "built_in") {
      const box = document.createElement("input");
      box.type = "checkbox";
      box.dataset.profile = profile.name;
      box.id = `offer-${profile.name}`;
      box.autocomplete = "off";
      box.checked = !profile.hidden;
      box.disabled = isDefault;
      if (isDefault) box.title = "The default is always offered.";
      box.setAttribute("aria-label", `Offer ${profile.name}`);
      row.append(
        cell(profile.overview_profile === profile.name ? "Itself" : profile.overview_profile),
        cell(box),
        cell(),
      );
    } else {
      const remove = removeButton("Delete…", () =>
        deleteRenderProfile(profile.name, profile.name, ["render-profiles"]),
      );
      remove.disabled = isDefault;
      if (isDefault) remove.title = "Choose another default before deleting this one.";
      row.append(cell(overviewSelect(profile, "Itself")), cell("Yes"), cell(remove));
    }
    return row;
  }

  async function deleteRenderProfile(name, label, path) {
    if (
      !window.confirm(
        `Delete the render profile "${label}"? Links and settings that name it ` +
          "fall back to the next profile they would have used.",
      )
    ) {
      return;
    }
    clearError();
    try {
      await send("DELETE", RIDAL.apiPath(...path, name));
    } catch (error) {
      showError(error.message);
      return;
    }
    await reload();
  }

  /* A profile is stored whole, so the one the list has is sent back with the
   * new overview profile in it. */
  async function saveOverviews(form, profiles, path) {
    for (const select of form.querySelectorAll("select[data-overview-of]")) {
      const profile = profiles.get(select.dataset.overviewOf);
      if (!profile || (profile.thumbnail_profile || "") === select.value) continue;
      const { scope, hidden, overview_profile, ...stored } = profile;
      await send("PUT", RIDAL.apiPath(...path, profile.name), {
        ...stored,
        thumbnail_profile: select.value || null,
      });
      profile.thumbnail_profile = select.value || null;
    }
  }

  register("my-render-profiles", "mine", () =>
    saveOverviews(byId("my-render-profiles"), personalProfiles, ["preferences", "render-profiles"]),
  );

  register("render-profiles-form", "render-profiles", async () => {
    const form = byId("render-profiles-form");
    await saveOverviews(form, renderProfiles, ["render-profiles"]);
    await send("PUT", RIDAL.apiPath("settings"), {
      hidden_profiles: [...form.querySelectorAll("input[data-profile]")]
        .filter((box) => !box.checked)
        .map((box) => box.dataset.profile),
      personal_profiles: byId("personal-profiles").checked,
    });
  });

  /* ---- Basemaps and overlays (#177) ----------------------------------- *
   *
   * Two lists held here, edited in place and sent whole: a half-typed tile
   * address saved field by field would be refused on the way, and the
   * default can name a basemap that is only being added now. */

  /* Show, in the id box's placeholder, the id a name would produce.
   *
   * The id is how a stored preference and the project default refer to an
   * entry, so it has to exist -- but almost nobody wants to think about it,
   * and "OpenStreetMap" answers it already. `RIDAL.slugify` is the twin of
   * the rule Ridal already derives ids by, so what is shown is what gets
   * stored. */
  function updateDerivedId(form) {
    form.elements.id.placeholder = RIDAL.slugify(form.elements.name.value) || "id";
  }

  function showProblems(boxId, what, problems) {
    const box = byId(boxId);
    if (!box) return;
    box.hidden = problems.length === 0;
    if (problems.length === 0) {
      box.replaceChildren();
      return;
    }
    const intro = document.createElement("p");
    intro.textContent =
      problems.length === 1
        ? `One ${what} in ridal.toml cannot be used, so it is not drawn:`
        : `${problems.length} ${what}s in ridal.toml cannot be used, so they are not drawn:`;
    const list = document.createElement("ul");
    for (const problem of problems) {
      const item = document.createElement("li");
      item.textContent = problem;
      list.append(item);
    }
    box.replaceChildren(intro, list);
  }

  const text = (value) => value || undefined;
  const wholeNumber = (value) => (value === "" ? undefined : Number(value));
  const BASEMAP_FIELDS = [
    ["name", "Name"],
    ["url", "Address"],
    ["attribution", "Attribution"],
    ["attribution_url", "Attribution link"],
    ["max_zoom", "Deepest zoom", { type: "number", parse: wholeNumber }],
    ["tile_size", "Tile size", { type: "number", parse: wholeNumber }],
    ["zoom_offset", "Zoom offset", { type: "number", parse: wholeNumber }],
    ["subdomains", "Subdomains"],
  ];
  // The two popup fields are named after what they hold: whoever fills them
  // in is reading their own GeoJSON's property names.
  const OVERLAY_FIELDS = [
    ["name", "Name"],
    ["url", "Address"],
    ["name_field", "Popup title from", { placeholder: "name" }],
    ["description_field", "Popup text from", { placeholder: "description" }],
    ["color", "Colour", { type: "color", fallback: "#3aa3e3" }],
  ];

  /* One entry of a list, folded, with a field for each thing it holds. An
   * emptied box always means "unset", which is what lets a basemap fall back
   * to Ridal's defaults rather than storing them. */
  function listItem(entry, fields, remove) {
    const item = document.createElement("details");
    item.className = "ui-panel";
    item.open = entry === openItem;
    const summary = document.createElement("summary");
    summary.className = "ui-panel__title";
    const name = document.createElement("b");
    const where = document.createElement("span");
    where.className = "ui-muted settings-address";
    const title = () => {
      name.textContent = entry.name || entry.id;
      where.textContent = entry.url || "";
    };
    title();
    summary.append(name, where);

    const body = document.createElement("div");
    body.className = "ui-panel__body ui-pairs";
    for (const [field, label, options = {}] of fields) {
      const { type = "text", parse = text, placeholder, fallback } = options;
      const input = document.createElement("input");
      input.id = `${entry.id}-${field}`;
      input.type = type;
      input.className = type === "number" ? "ui-input ui-input--short" : "ui-input";
      input.value = String(entry[field] ?? fallback ?? "");
      input.autocomplete = "off";
      if (placeholder) input.placeholder = placeholder;
      input.disabled = !canEditProject;
      input.addEventListener("input", () => {
        entry[field] = parse(input.value.trim());
        title();
      });
      const caption = document.createElement("label");
      caption.htmlFor = input.id;
      caption.textContent = label;
      body.append(caption, input);
    }
    const idLabel = document.createElement("span");
    idLabel.textContent = "ID";
    const id = document.createElement("code");
    // Immutable, for the same reason a layer id is: this string is what a
    // person's saved preference and the project default point at.
    id.textContent = entry.id;
    body.append(idLabel, id);
    if (canEditProject) {
      const button = removeButton("Remove", () => {
        remove();
        showUnsaved();
      });
      const place = document.createElement("div");
      place.className = "ui-pairs__wide";
      place.append(button);
      body.append(place);
    }
    item.append(summary, body);
    return item;
  }

  /* The entry just added, so it is drawn open. */
  let openItem = null;

  function renderList(listId, entries, fields, none, redraw) {
    const list = byId(listId);
    if (!list) return;
    if (entries.length === 0) {
      const note = document.createElement("p");
      note.className = "ui-hint settings-note";
      note.textContent = none;
      list.replaceChildren(note);
      return;
    }
    list.replaceChildren(
      ...entries.map((entry, index) =>
        listItem(entry, fields, () => {
          entries.splice(index, 1);
          redraw();
        }),
      ),
    );
  }

  const renderBasemaps = () =>
    renderList(
      "basemaps-list",
      basemaps,
      BASEMAP_FIELDS,
      "None of the project’s own, so the maps draw on ESRI World Imagery, which comes with Ridal.",
      renderBasemaps,
    );
  const renderOverlays = () =>
    renderList("overlays-list", overlays, OVERLAY_FIELDS, "None yet.", renderOverlays);

  function setUpAdding(formId, what, entries, redraw) {
    const form = byId(formId);
    if (!form) return;
    form.elements.name.addEventListener("input", () => updateDerivedId(form));
    form.addEventListener("submit", (event) => {
      event.preventDefault();
      clearError();
      const name = form.elements.name.value.trim();
      const url = form.elements.url.value.trim();
      const id = form.elements.id.value.trim() || RIDAL.slugify(name);
      if (!name || !url) {
        showError(`Write a name and an address for the ${what}.`);
        return;
      }
      if (!id) {
        // Only reachable from a name with no letters or digits in it at
        // all, where there is nothing to derive an id from.
        showError(`No ID could be made from "${name}". Type one in the ID box.`);
        return;
      }
      if (entries().some((entry) => entry.id === id)) {
        showError(`This project already has the ID '${id}' among its ${what}s.`);
        return;
      }
      openItem = { id, name, url };
      entries().push(openItem);
      form.reset();
      updateDerivedId(form);
      form.closest("details").open = false;
      redraw();
      openItem = null;
      showUnsaved();
    });
  }
  setUpAdding("add-basemap", "basemap", () => basemaps, () => renderBasemaps());
  setUpAdding("add-overlay", "overlay", () => overlays, () => renderOverlays());

  if (byId("default-basemap")) {
    register(
      "basemap-form",
      "maps",
      () =>
        send("PUT", RIDAL.apiPath("settings"), {
          basemaps,
          default_basemap: byId("default-basemap").value || null,
          built_in_basemap: byId("built-in-basemap").checked,
        }),
      () => [
        byId("default-basemap").value,
        byId("built-in-basemap").checked,
        ...basemaps.map((map) => JSON.stringify(map)),
      ],
    );
    register(
      "overlay-form",
      "maps",
      () => send("PUT", RIDAL.apiPath("settings"), { overlays }),
      () => overlays.map((overlay) => JSON.stringify(overlay)),
    );
  }

  /* ---- Members and access ------------------------------------------- *
   *
   * A project holds memberships, not passwords (#214): who may do what
   * here names an account on the site, which is created and reset on the
   * site home. Role and download apply on change; the access policy is on
   * its own page and waits for Save.
   *
   * Only in a site: a project served by `ridal gui` has no accounts, so the
   * page leaves both sections out there.
   */

  const membersForm = byId("add-member");
  const bulkForm = byId("bulk-member-form");
  const memberError = byId("member-error");
  let members = [];
  let roles = [];
  let downloadScopes = [];

  /* Members failures are shown at the top of the Members page, beside the
   * table they are about (#214 feedback). */
  const showMemberError = (message) => {
    if (!memberError) return;
    RIDAL.setMessage(memberError, message);
    memberError.hidden = false;
  };
  const clearMemberError = () => {
    if (!memberError) return;
    memberError.hidden = true;
    memberError.textContent = "";
  };
  if (membersForm) {
    membersForm.elements.name.addEventListener("input", clearMemberError);
  }

  function fillNames(select, names, selected) {
    if (!select) return;
    select.replaceChildren(...names.map((name) => new Option(name, name)));
    if (selected) select.value = selected;
  }

  /* Read the membership list, which also carries the access policy and the
   * role/download vocabularies the controls are built from. The policy is
   * only drawn when the whole page is, or a role changed here would undo
   * what is being edited there. */
  async function loadMembers(withPolicy = false) {
    let access;
    try {
      access = await RIDAL.fetchJson(RIDAL.apiPath("members"));
    } catch (error) {
      showError(`Could not load members: ${error.message}`);
      return;
    }
    roles = access.roles || [];
    downloadScopes = access.download_scopes || [];
    members = access.members || [];

    if (membersForm) {
      fillNames(membersForm.elements.role, roles, "picker");
      // `all` to match what the API does when the field is omitted.
      fillNames(membersForm.elements.download, downloadScopes, "all");
    }
    if (bulkForm) {
      fillNames(bulkForm.elements.role, roles, "picker");
      fillNames(bulkForm.elements.download, downloadScopes, "all");
    }
    if (withPolicy) {
      fillNames(byId("anonymous-download"), downloadScopes, access.anonymous_download);
      setValue("require-auth", Boolean(access.require_auth_to_read));
      setValue("notes-read-role", access.notes_read_role || "operator");
    }

    renderMembers();
  }

  function renderMembers() {
    const table = byId("members-table");
    if (!table) return;
    const body = table.querySelector("tbody");
    body.replaceChildren();
    for (const member of members) body.appendChild(memberRow(member));
  }

  function memberRow(member) {
    const row = document.createElement("tr");

    const name = document.createElement("td");
    name.textContent = member.name;
    row.appendChild(name);

    /* Both selects apply on change rather than waiting for a Save, so
     * each carries its own confirmation. */
    const cellWithSelect = (what, options, selected, change) => {
      const cell = document.createElement("td");
      const select = document.createElement("select");
      select.setAttribute("aria-label", `${what} of ${member.name}`);
      fillNames(select, options, selected);
      const status = document.createElement("span");
      status.className = "row-status";
      select.addEventListener("change", () =>
        updateMember(member.name, change(select.value), select, selected, status),
      );
      cell.append(select, status);
      return cell;
    };

    row.appendChild(
      cellWithSelect("Role", roles, member.role, (value) => ({ role: value })),
    );
    row.appendChild(
      cellWithSelect("Downloads", downloadScopes, member.download, (value) => ({
        download: value,
      })),
    );

    /* One shape for the action, matching the old people table: the same
     * kind of control, and a change to the membership rather than to the
     * account. */
    const actions = document.createElement("td");
    const remove = removeButton("Remove…", () => removeMember(member.name));
    actions.appendChild(remove);
    row.appendChild(actions);

    return row;
  }

  async function updateMember(name, change, select, previous, status) {
    clearError();
    clearMemberError();
    if (status) status.textContent = "Saving…";
    try {
      await send("PUT", RIDAL.apiPath("members", name), change);
      // Redrawn from the server's answer, which also replaces this row --
      // so the "Saved" below is set on a row that is about to go. It is
      // still worth setting: a refusal leaves the old row in place, and
      // the difference between the two outcomes is the point.
      if (status) status.textContent = "Saved";
      await loadMembers();
    } catch (error) {
      showMemberError(error.message);
      if (status) status.textContent = "";
      // Put the control back to what the server still believes, so the page
      // never shows a role that was refused.
      select.value = previous;
    }
  }

  async function removeMember(name) {
    // Worth a confirmation, and worth saying what it does not do: the picks
    // are attributed data and stay, and the account itself is untouched.
    const confirmed = window.confirm(
      `Remove "${name}" from this project?\n\nTheir interpretations are kept ` +
        `-- removing a member does not unmake the picks, and their account ` +
        `and access to other projects are left alone.`,
    );
    if (!confirmed) return;
    clearError();
    clearMemberError();
    try {
      await send("DELETE", RIDAL.apiPath("members", name), {});
      await loadMembers();
    } catch (error) {
      showMemberError(error.message);
    }
  }

  /* The one moment a new member's invite token exists; it is shown once. */
  function showMemberInvite(name, result) {
    byId("invite-who").textContent = name;
    byId("invite-days").textContent = String(result.invite_ttl_days);
    // Built from this page's own origin rather than from anything the
    // server guessed: Ridal is normally behind a reverse proxy and has no
    // reliable idea what address the browser reached it on.
    byId("invite-link").textContent =
      window.location.origin + result.invite_path;
    byId("invite-result").hidden = false;
  }

  if (membersForm) {
    const memberBody = () => ({
      name: membersForm.elements.name.value.trim(),
      role: membersForm.elements.role.value,
      download: membersForm.elements.download.value,
    });

    /* Add an existing site account to this project. */
    membersForm.addEventListener("submit", async (event) => {
      event.preventDefault();
      clearError();
      clearMemberError();
      try {
        await send("POST", RIDAL.apiPath("members"), memberBody());
        membersForm.reset();
        await loadMembers();
      } catch (error) {
        showMemberError(error.message);
      }
    });

    /* Or create the account and invite it into this project alone. A
     * project administrator cannot grant more than that from here. */
    const inviteButton = byId("invite-member");
    if (inviteButton) {
      inviteButton.addEventListener("click", async () => {
        clearError();
        clearMemberError();
        const name = membersForm.elements.name.value.trim();
        try {
          const result = await send(
            "POST",
            RIDAL.apiPath("members", "invite"),
            memberBody(),
          );
          membersForm.reset();
          showMemberInvite(name, result);
          await loadMembers();
        } catch (error) {
          showMemberError(error.message);
        }
      });
    }
  }

  /* Bulk creation, scoped to this project: the same panel the site's own
   * accounts page has, but each account it makes belongs here and nowhere
   * else. */
  function downloadCsv(filename, rows) {
    const csv = rows
      .map((row) =>
        row.map((value) => `"${String(value).replaceAll('"', '""')}"`).join(","),
      )
      .join("\n");
    const link = document.createElement("a");
    link.href = URL.createObjectURL(new Blob([csv], { type: "text/csv" }));
    link.download = filename;
    link.click();
    URL.revokeObjectURL(link.href);
  }

  function renderBulkResult(result, mode) {
    const box = byId("bulk-result");
    box.replaceChildren();
    const heading = document.createElement("h3");
    heading.textContent =
      mode === "passwords" ? "Generated passwords" : "Invite links";
    box.appendChild(heading);
    const note = document.createElement("p");
    note.className = "ui-hint";
    note.textContent =
      mode === "passwords"
        ? `${result.advisory} These passwords are shown once and are not stored.`
        : "Each link works once. Send each person only their own link.";
    box.appendChild(note);

    const scroller = RIDAL.scrollingTable("bulk-table");
    const table = scroller.firstElementChild;
    const header = document.createElement("tr");
    for (const label of mode === "passwords"
      ? ["Name", "Password"]
      : ["Name", "Invite link"]) {
      const cell = document.createElement("th");
      cell.textContent = label;
      header.appendChild(cell);
    }
    table.appendChild(header);
    const rows = [["name", mode === "passwords" ? "password" : "invite link"]];
    for (const user of result.users || []) {
      const row = document.createElement("tr");
      const name = document.createElement("td");
      name.textContent = user.name;
      const value = document.createElement("td");
      const text =
        mode === "passwords"
          ? user.password
          : window.location.origin + user.invite_path;
      value.textContent = text;
      row.append(name, value);
      table.appendChild(row);
      rows.push([user.name, text]);
    }
    box.appendChild(scroller);
    const actions = document.createElement("div");
    actions.className = "ui-actions bulk-actions";
    const print = document.createElement("button");
    print.type = "button";
    print.textContent = "Print";
    print.addEventListener("click", () => window.print());
    const csv = document.createElement("button");
    csv.type = "button";
    csv.textContent = "Download CSV";
    csv.addEventListener("click", () => downloadCsv(`ridal-${mode}.csv`, rows));
    actions.append(print, csv);
    box.appendChild(actions);
    box.hidden = false;
  }

  if (bulkForm) {
    const bulkWarning = byId("bulk-warning");
    const showBulkWarning = (message) => {
      bulkWarning.textContent = message;
      bulkWarning.hidden = false;
    };
    const clearBulkWarning = () => {
      bulkWarning.hidden = true;
      bulkWarning.textContent = "";
    };

    const randomNames = byId("bulk-random-names");
    const prefixInput = bulkForm.elements.prefix;
    const syncPrefixState = () => {
      prefixInput.disabled = randomNames.checked;
    };
    randomNames.addEventListener("change", () => {
      syncPrefixState();
      clearBulkWarning();
    });
    syncPrefixState();

    const bulkBody = () => ({
      prefix: randomNames.checked ? "" : prefixInput.value.trim(),
      count: Number(bulkForm.elements.count.value),
      random_names: randomNames.checked,
      role: bulkForm.elements.role.value,
      download: bulkForm.elements.download.value,
    });

    bulkForm.addEventListener("submit", async (event) => {
      event.preventDefault();
      clearBulkWarning();
      try {
        const result = await send(
          "POST",
          RIDAL.apiPath("members", "bulk", "invites"),
          bulkBody(),
        );
        renderBulkResult(result, "invites");
        await loadMembers();
      } catch (error) {
        showBulkWarning(error.message);
      }
    });

    byId("bulk-risk").addEventListener("change", clearBulkWarning);

    byId("bulk-passwords").addEventListener("click", async () => {
      if (bulkForm.elements.role.value === "admin") {
        showBulkWarning("Administrator accounts must use one-time invite links.");
        return;
      }
      if (!byId("bulk-risk").checked) {
        showBulkWarning(
          "Generated passwords are shared secrets and less safe than invite " +
            "links. Check the acknowledgement above, then press the button again.",
        );
        return;
      }
      clearBulkWarning();
      try {
        const result = await send(
          "POST",
          RIDAL.apiPath("members", "bulk", "passwords"),
          { ...bulkBody(), acknowledge_risk: true },
        );
        renderBulkResult(result, "passwords");
        await loadMembers();
      } catch (error) {
        showBulkWarning(error.message);
      }
    });
  }

  register("access-form", "access", () =>
    send("PUT", RIDAL.apiPath("access"), {
      require_auth_to_read: byId("require-auth").checked,
      anonymous_download: byId("anonymous-download").value,
      notes_read_role: byId("notes-read-role").value,
    }),
  );

  /* This project's slice of the site ledger, read each time its page is
   * opened. */
  async function loadHistory() {
    const box = byId("history-table");
    try {
      const body = await RIDAL.fetchJson(RIDAL.apiPath("audit"));
      box.replaceChildren(RIDAL.historyTable(body.entries || []));
    } catch (error) {
      box.replaceChildren();
      showError(`Could not load the history: ${error.message}`);
    }
  }

  showPage(location.hash.slice(1));
  load();
})();
