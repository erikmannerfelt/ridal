/* Index (catalog) page behaviour (#115, #121).
 *
 * Loaded by index.html.jinja after leaflet.js and app.js. Unlike the
 * viewer, this page needs no server-side values interpolated into JS --
 * everything it needs is already in the DOM as `data-` attributes -- so
 * there is no inline block at all here.
 *
 * Deliberately NOT under assets/vendor/ -- scripts/vendor_leaflet.sh does
 * `rm -rf` on that directory.
 */

// The overview profile that is drawn now; set by `setupDisplay`.
let drawnOverview = () => '';

const table = document.querySelector('.radargrams');
const rows = [...document.querySelectorAll('tr.radargram')];
const groups = [...document.querySelectorAll('tbody.group')];
const listBox = document.getElementById('catalog-list');
const rowOf = (id) => document.getElementById(`card-${id}`);

// A cataloged entry can still fail to produce a preview: AppState::build
// skips files SourceReader::open rejects, and any render failure is a
// 500. Either way the browser would show a broken-image glyph, so
// degrade to an explicit "no preview" instead (#121: rendering failures
// should be reported to the user).
for (const img of document.querySelectorAll('.radargram-picture img')) {
  img.addEventListener('error', () => img.parentElement.classList.add('is-missing'));
  img.addEventListener('load', () => img.parentElement.classList.remove('is-missing'));
}

/* --- Display --------------------------------------------------------------
 *
 * How the list looks (its view, the size of the overviews) is this browser's
 * business and is remembered here. The two profiles are preferences the
 * server knows, so changing one changes this page only, until it is saved.
 */
(function setupDisplay() {
  const viewer = document.getElementById('index-profile-select');
  const overview = document.getElementById('overview-profile-select');
  const why = document.getElementById('overview-profile-why');
  const auto = overview.options[0];

  /** The overview profile that is drawn: Auto follows the viewer profile. */
  const drawn = () =>
    overview.value === 'auto' ? viewer.selectedOptions[0].dataset.overview : overview.value;

  function explain() {
    const follows = viewer.selectedOptions[0].dataset.overview;
    auto.textContent = `Auto (${follows})`;
    const chosen = overview.selectedOptions[0];
    if (overview.value !== 'auto') {
      why.textContent = chosen.parentElement.label === 'Always' ? '' : 'Made for the viewer: faint at this size';
    } else if (follows === viewer.value) {
      why.textContent = 'The same as the viewer profile';
    } else {
      why.textContent = `What the viewer profile ${viewer.selectedOptions[0].text} uses for overviews`;
    }
  }

  /** Put the choice in the links, the overviews and the address, which stays
   * something to share or bookmark. */
  function apply() {
    explain();
    const params = new URLSearchParams(location.search);
    params.set('profile', viewer.value);
    params.set('overview', overview.value);
    history.replaceState(null, '', `?${params}${location.hash}`);
    const query = `?profile=${encodeURIComponent(viewer.value)}`;
    for (const link of document.querySelectorAll('a.radargram-open, a.notes-badge')) {
      const [path, hash] = link.getAttribute('href').split('#');
      link.setAttribute('href', path.split('?')[0] + query + (hash ? `#${hash}` : ''));
    }
    const picture = `?profile=${encodeURIComponent(drawn())}`;
    for (const img of document.querySelectorAll('.radargram-picture img')) {
      const src = img.getAttribute('src').split('?')[0] + picture;
      if (img.getAttribute('src') !== src) img.setAttribute('src', src);
    }
  }
  viewer.addEventListener('change', apply);
  overview.addEventListener('change', apply);
  explain();
  drawnOverview = drawn;

  const save = document.getElementById('save-display');
  save?.addEventListener('click', async () => {
    const said = document.getElementById('save-display-said');
    save.disabled = true;
    try {
      await RIDAL.fetchJson(RIDAL.apiPath('preferences'), {
        method: 'PUT',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ render_profile: viewer.value, overview_profile: overview.value }),
      });
      said.textContent = 'Saved';
      setTimeout(() => { said.textContent = ''; }, 2500);
    } catch (error) {
      said.textContent = error.message;
    } finally {
      save.disabled = false;
    }
  });

  const KEY = 'ridal.catalog-display';
  const look = { view: 'list', size: 'm', length: false };
  try {
    Object.assign(look, JSON.parse(RIDAL.remembered(KEY)));
  } catch (_) {
    // Nothing usable was remembered.
  }
  const lengthBox = document.getElementById('display-length');
  function show() {
    for (const [id, value] of [['display-view', look.view], ['display-size', look.size]]) {
      for (const button of document.querySelectorAll(`#${id} button`)) {
        button.setAttribute('aria-pressed', String(button.value === value));
      }
    }
    lengthBox.checked = look.length;
    // In strips the overviews are always as long as the lines.
    document.getElementById('display-length-row').hidden = look.view === 'strips';
    if (table) Object.assign(table.dataset, { view: look.view, size: look.size, length: look.length ? 'true' : 'same' });
  }
  function set(change) {
    Object.assign(look, change);
    show();
    RIDAL.remember(KEY, JSON.stringify(look));
  }
  for (const [id, key] of [['display-view', 'view'], ['display-size', 'size']]) {
    document.getElementById(id).addEventListener('click', (event) => {
      const button = event.target.closest('button');
      if (button) set({ [key]: button.value });
    });
  }
  lengthBox.addEventListener('change', () => set({ length: lengthBox.checked }));
  // What an overview as long as its line is long by: app.css has the pixels
  // for a kilometre at each size.
  for (const row of rows) row.style.setProperty('--km', Number(row.dataset.length) / 1000);
  show();
})();

/* --- Folding, finding and "Show only" -------------------------------------
 *
 * Whether each group's radargrams are listed (#314) is a setting the server
 * already applied; folding changes it for this page. "This page" includes the
 * reloads the page does to itself after an edit (`reloadKeepingGroups`):
 * without carrying the state across, removing one radargram from a group the
 * operator had just unfolded folded it again (#367).
 *
 * While something is being looked for, every match is listed, folded or not.
 */
const GROUPS_SHOWN = 'ridal.groups-shown';
const findBox = document.getElementById('find-radargram');
const showOnly = [...document.querySelectorAll('#show-only input')];

const MATCHES = {
  unpicked: (row) => row.dataset.picks === '0',
  tasks: (row) => row.querySelector('.notes-badge-tasks:not([hidden])') !== null,
  outdated: (row) => row.hasAttribute('data-outdated'),
  unlisted: (row) => row.hasAttribute('data-unlisted'),
};

function filterRows() {
  const words = findBox.value.toLowerCase().split(/\s+/).filter(Boolean);
  const only = showOnly.filter((box) => box.checked).map((box) => MATCHES[box.value]);
  const looking = words.length > 0 || only.length > 0;
  let count = 0;
  let metres = 0;
  for (const group of groups) {
    const folded = group.hasAttribute('data-folded');
    const unlisted = group.hasAttribute('data-unlisted-shown');
    let matches = 0;
    for (const row of group.querySelectorAll('tr.radargram')) {
      const found = (row.dataset.find || '').toLowerCase();
      const match = words.every((word) => found.includes(word)) && only.every((test) => test(row));
      row.hidden = looking ? !match : folded || (row.hasAttribute('data-unlisted') && !unlisted);
      if (match && looking) {
        matches += 1;
        metres += Number(row.dataset.length);
      }
    }
    group.hidden = looking && matches === 0;
    count += matches;
  }
  const empty = document.getElementById('catalog-empty');
  if (rows.length > 0) empty.hidden = !looking || count > 0;
  const total = rows.filter((row) => !row.hasAttribute('data-unlisted'));
  const all = `${plural(total.length, 'radargram')}, ${kilometres(total.reduce((sum, row) => sum + Number(row.dataset.length), 0))}`;
  document.getElementById('catalog-total').textContent = looking
    ? `Showing ${plural(count, 'radargram')}, ${kilometres(metres)}, of ${all}`
    : all;
}

function plural(count, word) {
  return `${count} ${word}${count === 1 ? '' : 's'}`;
}

function kilometres(metres) {
  return metres >= 1000 ? `${(metres / 1000).toFixed(1)} km` : `${metres.toFixed(0)} m`;
}

findBox.addEventListener('input', filterRows);
// Escape empties the box, as a search box does; Enter has nothing to send.
findBox.addEventListener('keydown', (event) => {
  if (event.key === 'Escape' && findBox.value) {
    findBox.value = '';
    filterRows();
  }
});
for (const box of showOnly) box.addEventListener('change', filterRows);

function setFolded(group, folded) {
  group.toggleAttribute('data-folded', folded);
  group.querySelector('.group-toggle').setAttribute('aria-expanded', String(!folded));
}

function setUnlistedShown(group, shown) {
  group.toggleAttribute('data-unlisted-shown', shown);
  group.querySelector('.unlisted-toggle')?.setAttribute('aria-expanded', String(shown));
}

const foldAll = document.getElementById('fold-groups');
function nameFoldAll() {
  if (foldAll) foldAll.textContent = groups.every((g) => g.hasAttribute('data-folded')) ? 'Unfold all' : 'Fold all';
}

for (const group of groups) {
  group.querySelector('.group-toggle').addEventListener('click', () => {
    setFolded(group, !group.hasAttribute('data-folded'));
    nameFoldAll();
    filterRows();
  });
  group.querySelector('.unlisted-toggle')?.addEventListener('click', () => {
    const shown = !group.hasAttribute('data-unlisted-shown');
    setUnlistedShown(group, shown);
    // Asking to see them means more than leaving their group folded does.
    if (shown) setFolded(group, false);
    nameFoldAll();
    filterRows();
  });
}
foldAll?.addEventListener('click', () => {
  const fold = !groups.every((group) => group.hasAttribute('data-folded'));
  for (const group of groups) setFolded(group, fold);
  nameFoldAll();
  filterRows();
});

/** Reload the page, keeping each group folded or not, and on the map or not,
 * as it is now.
 *
 * Read back, and cleared, once on the next load; storage that is unavailable
 * only costs the state. */
function reloadKeepingGroups() {
  const shown = {};
  for (const group of groups) {
    shown[group.id] = {
      radargrams: !group.hasAttribute('data-folded'),
      unlisted: group.hasAttribute('data-unlisted-shown'),
      map: !group.hasAttribute('data-map-hidden'),
    };
  }
  try {
    sessionStorage.setItem(GROUPS_SHOWN, JSON.stringify({ groups: shown, scroll: listBox.scrollTop }));
  } catch (_) {
    // Nothing to do: the page opens the way the settings say.
  }
  window.location.reload();
}

(function restoreGroupsShown() {
  let saved = null;
  try {
    saved = JSON.parse(sessionStorage.getItem(GROUPS_SHOWN));
    sessionStorage.removeItem(GROUPS_SHOWN);
  } catch (_) {
    return;
  }
  if (!saved || typeof saved.groups !== 'object') return;
  for (const group of groups) {
    const was = saved.groups[group.id];
    if (!was) continue;
    setFolded(group, !was.radargrams);
    setUnlistedShown(group, was.unlisted);
    group.toggleAttribute('data-map-hidden', !was.map);
  }
  filterRows();
  listBox.scrollTop = saved.scroll || 0;
})();

// The properties and replace dialogs (radargram_edit.js) reload the page
// after an edit; here, keeping the groups as they are.
document.addEventListener('ridal:radargram-edited', (event) => {
  event.preventDefault();
  reloadKeepingGroups();
});

/** Make sure a row can be seen, whatever is folded or being looked for. */
function reveal(row) {
  const group = row.closest('tbody.group');
  if (row.hidden || group.hidden) {
    if (findBox.value || showOnly.some((box) => box.checked)) {
      findBox.value = '';
      for (const box of showOnly) box.checked = false;
    }
    setFolded(group, false);
    if (row.hasAttribute('data-unlisted')) setUnlistedShown(group, true);
    nameFoldAll();
    filterRows();
  }
}

nameFoldAll();
filterRows();
// Coming back from the viewer, to the radargram that was open.
if (location.hash.startsWith('#card-')) {
  const row = rowOf(location.hash.slice('#card-'.length));
  if (row) {
    reveal(row);
    row.scrollIntoView({ block: 'center' });
  }
}

document.addEventListener('ridal:notes-summary', (event) => {
  const tasks = event.detail.threads.reduce((sum, thread) => sum + (thread.orphaned ? 0 : thread.open_tasks), 0);
  document.getElementById('catalog-tasks').textContent = tasks ? plural(tasks, 'open task') : '';
  offer('tasks');
  filterRows();
});

/** Offer a "Show only" once there is something it would show. */
function offer(value) {
  const box = showOnly.find((input) => input.value === value);
  if (box) box.closest('label').hidden = !box.checked && !rows.some(MATCHES[value]);
}

/* --- The map --------------------------------------------------------------
 *
 * One map of every group's tracks. The group being read is drawn in full and
 * the others faintly, so a survey stands out from the ones around it.
 *
 * Nothing is asked for before it is looked at: the map is made when it is
 * first in view, which on a phone is when its tab is chosen, and a group's
 * tracks when the group is on the map. That is a setting (#447), changed for
 * this page by the box beside the group's name.
 */
const catalogMap = (function setupMap() {
  const el = document.getElementById('catalog-map');
  const boxes = [...document.querySelectorAll('input[data-map-group]')];
  const FAINT = 0.35;
  let map = null;
  let current = null;
  let framed = false;
  const drawn = new Map(); // group id -> { layer, tracks, bounds } once asked for
  const tracks = new Map(); // radargram id -> track

  const onMap = (group) => !group.hasAttribute('data-map-hidden');

  function style(track) {
    const focus = track.hovered || track.popup || track.chosen;
    const faint = current !== null && track.group !== current && !focus;
    for (const { visible, hit } of track.pairs) {
      visible.setStyle({
        color: track.chosen ? RIDAL.trackChosenColor : track.base.color,
        weight: focus ? RIDAL.trackFocusWeight + (track.chosen ? 1 : 0) : track.base.weight,
        opacity: faint ? FAINT : track.base.opacity,
        dashArray: track.base.dashArray,
      });
      if (focus) {
        // The companion first, so the visible line still ends up above it.
        hit.bringToFront();
        visible.bringToFront();
      }
    }
  }

  function hover(track, on) {
    track.hovered = on;
    track.row?.classList.toggle('is-hovered', on);
    style(track);
  }

  function addTrack(group, layer, id, info) {
    const track = {
      group: group.dataset.group,
      row: rowOf(id),
      bounds: L.latLngBounds([]),
      base: info.unlisted
        ? {
            color: RIDAL.unlistedColor,
            weight: RIDAL.unlistedWeight,
            opacity: RIDAL.unlistedOpacity,
            dashArray: RIDAL.unlistedDashArray,
          }
        : { color: RIDAL.trackColor, weight: RIDAL.trackWeight, opacity: 1, dashArray: null },
    };
    track.pairs = RIDAL.trackToLatLngs(info.track).map((latlngs) => {
      track.bounds.extend(latlngs);
      // The wide companion goes down first and carries the popup, so a track
      // is as easy to hit as it is to see.
      const hit = RIDAL.hitLine(latlngs)
        // A function, not a string: evaluated when the popup opens, so the
        // overview and the link use the profiles that are chosen then.
        .bindPopup(() =>
          RIDAL.popupContent(
            id,
            info.effective_label,
            document.getElementById('index-profile-select').value,
            drawnOverview(),
          ),
        )
        .addTo(layer);
      hit.on('mouseover', () => hover(track, true));
      hit.on('mouseout', () => hover(track, false));
      hit.on('popupopen', () => {
        track.popup = true;
        style(track);
        if (track.row) choose(track.row, { fromMap: true });
      });
      hit.on('popupclose', () => {
        track.popup = false;
        style(track);
      });
      const visible = L.polyline(latlngs, { interactive: false }).addTo(layer);
      return { visible, hit };
    });
    if (track.row) {
      track.row.addEventListener('mouseenter', () => hover(track, true));
      track.row.addEventListener('mouseleave', () => hover(track, false));
      track.chosen = track.row.getAttribute('aria-selected') === 'true';
    }
    tracks.set(id, track);
    style(track);
    return track;
  }

  async function load(group) {
    const id = group.dataset.group;
    if (drawn.has(id)) return;
    const entry = { layer: L.layerGroup().addTo(map), bounds: L.latLngBounds([]) };
    drawn.set(id, entry);
    let members;
    try {
      members = await RIDAL.fetchJson(RIDAL.apiPath('groups', id, 'tracks'));
    } catch (error) {
      drawn.delete(id);
      // A silent empty map reads as "this group has no tracks" rather than
      // "the request failed".
      RIDAL.reportError(el.id, `Could not load the tracks of ${group.dataset.label}: ${error.message}`);
      return;
    }
    // Unlisted radargrams are shown to operators and admins but do not define
    // the view: an unlisted outlier should not stretch the map away from the
    // tracks that are in focus (#192).
    const listed = L.latLngBounds([]);
    const unlisted = L.latLngBounds([]);
    for (const [radargramId, info] of Object.entries(members)) {
      const track = addTrack(group, entry.layer, radargramId, info);
      if (track.bounds.isValid()) (info.unlisted ? unlisted : listed).extend(track.bounds);
    }
    entry.bounds = listed.isValid() ? listed : unlisted;
  }

  function frame(bounds) {
    if (bounds.isValid()) map.fitBounds(bounds, { animate: false, padding: [16, 16] });
  }

  /** Everything on the map, for the first look at it. */
  function wholeBounds() {
    const all = L.latLngBounds([]);
    for (const group of groups) {
      const entry = drawn.get(group.dataset.group);
      if (onMap(group) && entry?.bounds.isValid()) all.extend(entry.bounds);
    }
    return all;
  }

  async function refresh() {
    if (!map) return;
    const shown = groups.filter(onMap);
    for (const group of groups) {
      const entry = drawn.get(group.dataset.group);
      if (!entry) continue;
      if (onMap(group)) entry.layer.addTo(map);
      else entry.layer.remove();
    }
    el.classList.toggle('is-bare', shown.length === 0);
    await Promise.all(shown.map(load));
    if (framed) return;
    // Not before the tracks are there: the whole world would flash by.
    const all = wholeBounds();
    framed = all.isValid();
    if (framed) frame(all);
    else map.setView([0, 0], 2);
  }

  function make() {
    // The element id is passed so a failing overlay can explain itself over
    // this map.
    map = RIDAL.basemap(L.map(el.id, { zoomAnimation: false }), el.id);
    RIDAL.followSize(map);
    const whole = L.control({ position: 'topleft' });
    whole.onAdd = () => {
      const bar = L.DomUtil.create('div', 'leaflet-bar');
      const link = L.DomUtil.create('a', 'catalog-map-whole', bar);
      link.href = '#';
      link.role = 'button';
      link.title = 'Show every track';
      link.setAttribute('aria-label', link.title);
      link.textContent = '⤢';
      L.DomEvent.disableClickPropagation(bar);
      L.DomEvent.on(link, 'click', (event) => {
        L.DomEvent.preventDefault(event);
        frame(wholeBounds());
      });
      return bar;
    };
    whole.addTo(map);
    refresh();
  }

  function setOnMap(group, on) {
    group.toggleAttribute('data-map-hidden', !on);
    const box = boxes.find((input) => input.dataset.mapGroup === group.dataset.group);
    if (box) box.checked = on;
  }

  for (const box of boxes) {
    const group = groups.find((g) => g.dataset.group === box.dataset.mapGroup);
    // What the page was reloaded with may differ from what the server says.
    box.checked = onMap(group);
    box.addEventListener('change', () => {
      setOnMap(group, box.checked);
      refresh();
    });
  }

  // Shown while no group is on the map, over it.
  const bare = document.createElement('div');
  bare.className = 'catalog-map-bare';
  const all = document.createElement('button');
  all.type = 'button';
  all.className = 'ui-button ui-button--main';
  all.textContent = 'Show the tracks';
  all.addEventListener('click', () => {
    for (const group of groups) setOnMap(group, true);
    refresh();
  });
  bare.append(all);
  el.append(bare);

  if ('IntersectionObserver' in window) {
    const seen = new IntersectionObserver((entries) => {
      if (!entries.some((entry) => entry.isIntersecting)) return;
      seen.disconnect();
      make();
    });
    seen.observe(el);
  } else {
    make();
  }

  return {
    /** Draw one group in full and the rest faintly. */
    setCurrent(id) {
      if (id === current) return;
      current = id;
      for (const track of tracks.values()) style(track);
    },
    goToGroup(id) {
      const entry = drawn.get(id);
      if (map && entry && map.hasLayer(entry.layer)) frame(entry.bounds);
    },
    choose(id) {
      for (const [other, track] of tracks) {
        const chosen = other === id;
        if (track.chosen === chosen) continue;
        track.chosen = chosen;
        style(track);
      }
      const track = tracks.get(id);
      if (framed && track?.bounds.isValid() && !map.getBounds().contains(track.bounds)) frame(track.bounds);
    },
  };
})();

/* --- The chosen radargram, and the group being read ----------------------- */

/** Choose a row: its facts go under the map and its track is marked. */
function choose(row, { fromMap = false } = {}) {
  const panel = document.getElementById('chosen');
  for (const other of rows) {
    if (other !== row) other.removeAttribute('aria-selected');
  }
  if (!row) {
    panel.hidden = true;
    catalogMap.choose(null);
    return;
  }
  row.setAttribute('aria-selected', 'true');
  document.getElementById('chosen-title').textContent = row.querySelector('.radargram-title').textContent;
  const facts = row.querySelector('dl').cloneNode(true);
  facts.hidden = false;
  document.getElementById('chosen-facts').replaceChildren(facts);
  panel.hidden = false;
  if (fromMap) {
    reveal(row);
    row.scrollIntoView({ block: 'nearest' });
  } else {
    catalogMap.choose(row.dataset.radargram);
  }
}

table?.addEventListener('click', (event) => {
  const row = event.target.closest('tr.radargram');
  // The links and the menu do what they say; the rest of the row chooses it.
  if (!row || event.target.closest('a, button, summary, .ui-menu__list')) return;
  choose(row.getAttribute('aria-selected') === 'true' ? null : row);
});
document.getElementById('chosen-close').addEventListener('click', () => choose(null));

(function followGroup() {
  const items = [...document.querySelectorAll('.group-list .ui-item')];
  if (items.length === 0) return;
  let current = null;

  function setCurrent(id) {
    if (id === current) return;
    current = id;
    for (const item of items) {
      if (item.dataset.group === id) {
        item.setAttribute('aria-current', 'true');
        item.scrollIntoView({ block: 'nearest' });
      } else {
        item.removeAttribute('aria-current');
      }
    }
    catalogMap.setCurrent(id);
  }

  for (const item of items) {
    item.querySelector('a').addEventListener('click', (event) => {
      event.preventDefault();
      RIDAL.showTab('list');
      const group = groups.find((g) => g.dataset.group === item.dataset.group);
      group.scrollIntoView({ block: 'start' });
      setCurrent(item.dataset.group);
      catalogMap.goToGroup(item.dataset.group);
    });
  }

  // The last group whose heading has reached the top of the list.
  let waiting = false;
  function look() {
    waiting = false;
    const top = Math.max(listBox.getBoundingClientRect().top, 0) + 80;
    let reading = null;
    for (const group of groups) {
      if (group.hidden) continue;
      if (reading && group.getBoundingClientRect().top > top) break;
      reading = group.dataset.group;
    }
    if (reading) setCurrent(reading);
  }
  const later = () => {
    if (waiting) return;
    waiting = true;
    requestAnimationFrame(look);
  };
  // The list scrolls on a wide screen, the page on a narrow one.
  listBox.addEventListener('scroll', later, { passive: true });
  window.addEventListener('scroll', later, { passive: true });
  look();
})();

/* --- Merged downloads ----------------------------------------------------
 *
 * One handler for every scope on the page: the catalog-wide menu and one
 * per group. Each menu carries the API prefix its items hang off
 * (`data-download-base`), so a scope is a prefix and nothing else -- adding
 * a saved-selection scope later needs no change here, and a new merged
 * product needs one template line rather than one per scope.
 *
 * The points dialog is shared, with the base it was opened for remembered
 * while it is up: only one can be open at a time, so per-scope copies of
 * the markup would be dead weight.
 *
 * Dismissal (outside click, Escape) comes from app.js, which handles every
 * `.ui-menu` on the page.
 */
(function setupMergedDownloads() {
  const dialog = document.getElementById('group-download-dialog');
  const menus = [...document.querySelectorAll('.download-menu[data-download-base]')];
  if (!dialog || menus.length === 0) return;

  const title = document.getElementById('group-download-title');
  const spacing = document.getElementById('group-spacing');
  const format = document.getElementById('group-format');
  const everyUserRow = document.getElementById('group-every-user-row');
  const everyUser = document.getElementById('group-every-user');
  const includeUnlistedRow = document.getElementById('group-include-unlisted-row');
  const includeUnlisted = document.getElementById('group-include-unlisted');
  let base = null;
  // Which product the open dialog is for: the two share one dialog and the
  // one extra checkbox each needs.
  let product = 'level2';

  /* Fetched rather than navigated to, so a refusal -- "nothing in this
   * group has been interpreted yet" being the ordinary one -- is shown on
   * this page instead of replacing it with the error envelope. */
  const go = (url) => RIDAL.download(url, 'download-error');

  for (const menu of menus) {
    const menuBase = menu.dataset.downloadBase;
    const label = menu.dataset.downloadLabel || '';
    for (const button of menu.querySelectorAll('button[data-download]')) {
      button.addEventListener('click', () => {
        menu.open = false;
        const wanted = button.dataset.download;
        // The two point products share this dialog; everything else is a
        // plain link with no options to ask for.
        if (wanted !== 'level2' && wanted !== 'derived') {
          go(`${menuBase}/${wanted}`);
          return;
        }
        base = menuBase;
        product = wanted;
        const derived = product === 'derived';
        title.textContent =
          (derived ? 'Download derived layer points' : 'Download picked layer points') +
          (label ? ` - ${label}` : '');
        if (everyUserRow) everyUserRow.hidden = derived;
        if (includeUnlistedRow) includeUnlistedRow.hidden = !derived;
        dialog.showModal();
      });
    }
  }

  document
    .getElementById('group-download-close')
    .addEventListener('click', () => dialog.close());

  document.getElementById('group-download-go').addEventListener('click', () => {
    if (!base) return;
    // Same two-parameters-from-one-choice shape as the viewer's dialog:
    // "GeoJSON in native coordinates" is one decision to a user.
    const choice = format.value;
    const fileFormat = choice === 'csv' ? 'csv' : 'geojson';
    const params = new URLSearchParams();
    params.set('spacing', spacing.value);
    params.set('format', fileFormat);
    if (choice === 'geojson-native') params.set('crs', 'native');
    if (product === 'derived') {
      params.set('derived', 'true');
      if (includeUnlisted && includeUnlisted.checked) {
        params.set('include_unlisted', 'true');
      }
    } else if (everyUser && everyUser.checked) {
      params.set('every_user', 'true');
    }
    dialog.close();
    go(`${base}/level2?${params.toString()}`);
  });
})();

/* --- Edit a group --------------------------------------------------------
 *
 * The same shape as the radargram dialog above, one field shorter. Kept
 * separate rather than generalised: they share a pattern, not a form, and
 * the moment either grows a second field the shared version would be a
 * switch on which one it is.
 *
 * A group's name lives with the group rather than with its members (see
 * `project::overrides`), which is what makes this one save rather than one
 * per radargram.
 */
(function setupGroupPropertiesDialog() {
  const dialog = document.getElementById('group-properties-dialog');
  const buttons = [...document.querySelectorAll('button[data-edit-group]')];
  if (!dialog || buttons.length === 0) return;

  const title = document.getElementById('group-properties-title');
  const errorBox = document.getElementById('group-properties-error');
  const nameInput = document.getElementById('group-properties-name');
  const fromFile = document.getElementById('group-properties-file');
  const save = document.getElementById('group-properties-save');

  let groupId = null;

  const showError = (message) => {
    RIDAL.setMessage(errorBox, message);
    errorBox.hidden = !message;
  };

  const open = async (id, label) => {
    groupId = id;
    title.textContent = `Edit group - ${label}`;
    showError('');
    let properties;
    try {
      properties = await RIDAL.fetchJson(RIDAL.apiPath('groups', id, 'properties'));
    } catch (error) {
      RIDAL.reportProblem('download-error', `Could not read the group: ${error.message}`);
      return;
    }

    // Empty when inherited, so "this is the project's name" and "this
    // happens to be what the files say" do not look alike.
    nameInput.value = properties.overridden ? properties.name || '' : '';
    const members =
      properties.member_count === 1 ? '1 radargram' : `${properties.member_count} radargrams`;
    fromFile.textContent = properties.from_file
      ? `Without this, it would be called "${properties.from_file}" — the name its ${members} carry. `
      : `Without this, it would be called "${id}" — its ${members} give no name of their own. `;
    dialog.showModal();
  };

  for (const button of buttons) {
    button.addEventListener('click', () => {
      const menu = button.closest('details.ui-menu');
      if (menu) menu.open = false;
      open(button.dataset.editGroup, button.dataset.editGroupLabel || '');
    });
  }

  document
    .getElementById('group-properties-close')
    .addEventListener('click', () => dialog.close());

  save.addEventListener('click', async () => {
    if (!groupId) return;
    save.disabled = true;
    try {
      const response = await fetch(RIDAL.apiPath('groups', groupId, 'properties'), {
        method: 'PUT',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ display_name: nameInput.value.trim() || null }),
      });
      if (!response.ok) {
        const envelope = await response.json().catch(() => null);
        showError(envelope?.error?.message || RIDAL.upstreamMessage(response.status));
        return;
      }
    } catch (error) {
      showError(`Could not save the group (${error.message}).`);
      return;
    } finally {
      save.disabled = false;
    }
    dialog.close();
    // Same reason the radargram dialog reloads: a rename changes a heading,
    // every card's group and the download menu labels under it.
    reloadKeepingGroups();
  });
})();

/* --- The "Add data" menu (#409) ------------------------------------------
 *
 * Choosing an item closes it, as the Edit menus do: left open behind the
 * dialog or file picker the item opens, it is a second thing to dismiss.
 * Each item's own behaviour is set up where it always was (below, and in
 * process.js); this only knows they are in a menu.
 */
(function setupAddDataMenu() {
  const menu = document.getElementById('add-data-menu');
  if (!menu) return;
  menu.querySelector('.ui-menu__list').addEventListener('click', (event) => {
    if (event.target.closest('button, a')) menu.open = false;
  });
})();

/* --- Add a radargram -----------------------------------------------------
 *
 * The raw file as the request body rather than a multipart form. A NetCDF
 * upload is one file and no fields, so multipart would wrap it in a
 * boundary for nothing and cost the server a parser; this streams straight
 * through on both ends.
 *
 * The filename travels as a query parameter and is a display hint only --
 * the server names the installed file from the radargram id inside it, so
 * nothing a client sends is ever used to build a path.
 */
(function setupAddRadargram() {
  const button = document.getElementById('add-radargram');
  const picker = document.getElementById('add-radargram-file');
  const status = document.getElementById('add-radargram-status');
  const cancel = document.getElementById('add-radargram-cancel');
  if (!button || !picker) return;

  // The in-flight upload, so the cancel button can abort it. `RIDAL.uploadFile`
  // returns the handle with the promise precisely for this.
  let upload = null;
  if (cancel) {
    cancel.addEventListener('click', () => {
      if (upload) upload.abort();
    });
  }

  const say = (message, tone) => {
    status.replaceChildren();
    if (!message) return;
    // A <div> rather than the <p> this used to build: `.warning` draws one
    // box, and a multi-paragraph message has to nest its paragraphs inside
    // that box rather than produce three boxes that read as three separate
    // failures. A `.warning` holding block children is the established
    // shape -- see the no-accounts notice in login.html.jinja.
    const box = document.createElement('div');
    box.className = tone === 'problem' ? 'warning' : 'hint';
    RIDAL.setMessage(box, message);
    status.appendChild(box);
  };

  // A notice that has to outlive the reload the add itself triggers. The
  // only thing worth carrying across is the archived-picks warning, which
  // is precisely the case where the reload would otherwise swallow it.
  const CARRIED = 'ridal.add-notice';
  const carried = sessionStorage.getItem(CARRIED);
  if (carried) {
    sessionStorage.removeItem(CARRIED);
    say(carried, 'problem');
  }

  button.addEventListener('click', () => picker.click());

  picker.addEventListener('change', async () => {
    const file = picker.files && picker.files[0];
    // Reset immediately: without this, picking the same file twice in a row
    // fires no `change` event the second time, and a failed upload cannot
    // be retried without choosing something else first.
    picker.value = '';
    if (!file) return;

    button.disabled = true;
    if (cancel) cancel.hidden = false;
    say(`Uploading ${file.name}…`);
    // Repaint only when the whole percent changes: an XHR progress event
    // fires many times a second and `say` rebuilds the box each call (#175).
    let lastPercent = -1;
    const onProgress = (loaded, total) => {
      const percent = Math.round((loaded / total) * 100);
      if (percent === lastPercent) return;
      lastPercent = percent;
      say(
        `Uploading ${file.name}… ${percent}% ` +
          `(${RIDAL.formatBytes(loaded)} of ${RIDAL.formatBytes(total)})`,
      );
    };
    try {
      upload = RIDAL.uploadFile(
        `${RIDAL.apiPath('datasets')}?filename=${encodeURIComponent(file.name)}`,
        file,
        onProgress,
      );
      const response = await upload.promise;
      if (!response.ok) {
        say(
          response.json?.error?.message || RIDAL.upstreamMessage(response.status),
          'problem',
        );
        return;
      }
      const added = response.json;
      const archived = added?.archived_interpretations || 0;
      if (archived > 0) {
        // Said, not asked. The picks are in the archive and nothing attaches
        // them to this file; the add is legitimate either way. What the
        // operator cannot know without being told is that the id carries a
        // history, and whether this is the same line returning is a question
        // only they can answer.
        sessionStorage.setItem(
          CARRIED,
          `Added ${added.radargram_id}. Note that ${archived} interpretation(s) ` +
            'were archived under this id when it was last removed. They are not ' +
            'attached to this file, and stay in the archive until someone ' +
            'restores them deliberately.',
        );
      }
    } catch (error) {
      // An abort is a choice, not a failure; say so without the warning tone.
      if (error.message === 'upload cancelled') {
        say('Upload cancelled.');
      } else {
        say(`Could not add it (${error.message}).`, 'problem');
      }
      return;
    } finally {
      button.disabled = false;
      upload = null;
      if (cancel) cancel.hidden = true;
    }
    // Reloaded rather than patched: a new radargram may create a group
    // section, which is most of the page.
    reloadKeepingGroups();
  });
})();

/* --- Remove a radargram --------------------------------------------------
 *
 * Asks first, and says what it will actually do. The two cases genuinely
 * differ -- a file in the project is deleted, one in an external root is
 * only dropped from the catalog -- and a confirmation that did not
 * distinguish them would be worse than none, because it would imply the
 * archive had been changed.
 */
(function setupRemoveRadargram() {
  const dialog = document.getElementById('remove-dialog');
  const buttons = [...document.querySelectorAll('button[data-remove-radargram]')];
  if (!dialog || buttons.length === 0) return;

  const title = document.getElementById('remove-title');
  const explain = document.getElementById('remove-explain');
  const errorBox = document.getElementById('remove-error');
  const confirm = document.getElementById('remove-confirm');

  let radargramId = null;

  for (const button of buttons) {
    button.addEventListener('click', () => {
      const menu = button.closest('details.ui-menu');
      if (menu) menu.open = false;
      radargramId = button.dataset.removeRadargram;
      const label = button.dataset.removeLabel || radargramId;
      const inProject = button.dataset.removeInProject === '1';

      title.textContent = inProject ? `Remove ${label}?` : `Stop serving ${label}?`;
      explain.textContent = inProject
        ? 'The file is deleted from the project. Any picks made on it are kept, ' +
          'archived under the interpretations directory, so nothing anyone drew is lost.'
        : 'This radargram lives outside the project, which Ridal never writes to. ' +
          'The file stays exactly where it is; it is only left out of the catalog, ' +
          'and you can put it back later.';
      confirm.textContent = inProject ? 'Remove' : 'Stop serving';
      errorBox.hidden = true;
      dialog.showModal();
    });
  }

  document.getElementById('remove-close').addEventListener('click', () => dialog.close());

  confirm.addEventListener('click', async () => {
    if (!radargramId) return;
    confirm.disabled = true;
    try {
      const response = await fetch(RIDAL.apiPath('datasets', radargramId), {
        method: 'DELETE',
      });
      if (!response.ok) {
        const envelope = await response.json().catch(() => null);
        RIDAL.setMessage(
          errorBox,
          envelope?.error?.message || RIDAL.upstreamMessage(response.status),
        );
        errorBox.hidden = false;
        return;
      }
    } catch (error) {
      errorBox.textContent = `Could not remove it (${error.message}).`;
      errorBox.hidden = false;
      return;
    } finally {
      confirm.disabled = false;
    }
    dialog.close();
    reloadKeepingGroups();
  });
})();

/* --- Change a radargram's id (#500) ---------------------------------------
 *
 * Three requests, each of which stands alone: copy the radargram under the
 * new id, then move the picks onto it and remove the old one, which the
 * server does under one lock so that no save can land in between. A copy
 * that succeeded is remembered while the dialog is open, so retrying after
 * a failed transfer does not try to copy again.
 *
 * Only saved picks move, so the confirmation is scaled to who is working
 * on the radargram: nobody else in the last day is an ordinary
 * confirmation; anyone else means retyping the id, more insistently when
 * it was in the last hour.
 */
(function setupRenameRadargram() {
  const dialog = document.getElementById('rename-dialog');
  const buttons = [...document.querySelectorAll('button[data-rename-radargram]')];
  if (!dialog || buttons.length === 0) return;

  const title = document.getElementById('rename-title');
  const fate = document.getElementById('rename-fate');
  const toInput = document.getElementById('rename-to');
  const activityBox = document.getElementById('rename-activity');
  const retypeField = document.getElementById('rename-retype-field');
  const retypeInput = document.getElementById('rename-retype');
  const current = document.getElementById('rename-current');
  const errorBox = document.getElementById('rename-error');
  const resultBox = document.getElementById('rename-result');
  const confirm = document.getElementById('rename-confirm');
  const close = document.getElementById('rename-close');
  const ID = /^[a-z0-9]([a-z0-9_-]*[a-z0-9])?$/;

  let radargramId = null;
  let activity = null;
  let copiedTo = null;
  let done = false;

  function ago(iso) {
    const minutes = Math.max(0, Math.round((Date.now() - Date.parse(iso)) / 60000));
    if (minutes < 1) return 'just now';
    if (minutes < 60) return `${minutes} min ago`;
    const hours = Math.round(minutes / 60);
    return `${hours} h ago`;
  }

  function what(person) {
    const parts = [];
    if (person.saved_at) parts.push(`saved ${ago(person.saved_at)}`);
    if (person.opened_at) parts.push(`opened the viewer ${ago(person.opened_at)}`);
    return parts.join(', ');
  }

  function line(text, strong) {
    const p = document.createElement('p');
    if (strong) {
      const b = document.createElement('strong');
      b.textContent = text;
      p.append(b);
    } else {
      p.textContent = text;
    }
    return p;
  }

  function describe() {
    activityBox.replaceChildren();
    if (!activity) return;
    const others = activity.others;
    if (!activity.may_transfer) {
      activityBox.append(line(
        'Others have picks on this radargram, and moving them needs an administrator.',
        true,
      ));
    }
    if (others.length === 0) {
      activityBox.append(line(
        'Only saved picks are moved. Save your own work first.',
      ));
    } else {
      const named = others.every((p) => p.user);
      const intro = activity.level === 'hour'
        ? `${others.length === 1 ? 'Someone is' : `${others.length} people are`} working on this radargram right now. ` +
          'Anything they have not saved will not be moved, and their next save will fail.'
        : `${others.length === 1 ? 'Someone else has' : `${others.length} others have`} saved picks on it or ` +
          'opened it in the last 24 hours. Only saved picks are moved.';
      activityBox.append(line(intro, activity.level === 'hour'));
      if (named) {
        const list = document.createElement('ul');
        for (const person of others) {
          const item = document.createElement('li');
          item.textContent = `${person.user}: ${what(person)}`;
          list.append(item);
        }
        activityBox.append(list);
      }
    }
    if (activity.you.saved_at || activity.you.opened_at) {
      activityBox.append(line(`You ${what(activity.you)}.`));
    }
    if (activity.undated > 0) {
      activityBox.append(line(
        `${activity.undated} picks file${activity.undated === 1 ? ' has' : 's have'} ` +
        'no save time, so how recent it is cannot be told.',
      ));
    }
  }

  function needsRetype() {
    return activity !== null && activity.level !== 'none';
  }

  function update() {
    if (done) return;
    const to = toInput.value.trim();
    const ready = activity !== null
      && activity.may_transfer
      && ID.test(to)
      && to !== radargramId
      && (!needsRetype() || retypeInput.value.trim() === radargramId);
    confirm.disabled = !ready;
  }

  function showError(message) {
    RIDAL.setMessage(errorBox, message);
    errorBox.hidden = false;
  }

  async function post(segments, body) {
    const response = await fetch(RIDAL.apiPath(...segments), {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(body),
    });
    const envelope = await response.json().catch(() => null);
    if (!response.ok) {
      throw new Error(envelope?.error?.message || RIDAL.upstreamMessage(response.status));
    }
    return envelope;
  }

  for (const button of buttons) {
    button.addEventListener('click', async () => {
      const menu = button.closest('details.ui-menu');
      if (menu) menu.open = false;
      radargramId = button.dataset.renameRadargram;
      const label = button.dataset.renameLabel || radargramId;
      const inProject = button.dataset.renameInProject === '1';
      title.textContent = `Change the id of ${label}`;
      fate.textContent = inProject ? 'removed' : 'no longer served (its file outside the project is left alone)';
      current.textContent = radargramId;
      toInput.value = '';
      toInput.disabled = false;
      retypeInput.value = '';
      retypeField.hidden = true;
      errorBox.hidden = true;
      resultBox.hidden = true;
      resultBox.replaceChildren();
      confirm.hidden = false;
      confirm.disabled = true;
      close.textContent = 'Cancel';
      activity = null;
      copiedTo = null;
      done = false;
      activityBox.textContent = 'Checking who is working on it…';
      dialog.showModal();
      toInput.focus();
      try {
        const response = await fetch(RIDAL.apiPath('datasets', radargramId, 'activity'));
        const body = await response.json().catch(() => null);
        if (!response.ok) {
          throw new Error(body?.error?.message || RIDAL.upstreamMessage(response.status));
        }
        activity = body;
        describe();
        retypeField.hidden = !needsRetype();
      } catch (error) {
        activityBox.textContent = '';
        showError(`Could not tell who is working on it (${error.message}).`);
      }
      update();
    });
  }

  toInput.addEventListener('input', update);
  retypeInput.addEventListener('input', update);

  close.addEventListener('click', () => {
    dialog.close();
    if (done || copiedTo) reloadKeepingGroups();
  });

  confirm.addEventListener('click', async () => {
    const to = toInput.value.trim();
    if (!radargramId || confirm.disabled) return;
    confirm.disabled = true;
    toInput.disabled = true;
    errorBox.hidden = true;
    try {
      if (copiedTo !== to) {
        await post(['datasets', radargramId, 'copy'], { to });
        copiedTo = to;
      }
      const moved = await post(['datasets', radargramId, 'transfer'], {
        to,
        remove_source: true,
      });
      done = true;
      const carried = moved.moved.filter((m) => !m.current);
      const lines = [
        `${radargramId} is now ${to}. ` +
        `${moved.moved.length} picks file${moved.moved.length === 1 ? ' was' : 's were'} moved.`,
      ];
      if (carried.length > 0) {
        lines.push(
          `The new radargram's grid differs, so ${carried.length === 1 ? 'one person’s picks are' : `${carried.length} people’s picks are`} ` +
          'shown carried, for their owners to check and adopt, as after a reprocess.',
        );
      }
      if (moved.occupied.length > 0) {
        lines.push(
          `Picks by ${moved.occupied.join(', ')} were already on ${to} and were not ` +
          `merged; theirs on ${radargramId} are in the archive.`,
        );
      }
      resultBox.replaceChildren(...lines.map((text) => line(text)));
      resultBox.hidden = false;
      confirm.hidden = true;
      close.textContent = 'Done';
    } catch (error) {
      // Before the copy nothing has changed, and the server's message says
      // what to do. After it, say where things stand.
      showError(
        copiedTo === to
          ? `The copy ${to} was made, but moving the picks stopped: ${error.message} ` +
            'Trying again goes on from the copy.'
          : error.message,
      );
      toInput.disabled = copiedTo === to;
      update();
    }
  });
})();

/* --- Where each radargram stands against its processing profile (#382) ----
 *
 * One request for the whole catalog, not one per card: the status route
 * already answers for every radargram in a profile. Radargrams in none get
 * no badge. For an operator, what is being processed now and what failed
 * come from the batches and their own drafts (drafts are private, so only
 * their own), and each group's heading offers to process its out-of-date
 * radargrams: one batch per profile involved.
 */
(function setupProcessingBadges() {
  const operator = Boolean(document.getElementById('process-new'));
  const WORDS = {
    current: 'Current',
    stale: 'Stale',
    custom: 'Custom steps',
    older_processing: 'Older processing',
    not_processed: 'Not processed',
    no_raw_data: 'No raw data',
    hidden: 'Hidden',
    processing: 'Processing',
    failed: 'Failed',
  };
  const outOfDate = (status) => status.state === 'stale' || status.state === 'not_processed';

  /** What each radargram's badge says, and why. */
  async function standings() {
    let status;
    try {
      status = await RIDAL.fetchJson(RIDAL.apiPath('processing', 'status'));
    } catch {
      // Not a project, or nothing to say.
      return null;
    }
    const by = new Map();
    for (const s of status.radargrams) {
      const word = s.state === 'stale' && s.custom ? 'custom' : s.state;
      by.set(s.radargram_id, { status: s, word, why: (s.reasons || []).join('; ') });
    }
    // Who is processing what (#382), for everyone: someone's draft says
    // only whose it is. A radargram in no profile gets a badge for it too.
    const activity = await RIDAL.fetchJson(RIDAL.apiPath('processing', 'activity')).catch(
      () => ({ activity: [] }),
    );
    for (const a of activity.activity) {
      if (!by.has(a.radargram_id)) by.set(a.radargram_id, { status: null });
      const known = by.get(a.radargram_id);
      known.word = 'processing';
      known.why = RIDAL.describeActivity(a);
    }
    if (!operator) return by;
    // What the last batch to reach a radargram made of it, newest first.
    const batches = await RIDAL.fetchJson(RIDAL.apiPath('processing', 'batches')).catch(() => ({
      batches: [],
    }));
    const said = new Set();
    for (const batch of batches.batches) {
      for (const item of batch.items) {
        const known = by.get(item.radargram_id);
        if (!known?.status || said.has(item.radargram_id)) continue;
        // Says nothing new about the radargram; an older batch might.
        if (item.outcome === 'skipped' && item.reason) continue;
        if (item.outcome === 'failed' && outOfDate(known.status) && known.word !== 'processing') {
          known.word = 'failed';
          known.why = item.message || 'The last batch could not process it';
        }
        said.add(item.radargram_id);
      }
    }
    return by;
  }

  function badgeFor(standing) {
    const link = document.createElement('a');
    link.className = `processing-state processing-state-${standing.word}`;
    link.textContent = WORDS[standing.word] || standing.word;
    const profile = standing.status?.profile;
    link.href = `${RIDAL.pagePath('processing')}${profile ? `#profile-${profile}` : ''}`;
    link.title = standing.why || `Processing profile ${profile}`;
    link.setAttribute('aria-label', `${link.textContent}: ${link.title}`);
    return link;
  }

  /** A group's out-of-date radargrams, by processing profile. */
  function groupOutOfDate(section, by) {
    const byProfile = new Map();
    let count = 0;
    for (const row of section.querySelectorAll('tr.radargram')) {
      const standing = by.get(row.dataset.radargram);
      if (!standing?.status || !outOfDate(standing.status) || standing.word === 'processing') {
        continue;
      }
      const profile = standing.status.profile;
      if (!byProfile.has(profile)) byProfile.set(profile, []);
      byProfile.get(profile).push(standing.status.radargram_id);
      count += 1;
    }
    return { count, byProfile };
  }

  async function processGroup(section, label, byProfile, button, note) {
    const count = [...byProfile.values()].reduce((n, ids) => n + ids.length, 0);
    const profiles = byProfile.size;
    const ok = window.confirm(
      `Process ${count} out-of-date radargram${count === 1 ? '' : 's'} in ${label}` +
        (profiles > 1 ? `, as ${profiles} batches, one for each processing profile,` : '') +
        ' and apply each without review?',
    );
    if (!ok) return;
    button.disabled = true;
    const failures = [];
    let started = 0;
    for (const [profile, ids] of byProfile) {
      try {
        await RIDAL.fetchJson(RIDAL.apiPath('processing', 'profiles', profile, 'reprocess'), {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ radargram_ids: ids }),
        });
        started += 1;
      } catch (error) {
        failures.push(`${profile}: ${error.message}`);
      }
    }
    note.replaceChildren();
    if (started) {
      const link = document.createElement('a');
      link.href = RIDAL.pagePath('processing');
      link.textContent = 'the Processing page';
      note.append(
        `Started ${started} batch${started === 1 ? '' : 'es'}; follow ${started === 1 ? 'it' : 'them'} on `,
        link,
        '.',
      );
    }
    if (failures.length) note.append(` Not started: ${failures.join('; ')}`);
    note.hidden = false;
    refresh();
  }

  let polling = null;
  async function refresh() {
    if (polling) clearTimeout(polling);
    polling = null;
    const by = await standings();
    if (!by) return;
    for (const row of rows) {
      row.querySelector('.processing-state')?.remove();
      const standing = by.get(row.dataset.radargram);
      row.toggleAttribute('data-outdated', Boolean(standing?.status && outOfDate(standing.status)));
      row.querySelectorAll('.fact-processing').forEach((node) => node.remove());
      if (standing) {
        const name = document.createElement('dt');
        name.textContent = 'Processing';
        const value = document.createElement('dd');
        value.append(badgeFor(standing));
        for (const node of [name, value]) node.className = 'fact-processing';
        row.querySelector('dl').append(name, value);
      }
      // A column of "Current" says nothing; the rest are worth a word.
      if (!standing || standing.word === 'current') continue;
      row.querySelector('.radargram-state').prepend(badgeFor(standing));
    }
    offer('outdated');
    filterRows();
    for (const section of groups) {
      const actions = section.querySelector('.group-actions');
      if (!actions) continue;
      actions.querySelector('.group-process')?.remove();
      const { count, byProfile } = groupOutOfDate(section, by);
      if (count === 0) continue;
      const label = section.querySelector('.group-toggle').textContent.trim();
      if (operator) {
        const button = document.createElement('button');
        button.type = 'button';
        button.className = 'group-process';
        button.textContent = `Process ${count} out-of-date…`;
        let note = section.querySelector('.group-process-note');
        if (!note) {
          note = document.createElement('p');
          note.className = 'group-process-note ui-hint';
          note.hidden = true;
          section.querySelector('.group-heading').append(note);
        }
        button.addEventListener('click', () =>
          processGroup(section, label, byProfile, button, note),
        );
        actions.prepend(button);
      } else {
        const text = document.createElement('span');
        text.className = 'group-process group-outdated';
        text.textContent = `${count} out of date`;
        actions.prepend(text);
      }
    }
    // While anything is being processed, look again now and then.
    if ([...by.values()].some((s) => s.word === 'processing')) {
      polling = setTimeout(refresh, 10000);
    }
  }
  refresh();
})();
