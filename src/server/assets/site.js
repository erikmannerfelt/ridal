/* The site home: projects and server-wide accounts (#214).
 *
 * First-party, embedded via assets.rs, loaded after app.js. Deliberately
 * NOT under assets/vendor/ -- scripts/vendor_leaflet.sh does `rm -rf` on
 * that directory.
 *
 * Loaded on the landing and settings pages of a site. Every part looks up
 * its own elements and does nothing when they are not there, since most
 * are rendered only for a server administrator, and API tokens (#341) only
 * on the settings page.
 *
 * Wrapped in an IIFE so it declares nothing globally; `assets.rs` has a
 * test that fails if any two scripts on a page collide.
 */
(function () {
  "use strict";

  const byId = (id) => document.getElementById(id);
  const errorBox = () => byId("site-error");

  const showError = (message) => {
    const box = errorBox();
    if (!box) return;
    RIDAL.setMessage(box, message);
    box.hidden = false;
  };
  const clearError = () => {
    const box = errorBox();
    if (box) box.hidden = true;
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

  /* ---- Pages of the settings ---------------------------------------- *
   *
   * What a page needs is fetched the first time it is shown, so opening the
   * settings does not read the whole ledger for someone who never looks. */

  const loaders = { "all-tokens": () => loadAllTokens(), history: () => loadHistory() };
  const shownOnce = new Set();
  let watchServer = null;
  const nav = byId("page-choice")
    ? RIDAL.pages((name) => {
        if (name === "server") watchServer?.();
        if (shownOnce.has(name)) return;
        shownOnce.add(name);
        loaders[name]?.();
      })
    : null;

  /* ---- My settings -------------------------------------------------- */

  const siteTheme = byId("site-theme");
  if (siteTheme) {
    let saved = siteTheme.value;
    const draw = (theme) => {
      if (theme) document.documentElement.dataset.theme = theme;
      else delete document.documentElement.dataset.theme;
    };
    siteTheme.addEventListener("change", async () => {
      clearError();
      const status = byId("site-settings-status");
      status.textContent = "Saving…";
      draw(siteTheme.value);
      try {
        const answer = await send("PUT", RIDAL.siteApiPath("site", "preferences"), {
          theme: siteTheme.value || null,
        });
        saved = answer.theme || "";
        status.textContent = "Saved";
      } catch (error) {
        siteTheme.value = saved;
        draw(saved);
        showError(error.message);
        status.textContent = "";
      }
    });
  }

  /* ---- API tokens (#341) -------------------------------------------- */

  const tokensTable = byId("tokens-table");
  const allTokensTable = byId("all-tokens-table");
  const tokenError = byId("token-error");

  const showTokenError = (message) => {
    if (!tokenError) return;
    RIDAL.setMessage(tokenError, message);
    tokenError.hidden = false;
  };
  const clearTokenError = () => {
    if (!tokenError) return;
    tokenError.hidden = true;
    tokenError.textContent = "";
  };

  /* The date alone: a token's lifetime is counted in days, and the time of
   * day in UTC would only invite the question of which zone it is in. */
  const tokenDate = (rfc3339) => String(rfc3339 || "").slice(0, 10);

  /* An action at the end of a table row. */
  function rowAction(text, action, removes = false) {
    const button = document.createElement("button");
    button.type = "button";
    button.className = removes ? "ui-link ui-link--danger" : "ui-link";
    button.textContent = text;
    button.addEventListener("click", action);
    return button;
  }

  /* What someone may do in a project, as every table here says it. */
  const membershipText = (m) => `${m.project_name || m.project}: ${m.role}, downloads ${m.download}`;

  function tokenRow(token, withAccount) {
    const row = document.createElement("tr");
    const cell = (text, klass) => {
      const td = document.createElement("td");
      td.textContent = text;
      if (klass) td.className = klass;
      row.appendChild(td);
      return td;
    };
    if (withAccount) cell(token.account || "");
    cell(token.name);

    const grants = cell("");
    for (const grant of token.grants || []) {
      const line = document.createElement("div");
      line.className = "token-grant-line";
      line.textContent = membershipText(grant);
      grants.appendChild(line);
    }

    cell(tokenDate(token.created), "token-date");

    /* A token that never expires is the one most likely to outlive the
     * script it was made for, so it is marked rather than left blank. An
     * expired one still exists until revoked, and is marked as dead. */
    const expires = cell("", "token-date");
    if (!token.expires) {
      const badge = document.createElement("span");
      badge.className = "ui-tag ui-tag--warning";
      badge.textContent = "never";
      badge.title = "This token works until it is revoked.";
      expires.appendChild(badge);
    } else {
      expires.textContent = tokenDate(token.expires);
      if (Date.parse(token.expires) <= Date.now()) {
        const badge = document.createElement("span");
        badge.className = "ui-tag";
        badge.textContent = "expired";
        expires.append(" ", badge);
      }
    }

    const actions = cell("");
    actions.className = "row-actions";
    actions.append(rowAction("Revoke…", () => revokeToken(token), true));
    return row;
  }

  function emptyTokenRow(columns, text) {
    const row = document.createElement("tr");
    const cell = document.createElement("td");
    cell.colSpan = columns;
    cell.className = "ui-muted";
    cell.textContent = text;
    row.appendChild(cell);
    return row;
  }

  async function loadTokens() {
    if (!tokensTable) return;
    try {
      const body = await RIDAL.fetchJson(RIDAL.siteApiPath("tokens"));
      const tokens = body.tokens || [];
      tokensTable
        .querySelector("tbody")
        .replaceChildren(
          ...(tokens.length
            ? tokens.map((token) => tokenRow(token, false))
            : [emptyTokenRow(5, "You have no API tokens.")]),
        );
    } catch (error) {
      showTokenError(`Could not load your API tokens: ${error.message}`);
    }
  }

  let allTokensLoaded = false;
  async function loadAllTokens() {
    if (!allTokensTable) return;
    try {
      const body = await RIDAL.fetchJson(
        RIDAL.siteApiPath("tokens") + "?all=true",
      );
      const tokens = body.tokens || [];
      allTokensTable
        .querySelector("tbody")
        .replaceChildren(
          ...(tokens.length
            ? tokens.map((token) => tokenRow(token, true))
            : [emptyTokenRow(6, "Nobody has an API token.")]),
        );
      allTokensLoaded = true;
    } catch (error) {
      allTokensLoaded = false;
      shownOnce.delete("all-tokens");
      showError(`Could not load everyone's API tokens: ${error.message}`);
    }
  }

  async function revokeToken(token) {
    const owner = token.account ? ` (${token.account})` : "";
    const confirmed = window.confirm(
      `Revoke the API token "${token.name}"${owner}?\n\nAny script using it ` +
        `is refused from its next request. This cannot be undone; a ` +
        `replacement is a new token.`,
    );
    if (!confirmed) return;
    clearError();
    clearTokenError();
    try {
      await send("DELETE", RIDAL.siteApiPath("tokens", token.id), {});
    } catch (error) {
      showTokenError(error.message);
    }
    // Both lists, whichever the button was in: the same token may be in
    // each for an administrator's own.
    await loadTokens();
    if (allTokensLoaded) await loadAllTokens();
  }

  const tokenResult = byId("token-result");
  const tokenSecret = byId("token-secret");

  /* Hidden and emptied, so the secret is in the page no longer than it
   * has to be. */
  function hideTokenResult() {
    if (!tokenResult) return;
    tokenSecret.textContent = "";
    byId("token-copy-status").textContent = "";
    tokenResult.hidden = true;
  }

  if (tokenResult) {
    byId("token-done").addEventListener("click", hideTokenResult);
    byId("token-copy").addEventListener("click", async () => {
      const status = byId("token-copy-status");
      try {
        await navigator.clipboard.writeText(tokenSecret.textContent);
        status.textContent = "Copied";
      } catch {
        // The clipboard API needs a secure context and a permission; when
        // it is refused, select the text so a keyboard copy does it.
        const range = document.createRange();
        range.selectNodeContents(tokenSecret);
        const selection = window.getSelection();
        selection.removeAllRanges();
        selection.addRange(range);
        status.textContent = "Selected: copy it with your keyboard";
      }
    });
  }

  const addTokenForm = byId("add-token");
  if (addTokenForm) {
    const rows = byId("token-grant-rows");
    const template = byId("token-grant-template");
    const addGrant = byId("token-add-grant");
    const expires = addTokenForm.elements.expires;
    const customExpiry = byId("token-custom-expiry");
    const roleOrder = [...template.content.querySelector("select[name=role]").options]
      .map((option) => option.value);
    const scopeOrder = [
      ...template.content.querySelector("select[name=download]").options,
    ].map((option) => option.value);

    expires.addEventListener("change", () => {
      customExpiry.hidden = expires.value !== "custom";
    });

    /* Cut a select's options down to those no higher than `ceiling` in
     * `order`, and choose the ceiling: a new grant can do what the
     * membership can, which is what a script usually needs. */
    function limit(select, order, ceiling) {
      const top = order.indexOf(ceiling);
      for (const option of select.options) {
        const allowed = order.indexOf(option.value) <= top;
        option.hidden = !allowed;
        option.disabled = !allowed;
      }
      select.value = ceiling;
    }

    const grantRows = () => [...rows.querySelectorAll(".token-grant")];

    /* One grant per project: a project taken in one row is disabled in the
     * others, and there is no adding a row once every project is taken. */
    function syncGrantRows() {
      const taken = grantRows().map((row) => row.querySelector("[name=project]").value);
      for (const row of grantRows()) {
        const select = row.querySelector("[name=project]");
        for (const option of select.options) {
          option.disabled = option.value !== select.value && taken.includes(option.value);
        }
        row.querySelector(".token-remove-grant").hidden = grantRows().length === 1;
      }
      const count = template.content.querySelector("[name=project]").options.length;
      addGrant.disabled = taken.length >= count;
    }

    function addGrantRow() {
      const row = template.content.firstElementChild.cloneNode(true);
      const project = row.querySelector("[name=project]");
      const taken = grantRows().map((other) => other.querySelector("[name=project]").value);
      const free = [...project.options].find((option) => !taken.includes(option.value));
      if (!free) return;
      project.value = free.value;
      const applyCeiling = () => {
        const chosen = project.selectedOptions[0];
        limit(row.querySelector("[name=role]"), roleOrder, chosen.dataset.role);
        limit(row.querySelector("[name=download]"), scopeOrder, chosen.dataset.download);
        syncGrantRows();
      };
      project.addEventListener("change", applyCeiling);
      row.querySelector(".token-remove-grant").addEventListener("click", () => {
        row.remove();
        syncGrantRows();
      });
      rows.appendChild(row);
      applyCeiling();
    }

    function resetTokenForm() {
      addTokenForm.reset();
      customExpiry.hidden = true;
      rows.replaceChildren();
      addGrantRow();
    }

    addGrant.addEventListener("click", addGrantRow);
    addTokenForm.elements.name.addEventListener("input", clearTokenError);
    resetTokenForm();

    addTokenForm.addEventListener("submit", async (event) => {
      event.preventDefault();
      clearError();
      clearTokenError();
      hideTokenResult();
      const name = addTokenForm.elements.name.value.trim();
      if (!name) {
        showTokenError("Give the token a name, such as the machine or script that will use it.");
        return;
      }
      const lifetime =
        expires.value === "custom"
          ? addTokenForm.elements.custom_expires.value.trim()
          : expires.value;
      const grants = grantRows().map((row) => ({
        project: row.querySelector("[name=project]").value,
        role: row.querySelector("[name=role]").value,
        download: row.querySelector("[name=download]").value,
      }));
      try {
        const created = await send("POST", RIDAL.siteApiPath("tokens"), {
          name,
          expires: lifetime,
          grants,
        });
        byId("token-result-name").textContent = `"${created.info.name}"`;
        tokenSecret.textContent = created.token;
        tokenResult.hidden = false;
        resetTokenForm();
        await loadTokens();
        if (allTokensLoaded) await loadAllTokens();
      } catch (error) {
        showTokenError(error.message);
      }
    });
  }

  /* ---- New project -------------------------------------------------- */

  const newProjectForm = byId("new-project");
  if (newProjectForm) {
    const keyInput = newProjectForm.elements.key;
    const nameInput = newProjectForm.elements.name;
    const updateKeyPlaceholder = () => {
      keyInput.placeholder = RIDAL.slugify(nameInput.value) || "project-key";
    };
    nameInput.addEventListener("input", updateKeyPlaceholder);
    updateKeyPlaceholder();

    const dialog = byId("new-project-dialog");
    const problem = (message) => {
      const box = byId("new-project-error");
      RIDAL.setMessage(box, message);
      box.hidden = !message;
    };
    byId("new-project-open").addEventListener("click", () => {
      problem("");
      dialog.showModal();
      nameInput.focus();
    });
    byId("new-project-close").addEventListener("click", () => dialog.close());

    newProjectForm.addEventListener("submit", async (event) => {
      event.preventDefault();
      problem("");
      const status = byId("new-project-status");
      const name = nameInput.value.trim();
      const key = keyInput.value.trim() || RIDAL.slugify(name);
      if (!key) {
        problem(
          `No key could be derived from "${name}". Type one in the key box.`,
        );
        return;
      }
      status.textContent = "Creating…";
      try {
        await send("POST", RIDAL.siteApiPath("projects"), { key, name });
        // Reloaded rather than appended: the list is rendered from the
        // server's own view of the registry, and a fresh project has a
        // directory behind it that only the server knows about.
        window.location.reload();
      } catch (error) {
        problem(error.message);
        status.textContent = "";
      }
    });
  }

  /* ---- Projects ----------------------------------------------------- */

  function projectOf(element) {
    return element.closest("[data-project-key]");
  }

  /* Menu items close the menu they came from, the way a radargram's do:
   * app.js only closes a menu on an outside click or Escape. */
  function closeMenus() {
    for (const menu of document.querySelectorAll("details.ui-menu[open]")) {
      menu.open = false;
    }
  }

  /* Rename, archive and delete sit in the row's Edit menu, as a
   * radargram's do in the catalog. Rename opens a dialog rather than turning the title
   * into an input, so the shared menu stays a menu. */
  const renameDialog = byId("rename-project-dialog");
  const renameName = byId("rename-project-name");
  let renaming = null;

  for (const button of document.querySelectorAll("button.rename-project")) {
    button.addEventListener("click", () => {
      const card = projectOf(button);
      renaming = card;
      renameName.value = card.querySelector(".project-name").textContent.trim();
      byId("rename-project-key").textContent = card.dataset.projectKey;
      byId("rename-project-error").hidden = true;
      closeMenus();
      renameDialog.showModal();
      renameName.focus();
      renameName.select();
    });
  }

  if (renameDialog) {
    byId("rename-project-form").addEventListener("submit", async (event) => {
      event.preventDefault();
      if (!renaming) return;
      const key = renaming.dataset.projectKey;
      try {
        await send("PATCH", RIDAL.siteApiPath("projects", key), {
          name: renameName.value.trim(),
        });
        window.location.reload();
      } catch (error) {
        const box = byId("rename-project-error");
        RIDAL.setMessage(box, error.message);
        box.hidden = false;
      }
    });
  }

  if (byId("rename-project-close")) {
    byId("rename-project-close").addEventListener("click", () =>
      renameDialog.close(),
    );
  }

  for (const button of document.querySelectorAll("button.archive-project")) {
    button.addEventListener("click", async () => {
      clearError();
      const card = projectOf(button);
      const key = card.dataset.projectKey;
      const archived = button.dataset.archived === "true";
      closeMenus();
      const status = card.querySelector(".project-status");
      status.textContent = "Saving…";
      try {
        await send(
          "POST",
          RIDAL.siteApiPath("projects", key, archived ? "unarchive" : "archive"),
          {},
        );
        window.location.reload();
      } catch (error) {
        showError(error.message);
        status.textContent = "";
      }
    });
  }

  for (const button of document.querySelectorAll("button.delete-project")) {
    button.addEventListener("click", async () => {
      clearError();
      const card = projectOf(button);
      const key = card.dataset.projectKey;
      const name = card.querySelector(".project-name").textContent.trim();
      closeMenus();
      const confirmed = window.confirm(
        `Delete the project "${name}" and everything in it?\n\nThis removes ` +
          `the project directory, including its interpretations and cache. ` +
          `It cannot be undone. Unarchive it instead to keep working on it.`,
      );
      if (!confirmed) return;
      const status = card.querySelector(".project-status");
      status.textContent = "Deleting…";
      try {
        await send("DELETE", RIDAL.siteApiPath("projects", key), {});
        window.location.reload();
      } catch (error) {
        showError(error.message);
        status.textContent = "";
      }
    });
  }

  /* ---- Accounts ----------------------------------------------------- */

  const accountsTable = byId("accounts-table");
  const addAccountForm = byId("add-account");
  const accountError = byId("account-error");

  /* Account failures are shown beside the accounts section, not in the
   * top-of-page box a reader on this section would never look at. */
  const showAccountError = (message) => {
    if (!accountError) return;
    RIDAL.setMessage(accountError, message);
    accountError.hidden = false;
  };
  const clearAccountError = () => {
    if (!accountError) return;
    accountError.hidden = true;
    accountError.textContent = "";
  };
  if (addAccountForm) {
    addAccountForm.elements.name.addEventListener("input", clearAccountError);
  }

  function showInvite(name, result) {
    byId("invite-who").textContent = name;
    byId("invite-days").textContent = String(result.invite_ttl_days);
    // Built from this page's own origin rather than from anything the
    // server guessed: Ridal is normally behind a reverse proxy and has no
    // reliable idea what address the browser reached it on.
    byId("invite-link").textContent =
      window.location.origin + result.invite_path;
    byId("invite-result").hidden = false;
  }

  function accountRow(account, memberships) {
    const row = document.createElement("tr");
    const cell = (...content) => {
      const td = document.createElement("td");
      td.append(...content);
      row.append(td);
      return td;
    };
    cell(account.name);

    const belongs = cell();
    if (!memberships.length) {
      belongs.className = "ui-muted";
      belongs.textContent = account.server_admin ? "every project, as an administrator" : "none";
    }
    for (const membership of memberships) {
      const line = document.createElement("div");
      line.textContent = membershipText(membership);
      belongs.append(line);
    }

    /* Applies when it is changed rather than with a Save, asked first,
     * because server administration reaches every project. The last
     * administrator cannot be demoted: the server refuses, and the box is
     * put back. */
    const admin = document.createElement("input");
    admin.type = "checkbox";
    admin.checked = Boolean(account.server_admin);
    admin.autocomplete = "off";
    admin.setAttribute("aria-label", `${account.name} is a server administrator`);
    admin.addEventListener("change", () => changeAdmin(account.name, admin));
    // Granting needs an account that has already set a password; a revoke is
    // always allowed.
    if (!account.activated && !account.server_admin) {
      admin.disabled = true;
      admin.title =
        "They must set a password from the invite before they can be a server administrator.";
    }
    cell(admin);

    // Three states worth telling apart: never activated, active, and active
    // with a reset outstanding.
    cell(
      !account.activated
        ? account.invite_pending
          ? "invited, no password yet"
          : "no password and no invite"
        : account.invite_pending
          ? "active, reset link sent"
          : "active",
    );

    const actions = cell(
      rowAction(account.activated ? "Reset password" : "New invite link", () => reissue(account.name)),
      rowAction("Remove…", () => removeAccount(account.name), true),
    );
    actions.className = "row-actions";
    return row;
  }

  async function changeAdmin(name, box) {
    const grant = box.checked;
    const agreed = window.confirm(
      grant
        ? `Make ${name} a server administrator?\n\nThey can then make projects and accounts, ` +
            `and act as an administrator in every project.`
        : `Take server administration from ${name}?\n\nThey keep the role they have in each project.`,
    );
    if (!agreed) {
      box.checked = !grant;
      return;
    }
    clearAccountError();
    box.disabled = true;
    try {
      await send("PUT", RIDAL.siteApiPath("accounts", name), { server_admin: grant });
      await loadAccounts();
    } catch (error) {
      box.checked = !grant;
      box.disabled = false;
      showAccountError(error.message);
    }
  }

  async function loadAccounts() {
    if (!accountsTable) return;
    try {
      const [body, belonging] = await Promise.all([
        RIDAL.fetchJson(RIDAL.siteApiPath("accounts")),
        RIDAL.fetchJson(RIDAL.siteApiPath("site", "memberships")),
      ]);
      const of = new Map((belonging.accounts || []).map((a) => [a.name, a.memberships || []]));
      accountsTable
        .querySelector("tbody")
        .replaceChildren(
          ...(body.accounts || []).map((account) => accountRow(account, of.get(account.name) || [])),
        );
    } catch (error) {
      showError(`Could not load accounts: ${error.message}`);
    }
  }

  async function reissue(name) {
    clearError();
    clearAccountError();
    try {
      const result = await send(
        "POST",
        RIDAL.siteApiPath("accounts", name, "invite"),
        {},
      );
      showInvite(name, result);
      await loadAccounts();
    } catch (error) {
      showAccountError(error.message);
    }
  }

  async function removeAccount(name) {
    const confirmed = window.confirm(
      `Remove the account "${name}"?\n\nTheir interpretations are kept -- an ` +
        `account going away does not unmake the picks. Their memberships are ` +
        `left in place, so recreating the same name reconnects them.`,
    );
    if (!confirmed) return;
    clearError();
    clearAccountError();
    try {
      await send("DELETE", RIDAL.siteApiPath("accounts", name), {});
      await loadAccounts();
    } catch (error) {
      showAccountError(error.message);
    }
  }

  /* A role and download scope only mean something inside a project, so
   * they are greyed out until one is chosen rather than looking like they
   * still apply to an account with no membership. */
  function roleNeedsProject(form) {
    const { project, role, download } = form.elements;
    const sync = () => {
      role.disabled = download.disabled = !project.value;
    };
    project.addEventListener("change", sync);
    sync();
    return sync;
  }

  if (addAccountForm) {
    const projectSelect = addAccountForm.elements.project;
    const syncProject = roleNeedsProject(addAccountForm);

    addAccountForm.addEventListener("submit", async (event) => {
      event.preventDefault();
      clearError();
      clearAccountError();
      const name = addAccountForm.elements.name.value.trim();
      const project = projectSelect.value || null;
      try {
        const result = await send("POST", RIDAL.siteApiPath("accounts"), {
          name,
          project,
          role: project ? addAccountForm.elements.role.value : null,
          download: project ? addAccountForm.elements.download.value : null,
        });
        addAccountForm.reset();
        syncProject();
        showInvite(name, result);
        await loadAccounts();
      } catch (error) {
        showAccountError(error.message);
      }
    });
  }

  /* ---- Bulk account creation ---------------------------------------- *
   *
   * The same shape the project accounts page had before the site took over
   * (#214): invite links are the safe default, generated passwords are
   * offered for a workshop with the risk stated plainly. Both may name a
   * project, granted on redemption for an invite and directly for a
   * password.
   */

  const bulkForm = byId("bulk-account-form");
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
    /* Random names make the prefix irrelevant, so the field greys out
     * rather than looking like it still contributes to the batch. */
    const syncPrefixState = () => {
      prefixInput.disabled = randomNames.checked;
    };
    randomNames.addEventListener("change", () => {
      syncPrefixState();
      clearBulkWarning();
    });
    syncPrefixState();
    roleNeedsProject(bulkForm);

    const bulkBody = () => ({
      prefix: randomNames.checked ? "" : prefixInput.value.trim(),
      count: Number(bulkForm.elements.count.value),
      random_names: randomNames.checked,
      role: bulkForm.elements.role.value,
      download: bulkForm.elements.download.value,
      project: bulkForm.elements.project.value || null,
    });

    bulkForm.addEventListener("submit", async (event) => {
      event.preventDefault();
      clearBulkWarning();
      try {
        const result = await send(
          "POST",
          RIDAL.siteApiPath("accounts", "bulk", "invites"),
          bulkBody(),
        );
        RIDAL.bulkResult(byId("bulk-result"), result, "invites");
        await loadAccounts();
      } catch (error) {
        showBulkWarning(error.message);
      }
    });

    /* Acknowledging the risk is the fix the warning asks for, so ticking
     * the box takes the warning away rather than leaving it to be
     * dismissed some other way. */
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
          RIDAL.siteApiPath("accounts", "bulk", "passwords"),
          { ...bulkBody(), acknowledge_risk: true },
        );
        RIDAL.bulkResult(byId("bulk-result"), result, "passwords");
        await loadAccounts();
      } catch (error) {
        showBulkWarning(error.message);
      }
    });
  }

  /* ---- Server status and the processing queue (#282, #391) ---------- */

  /* Polled while it is shown and not otherwise: a tab left open in the
   * background would keep asking all day. */
  const serverStatus = byId("server-status");
  if (serverStatus) {
    const POLL_MS = 5000;
    const inView = () => document.visibilityState === "visible" && nav.shown === "server";

    /* "45 s", "12 min", "3 h 5 min". */
    const duration = (seconds) => {
      const s = Math.round(seconds);
      if (s < 60) return `${s} s`;
      const minutes = Math.round(s / 60);
      if (minutes < 60) return `${minutes} min`;
      const hours = Math.floor(minutes / 60);
      return minutes % 60 ? `${hours} h ${minutes % 60} min` : `${hours} h`;
    };
    const plural = (n, one, many) => `${n} ${n === 1 ? one : many}`;
    const RENDER_KINDS = {
      chunk: "Viewer image",
      overview: "Overview",
      figure: "Figure",
      trace: "Trace",
      level2: "Level 2 export",
    };

    function renderStatus(status) {
      const rows = [
        ["Up for", duration(status.uptime_seconds)],
        [
          "Rendering",
          `${status.render_in_use} of ${status.render_permits} workers busy` +
            (status.render_waiting ? `, ${status.render_waiting} waiting` : ""),
        ],
      ];
      /* What the busy workers are doing (#473), longest-running first: a
       * render stuck on one radargram shows here as the oldest entry, with
       * whatever waits behind it on the same radargram. */
      status.renders.forEach((render, i) => {
        rows.push([
          i === 0 ? "Running" : "",
          `${RENDER_KINDS[render.kind] || render.kind} of ` +
            `${render.project}/${render.target}, ${duration(render.seconds)}` +
            (render.waiting_for_radargram ? ", waiting for the radargram" : ""),
        ]);
      });
      rows.push(
        [
          "Render cache",
          `${status.cache_mb} of ${status.cache_budget_mb} MB, ` +
            plural(status.cache_entries, "image", "images") +
            (status.cache_hit_ratio == null
              ? ""
              : `; ${Math.round(status.cache_hit_ratio * 100)}% found in the last ${duration(status.interval_seconds)}`),
        ],
        [
          "Requests",
          `${status.requests} in the last ${duration(status.interval_seconds)}`,
        ],
        [
          "Processing",
          `${status.jobs_running} running, ${status.jobs_queued} queued; ` +
            `${status.processing_mb} of ${status.processing_budget_mb} MB`,
        ],
        [
          "Jobs ended",
          `${status.jobs.done} done, ${status.jobs.failed} failed, ` +
            `${status.jobs.timed_out} timed out, ${status.jobs.cancelled} cancelled ` +
            `in the last ${duration(status.interval_seconds)}`,
        ],
      );
      // Linux only: the server leaves them out elsewhere.
      if (status.rss_mb != null) {
        rows.push(["Memory", `${status.rss_mb} MB`]);
      }
      if (status.cpu_seconds != null) {
        rows.push(["CPU time", duration(status.cpu_seconds)]);
      }
      const nodes = [];
      for (const [term, value] of rows) {
        const dt = document.createElement("dt");
        dt.textContent = term;
        const dd = document.createElement("dd");
        dd.textContent = value;
        nodes.push(dt, dd);
      }
      serverStatus.replaceChildren(...nodes);
    }

    function renderLimits(limits) {
      byId("queue-limits").textContent =
        `At most ${plural(limits.jobs, "job", "jobs")} at once, ` +
        `${limits.memory_mb} MB between them, ` +
        `${plural(limits.threads_per_job, "thread", "threads")} each, ` +
        `stopped after ${duration(limits.timeout_seconds)}. ` +
        `Each person may have ${limits.max_queued_per_user} waiting or running, ` +
        `each project ${limits.max_queued_per_project}. ` +
        `Ended jobs are listed for ${duration(limits.keep_finished_seconds)}.`;
    }

    const OUTCOMES = {
      done: "done",
      failed: "failed",
      timed_out: "timed out",
      cancelled: "cancelled",
    };

    function jobCells(row, job) {
      const cell = (text, title) => {
        const td = document.createElement("td");
        td.textContent = text;
        if (title) td.title = title;
        row.appendChild(td);
        return td;
      };
      cell(job.radargram_id);
      cell(job.project);
      cell(job.owner);
      cell(job.priority === "draft" ? "draft" : "batch");
      return cell;
    }

    function queueRow(job) {
      const row = document.createElement("tr");
      const cell = jobCells(row, job);
      let state = job.state;
      if (job.state === "running") {
        if (job.writing) state = "running: writing the file";
        else if (job.step) state = `running: step ${job.step.index + 1} of ${job.step.of}`;
      }
      cell(state, job.step ? job.step.step : "");
      cell(
        job.state === "running"
          ? `running ${duration(job.ran_seconds)}, waited ${duration(job.waited_seconds)}`
          : `waiting ${duration(job.waited_seconds)}`,
      );
      const cancel = rowAction("Cancel…", () => cancelJob(job, cancel), true);
      const actions = cell("");
      actions.className = "row-actions";
      actions.append(cancel);
      return row;
    }

    function endedRow(job) {
      const row = document.createElement("tr");
      const cell = jobCells(row, job);
      cell(OUTCOMES[job.state] || job.state, job.message || "");
      cell(
        (job.ran_seconds == null ? "never started" : `ran ${duration(job.ran_seconds)}`) +
          `, ended ${duration(job.ended_seconds_ago)} ago`,
      );
      return row;
    }

    function fill(table, rows, columns, empty) {
      const body = byId(table).tBodies[0];
      if (rows.length) {
        body.replaceChildren(...rows);
        return;
      }
      const row = document.createElement("tr");
      const cell = document.createElement("td");
      cell.colSpan = columns;
      cell.className = "ui-muted";
      cell.textContent = empty;
      row.appendChild(cell);
      body.replaceChildren(row);
    }

    function renderQueue(queue) {
      renderLimits(queue.limits);
      const jobs = queue.jobs || [];
      // Running first, then queued, each oldest first as the server lists
      // them; ended most recent first.
      const live = [
        ...jobs.filter((job) => job.state === "running"),
        ...jobs.filter((job) => job.state === "queued"),
      ];
      const ended = jobs
        .filter((job) => job.ended_seconds_ago != null)
        .sort((a, b) => a.ended_seconds_ago - b.ended_seconds_ago);
      fill("queue-table", live.map(queueRow), 7, "Nothing is waiting or running.");
      fill("ended-table", ended.map(endedRow), 6, "No job has ended recently.");
    }

    async function cancelJob(job, button) {
      const what = `${job.owner}'s ${job.priority === "draft" ? "draft" : "batch item"} ` +
        `of ${job.radargram_id} in ${job.project}`;
      if (!confirm(`Cancel ${what}? ${job.state === "running" ? "It is stopped where it is." : "It will not start."}`)) {
        return;
      }
      clearError();
      button.disabled = true;
      try {
        const response = await fetch(RIDAL.siteApiPath("site", "processing", String(job.id)), {
          method: "DELETE",
        });
        if (!response.ok && response.status !== 404) {
          const parsed = await response.json().catch(() => null);
          throw new Error(parsed?.error?.message || RIDAL.upstreamMessage(response.status));
        }
        // A 404 means it ended meanwhile, which the refresh shows.
      } catch (error) {
        showError(`Could not cancel the job: ${error.message}`);
      }
      await refresh();
    }

    let timer = null;
    async function refresh() {
      try {
        const [status, queue] = await Promise.all([
          RIDAL.fetchJson(RIDAL.siteApiPath("site", "status")),
          RIDAL.fetchJson(RIDAL.siteApiPath("site", "processing")),
        ]);
        renderStatus(status);
        renderQueue(queue);
      } catch (error) {
        showError(`Could not read the server's status: ${error.message}`);
      }
    }

    function schedule() {
      clearTimeout(timer);
      timer = null;
      if (!inView()) return;
      timer = setTimeout(async () => {
        await refresh();
        schedule();
      }, POLL_MS);
    }

    watchServer = async () => {
      if (inView()) await refresh();
      schedule();
    };
    document.addEventListener("visibilitychange", watchServer);
  }

  /* ---- History ------------------------------------------------------ */

  async function loadHistory() {
    const box = byId("history-table");
    if (!box) return;
    try {
      const body = await RIDAL.fetchJson(RIDAL.siteApiPath("site", "audit"));
      box.replaceChildren(RIDAL.historyTable(body.entries || []));
    } catch (error) {
      // Showing the page again tries again.
      shownOnce.delete("history");
      box.replaceChildren();
      showError(`Could not load the history: ${error.message}`);
    }
  }

  loadTokens();
  loadAccounts();
  nav?.fromAddress();
})();
