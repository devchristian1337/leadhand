#!/usr/bin/env node
// Draws the README's comparison and benchmark charts as static SVGs, one light
// and one dark file each, into .github/resources/. GitHub strips scripts from
// README images, so every value a reader needs is printed on the chart, and the
// README's tables carry the same numbers.
//
//   node scripts/readme-charts.mjs
//
// Capability coverage is counted from the README's capability matrix, so the
// chart cannot drift from the table. The benchmark numbers are the ones under
// "Benchmarks" in the README; change both together.
import { readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const out = join(root, ".github", "resources");

const THEMES = {
  light: {
    surface: "#ffffff",
    panel: "#f8fafc",
    border: "#e2e8f0",
    panelBorder: "#e8edf5",
    ink: "#0f172a",
    ink2: "#475569",
    muted: "#64748b",
    grid: "#e2e8f0",
    track: "#e2e8f0",
    axis: "#cbd5e1",
    accent: "#d97706",
    accentText: "#b45309",
    accentSoft: "#fef3c7",
    accentBorder: "#fcd34d",
    partial: "#fbbf24",
    reference: "#e11d48",
    referenceText: "#be123c",
    rowHighlight: "#fffbeb",
    areaTopOpacity: "0.15",
  },
  dark: {
    surface: "#0d1322",
    panel: "#111a2e",
    border: "#1e293b",
    panelBorder: "#1e2b45",
    ink: "#f1f5f9",
    ink2: "#94a3b8",
    muted: "#7e90a8",
    grid: "#1e293b",
    track: "#25334d",
    axis: "#334155",
    accent: "#ffb401",
    accentText: "#fbbf24",
    accentSoft: "#281f0d",
    accentBorder: "#5c4314",
    partial: "#9a6d14",
    reference: "#fb7185",
    referenceText: "#fda4af",
    rowHighlight: "#162036",
    areaTopOpacity: "0.18",
  },
};

const FONT = `system-ui, -apple-system, 'Segoe UI', Roboto, Helvetica, Arial, sans-serif`;
const esc = (s) => String(s).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
const f1 = (n) => Number(n.toFixed(1));

// A horizontal bar: square at the baseline, 4px rounded data end.
function bar(x, y, w, h, fill) {
  if (w <= 0) return "";
  const r = Math.min(4, w, h / 2);
  return `<path d="M${f1(x)},${f1(y)}h${f1(w - r)}a${r},${r} 0 0 1 ${r},${r}v${f1(h - 2 * r)}a${r},${r} 0 0 1 ${-r},${r}h${f1(-(w - r))}z" fill="${fill}"/>`;
}

const text = (x, y, s, { fill, size = 13, weight = 400, anchor = "start", tabular = false } = {}) =>
  `<text x="${f1(x)}" y="${f1(y)}" fill="${fill}" font-size="${size}" font-weight="${weight}" text-anchor="${anchor}"${tabular ? ` font-variant-numeric="tabular-nums"` : ""}>${esc(s)}</text>`;

// Character-aware width estimate for proportional sans-serif labels inside SVG pills.
function estTextW(str, size, bold = false) {
  let units = 0;
  for (const ch of String(str)) {
    if ("ilI1.,:;|'· ".includes(ch)) units += 0.30;
    else if ("fjrt()-/".includes(ch)) units += 0.38;
    else if ("mwMW%".includes(ch)) units += 0.78;
    else if (ch >= "A" && ch <= "Z") units += 0.64;
    else units += 0.54;
  }
  return Math.ceil(units * size * (bold ? 1.04 : 1));
}

const pill = (anchorX, topY, label, t, { align = "right", padX = 10, height = 22, size = 11, rx } = {}) => {
  const estW = estTextW(label, size, true) + padX * 2;
  const x = align === "right" ? anchorX - estW : align === "center" ? anchorX - estW / 2 : anchorX;
  const radius = rx ?? height / 2;
  return (
    `<rect x="${f1(x)}" y="${f1(topY)}" width="${f1(estW)}" height="${height}" rx="${radius}" fill="${t.accentSoft}" stroke="${t.accentBorder}" stroke-width="1"/>` +
    text(x + estW / 2, topY + height / 2 + size * 0.35, label, { fill: t.accentText, size, weight: 600, anchor: "middle", tabular: true })
  );
};

const swatch = (x, y, fill, label, t) =>
  `<rect x="${x}" y="${y - 9}" width="10" height="10" rx="2.5" fill="${fill}"/>` +
  text(x + 16, y, label, { fill: t.ink2, size: 12 });

function svg(width, height, title, desc, t, body, defs = "") {
  const defsTag = defs ? `\n<defs>${defs}</defs>` : "";
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}" role="img" aria-labelledby="t d" font-family="${FONT}">
<title id="t">${esc(title)}</title>
<desc id="d">${esc(desc)}</desc>${defsTag}
<rect x="0.5" y="0.5" width="${width - 1}" height="${height - 1}" rx="12" fill="${t.surface}" stroke="${t.border}" stroke-width="1"/>
${body}
</svg>
`;
}

// --- 1. Every server reading a growing folder, on each OS -------------------

// Each server's own "read this window" tool on the file manager showing a
// folder of N files, text only where the server has a switch for it. Every
// server stays running and they take turns call by call in a reshuffled order,
// so a busy moment on a shared machine lands on all of them alike; median of
// 12 passes (10 on Linux; 6 for macOS at 20,000 files, see the README).
// Tokens are characters / 4. Measured 17 December 2026 with 0.20.0 against
// each competitor's latest release; the README's tables carry the same numbers.
const SIZES = [100, 1000, 5000, 20000];
const SCALE_RUNS = {
  windows: {
    file: "chart-scale",
    title: "Windows 11 · File Explorer",
    footer: "Windows 11 laptop (Ryzen 9 5900HX) · servers take turns, median of 12 passes · Leadhand shares munim 0.20.0's read code",
    series: [
      { name: "munim-computer-use 0.20.0", short: "munim", ms: [94, 95, 95, 95], tokens: [2918, 2920, 2921, 2924] },
      { name: "Cua Driver 0.76.7", short: "Cua Driver", ms: [157, 157, 161, 155], tokens: [5882, 5885, 5886, 5888] },
      { name: "Windows-MCP 0.9.1", short: "Windows-MCP", ms: [612, 659, 645, 661], tokens: [5404, 5403, 5406, 5409] },
      { name: "computer-use-mcp 8.0.1 (zavora)", short: "zavora", ms: [496, 496, 492, 478], tokens: [12582, 12584, 12584, 12587] },
      { name: "open-computer-use 1.1.7", short: "open-computer-use", ms: [1885, 1752, 1744, 1736], tokens: [8786, 8793, 8790, 8792] },
    ],
  },
  macos: {
    file: "chart-scale-macos",
    title: "macOS 27 · Finder (list view)",
    footer: "MacBook Air (M1, macOS 27.2.1) · servers take turns, median of 12 passes (6 at 20K) · Leadhand shares munim 0.20.0's read code",
    series: [
      { name: "munim-computer-use 0.20.0", short: "munim", ms: [51, 57, 79, 158], tokens: [979, 980, 981, 979] },
      { name: "Cua Driver 0.76.7", short: "Cua Driver", ms: [129, 176, 200, 423], tokens: [2333, 2334, 2334, 2335] },
      { name: "computer-use-mcp 8.0.1 (zavora)", short: "zavora", ms: [1203, 1346, 1181, 2302], tokens: [22384, 22386, 22386, 22386] },
      { name: "open-computer-use 1.1.7", short: "open-computer-use", ms: [1106, 10143, 12926, 22637], tokens: [2421, 16626, 20180, 19786] },
      { name: "MacOS-MCP 0.4.7", short: "MacOS-MCP", ms: [516, 4324, 20282, 128310], tokens: [2553, 2553, 2553, 2563] },
    ],
  },
  linux: {
    file: "chart-scale-linux",
    title: "Linux · Thunar (details view)",
    footer: "Ubuntu in WSL 2 (Ryzen 9 5900HX), X11 Xvfb 1920×1080 · median of 10 passes · Leadhand shares munim 0.20.0's read code",
    series: [
      { name: "munim-computer-use 0.20.0", short: "munim", ms: [200, 212, 267, 238], tokens: [1268, 1269, 1269, 1270] },
      { name: "Cua Driver 0.76.7", short: "Cua Driver", ms: [633, 292, 304, 293], tokens: [5660, 2384, 2384, 2384] },
      { name: "computer-use-mcp 8.0.1 (zavora)", short: "zavora", ms: [871, 897, 910, 881], tokens: [28670, 28670, 28670, 28671] },
      { name: "open-computer-use 1.1.7", short: "open-computer-use", ms: [900, 292, 296, 300], tokens: [12078, 4570, 4570, 4571] },
    ],
  },
};

// One colour per project across every scale chart; slot 0 carries Leadhand's amber/gold.
const SERIES = {
  light: ["#d97706", "#2563eb", "#0d9488", "#7c3aed", "#e11d48"],
  dark: ["#ffb401", "#60a5fa", "#2dd4bf", "#a78bfa", "#fb7185"],
};
const SLOT = { munim: 0, "Cua Driver": 1, "Windows-MCP": 2, "MacOS-MCP": 2, zavora: 3, "open-computer-use": 4 };

// A log axis over whichever of `steps` the data needs, pruning dense interior ticks.
function logAxis(values, steps, plotH, minGap = 22) {
  const lo = Math.min(...values), hi = Math.max(...values);
  const below = steps.filter((s) => s <= lo);
  const above = steps.filter((s) => s >= hi);
  const min = below.length ? below[below.length - 1] : steps[0];
  const max = above.length ? above[0] : steps[steps.length - 1];
  const all = steps.filter((s) => s >= min && s <= max);
  const span = Math.log10(max) - Math.log10(min);
  const pos = (v) => plotH - ((Math.log10(v) - Math.log10(min)) / span) * plotH;

  // Always keep endpoints; prioritize clean powers of 10, then fill wider gaps.
  const kept = new Set([all[0], all[all.length - 1]]);
  const fits = (v) => [...kept].every((k) => Math.abs(pos(v) - pos(k)) >= minGap);
  const isDecade = (v) => Math.abs(Math.log10(v) - Math.round(Math.log10(v))) < 1e-9;
  for (const v of all) if (!kept.has(v) && isDecade(v) && fits(v)) kept.add(v);
  for (const v of all) if (!kept.has(v) && fits(v)) kept.add(v);
  return { min, max, ticks: all.filter((v) => kept.has(v)) };
}

// Resolve vertical overlaps among right-side end labels within [lo, hi].
function placeLabels(items, lo, hi, minGap = 18) {
  const sorted = items.map((item) => ({ ...item, ly: item.y })).sort((a, b) => a.y - b.y);
  const reqGap = (a, b) => (a.boxed || b.boxed ? minGap + 3 : minGap);
  for (let pass = 0; pass < 32; pass++) {
    for (let i = 0; i < sorted.length - 1; i++) {
      const need = reqGap(sorted[i], sorted[i + 1]);
      const gap = sorted[i + 1].ly - sorted[i].ly;
      if (gap < need) {
        const push = (need - gap) / 2;
        sorted[i].ly -= push;
        sorted[i + 1].ly += push;
      }
    }
    if (sorted.length && sorted[0].ly < lo) {
      sorted[0].ly = lo;
      for (let i = 1; i < sorted.length; i++) {
        sorted[i].ly = Math.max(sorted[i].ly, sorted[i - 1].ly + reqGap(sorted[i - 1], sorted[i]));
      }
    }
    if (sorted.length && sorted[sorted.length - 1].ly > hi) {
      sorted[sorted.length - 1].ly = hi;
      for (let i = sorted.length - 2; i >= 0; i--) {
        sorted[i].ly = Math.min(sorted[i].ly, sorted[i + 1].ly - reqGap(sorted[i], sorted[i + 1]));
      }
    }
  }
  return sorted;
}

function scaleChart(t, mode, run) {
  const W = 820, pad = 24;
  const panelX = pad, panelW = W - pad * 2;
  const panelH = 264, panelGap = 16;
  const plotLeft = panelX + 68, plotRight = panelX + panelW - 196;
  const plotH = 186, xPad = 14;
  const xStart = plotLeft + xPad, xEnd = plotRight - xPad;
  const runs = run.series;
  const colour = (s) => SERIES[mode][SLOT[s.short]];
  const lx = Math.log10(SIZES[0]), rx = Math.log10(SIZES[SIZES.length - 1]);
  const x = (n) => xStart + ((Math.log10(n) - lx) / (rx - lx)) * (xEnd - xStart);

  const makePanel = (title, key, steps, tick, fmt) => {
    const axis = logAxis(runs.flatMap((s) => s[key]), steps, plotH, 22);
    const span = Math.log10(axis.max) - Math.log10(axis.min);
    return {
      title,
      key,
      ticks: axis.ticks,
      tick,
      fmt,
      y: (v, y0) => y0 + plotH - ((Math.log10(v) - Math.log10(axis.min)) / span) * plotH,
    };
  };

  const panels = [
    makePanel(
      "Time per read (log scale)",
      "ms",
      [20, 50, 100, 200, 500, 1000, 2000, 5000, 10000, 20000, 50000, 100000, 200000],
      (v) => (v < 1000 ? `${v} ms` : `${v / 1000} s`),
      (v) => (v < 1000 ? `${v} ms` : `${(v / 1000).toFixed(1)} s`),
    ),
    makePanel(
      "Tokens per read (≈, log scale)",
      "tokens",
      [250, 500, 1000, 2500, 5000, 10000, 25000, 50000],
      (v) => (v >= 1000 ? `${v / 1000}K` : `${v}`),
      (v) => `${(v / 1000).toFixed(1)}K`,
    ),
  ];

  const panelsTop = 128;
  const H = panelsTop + panels.length * panelH + (panels.length - 1) * panelGap + 38;

  let body = text(pad, 34, `Reading a window as the folder grows · ${run.title}`, { fill: t.ink, size: 16, weight: 600 });
  body += pill(W - pad, 17, "Lower is better", t);
  body += text(pad, 56, "Each server's read tool on 100 to 20,000 files. A flat line reads only what is on screen.", { fill: t.ink2, size: 12.5 });

  runs.forEach((s, i) => {
    const col = i % 3;
    const row = Math.floor(i / 3);
    const lx0 = pad + col * 260;
    const ly = 84 + row * 22;
    const isLead = i === 0;
    body += `<line x1="${lx0}" x2="${lx0 + 16}" y1="${ly - 4}" y2="${ly - 4}" stroke="${colour(s)}" stroke-width="${isLead ? 2.75 : 2}" stroke-linecap="round"/>`;
    body += `<circle cx="${lx0 + 8}" cy="${ly - 4}" r="${isLead ? 3.5 : 3}" fill="${colour(s)}"/>`;
    body += text(lx0 + 23, ly, s.name, { fill: isLead ? t.ink : t.ink2, size: 12, weight: isLead ? 600 : 400 });
  });

  panels.forEach((p, n) => {
    const panelY = panelsTop + n * (panelH + panelGap);
    const y0 = panelY + 42;
    const yBottom = y0 + plotH;

    body += `<rect x="${panelX}" y="${panelY}" width="${panelW}" height="${panelH}" rx="10" fill="${t.panel}" stroke="${t.panelBorder}" stroke-width="1"/>`;
    body += text(panelX + 16, panelY + 24, p.title, { fill: t.ink, size: 12.5, weight: 600 });

    // Subtle vertical guides for folder sizes.
    for (const size of SIZES) {
      const sx = x(size);
      body += `<line x1="${f1(sx)}" x2="${f1(sx)}" y1="${y0}" y2="${yBottom}" stroke="${t.grid}" stroke-width="1" stroke-dasharray="3 3" opacity="0.65"/>`;
    }

    // Horizontal log gridlines and Y-axis ticks.
    for (const tick of p.ticks) {
      const y = p.y(tick, y0);
      const isBase = tick === p.ticks[0];
      body += `<line x1="${plotLeft}" x2="${plotRight}" y1="${f1(y)}" y2="${f1(y)}" stroke="${isBase ? t.axis : t.grid}" stroke-width="1"/>`;
      body += text(plotLeft - 10, y + 4, p.tick(tick), { fill: t.muted, size: 11, anchor: "end", tabular: true });
    }

    // X-axis labels.
    for (const size of SIZES) {
      body += text(x(size), yBottom + 20, `${size.toLocaleString("en-US")} files`, { fill: t.muted, size: 11, anchor: "middle", tabular: true });
    }

    // Draw munim last so it always sits cleanly on top where lines cross.
    for (const i of runs.map((_, idx) => idx).reverse()) {
      const s = runs[i];
      const isLead = i === 0;
      const points = SIZES.map((size, j) => `${f1(x(size))},${f1(p.y(s[p.key][j], y0))}`).join(" ");
      body += `<polyline points="${points}" fill="none" stroke="${colour(s)}" stroke-width="${isLead ? 2.75 : 2}" stroke-linejoin="round" stroke-linecap="round"/>`;
      SIZES.forEach((size, j) => {
        const cx = x(size), cy = p.y(s[p.key][j], y0);
        if (isLead && j === SIZES.length - 1) {
          body += `<circle cx="${f1(cx)}" cy="${f1(cy)}" r="7.5" fill="${colour(s)}" fill-opacity="0.22"/>`;
        }
        body += `<circle cx="${f1(cx)}" cy="${f1(cy)}" r="${isLead ? 4.2 : 3.6}" fill="${colour(s)}" stroke="${t.panel}" stroke-width="2"/>`;
      });
    }

    // Right-side endpoint labels with iterative collision avoidance and leader lines.
    const ends = placeLabels(
      runs.map((s, i) => ({
        i,
        boxed: i === 0,
        y: p.y(s[p.key][SIZES.length - 1], y0),
        value: s[p.key][SIZES.length - 1],
      })),
      y0 + 2,
      yBottom + 4,
      18,
    );
    for (const e of ends) {
      const s = runs[e.i];
      const isLead = e.i === 0;
      const label = `${s.short} ${p.fmt(e.value)}`;
      if (Math.abs(e.ly - e.y) > 3) {
        body += `<path d="M${f1(xEnd + 6)},${f1(e.y)}L${f1(plotRight + 5)},${f1(e.ly)}" fill="none" stroke="${colour(s)}" stroke-opacity="0.45" stroke-width="1"/>`;
      }
      if (isLead) {
        body += pill(plotRight + 6, e.ly - 10, label, t, { align: "left", padX: 8, height: 20, size: 11.5, rx: 5 });
      } else {
        body += `<circle cx="${plotRight + 10}" cy="${f1(e.ly)}" r="2.5" fill="${colour(s)}"/>`;
        body += text(plotRight + 18, e.ly + 4, label, { fill: t.ink2, size: 11.5, tabular: true });
      }
    }
  });

  body += text(pad, H - 14, run.footer, { fill: t.muted, size: 11 });

  const desc = runs.map((s) => `${s.name}: ${s.ms.map((v) => `${v} ms`).join(", ")}; ${s.tokens.map((v) => `${v} tokens`).join(", ")}`).join(". ")
    + ` (for ${SIZES.join(", ")} files)`;
  return svg(W, H, `Computer-use servers reading a growing folder: ${run.title}`, desc, t, body);
}

// --- 2. Capability coverage, counted from the README matrix -----------------

function readMatrix() {
  const lines = readFileSync(join(root, "README.md"), "utf8").split(/\r?\n/);
  const start = lines.findIndex((l) => l.startsWith("| Capability"));
  const rows = [];
  for (let i = start; lines[i]?.startsWith("|"); i++) rows.push(lines[i].trim().slice(1, -1).split("|").map((c) => c.trim()));
  const [header, , ...cells] = rows;
  return header.slice(1, -1).map((name, c) => {
    const col = cells.map((r) => r[c + 1]);
    return {
      name: name.replace(/\*/g, ""),
      yes: col.filter((v) => v.includes("✅")).length,
      partial: col.filter((v) => v.includes("⚠️")).length,
      applicable: col.filter((v) => !v.startsWith("n/a")).length,
    };
  });
}

function coverageChart(t) {
  const cols = readMatrix().sort((a, b) => b.yes + b.partial / 2 - (a.yes + a.partial / 2));
  const total = Math.max(...cols.map((c) => c.applicable));
  const W = 820, pad = 24;
  const panelX = pad, panelW = W - pad * 2;
  const panelY = 100;
  const labelX = panelX + 16, barX = 232, plotW = 418;
  const rowH = 34, barH = 18;
  const rowsTop = panelY + 14;
  const rowsH = cols.length * rowH;
  const panelH = rowsH + 44;
  const H = panelY + panelH + 34;
  const unit = plotW / total;

  let body = text(pad, 34, "Capability coverage", { fill: t.ink, size: 16, weight: 600 });
  body += pill(W - pad, 17, `${total} matrix rows`, t);
  body += text(pad, 56, `How many of the ${total} rows in the capability matrix each project has; n/a rows are omitted from its track.`, { fill: t.ink2, size: 12.5 });
  body += swatch(pad, 84, t.accent, "Has it", t)
    + swatch(pad + 80, 84, t.partial, "Partly", t)
    + swatch(pad + 150, 84, t.track, "Absent or not documented", t);
  body += text(W - pad, 84, "We picked the rows — feature map, not a neutral benchmark.", { fill: t.muted, size: 11, anchor: "end" });

  body += `<rect x="${panelX}" y="${panelY}" width="${panelW}" height="${panelH}" rx="10" fill="${t.panel}" stroke="${t.panelBorder}" stroke-width="1"/>`;

  // Even ticks every 5 up to total, dropping the last multiple of 5 only if it crowds total.
  const ticks = [];
  for (let v = 0; v < total; v += 5) if (total - v >= 3) ticks.push(v);
  ticks.push(total);

  for (const tick of ticks) {
    const x = barX + tick * unit;
    body += `<line x1="${f1(x)}" x2="${f1(x)}" y1="${rowsTop}" y2="${rowsTop + rowsH}" stroke="${tick ? t.grid : t.axis}" stroke-width="1"${tick ? ` stroke-dasharray="3 3"` : ""}/>`;
    body += text(x, rowsTop + rowsH + 18, tick, { fill: t.muted, size: 11, anchor: "middle", tabular: true });
  }

  cols.forEach((c, j) => {
    const rowY = rowsTop + j * rowH;
    const y = rowY + (rowH - barH) / 2;
    const isLead = c.name === "Leadhand";
    if (isLead) {
      body += `<rect x="${panelX + 8}" y="${rowY + 2}" width="${panelW - 16}" height="${rowH - 4}" rx="6" fill="${t.rowHighlight}"/>`;
    }
    body += text(labelX, y + 13.5, c.name, { fill: isLead ? t.ink : t.ink2, size: 12.5, weight: isLead ? 600 : 400 });
    body += `<rect x="${barX}" y="${f1(y)}" width="${f1(c.applicable * unit)}" height="${barH}" rx="4" fill="${t.track}"/>`;
    const yesW = c.yes * unit;
    body += bar(barX, y, yesW - (c.partial ? 1 : 0), barH, t.accent);
    if (c.partial) body += bar(barX + yesW + 1, y, c.partial * unit - 1, barH, t.partial);
    const label = `${c.yes}${c.partial ? ` + ${c.partial} partly` : ""} of ${c.applicable}`;
    body += text(barX + plotW + 14, y + 13.5, label, { fill: isLead ? t.accentText : t.ink2, size: 11.5, weight: isLead ? 600 : 400, tabular: true });
  });

  body += text(pad, H - 13, "Counted directly from the capability matrix in README.md · redraw with node scripts/readme-charts.mjs", { fill: t.muted, size: 11 });

  const desc = cols.map((c) => `${c.name}: ${c.yes} yes, ${c.partial} partly, of ${c.applicable} applicable`).join("; ");
  return svg(W, H, "Capability coverage across computer-use servers", desc, t, body);
}

// --- 3. Every Windows release on the same window -----------------------------

// get_app_state on File Explorer at C:\Windows\System32, median of 10 warm calls
// per release (two rounds of 5), and Windows-MCP 0.8.5's Snapshot in the same
// rounds. Tokens are characters / 4.
const HISTORY = [
  ["0.2.0", 0.402, 9860], ["0.3.0", 0.43, 9860], ["0.3.1", 0.384, 9860], ["0.4.0", 0.384, 9860],
  ["0.4.1", 0.378, 9860], ["0.4.2", 0.391, 9860], ["0.4.3", 0.404, 9860], ["0.4.4", 0.379, 9860],
  ["0.5.0", 0.376, 9860], ["0.5.1", 0.372, 9860], ["0.5.2", 0.428, 9860], ["0.6.0", 0.374, 9860],
  ["0.6.1", 0.413, 9860], ["0.7.0", 0.233, 7499], ["0.7.1", 0.285, 7499], ["0.7.2", 0.248, 7520],
  ["0.7.3", 0.251, 7520], ["0.8.0", 0.158, 7515],
].map(([version, seconds, chars]) => ({ version, seconds, tokens: Math.round(chars / 4) }));

const MILESTONES = [
  { version: "0.7.0", note: "0.7.0: on-screen only" },
  { version: "0.8.0", note: "0.8.0: 1 request" },
];
const MARKED = MILESTONES.map((m) => m.version);
const HISTORY_REFERENCE = { label: "Windows-MCP 0.8.5", seconds: 0.753, tokens: Math.round(14929 / 4) };

function historyChart(t) {
  const W = 820, pad = 24;
  const panelX = pad, panelW = W - pad * 2;
  const plotLeft = panelX + 60, plotRight = panelX + panelW - 148;
  const xPad = 12, xStart = plotLeft + xPad, xEnd = plotRight - xPad;
  const plotH = 148, panelH = 224, panelGap = 16, panelsTop = 100;
  const panels = [
    { id: "time", title: "Read time (seconds)", key: "seconds", max: 0.8, ticks: [0, 0.2, 0.4, 0.6, 0.8], fmt: (v) => `${v.toFixed(2)} s`, tick: (v) => `${v} s` },
    { id: "tokens", title: "Tokens per read (≈)", key: "tokens", max: 4000, ticks: [0, 1000, 2000, 3000, 4000], fmt: (v) => `${(v / 1000).toFixed(1)}K`, tick: (v) => (v ? `${v / 1000}K` : "0") },
  ];
  const H = panelsTop + panels.length * panelH + (panels.length - 1) * panelGap + 36;
  const x = (i) => xStart + (i / (HISTORY.length - 1)) * (xEnd - xStart);

  const defs = panels.map((p) =>
    `<linearGradient id="area-${p.id}" x1="0" y1="0" x2="0" y2="1">` +
    `<stop offset="0%" stop-color="${t.accent}" stop-opacity="${t.areaTopOpacity}"/>` +
    `<stop offset="100%" stop-color="${t.accent}" stop-opacity="0"/>` +
    `</linearGradient>`,
  ).join("");

  let body = text(pad, 34, "get_app_state across Windows releases", { fill: t.ink, size: 16, weight: 600 });
  body += pill(W - pad, 17, "Lower is better", t);
  body += text(pad, 56, "Same File Explorer window (C:\\Windows\\System32, 4,837 items), median of 10 warm calls per release.", { fill: t.ink2, size: 12.5 });

  // Legend row.
  body += `<line x1="${pad}" x2="${pad + 16}" y1="80" y2="80" stroke="${t.accent}" stroke-width="2.75" stroke-linecap="round"/>`;
  body += `<circle cx="${pad + 8}" cy="80" r="3.5" fill="${t.accent}"/>`;
  body += text(pad + 23, 84, "munim-computer-use (0.2.0 – 0.8.0)", { fill: t.ink, size: 12, weight: 600 });

  body += `<line x1="${pad + 258}" x2="${pad + 278}" y1="80" y2="80" stroke="${t.reference}" stroke-width="2" stroke-dasharray="5 3" stroke-linecap="round"/>`;
  body += text(pad + 285, 84, `${HISTORY_REFERENCE.label} (reference, same rounds)`, { fill: t.ink2, size: 12 });

  panels.forEach((p, n) => {
    const panelY = panelsTop + n * (panelH + panelGap);
    const y0 = panelY + 42;
    const yBottom = y0 + plotH;
    const y = (v) => yBottom - (v / p.max) * plotH;

    body += `<rect x="${panelX}" y="${panelY}" width="${panelW}" height="${panelH}" rx="10" fill="${t.panel}" stroke="${t.panelBorder}" stroke-width="1"/>`;
    body += text(panelX + 16, panelY + 24, p.title, { fill: t.ink, size: 12.5, weight: 600 });

    // Milestone annotations above the top panel so the vertical rules explain themselves.
    if (n === 0) {
      const i07 = HISTORY.findIndex((h) => h.version === "0.7.0");
      const i08 = HISTORY.findIndex((h) => h.version === "0.8.0");
      body += pill(x(i07) - 6, panelY + 9, MILESTONES[0].note, t, { align: "right", padX: 8, height: 19, size: 10.5 });
      body += pill(x(i08), panelY + 9, MILESTONES[1].note, t, { align: "right", padX: 8, height: 19, size: 10.5 });
    }

    for (const tick of p.ticks) {
      const ty = y(tick);
      body += `<line x1="${plotLeft}" x2="${plotRight}" y1="${f1(ty)}" y2="${f1(ty)}" stroke="${tick ? t.grid : t.axis}" stroke-width="1"/>`;
      body += text(plotLeft - 10, ty + 4, p.tick(tick), { fill: t.muted, size: 11, anchor: "end", tabular: true });
    }

    for (const marked of HISTORY.flatMap((h, i) => (MARKED.includes(h.version) ? [i] : []))) {
      body += `<line x1="${f1(x(marked))}" x2="${f1(x(marked))}" y1="${y0}" y2="${yBottom}" stroke="${t.accent}" stroke-opacity="0.45" stroke-width="1" stroke-dasharray="3 3"/>`;
    }

    // Reference benchmark line.
    const refY = y(HISTORY_REFERENCE[p.key]);
    body += `<line x1="${plotLeft}" x2="${plotRight}" y1="${f1(refY)}" y2="${f1(refY)}" stroke="${t.reference}" stroke-width="1.8" stroke-dasharray="6 4" stroke-linecap="round"/>`;
    body += text(plotRight + 10, refY + 4, `${p.fmt(HISTORY_REFERENCE[p.key])} Windows-MCP`, { fill: t.referenceText, size: 11.5, tabular: true });

    // Soft area fill beneath the release curve.
    const linePts = HISTORY.map((h, i) => `${f1(x(i))},${f1(y(h[p.key]))}`);
    const areaD = `M${f1(x(0))},${yBottom} L${linePts.join(" L")} L${f1(x(HISTORY.length - 1))},${yBottom} Z`;
    body += `<path d="${areaD}" fill="url(#area-${p.id})"/>`;

    body += `<polyline points="${linePts.join(" ")}" fill="none" stroke="${t.accent}" stroke-width="2.5" stroke-linejoin="round" stroke-linecap="round"/>`;
    HISTORY.forEach((h, i) => {
      const cx = x(i), cy = y(h[p.key]);
      const isLast = i === HISTORY.length - 1;
      const isMilestone = MARKED.includes(h.version);
      if (isLast) {
        body += `<circle cx="${f1(cx)}" cy="${f1(cy)}" r="7.5" fill="${t.accent}" fill-opacity="0.22"/>`;
      }
      body += `<circle cx="${f1(cx)}" cy="${f1(cy)}" r="${isLast ? 4.4 : isMilestone ? 4 : 3.2}" fill="${t.accent}" stroke="${t.panel}" stroke-width="1.8"/>`;
    });

    const last = HISTORY[HISTORY.length - 1], first = HISTORY[0];
    const endLabel = `${p.fmt(last[p.key])} in ${last.version}`;
    const endY = y(last[p.key]);
    body += pill(plotRight + 7, endY - 10, endLabel, t, { align: "left", padX: 8, height: 20, size: 11.5, rx: 5 });

    const startOffset = n === 0 ? 18 : 13;
    body += text(x(0), y(first[p.key]) - startOffset, `${p.fmt(first[p.key])} in ${first.version}`, { fill: t.ink2, size: 11.5, tabular: true });

    HISTORY.forEach((h, i) => {
      const marked = MARKED.includes(h.version);
      body += text(x(i), yBottom + 19, h.version, { fill: marked ? t.accentText : t.muted, size: 9.8, weight: marked ? 600 : 400, anchor: "middle", tabular: true });
    });
  });

  body += text(pad, H - 13, "0.7.0: on-screen items only (1 req/element) · 0.8.0: whole window in 1 request · measured 27 Oct 2026 on a smaller window", { fill: t.muted, size: 11 });

  const desc = HISTORY.map((h) => `${h.version}: ${h.seconds} s, about ${h.tokens} tokens`).join("; ")
    + `; ${HISTORY_REFERENCE.label}: ${HISTORY_REFERENCE.seconds} s, about ${HISTORY_REFERENCE.tokens} tokens`;
  return svg(W, H, "get_app_state read time and size in every Windows release", desc, t, body, defs);
}

for (const [mode, t] of Object.entries(THEMES)) {
  for (const run of Object.values(SCALE_RUNS)) writeFileSync(join(out, `${run.file}-${mode}.svg`), scaleChart(t, mode, run));
  writeFileSync(join(out, `chart-coverage-${mode}.svg`), coverageChart(t));
  writeFileSync(join(out, `chart-history-${mode}.svg`), historyChart(t));
}
console.log(readMatrix().map((c) => `${c.name}: ${c.yes} yes, ${c.partial} partly, ${c.applicable} applicable`).join("\n"));
