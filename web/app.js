// backmystack web view: vanilla ES module, zero dependencies, offline capable.

const $ = (sel) => document.querySelector(sel);
const el = (tag, cls, text) => {
  const node = document.createElement(tag);
  if (cls) node.className = cls;
  if (text !== undefined) node.textContent = text;
  return node;
};

const state = {
  overview: null,
  schedules: { active: false, started: false, error: null, schedules: [] },
  scheduleApp: null,
  editingSchedule: null,
  restoreApp: null,
  configRestoreTarget: null,
  configRestoreExisting: false,
  configRestoreSnapshots: [],
  editingPlugin: null,
  activityRun: null,
  es: null,
  pollTimer: null,
  esCloseTimer: null,
  toastTimer: null,
};

// ---------- helpers ----------
async function api(path, options = {}) {
  const res = await fetch(path, options);
  const text = await res.text();
  let data;
  try {
    data = text ? JSON.parse(text) : {};
  } catch {
    data = { raw: text };
  }
  if (!res.ok) {
    const err = new Error(data.error || `HTTP ${res.status}`);
    err.exitCode = data.exit_code;
    throw err;
  }
  return data;
}

const postJson = (path, body) =>
  api(path, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(body || {}),
  });

function toast(message, kind = "ok") {
  const node = $("#toast");
  node.textContent = message;
  node.className = `toast ${kind}`;
  clearTimeout(state.toastTimer);
  state.toastTimer = setTimeout(() => node.classList.add("hidden"), 4500);
}

function relativeTime(iso) {
  if (!iso) return "never";
  const then = new Date(iso).getTime();
  if (Number.isNaN(then)) return iso;
  const secs = Math.max(0, Math.round((Date.now() - then) / 1000));
  if (secs < 45) return "just now";
  const mins = Math.round(secs / 60);
  if (mins < 60) return `${mins}m ago`;
  const hours = Math.round(mins / 60);
  if (hours < 24) return `${hours}h ago`;
  const days = Math.round(hours / 24);
  if (days < 30) return `${days}d ago`;
  return new Date(iso).toLocaleDateString();
}

function shortId(id) {
  if (!id) return "";
  return id.length > 16 ? `${id.slice(0, 8)}…${id.slice(-6)}` : id;
}

// ---------- theme ----------
// "system" (default) follows the OS/browser prefers-color-scheme, live.
const THEME_KEY = "bms-theme-mode";
const darkQuery = window.matchMedia ? window.matchMedia("(prefers-color-scheme: dark)") : null;
const THEME_CYCLE = { system: "dark", dark: "light", light: "system" };
const THEME_ICONS = { system: "🌓", dark: "🌙", light: "☀️" };

function currentThemeMode() {
  const stored = localStorage.getItem(THEME_KEY);
  return stored === "dark" || stored === "light" ? stored : "system";
}

function effectiveTheme(mode) {
  if (mode === "dark" || mode === "light") return mode;
  return darkQuery && darkQuery.matches ? "dark" : "light";
}

function updateThemeButton(mode) {
  const btn = $("#theme-toggle");
  if (!btn) return;
  const eff = effectiveTheme(mode);
  btn.textContent = THEME_ICONS[mode];
  if (mode === "system") {
    btn.title = `Theme: follow system (currently ${eff}), click to force dark`;
  } else {
    btn.title = `Theme: ${mode}, click to switch to ${mode === "dark" ? "light" : "system"}`;
  }
  btn.dataset.mode = mode;
}

function applyTheme(mode) {
  const root = document.documentElement;
  if (mode === "dark" || mode === "light") {
    root.dataset.theme = mode;
    localStorage.setItem(THEME_KEY, mode);
  } else {
    root.removeAttribute("data-theme");
    localStorage.removeItem(THEME_KEY);
  }
  updateThemeButton(mode);
}

function initTheme() {
  const mode = currentThemeMode();
  if (mode === "system") {
    document.documentElement.removeAttribute("data-theme");
  } else {
    document.documentElement.dataset.theme = mode;
  }
  updateThemeButton(mode);
  if (darkQuery) {
    const onChange = () => {
      if (currentThemeMode() === "system") updateThemeButton("system");
    };
    if (darkQuery.addEventListener) darkQuery.addEventListener("change", onChange);
    else if (darkQuery.addListener) darkQuery.addListener(onChange);
  }
}

// ---------- view routing ----------
const VIEWS = ["apps", "discover", "plugins", "settings"];

function viewFromHash() {
  const name = (location.hash || "#apps").replace(/^#\/?/, "");
  return VIEWS.includes(name) ? name : "apps";
}

function applyView(name) {
  const view = VIEWS.includes(name) ? name : "apps";
  for (const v of VIEWS) {
    $(`#view-${v}`).classList.toggle("hidden", v !== view);
  }
  document.querySelectorAll("#main-nav a").forEach((a) => {
    a.classList.toggle("active", a.dataset.view === view);
  });
  if (view === "settings") loadSettingsPage();
}

// ---------- modals ----------
function showModal(id) {
  $(`#${id}`).classList.remove("hidden");
}
function hideModal(id) {
  $(`#${id}`).classList.add("hidden");
}

// ---------- overview ----------
async function loadOverview() {
  try {
    const [overview, schedules] = await Promise.all([
      api("/api/v1/overview"),
      api("/api/v1/schedules").catch(() => state.schedules),
    ]);
    state.overview = overview;
    state.schedules = schedules;
    renderAll();
  } catch (e) {
    toast(`Failed to load overview: ${e.message}`, "err");
  }
}

function renderAll() {
  const ov = state.overview;
  if (!ov) return;
  $("#host-line").textContent = `host ${ov.host_id} · ${ov.apps.length} app${ov.apps.length === 1 ? "" : "s"}`;
  const target = (ov.targets || []).find((t) => t.default) || (ov.targets || [])[0];
  $("#target-pill").textContent = target ? `${target.name} · ${target.kind}` : "no target, open settings";
  renderApps(ov);
  renderDiscover(ov);
  renderPlugins(ov);
  renderRuns(ov);
  renderConfigBackupStatus();
  renderReloadStatus();
}

// ---------- apps ----------
function renderApps(ov) {
  const tbody = $("#apps-list");
  const emptyWrap = $("#apps-empty");
  $("#apps-count").textContent = ov.apps.length ? `(${ov.apps.length})` : "";
  tbody.innerHTML = "";
  emptyWrap.innerHTML = "";
  emptyWrap.classList.add("hidden");

  if (!ov.apps.length) {
    emptyWrap.classList.remove("hidden");
    const empty = el("div", "empty");
    empty.appendChild(el("strong", null, "No applications yet"));
    empty.appendChild(
      document.createTextNode("Click “+ Add app” to pick a plugin, or scan runtimes in Discover below.")
    );
    emptyWrap.appendChild(empty);
    return;
  }

  for (const app of ov.apps) {
    const tr = document.createElement("tr");

    // Application
    const tdApp = el("td", "col-app");
    tdApp.appendChild(el("div", "app-name-cell", app.app_id));
    if (app.has_restore) tdApp.appendChild(el("span", "badge ok", "restore cmd"));
    if (app.upgrade) {
      const badge = el("span", "badge warn", "upgrade needed");
      badge.title = app.upgrade.note;
      tdApp.appendChild(badge);
    }
    tr.appendChild(tdApp);

    // Plugin / Entity
    const tdPlugin = el("td", "col-plugin");
    tdPlugin.appendChild(el("div", "plugin-line", app.plugin_name || app.plugin));
    const pluginMeta = el("div", "meta", `plugin: ${app.plugin}`);
    if (app.using_fallback) pluginMeta.appendChild(el("span", "badge warn", "generic fallback"));
    tdPlugin.appendChild(pluginMeta);
    if (app.entity) {
      const line = el("div", "entity-line");
      line.appendChild(el("span", "badge", app.entity.runtime));
      line.appendChild(el("span", "meta", app.entity.name));
      tdPlugin.appendChild(line);
      if (app.entity.image) tdPlugin.appendChild(el("div", "meta", app.entity.image));
    } else {
      tdPlugin.appendChild(el("div", "meta", "manual paths"));
    }
    tr.appendChild(tdPlugin);

    // Paths
    const tdPaths = el("td", "col-paths");
    const paths = el("div", "paths-cell");
    const incRow = el("div", "chips");
    incRow.appendChild(el("span", "meta", "include"));
    for (const p of app.include_paths || []) incRow.appendChild(el("span", "chip", p));
    if (!(app.include_paths || []).length) incRow.appendChild(el("span", "meta", "hooks only"));
    paths.appendChild(incRow);
    if ((app.exclude_paths || []).length) {
      const excRow = el("div", "chips");
      excRow.appendChild(el("span", "meta", "exclude"));
      for (const p of app.exclude_paths) {
        const chip = el("span", "chip exclude", p);
        chip.title = "Excluded from backups (not captured)";
        excRow.appendChild(chip);
      }
      paths.appendChild(excRow);
    }
    if ((app.pre_backup || []).length) {
      const hookRow = el("div", "chips");
      hookRow.appendChild(el("span", "meta", "hooks"));
      for (const h of app.pre_backup) hookRow.appendChild(el("span", "chip hook", h));
      paths.appendChild(hookRow);
    }
    tdPaths.appendChild(paths);
    tr.appendChild(tdPaths);

    // Last backed up
    const tdLast = el("td", "col-last");
    const backup = el("div", "backup-cell");
    if (app.last_backup) {
      backup.appendChild(el("span", "badge ok", `backed up ${relativeTime(app.last_backup.timestamp)}`));
      if (app.last_backup.timestamp) {
        backup.appendChild(el("span", "meta", new Date(app.last_backup.timestamp).toLocaleString()));
      }
      backup.appendChild(
        el("span", "meta", `snapshot ${shortId(app.last_backup.snapshot_id)} · ${app.last_backup.backend}`)
      );
    } else {
      backup.appendChild(el("span", "badge warn", "never backed up"));
      backup.appendChild(el("span", "meta", "no snapshot on target"));
    }
    tdLast.appendChild(backup);
    tr.appendChild(tdLast);

    // Backup now
    const tdBackup = el("td", "col-action");
    const backupBtn = el("button", "primary", "Back up now");
    backupBtn.addEventListener("click", () => {
      startRun("backup.run", { apps: [app.app_id] }, `Backup · ${app.app_id}`);
    });
    tdBackup.appendChild(backupBtn);
    tr.appendChild(tdBackup);

    // Schedule icon
    const appSchedules = (state.schedules?.schedules || []).filter(
      (sc) => (sc.apps || []).includes(app.app_id) || (sc.apps || []).length === 0
    );
    const tdSchedule = el("td", "col-action");
    const schedBtn = el("button", "schedule-btn" + (appSchedules.length ? " has-schedule" : ""), "🕒");
    const enabledScheds = appSchedules.filter((sc) => sc.enabled);
    const nextSched = enabledScheds
      .map((sc) => sc.next_run)
      .filter(Boolean)
      .sort()[0];
    schedBtn.title = appSchedules.length
      ? `Schedule (${enabledScheds.length} active${nextSched ? `, next ${relativeTime(nextSched)}` : ""})`
      : "Add a schedule for this app";
    if (appSchedules.length) {
      schedBtn.appendChild(el("span", "schedule-dot", String(appSchedules.length)));
    }
    schedBtn.addEventListener("click", () => openScheduleModal(app));
    tdSchedule.appendChild(schedBtn);
    tr.appendChild(tdSchedule);

    // Restore / preview
    const tdRestore = el("td", "col-action");
    const actions = el("div", "action-stack");
    const previewBtn = el("button", null, "Preview");
    previewBtn.title = "Dry-run preview of this app's backup";
    previewBtn.addEventListener("click", () => {
      showSync("backup.run", { apps: [app.app_id], dry_run: true }, `Preview backup · ${app.app_id}`);
    });
    const restoreBtn = el("button", null, "Restore…");
    restoreBtn.addEventListener("click", () => openRestore(app));
    actions.appendChild(previewBtn);
    actions.appendChild(restoreBtn);
    tdRestore.appendChild(actions);
    tr.appendChild(tdRestore);

    // Expander menu column
    const tdMenu = el("td", "col-menu");
    const expandBtn = el("button", "menu-btn", "⋯");
    expandBtn.title = "More actions";
    expandBtn.setAttribute("aria-label", "More actions");
    tdMenu.appendChild(expandBtn);
    tr.appendChild(tdMenu);

    // Expandable row: app details + remove (sends entity back to Discover)
    const expandRow = document.createElement("tr");
    expandRow.className = "expand-row hidden";
    const expandTd = document.createElement("td");
    expandTd.colSpan = 8;
    const expandInner = el("div", "expand-inner");
    const info = el("div", "expand-info");
    info.appendChild(el("span", null, `plugin ${app.plugin}${app.plugin_version ? ` v${app.plugin_version}` : ""}`));
    if (app.entity) {
      info.appendChild(el("span", null, `entity ${app.entity.runtime}:${app.entity.name} (${app.entity.id})`));
    }
    if (app.has_restore && app.restore_command) {
      info.appendChild(
        el("span", null, `restore cmd (${app.restore_context || "hook"}): ${app.restore_command.join(" ")}`)
      );
    }
    if (app.upgrade) {
      info.appendChild(el("span", null, `plugin v${app.upgrade.from_version} -> v${app.upgrade.to_version}: ${app.upgrade.note}`));
    }
    expandInner.appendChild(info);
    const expandActions = el("div", "row");
    if (app.upgrade) {
      const acceptBtn = el("button", "primary", `Accept v${app.upgrade.to_version}`);
      acceptBtn.title = "Confirm the breaking plugin upgrade for this app";
      acceptBtn.addEventListener("click", async () => {
        try {
          await postJson("/api/v1/apps/accept-upgrade", {
            app_id: app.app_id,
            version: app.upgrade.to_version,
            plugin: app.plugin,
          });
          toast(`Accepted plugin v${app.upgrade.to_version} for ${app.app_id}`);
          await loadOverview();
        } catch (e) {
          toast(`Accept failed: ${e.message}`, "err");
        }
      });
      expandActions.appendChild(acceptBtn);
    }
    const editBtn = el("button", null, "Edit app");
    editBtn.title = "Edit plugin pin, entity and include/exclude overrides in config.yaml";
    editBtn.addEventListener("click", () => {
      expandRow.classList.add("hidden");
      openEditApp(app);
    });
    expandActions.appendChild(editBtn);
    const removeBtn = el("button", "danger", "Remove app → Discover");
    removeBtn.title = "Remove this app from config so its entity shows up in Discover again";
    removeBtn.addEventListener("click", () => removeApp(app));
    expandActions.appendChild(removeBtn);
    expandInner.appendChild(expandActions);
    expandTd.appendChild(expandInner);
    expandRow.appendChild(expandTd);

    expandBtn.addEventListener("click", () => expandRow.classList.toggle("hidden"));

    tbody.appendChild(tr);
    tbody.appendChild(expandRow);
  }
}

async function removeApp(app) {
  try {
    const res = await postJson("/api/v1/apps/remove", {
      app_id: app.app_id,
      plugin: app.plugin,
      entity: app.entity ? app.entity.name : "",
    });
    if (res.disabled_entity) {
      toast(`Removed '${app.app_id}': entity '${res.disabled_entity}' now shows up in Discover.`);
    } else {
      toast(`Removed '${app.app_id}' from config.`);
    }
    await loadOverview();
  } catch (e) {
    toast(`Remove failed: ${e.message}`, "err");
  }
}

// ---------- add app ----------
function sanitizeSlug(value) {
  return (value || "")
    .toLowerCase()
    .replace(/[^a-z0-9_-]+/g, "-")
    .replace(/^-+|-+$/g, "");
}

function showAddStep(step) {
  for (const id of ["add-step-plugin", "add-step-config", "add-step-newplugin"]) {
    $(`#${id}`).classList.toggle("hidden", id !== step);
  }
}

function openAddApp() {
  state.addPluginId = null;
  state.addEditingAppId = null;
  $("#add-app-title").textContent = "Add application";
  $("#add-app-status").textContent = "";
  $("#add-plugin-status").textContent = "";
  renderAddPicker();
  showAddStep("add-step-plugin");
  showModal("modal-add-app");
}

function openEditApp(app) {
  state.addPluginId = app.plugin;
  state.addEditingAppId = app.app_id;
  $("#add-app-status").textContent = "";
  $("#add-plugin-status").textContent = "";
  $("#add-app-title").textContent = `Edit application · ${app.app_id}`;
  const ov = app.override || {};
  showAddAppConfig(app.plugin, app.app_id, {
    editing: true,
    entity: app.entity ? app.entity.name : ov.entity || "",
    includeText: (ov.include_paths || []).join("\n"),
    excludeText: (ov.exclude_paths || []).join("\n"),
  });
  showModal("modal-add-app");
}

function currentAddForm() {
  const appIdInput = $("#add-app-id");
  return {
    entity: $("#add-app-entity").value || "",
    includeText: $("#add-app-include").value,
    excludeText: $("#add-app-exclude").value,
    appId: appIdInput.readOnly ? appIdInput.value : undefined,
  };
}

function renderAddPicker() {
  const grid = $("#add-plugin-picker");
  grid.innerHTML = "";
  const plugins = state.overview?.plugins || [];
  for (const p of plugins) {
    const card = el("div", "pick-card");
    card.appendChild(el("div", "pick-name", p.name || p.id));
    card.appendChild(el("div", "pick-id", p.id + (p.version ? ` · v${p.version}` : "")));
    if (p.description) card.appendChild(el("div", "pick-desc", p.description));
    const badges = el("div", "row");
    if (p.has_restore) badges.appendChild(el("span", "badge ok", "restore"));
    badges.appendChild(el("span", "badge", p.builtin ? "built-in" : "repo"));
    card.appendChild(badges);
    card.addEventListener("click", () => {
      if (state.addEditingAppId) {
        const current = currentAddForm();
        showAddAppConfig(p.id, state.addEditingAppId, {
          editing: true,
          ...current,
        });
      } else {
        showAddAppConfig(p.id);
      }
    });
    grid.appendChild(card);
  }
  const custom = el("div", "pick-card custom");
  custom.appendChild(el("div", "pick-name", "+ Custom new plugin"));
  custom.appendChild(
    el("div", "pick-desc", "Write a new plugin.yaml into the plugins directory, then configure an app.")
  );
  custom.addEventListener("click", openAddCustomPlugin);
  grid.appendChild(custom);
}

function showAddAppConfig(pluginId, presetAppId, opts = {}) {
  const ov = state.overview;
  const plugin = (ov?.plugins || []).find((p) => p.id === pluginId);
  if (!plugin) {
    toast(`Plugin '${pluginId}' not found`, "err");
    return;
  }
  const editing = !!opts.editing || !!state.addEditingAppId;
  state.addPluginId = pluginId;
  state.addEditingAppId = editing ? presetAppId || state.addEditingAppId : null;
  $("#add-config-plugin").textContent = plugin.name ? `${plugin.name} (${plugin.id})` : plugin.id;
  $("#add-app-title").textContent = editing
    ? `Edit application · ${state.addEditingAppId}`
    : "Add application";

  const appIdInput = $("#add-app-id");
  appIdInput.value =
    presetAppId || (editing ? state.addEditingAppId : "") || sanitizeSlug(plugin.id);
  appIdInput.readOnly = editing;
  $("#add-app-save").textContent = editing ? "Save changes" : "Add app to config";

  const select = $("#add-app-entity");
  select.innerHTML = "";
  const noneOpt = el("option", null, "None (manual host paths)");
  noneOpt.value = "";
  select.appendChild(noneOpt);
  for (const e of ov.entities || []) {
    const opt = el("option", null, `${e.runtime} · ${e.name}${e.image ? ` (${e.image})` : ""}`);
    opt.value = e.name;
    select.appendChild(opt);
  }
  if (opts.entity) {
    select.value = opts.entity;
    if (select.value !== opts.entity) {
      const opt = el("option", null, `${opts.entity} (not discovered)`);
      opt.value = opts.entity;
      select.appendChild(opt);
      select.value = opts.entity;
    }
  }

  const includeInput = $("#add-app-include");
  const excludeInput = $("#add-app-exclude");
  const hint = $("#add-app-paths-hint");
  const pluginIncludes = (plugin.include_paths || []).filter((p) => p !== "*");
  const pluginExcludes = plugin.exclude_paths || [];

  // Empty means "inherit plugin defaults / auto-map mounts"; only explicit
  // values are stored as per-app overrides in config.yaml.
  includeInput.value = opts.includeText || "";
  excludeInput.value = opts.excludeText || "";

  const updateHint = () => {
    includeInput.placeholder = pluginIncludes.length
      ? `inherit plugin defaults (${pluginIncludes.join(", ")}) or auto-map mounts`
      : "inherit plugin defaults or enter host paths";
    excludeInput.placeholder = pluginExcludes.length
      ? `inherit plugin defaults (${pluginExcludes.join(", ")})`
      : "optional extra host exclude paths";
    hint.textContent =
      "Leave empty to inherit plugin defaults and discovery mount mapping. Enter paths only to override for this app (saved in config.yaml).";
  };
  select.onchange = updateHint;
  updateHint();
  $("#add-app-status").textContent = "";
  showAddStep("add-step-config");
}

function linesOf(textarea) {
  return textarea.value
    .split("\n")
    .map((l) => l.trim())
    .filter(Boolean);
}

async function saveAddApp() {
  const status = $("#add-app-status");
  const appId = $("#add-app-id").value.trim();
  if (!/^[a-z0-9_-]+$/.test(appId)) {
    status.textContent = "App id must be a lowercase slug (a-z, 0-9, -, _).";
    return;
  }
  const payload = {
    app_id: appId,
    plugin: state.addPluginId,
    entity: $("#add-app-entity").value || "",
    include_paths: linesOf($("#add-app-include")),
    exclude_paths: linesOf($("#add-app-exclude")),
  };
  status.textContent = "saving…";
  try {
    const res = await postJson("/api/v1/apps/pin", payload);
    const verb = state.addEditingAppId ? "Updated" : "Added";
    toast(`${verb} '${res.app_id}' with plugin '${res.plugin}' → ${res.saved}`);
    hideModal("modal-add-app");
    await loadOverview();
  } catch (e) {
    status.textContent = `error: ${e.message}`;
  }
}

function openAddCustomPlugin() {
  $("#add-plugin-id").value = "";
  $("#add-plugin-yaml").value = NEW_PLUGIN_TEMPLATE;
  $("#add-plugin-status").textContent = "";
  showAddStep("add-step-newplugin");
}

async function createCustomPlugin() {
  const id = $("#add-plugin-id").value.trim();
  const yaml = $("#add-plugin-yaml").value;
  const status = $("#add-plugin-status");
  if (!/^[a-z0-9_-]+$/.test(id)) {
    status.textContent = "Plugin id must be a lowercase slug (a-z, 0-9, -, _).";
    return;
  }
  const match = yaml.match(/^id:\s*['"]?([^'"\s#]+)/m);
  if (match && match[1] !== id) {
    status.textContent = `Manifest id '${match[1]}' must match plugin id '${id}'.`;
    return;
  }
  status.textContent = "saving…";
  try {
    const res = await api(`/api/v1/plugins/${encodeURIComponent(id)}`, {
      method: "PUT",
      headers: { "content-type": "text/plain" },
      body: yaml,
    });
    toast(`Saved ${res.saved}`);
    await loadOverview();
    if (state.addEditingAppId) {
      const current = currentAddForm();
      showAddAppConfig(id, state.addEditingAppId, { editing: true, ...current });
    } else {
      showAddAppConfig(id);
    }
  } catch (e) {
    status.textContent = `error: ${e.message}`;
  }
}

// ---------- schedule modal ----------
async function fetchSchedules() {
  try {
    state.schedules = await api("/api/v1/schedules");
  } catch {
    /* keep previous */
  }
  return state.schedules;
}

async function openScheduleModal(app) {
  state.scheduleApp = app.app_id;
  state.editingSchedule = null;
  $("#schedule-app-name").textContent = `· ${app.app_id}`;
  resetScheduleForm(app.app_id);
  await fetchSchedules();
  renderScheduleModal();
  showModal("modal-schedule");
}

function schedulePresets() {
  return Array.from($("#schedule-preset").options).map((o) => o.value);
}

function resetScheduleForm(appId) {
  state.editingSchedule = null;
  const nameInput = $("#schedule-name");
  nameInput.readOnly = false;
  nameInput.value = appId ? `${appId}-nightly` : "";
  $("#schedule-preset").value = "30 2 * * *";
  $("#schedule-cron").value = "30 2 * * *";
  $("#schedule-enabled").checked = true;
  $("#schedule-catchup").checked = true;
  $("#schedule-dryrun").checked = false;
  const sel = $("#schedule-target");
  sel.innerHTML = "";
  const defOpt = el("option", null, "Default target");
  defOpt.value = "";
  sel.appendChild(defOpt);
  for (const t of state.overview?.targets || []) {
    const opt = el("option", null, `${t.name} (${t.kind})` + (t.default ? " · default" : ""));
    opt.value = t.name;
    sel.appendChild(opt);
  }
  $("#schedule-form-title").textContent = "Add schedule";
  $("#schedule-reset").classList.add("hidden");
  $("#schedule-form-status").textContent = "";
  $("#schedule-save").textContent = "Save schedule";
}

function renderScheduleModal() {
  const appId = state.scheduleApp;
  const snap = state.schedules || { active: false, schedules: [] };
  const status = $("#schedule-status");
  if (snap.active) {
    status.className = "sched-status";
    status.textContent = "Scheduler active: schedules fire while this bms serve process is running.";
  } else if (snap.started && !snap.active) {
    status.className = "sched-status err";
    status.textContent = `Scheduler inactive: ${snap.error || "another bms serve holds the leader lock"}`;
  } else {
    status.className = "sched-status err";
    status.textContent = "Scheduler not running (bms serve starts it automatically).";
  }

  const list = $("#schedule-list");
  list.innerHTML = "";
  const relevant = (snap.schedules || []).filter(
    (sc) => (sc.apps || []).length === 0 || (sc.apps || []).includes(appId)
  );
  if (!relevant.length) {
    const empty = el("div", "empty", "No schedules for this app yet. Create one below.");
    list.appendChild(empty);
  }
  for (const sc of relevant) {
    const row = el("div", "schedule-row");
    const top = el("div", "top");
    const isGlobal = (sc.apps || []).length === 0;
    top.appendChild(el("strong", null, sc.name));
    top.appendChild(el("span", `badge ${sc.enabled ? "ok" : ""}`, sc.enabled ? "enabled" : "disabled"));
    if (isGlobal) top.appendChild(el("span", "badge", "all apps"));
    if (sc.dry_run) top.appendChild(el("span", "badge warn", "dry run"));
    top.appendChild(el("code", null, sc.cron));
    row.appendChild(top);
    if (sc.description) row.appendChild(el("div", "meta", sc.description));
    const info = el("div", "meta");
    const bits = [];
    if (sc.target) bits.push(`target ${sc.target}`);
    bits.push(sc.enabled && sc.next_run ? `next run ${relativeTime(sc.next_run)} (${new Date(sc.next_run).toLocaleString()})` : "not scheduled");
    if (sc.last_fired_at) bits.push(`last fired ${relativeTime(sc.last_fired_at)}`);
    if (sc.skipped_missed) bits.push(`${sc.skipped_missed} missed skipped`);
    if (sc.error) bits.push(`error: ${sc.error}`);
    info.textContent = bits.join(" · ");
    row.appendChild(info);

    const lastLine = el("div", "meta");
    if (sc.last_run) {
      lastLine.appendChild(el("span", `badge ${sc.last_run.status}`, sc.last_run.status));
      lastLine.appendChild(
        document.createTextNode(` run ${shortId(sc.last_run.run_id)}${sc.last_run.error ? ` · ${sc.last_run.error}` : ""} `)
      );
      const viewBtn = el("button", null, "View log");
      viewBtn.addEventListener("click", () => {
        hideModal("modal-schedule");
        openActivity(sc.last_run.run_id, `Schedule · ${sc.name}`);
      });
      lastLine.appendChild(viewBtn);
      row.appendChild(lastLine);
    }

    const actions = el("div", "actions");
    const toggleBtn = el("button", null, sc.enabled ? "Disable" : "Enable");
    toggleBtn.addEventListener("click", async () => {
      try {
        state.schedules = await postJson(
          `/api/v1/schedules/${encodeURIComponent(sc.name)}/toggle`,
          { enabled: !sc.enabled }
        );
        renderScheduleModal();
        loadOverview();
      } catch (e) {
        toast(`Toggle failed: ${e.message}`, "err");
      }
    });
    const editBtn = el("button", null, "Edit");
    editBtn.addEventListener("click", () => {
      state.editingSchedule = sc.name;
      const nameInput = $("#schedule-name");
      nameInput.value = sc.name;
      nameInput.readOnly = true;
      $("#schedule-cron").value = sc.cron;
      $("#schedule-preset").value = schedulePresets().includes(sc.cron) ? sc.cron : "custom";
      $("#schedule-target").value = sc.target || "";
      $("#schedule-enabled").checked = sc.enabled;
      $("#schedule-catchup").checked = sc.catch_up;
      $("#schedule-dryrun").checked = sc.dry_run;
      $("#schedule-form-title").textContent = `Edit schedule · ${sc.name}`;
      $("#schedule-reset").classList.remove("hidden");
      $("#schedule-save").textContent = "Update schedule";
      $("#schedule-form-status").textContent = isGlobal
        ? "This schedule currently applies to all apps; saving will scope it to this app."
        : "";
    });
    const runBtn = el("button", "primary", "Run now");
    runBtn.addEventListener("click", () => {
      hideModal("modal-schedule");
      startRun(
        "backup.run",
        {
          apps: (sc.apps || []).length ? sc.apps : [appId],
          target: sc.target || null,
          dry_run: sc.dry_run,
        },
        `Schedule · ${sc.name}`
      );
    });
    const delBtn = el("button", "danger", "Delete");
    delBtn.addEventListener("click", async () => {
      try {
        state.schedules = await api(`/api/v1/schedules/${encodeURIComponent(sc.name)}`, {
          method: "DELETE",
        });
        if (state.editingSchedule === sc.name) resetScheduleForm(appId);
        toast(`Deleted schedule '${sc.name}'`);
        renderScheduleModal();
        loadOverview();
      } catch (e) {
        toast(`Delete failed: ${e.message}`, "err");
      }
    });
    actions.appendChild(toggleBtn);
    actions.appendChild(editBtn);
    actions.appendChild(runBtn);
    actions.appendChild(delBtn);
    row.appendChild(actions);
    list.appendChild(row);
  }
}

async function saveSchedule() {
  const appId = state.scheduleApp;
  const status = $("#schedule-form-status");
  const name = $("#schedule-name").value.trim();
  if (!/^[a-z0-9_-]+$/.test(name)) {
    status.textContent = "Schedule name must be a lowercase slug (a-z, 0-9, -, _).";
    return;
  }
  const cron = $("#schedule-cron").value.trim();
  const payload = {
    cron,
    apps: [appId],
    target: $("#schedule-target").value || null,
    dry_run: $("#schedule-dryrun").checked,
    enabled: $("#schedule-enabled").checked,
    catch_up: $("#schedule-catchup").checked,
  };
  status.textContent = "saving…";
  try {
    state.schedules = await api(`/api/v1/schedules/${encodeURIComponent(name)}`, {
      method: "PUT",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(payload),
    });
    toast(`Saved schedule '${name}' for ${appId}`);
    resetScheduleForm(appId);
    renderScheduleModal();
    loadOverview();
  } catch (e) {
    status.textContent = `error: ${e.message}`;
  }
}

// ---------- discover ----------
function renderDiscover(ov) {
  const entitiesWrap = $("#entities");
  const unmappedWrap = $("#unmapped");
  entitiesWrap.innerHTML = "";
  unmappedWrap.innerHTML = "";

  const entities = ov.entities || [];
  if (entities.length) {
    entitiesWrap.appendChild(el("div", "subhead", `Discovered entities (${entities.length})`));
    for (const e of entities) {
      const row = el("div", "entity-row");
      row.appendChild(el("span", "badge", e.runtime));
      const grow = el("div", "grow");
      grow.appendChild(el("strong", null, e.name));
      grow.appendChild(el("div", "meta", `${e.image || e.id} · ${(e.mounts || []).length} mount(s)`));
      row.appendChild(grow);
      entitiesWrap.appendChild(row);
    }
  }

  const unmapped = ov.unmapped || [];
  if (unmapped.length) {
    unmappedWrap.appendChild(el("div", "subhead", `Unmapped (${unmapped.length})`));
    const pluginOptions = (ov.plugins || []).map((p) => p.id);
    for (const w of unmapped) {
      const row = el("div", "unmapped-row");
      const head = el("div", "row");
      head.appendChild(el("span", "badge warn", w.runtime));
      head.appendChild(el("strong", null, w.entity));
      row.appendChild(head);
      row.appendChild(el("div", "meta", w.message));
      const controls = el("div", "controls");
      const appInput = el("input");
      appInput.placeholder = "app id";
      appInput.value = (w.entity || "app").toLowerCase().replace(/[^a-z0-9_-]/g, "-");
      const select = el("select");
      for (const id of pluginOptions) {
        const opt = el("option");
        opt.value = id;
        opt.textContent = id;
        select.appendChild(opt);
      }
      const saveBtn = el("button", "primary", "Add to config");
      saveBtn.addEventListener("click", async () => {
        saveBtn.disabled = true;
        try {
          await postJson("/api/v1/apps/pin", {
            app_id: appInput.value.trim(),
            plugin: select.value,
            entity: w.entity,
          });
          toast(`Pinned '${appInput.value.trim()}' to plugin '${select.value}'`);
          await loadOverview();
        } catch (e) {
          toast(`Pin failed: ${e.message}`, "err");
          saveBtn.disabled = false;
        }
      });
      controls.appendChild(appInput);
      controls.appendChild(select);
      controls.appendChild(saveBtn);
      row.appendChild(controls);
      unmappedWrap.appendChild(row);
    }
  }

  if (!entities.length && !unmapped.length) {
    const empty = el("div", "empty");
    empty.appendChild(el("strong", null, "No runtime entities discovered"));
    empty.appendChild(
      document.createTextNode(
        "No Docker/Podman sockets, Proxmox tools or AppStore directories were found. Apps defined manually in config still appear above."
      )
    );
    entitiesWrap.appendChild(empty);
  }
}

async function runDiscover() {
  const btn = $("#discover-btn");
  btn.disabled = true;
  btn.textContent = "Scanning…";
  try {
    const res = await postJson("/api/v1/actions/discover.scan", {});
    toast(`Scanned: ${res.entities.length} entities, ${res.apps.length} apps, ${res.unmapped.length} unmapped`);
    await loadOverview();
  } catch (e) {
    toast(`Discover failed: ${e.message}`, "err");
  } finally {
    btn.disabled = false;
    btn.textContent = "Scan runtimes";
  }
}

// ---------- plugins ----------
const NEW_PLUGIN_TEMPLATE = `api_version: v1
id: myapp
name: My App
version: 1.0.0
description: ""
matchers:
  images:
    - myapp
  container_names:
    - myapp
include_paths:
  - /var/lib/myapp
exclude_paths: []
hooks:
  pre_backup: []
  post_backup: []
  pre_restore: []
  post_restore: []
`;

function renderPlugins(ov) {
  const list = $("#plugins-list");
  list.innerHTML = "";
  $("#plugins-dir").textContent = ov.repo_plugins_dir ? `${ov.repo_plugins_dir}/` : "plugins/";
  if (!(ov.plugins || []).length) {
    list.appendChild(el("div", "empty", "No plugins loaded."));
    return;
  }
  for (const p of ov.plugins) {
    const row = el("div", "plugin-row");
    const grow = el("div", "grow");
    const title = el("div", "row");
    title.appendChild(el("strong", null, p.name || p.id));
    title.appendChild(el("span", "meta", `id: ${p.id}${p.version ? ` · v${p.version}` : ""}`));
    grow.appendChild(title);
    if (p.description) grow.appendChild(el("div", "meta", p.description));
    row.appendChild(grow);
    if (p.has_restore) row.appendChild(el("span", "badge ok", "restore"));
    row.appendChild(el("span", "badge", p.builtin ? "built-in" : "repo"));
    row.addEventListener("click", () => openPluginModal(p.id));
    list.appendChild(row);
  }
}

function openPluginModal(id) {
  state.editingPlugin = id || null;
  const modal = $("#modal-plugin");
  const idInput = $("#plugin-id");
  const yaml = $("#plugin-yaml");
  $("#plugin-status").textContent = "";
  if (id) {
    $("#plugin-modal-title").textContent = `Edit plugin · ${id}`;
    idInput.value = id;
    idInput.readOnly = true;
    yaml.value = "# loading…";
    showModal("modal-plugin");
    api(`/api/v1/plugins/${encodeURIComponent(id)}`)
      .then((data) => {
        yaml.value = data.yaml;
        $("#plugin-status").textContent = `source: ${data.source || "built-in"} → saves to ${data.path}`;
      })
      .catch((e) => {
        yaml.value = "";
        $("#plugin-status").textContent = `load failed: ${e.message}`;
      });
  } else {
    $("#plugin-modal-title").textContent = "Add plugin";
    idInput.value = "";
    idInput.readOnly = false;
    yaml.value = NEW_PLUGIN_TEMPLATE;
    showModal("modal-plugin");
  }
}

async function savePlugin() {
  const id = $("#plugin-id").value.trim();
  const yaml = $("#plugin-yaml").value;
  const status = $("#plugin-status");
  if (!/^[a-z0-9_-]+$/.test(id)) {
    status.textContent = "Plugin id must be a lowercase slug (a-z, 0-9, -, _).";
    return;
  }
  const match = yaml.match(/^id:\s*['"]?([^'"\s#]+)/m);
  if (match && match[1] !== id) {
    status.textContent = `Manifest id '${match[1]}' must match plugin id '${id}'.`;
    return;
  }
  status.textContent = "saving…";
  try {
    const res = await api(`/api/v1/plugins/${encodeURIComponent(id)}`, {
      method: "PUT",
      headers: { "content-type": "text/plain" },
      body: yaml,
    });
    const warn = res.warnings && res.warnings.length ? ` (warnings: ${res.warnings.join("; ")})` : "";
    toast(`Saved ${res.saved}${warn}`);
    hideModal("modal-plugin");
    await loadOverview();
  } catch (e) {
    status.textContent = `error: ${e.message}`;
  }
}

// ---------- runs ----------
function renderRuns(ov) {
  const list = $("#runs-list");
  list.innerHTML = "";
  const runs = ov.runs || [];
  if (!runs.length) {
    list.appendChild(el("div", "empty", "No runs yet. Back up an app to see activity here."));
    return;
  }
  for (const run of runs) {
    const row = el("div", "run-row");
    row.appendChild(el("strong", null, run.action));
    row.appendChild(el("span", `badge ${run.status}`, run.status));
    const grow = el("div", "grow meta", run.error ? run.error : `${run.started_at}${run.exit_code !== null ? ` · exit ${run.exit_code}` : ""}`);
    row.appendChild(grow);
    row.appendChild(el("span", "meta", shortId(run.run_id)));
    row.addEventListener("click", () => openActivity(run.run_id, `Run · ${run.action}`));
    list.appendChild(row);
  }
}

// ---------- activity drawer ----------
function setActivityStatus(status) {
  const badge = $("#activity-status");
  badge.textContent = status;
  badge.className = `badge ${status}`;
}

function appendEvent(e) {
  const log = $("#activity-log");
  const line = el("div", e.level || "info", `[${e.ts ? e.ts.slice(11, 19) : ""}] ${e.kind}: ${e.message}`);
  log.appendChild(line);
  log.scrollTop = log.scrollHeight;
}

function appendPlainLine(text, cls = "info") {
  const log = $("#activity-log");
  const line = el("div", cls, text);
  log.appendChild(line);
  log.scrollTop = log.scrollHeight;
}

function stopActivityStream() {
  if (state.es) {
    state.es.close();
    state.es = null;
  }
  if (state.pollTimer) {
    clearTimeout(state.pollTimer);
    state.pollTimer = null;
  }
  if (state.esCloseTimer) {
    clearTimeout(state.esCloseTimer);
    state.esCloseTimer = null;
  }
}

function openActivity(runId, title) {
  stopActivityStream();
  state.activityRun = runId;
  $("#activity").classList.remove("hidden");
  $("#activity-title").textContent = title || "Activity";
  $("#activity-run-id").textContent = runId;
  $("#activity-log").innerHTML = "";
  setActivityStatus("running");
  $("#activity-abort").disabled = false;

  const es = new EventSource(`/api/v1/runs/${runId}/events`);
  state.es = es;
  es.addEventListener("run-event", (ev) => {
    try {
      appendEvent(JSON.parse(ev.data));
    } catch {
      /* ignore malformed */
    }
  });

  const poll = async () => {
    try {
      const detail = await api(`/api/v1/runs/${runId}`);
      const meta = detail.meta;
      setActivityStatus(meta.status);
      if (meta.status !== "running") {
        $("#activity-abort").disabled = true;
        if (meta.error) appendPlainLine(`error: ${meta.error}`, "error");
        if (state.activityRun === runId) loadOverview();
        clearTimeout(state.esCloseTimer);
        state.esCloseTimer = setTimeout(() => {
          if (state.activityRun === runId && state.es === es) {
            es.close();
            state.es = null;
          }
        }, 1800);
        return;
      }
    } catch {
      /* keep polling */
    }
    if (state.activityRun === runId) {
      state.pollTimer = setTimeout(poll, 700);
    }
  };
  poll();
}

async function startRun(actionId, params, title) {
  try {
    const res = await postJson(`/api/v1/actions/${actionId}?async=1`, params);
    openActivity(res.run_id, title);
  } catch (e) {
    toast(`${title} failed: ${e.message}`, "err");
  }
}

async function showSync(actionId, params, title) {
  stopActivityStream();
  state.activityRun = null;
  $("#activity").classList.remove("hidden");
  $("#activity-title").textContent = title;
  $("#activity-run-id").textContent = "";
  $("#activity-log").innerHTML = "";
  setActivityStatus("running");
  $("#activity-abort").disabled = true;
  appendPlainLine("running…");
  try {
    const value = await postJson(`/api/v1/actions/${actionId}`, params);
    $("#activity-log").innerHTML = "";
    appendPlainLine(JSON.stringify(value, null, 2));
    setActivityStatus(params.dry_run ? "dry_run" : value.errors > 0 ? "failed" : "succeeded");
  } catch (e) {
    $("#activity-log").innerHTML = "";
    appendPlainLine(`error: ${e.message}${e.exitCode ? ` (exit ${e.exitCode})` : ""}`, "error");
    setActivityStatus("failed");
  }
}

async function abortActivity() {
  if (!state.activityRun) return;
  try {
    await postJson(`/api/v1/runs/${state.activityRun}/abort`, {});
    appendPlainLine("abort requested", "warn");
  } catch (e) {
    appendPlainLine(`abort failed: ${e.message}`, "error");
  }
}

// ---------- restore modal ----------
function renderRestorePlan(plan) {
  const wrap = $("#restore-plan");
  wrap.innerHTML = "";
  const box = el("div", "plan-box");
  const lines = [];
  lines.push(`snapshot: ${plan.snapshot?.id}`);
  lines.push(`checksums verified: ${plan.checksum_verified ? `yes (${plan.verified_files} file(s))` : "skipped"}`);
  lines.push(`files: ${plan.files.length}`);
  const overwrites = plan.files.filter((f) => f.action === "overwrite").length;
  lines.push(`overwrites: ${overwrites}, creates: ${plan.files.length - overwrites}`);
  if ((plan.pre_restore || []).length) lines.push(`pre_restore hooks: ${plan.pre_restore.join(", ")}`);
  if (plan.restore_command) {
    lines.push(`plugin restore command (${plan.restore_command_context}): ${plan.restore_command.join(" ")}`);
  }
  if ((plan.post_restore || []).length) lines.push(`post_restore hooks: ${plan.post_restore.join(", ")}`);
  lines.push("");
  lines.push("files:");
  for (const f of plan.files.slice(0, 50)) {
    lines.push(`  ${f.action.padEnd(9)} ${f.source} -> ${f.destination}`);
  }
  if (plan.files.length > 50) lines.push(`  … and ${plan.files.length - 50} more`);
  box.textContent = lines.join("\n");
  wrap.appendChild(box);
}

async function openRestore(app) {
  state.restoreApp = app.app_id;
  $("#restore-app-name").textContent = app.app_id;
  $("#restore-plan").innerHTML = "";
  $("#restore-confirm").checked = false;
  $("#restore-run").disabled = true;
  $("#restore-meta").textContent = "";
  const sel = $("#restore-snapshot");
  sel.innerHTML = "";
  const placeholder = el("option", null, "loading snapshots…");
  placeholder.value = "";
  sel.appendChild(placeholder);
  showModal("modal-restore");

  try {
    const res = await postJson("/api/v1/actions/snapshots.list", {});
    const snaps = (res.snapshots || []).filter(
      (s) => !s.apps || s.apps.length === 0 || s.apps.includes(app.app_id)
    );
    sel.innerHTML = "";
    if (!snaps.length) {
      $("#restore-meta").textContent = "No snapshots containing this app were found on the target.";
      return;
    }
    for (const s of snaps) {
      const opt = el("option");
      opt.value = s.id;
      opt.textContent = `${s.timestamp || s.id} · ${s.backend}${s.host_id ? ` · ${s.host_id}` : ""}`;
      sel.appendChild(opt);
    }
    const renderMeta = () => {
      const s = snaps.find((x) => x.id === sel.value) || snaps[0];
      $("#restore-meta").textContent = `location: ${s.location}${s.run_id ? ` · run ${s.run_id}` : ""}`;
      $("#restore-plan").innerHTML = "";
      $("#restore-confirm").checked = false;
      $("#restore-run").disabled = true;
    };
    sel.onchange = renderMeta;
    renderMeta();

    $("#restore-preview").onclick = async () => {
      const snapshot = sel.value;
      $("#restore-plan").innerHTML = '<div class="plan-box">loading preview…</div>';
      try {
        const plan = await postJson("/api/v1/actions/restore.app", {
          app: app.app_id,
          snapshot,
          dry_run: true,
        });
        renderRestorePlan(plan);
      } catch (e) {
        $("#restore-plan").innerHTML = "";
        const box = el("div", "plan-box", `error: ${e.message}${e.exitCode ? ` (exit ${e.exitCode})` : ""}`);
        $("#restore-plan").appendChild(box);
      }
    };
    $("#restore-confirm").onchange = (ev) => {
      $("#restore-run").disabled = !ev.target.checked;
    };
    $("#restore-run").onclick = () => {
      const snapshot = sel.value;
      hideModal("modal-restore");
      startRun("restore.app", { app: app.app_id, snapshot, yes: true }, `Restore · ${app.app_id}`);
    };
  } catch (e) {
    sel.innerHTML = "";
    $("#restore-meta").textContent = `could not list snapshots: ${e.message}`;
  }
}

// ---------- settings page ----------
const STORAGE_PROVIDERS = {
  local: {
    label: "Local disk path",
    template: "/srv/backups/{name}",
    placeholder: "/srv/backups/bms or ~/backups/bms",
    envHint: "optional key=value per line (e.g. RESTIC_COMPRESSION=auto)",
  },
  s3: {
    label: "Amazon S3 / S3-compatible",
    template: "s3:https://s3.amazonaws.com/bucket/{name}",
    placeholder: "s3:https://s3.amazonaws.com/bucket/prefix (or MinIO endpoint)",
    envHint: "AWS_ACCESS_KEY_ID=...\nAWS_SECRET_ACCESS_KEY=...\n(optional AWS_SESSION_TOKEN)",
  },
  b2: {
    label: "Backblaze B2",
    template: "b2:bucket-{name}",
    placeholder: "b2:<bucket>:prefix",
    envHint: "B2_ACCOUNT_ID=...\nB2_ACCOUNT_KEY=...",
  },
  rclone: {
    label: "rclone remote (S3/WebDAV/Drive...)",
    template: "rclone:remote:{name}",
    placeholder: "rclone:<remote>:bucket/prefix",
    envHint: "configure the remote with `rclone config`; rclone binary required",
  },
  rest: {
    label: "REST server (restic rest-server)",
    template: "rest:https://restic.example.com/{name}",
    placeholder: "rest:https://host:8000/",
    envHint: "RESTIC_REST_USERNAME=...\nRESTIC_REST_PASSWORD=...",
  },
  sftp: {
    label: "SFTP (ssh)",
    template: "sftp:user@host:/srv/restic/{name}",
    placeholder: "sftp:user@host:/path",
    envHint: "uses your SSH key/agent",
  },
  custom: {
    label: "Custom (any restic repo URI)",
    template: "",
    placeholder: "/path or s3:... / b2:... / rclone:... / rest:... / sftp:...",
    envHint: "optional key=value per line",
  },
};

let settingsTargets = [];
let settingsDefault = "";
let settingsDefaultRetention = {};
let targetsInvalid = false;
let validateTimer = null;

function detectProvider(path) {
  const p = (path || "").trim();
  if (!p) return "local";
  if (p.startsWith("/") || p.startsWith("~") || p.startsWith(".")) return "local";
  if (p.startsWith("s3:")) return "s3";
  if (p.startsWith("b2:")) return "b2";
  if (p.startsWith("rclone:")) return "rclone";
  if (p.startsWith("rest:")) return "rest";
  if (p.startsWith("sftp:")) return "sftp";
  return "custom";
}

function parseRetentionText(ret) {
  const r = ret || {};
  const bits = [];
  if (r.keep_last != null) bits.push(`last=${r.keep_last}`);
  if (r.keep_daily != null) bits.push(`daily=${r.keep_daily}`);
  if (r.keep_weekly != null) bits.push(`weekly=${r.keep_weekly}`);
  if (r.keep_monthly != null) bits.push(`monthly=${r.keep_monthly}`);
  return bits.join(", ");
}

function renderToolsStatus(tools) {
  const wrap = $("#tools-status");
  if (!wrap) return;
  wrap.innerHTML = "";
  const rows = [
    ["restic", "required for backups and restores", true],
    ["rclone", "optional: needed only for rclone: targets (WebDAV, Drive, etc.)", false],
    ["rsync", "optional: legacy rsync targets only", false],
    ["docker", "optional: container discovery", false],
  ];
  for (const [name, note, required] of rows) {
    const info = tools[name] || {};
    const row = el("div", "tool-row");
    row.appendChild(el("strong", "tool-name", name));
    const stateText = info.found
      ? info.version || "installed"
      : required
        ? "missing (required)"
        : "not installed";
    const badge = el(
      "span",
      `badge tool-badge ${info.found ? "ok" : required ? "missing" : "optional-missing"}`,
      stateText
    );
    if (info.path) badge.title = info.path;
    row.appendChild(badge);
    const meta = el("span", "meta", note);
    if (info.path) meta.title = info.path;
    row.appendChild(meta);
    wrap.appendChild(row);
  }
}

function renderDefaultRetention() {
  const text = parseRetentionText(settingsDefaultRetention);
  $("#default-retention-summary").textContent = text || "not configured";
}

const KNOWN_TARGET_OPTIONS = ["password_env", "password_file", "cache_dir", "compression"];

function applyTargetsResponse(res) {
  settingsTargets = (res.targets || []).map((t) => ({
    name: t.name,
    kind: t.kind || "restic",
    path: t.path,
    provider: detectProvider(t.path),
    passwordEnv: (t.options && t.options.password_env) || "RESTIC_PASSWORD",
    passwordFile: (t.options && t.options.password_file) || "",
    cacheDir: (t.options && t.options.cache_dir) || "",
    compression: (t.options && t.options.compression) || "default",
    extraOptions: Object.fromEntries(
      Object.entries(t.options || {}).filter(([k]) => !KNOWN_TARGET_OPTIONS.includes(k))
    ),
    envText: Object.entries(t.env || {})
      .map(([k, v]) => `${k}=${v}`)
      .join("\n"),
    retentionText: parseRetentionText(t.retention),
    warnings: t.warnings || [],
  }));
  settingsDefault = res.default_target || "";
  settingsDefaultRetention = res.default_retention || {};
}

async function loadSettingsPage() {
  try {
    const [targetsRes, configRes] = await Promise.all([
      api("/api/v1/targets"),
      api("/api/v1/config"),
    ]);
    applyTargetsResponse(targetsRes);
    renderToolsStatus(targetsRes.tools || {});
    renderTargetsPage();
    targetsInvalid = settingsTargets.some((t) => (t.warnings || []).length > 0);
    updateSaveTargetsState();
    renderDefaultRetention();
    renderConfigBackupStatus();
    renderReloadStatus();
    renderConfigPage(configRes);
  } catch (e) {
    $("#targets-status").textContent = `load failed: ${e.message}`;
  }
}

function renderConfigPage(data) {
  $("#config-yaml").value = data.yaml;
  $("#config-path").textContent = data.path;
  $("#config-status").textContent = "";
}

function readTargetsDom() {
  const rows = Array.from(document.querySelectorAll("#targets-list .target-row"));
  if (!rows.length) return;
  settingsTargets = rows.map((row, idx) => {
    const prev = settingsTargets[idx] || {};
    return {
      name: row.querySelector('[data-field="name"]').value.trim(),
      kind: prev.kind || "restic",
      provider: row.querySelector('[data-field="provider"]').value,
      path: row.querySelector('[data-field="path"]').value.trim(),
      passwordEnv: row.querySelector('[data-field="passwordEnv"]').value.trim(),
      passwordFile: row.querySelector('[data-field="passwordFile"]').value.trim(),
      cacheDir: row.querySelector('[data-field="cacheDir"]').value.trim(),
      compression: row.querySelector('[data-field="compression"]').value,
      extraOptions: prev.extraOptions || {},
      envText: row.querySelector('[data-field="env"]').value,
      retentionText: row.querySelector('[data-field="retention"]').value,
      warnings: prev.warnings || [],
    };
  });
}

function renderTargetsPage() {
  const list = $("#targets-list");
  list.innerHTML = "";
  if (!settingsTargets.length) {
    const empty = el("div", "empty");
    empty.appendChild(el("strong", null, "No targets yet"));
    empty.appendChild(
      document.createTextNode("Click “+ Add target” to create your first restic repository target.")
    );
    list.appendChild(empty);
    return;
  }
  settingsTargets.forEach((t, idx) => {
    const row = el("div", "target-row");
    const head = el("div", "target-head");
    const left = el("div", "row");
    const isDefault = settingsDefault && settingsDefault === t.name;
    left.appendChild(el("strong", null, t.name || "(unnamed)"));
    left.appendChild(el("span", "badge", t.kind === "restic" ? "restic" : `${t.kind} (legacy)`));
    if (isDefault) left.appendChild(el("span", "badge ok", "★ default"));
    head.appendChild(left);
    const headActions = el("div", "row");
    const defBtn = el("button", null, isDefault ? "Default ✓" : "Set default");
    defBtn.addEventListener("click", () => {
      readTargetsDom();
      const current = settingsTargets[idx];
      if (current && current.name) {
        settingsDefault = current.name;
        renderTargetsPage();
      }
    });
    const delBtn = el("button", "danger", "Remove");
    delBtn.addEventListener("click", () => {
      readTargetsDom();
      const removed = settingsTargets[idx];
      settingsTargets.splice(idx, 1);
      if (removed && settingsDefault === removed.name) settingsDefault = "";
      renderTargetsPage();
    });
    headActions.appendChild(defBtn);
    headActions.appendChild(delBtn);
    head.appendChild(headActions);
    row.appendChild(head);

    const grid = el("div", "target-grid");
    const field = (labelText, inputEl, extraClass = "") => {
      const wrap = el("div", extraClass);
      wrap.appendChild(el("label", null, labelText));
      wrap.appendChild(inputEl);
      return wrap;
    };
    const textInput = (value, placeholder, fieldName, type = "text") => {
      const input = document.createElement("input");
      input.type = type;
      input.value = value || "";
      input.placeholder = placeholder;
      input.dataset.field = fieldName;
      input.spellcheck = false;
      return input;
    };

    const nameInput = textInput(t.name, "name (e.g. nas)", "name");
    const providerSel = document.createElement("select");
    providerSel.dataset.field = "provider";
    for (const [key, def] of Object.entries(STORAGE_PROVIDERS)) {
      const opt = el("option", null, def.label);
      opt.value = key;
      providerSel.appendChild(opt);
    }
    providerSel.value = STORAGE_PROVIDERS[t.provider] ? t.provider : "custom";

    const pathInput = textInput(t.path, "", "path");
    const envInput = document.createElement("textarea");
    envInput.rows = 2;
    envInput.value = t.envText || "";
    envInput.dataset.field = "env";
    envInput.spellcheck = false;
    envInput.style.minHeight = "62px";
    const passInput = textInput(t.passwordEnv || "RESTIC_PASSWORD", "RESTIC_PASSWORD", "passwordEnv");
    const fileInput = textInput(t.passwordFile, "optional file path with repo password", "passwordFile");
    const cacheInput = textInput(t.cacheDir, "optional restic cache dir", "cacheDir");
    const compSel = document.createElement("select");
    compSel.dataset.field = "compression";
    for (const c of ["default", "auto", "off", "max"]) {
      const opt = el("option", null, c);
      opt.value = c;
      compSel.appendChild(opt);
    }
    compSel.value = t.compression || "default";
    const retInput = textInput(t.retentionText, "empty = use default retention", "retention");

    const syncProviderHints = () => {
      const def = STORAGE_PROVIDERS[providerSel.value] || STORAGE_PROVIDERS.custom;
      pathInput.placeholder = def.placeholder;
      envInput.placeholder = def.envHint;
    };
    providerSel.addEventListener("change", () => {
      const def = STORAGE_PROVIDERS[providerSel.value] || STORAGE_PROVIDERS.custom;
      if (providerSel.value !== "custom") {
        const currentName = (nameInput.value.trim() || "bms").toLowerCase().replace(/[^a-z0-9_-]+/g, "-");
        pathInput.value = (def.template || "").replace("{name}", currentName || "bms");
      }
      syncProviderHints();
    });
    syncProviderHints();

    grid.appendChild(field("Name", nameInput));
    grid.appendChild(field("Storage preset", providerSel));
    grid.appendChild(field("Repository path / URI", pathInput, "span2"));
    grid.appendChild(field("Password env var", passInput));
    const fileWrap = el("div");
    fileWrap.appendChild(el("label", null, "Password file"));
    const fileRow = el("div", "row file-row");
    fileRow.appendChild(fileInput);
    const genBtn = el("button", null, "Generate");
    genBtn.type = "button";
    genBtn.title = "Generate a random restic password, save it in the secrets folder and fill this field";
    genBtn.addEventListener("click", () => generateTargetPassword(idx, fileInput, nameInput.value));
    fileRow.appendChild(genBtn);
    fileWrap.appendChild(fileRow);
    grid.appendChild(fileWrap);
    grid.appendChild(field("Cache dir", cacheInput));
    grid.appendChild(field("Compression", compSel));
    grid.appendChild(field("Env vars (key=value per line)", envInput, "span2"));
    grid.appendChild(field("Retention override", retInput, "span2"));
    row.appendChild(grid);
    // Saved warnings come from the API; mark password fields red immediately.
    if ((t.warnings || []).length) {
      const msg = t.warnings.join(" ");
      passInput.classList.add("invalid");
      fileInput.classList.add("invalid");
      passInput.title = msg;
      fileInput.title = msg;
    }
    const revalidate = () => scheduleTargetValidation();
    passInput.addEventListener("input", revalidate);
    fileInput.addEventListener("input", revalidate);
    envInput.addEventListener("input", revalidate);
    list.appendChild(row);
  });
}

async function generateTargetPassword(idx, fileInput, targetName) {
  try {
    readTargetsDom();
    const res = await postJson("/api/v1/targets/generate-password", {
      name: targetName || "target",
    });
    fileInput.value = res.password_file;
    toast(`Generated password file: ${res.password_file} (click Save targets)`);
    const row = fileInput.closest(".target-row");
    if (row) {
      row.querySelectorAll(".target-note").forEach((n) => n.remove());
      const note = el("div", "target-warnings target-note");
      note.appendChild(el("div", "warn-title", "Generated restic password — save it now"));
      note.appendChild(
        el(
          "div",
          "meta",
          `Saved to ${res.password_file} (mode 600). It is not included in config backups, so store it in your password manager too.`
        )
      );
      const line = el("div", "row");
      line.appendChild(el("code", "generated-password", res.password));
      const copyBtn = el("button", null, "Copy");
      copyBtn.type = "button";
      copyBtn.addEventListener("click", async () => {
        try {
          await navigator.clipboard.writeText(res.password);
          toast("Password copied to clipboard");
        } catch {
          toast("Copy failed; select the password text manually", "err");
        }
      });
      line.appendChild(copyBtn);
      note.appendChild(line);
      row.appendChild(note);
    }
    renderConfigBackupStatus();
    scheduleTargetValidation(0);
  } catch (e) {
    toast(`Generate password failed: ${e.message}`, "err");
  }
}

function parseKeyValueLinesSafe(text) {
  const map = {};
  for (const raw of (text || "").split("\n")) {
    const line = raw.trim();
    if (!line) continue;
    const eq = line.indexOf("=");
    if (eq > 0) map[line.slice(0, eq).trim()] = line.slice(eq + 1).trim();
  }
  return map;
}

function optionsFromDraft(t) {
  const options = Object.assign({}, t.extraOptions || {});
  if (t.passwordEnv && t.passwordEnv !== "RESTIC_PASSWORD") {
    options.password_env = t.passwordEnv;
  }
  if (t.passwordFile) options.password_file = t.passwordFile;
  if (t.cacheDir) options.cache_dir = t.cacheDir;
  if (t.compression && t.compression !== "default") {
    options.compression = t.compression;
  }
  return options;
}

function updateSaveTargetsState(message) {
  const btn = $("#targets-save-btn");
  const status = $("#targets-status");
  if (btn) btn.disabled = targetsInvalid;
  if (targetsInvalid) {
    if (status) {
      status.textContent =
        message || "Fix the password configuration (red fields) before saving targets.";
    }
  } else if (status && (status.textContent || "").startsWith("Fix the password")) {
    status.textContent = "";
  }
}

function applyValidationResults(results) {
  const rows = Array.from(document.querySelectorAll("#targets-list .target-row"));
  targetsInvalid = false;
  let firstMsg = "";
  rows.forEach((row, idx) => {
    const res = results[idx] || { ok: true, warnings: [] };
    const passInput = row.querySelector('[data-field="passwordEnv"]');
    const fileInput = row.querySelector('[data-field="passwordFile"]');
    const inputs = [passInput, fileInput].filter(Boolean);
    if (!res.ok) {
      targetsInvalid = true;
      const msg = (res.warnings || []).join(" ");
      if (!firstMsg) firstMsg = msg;
      for (const input of inputs) {
        input.classList.add("invalid");
        input.title = msg;
      }
    } else {
      for (const input of inputs) {
        input.classList.remove("invalid");
        input.removeAttribute("title");
      }
    }
  });
  updateSaveTargetsState(firstMsg);
}

async function validateTargetsNow() {
  readTargetsDom();
  if (!settingsTargets.length) {
    targetsInvalid = false;
    updateSaveTargetsState();
    return;
  }
  const targets = settingsTargets.map((t) => ({
    name: t.name,
    kind: t.kind || "restic",
    path: t.path || "/",
    options: optionsFromDraft(t),
    env: parseKeyValueLinesSafe(t.envText),
    retention: { prune: true },
  }));
  try {
    const res = await postJson("/api/v1/targets/validate", { targets });
    applyValidationResults(res.results || []);
  } catch (e) {
    targetsInvalid = false;
    updateSaveTargetsState();
  }
}

function scheduleTargetValidation(delay = 250) {
  clearTimeout(validateTimer);
  validateTimer = setTimeout(validateTargetsNow, delay);
}

function addTargetRow() {
  readTargetsDom();
  const base = "target";
  let n = settingsTargets.length + 1;
  let name = `${base}${n}`;
  while (settingsTargets.some((t) => t.name === name)) {
    n += 1;
    name = `${base}${n}`;
  }
  settingsTargets.push({
    name,
    kind: "restic",
    provider: "local",
    path: `/srv/backups/${name}`,
    passwordEnv: "RESTIC_PASSWORD",
    passwordFile: "",
    cacheDir: "",
    compression: "default",
    extraOptions: {},
    envText: "",
    retentionText: "",
    warnings: [],
  });
  if (!settingsDefault) settingsDefault = name;
  renderTargetsPage();
}

function parseKeyValueLines(text, label) {
  const map = {};
  for (const raw of (text || "").split("\n")) {
    const line = raw.trim();
    if (!line) continue;
    const eq = line.indexOf("=");
    if (eq < 1) {
      throw new Error(`${label}: invalid line '${line}' (expected key=value)`);
    }
    map[line.slice(0, eq).trim()] = line.slice(eq + 1).trim();
  }
  return map;
}

function parseRetentionInput(text, targetName) {
  const retention = { prune: true };
  const keyMap = {
    last: "keep_last",
    keep_last: "keep_last",
    daily: "keep_daily",
    keep_daily: "keep_daily",
    weekly: "keep_weekly",
    keep_weekly: "keep_weekly",
    monthly: "keep_monthly",
    keep_monthly: "keep_monthly",
  };
  for (const raw of (text || "").split(/[,\n]/)) {
    const line = raw.trim();
    if (!line) continue;
    const eq = line.indexOf("=");
    if (eq < 1) {
      throw new Error(`target '${targetName}': invalid retention '${line}' (try daily=7, weekly=4, monthly=6)`);
    }
    const key = line.slice(0, eq).trim().toLowerCase();
    const val = Number(line.slice(eq + 1).trim());
    const fieldName = keyMap[key];
    if (!fieldName) {
      throw new Error(`target '${targetName}': unknown retention key '${key}'`);
    }
    if (!Number.isInteger(val) || val < 0) {
      throw new Error(`target '${targetName}': invalid retention value for '${key}'`);
    }
    retention[fieldName] = val;
  }
  return retention;
}

async function saveTargetsPage() {
  readTargetsDom();
  if (targetsInvalid) {
    $("#targets-status").textContent =
      "Fix the password configuration (red fields) before saving targets.";
    return;
  }
  const status = $("#targets-status");
  const targets = {};
  try {
    for (const t of settingsTargets) {
      if (!t.name) throw new Error("Every target needs a name.");
      if (targets[t.name]) throw new Error(`Duplicate target name '${t.name}'.`);
      if (!t.path) throw new Error(`Target '${t.name}' needs a repository path.`);
      const options = Object.assign({}, t.extraOptions || {});
      if (t.passwordEnv && t.passwordEnv !== "RESTIC_PASSWORD") {
        options.password_env = t.passwordEnv;
      }
      if (t.passwordFile) options.password_file = t.passwordFile;
      if (t.cacheDir) options.cache_dir = t.cacheDir;
      if (t.compression && t.compression !== "default") {
        options.compression = t.compression;
      }
      const env = parseKeyValueLines(t.envText, `target '${t.name}' env`);
      targets[t.name] = {
        kind: t.kind || "restic",
        path: t.path,
        options,
        env,
        retention: parseRetentionInput(t.retentionText, t.name),
      };
    }
  } catch (e) {
    status.textContent = e.message;
    return;
  }
  if (settingsDefault && !targets[settingsDefault]) settingsDefault = "";
  status.textContent = "saving…";
  try {
    const res = await api("/api/v1/targets", {
      method: "PUT",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ default_target: settingsDefault || null, targets }),
    });
    applyTargetsResponse(res);
    renderTargetsPage();
    targetsInvalid = settingsTargets.some((t) => (t.warnings || []).length > 0);
    updateSaveTargetsState();
    renderDefaultRetention();
    renderConfigBackupStatus();
    $("#targets-status").textContent = "Targets saved.";
    toast("Targets saved");
    await loadOverview();
    const cfg = await api("/api/v1/config");
    renderConfigPage(cfg);
  } catch (e) {
    $("#targets-status").textContent = `error: ${e.message}`;
  }
}

function openRetentionModal() {
  const r = settingsDefaultRetention || {};
  $("#ret-last").value = r.keep_last ?? "";
  $("#ret-daily").value = r.keep_daily ?? "";
  $("#ret-weekly").value = r.keep_weekly ?? "";
  $("#ret-monthly").value = r.keep_monthly ?? "";
  $("#ret-prune").checked = r.prune !== false;
  $("#retention-status").textContent = "";
  showModal("modal-retention");
}

function retNum(id) {
  const raw = $(id).value.trim();
  if (!raw) return null;
  const n = Number(raw);
  return Number.isInteger(n) && n >= 0 ? n : NaN;
}

async function saveRetentionDefaults() {
  const status = $("#retention-status");
  const payload = {
    keep_last: retNum("#ret-last"),
    keep_daily: retNum("#ret-daily"),
    keep_weekly: retNum("#ret-weekly"),
    keep_monthly: retNum("#ret-monthly"),
    prune: $("#ret-prune").checked,
  };
  for (const [k, v] of Object.entries(payload)) {
    if (typeof v === "number" && Number.isNaN(v)) {
      status.textContent = `invalid value for ${k}`;
      return;
    }
  }
  status.textContent = "saving…";
  try {
    const res = await api("/api/v1/retention", {
      method: "PUT",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(payload),
    });
    settingsDefaultRetention = res.default_retention || {};
    renderDefaultRetention();
    hideModal("modal-retention");
    toast("Default retention saved");
    const cfg = await api("/api/v1/config");
    renderConfigPage(cfg);
  } catch (e) {
    status.textContent = `error: ${e.message}`;
  }
}

function renderReloadStatus() {
  const node = $("#reload-status");
  if (!node) return;
  const info = state.overview?.reload;
  if (!info) {
    node.textContent = "";
    return;
  }
  if (info.last_reload_error) {
    node.className = "meta reload-error";
    node.textContent = `Live reload error (previous config kept): ${info.last_reload_error}`;
  } else if (info.last_reload_at) {
    node.className = "meta";
    node.textContent = `Config/plugins live-reloaded ${relativeTime(info.last_reload_at)} (generation ${info.generation}).`;
  } else {
    node.className = "meta";
    node.textContent = "Watching config.yaml and plugin directories for changes (live reload).";
  }
}

// ---------- config bundle backup/restore ----------
function renderConfigBackupStatus() {
  const wrap = $("#config-backup-status");
  if (!wrap) return;
  const ov = state.overview;
  if (!ov) {
    wrap.textContent = "";
    return;
  }
  wrap.innerHTML = "";
  const cb = ov.config_backup;
  const hasTargets = (ov.targets || []).length > 0;
  if (cb) {
    const line = el("div", "backup-line");
    line.appendChild(el("span", "badge ok", `backed up ${relativeTime(cb.timestamp)}`));
    if (cb.timestamp) line.appendChild(el("span", "meta", new Date(cb.timestamp).toLocaleString()));
    line.appendChild(
      el("span", "meta", `· snapshot ${shortId(cb.snapshot_id)} · ${cb.backend}${cb.location ? ` · ${cb.location}` : ""}`)
    );
    wrap.appendChild(line);
    if (!hasTargets) {
      wrap.appendChild(el("div", "meta", "No target configured right now; set a target to keep backing up."));
    }
  } else if (hasTargets) {
    const line = el("div", "backup-line");
    line.appendChild(el("span", "badge warn", "never backed up"));
    line.appendChild(el("span", "meta", "Configuration is bundled into every backup snapshot."));
    wrap.appendChild(line);
  } else {
    const line = el("div", "backup-line");
    line.appendChild(el("span", "badge warn", "no target configured"));
    line.appendChild(el("span", "meta", "Set a target above to enable backups and configuration restore."));
    wrap.appendChild(line);
  }
}

function openConfigRestoreModal() {
  const hasTargets = (state.overview?.targets || []).length > 0;
  state.configRestoreTarget = null;
  state.configRestoreExisting = false;
  state.configRestoreSnapshots = [];
  $("#cr-status").textContent = "";
  $("#cr-confirm").checked = false;
  $("#config-restore-snapshots").classList.add("hidden");
  $("#config-restore-target-info").textContent = "";
  $("#cr-snapshot").innerHTML = "";
  $("#cr-restore-btn").disabled = true;

  if (!hasTargets) {
    $("#config-restore-target-prompt").classList.remove("hidden");
    $("#cr-name").value = "restored";
    $("#cr-path").value = "";
    $("#cr-pass-env").value = "RESTIC_PASSWORD";
    $("#cr-pass-file").value = "";
  } else {
    $("#config-restore-target-prompt").classList.add("hidden");
    showModal("modal-config-restore");
    loadConfigRestoreSnapshots({});
    return;
  }
  showModal("modal-config-restore");
}

function buildPromptTarget() {
  const name = $("#cr-name").value.trim();
  const path = $("#cr-path").value.trim();
  const passEnv = $("#cr-pass-env").value.trim();
  const passFile = $("#cr-pass-file").value.trim();
  if (!name) throw new Error("Target name is required.");
  if (!path) throw new Error("Repository path / URI is required.");
  const options = {};
  if (passEnv) options.password_env = passEnv;
  if (passFile) options.password_file = passFile;
  return { name, kind: "restic", path, options, env: {} };
}

async function loadConfigRestoreSnapshots(payload) {
  const status = $("#cr-status");
  status.textContent = "loading snapshots…";
  try {
    const res = await postJson("/api/v1/config/snapshots", payload);
    state.configRestoreExisting = !!res.existing_config;
    state.configRestoreSnapshots = res.snapshots || [];
    if (res.prompted_target && payload.target) {
      state.configRestoreTarget = payload.target;
    } else if (!res.prompted_target) {
      state.configRestoreTarget = null;
    }
    $("#config-restore-snapshots").classList.remove("hidden");
    const sel = $("#cr-snapshot");
    sel.innerHTML = "";
    if (!state.configRestoreSnapshots.length) {
      const opt = el("option", null, "No configuration snapshots found on this target");
      opt.value = "";
      sel.appendChild(opt);
      status.textContent = "";
      $("#config-restore-target-info").textContent = "";
      updateConfigRestoreButton();
      return;
    }
    for (const snap of state.configRestoreSnapshots) {
      const opt = el("option");
      opt.value = snap.id;
      const when = snap.timestamp ? new Date(snap.timestamp).toLocaleString() : snap.id;
      opt.textContent = `${when} · ${snap.backend}${snap.host_id ? ` · ${snap.host_id}` : ""}`;
      sel.appendChild(opt);
    }
    const confWrap = $("#cr-confirm-wrap");
    const existingEl = $("#cr-existing");
    if (state.configRestoreExisting) {
      confWrap.classList.remove("hidden");
      existingEl.textContent =
        "Existing configuration detected: restoring overwrites config.yaml and ~/.config/backmystack/plugins/. The current configuration is automatically backed up to the target first.";
      $("#cr-confirm").checked = false;
    } else {
      confWrap.classList.add("hidden");
      existingEl.textContent = "Fresh install detected: no existing configuration will be overwritten.";
      $("#cr-confirm").checked = true;
    }
    if (res.prompted_target) {
      $("#config-restore-target-info").textContent = `Target (kept as default after restore): ${res.target} (${res.target_kind})`;
    } else {
      $("#config-restore-target-info").textContent = `Using default target: ${res.target} (${res.target_kind})`;
    }
    status.textContent = "";
    updateConfigRestoreButton();
  } catch (e) {
    status.textContent = `error: ${e.message}`;
    $("#config-restore-snapshots").classList.add("hidden");
  }
}

function updateConfigRestoreButton() {
  const btn = $("#cr-restore-btn");
  if (!btn) return;
  const hasSnap = ($("#cr-snapshot").value || "") !== "";
  const confirmOk = !state.configRestoreExisting || $("#cr-confirm").checked;
  btn.disabled = !(hasSnap && confirmOk);
}

async function runConfigRestore() {
  const snapshot = $("#cr-snapshot").value;
  if (!snapshot) return;
  const payload = { snapshot, yes: true };
  if (state.configRestoreTarget) payload.target = state.configRestoreTarget;
  $("#cr-restore-btn").disabled = true;
  try {
    const res = await postJson("/api/v1/config/restore", payload);
    let msg = `Configuration restored from snapshot ${shortId(res.snapshot_id)}`;
    if (res.prompted_target_kept) msg += `; kept target '${res.prompted_target_kept}' as default`;
    if (res.pre_restore_config_snapshot) msg += ` (previous config backed up as ${shortId(res.pre_restore_config_snapshot)})`;
    if (res.plugins_restored && res.plugins_restored.length) {
      msg += `; restored plugins: ${res.plugins_restored.join(", ")}`;
    }
    toast(msg);
    hideModal("modal-config-restore");
    await loadOverview();
    await loadSettingsPage();
  } catch (e) {
    toast(`Config restore failed: ${e.message}`, "err");
    updateConfigRestoreButton();
  }
}

async function saveConfigPage() {
  const status = $("#config-status");
  status.textContent = "saving…";
  try {
    const res = await api("/api/v1/config", {
      method: "PUT",
      headers: { "content-type": "text/plain" },
      body: $("#config-yaml").value,
    });
    toast(`Config saved to ${res.saved}`);
    await loadOverview();
    const [targetsRes, configRes] = await Promise.all([
      api("/api/v1/targets"),
      api("/api/v1/config"),
    ]);
    applyTargetsResponse(targetsRes);
    renderToolsStatus(targetsRes.tools || {});
    renderTargetsPage();
    targetsInvalid = settingsTargets.some((t) => (t.warnings || []).length > 0);
    updateSaveTargetsState();
    renderDefaultRetention();
    renderConfigBackupStatus();
    renderReloadStatus();
    renderConfigPage(configRes);
    $("#config-status").textContent = "Saved.";
  } catch (e) {
    status.textContent = `error: ${e.message}`;
  }
}

// ---------- wiring ----------
function init() {
  initTheme();
  applyView(viewFromHash());
  window.addEventListener("hashchange", () => applyView(viewFromHash()));

  $("#theme-toggle").addEventListener("click", () => {
    const next = THEME_CYCLE[currentThemeMode()];
    applyTheme(next);
  });
  $("#target-pill").addEventListener("click", () => {
    location.hash = "#settings";
  });
  $("#target-add-btn").addEventListener("click", addTargetRow);
  $("#targets-save-btn").addEventListener("click", saveTargetsPage);
  $("#refresh-btn").addEventListener("click", loadOverview);
  $("#runs-refresh").addEventListener("click", loadOverview);
  $("#discover-btn").addEventListener("click", runDiscover);
  $("#add-app-btn").addEventListener("click", openAddApp);
  $("#add-back-to-picker").addEventListener("click", () => showAddStep("add-step-plugin"));
  $("#add-back-to-picker2").addEventListener("click", () => showAddStep("add-step-plugin"));
  $("#add-app-save").addEventListener("click", saveAddApp);
  $("#add-plugin-create").addEventListener("click", createCustomPlugin);
  $("#schedule-save").addEventListener("click", saveSchedule);
  $("#schedule-reset").addEventListener("click", () => {
    resetScheduleForm(state.scheduleApp);
    renderScheduleModal();
  });
  $("#schedule-preset").addEventListener("change", (ev) => {
    if (ev.target.value !== "custom") {
      $("#schedule-cron").value = ev.target.value;
    }
  });
  $("#schedule-cron").addEventListener("input", () => {
    const value = $("#schedule-cron").value.trim();
    const preset = $("#schedule-preset");
    preset.value = schedulePresets().includes(value) ? value : "custom";
  });
  $("#add-plugin-btn").addEventListener("click", () => openPluginModal(null));
  $("#plugin-save").addEventListener("click", savePlugin);
  $("#config-save").addEventListener("click", saveConfigPage);
  $("#retention-config-btn").addEventListener("click", openRetentionModal);
  $("#retention-save").addEventListener("click", saveRetentionDefaults);
  $("#config-restore-btn").addEventListener("click", openConfigRestoreModal);
  $("#cr-load-btn").addEventListener("click", () => {
    try {
      const target = buildPromptTarget();
      state.configRestoreTarget = target;
      loadConfigRestoreSnapshots({ target });
    } catch (e) {
      $("#cr-status").textContent = e.message;
    }
  });
  $("#cr-snapshot").addEventListener("change", updateConfigRestoreButton);
  $("#cr-confirm").addEventListener("change", updateConfigRestoreButton);
  $("#cr-restore-btn").addEventListener("click", runConfigRestore);
  $("#activity-close").addEventListener("click", () => {
    stopActivityStream();
    state.activityRun = null;
    $("#activity").classList.add("hidden");
  });
  $("#activity-abort").addEventListener("click", abortActivity);

  document.querySelectorAll("[data-close]").forEach((btn) => {
    btn.addEventListener("click", () => hideModal(btn.dataset.close));
  });
  document.querySelectorAll(".modal").forEach((modal) => {
    modal.addEventListener("click", (ev) => {
      if (ev.target === modal) modal.classList.add("hidden");
    });
  });
  document.addEventListener("keydown", (ev) => {
    if (ev.key === "Escape") {
      document.querySelectorAll(".modal").forEach((m) => m.classList.add("hidden"));
    }
  });

  loadOverview();
}

init();
