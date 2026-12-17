// backmystack web view — vanilla ES module, zero dependencies, offline capable.

const $ = (sel) => document.querySelector(sel);
const el = (tag, cls, text) => {
  const node = document.createElement(tag);
  if (cls) node.className = cls;
  if (text !== undefined) node.textContent = text;
  return node;
};

const state = {
  overview: null,
  restoreApp: null,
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
    btn.title = `Theme: follow system (currently ${eff}) — click to force dark`;
  } else {
    btn.title = `Theme: ${mode} — click to switch to ${mode === "dark" ? "light" : "system"}`;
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
    state.overview = await api("/api/v1/overview");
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
  $("#target-pill").textContent = target ? `${target.name} · ${target.kind}` : "no target — open settings";
  renderStats(ov);
  renderApps(ov);
  renderDiscover(ov);
  renderPlugins(ov);
  renderRuns(ov);
}

function renderStats(ov) {
  const wrap = $("#stats");
  wrap.innerHTML = "";

  const backed = ov.apps.filter((a) => a.last_backup);
  const latest = backed
    .map((a) => a.last_backup.timestamp)
    .filter(Boolean)
    .sort()
    .pop();
  const target = (ov.targets || []).find((t) => t.default) || (ov.targets || [])[0];

  const card = (label, value, sub, cls = "") => {
    const node = el("div", `stat ${cls}`);
    node.appendChild(el("div", "label", label));
    node.appendChild(el("div", "value", value));
    if (sub) node.appendChild(el("div", "sub", sub));
    wrap.appendChild(node);
  };

  card("Applications", String(ov.apps.length), `${backed.length} with a snapshot`);
  card(
    "Last backup",
    latest ? relativeTime(latest) : "never",
    latest ? new Date(latest).toLocaleString() : "no snapshots yet"
  );
  card("Target", target ? target.name : "—", target ? `${target.kind} · ${target.path}` : "configure in settings", target ? "" : "warn");
  card(
    "Snapshots",
    String(ov.snapshots_count ?? 0),
    ov.snapshots_error ? `listing error: ${ov.snapshots_error}` : "available on target",
    ov.snapshots_error ? "warn" : ""
  );
  if ((ov.unmapped || []).length) {
    card("Unmapped", String(ov.unmapped.length), "review in Discover", "warn");
  }
}

// ---------- apps ----------
function renderApps(ov) {
  const list = $("#apps-list");
  $("#apps-count").textContent = ov.apps.length ? `(${ov.apps.length})` : "";
  list.innerHTML = "";

  if (!ov.apps.length) {
    const empty = el("div", "empty");
    empty.appendChild(el("strong", null, "No applications resolved"));
    empty.appendChild(
      document.createTextNode(
        "Add a plugin, then scan runtimes in Discover, or define apps manually in Settings (config.yaml)."
      )
    );
    list.appendChild(empty);
    return;
  }

  for (const app of ov.apps) {
    const card = el("div", "app-card");

    // Header
    const top = el("div", "app-top");
    top.appendChild(el("div", "app-icon", (app.app_id || "?").slice(0, 1).toUpperCase()));
    const title = el("div", "app-title");
    title.appendChild(el("div", "app-name", app.app_id));
    const subParts = [app.plugin_name || app.plugin];
    if (app.entity) subParts.push(app.entity.name + (app.entity.image ? ` · ${app.entity.image}` : ""));
    title.appendChild(el("div", "meta", subParts.join(" · ")));
    top.appendChild(title);

    const status = el("div", "app-status");
    status.appendChild(
      app.last_backup
        ? el("span", "badge ok", `backed up ${relativeTime(app.last_backup.timestamp)}`)
        : el("span", "badge warn", "never backed up")
    );
    top.appendChild(status);
    card.appendChild(top);

    // Last backup detail
    const backupLine = el("div", "backup-line");
    if (app.last_backup) {
      backupLine.appendChild(el("span", "meta", "Last backup:"));
      const when = el("span", "when", new Date(app.last_backup.timestamp).toLocaleString());
      when.title = app.last_backup.snapshot_id;
      backupLine.appendChild(when);
      backupLine.appendChild(el("span", "meta", `· snapshot ${shortId(app.last_backup.snapshot_id)}`));
      backupLine.appendChild(el("span", "badge", app.last_backup.backend));
    } else {
      backupLine.appendChild(el("span", "meta", "No snapshot found for this app on the target yet."));
    }
    card.appendChild(backupLine);

    // Paths
    const paths = el("div", "paths");
    const incRow = el("div", "chips");
    incRow.appendChild(el("span", "meta", "include"));
    for (const p of app.include_paths || []) incRow.appendChild(el("span", "chip", p));
    if (!(app.include_paths || []).length) incRow.appendChild(el("span", "meta", "(none — hooks only)"));
    paths.appendChild(incRow);
    if ((app.exclude_paths || []).length) {
      const excRow = el("div", "chips");
      excRow.appendChild(el("span", "meta", "exclude"));
      for (const p of app.exclude_paths) excRow.appendChild(el("span", "chip exclude", p));
      paths.appendChild(excRow);
    }
    if ((app.pre_backup || []).length) {
      const hookRow = el("div", "chips");
      hookRow.appendChild(el("span", "meta", "pre_backup"));
      for (const h of app.pre_backup) hookRow.appendChild(el("span", "chip hook", h));
      paths.appendChild(hookRow);
    }
    card.appendChild(paths);

    // Actions
    const actions = el("div", "app-actions");
    const backupBtn = el("button", "primary", "Back up now");
    backupBtn.addEventListener("click", () => {
      startRun("backup.run", { apps: [app.app_id] }, `Backup · ${app.app_id}`);
    });
    const previewBtn = el("button", null, "Preview");
    previewBtn.addEventListener("click", () => {
      showSync("backup.run", { apps: [app.app_id], dry_run: true }, `Preview backup · ${app.app_id}`);
    });
    const restoreBtn = el("button", null, "Restore…");
    restoreBtn.addEventListener("click", () => openRestore(app));
    actions.appendChild(backupBtn);
    actions.appendChild(previewBtn);
    actions.appendChild(restoreBtn);
    if (app.has_restore) {
      actions.appendChild(el("span", "badge", `restore cmd (${app.restore_context || "hook"})`));
    }
    card.appendChild(actions);

    list.appendChild(card);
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

// ---------- settings modal ----------
async function openSettings() {
  const status = $("#config-status");
  status.textContent = "";
  showModal("modal-settings");
  try {
    const data = await api("/api/v1/config");
    $("#config-yaml").value = data.yaml;
    $("#config-path").textContent = data.path;
  } catch (e) {
    status.textContent = `load failed: ${e.message}`;
  }
}

async function saveConfig() {
  const status = $("#config-status");
  status.textContent = "saving…";
  try {
    const res = await api("/api/v1/config", {
      method: "PUT",
      headers: { "content-type": "text/plain" },
      body: $("#config-yaml").value,
    });
    toast(`Config saved to ${res.saved}`);
    hideModal("modal-settings");
    await loadOverview();
  } catch (e) {
    status.textContent = `error: ${e.message}`;
  }
}

// ---------- wiring ----------
function init() {
  initTheme();

  $("#theme-toggle").addEventListener("click", () => {
    const next = THEME_CYCLE[currentThemeMode()];
    applyTheme(next);
  });
  $("#settings-btn").addEventListener("click", openSettings);
  $("#target-pill").addEventListener("click", openSettings);
  $("#refresh-btn").addEventListener("click", loadOverview);
  $("#runs-refresh").addEventListener("click", loadOverview);
  $("#discover-btn").addEventListener("click", runDiscover);
  $("#add-plugin-btn").addEventListener("click", () => openPluginModal(null));
  $("#plugin-save").addEventListener("click", savePlugin);
  $("#config-save").addEventListener("click", saveConfig);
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
