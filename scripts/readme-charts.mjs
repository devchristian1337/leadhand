#!/usr/bin/env node
// Static GitHub images. Run with Node after updating docs/bench-read.json.
import assert from "node:assert/strict";
import { readFileSync, writeFileSync } from "node:fs";

const root = new URL("../", import.meta.url);
const data = JSON.parse(readFileSync(new URL("docs/bench-read.json", root)));
const hand = readFileSync(new URL("windows-linux/src/platform/cursor_hand_112.png", root), "base64");
const servers = { leadhand: "Leadhand", zavora: "Zavora", cua: "Cua Driver" };
const themes = {
  light: {
    bg: "#f6f8fc", panel: "#ffffff", ink: "#142238", muted: "#52647b", edge: "#d7dfea",
    accent: "#087868", violet: "#7165d8", tint: "#ddf7ee", dot: "#cbd5e1",
  },
  dark: {
    bg: "#101823", panel: "#1a2535", ink: "#f1f5ff", muted: "#acbbd1", edge: "#344358",
    accent: "#51dec0", violet: "#aea3ff", tint: "#153e3d", dot: "#304157",
  },
};

function svg(width, height, title, t, body) {
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}" role="img">
<title>${title}</title>
<rect x=".5" y=".5" width="${width - 1}" height="${height - 1}" rx="18" fill="${t.bg}" stroke="${t.edge}"/>
<g font-family="Segoe UI, Helvetica, Arial, sans-serif" fill="${t.ink}">
${body}
</g>
</svg>\n`;
}

function text(x, y, label, size, color, weight = 400, extra = "") {
  return `<text x="${x}" y="${y}" font-size="${size}" fill="${color}" font-weight="${weight}"${extra}>${label}</text>\n`;
}

function guide(t) {
  let body = `<defs><pattern id="dots" width="16" height="16" patternUnits="userSpaceOnUse"><circle cx="8" cy="8" r="1.1" fill="${t.dot}"/></pattern></defs>
<rect x="8" y="8" width="884" height="266" rx="14" fill="url(#dots)"/>
<rect x="38" y="40" width="354" height="184" rx="16" fill="${t.panel}" stroke="${t.edge}"/>
<path d="M38 104H392" stroke="${t.edge}"/>
<path d="M62 65l8 7-8 7m13 0h9" fill="none" stroke="${t.violet}" stroke-width="3" stroke-linecap="round"/>
`;
  body += text(99, 79, "Show me seat C03.", 23, t.ink, 600);
  body += `<g font-family="Consolas, Menlo, monospace">\n`;
  body += text(62, 139, "get_app_state", 18, t.muted);
  body += text(62, 171, '[e11] Button "C03"', 19, t.accent, 700);
  body += text(62, 202, 'point_at  →  e11', 18, t.muted);
  body += `</g>
<path d="M393 160 C447 160 429 104 485 104" stroke="${t.accent}" fill="none" stroke-width="2.5" stroke-dasharray="4 6" stroke-linecap="round"/>
<path d="M475 95l10 9-10 9" stroke="${t.accent}" fill="none" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round"/>
<rect x="506" y="24" width="346" height="216" rx="16" fill="${t.panel}" stroke="${t.edge}"/>
<path d="M506 74H852" stroke="${t.edge}"/>
<circle cx="817" cy="49" r="5" fill="${t.accent}"/>
`;
  body += text(530, 56, "Seat map", 20, t.ink, 600);
  for (let i = 0; i < 12; i++) {
    const x = 530 + (i % 4) * 77;
    const y = 88 + Math.floor(i / 4) * 47;
    const label = "ABC"[Math.floor(i / 4)] + "0" + (1 + i % 4);
    const active = label === "C03";
    body += `<rect x="${x}" y="${y}" width="67" height="38" rx="8" fill="${active ? t.tint : t.bg}" stroke="${active ? t.accent : t.edge}" stroke-width="${active ? 2.5 : 1}"/>\n`;
    body += text(x + 33.5, y + 25, label, 18, active ? t.accent : t.muted, 600, ' text-anchor="middle"');
  }
  body += `<image href="data:image/png;base64,${hand}" x="624" y="108" width="210" height="210" style="image-rendering:pixelated"/>
<rect x="760" y="224" width="118" height="40" rx="10" fill="#060a12" stroke="#394353"/>\n`;
  body += text(819, 250, "Click C03", 18, "#ffffff", 600, ' text-anchor="middle"');
  return svg(900, 282, "Guided example · Leadhand points to seat C03 and waits for your click", t, body);
}

function median(samples, key) {
  assert(samples.length === data.rounds && samples.length > 0);
  const values = samples.map(s => s[key]).sort((a, b) => a - b);
  assert(values.every(v => Number.isFinite(v) && v > 0));
  const mid = Math.floor(values.length / 2);
  return (values[mid] + values[values.length - 1 - mid]) / 2;
}

function chart(t) {
  assert.equal(data.cases.length, 2);
  const rows = Object.entries(servers).map(([key, name]) => ({
    name, version: data.versions[key], values: data.cases.map(c => median(c.samples, key)),
  }));
  const max = Math.max(...rows.flatMap(row => row.values));
  const scale = 365 / max;
  const colors = [t.accent, t.violet];
  let body = text(24, 42, "Median read time", 23, t.ink, 700);
  body += text(24, 66, "Lower is better", 17, t.muted);
  data.cases.forEach(({ rows, columns }, i) => {
    const x = 355 + i * 164;
    body += `<rect x="${x}" y="36" width="16" height="16" rx="4" fill="${colors[i]}"/>\n`;
    body += text(x + 25, 51, `${rows * columns} buttons`, 20, t.ink, 600);
  });
  rows.forEach(({ name, version, values }, i) => {
    const y = 82 + 84 * i;
    body += `<path d="M24 ${y}H676" stroke="${t.edge}"/>\n`;
    body += text(24, y + 38, name, 22, t.ink, 600);
    body += text(24, y + 63, version, 17, t.muted);
    values.forEach((v, j) => {
      const w = Number((v * scale).toFixed(2));
      const top = y + 19 + 30 * j;
      body += `<rect x="159" y="${top}" width="${w}" height="16" rx="4" fill="${colors[j]}"/>\n`;
      body += text(169 + w, top + 15, `${v.toFixed(1)} ms`, 21, t.ink, 600);
    });
  });
  return svg(700, 340, "Median MCP round trip for a text-only window read", t, body);
}

for (const [mode, theme] of Object.entries(themes)) {
  for (const [name, draw] of Object.entries({ guide, benchmark: chart })) {
    writeFileSync(new URL(`.github/resources/${name}-${mode}.svg`, root), draw(theme));
  }
}
