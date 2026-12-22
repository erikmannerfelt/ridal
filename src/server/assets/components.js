/* Works the examples on components.html. Nothing here is used by Ridal's
 * own pages. */
(() => {
  const all = (selector) => [...document.querySelectorAll(selector)];
  const colours = {
    frame: "Bars around the page", panel: "Docks, toolbar, dialogs", well: "The middle, and fields",
    group: "Group rows", ink: "Text", muted: "Text that explains", line: "Separates", edge: "Outlines a field",
    act: "Can be acted on", chosen: "Chosen, or on", hover: "Under the pointer", press: "Held down", mark: "Cursor, and unsaved",
    danger: "Removes, or failed", "warning-edge": "Needs a look", done: "Finished",
  };
  for (const [name, use] of Object.entries(colours)) {
    const row = document.createElement("span");
    const patch = document.createElement("i");
    patch.style.background = `var(--ui-${name})`;
    row.append(patch, use);
    document.getElementById("colour-list").append(row);
  }

  document.getElementById("theme").onchange = (event) => {
    if (event.target.value) document.documentElement.dataset.theme = event.target.value;
    else delete document.documentElement.dataset.theme;
  };
  for (const button of all("[data-toggle]")) {
    button.onclick = () => button.setAttribute("aria-pressed", button.getAttribute("aria-pressed") !== "true");
  }
  const oneOf = (group, attribute) => {
    for (const button of group.querySelectorAll("button")) {
      button.onclick = () => {
        for (const other of group.querySelectorAll("button")) other.setAttribute(attribute, other === button);
      };
    }
  };
  all(".ui-choice").forEach((group) => oneOf(group, "aria-pressed"));
  all(".ui-tabs").forEach((group) => oneOf(group, "aria-selected"));
  for (const row of all(".ui-table__row")) {
    row.onclick = () => all(".ui-table__row").forEach((other) => other.setAttribute("aria-selected", other === row));
    row.onkeydown = (event) => event.key === "Enter" && row.click();
  }
  all(".ui-range input").forEach((range) => (range.oninput = () => (range.nextElementSibling.value = range.value)));

  const nav = all(".demo-nav .ui-item");
  nav.forEach((link) => (link.onclick = () => {
    nav.forEach((other) => other.removeAttribute("aria-current"));
    link.setAttribute("aria-current", "true");
  }));
  document.addEventListener("click", (event) => {
    for (const menu of all(".ui-menu[open]")) if (!menu.contains(event.target)) menu.open = false;
  });
  all("[data-open]").forEach((button) => (button.onclick = () => document.getElementById(button.dataset.open).showModal()));
  all("[data-close]").forEach((button) => (button.onclick = () => button.closest("dialog").close()));

  // What a page does with the save bar: one attribute, and the text.
  const save = document.getElementById("save");
  const unsaved = (is) => {
    save.toggleAttribute("data-unsaved", is);
    save.querySelector(".ui-save__state").textContent = is ? "Unsaved changes" : "All changes saved";
    nav.find((link) => link.hash === "#settings").toggleAttribute("data-unsaved", is);
  };
  all("[data-save]").forEach((field) => (field.onchange = () => unsaved(true)));
  all("[data-settle]").forEach((button) => (button.onclick = () => unsaved(false)));
})();
