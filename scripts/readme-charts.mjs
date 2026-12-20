#!/usr/bin/env node
// Draws the README's comparison and benchmark charts as static SVGs, one light
// and one dark file each, into .github/resources/. GitHub strips scripts from
// README images, so every value a reader needs is printed on the chart.
//
//   node scripts/readme-charts.mjs
import { writeFileSync } from "node:fs";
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
    cua: "#2563eb",
    rowHighlight: "#fffbeb",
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
    cua: "#60a5fa",
    rowHighlight: "#162036",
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

// --- 1. Reading a growing folder on Windows 11 (File Explorer) --------------

// Each server's own "read this window" tool on File Explorer showing 100 to
// 20,000 files, text only where the server has a switch for it. All five
// servers stay running over stdio and take turns in a newly shuffled order each
// pass; median of 12 warm passes after 1 warm-up pass. Tokens are chars / 4.
// Measured 21 December 2026 on Windows 11 Pro (Build 26200, Intel i7-13700KF).
const SIZES = [100, 1000, 5000, 20000];
const SCALE_RUN = {
  file: "chart-scale",
  title: "Windows 11 · File Explorer",
  footer: "Windows 11 Pro (i7-13700KF), 21 Dec 2026 · 5 servers taking turns in shuffled order, median of 12 warm passes",
  series: [
    { name: "Leadhand 0.20.1", short: "Leadhand", ms: [44, 45, 44, 44], tokens: [2049, 2063, 2063, 2077] },
    { name: "Cua Driver 0.78.0", short: "Cua Driver", ms: [75, 66, 66, 64], tokens: [4322, 4337, 4337, 4352] },
    { name: "computer-use-mcp 8.0.1 (zavora)", short: "zavora", ms: [220, 192, 193, 188], tokens: [9362, 9377, 9377, 9392] },
    { name: "Windows-MCP 0.9.1", short: "Windows-MCP", ms: [308, 258, 252, 267], tokens: [3943, 3953, 3953, 3963] },
    { name: "open-computer-use 1.1.7", short: "open-computer-use", ms: [811, 825, 812, 806], tokens: [6975, 6986, 6986, 6998] },
  ],
};

// One colour per project; slot 0 carries Leadhand's amber/gold.
const SERIES = {
  light: ["#d97706", "#2563eb", "#0d9488", "#7c3aed", "#e11d48"],
  dark: ["#ffb401", "#60a5fa", "#2dd4bf", "#a78bfa", "#fb7185"],
};
const SLOT = { Leadhand: 0, "Cua Driver": 1, "Windows-MCP": 2, zavora: 3, "open-computer-use": 4 };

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
      [20, 50, 100, 200, 500, 1000, 2000, 5000],
      (v) => (v < 1000 ? `${v} ms` : `${v / 1000} s`),
      (v) => (v < 1000 ? `${v} ms` : `${(v / 1000).toFixed(1)} s`),
    ),
    makePanel(
      "Tokens per read (≈, log scale)",
      "tokens",
      [500, 1000, 2000, 5000, 10000, 20000],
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

    for (const size of SIZES) {
      const sx = x(size);
      body += `<line x1="${f1(sx)}" x2="${f1(sx)}" y1="${y0}" y2="${yBottom}" stroke="${t.grid}" stroke-width="1" stroke-dasharray="3 3" opacity="0.65"/>`;
    }

    for (const tick of p.ticks) {
      const y = p.y(tick, y0);
      const isBase = tick === p.ticks[0];
      body += `<line x1="${plotLeft}" x2="${plotRight}" y1="${f1(y)}" y2="${f1(y)}" stroke="${isBase ? t.axis : t.grid}" stroke-width="1"/>`;
      body += text(plotLeft - 10, y + 4, p.tick(tick), { fill: t.muted, size: 11, anchor: "end", tabular: true });
    }

    for (const size of SIZES) {
      body += text(x(size), yBottom + 20, `${size.toLocaleString("en-US")} files`, { fill: t.muted, size: 11, anchor: "middle", tabular: true });
    }

    // Draw Leadhand last so it sits cleanly on top where lines cross.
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

// --- 2. Acting on Windows 11 Calculator (5 clicks: 1 + 2 =) -----------------

// Clear, 1, +, 2, = on Windows 11 Calculator by element id after one read;
// median of 5 runs after warm-up, display verified as 3 after every sequence.
// Measured 21 December 2026 on Windows 11 Pro (Build 26200, Intel i7-13700KF).
const ACTING_RUNS = [
  { name: "Leadhand 0.20.1 (fastest)", ms: 20.5, perClick: 4.1, lead: true, top: true },
  { name: "Leadhand 0.20.1 (run_steps)", ms: 20.6, perClick: 4.1, lead: true },
  { name: "Leadhand 0.20.1 (fast, default)", ms: 25.0, perClick: 5.0, lead: true },
  { name: "Cua Driver 0.78.0", ms: 38.3, perClick: 7.7, lead: false },
];

function actingChart(t) {
  const W = 820, pad = 24;
  const panelX = pad, panelW = W - pad * 2;
  const panelY = 78;
  const labelX = panelX + 16, barX = 258, plotW = 358;
  const rowH = 40, barH = 20;
  const rowsTop = panelY + 14;
  const rowsH = ACTING_RUNS.length * rowH;
  const panelH = rowsH + 44;
  const H = panelY + panelH + 34;
  const maxMs = 40;
  const ticks = [0, 10, 20, 30, 40];

  let body = text(pad, 34, "Acting on Calculator · Windows 11 (five clicks: 1 + 2 =)", { fill: t.ink, size: 16, weight: 600 });
  body += pill(W - pad, 17, "Lower is better", t);
  body += text(pad, 56, "Clear, 1, +, 2, = by element id after one read; median of 5 warm runs, display verified as 3 after every run.", { fill: t.ink2, size: 12.5 });

  body += `<rect x="${panelX}" y="${panelY}" width="${panelW}" height="${panelH}" rx="10" fill="${t.panel}" stroke="${t.panelBorder}" stroke-width="1"/>`;

  for (const tick of ticks) {
    const x = barX + (tick / maxMs) * plotW;
    body += `<line x1="${f1(x)}" x2="${f1(x)}" y1="${rowsTop}" y2="${rowsTop + rowsH}" stroke="${tick ? t.grid : t.axis}" stroke-width="1"${tick ? ` stroke-dasharray="3 3"` : ""}/>`;
    body += text(x, rowsTop + rowsH + 18, `${tick} ms`, { fill: t.muted, size: 11, anchor: "middle", tabular: true });
  }

  ACTING_RUNS.forEach((r, j) => {
    const rowY = rowsTop + j * rowH;
    const y = rowY + (rowH - barH) / 2;
    if (r.top) {
      body += `<rect x="${panelX + 8}" y="${rowY + 3}" width="${panelW - 16}" height="${rowH - 6}" rx="6" fill="${t.rowHighlight}"/>`;
    }
    body += text(labelX, y + 14.5, r.name, { fill: r.lead ? t.ink : t.ink2, size: 12.5, weight: r.top ? 600 : r.lead ? 500 : 400 });
    body += `<rect x="${barX}" y="${f1(y)}" width="${plotW}" height="${barH}" rx="4" fill="${t.track}"/>`;
    const w = (r.ms / maxMs) * plotW;
    body += bar(barX, y, w, barH, r.lead ? t.accent : t.cua);
    const label = `${r.ms.toFixed(1)} ms (${r.perClick.toFixed(1)} ms/click)`;
    body += text(barX + plotW + 14, y + 14.5, label, { fill: r.lead ? t.accentText : t.ink2, size: 11.5, weight: r.top ? 600 : 400, tabular: true });
  });

  body += text(pad, H - 13, "Windows 11 Pro (i7-13700KF), 21 Dec 2026 · Leadhand smooth mode (waits for pointer flight): 1,385 ms (277 ms/click)", { fill: t.muted, size: 11 });

  const desc = ACTING_RUNS.map((r) => `${r.name}: ${r.ms} ms total (${r.perClick} ms/click)`).join("; ");
  return svg(W, H, "Five clicks on Windows 11 Calculator by element id", desc, t, body);
}

// --- 3. Capability coverage across computer-use projects --------------------

// 33 tracked capabilities compared from each project's README/docs (Sep–Dec 2026);
// rows marked n/a for a project are omitted from `applicable`.
const COVERAGE = [
  { name: "Leadhand", yes: 31, partial: 1, applicable: 33 },
  { name: "Cua Driver", yes: 16, partial: 10, applicable: 32 },
  { name: "computer-use-mcp (zavora)", yes: 14, partial: 1, applicable: 32 },
  { name: "Windows-MCP", yes: 6, partial: 5, applicable: 31 },
  { name: "open-computer-use", yes: 7, partial: 3, applicable: 32 },
  { name: "Codex Computer Use", yes: 4, partial: 5, applicable: 28 },
  { name: "Anthropic reference demo", yes: 6, partial: 1, applicable: 24 },
  { name: "OpenAI Skydive", yes: 6, partial: 0, applicable: 24 },
  { name: "MacOS-MCP", yes: 4, partial: 2, applicable: 31 },
  { name: "OpenAI Agents API", yes: 3, partial: 1, applicable: 18 },
];

function coverageChart(t) {
  const cols = [...COVERAGE].sort((a, b) => b.yes + b.partial / 2 - (a.yes + a.partial / 2));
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
  body += pill(W - pad, 17, `${total} capabilities`, t);
  body += text(pad, 56, `How many of ${total} tracked capabilities each project supports; n/a items are omitted from its track.`, { fill: t.ink2, size: 12.5 });
  body += swatch(pad, 84, t.accent, "Has it", t)
    + swatch(pad + 80, 84, t.partial, "Partly", t)
    + swatch(pad + 150, 84, t.track, "Absent or not documented", t);
  body += text(W - pad, 84, "We picked the items — feature map, not a neutral benchmark.", { fill: t.muted, size: 11, anchor: "end" });

  body += `<rect x="${panelX}" y="${panelY}" width="${panelW}" height="${panelH}" rx="10" fill="${t.panel}" stroke="${t.panelBorder}" stroke-width="1"/>`;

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

  body += text(pad, H - 13, "Compared from each project's docs (Sep–Dec 2026) · redraw with node scripts/readme-charts.mjs", { fill: t.muted, size: 11 });

  const desc = cols.map((c) => `${c.name}: ${c.yes} yes, ${c.partial} partly, of ${c.applicable} applicable`).join("; ");
  return svg(W, H, "Capability coverage across computer-use servers", desc, t, body);
}

for (const [mode, t] of Object.entries(THEMES)) {
  writeFileSync(join(out, `${SCALE_RUN.file}-${mode}.svg`), scaleChart(t, mode, SCALE_RUN));
  writeFileSync(join(out, `chart-acting-${mode}.svg`), actingChart(t));
  writeFileSync(join(out, `chart-coverage-${mode}.svg`), coverageChart(t));
}
console.log("Generated light/dark charts: chart-scale, chart-acting, chart-coverage");
