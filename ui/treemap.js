// Squarified Cushion Treemap Renderer (HiDPI HTML5 Canvas, Persian/Unicode safe)

const EXT_PALETTE = {
  // Video & Media
  mkv: "#38bdf8", mp4: "#0ea5e9", avi: "#0284c7", mov: "#38bdf8", webm: "#06b6d4",
  mp3: "#22d3ee", flac: "#0891b2", wav: "#67e8f9",
  // Archives & Disk Images
  zip: "#fbbf24", rar: "#f59e0b", "7z": "#d97706", tar: "#f59e0b", gz: "#fbbf24",
  iso: "#f97316", vhdx: "#ef4444", vhd: "#dc2626", vmdk: "#ef4444",
  // Executables, Libraries & Dev
  exe: "#818cf8", dll: "#6366f1", sys: "#4f46e5", msi: "#8b5cf6",
  rlib: "#a78bfa", pdb: "#c084fc", obj: "#7c3aed", pak: "#a855f7",
  // Documents & Data
  pdf: "#34d399", docx: "#10b981", pptx: "#059669", xlsx: "#10b981",
  db: "#2dd4bf", sqlite: "#14b8a6", json: "#6ee7b7", log: "#94a3b8",
  // AI Models
  gguf: "#f472b6", safetensors: "#ec4899", bin: "#db2777", onnx: "#f43f5e",
  // Special
  _dir: "#3b82f6",
  _other: "#475569",
  _noext: "#64748b",
};

function colorForNode(node) {
  if (node.is_reparse) return "#06b6d4";
  if (EXT_PALETTE[node.ext]) return EXT_PALETTE[node.ext];
  // Deterministic hue from extension string
  let h = 0;
  const s = node.ext || node.name;
  for (let i = 0; i < s.length; i++) h = ((h << 5) - h + s.charCodeAt(i)) | 0;
  const hue = Math.abs(h) % 360;
  return `hsl(${hue}, 62%, 52%)`;
}

export class CushionTreemap {
  constructor(canvas, tooltipEl, callbacks) {
    this.canvas = canvas;
    this.ctx = canvas.getContext("2d");
    this.tooltip = tooltipEl;
    this.cb = callbacks; // { onSelect, onZoom, onContextMenu, formatBytes, escapeHtml }
    this.data = null;
    this.hitRects = [];
    this.hoveredRect = null;
    this.selectedId = null;

    this._bindEvents();
  }

  _bindEvents() {
    const ro = new ResizeObserver(() => this.render());
    if (this.canvas.parentElement) {
      ro.observe(this.canvas.parentElement);
    }

    this.canvas.addEventListener("mousemove", (e) => {
      const rect = this.canvas.getBoundingClientRect();
      const x = e.clientX - rect.left;
      const y = e.clientY - rect.top;
      const hit = this._hitTest(x, y);
      if (hit !== this.hoveredRect) {
        this.hoveredRect = hit;
        this.render();
      }
      if (hit) {
        this._showTooltip(hit, x, y, rect.width, rect.height);
      } else {
        this.tooltip.classList.add("hidden");
      }
    });

    this.canvas.addEventListener("mouseleave", () => {
      this.hoveredRect = null;
      this.tooltip.classList.add("hidden");
      this.render();
    });

    this.canvas.addEventListener("click", (e) => {
      const rect = this.canvas.getBoundingClientRect();
      const hit = this._hitTest(e.clientX - rect.left, e.clientY - rect.top);
      if (hit && this.cb.onSelect) {
        this.selectedId = hit.node.id;
        this.render();
        this.cb.onSelect(hit.node);
      }
    });

    this.canvas.addEventListener("dblclick", (e) => {
      const rect = this.canvas.getBoundingClientRect();
      const hit = this._hitTest(e.clientX - rect.left, e.clientY - rect.top);
      if (hit && this.cb.onZoom) {
        const targetId = hit.topDirId ?? (hit.node.is_dir ? hit.node.id : null);
        if (targetId !== null && targetId !== undefined) {
          this.cb.onZoom(targetId);
        }
      }
    });

    this.canvas.addEventListener("contextmenu", (e) => {
      e.preventDefault();
      const rect = this.canvas.getBoundingClientRect();
      const hit = this._hitTest(e.clientX - rect.left, e.clientY - rect.top);
      if (hit && this.cb.onContextMenu) {
        this.selectedId = hit.node.id;
        this.render();
        this.cb.onContextMenu(hit.node, e.clientX, e.clientY);
      }
    });
  }

  setData(treemapResponse) {
    this.data = treemapResponse;
    this.hoveredRect = null;
    this.tooltip.classList.add("hidden");
    this.render();
  }

  setSelectedId(id) {
    this.selectedId = id;
    this.render();
  }

  _hitTest(x, y) {
    // Reverse iterate so deepest nested leaf tiles match before outer group frames
    for (let i = this.hitRects.length - 1; i >= 0; i--) {
      const r = this.hitRects[i];
      if (x >= r.x && x <= r.x + r.w && y >= r.y && y <= r.y + r.h) {
        return r;
      }
    }
    return null;
  }

  _showTooltip(hit, mx, my, cw, ch) {
    const n = hit.node;
    const esc = this.cb.escapeHtml;
    const fmt = this.cb.formatBytes;
    const kind = n.is_dir ? `Folder (${n.file_count.toLocaleString()} files)` : `File (${n.ext === "_noext" ? "no ext" : "." + n.ext})`;
    const parentNote = hit.parentName ? `<div class="muted">Inside: <bdi dir="auto">${esc(hit.parentName)}</bdi></div>` : "";
    this.tooltip.innerHTML = `
      <div style="font-weight:700;margin-bottom:3px"><bdi dir="auto">${esc(n.name)}</bdi></div>
      ${parentNote}
      <div>Size on Disk: <strong>${fmt(n.allocated_size)}</strong></div>
      <div class="muted">${kind}${n.is_dir ? " · Double-click to zoom in" : ""}</div>
    `;
    this.tooltip.classList.remove("hidden");
    const tw = Math.min(320, cw - 16);
    const left = mx + 14 + tw > cw ? Math.max(6, mx - tw - 10) : mx + 14;
    const top = my + 90 > ch ? Math.max(6, my - 80) : my + 14;
    this.tooltip.style.left = `${left}px`;
    this.tooltip.style.top = `${top}px`;
  }

  render() {
    const parent = this.canvas.parentElement;
    if (!parent) return;
    const w = parent.clientWidth;
    const h = parent.clientHeight;
    if (w <= 4 || h <= 4) return;

    const dpr = window.devicePixelRatio || 1;
    if (this.canvas.width !== Math.floor(w * dpr) || this.canvas.height !== Math.floor(h * dpr)) {
      this.canvas.width = Math.floor(w * dpr);
      this.canvas.height = Math.floor(h * dpr);
    }

    const ctx = this.ctx;
    ctx.save();
    ctx.scale(dpr, dpr);
    ctx.fillStyle = "#0b0f19";
    ctx.fillRect(0, 0, w, h);

    this.hitRects = [];

    if (!this.data || !this.data.children || this.data.children.length === 0) {
      ctx.fillStyle = "#8b9bb4";
      ctx.font = '13px "Segoe UI", Tahoma, sans-serif';
      ctx.textAlign = "center";
      ctx.fillText("Treemap appears here once scanned", w / 2, h / 2);
      ctx.restore();
      return;
    }

    const topLayout = squarify(this.data.children, { x: 2, y: 2, w: w - 4, h: h - 4 });

    for (const box of topLayout) {
      const node = box.item;
      if (box.w < 2 || box.h < 2) continue;

      const hasSub = node.is_dir && node.children && node.children.length > 0 && box.w > 34 && box.h > 34;

      if (hasSub) {
        // Outer directory header frame
        ctx.fillStyle = "#172136";
        ctx.fillRect(box.x, box.y, box.w, box.h);
        ctx.strokeStyle = "#2d3f5e";
        ctx.lineWidth = 1;
        ctx.strokeRect(box.x + 0.5, box.y + 0.5, box.w - 1, box.h - 1);

        const headerH = box.h > 48 ? 18 : 0;
        if (headerH > 0) {
          this._drawClippedText(
            ctx,
            `${node.name} (${this.cb.formatBytes(node.allocated_size)})`,
            box.x + 4,
            box.y + 13,
            box.w - 8,
            '600 11px "Segoe UI", Tahoma, sans-serif',
            "#cbd5e1"
          );
        }

        this.hitRects.push({
          x: box.x,
          y: box.y,
          w: box.w,
          h: headerH || box.h,
          node,
          topDirId: node.id,
          parentName: null,
        });

        const innerRect = {
          x: box.x + 2,
          y: box.y + headerH + 2,
          w: Math.max(0, box.w - 4),
          h: Math.max(0, box.h - headerH - 4),
        };
        const subLayout = squarify(node.children, innerRect);
        for (const sub of subLayout) {
          if (sub.w < 1.5 || sub.h < 1.5) continue;
          this._drawCushionTile(ctx, sub.x, sub.y, sub.w, sub.h, sub.item);
          this.hitRects.push({
            x: sub.x,
            y: sub.y,
            w: sub.w,
            h: sub.h,
            node: sub.item,
            topDirId: node.id,
            parentName: node.name,
          });
        }
      } else {
        this._drawCushionTile(ctx, box.x, box.y, box.w, box.h, node);
        this.hitRects.push({
          x: box.x,
          y: box.y,
          w: box.w,
          h: box.h,
          node,
          topDirId: node.is_dir ? node.id : null,
          parentName: null,
        });
      }
    }

    // Highlight selected or hovered tile
    for (const target of [
      this.hitRects.find((r) => r.node.id === this.selectedId && r.node.ext !== "_other"),
      this.hoveredRect,
    ]) {
      if (target) {
        ctx.strokeStyle = target === this.hoveredRect ? "#ffffff" : "#fbbf24";
        ctx.lineWidth = 2;
        ctx.strokeRect(target.x + 1, target.y + 1, Math.max(0, target.w - 2), Math.max(0, target.h - 2));
      }
    }

    ctx.restore();
  }

  _drawCushionTile(ctx, x, y, w, h, node) {
    const pad = w > 6 && h > 6 ? 1 : 0;
    const tx = x + pad;
    const ty = y + pad;
    const tw = Math.max(0.5, w - pad * 2);
    const th = Math.max(0.5, h - pad * 2);

    const baseColor = colorForNode(node);
    ctx.fillStyle = baseColor;
    ctx.fillRect(tx, ty, tw, th);

    // Subtle 3D cushion gradient overlay
    if (tw >= 8 && th >= 8) {
      const grad = ctx.createLinearGradient(tx, ty, tx + tw * 0.35, ty + th);
      grad.addColorStop(0, "rgba(255, 255, 255, 0.20)");
      grad.addColorStop(0.5, "rgba(0, 0, 0, 0.04)");
      grad.addColorStop(1, "rgba(0, 0, 0, 0.36)");
      ctx.fillStyle = grad;
      ctx.fillRect(tx, ty, tw, th);
    }

    if (tw >= 46 && th >= 22) {
      this._drawClippedText(
        ctx,
        node.name,
        tx + 5,
        ty + 14,
        tw - 10,
        '600 11.5px "Segoe UI", Tahoma, sans-serif',
        "#ffffff",
        true
      );
      if (th >= 36) {
        this._drawClippedText(
          ctx,
          this.cb.formatBytes(node.allocated_size),
          tx + 5,
          ty + 28,
          tw - 10,
          '10.5px "Segoe UI", Tahoma, sans-serif',
          "rgba(255, 255, 255, 0.86)",
          true
        );
      }
    }
  }

  _drawClippedText(ctx, text, x, y, maxW, font, color, shadow = false) {
    if (maxW <= 8) return;
    ctx.save();
    ctx.beginPath();
    ctx.rect(x - 1, y - 13, maxW + 2, 18);
    ctx.clip();
    ctx.font = font;
    ctx.textAlign = "left";
    if (shadow) {
      ctx.fillStyle = "rgba(0, 0, 0, 0.65)";
      ctx.fillText(text, x + 1, y + 1);
    }
    ctx.fillStyle = color;
    ctx.fillText(text, x, y);
    ctx.restore();
  }
}

// Bruls-Huizing-van Wijk Squarified Treemap Layout
function squarify(items, rect) {
  const valid = items.filter((it) => it.allocated_size > 0);
  if (valid.length === 0 || rect.w <= 0 || rect.h <= 0) return [];

  const totalValue = valid.reduce((acc, it) => acc + it.allocated_size, 0);
  const totalArea = rect.w * rect.h;
  if (totalValue <= 0 || totalArea <= 0) return [];

  const scaled = valid.map((item) => ({
    item,
    area: (item.allocated_size / totalValue) * totalArea,
  }));

  const out = [];
  let curRect = { ...rect };
  let row = [];

  for (const node of scaled) {
    const shortSide = Math.min(curRect.w, curRect.h);
    if (shortSide <= 0) break;
    if (row.length === 0 || worstAspect(row, shortSide) >= worstAspect([...row, node], shortSide)) {
      row.push(node);
    } else {
      curRect = layoutRow(row, curRect, out);
      row = [node];
    }
  }
  if (row.length > 0) {
    layoutRow(row, curRect, out);
  }
  return out;
}

function worstAspect(row, side) {
  if (row.length === 0 || side <= 0) return Infinity;
  let sum = 0;
  let minA = Infinity;
  let maxA = 0;
  for (const r of row) {
    sum += r.area;
    if (r.area < minA) minA = r.area;
    if (r.area > maxA) maxA = r.area;
  }
  if (sum <= 0 || minA <= 0) return Infinity;
  const s2 = side * side;
  const sum2 = sum * sum;
  return Math.max((s2 * maxA) / sum2, sum2 / (s2 * minA));
}

function layoutRow(row, rect, out) {
  const rowArea = row.reduce((a, r) => a + r.area, 0);
  const horizontal = rect.w >= rect.h;
  if (horizontal) {
    const rowW = rect.h > 0 ? rowArea / rect.h : 0;
    let cy = rect.y;
    for (const r of row) {
      const h = rowW > 0 ? r.area / rowW : 0;
      out.push({ x: rect.x, y: cy, w: rowW, h, item: r.item });
      cy += h;
    }
    return { x: rect.x + rowW, y: rect.y, w: Math.max(0, rect.w - rowW), h: rect.h };
  } else {
    const rowH = rect.w > 0 ? rowArea / rect.w : 0;
    let cx = rect.x;
    for (const r of row) {
      const w = rowH > 0 ? r.area / rowH : 0;
      out.push({ x: cx, y: rect.y, w, h: rowH, item: r.item });
      cx += w;
    }
    return { x: rect.x, y: rect.y + rowH, w: rect.w, h: Math.max(0, rect.h - rowH) };
  }
}
