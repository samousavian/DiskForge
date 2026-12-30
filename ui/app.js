import { CushionTreemap } from "./treemap.js";

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const ROW_HEIGHT = 32;

const state = {
  hasScan: false,
  isScanning: false,
  isAdmin: false,
  volumes: [],
  activeRootPath: "",
  totalRows: 0,
  viewportRows: [],
  viewportOffset: 0,
  selectedId: null,
  selectedRow: null,
  treemapZoomId: 0,
  treemapBreadcrumbs: [],
  // Map<nodeId, { id, name, full_path, allocated_size, is_dir }>
  basket: new Map(),
  filter: {
    show_hidden: true,
    show_files: true,
    min_size_bytes: 0,
    search_query: "",
    sort_by: "allocated",
    sort_desc: true,
  },
  insightsCache: null,
  duplicatesCache: [],
};

// ============================================================================
// Formatting & Bidi-Safe Persian / Unicode Helpers
// ============================================================================

function escapeHtml(str) {
  return String(str ?? "")
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

function formatBytes(bytes) {
  const n = Number(bytes || 0);
  if (n <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB", "PB"];
  const idx = Math.min(units.length - 1, Math.floor(Math.log(n) / Math.log(1024)));
  const val = n / Math.pow(1024, idx);
  return `${val >= 100 || idx === 0 ? val.toFixed(0) : val >= 10 ? val.toFixed(1) : val.toFixed(2)} ${units[idx]}`;
}

function formatSignedBytes(delta) {
  const sign = delta > 0 ? "+" : delta < 0 ? "-" : "";
  return `${sign}${formatBytes(Math.abs(delta))}`;
}

function formatDate(unixSecs) {
  if (!unixSecs || unixSecs <= 0) return "—";
  const d = new Date(unixSecs * 1000);
  return d.toISOString().slice(0, 10);
}

/**
 * Renders a Windows file path (`D:\پروژه‌ها\ارشد\فایل.pdf`) keeping directory order strictly
 * left-to-right (`Drive \ Parent \ Child \ File`) while isolating each Persian/RTL name via `<bdi dir="auto">`.
 */
function renderBidiPathHtml(fullPath) {
  const clean = String(fullPath || "").replace(/^\\\\\?\\/, "");
  const parts = clean.split("\\").filter((p, idx) => p.length > 0 || idx === 0);
  return `<span class="bidi-path" dir="ltr">${parts
    .map((part) => `<bdi dir="auto">${escapeHtml(part)}</bdi>`)
    .join('<span class="path-sep">\\</span>')}</span>`;
}

function toast(msg, isError = false) {
  const wrap = document.getElementById("toast-container");
  const el = document.createElement("div");
  el.className = `toast${isError ? " error" : ""}`;
  el.innerHTML = `<bdi dir="auto">${escapeHtml(msg)}</bdi>`;
  wrap.appendChild(el);
  setTimeout(() => el.remove(), isError ? 6000 : 3600);
}

// ============================================================================
// Initialization & Tauri Events
// ============================================================================

let treemap = null;
let scrollRaf = null;
let searchDebounce = null;
let liveRefreshTimer = null;

async function init() {
  treemap = new CushionTreemap(
    document.getElementById("treemap-canvas"),
    document.getElementById("treemap-tooltip"),
    {
      formatBytes,
      escapeHtml,
      onSelect: async (node) => {
        if (node.ext === "_other") return;
        state.selectedId = node.id;
        await invoke("reveal_node_in_tree", { nodeId: node.id }).catch(() => {});
        await refreshTreeViewport();
      },
      onZoom: async (dirId) => {
        state.treemapZoomId = dirId;
        await refreshTreemap();
      },
      onContextMenu: (node, x, y) => {
        if (node.ext === "_other") return;
        openContextMenuForNode(
          {
            id: node.id,
            name: node.name,
            full_path: "",
            allocated_size: node.allocated_size,
            is_dir: node.is_dir,
          },
          x,
          y
        );
      },
    }
  );

  bindUiControls();

  await listen("scan-progress", (ev) => {
    const p = ev.payload;
    document.getElementById("prog-engine").textContent = p.engine;
    document.getElementById("prog-counts").textContent = `${Number(p.files_scanned).toLocaleString()} files · ${Number(p.dirs_scanned).toLocaleString()} dirs`;
    document.getElementById("prog-elapsed").textContent = `${(p.elapsed_ms / 1000).toFixed(1)}s`;
    document.getElementById("prog-phase").textContent = p.phase || "";
  });

  await listen("arena-live-updated", () => {
    if (!state.hasScan || state.isScanning) return;
    clearTimeout(liveRefreshTimer);
    liveRefreshTimer = setTimeout(() => {
      refreshTreeViewport();
      refreshTreemap();
    }, 350);
  });

  const sys = await invoke("get_system_status");
  applySystemStatus(sys);

  if (sys.startup_path) {
    document.getElementById("scan-path-input").value = sys.startup_path;
    await runScan(sys.startup_path);
  } else if (sys.volumes.length > 0) {
    document.getElementById("scan-path-input").value = sys.volumes[0].root;
  }
}

function applySystemStatus(sys) {
  state.isAdmin = sys.is_admin;
  state.volumes = sys.volumes || [];
  const badge = document.getElementById("admin-badge");
  const btnElev = document.getElementById("btn-elevate");
  if (sys.is_admin) {
    badge.textContent = "Administrator ($MFT Ready)";
    badge.className = "badge badge-emerald";
    btnElev.classList.add("hidden");
  } else {
    badge.textContent = "Standard User";
    badge.className = "badge badge-muted";
    btnElev.classList.remove("hidden");
  }
  document.getElementById("chk-ctx-menu").checked = !!sys.context_menu_enabled;
  renderVolumesStrip();
}

function renderVolumesStrip() {
  const strip = document.getElementById("volumes-strip");
  strip.innerHTML = state.volumes
    .map((v) => {
      const pct = v.total_bytes > 0 ? Math.min(100, (v.used_bytes / v.total_bytes) * 100) : 0;
      const level = pct >= 92 ? "crit" : pct >= 80 ? "warn" : "";
      const active = state.activeRootPath.toLowerCase() === v.root.toLowerCase() ? "active" : "";
      const subLabel = v.label || v.drive_kind;
      return `
        <div class="vol-card ${active}" data-root="${escapeHtml(v.root)}">
          <div class="vol-top">
            <span class="vol-title" dir="ltr"><span>${escapeHtml(v.root)}</span> (<bdi dir="auto">${escapeHtml(subLabel)}</bdi>)</span>
            <span class="vol-fs">${escapeHtml(v.fs_type || v.drive_kind)}</span>
          </div>
          <div class="vol-meter"><div class="vol-fill ${level}" style="width:${pct.toFixed(1)}%"></div></div>
          <div class="vol-sub">
            <span><strong>${formatBytes(v.free_bytes)}</strong> free</span>
            <span>${formatBytes(v.total_bytes)} (${pct.toFixed(0)}%)</span>
          </div>
        </div>
      `;
    })
    .join("");

  strip.querySelectorAll(".vol-card").forEach((card) => {
    card.addEventListener("click", () => {
      const root = card.dataset.root;
      document.getElementById("scan-path-input").value = root;
      runScan(root);
    });
  });
}

// ============================================================================
// Scanning & Virtualized Tree Viewport
// ============================================================================

async function runScan(targetPath) {
  const path = (targetPath ?? document.getElementById("scan-path-input").value).trim();
  if (!path) {
    toast("Please choose a drive or folder path to scan.", true);
    return;
  }

  state.isScanning = true;
  state.insightsCache = null;
  state.duplicatesCache = [];
  state.basket.clear();
  updateBasketBar();

  document.getElementById("btn-scan").classList.add("hidden");
  document.getElementById("btn-cancel").classList.remove("hidden");
  document.getElementById("scan-progress-bar").classList.remove("hidden");

  try {
    const preferMft = document.getElementById("chk-prefer-mft").checked;
    const vp = await invoke("start_scan", { path, preferMft });
    state.hasScan = true;
    state.activeRootPath = vp.root_path;
    state.treemapZoomId = 0;
    state.selectedId = 0;
    document.getElementById("tree-empty").classList.add("hidden");
    document.getElementById("status-live").classList.remove("hidden");

    const vols = await invoke("refresh_volumes").catch(() => state.volumes);
    state.volumes = vols;
    renderVolumesStrip();

    document.getElementById("tree-viewport").scrollTop = 0;
    await refreshTreeViewport();
    await refreshTreemap();

    // Refresh active secondary tab if open
    const activeTab = document.querySelector(".tab.active")?.dataset.tab;
    if (activeTab === "bloat" || activeTab === "cold") await loadInsightsTab();
    if (activeTab === "snapshots") await loadSnapshotsTab();

    toast(`Scanned ${vp.root_files.toLocaleString()} files in ${(vp.scan_duration_ms / 1000).toFixed(2)}s (${vp.scan_engine})`);
  } catch (err) {
    toast(String(err), true);
  } finally {
    state.isScanning = false;
    document.getElementById("btn-scan").classList.remove("hidden");
    document.getElementById("btn-cancel").classList.add("hidden");
    document.getElementById("scan-progress-bar").classList.add("hidden");
  }
}

async function refreshTreeViewport() {
  if (!state.hasScan) return;
  const vpEl = document.getElementById("tree-viewport");
  const visibleCount = Math.ceil((vpEl.clientHeight || 600) / ROW_HEIGHT) + 18;
  const firstRow = Math.max(0, Math.floor(vpEl.scrollTop / ROW_HEIGHT) - 6);

  try {
    const resp = await invoke("get_tree_viewport", {
      offset: firstRow,
      limit: visibleCount,
      filter: state.filter,
    });
    state.totalRows = resp.total_rows;
    state.viewportOffset = firstRow;
    state.viewportRows = resp.rows;

    document.getElementById("tree-spacer").style.height = `${resp.total_rows * ROW_HEIGHT}px`;
    renderVisibleTreeRows(firstRow, resp.rows);
    updateStatusBar(resp);
  } catch (err) {
    toast(String(err), true);
  }
}

function updateStatusBar(resp) {
  document.getElementById("status-root").innerHTML = `Root: ${renderBidiPathHtml(resp.root_path)}`;
  document.getElementById("status-totals").textContent =
    `Disk: ${formatBytes(resp.root_allocated)} · Logical: ${formatBytes(resp.root_logical)} · ${resp.root_files.toLocaleString()} files · ${resp.root_dirs.toLocaleString()} folders`;
  document.getElementById("status-engine").textContent =
    `${resp.scan_engine} (${(resp.scan_duration_ms / 1000).toFixed(2)}s)`;
}

function renderVisibleTreeRows(offset, rows) {
  const container = document.getElementById("tree-rows");
  container.style.transform = `translateY(${offset * ROW_HEIGHT}px)`;

  container.innerHTML = rows
    .map((r) => {
      const isSelected = r.id === state.selectedId ? "selected" : "";
      const isStaged = state.basket.has(r.id) ? "staged" : "";
      const hiddenCls = r.is_hidden || r.is_system ? "is-hidden-node" : "";
      const indentPx = Math.min(r.depth * 16, 360);

      let twisty = `<span class="twisty" style="visibility:hidden">▶</span>`;
      if (r.is_dir && r.has_children) {
        twisty = `<span class="twisty" data-toggle="${r.id}">${r.is_expanded ? "▼" : "▶"}</span>`;
      }

      let icon = r.is_dir ? "📁" : "📄";
      if (r.is_reparse) icon = "🔗";
      else if (r.is_cloud) icon = "☁️";
      else if (r.id === 0) icon = "💽";

      const tags = [];
      if (r.is_reparse) tags.push(`<span class="node-tag tag-junc" title="NTFS Junction / Symlink (not traversed to prevent loops)">JUNCTION</span>`);
      if (r.is_hidden) tags.push(`<span class="node-tag">HIDDEN</span>`);
      if (r.is_system) tags.push(`<span class="node-tag tag-sys">SYS</span>`);
      if (r.is_cloud) tags.push(`<span class="node-tag tag-cloud" title="Cloud placeholder">CLOUD</span>`);
      if (r.is_hardlink_dup) tags.push(`<span class="node-tag" title="Shared NTFS Hard Link (0 extra disk clusters)">HARDLINK</span>`);
      if (r.has_ads) tags.push(`<span class="node-tag tag-ads" title="Contains hidden NTFS Alternate Data Streams (+${formatBytes(r.ads_bytes)})">ADS</span>`);

      const pct = Math.min(100, Math.max(0, r.percent_of_parent || 0));
      const hotCls = pct >= 50 ? "hot" : "";
      const itemsStr = r.is_dir ? r.file_count.toLocaleString() : "1";

      const checkHtml =
        r.id === 0
          ? ""
          : `<input type="checkbox" class="row-stage-chk" data-id="${r.id}" ${state.basket.has(r.id) ? "checked" : ""} />`;

      const quickActions =
        r.id === 0
          ? `<button class="icon-btn" data-act="explorer" data-id="${r.id}" title="Open in Explorer">📂</button>`
          : `
            <button class="icon-btn" data-act="explorer" data-id="${r.id}" title="Reveal in Explorer">📂</button>
            <button class="icon-btn" data-act="move" data-id="${r.id}" title="Move To Folder…">📁</button>
            ${r.is_dir && !r.is_reparse ? `<button class="icon-btn" data-act="movelink" data-id="${r.id}" title="Move & Link (NTFS Junction)…">🔗</button>` : ""}
            <button class="icon-btn" data-act="recycle" data-id="${r.id}" title="Send to Recycle Bin">🗑</button>
          `;

      return `
        <div class="tree-row ${isSelected} ${isStaged} ${hiddenCls}" data-id="${r.id}">
          <div class="col-check">${checkHtml}</div>
          <div class="col-name" style="padding-left:${indentPx}px" title="${escapeHtml(r.full_path)}">
            ${twisty}
            <span class="node-icon">${icon}</span>
            <bdi class="node-name-bdi" dir="auto">${escapeHtml(r.name)}</bdi>
            ${tags.join("")}
          </div>
          <div class="col-bar">
            <div class="pct-track"><div class="pct-fill ${hotCls}" style="width:${pct.toFixed(1)}%"></div></div>
            <span class="pct-text">${pct >= 10 ? pct.toFixed(0) : pct.toFixed(1)}%</span>
          </div>
          <div class="col-alloc">${formatBytes(r.allocated_size)}</div>
          <div class="col-logic">${formatBytes(r.logical_size)}</div>
          <div class="col-files">${itemsStr}</div>
          <div class="col-mtime">${formatDate(r.last_write_unix)}</div>
          <div class="col-actions">${quickActions}</div>
        </div>
      `;
    })
    .join("");
}

async function refreshTreemap() {
  if (!state.hasScan) return;
  const layoutMode = document.getElementById("layout-mode-select").value;
  if (layoutMode === "tree") return;

  try {
    const resp = await invoke("get_treemap_data", {
      zoomRootId: state.treemapZoomId,
      showHidden: state.filter.show_hidden,
    });
    state.treemapZoomId = resp.zoom_root_id;
    state.treemapBreadcrumbs = resp.breadcrumbs;
    treemap.setData(resp);

    const bcEl = document.getElementById("treemap-breadcrumbs");
    bcEl.innerHTML = resp.breadcrumbs
      .map(
        (b, idx) =>
          `${idx > 0 ? '<span class="muted">›</span>' : ""}<button class="crumb ${idx === resp.breadcrumbs.length - 1 ? "active" : ""}" data-zoom="${b.id}"><bdi dir="auto">${escapeHtml(b.name)}</bdi></button>`
      )
      .join("");
    bcEl.querySelectorAll(".crumb").forEach((btn) => {
      btn.addEventListener("click", () => {
        state.treemapZoomId = Number(btn.dataset.zoom);
        refreshTreemap();
      });
    });
  } catch (err) {
    toast(String(err), true);
  }
}

// ============================================================================
// Staging Basket & File Operations (Recycle / Delete / Move / Move & Link)
// ============================================================================

function toggleStageItem(rowObj) {
  if (!rowObj || rowObj.id === 0) return;
  if (state.basket.has(rowObj.id)) {
    state.basket.delete(rowObj.id);
  } else {
    state.basket.set(rowObj.id, {
      id: rowObj.id,
      name: rowObj.name,
      full_path: rowObj.full_path,
      allocated_size: rowObj.allocated_size,
      is_dir: rowObj.is_dir,
      is_reparse: !!rowObj.is_reparse,
    });
  }
  updateBasketBar();
  renderVisibleTreeRows(state.viewportOffset, state.viewportRows);
}

function updateBasketBar() {
  const bar = document.getElementById("staging-bar");
  if (state.basket.size === 0) {
    bar.classList.add("hidden");
    return;
  }
  bar.classList.remove("hidden");
  let sum = 0;
  for (const item of state.basket.values()) {
    sum += Number(item.allocated_size || 0);
  }
  document.getElementById("basket-count").textContent = `${state.basket.size} item${state.basket.size > 1 ? "s" : ""} staged`;
  document.getElementById("basket-bytes").textContent = formatBytes(sum);
}

async function runActionOnNodes(items, actionKind) {
  if (!items || items.length === 0) return;
  const ids = items.map((i) => i.id);

  if (actionKind === "move" || actionKind === "move_and_link") {
    if (actionKind === "move_and_link" && items.some((i) => !i.is_dir)) {
      toast("'Move & Link' (NTFS Directory Junction) works on folders only.", true);
      return;
    }
    const title =
      actionKind === "move_and_link"
        ? "Select Destination Folder (Original Path Will Become an NTFS Junction)"
        : "Select Destination Folder for Move";
    const destDir = await invoke("browse_folder", { title });
    if (!destDir) return;
    await executeBatchBackend(ids, actionKind, destDir);
    return;
  }

  if (actionKind === "permanent_delete") {
    const totalBytes = items.reduce((a, i) => a + Number(i.allocated_size || 0), 0);
    showModal(
      "Confirm Permanent Deletion",
      `
        <p>You are about to <strong>permanently delete ${items.length} item(s)</strong> (${formatBytes(totalBytes)}), bypassing the Recycle Bin:</p>
        <div style="max-height:190px;overflow-y:auto;background:var(--bg-0);padding:8px;border-radius:6px;border:1px solid var(--border)">
          ${items.slice(0, 25).map((i) => `<div style="margin-bottom:4px">${renderBidiPathHtml(i.full_path || i.name)} <span class="muted">(${formatBytes(i.allocated_size)})</span></div>`).join("")}
          ${items.length > 25 ? `<div class="muted">…and ${items.length - 25} more</div>` : ""}
        </div>
        <p class="muted">Note: Any NTFS Junctions/Symlinks will safely remove only the link stub without deleting target data.</p>
      `,
      [
        { label: "Cancel", cls: "btn-ghost", onClick: closeModal },
        {
          label: "Delete Permanently",
          cls: "btn-danger",
          onClick: async () => {
            closeModal();
            await executeBatchBackend(ids, "permanent_delete", null);
          },
        },
      ]
    );
    return;
  }

  // Default: Safe Windows Recycle Bin
  await executeBatchBackend(ids, "recycle", null);
}

async function executeBatchBackend(nodeIds, action, destinationDir) {
  try {
    const summary = await invoke("execute_batch_action", {
      nodeIds,
      action,
      destinationDir,
    });

    for (const out of summary.outcomes) {
      if (out.success) {
        state.basket.delete(out.node_id);
      }
    }
    updateBasketBar();

    const vols = await invoke("refresh_volumes").catch(() => state.volumes);
    state.volumes = vols;
    renderVolumesStrip();

    await refreshTreeViewport();
    await refreshTreemap();

    if (summary.failed > 0) {
      const firstErr = summary.outcomes.find((o) => !o.success);
      toast(
        `Completed ${summary.succeeded}, failed ${summary.failed}: ${firstErr ? firstErr.message : ""}`,
        true
      );
    } else {
      toast(`Success: ${summary.succeeded} item(s) processed (${formatBytes(summary.bytes_reclaimed)} reclaimed).`);
    }
  } catch (err) {
    toast(String(err), true);
  }
}

// ============================================================================
// Inspector, ADS Streams, Rename & Locked File Restart Manager Modals
// ============================================================================

async function showNodeInspector(nodeId) {
  try {
    const info = await invoke("inspect_node", { nodeId });
    const adsHtml =
      info.ads_streams.length === 0
        ? `<span class="muted">None (standard primary ::$DATA stream only)</span>`
        : info.ads_streams
            .map(
              (s) =>
                `<div><code>${escapeHtml(s.stream_name)}</code> — <strong>${formatBytes(s.size_bytes)}</strong></div>`
            )
            .join("");

    const flags = [
      info.is_dir ? "Directory" : "File",
      info.is_hidden ? "Hidden" : null,
      info.is_system ? "System" : null,
      info.is_reparse ? "NTFS Reparse Point / Junction" : null,
      info.is_cloud ? "Cloud Placeholder" : null,
      info.is_hardlink_dup ? "Shared Hard Link" : null,
    ]
      .filter(Boolean)
      .join(" · ");

    showModal(
      "Item Properties & NTFS Alternate Data Streams",
      `
        <div class="kv-grid">
          <div class="k">Name</div><div><bdi dir="auto"><strong>${escapeHtml(info.name)}</strong></bdi></div>
          <div class="k">Full Path</div><div>${renderBidiPathHtml(info.full_path)}</div>
          <div class="k">Attributes</div><div>${escapeHtml(flags)}</div>
          <div class="k">Size on Disk</div><div><strong>${formatBytes(info.allocated_size)}</strong> (${info.allocated_size.toLocaleString()} bytes)</div>
          <div class="k">Logical Size</div><div>${formatBytes(info.logical_size)} (${info.logical_size.toLocaleString()} bytes)</div>
          ${info.is_dir ? `<div class="k">Contents</div><div>${info.file_count.toLocaleString()} files, ${info.dir_count.toLocaleString()} subfolders</div>` : ""}
          <div class="k">Last Modified</div><div>${formatDate(info.last_write_unix)}</div>
          <div class="k">Alternate Streams</div><div>${adsHtml}</div>
        </div>
      `,
      [
        {
          label: "Inspect File Locks",
          cls: "btn-ghost",
          onClick: () => {
            closeModal();
            showFileLocksModal(nodeId);
          },
        },
        { label: "Close", cls: "btn-primary", onClick: closeModal },
      ]
    );
  } catch (err) {
    toast(String(err), true);
  }
}

async function showFileLocksModal(nodeId) {
  try {
    const procs = await invoke("check_file_locks", { nodeId });
    if (procs.length === 0) {
      showModal(
        "Windows Restart Manager — Lock Check",
        `<p class="text-emerald">✓ No running processes are currently locking this item.</p>`,
        [{ label: "Close", cls: "btn-primary", onClick: closeModal }]
      );
      return;
    }

    const rowsHtml = procs
      .map(
        (p) => `
        <tr>
          <td><code>${p.pid}</code></td>
          <td><bdi dir="auto"><strong>${escapeHtml(p.app_name || p.service_name || "Process")}</strong></bdi></td>
          <td>${escapeHtml(p.app_kind)}</td>
          <td><button class="btn btn-xs btn-danger btn-kill-pid" data-pid="${p.pid}">Terminate Process</button></td>
        </tr>
      `
      )
      .join("");

    showModal(
      "Processes Locking This File / Folder",
      `
        <p class="muted">Detected via Windows Restart Manager (<code>RmGetList</code>):</p>
        <table class="data-table">
          <thead><tr><th>PID</th><th>Application</th><th>Type</th><th>Action</th></tr></thead>
          <tbody>${rowsHtml}</tbody>
        </table>
      `,
      [{ label: "Close", cls: "btn-ghost", onClick: closeModal }]
    );

    document.querySelectorAll(".btn-kill-pid").forEach((btn) => {
      btn.addEventListener("click", async () => {
        const pid = Number(btn.dataset.pid);
        try {
          await invoke("kill_locking_process", { pid });
          toast(`Terminated PID ${pid}`);
          showFileLocksModal(nodeId);
        } catch (err) {
          toast(String(err), true);
        }
      });
    });
  } catch (err) {
    toast(String(err), true);
  }
}

function showRenameModal(rowObj) {
  if (!rowObj || rowObj.id === 0) return;
  showModal(
    "Rename File or Folder",
    `
      <label class="muted">New name (supports English &amp; Persian Unicode characters):</label>
      <input id="rename-modal-input" type="text" dir="auto" value="${escapeHtml(rowObj.name)}" style="width:100%;padding:8px" />
    `,
    [
      { label: "Cancel", cls: "btn-ghost", onClick: closeModal },
      {
        label: "Save Name",
        cls: "btn-primary",
        onClick: async () => {
          const newName = document.getElementById("rename-modal-input").value.trim();
          if (!newName || newName === rowObj.name) {
            closeModal();
            return;
          }
          try {
            await invoke("rename_node_item", { nodeId: rowObj.id, newName });
            closeModal();
            await refreshTreeViewport();
            await refreshTreemap();
            toast(`Renamed to "${newName}"`);
          } catch (err) {
            toast(String(err), true);
          }
        },
      },
    ]
  );
  setTimeout(() => document.getElementById("rename-modal-input")?.select(), 30);
}

// ============================================================================
// Secondary Tabs: Smart Bloat, Cold Data, BLAKE3 Duplicates, Snapshots Diff
// ============================================================================

async function loadInsightsTab() {
  if (!state.hasScan) return;
  const coldMinSizeMb = Math.max(1, Number(document.getElementById("cold-min-mb").value || 100));
  const coldMinDays = Math.max(0, Number(document.getElementById("cold-min-days").value || 90));

  try {
    const report = await invoke("get_insights_report", { coldMinSizeMb, coldMinDays });
    state.insightsCache = report;
    renderBloatTable(report.bloat_items);
    renderExtensionsAndCold(report.extensions, report.cold_files);
  } catch (err) {
    toast(String(err), true);
  }
}

function renderBloatTable(items) {
  const tbody = document.getElementById("bloat-tbody");
  if (!items || items.length === 0) {
    tbody.innerHTML = `<tr><td colspan="8" class="muted" style="text-align:center;padding:24px">No large dev artifacts or system bloat found in current scan.</td></tr>`;
    return;
  }

  tbody.innerHTML = items
    .map(
      (b) => `
      <tr>
        <td>${b.category === "Windows System Reserve" ? "" : `<input type="checkbox" class="bloat-chk" data-id="${b.node_id}" />`}</td>
        <td><span class="badge badge-cyan">${escapeHtml(b.category)}</span></td>
        <td>
          <div><strong><bdi dir="auto">${escapeHtml(b.name)}</bdi></strong></div>
          <div class="muted">${renderBidiPathHtml(b.full_path)}</div>
        </td>
        <td><strong>${formatBytes(b.allocated_size)}</strong></td>
        <td>${b.file_count.toLocaleString()}</td>
        <td>${b.days_old}d</td>
        <td class="muted">${escapeHtml(b.action_hint)}</td>
        <td>
          <div class="inline-controls">
            <button class="btn btn-xs btn-ghost" data-bloat-open="${b.node_id}">📂</button>
            ${
              b.is_vhdx
                ? `<button class="btn btn-xs btn-cyan" data-compact-vhdx="${b.node_id}">🗜 Compact VHDX</button>`
                : b.category === "AI Model Cache"
                  ? `<button class="btn btn-xs btn-cyan" data-movelink-bloat="${b.node_id}">🔗 Move &amp; Link</button>`
                  : b.category !== "Windows System Reserve"
                    ? `<button class="btn btn-xs btn-amber" data-recycle-bloat="${b.node_id}">🗑 Recycle</button>`
                    : ""
            }
          </div>
        </td>
      </tr>
    `
    )
    .join("");

  tbody.querySelectorAll("[data-bloat-open]").forEach((btn) =>
    btn.addEventListener("click", () => invoke("open_in_explorer", { nodeId: Number(btn.dataset.bloatOpen) }).catch((e) => toast(e, true)))
  );
  tbody.querySelectorAll("[data-recycle-bloat]").forEach((btn) =>
    btn.addEventListener("click", async () => {
      const id = Number(btn.dataset.recycleBloat);
      const item = items.find((x) => x.node_id === id);
      if (item) {
        await runActionOnNodes([{ id, name: item.name, full_path: item.full_path, allocated_size: item.allocated_size, is_dir: true }], "recycle");
        await loadInsightsTab();
      }
    })
  );
  tbody.querySelectorAll("[data-movelink-bloat]").forEach((btn) =>
    btn.addEventListener("click", async () => {
      const id = Number(btn.dataset.movelinkBloat);
      const item = items.find((x) => x.node_id === id);
      if (item) {
        await runActionOnNodes([{ id, name: item.name, full_path: item.full_path, allocated_size: item.allocated_size, is_dir: true }], "move_and_link");
        await loadInsightsTab();
      }
    })
  );
  tbody.querySelectorAll("[data-compact-vhdx]").forEach((btn) =>
    btn.addEventListener("click", async () => {
      const id = Number(btn.dataset.compactVhdx);
      btn.disabled = true;
      btn.textContent = "Compacting…";
      try {
        const saved = await invoke("compact_vhdx", { nodeId: id });
        toast(`VHDX compacted! Reclaimed ${formatBytes(saved)}.`);
        await refreshTreeViewport();
        await loadInsightsTab();
      } catch (err) {
        toast(String(err), true);
      } finally {
        btn.disabled = false;
        btn.textContent = "🗜 Compact VHDX";
      }
    })
  );
}

function renderExtensionsAndCold(extensions, coldFiles) {
  const extBody = document.getElementById("ext-tbody");
  extBody.innerHTML = extensions
    .map((e) => {
      const label = e.ext === "_noext" ? "(no extension)" : `.${e.ext}`;
      return `
        <tr class="ext-filter-row" data-ext="${escapeHtml(e.ext)}" style="cursor:pointer">
          <td><strong>${escapeHtml(label)}</strong></td>
          <td>${e.percent_of_root.toFixed(1)}%</td>
          <td><strong>${formatBytes(e.allocated_size)}</strong></td>
          <td class="muted">${e.file_count.toLocaleString()}</td>
        </tr>
      `;
    })
    .join("");

  extBody.querySelectorAll(".ext-filter-row").forEach((tr) => {
    tr.addEventListener("click", () => {
      const ext = tr.dataset.ext;
      if (ext === "_noext") return;
      document.getElementById("search-input").value = `.${ext}`;
      state.filter.search_query = `.${ext}`;
      switchTab("explorer");
      refreshTreeViewport();
    });
  });

  const coldBody = document.getElementById("cold-tbody");
  if (!coldFiles || coldFiles.length === 0) {
    coldBody.innerHTML = `<tr><td colspan="4" class="muted" style="text-align:center;padding:24px">No files matching age and minimum size thresholds.</td></tr>`;
    return;
  }

  coldBody.innerHTML = coldFiles
    .map(
      (f) => `
      <tr>
        <td>
          <div><strong><bdi dir="auto">${escapeHtml(f.name)}</bdi></strong></div>
          <div class="muted">${renderBidiPathHtml(f.full_path)}</div>
        </td>
        <td><strong>${formatBytes(f.allocated_size)}</strong></td>
        <td>${f.days_untouched} days (${formatDate(f.last_write_unix)})</td>
        <td>
          <div class="inline-controls">
            <button class="btn btn-xs btn-ghost" data-cold-stage="${f.node_id}">＋ Basket</button>
            <button class="btn btn-xs btn-ghost" data-cold-move="${f.node_id}">📁 Move</button>
            <button class="btn btn-xs btn-ghost" data-cold-open="${f.node_id}">📂</button>
          </div>
        </td>
      </tr>
    `
    )
    .join("");

  coldBody.querySelectorAll("[data-cold-open]").forEach((b) =>
    b.addEventListener("click", () => invoke("open_in_explorer", { nodeId: Number(b.dataset.coldOpen) }).catch((e) => toast(e, true)))
  );
  coldBody.querySelectorAll("[data-cold-stage]").forEach((b) =>
    b.addEventListener("click", () => {
      const f = coldFiles.find((x) => x.node_id === Number(b.dataset.coldStage));
      if (f) {
        toggleStageItem({ id: f.node_id, name: f.name, full_path: f.full_path, allocated_size: f.allocated_size, is_dir: false });
        toast(`Staged "${f.name}"`);
      }
    })
  );
  coldBody.querySelectorAll("[data-cold-move]").forEach((b) =>
    b.addEventListener("click", async () => {
      const f = coldFiles.find((x) => x.node_id === Number(b.dataset.coldMove));
      if (f) {
        await runActionOnNodes([{ id: f.node_id, name: f.name, full_path: f.full_path, allocated_size: f.allocated_size, is_dir: false }], "move");
        await loadInsightsTab();
      }
    })
  );
}

async function runDuplicatesScan() {
  if (!state.hasScan) {
    toast("Run a disk/folder scan first.", true);
    return;
  }
  const minSizeMb = Math.max(1, Number(document.getElementById("dup-min-mb").value || 5));
  const btn = document.getElementById("btn-run-dups");
  btn.disabled = true;
  btn.textContent = "Hashing with BLAKE3…";

  try {
    const groups = await invoke("scan_duplicates", { minSizeMb });
    state.duplicatesCache = groups;
    renderDuplicates(groups);
  } catch (err) {
    toast(String(err), true);
  } finally {
    btn.disabled = false;
    btn.textContent = "Scan Duplicates";
  }
}

function renderDuplicates(groups) {
  const container = document.getElementById("dups-container");
  const summaryEl = document.getElementById("dups-summary");
  const btnStageExtras = document.getElementById("btn-stage-extra-dups");

  if (!groups || groups.length === 0) {
    summaryEl.classList.add("hidden");
    btnStageExtras.classList.add("hidden");
    container.innerHTML = `<div class="muted" style="text-align:center;padding:36px">No exact duplicate files found above the chosen size threshold.</div>`;
    return;
  }

  const totalWasted = groups.reduce((a, g) => a + g.wasted_bytes, 0);
  summaryEl.classList.remove("hidden");
  btnStageExtras.classList.remove("hidden");
  summaryEl.innerHTML = `Found <strong>${groups.length}</strong> duplicate sets wasting <strong>${formatBytes(totalWasted)}</strong> of physical disk space.`;

  container.innerHTML = groups
    .map(
      (g) => `
      <div class="dup-group">
        <div class="dup-head">
          <span>BLAKE3 <code>${g.hash_short}</code> · Each: <strong>${formatBytes(g.each_allocated)}</strong> (${g.entries.length} copies)</span>
          <span class="badge badge-amber">Wasted: ${formatBytes(g.wasted_bytes)}</span>
        </div>
        ${g.entries
          .map(
            (e, idx) => `
            <div class="dup-row">
              <div>
                ${idx === 0 ? `<span class="badge badge-emerald">KEEP</span> ` : `<span class="badge badge-muted">DUP #${idx}</span> `}
                ${renderBidiPathHtml(e.full_path)}
              </div>
              <div class="inline-controls">
                <button class="btn btn-xs btn-ghost" data-dup-open="${e.node_id}">📂</button>
                ${
                  idx > 0
                    ? `
                      <button class="btn btn-xs btn-cyan" data-dup-hardlink="${e.node_id}" data-keep="${g.entries[0].node_id}" title="Replace duplicate with NTFS Hard Link (keeps both file paths, uses 0 extra bytes!)">🔗 Hard-Link</button>
                      <button class="btn btn-xs btn-amber" data-dup-stage="${e.node_id}" data-size="${g.each_allocated}" data-name="${escapeHtml(e.name)}" data-path="${escapeHtml(e.full_path)}">＋ Basket</button>
                    `
                    : ""
                }
              </div>
            </div>
          `
          )
          .join("")}
      </div>
    `
    )
    .join("");

  container.querySelectorAll("[data-dup-open]").forEach((b) =>
    b.addEventListener("click", () => invoke("open_in_explorer", { nodeId: Number(b.dataset.dupOpen) }).catch((e) => toast(e, true)))
  );
  container.querySelectorAll("[data-dup-stage]").forEach((b) =>
    b.addEventListener("click", () => {
      toggleStageItem({
        id: Number(b.dataset.dupStage),
        name: b.dataset.name,
        full_path: b.dataset.path,
        allocated_size: Number(b.dataset.size),
        is_dir: false,
      });
      toast("Added duplicate copy to Staging Basket");
    })
  );
  container.querySelectorAll("[data-dup-hardlink]").forEach((b) =>
    b.addEventListener("click", async () => {
      const keepNodeId = Number(b.dataset.keep);
      const dupNodeId = Number(b.dataset.dupHardlink);
      try {
        const saved = await invoke("deduplicate_via_hardlink", { keepNodeId, dupNodeId });
        toast(`Replaced with NTFS Hard Link — reclaimed ${formatBytes(saved)}!`);
        b.disabled = true;
        b.textContent = "✓ Linked";
        await refreshTreeViewport();
      } catch (err) {
        toast(String(err), true);
      }
    })
  );
}

async function loadSnapshotsTab() {
  const snaps = await invoke("get_snapshots_list").catch(() => []);
  const tbody = document.getElementById("snapshots-tbody");
  if (snaps.length === 0) {
    tbody.innerHTML = `<tr><td colspan="4" class="muted" style="text-align:center;padding:20px">No saved snapshots yet. Scan a drive and click "Save Current Snapshot".</td></tr>`;
    return;
  }

  tbody.innerHTML = snaps
    .map(
      (s) => `
      <tr>
        <td><bdi dir="auto">${escapeHtml(s.file_name)}</bdi></td>
        <td>${formatDate(s.modified_unix)}</td>
        <td class="muted">${formatBytes(s.size_on_disk)}</td>
        <td>
          <div class="inline-controls">
            <button class="btn btn-xs btn-primary" data-snap-diff="${escapeHtml(s.file_path)}">Compare</button>
            <button class="btn btn-xs btn-danger" data-snap-del="${escapeHtml(s.file_path)}">✕</button>
          </div>
        </td>
      </tr>
    `
    )
    .join("");

  tbody.querySelectorAll("[data-snap-diff]").forEach((b) =>
    b.addEventListener("click", async () => {
      try {
        const rep = await invoke("compare_with_snapshot", { snapshotPath: b.dataset.snapDiff });
        renderSnapshotDiff(rep);
      } catch (err) {
        toast(String(err), true);
      }
    })
  );
  tbody.querySelectorAll("[data-snap-del]").forEach((b) =>
    b.addEventListener("click", async () => {
      await invoke("delete_snapshot_file", { snapshotPath: b.dataset.snapDel }).catch((e) => toast(e, true));
      await loadSnapshotsTab();
    })
  );
}

function renderSnapshotDiff(rep) {
  const head = document.getElementById("diff-headline");
  head.textContent = `Net Change: ${formatSignedBytes(rep.root_delta_bytes)} (${formatDate(rep.snapshot_unix)} → Now)`;
  head.className = `badge ${rep.root_delta_bytes > 0 ? "badge-amber" : "badge-emerald"}`;

  const box = document.getElementById("diff-results");
  const rows = [
    ...rep.top_grown.map((r) => ({ ...r, cls: "text-amber" })),
    ...rep.top_shrunk.map((r) => ({ ...r, cls: "text-emerald" })),
  ];

  if (rows.length === 0) {
    box.innerHTML = `<div class="muted" style="padding:24px;text-align:center">No folder size changes &ge; 1 MB since snapshot.</div>`;
    return;
  }

  box.innerHTML = `
    <table class="data-table">
      <thead><tr><th>Folder Hotspot</th><th>Delta</th><th>Before → Now</th></tr></thead>
      <tbody>
        ${rows
          .map(
            (r) => `
          <tr>
            <td>${renderBidiPathHtml(r.full_path)}</td>
            <td class="${r.cls}"><strong>${formatSignedBytes(r.delta_bytes)}</strong></td>
            <td class="muted">${formatBytes(r.before_bytes)} → ${formatBytes(r.after_bytes)}</td>
          </tr>
        `
          )
          .join("")}
      </tbody>
    </table>
  `;
}

// ============================================================================
// UI Event Bindings, Context Menu & Keyboard Navigation
// ============================================================================

let contextTargetNode = null;

function openContextMenuForNode(rowObj, x, y) {
  if (!rowObj) return;
  contextTargetNode = rowObj;
  const menu = document.getElementById("context-menu");
  const moveLinkBtn = document.getElementById("ctx-movelink");
  const vhdxBtn = document.getElementById("ctx-compact-vhdx");

  moveLinkBtn.classList.toggle("hidden", !rowObj.is_dir || !!rowObj.is_reparse || rowObj.id === 0);
  vhdxBtn.classList.toggle(
    "hidden",
    rowObj.is_dir || !String(rowObj.name || "").toLowerCase().endsWith(".vhdx")
  );

  menu.classList.remove("hidden");
  const mw = 245;
  const mh = 310;
  menu.style.left = `${Math.min(x, window.innerWidth - mw - 8)}px`;
  menu.style.top = `${Math.min(y, window.innerHeight - mh - 8)}px`;
}

function showModal(title, bodyHtml, buttons) {
  document.getElementById("modal-title").textContent = title;
  document.getElementById("modal-body").innerHTML = bodyHtml;
  const footer = document.getElementById("modal-footer");
  footer.innerHTML = "";
  for (const b of buttons) {
    const btn = document.createElement("button");
    btn.className = `btn ${b.cls || ""}`;
    btn.textContent = b.label;
    btn.addEventListener("click", b.onClick);
    footer.appendChild(btn);
  }
  document.getElementById("modal-backdrop").classList.remove("hidden");
}

function closeModal() {
  document.getElementById("modal-backdrop").classList.add("hidden");
}

function switchTab(tabName) {
  document.querySelectorAll(".tab").forEach((b) => b.classList.toggle("active", b.dataset.tab === tabName));
  document.querySelectorAll(".tab-view").forEach((v) => {
    const active = v.id === `view-${tabName}`;
    v.classList.toggle("active", active);
    v.classList.toggle("hidden", !active);
  });
  document.getElementById("explorer-filters").classList.toggle("hidden", tabName !== "explorer");

  if (tabName === "explorer") {
    refreshTreeViewport();
    refreshTreemap();
  } else if (tabName === "bloat" || tabName === "cold") {
    loadInsightsTab();
  } else if (tabName === "snapshots") {
    loadSnapshotsTab();
  }
}

function bindUiControls() {
  // Scan bar
  document.getElementById("btn-scan").addEventListener("click", () => runScan());
  document.getElementById("scan-path-input").addEventListener("keydown", (e) => {
    if (e.key === "Enter") runScan();
  });
  document.getElementById("btn-browse").addEventListener("click", async () => {
    const folder = await invoke("browse_folder", { title: "Choose Drive or Folder to Analyze" });
    if (folder) {
      document.getElementById("scan-path-input").value = folder;
      runScan(folder);
    }
  });
  document.getElementById("btn-cancel").addEventListener("click", () => invoke("cancel_active_task"));
  document.getElementById("btn-elevate").addEventListener("click", () =>
    invoke("elevate_app").catch((e) => toast(e, true))
  );
  document.getElementById("chk-ctx-menu").addEventListener("change", async (e) => {
    try {
      const enabled = await invoke("toggle_explorer_context_menu", { enabled: e.target.checked });
      toast(enabled ? "Added DiskForge to Windows Explorer right-click menu." : "Removed Explorer context menu entry.");
    } catch (err) {
      e.target.checked = !e.target.checked;
      toast(String(err), true);
    }
  });

  // Tabs
  document.querySelectorAll(".tab").forEach((btn) =>
    btn.addEventListener("click", () => switchTab(btn.dataset.tab))
  );

  // Explorer filters
  document.getElementById("search-input").addEventListener("input", (e) => {
    clearTimeout(searchDebounce);
    searchDebounce = setTimeout(() => {
      state.filter.search_query = e.target.value;
      document.getElementById("tree-viewport").scrollTop = 0;
      refreshTreeViewport();
    }, 160);
  });
  document.getElementById("min-size-select").addEventListener("change", (e) => {
    state.filter.min_size_bytes = Number(e.target.value);
    document.getElementById("tree-viewport").scrollTop = 0;
    refreshTreeViewport();
  });
  document.getElementById("layout-mode-select").addEventListener("change", (e) => {
    const ex = document.getElementById("view-explorer");
    ex.classList.remove("split-mode", "tree-only", "treemap-only");
    if (e.target.value === "tree") ex.classList.add("tree-only");
    else if (e.target.value === "treemap") ex.classList.add("treemap-only");
    else ex.classList.add("split-mode");
    refreshTreeViewport();
    refreshTreemap();
  });
  document.getElementById("chk-show-hidden").addEventListener("change", (e) => {
    state.filter.show_hidden = e.target.checked;
    refreshTreeViewport();
    refreshTreemap();
  });
  document.getElementById("chk-show-files").addEventListener("change", (e) => {
    state.filter.show_files = e.target.checked;
    refreshTreeViewport();
  });
  document.getElementById("btn-collapse-all").addEventListener("click", async () => {
    await invoke("collapse_all_nodes");
    document.getElementById("tree-viewport").scrollTop = 0;
    refreshTreeViewport();
  });

  // Sortable tree column headers
  document.querySelectorAll(".tree-header .sortable").forEach((col) => {
    col.addEventListener("click", () => {
      const field = col.dataset.sort;
      if (state.filter.sort_by === field) {
        state.filter.sort_desc = !state.filter.sort_desc;
      } else {
        state.filter.sort_by = field;
        state.filter.sort_desc = field !== "name";
      }
      document.querySelectorAll(".tree-header .sortable").forEach((c) => {
        const base = c.textContent.replace(/ [▲▼]$/, "");
        c.classList.toggle("active-sort", c === col);
        c.textContent = c === col ? `${base} ${state.filter.sort_desc ? "▼" : "▲"}` : base;
      });
      refreshTreeViewport();
    });
  });

  // Virtualized Tree Scroll + Delegated Row Clicks
  const vpEl = document.getElementById("tree-viewport");
  vpEl.addEventListener("scroll", () => {
    if (scrollRaf) return;
    scrollRaf = requestAnimationFrame(() => {
      scrollRaf = null;
      refreshTreeViewport();
    });
  });

  const rowsEl = document.getElementById("tree-rows");
  rowsEl.addEventListener("click", async (e) => {
    const toggleBtn = e.target.closest("[data-toggle]");
    if (toggleBtn) {
      e.stopPropagation();
      const id = Number(toggleBtn.dataset.toggle);
      const row = state.viewportRows.find((r) => r.id === id);
      if (row) {
        await invoke("set_node_expanded", {
          nodeId: id,
          expanded: !row.is_expanded,
          expandChildrenLevel: e.shiftKey,
        });
        await refreshTreeViewport();
      }
      return;
    }

    const chk = e.target.closest(".row-stage-chk");
    if (chk) {
      e.stopPropagation();
      const row = state.viewportRows.find((r) => r.id === Number(chk.dataset.id));
      toggleStageItem(row);
      return;
    }

    const actBtn = e.target.closest("[data-act]");
    if (actBtn) {
      e.stopPropagation();
      const id = Number(actBtn.dataset.id);
      const row = state.viewportRows.find((r) => r.id === id);
      if (!row) return;
      const act = actBtn.dataset.act;
      if (act === "explorer") invoke("open_in_explorer", { nodeId: id }).catch((err) => toast(err, true));
      else if (act === "recycle") runActionOnNodes([row], "recycle");
      else if (act === "move") runActionOnNodes([row], "move");
      else if (act === "movelink") runActionOnNodes([row], "move_and_link");
      return;
    }

    const rowEl = e.target.closest(".tree-row");
    if (rowEl) {
      const id = Number(rowEl.dataset.id);
      state.selectedId = id;
      state.selectedRow = state.viewportRows.find((r) => r.id === id) || null;
      treemap.setSelectedId(id);
      renderVisibleTreeRows(state.viewportOffset, state.viewportRows);
    }
  });

  rowsEl.addEventListener("dblclick", async (e) => {
    const rowEl = e.target.closest(".tree-row");
    if (!rowEl) return;
    const id = Number(rowEl.dataset.id);
    const row = state.viewportRows.find((r) => r.id === id);
    if (row && row.is_dir) {
      await invoke("set_node_expanded", {
        nodeId: id,
        expanded: !row.is_expanded,
        expandChildrenLevel: false,
      });
      state.treemapZoomId = id;
      await refreshTreeViewport();
      await refreshTreemap();
    }
  });

  rowsEl.addEventListener("contextmenu", (e) => {
    const rowEl = e.target.closest(".tree-row");
    if (!rowEl) return;
    e.preventDefault();
    const id = Number(rowEl.dataset.id);
    const row = state.viewportRows.find((r) => r.id === id);
    if (row) {
      state.selectedId = id;
      state.selectedRow = row;
      renderVisibleTreeRows(state.viewportOffset, state.viewportRows);
      openContextMenuForNode(row, e.clientX, e.clientY);
    }
  });

  // Keyboard shortcuts inside Tree Viewport
  vpEl.addEventListener("keydown", async (e) => {
    const idx = state.viewportRows.findIndex((r) => r.id === state.selectedId);
    const cur = idx >= 0 ? state.viewportRows[idx] : null;
    if (e.key === "ArrowDown" && idx + 1 < state.viewportRows.length) {
      e.preventDefault();
      const next = state.viewportRows[idx + 1];
      state.selectedId = next.id;
      state.selectedRow = next;
      treemap.setSelectedId(next.id);
      renderVisibleTreeRows(state.viewportOffset, state.viewportRows);
    } else if (e.key === "ArrowUp" && idx > 0) {
      e.preventDefault();
      const prev = state.viewportRows[idx - 1];
      state.selectedId = prev.id;
      state.selectedRow = prev;
      treemap.setSelectedId(prev.id);
      renderVisibleTreeRows(state.viewportOffset, state.viewportRows);
    } else if (e.key === "ArrowRight" && cur && cur.is_dir) {
      e.preventDefault();
      await invoke("set_node_expanded", { nodeId: cur.id, expanded: true, expandChildrenLevel: false });
      await refreshTreeViewport();
    } else if (e.key === "ArrowLeft" && cur) {
      e.preventDefault();
      if (cur.is_dir && cur.is_expanded) {
        await invoke("set_node_expanded", { nodeId: cur.id, expanded: false, expandChildrenLevel: false });
        await refreshTreeViewport();
      } else if (cur.parent_id !== null && cur.parent_id !== undefined) {
        state.selectedId = cur.parent_id;
        await refreshTreeViewport();
      }
    } else if (e.key === " " && cur && cur.id !== 0) {
      e.preventDefault();
      toggleStageItem(cur);
    } else if (e.key === "Delete" && cur && cur.id !== 0) {
      e.preventDefault();
      runActionOnNodes([cur], e.shiftKey ? "permanent_delete" : "recycle");
    } else if (e.key === "F2" && cur && cur.id !== 0) {
      e.preventDefault();
      showRenameModal(cur);
    }
  });

  // Treemap Up button
  document.getElementById("btn-treemap-up").addEventListener("click", () => {
    if (state.treemapBreadcrumbs.length >= 2) {
      state.treemapZoomId = state.treemapBreadcrumbs[state.treemapBreadcrumbs.length - 2].id;
      refreshTreemap();
    }
  });

  // Context Menu commands
  document.addEventListener("click", () => {
    document.getElementById("context-menu").classList.add("hidden");
  });
  document.querySelectorAll("#context-menu button[data-cmd]").forEach((btn) => {
    btn.addEventListener("click", async () => {
      const node = contextTargetNode;
      if (!node) return;
      const cmd = btn.dataset.cmd;
      if (cmd === "stage") toggleStageItem(node);
      else if (cmd === "explorer") invoke("open_in_explorer", { nodeId: node.id }).catch((e) => toast(e, true));
      else if (cmd === "terminal") invoke("open_in_terminal", { nodeId: node.id }).catch((e) => toast(e, true));
      else if (cmd === "move") runActionOnNodes([node], "move");
      else if (cmd === "movelink") runActionOnNodes([node], "move_and_link");
      else if (cmd === "rename") showRenameModal(node);
      else if (cmd === "locks") showFileLocksModal(node.id);
      else if (cmd === "inspect") showNodeInspector(node.id);
      else if (cmd === "recycle") runActionOnNodes([node], "recycle");
      else if (cmd === "permdelete") runActionOnNodes([node], "permanent_delete");
      else if (cmd === "compact-vhdx") {
        try {
          toast("Compacting VHDX virtual disk…");
          const saved = await invoke("compact_vhdx", { nodeId: node.id });
          toast(`Compacted VHDX — reclaimed ${formatBytes(saved)}!`);
          await refreshTreeViewport();
        } catch (err) {
          toast(String(err), true);
        }
      }
    });
  });

  // Staging Basket Bar buttons
  document.getElementById("btn-clear-basket").addEventListener("click", () => {
    state.basket.clear();
    updateBasketBar();
    renderVisibleTreeRows(state.viewportOffset, state.viewportRows);
  });
  document.getElementById("btn-view-basket").addEventListener("click", () => {
    const list = Array.from(state.basket.values());
    showModal(
      `Staged Items (${list.length})`,
      `<div style="max-height:300px;overflow-y:auto">${list
        .map(
          (i) =>
            `<div style="display:flex;justify-content:space-between;padding:5px 0;border-bottom:1px solid var(--border)">
              <span>${renderBidiPathHtml(i.full_path || i.name)}</span>
              <strong>${formatBytes(i.allocated_size)}</strong>
            </div>`
        )
        .join("")}</div>`,
      [{ label: "Close", cls: "btn-primary", onClick: closeModal }]
    );
  });
  document.getElementById("btn-batch-recycle").addEventListener("click", () =>
    runActionOnNodes(Array.from(state.basket.values()), "recycle")
  );
  document.getElementById("btn-batch-move").addEventListener("click", () =>
    runActionOnNodes(Array.from(state.basket.values()), "move")
  );
  document.getElementById("btn-batch-movelink").addEventListener("click", () =>
    runActionOnNodes(Array.from(state.basket.values()), "move_and_link")
  );
  document.getElementById("btn-batch-permdelete").addEventListener("click", () =>
    runActionOnNodes(Array.from(state.basket.values()), "permanent_delete")
  );

  // Secondary tab buttons
  document.getElementById("btn-refresh-bloat").addEventListener("click", loadInsightsTab);
  document.getElementById("chk-bloat-all").addEventListener("change", (e) => {
    document.querySelectorAll(".bloat-chk").forEach((c) => (c.checked = e.target.checked));
  });
  document.getElementById("btn-stage-all-bloat").addEventListener("click", () => {
    if (!state.insightsCache) return;
    let added = 0;
    document.querySelectorAll(".bloat-chk:checked").forEach((c) => {
      const id = Number(c.dataset.id);
      const b = state.insightsCache.bloat_items.find((x) => x.node_id === id);
      if (b && !state.basket.has(id)) {
        state.basket.set(id, {
          id,
          name: b.name,
          full_path: b.full_path,
          allocated_size: b.allocated_size,
          is_dir: !b.is_vhdx,
        });
        added++;
      }
    });
    updateBasketBar();
    toast(`Added ${added} item(s) to Staging Basket.`);
  });

  document.getElementById("btn-run-cold").addEventListener("click", loadInsightsTab);
  document.getElementById("btn-run-dups").addEventListener("click", runDuplicatesScan);
  document.getElementById("btn-stage-extra-dups").addEventListener("click", () => {
    let added = 0;
    for (const g of state.duplicatesCache) {
      for (let i = 1; i < g.entries.length; i++) {
        const e = g.entries[i];
        if (!state.basket.has(e.node_id)) {
          state.basket.set(e.node_id, {
            id: e.node_id,
            name: e.name,
            full_path: e.full_path,
            allocated_size: g.each_allocated,
            is_dir: false,
          });
          added++;
        }
      }
    }
    updateBasketBar();
    toast(`Staged ${added} extra duplicate file(s) in Basket.`);
  });

  document.getElementById("btn-save-snapshot").addEventListener("click", async () => {
    try {
      const label = document.getElementById("snap-label-input").value.trim() || null;
      const meta = await invoke("create_disk_snapshot", { label });
      document.getElementById("snap-label-input").value = "";
      toast(`Saved snapshot ${meta.file_name} (${formatBytes(meta.size_on_disk)})`);
      await loadSnapshotsTab();
    } catch (err) {
      toast(String(err), true);
    }
  });

  // Modal close
  document.getElementById("modal-close").addEventListener("click", closeModal);
  document.getElementById("modal-backdrop").addEventListener("click", (e) => {
    if (e.target.id === "modal-backdrop") closeModal();
  });
}

window.addEventListener("DOMContentLoaded", init);
