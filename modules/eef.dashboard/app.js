// The default eef dashboard module. It uses only the public API, with the
// same sign-in and grants as any other client. It refreshes every 2 s while
// the tab is visible and not at all while it is hidden. Home is the network:
// each PC drawn in the monoline style of the o-v-o mark.

// view:begin (pure functions, tested by tools/test-dashboard-module.mjs)
const percent = value =>
  Number.isFinite(value) && value >= 0 && value <= 1 ? Math.round(value * 100) : null;

const bytes = value => {
  if (!Number.isFinite(value) || value < 0) return null;
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  let size = value, unit = 0;
  while (size >= 1024 && unit < units.length - 1) { size /= 1024; unit += 1; }
  return `${size.toFixed(unit < 2 ? 0 : 1)} ${units[unit]}`;
};

const ago = (ms, now) => {
  if (!Number.isFinite(ms) || ms > now) return null;
  const seconds = Math.round((now - ms) / 1000);
  if (seconds < 60) return `${seconds}s ago`;
  if (seconds < 3600) return `${Math.floor(seconds / 60)}m ago`;
  return `${Math.floor(seconds / 3600)}h ago`;
};

const displayText = displays => {
  if (!Array.isArray(displays) || displays.length === 0) return null;
  return displays
    .map(d => `${d.bounds.width}×${d.bounds.height}` +
      (d.scale_percent !== 100 ? ` at ${d.scale_percent}%` : '') +
      (d.refresh_hz ? `, ${d.refresh_hz} Hz` : '') +
      (d.primary ? ' (main)' : ''))
    .join('; ');
};

// The coordinator's recent pings to an eef node (eef nodes show `link`).
const linkText = link => {
  if (!link) return null;
  const parts = [];
  if (Number.isFinite(link.rtt_ms)) parts.push(`${link.rtt_ms} ms`);
  if (Number.isFinite(link.jitter_ms)) parts.push(`±${link.jitter_ms} ms`);
  parts.push(`${link.loss_percent}% lost`);
  return parts.join(', ');
};
const linkBadge = {good: ['link good', 'ok'], degraded: ['link degraded', 'warn'], bad: ['link bad', 'off']};

// One card per eef node, joining /api/status devices with eef nodes show.
function nodeCards(status, trust, now) {
  const byId = new Map((trust?.nodes ?? []).map(n => [n.node_id, n]));
  const devices = status?.world?.devices ?? [];
  return devices
    .map(device => {
      const record = byId.get(device.node_id) ?? {};
      const t = device.telemetry ?? {};
      const badges = [];
      badges.push(device.connected ? ['connected', 'ok'] : ['offline', 'off']);
      if (record.busy) badges.push([`busy: ${(record.busy_reasons ?? []).join(', ').replaceAll('_', ' ') || 'yes'}`, 'warn']);
      if (record.trust) badges.push([record.trust === 'owner_controlled' ? 'yours' : 'borrowed', '']);
      if (device.connected && linkBadge[record.link?.grade]) badges.push(linkBadge[record.link.grade]);
      const cpu = percent(t.cpu);
      const used = Number.isFinite(t.ram_used_bytes) ? t.ram_used_bytes : null;
      const total = Number.isFinite(t.ram_total_bytes) ? t.ram_total_bytes : null;
      const rows = [
        ['CPU', cpu === null ? 'not reported' : `${cpu}%`, cpu],
        ['RAM', used !== null && total ? `${bytes(used)} of ${bytes(total)}` : 'not reported',
          used !== null && total ? Math.round((used / total) * 100) : null],
        ['Disk free', Number.isFinite(t.disk_free_gb) ? `${t.disk_free_gb} GB` : 'not reported', null],
        ['Displays', displayText(record.displays ?? t.displays) ?? 'not reported', null],
        ['Link', (device.connected && linkText(record.link)) || 'not measured yet', null],
        ['Last heard', ago(device.last_seen_ms, now) ?? 'not reported', null],
      ];
      return {id: device.node_id, name: device.name || device.node_id, badges, rows};
    })
    .sort((a, b) => a.name.localeCompare(b.name));
}

// The coordinator this page talks to: which PC, its state, whether this page
// still reaches it, and any eef node that advertises itself as a standby.
// `link` is {last_ok_ms, failures, since_ms} kept by the page.
function coordinatorCard(status, link, now) {
  const c = status?.coordinator ?? {};
  const reachable = link.failures === 0 && Number.isFinite(link.last_ok_ms);
  const badges = [];
  badges.push(reachable ? ['answering', 'ok'] : ['not answering', 'off']);
  if (c.state === 'active') badges.push(['active', 'ok']);
  else if (c.state === 'waiting_for_node') badges.push(['waiting for an eef node', 'warn']);
  else if (c.state) badges.push([String(c.state).replaceAll('_', ' '), 'warn']);
  const standby = (status?.world?.devices ?? [])
    .filter(d => d?.network?.coordinator?.state === 'standby')
    .map(d => `${d.name || d.node_id} (${d.connected ? 'connected' : 'offline'})`);
  const uptime = status?.world?.uptime;
  const rows = [
    ['PC', c.pc || 'not reported'],
    ['Coordinator ID', c.id || 'not reported'],
    ['Priority', Number.isFinite(c.priority) ? String(c.priority) : 'not reported'],
    ['eef nodes connected', String(c.connected_nodes ?? 0)],
    ['Version', status?.version ?? 'not reported'],
    ['Running for', Number.isFinite(uptime) ? ago(now - uptime * 1000, now)?.replace(' ago', '') ?? 'not reported' : 'not reported'],
    ['Last answer', ago(link.last_ok_ms, now) ?? 'none yet'],
    ['Standby coordinator', standby.length ? standby.join(', ') : 'none'],
  ];
  if (!reachable && link.failures > 0) {
    rows.splice(6, 0, ['Unreachable', `${link.failures} tr${link.failures === 1 ? 'y' : 'ies'} since ${ago(link.since_ms, now) ?? 'just now'}`]);
  }
  return {id: c.id || 'coordinator', name: c.pc || status?.name || 'Coordinator', badges, rows: rows.map(([k, v]) => [k, v, null])};
}

function roleText(status) {
  const id = status?.coordinator?.id;
  const count = status?.coordinator?.connected_nodes ?? 0;
  return `This PC runs the coordinator${id ? ` (${id})` : ''} · eef ${status?.version ?? '?'} · ` +
    `${count} eef node${count === 1 ? '' : 's'} connected`;
}

// Recent samples kept by the page: {node_id: {cpu: [[ms, 0..100]], ram: [...]}}.
// Nothing is stored; a reload starts empty.
const HISTORY_POINTS = 300;
const HISTORY_SPAN_MS = 10 * 60 * 1000;
function remember(history, status, now) {
  for (const device of status?.world?.devices ?? []) {
    if (!device.connected) continue;
    const t = device.telemetry ?? {};
    const cpu = percent(t.cpu);
    const ram = Number.isFinite(t.ram_used_bytes) && t.ram_total_bytes > 0
      ? Math.round((t.ram_used_bytes / t.ram_total_bytes) * 100) : null;
    const entry = history[device.node_id] ??= {cpu: [], ram: []};
    for (const [key, value] of [['cpu', cpu], ['ram', ram]]) {
      if (value === null) continue;
      entry[key].push([now, value]);
      if (entry[key].length > HISTORY_POINTS) entry[key].splice(0, entry[key].length - HISTORY_POINTS);
    }
  }
  return history;
}

// An SVG path for samples [[ms, 0..100]] drawn into width × height,
// the newest at the right edge and `span` ms across.
// A time gap longer than `gap` (the page was closed, the PC was offline)
// breaks the line rather than drawing across it.
function linePath(samples, width, height, now, span, gap = 15000) {
  const points = (samples ?? []).filter(([ms]) => now - ms <= span);
  if (points.length === 0) return '';
  return points.map(([ms, value], index) => {
    const x = width - ((now - ms) / span) * width;
    const y = height - (Math.max(0, Math.min(100, value)) / 100) * height;
    const jump = index === 0 || ms - points[index - 1][0] > gap;
    return `${jump ? 'M' : 'L'}${x.toFixed(1)} ${y.toFixed(1)}`;
  }).join(' ');
}

// Drop samples older than the span, and PCs with none left.
function trimHistory(history, now, span = HISTORY_SPAN_MS) {
  const out = {};
  for (const [id, keys] of Object.entries(history ?? {})) {
    const kept = {};
    for (const [key, samples] of Object.entries(keys ?? {})) {
      if (!Array.isArray(samples)) continue;
      const fresh = samples.filter(p => Array.isArray(p) && Number.isFinite(p[0]) && Number.isFinite(p[1]) && now - p[0] <= span && p[0] <= now);
      if (fresh.length) kept[key] = fresh.slice(-HISTORY_POINTS);
    }
    if (Object.keys(kept).length) out[id] = {cpu: [], ram: [], ...kept};
  }
  return out;
}

// The coordinator's history first; this browser's samples fill the times
// the coordinator has nothing for.
function mergeSeries(server, local, step = 5000) {
  const kept = [...(server ?? [])];
  const near = ms => kept.some(([at]) => Math.abs(at - ms) < step);
  const merged = kept.concat((local ?? []).filter(([ms]) => !near(ms)));
  return merged.sort((a, b) => a[0] - b[0]);
}

// Tiles across the top of the overview.
function overviewTiles(status, graphs) {
  const devices = status?.world?.devices ?? [];
  const online = devices.filter(d => d.connected);
  const cpus = online.map(d => percent(d.telemetry?.cpu)).filter(v => v !== null);
  const used = online.reduce((sum, d) => sum + (d.telemetry?.ram_used_bytes ?? 0), 0);
  const total = online.reduce((sum, d) => sum + (d.telemetry?.ram_total_bytes ?? 0), 0);
  const running = (graphs ?? []).filter(g => g.status === 'running');
  const parts = running.flatMap(g => g.parts ?? []).filter(p => p.status === 'running');
  return [
    ['PCs online', `${online.length}`, `of ${devices.length} known`],
    ['Average CPU', cpus.length ? `${Math.round(cpus.reduce((a, b) => a + b, 0) / cpus.length)}%` : '—', 'across online PCs'],
    ['Memory in use', total ? bytes(used) : '—', total ? `of ${bytes(total)}` : 'not reported'],
    ['Running', `${running.length}`, `${parts.length} part${parts.length === 1 ? '' : 's'} active`],
  ];
}

// A job graph laid out as one lane per PC, parts in order of dependency depth.
function graphLanes(graph, names) {
  const parts = graph?.parts ?? [];
  const byId = new Map(parts.map(p => [p.part_id, p]));
  const depth = new Map();
  const depthOf = (id, seen = new Set()) => {
    if (depth.has(id)) return depth.get(id);
    if (seen.has(id)) return 0;
    seen.add(id);
    const deps = byId.get(id)?.depends_on ?? [];
    const value = deps.length ? 1 + Math.max(...deps.map(d => depthOf(d, seen))) : 0;
    depth.set(id, value);
    return value;
  };
  const lanes = new Map();
  for (const part of parts) {
    const node = part.placed_on || part.node_id;
    if (!lanes.has(node)) lanes.set(node, {node_id: node, name: names[node] || node, parts: []});
    lanes.get(node).parts.push({...part, column: depthOf(part.part_id)});
  }
  for (const lane of lanes.values()) lane.parts.sort((a, b) => a.column - b.column || a.part_id.localeCompare(b.part_id));
  return {columns: parts.length ? 1 + Math.max(...parts.map(p => depthOf(p.part_id))) : 0,
    lanes: [...lanes.values()].sort((a, b) => a.name.localeCompare(b.name))};
}

// Notices sent from this coordinator are one-part graphs named notice-*.
function noticeLog(graphs, names) {
  return (graphs ?? [])
    .filter(g => g.graph_id?.startsWith('notice-'))
    .map(g => {
      const part = (g.parts ?? [])[0] ?? {};
      const params = part.params ?? {};
      return {id: g.graph_id, node: names[part.node_id] || part.node_id || '?',
        title: params.title ?? 'Notice', status: g.status, ms: g.created_ms};
    })
    .sort((a, b) => (b.ms ?? 0) - (a.ms ?? 0));
}

// Positions for the network map: the coordinator's PC in the middle, the
// other PCs on a wide ellipse around it, the first to the right.
function mapLayout(devices, coordinatorPc, width, height) {
  const cx = width / 2, cy = height / 2, rx = width * 0.3, ry = height * 0.34;
  const centre = devices.find(d => d.specs?.hostname === coordinatorPc || d.name === coordinatorPc);
  const others = devices.filter(d => d !== centre);
  // Two PCs sit side by side, centred.
  if (others.length === 1) {
    return {hub: {device: centre ?? null, x: cx - rx / 2, y: cy}, spots: [{device: others[0], x: cx + rx / 2, y: cy}]};
  }
  const spots = others.map((d, i) => {
    const angle = (2 * Math.PI * i) / Math.max(1, others.length);
    return {device: d, x: cx + rx * Math.cos(angle), y: cy + ry * Math.sin(angle)};
  });
  return {hub: {device: centre ?? null, x: cx, y: cy}, spots};
}

// The coordinator's rolling history for one node ([ms, cpu, ram, gpu] points)
// as [[ms, value]] samples for one figure; key is 1 (CPU), 2 (RAM) or 3 (GPU).
function historySeries(points, key) {
  return (points ?? []).filter(p => Array.isArray(p) && Number.isFinite(p[0]) && Number.isFinite(p[key]))
    .map(p => [p[0], p[key]]);
}

// The person's own use against the eef node's busy limits, from heartbeat
// local_usage: [label, value text, fraction 0..1 or null, limit fraction or null].
function usageRows(usage) {
  if (!usage) return [];
  const l = usage.limits ?? {};
  const pct = (v, limit, label) => [label, Number.isFinite(v) ? `${Math.round(v)}%` : '—',
    Number.isFinite(v) ? v / 100 : null, limit > 0 ? limit / 100 : null];
  const vramMax = Math.max(l.vram_mb || 0, usage.vram_mb || 0) * 1.25 || 1;
  return [
    pct(usage.cpu_percent, l.cpu_percent, 'cpu'),
    pct(usage.ram_percent, l.ram_percent, 'ram'),
    pct(usage.gpu_percent, l.gpu_percent, 'gpu'),
    ['vram', Number.isFinite(usage.vram_mb) ? `${Math.round(usage.vram_mb)} MiB` : '—',
      Number.isFinite(usage.vram_mb) ? usage.vram_mb / vramMax : null, l.vram_mb > 0 ? l.vram_mb / vramMax : null],
  ];
}

// Models per eef node from /api/status: [{node_id, name, models: [...]}].
function modelsByNode(status) {
  const names = Object.fromEntries((status?.world?.devices ?? []).map(d => [d.node_id, d.name || d.node_id]));
  const groups = new Map();
  for (const m of status?.models ?? []) {
    if (!groups.has(m.node_id)) groups.set(m.node_id, {node_id: m.node_id, name: names[m.node_id] ?? m.node_id, models: []});
    groups.get(m.node_id).models.push({id: m.model_id, backend: m.backend, status: m.status || 'unknown',
      inputs: m.model_metadata?.input_modalities ?? [], capabilities: m.model_metadata?.capabilities ?? []});
  }
  return [...groups.values()].sort((a, b) => a.name.localeCompare(b.name));
}
// Routes: #<page>, plus /node/<id> or /job/<id> when a panel is open, so
// Back closes the panel and a link opens straight to it.
const PAGE_IDS = ['network', 'nodes', 'jobs', 'models', 'notifications', 'modules', 'settings'];
function parseRoute(hash) {
  const [page, kind, ...rest] = String(hash ?? '').replace(/^#\/?/, '').split('/');
  const id = rest.length ? decodeURIComponent(rest.join('/')) : '';
  return {page: PAGE_IDS.includes(page) ? page : 'network',
    panel: ['node', 'job'].includes(kind) && id ? {kind, id} : null};
}
function routeHash(page, panel) {
  return `#${page}${panel ? `/${panel.kind}/${encodeURIComponent(panel.id)}` : ''}`;
}

// Quick search over PCs, jobs and models: best matches first (name starts
// with the text, then contains it), at most `limit`.
function searchItems(status, graphs, text, limit = 6) {
  const q = String(text ?? '').trim().toLowerCase();
  if (!q) return [];
  const items = [
    ...(status?.world?.devices ?? []).map(d => ({kind: 'node', id: d.node_id, label: d.name || d.node_id, hint: 'PC'})),
    ...(graphs ?? []).map(g => ({kind: 'job', id: g.graph_id, label: g.graph_id, hint: String(g.status ?? '').replaceAll('_', ' ')})),
    ...(status?.models ?? []).map(m => ({kind: 'model', id: m.model_id, label: m.model_id, hint: 'model'})),
  ];
  const seen = new Set();
  return items
    .map(item => ({item, at: item.label.toLowerCase().indexOf(q)}))
    .filter(({item, at}) => at >= 0 && !seen.has(`${item.kind}:${item.id}`) && seen.add(`${item.kind}:${item.id}`))
    .sort((a, b) => (a.at !== 0) - (b.at !== 0) || a.item.label.localeCompare(b.item.label))
    .slice(0, limit)
    .map(({item}) => item);
}
// view:end

// ---- page --------------------------------------------------------------
const SVG = 'http://www.w3.org/2000/svg';
const $ = id => document.getElementById(id);
const element = (tag, className, text) => {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined && text !== null) node.textContent = text;
  return node;
};
const svg = (tag, attributes = {}) => {
  const node = document.createElementNS(SVG, tag);
  for (const [key, value] of Object.entries(attributes)) node.setAttribute(key, value);
  return node;
};
const svgText = (attributes, text) => {
  const node = svg('text', attributes);
  node.textContent = text;
  return node;
};

// The o-v-o mark, drawn as tray intro 2A (tools/gen_logo.py): each piece
// and its mirror together; the v from its tip, then the bridges outward,
// then the lenses around from their inner edge. 1.2 s, once, no pupils.
const MARK = [
  ['M128 157.2 L150 122.5', 'M128 157.2 L106 122.5'],
  ['M150 122.5 L172.6 122.5', 'M106 122.5 L83.4 122.5'],
  ['M172.6 122.5 A34.7 34.7 0 0 1 241.9 122.5 A34.7 34.7 0 0 1 172.6 122.5',
    'M83.4 122.5 A34.7 34.7 0 0 0 14 122.5 A34.7 34.7 0 0 0 83.4 122.5'],
];
// gen_logo.py's timeline: v 0-0.28, bridges 0.28-0.60, lenses 0.60-1, smoothstep.
const MARK_PHASES = [[0, 0.28], [0.28, 0.32], [0.60, 0.40]];
const MARK_MS = 1200;
function markProgress(t) {
  return MARK_PHASES.map(([start, span]) => {
    const x = Math.max(0, Math.min(1, (t - start) / span));
    return x * x * (3 - 2 * x);
  });
}
// A mark whose draw-in is driven from outside: paint(t) for t in 0..1.
function logo(width) {
  const mark = svg('svg', {viewBox: '0 80 256 90', width, height: width * 90 / 256, class: 'mark', 'aria-hidden': 'true'});
  const pieces = MARK.map(pair => pair.map(d => {
    const path = svg('path', {d, pathLength: '1', 'stroke-dasharray': '1 2'});
    mark.append(path);
    return path;
  }));
  const paint = t => markProgress(t).forEach((f, i) => {
    for (const path of pieces[i]) {
      path.setAttribute('stroke-dashoffset', String(1 - f));
      path.style.visibility = f > 0 ? 'visible' : 'hidden';
    }
  });
  return {mark, paint};
}

// The first load of a visit opens like an eef notice (crates/tray/src/
// overlay.rs): the mark draws in large in the middle (1 s), waits 0.25 s,
// then shrinks into its place in the sidebar (0.4 s, in-out cubic) while
// the page fades in (0.45 s). Later loads in the same visit show it in place.
const INTRO = {build: 1000, pause: 250, move: 400, fade: 450};
const INTRO_KEY = 'eef.intro-played';
const easeInOut = x => x < 0.5 ? 4 * x * x * x : 1 - (-2 * x + 2) ** 3 / 2;
const smooth = x => x * x * (3 - 2 * x);
const clamp01 = x => Math.max(0, Math.min(1, x));
function intro(small) {
  const shell = $('shell');
  let played = false;
  try { played = Boolean(sessionStorage.getItem(INTRO_KEY)); sessionStorage.setItem(INTRO_KEY, '1'); } catch { /* no storage: play */ }
  if (played || matchMedia('(prefers-reduced-motion: reduce)').matches) { small.paint(1); return; }
  const big = logo(Math.min(560, innerWidth * 0.5));
  const layer = $('intro');
  layer.append(big.mark);
  layer.hidden = false;
  small.mark.style.visibility = 'hidden';
  shell.style.setProperty('--fade', '0');
  big.paint(0);
  const from = big.mark.getBoundingClientRect();
  let began = null;
  const step = now => {
    began ??= now;
    const elapsed = now - began;
    big.paint(clamp01(elapsed / INTRO.build));
    const moved = easeInOut(clamp01((elapsed - INTRO.build - INTRO.pause) / INTRO.move));
    const to = small.mark.getBoundingClientRect();
    const scale = 1 + (to.width / from.width - 1) * moved;
    const dx = (to.left + to.width / 2 - (from.left + from.width / 2)) * moved;
    const dy = (to.top + to.height / 2 - (from.top + from.height / 2)) * moved;
    big.mark.style.transform = `translate(${dx}px, ${dy}px) scale(${scale})`;
    const fadeStart = INTRO.build + INTRO.pause + INTRO.move - 50;
    shell.style.setProperty('--fade', String(smooth(clamp01((elapsed - fadeStart) / INTRO.fade))));
    if (elapsed < fadeStart + INTRO.fade) { requestAnimationFrame(step); return; }
    small.paint(1);
    small.mark.style.visibility = '';
    layer.replaceChildren();
    layer.hidden = true;
    shell.style.removeProperty('--fade');
  };
  requestAnimationFrame(step);
}

const state = {
  status: null, trust: null, graphs: [], ui: null, history: {},
  link: {last_ok_ms: null, failures: 0, since_ms: null}, page: 'network', panel: null, selectedGraph: null,
};
const names = () => Object.fromEntries((state.status?.world?.devices ?? []).map(d => [d.node_id, d.name || d.node_id]));
const trustOf = id => (state.trust?.nodes ?? []).find(n => n.node_id === id) ?? {};
const deviceOf = id => (state.status?.world?.devices ?? []).find(d => d.node_id === id);
// Coordinator history first; this browser's cached samples fill the rest.
const series = (id, key) => mergeSeries(
  historySeries(trustOf(id).history, key === 'cpu' ? 1 : key === 'ram' ? 2 : 3), state.history[id]?.[key]);
// Chart history survives reloads: kept in this browser for 10 minutes.
const HISTORY_KEY = 'eef.history.v1';
function loadHistory() {
  try {
    const saved = JSON.parse(localStorage.getItem(HISTORY_KEY) ?? 'null');
    return saved?.version === 1 ? trimHistory(saved.nodes, Date.now()) : {};
  } catch { return {}; }
}
function saveHistory() {
  try {
    state.history = trimHistory(state.history, Date.now());
    localStorage.setItem(HISTORY_KEY, JSON.stringify({version: 1, nodes: state.history}));
  } catch { /* storage full or blocked: charts still work for this visit */ }
}

async function get(path) {
  const response = await fetch(path, {headers: {Accept: 'application/json'}});
  if (!response.ok) throw new Error(`${path} answered ${response.status}`);
  return response.json();
}
async function post(path, body) {
  const response = await fetch(path, {method: 'POST', headers: {'Content-Type': 'application/json', Accept: 'application/json'}, body: JSON.stringify(body)});
  const value = await response.json().catch(() => ({}));
  if (!response.ok || value.success === false) throw new Error(value.error || value.message || `${path} answered ${response.status}`);
  return value;
}
async function graphCommand(command) {
  const {runtime_id} = await get('/api/commands/graphs');
  return post('/api/commands/graphs', {schema_version: 1, expected_runtime_id: runtime_id, command});
}
function toast(text, kind = '') {
  const box = element('div', `toast ${kind}`, text);
  $('toasts').append(box);
  setTimeout(() => box.classList.add('gone'), 3800);
  setTimeout(() => box.remove(), 4400);
}
const num = (text, className = '') => element('span', `num ${className}`.trim(), text);
function line(label, value) {
  const row = element('div', 'kv');
  row.append(element('span', 'k', label), typeof value === 'string' ? element('span', 'v', value) : value);
  return row;
}

// A monoline chart: one stroke per figure, newest at the right.
function chartSvg(lines, {width = 560, height = 120, span = 10 * 60 * 1000} = {}) {
  const plot = svg('svg', {viewBox: `0 0 ${width} ${height}`, preserveAspectRatio: 'none', class: 'chart'});
  plot.append(svg('line', {x1: 0, x2: width, y1: height - 0.5, y2: height - 0.5, class: 'base'}));
  const now = Date.now();
  for (const [samples, className] of lines) {
    const d = linePath(samples, width, height - 2, now, span);
    if (d) plot.append(svg('path', {d, class: `stroke ${className}`}));
  }
  return plot;
}

// ---- side panel --------------------------------------------------------
// Opening or closing a panel changes the address, so Back closes it.
function openPanel(kind, id) {
  location.hash = routeHash(state.page, {kind, id});
}
function closePanel() {
  location.hash = routeHash(state.page, null);
}
const panelLink = (kind, id, text) => {
  const a = element('a', 'jump', text);
  a.href = routeHash(state.page, {kind, id});
  return a;
};
function renderPanel() {
  const panel = $('panel');
  if (!state.panel) { panel.classList.remove('open'); panel.replaceChildren(); return; }
  const scroll = panel.scrollTop;
  const close = element('button', 'close', 'close  esc');
  close.setAttribute('aria-label', 'Close details');
  close.addEventListener('click', closePanel);
  const body = state.panel.kind === 'node' ? nodePanel(state.panel.id) : jobPanel(state.panel.id);
  panel.replaceChildren(close, ...body);
  panel.classList.add('open');
  panel.scrollTop = scroll;
}

function nodePanel(id) {
  const device = deviceOf(id);
  if (!device) return [element('p', 'dim', 'This eef node is no longer listed.')];
  const trust = trustOf(id);
  const card = nodeCards(state.status, state.trust, Date.now()).find(c => c.id === id);
  const t = device.telemetry ?? {};
  const out = [element('h2', '', device.name || id)];
  const state_ = [device.connected ? 'connected' : 'offline', trust.trust === 'borrowed' ? 'borrowed' : 'yours',
    trust.busy ? `busy · ${(trust.busy_reasons ?? []).join(', ').replaceAll('_', ' ')}` : 'not busy'];
  out.push(element('p', 'sub', state_.join('  ·  ')));
  const specs = device.specs ?? {};
  out.push(element('p', 'dim small', [specs.cpu_name?.trim(), specs.cpu_cores ? `${specs.cpu_cores} threads` : null,
    specs.ram_mb ? `${Math.round(specs.ram_mb / 1024)} GB` : null, specs.platform].filter(Boolean).join(' · ')));
  out.push(element('h3', '', 'last 10 minutes'));
  out.push(chartSvg([[series(id, 'cpu'), 'a'], [series(id, 'ram'), 'b'], [series(id, 'gpu'), 'c']]));
  const legend = element('p', 'legend');
  for (const [k, c] of [['cpu', 'a'], ['ram', 'b'], ['gpu', 'c']]) legend.append(element('span', `key ${c}`, k));
  out.push(legend);
  const usage = usageRows(t.local_usage);
  if (usage.length) {
    out.push(element('h3', '', 'own use against busy limits'));
    for (const [label, text, value, limit] of usage) {
      const bar = element('div', 'limit');
      const fill = element('i');
      fill.style.width = `${Math.min(100, (value ?? 0) * 100)}%`;
      if (value !== null && limit !== null && value >= limit) bar.classList.add('over');
      bar.append(fill);
      if (limit !== null) { const tick = element('b'); tick.style.left = `${limit * 100}%`; bar.append(tick); }
      const row = element('div', 'meter');
      row.append(element('span', 'k', label), bar, num(text));
      out.push(row);
    }
    const o = t.local_usage.override;
    out.push(element('p', 'dim small', o
      ? `Override: ${o.mode}, set by ${o.set_by.replace('_', ' ')}${o.reason ? ` (${o.reason})` : ''}${o.expires_ms ? `, until ${new Date(o.expires_ms).toLocaleTimeString()}` : ''}.`
      : 'No override; the built-in detector decides.'));
  } else {
    out.push(element('p', 'dim small', 'This eef node does not report its use against busy limits (needs 0.5 test.4 or later).'));
  }
  out.push(element('h3', '', 'details'));
  for (const [label, value] of card?.rows ?? []) if (!['CPU', 'RAM'].includes(label)) out.push(line(label.toLowerCase(), value));
  const running = state.graphs.filter(g => g.status === 'running' && (g.parts ?? [])
    .some(p => p.status === 'running' && (p.placed_on || p.node_id) === id));
  const jobs = element('span', 'v links');
  if (!running.length) jobs.append('nothing');
  for (const g of running) jobs.append(panelLink('job', g.graph_id, g.graph_id));
  out.push(line('running', jobs));
  const models = modelsByNode(state.status).find(g => g.node_id === id)?.models ?? [];
  out.push(line('models', models.length ? models.map(m => m.id).join(', ') : 'none advertised'));
  return out;
}

function jobPanel(id) {
  const graph = state.graphs.find(g => g.graph_id === id);
  if (!graph) return [element('p', 'dim', 'This job graph is no longer listed.')];
  const out = [element('h2', '', graph.graph_id), element('p', 'sub', String(graph.status).replaceAll('_', ' '))];
  if (graph.status === 'running') {
    const stop = element('button', 'stop', 'Stop');
    stop.addEventListener('click', async () => {
      stop.disabled = true;
      try { await graphCommand({operation: 'stop', graph: graph.graph_id}); toast('Stop sent; running parts are asked to end.'); }
      catch (error) { toast(error.message, 'bad'); stop.disabled = false; }
    });
    out.push(stop);
  }
  const layout = graphLanes(graph, names());
  const lanes = element('div', 'lanes');
  for (const lane of layout.lanes) {
    const row = element('div', 'lane');
    const nodeId = Object.entries(names()).find(([, name]) => name === lane.name)?.[0];
    row.append(nodeId ? panelLink('node', nodeId, lane.name) : element('span', 'lane-name', lane.name));
    const track = element('div', 'track');
    track.style.setProperty('--columns', Math.max(1, layout.columns));
    for (const part of lane.parts) {
      const box = element('div', `part ${part.status}`);
      box.style.gridColumn = String(part.column + 1);
      box.append(element('span', 'pid', part.part_id), element('span', 'dim small', `${part.capability} · ${String(part.status).replaceAll('_', ' ')}`));
      track.append(box);
    }
    row.append(track);
    lanes.append(row);
  }
  out.push(element('h3', '', 'parts by PC'), lanes);
  out.push(line('created', new Date(graph.created_ms).toLocaleString()),
    line('approved', graph.approved_ms ? new Date(graph.approved_ms).toLocaleString() : 'not yet'),
    line('updated', ago(graph.updated_ms, Date.now()) ?? '—'));
  return out;
}

// ---- pages -------------------------------------------------------------
// Home: the network itself. Each PC is a lens with its CPU (outer) and
// memory (inner) as arcs; running parts travel along the links.
// Home: the network itself. Each PC is a lens with its CPU (outer) and
// memory (inner) as arcs; running parts travel along the links. Built once
// and then updated in place, so hover, focus and moving dots are never reset.
let mapView = null;
const HINT_KEY = 'eef.map-hint-seen';
function mapShape() {
  const devices = state.status?.world?.devices ?? [];
  return `${state.status?.coordinator?.pc ?? ''}|${devices.map(d => d.node_id).join(',')}`;
}
function networkPage() {
  if (mapView && mapView.shape === mapShape()) { updateMap(); return mapView.page; }
  const page = element('section', 'map-page');
  const width = 1000, height = 600;
  const devices = state.status?.world?.devices ?? [];
  const {hub, spots} = mapLayout(devices, state.status?.coordinator?.pc, width, height);
  const plot = svg('svg', {viewBox: `0 0 ${width} ${height}`, class: 'map'});
  const wires = svg('g'), dots = svg('g'), pcs = svg('g');
  plot.append(wires, dots, pcs);
  const view = {shape: mapShape(), page, wires: new Map(), pcs: new Map(), dots, dotKey: ''};
  for (const spot of spots) {
    const id = spot.device.node_id;
    const path = `M${hub.x} ${hub.y} L${spot.x.toFixed(1)} ${spot.y.toFixed(1)}`;
    const group = svg('g', {class: 'link', tabindex: '0', role: 'button'});
    const hit = svg('path', {d: path, class: 'wire-hit'});
    const wire = svg('path', {d: path, class: 'wire'});
    const label = svgText({x: (hub.x + spot.x) / 2, y: (hub.y + spot.y) / 2 - 12, class: 'wire-label'}, '');
    group.append(hit, wire, label);
    group.addEventListener('click', () => openPanel('node', id));
    group.addEventListener('keydown', e => { if (e.key === 'Enter') openPanel('node', id); });
    wires.append(group);
    view.wires.set(id, {wire, label, path});
  }
  const pc = (spot, isHub) => {
    const d = spot.device;
    const g = svg('g', {class: 'pc', transform: `translate(${spot.x.toFixed(1)} ${spot.y.toFixed(1)})`, tabindex: '0', role: 'button'});
    g.append(svg('circle', {r: 62, class: 'hit'}), svg('circle', {r: 52, class: 'halo'}));
    const arcs = {};
    for (const [r, cls] of [[46, 'arc-cpu'], [40, 'arc-ram']]) {
      g.append(svg('circle', {r, class: 'track'}));
      arcs[cls] = svg('circle', {r, class: cls, pathLength: 100, 'stroke-dasharray': '0 100', transform: 'rotate(-90)'});
      g.append(arcs[cls]);
    }
    g.append(svg('circle', {r: 30, class: 'lens'}));
    if (isHub) g.append(svg('circle', {r: 24, class: 'lens inner'}));
    const big = svgText({y: 6, class: 'big'}, '–');
    const name = svgText({y: 82, class: 'name'}, d?.name ?? state.status?.coordinator?.pc ?? 'coordinator');
    const detail = svgText({y: 100, class: 'detail'}, '');
    g.append(big, name, detail);
    if (d) {
      g.setAttribute('aria-label', `${d.name || d.node_id}: open details`);
      g.addEventListener('click', () => openPanel('node', d.node_id));
      g.addEventListener('keydown', e => { if (e.key === 'Enter') openPanel('node', d.node_id); });
    }
    pcs.append(g);
    view.pcs.set(d?.node_id ?? '', {g, arcs, big, detail, isHub, id: d?.node_id});
  };
  pc(hub, true);
  for (const spot of spots) pc(spot, false);
  const stage = element('div', 'stage');
  const hint = element('p', 'hint', 'Click a PC or a link for details. Keys 1–7 switch pages, / searches.');
  if (localStorage.getItem(HINT_KEY)) hint.hidden = true;
  stage.append(plot, hint);
  const side = element('aside', 'map-list');
  const foot = element('p', 'map-foot');
  page.append(stage, side, foot);
  view.side = side;
  view.foot = foot;
  view.hint = hint;
  mapView = view;
  updateMap();
  if (!devices.length) page.append(element('p', 'dim', 'No eef node has connected yet. Pair one with eef invite.'));
  return page;
}
function updateMap() {
  const view = mapView;
  const devices = state.status?.world?.devices ?? [];
  const links = Object.fromEntries((state.trust?.nodes ?? []).map(n => [n.node_id, n.link]));
  const running = state.graphs.filter(g => g.status === 'running')
    .flatMap(g => (g.parts ?? []).filter(p => p.status === 'running').map(p => ({graph: g.graph_id, part: p.part_id, node: p.placed_on || p.node_id})));
  for (const d of devices) {
    const wire = view.wires.get(d.node_id);
    if (wire) {
      const link = links[d.node_id];
      wire.wire.setAttribute('class', `wire ${d.connected ? (link?.grade ?? 'unmeasured') : 'down'}`);
      wire.label.textContent = !d.connected ? 'offline' : link
        ? `${link.rtt_ms?.toFixed?.(0) ?? '?'} ms  ±${link.jitter_ms?.toFixed?.(0) ?? '?'}  ${link.loss_percent ?? 0}% lost` : 'link not measured';
    }
  }
  for (const item of view.pcs.values()) {
    const d = item.id ? deviceOf(item.id) : null;
    const t = d?.telemetry ?? {};
    const cpu = percent(t.cpu);
    const ram = t.ram_total_bytes ? Math.round((t.ram_used_bytes / t.ram_total_bytes) * 100) : null;
    item.arcs['arc-cpu'].setAttribute('stroke-dasharray', `${cpu ?? 0} 100`);
    item.arcs['arc-ram'].setAttribute('stroke-dasharray', `${ram ?? 0} 100`);
    item.big.textContent = cpu === null ? '–' : `${cpu}`;
    item.detail.textContent = [item.isHub ? 'coordinator' : null, d?.connected === false ? 'offline' : `cpu ${cpu ?? '–'}  ram ${ram ?? '–'}`].filter(Boolean).join(' · ');
    const selected = state.panel?.kind === 'node' && state.panel.id === item.id;
    item.g.setAttribute('class', `pc${d?.connected === false ? ' down' : ''}${trustOf(item.id).busy ? ' busy' : ''}${item.isHub ? ' hub' : ''}${selected ? ' selected' : ''}`);
  }
  // Moving dots are re-made only when the running parts change, so they
  // keep moving smoothly between refreshes.
  const key = running.map(r => `${r.graph}/${r.part}@${r.node}`).join(',');
  if (key !== view.dotKey) {
    view.dotKey = key;
    const dots = [];
    const perNode = {};
    for (const r of running) {
      const wire = view.wires.get(r.node);
      if (!wire) continue;
      const index = (perNode[r.node] = (perNode[r.node] ?? -1) + 1);
      const dot = svg('circle', {r: 4, class: 'work'});
      dot.append(svg('animateMotion', {dur: '1.6s', repeatCount: 'indefinite', path: wire.path, begin: `${index * 0.4}s`}));
      dots.push(dot);
    }
    view.dots.replaceChildren(...dots);
  }
  // The list beside the map: the same PCs and jobs, to pick from.
  const side = [element('h3', '', 'PCs')];
  for (const d of devices) {
    const cpu = percent(d.telemetry?.cpu);
    const row = element('a', `pick${state.panel?.kind === 'node' && state.panel.id === d.node_id ? ' on' : ''}${d.connected ? '' : ' off'}`);
    row.href = routeHash('network', {kind: 'node', id: d.node_id});
    row.append(element('span', '', d.name || d.node_id), num(d.connected ? `${cpu ?? '–'}%` : 'offline'));
    side.push(row);
  }
  side.push(element('h3', '', 'jobs'));
  const recent = [...state.graphs].reverse().slice(0, 6);
  if (!recent.length) side.push(element('p', 'dim small', 'none yet'));
  for (const g of recent) {
    const row = element('a', `pick${state.panel?.kind === 'job' && state.panel.id === g.graph_id ? ' on' : ''}`);
    row.href = routeHash('network', {kind: 'job', id: g.graph_id});
    row.append(element('span', '', g.graph_id), element('span', `status ${g.status}`, String(g.status).replaceAll('_', ' ')));
    side.push(row);
  }
  const all = element('a', 'more', 'all jobs →');
  all.href = '#jobs';
  side.push(all);
  view.side.replaceChildren(...side);
  const online = devices.filter(d => d.connected).length;
  view.foot.replaceChildren(num(`${online}/${devices.length}`), ' PCs online   ', num(`${running.length}`), ' parts running   ',
    element('span', 'dim', 'outer arc cpu · inner arc memory'));
}

function nodesPage() {
  const page = element('section', 'list');
  for (const card of nodeCards(state.status, state.trust, Date.now())) {
    const device = deviceOf(card.id) ?? {};
    const row = element('button', 'row node-row');
    const head = element('div', 'row-head');
    head.append(element('span', 'title', card.name), element('span', 'dim', card.badges.map(b => b[0]).join(' · ')));
    const figures = element('div', 'figures');
    const t = device.telemetry ?? {};
    const cpu = percent(t.cpu);
    const ram = t.ram_total_bytes ? Math.round((t.ram_used_bytes / t.ram_total_bytes) * 100) : null;
    figures.append(num(cpu === null ? '–' : `${cpu}%`, 'a'), element('span', 'dim', 'cpu'),
      num(ram === null ? '–' : `${ram}%`, 'b'), element('span', 'dim', 'ram'),
      num(Number.isFinite(t.disk_free_gb) ? `${t.disk_free_gb} GB` : '–'), element('span', 'dim', 'free'));
    row.append(head, figures, chartSvg([[series(card.id, 'cpu'), 'a'], [series(card.id, 'ram'), 'b']], {height: 54}));
    row.addEventListener('click', () => openPanel('node', card.id));
    page.append(row);
  }
  if (!page.childElementCount) page.append(element('p', 'dim', 'No eef node has connected yet.'));
  return page;
}

function jobsPage() {
  const page = element('section', 'list');
  const graphs = [...state.graphs].reverse();
  if (!graphs.length) page.append(element('p', 'dim', 'No job graphs yet. Propose one with eef graphs propose.'));
  for (const graph of graphs) {
    const row = element('button', `row job-row ${graph.status}`);
    const parts = graph.parts ?? [];
    const pcs = [...new Set(parts.map(p => names()[p.placed_on || p.node_id] ?? p.node_id))];
    row.append(element('span', 'title', graph.graph_id), element('span', `status ${graph.status}`, String(graph.status).replaceAll('_', ' ')),
      element('span', 'dim', `${parts.length} part${parts.length === 1 ? '' : 's'} on ${pcs.join(', ')}`),
      num(ago(graph.updated_ms, Date.now()) ?? ''));
    row.addEventListener('click', () => openPanel('job', graph.graph_id));
    page.append(row);
  }
  return page;
}

function modelsPage() {
  const page = element('section', 'list');
  const groups = modelsByNode(state.status);
  if (!groups.length) page.append(element('p', 'dim', 'No eef node advertises a model. Models are chosen on each PC (eefn models).'));
  for (const group of groups) {
    page.append(element('h3', '', group.name));
    for (const m of group.models) {
      const row = element('div', 'row model-row');
      row.append(element('span', 'title mono', m.id), element('span', `status ${m.status}`, m.status),
        element('span', 'dim', `${m.backend} · ${m.inputs.join(' + ') || 'text'} in`), element('code', 'try', `eef models run ${m.id} "hello"`));
      page.append(row);
    }
  }
  page.append(element('p', 'dim small note', 'Running a model is an ordinary job graph: eef models run sends one prompt and prints the answer. Ollama loads a model on first use. Chat lives in eve.'));
  return page;
}

function notificationsPage() {
  const page = element('section', 'split');
  const form = element('form', 'form');
  form.append(element('h3', '', 'send a test notice'));
  const node = element('select');
  for (const d of (state.status?.world?.devices ?? []).filter(d => d.connected)) {
    const option = element('option', '', d.name || d.node_id);
    option.value = d.node_id;
    node.append(option);
  }
  const title = element('input');
  title.value = 'Hello from the dashboard';
  title.maxLength = 120;
  const body = element('textarea');
  body.rows = 3;
  body.placeholder = 'optional text';
  for (const [label, input] of [['pc', node], ['title', title], ['text', body]]) {
    const field = element('label', '', label);
    field.append(input);
    form.append(field);
  }
  const button = element('button', 'go', 'Send');
  button.type = 'submit';
  form.append(button);
  form.addEventListener('submit', async event => {
    event.preventDefault();
    button.disabled = true;
    try {
      const graph = `notice-${Date.now()}`;
      const notice = {title: title.value.trim() || 'Test', ...(body.value.trim() ? {body: body.value.trim()} : {})};
      const spec = {parts: [{part_id: 'notice', node_id: node.value, capability: 'notify.show', action: 'show', params: notice,
        resource_id: null, model_id: null, backend: null, model_role: null, max_execution_ms: 10000, max_result_bytes: 4096,
        depends_on: [], repeat_safe: false, max_attempts: 1, continuous: null, yield_to_user: true, alternates: []}]};
      await graphCommand({operation: 'propose', graph, spec});
      await graphCommand({operation: 'approve', graph});
      toast('Sent. It shows on that PC.');
      refresh();
    } catch (error) { toast(error.message, 'bad'); }
    button.disabled = false;
  });
  const log = element('div', 'list');
  log.append(element('h3', '', 'sent from this coordinator'));
  const items = noticeLog(state.graphs, names());
  if (!items.length) log.append(element('p', 'dim', 'Nothing sent yet.'));
  for (const item of items.slice(0, 30)) {
    const row = element('div', 'row');
    row.append(element('span', 'title', item.title), element('span', `status ${item.status}`, item.status),
      element('span', 'dim', item.node), num(ago(item.ms, Date.now()) ?? ''));
    log.append(row);
  }
  page.append(form, log);
  return page;
}

function modulesPage() {
  const page = element('section', 'list');
  page.append(element('h3', '', 'dashboards on this coordinator'));
  for (const d of state.ui?.dashboards ?? []) {
    const row = element('div', 'row');
    row.append(element('span', 'title mono', `${d.id} ${d.version}`), element('span', 'dim', d.description ?? ''),
      element('span', 'status', d.id === state.ui.active ? 'open' : `eef ui use ${d.id}`));
    page.append(row);
  }
  page.append(element('p', 'dim small note', 'Remove one with eef ui remove. The built-in page is always at /app/recovery.'));
  page.append(element('h3', '', 'on each eef node'));
  for (const d of state.status?.world?.devices ?? []) {
    const row = element('div', 'row');
    row.append(element('span', 'title', d.name), element('span', 'dim', (d.capabilities ?? []).filter(c => !c.startsWith('pipeline.')).join(' · ')));
    page.append(row);
  }
  page.append(element('p', 'dim small note', 'Python, media and input modules are installed and switched on each PC (eefn modules), never from here.'));
  return page;
}

function settingsPage() {
  const page = element('section', 'split');
  const left = element('div', 'form');
  left.append(element('h3', '', 'notices on an eef node'));
  const node = element('select');
  for (const d of (state.status?.world?.devices ?? []).filter(d => d.connected)) {
    const option = element('option', '', d.name || d.node_id);
    option.value = d.node_id;
    node.append(option);
  }
  const pick = element('label', '', 'pc');
  pick.append(node);
  const out = element('div', 'form');
  left.append(pick, out);
  const load = async () => {
    out.replaceChildren(element('p', 'dim', 'reading…'));
    try {
      const reply = await post('/api/commands/node/notification-settings', {schema_version: 1, node_id: node.value, command: {show: {}}});
      const s = reply.data?.settings ?? reply.settings ?? {};
      const sound = element('input'); sound.type = 'checkbox'; sound.checked = s.sound_enabled !== false;
      const volume = element('input'); volume.type = 'range'; volume.min = 0; volume.max = 200; volume.step = 5; volume.value = s.sound_volume_percent ?? 100;
      const shown = num(`${volume.value}%`);
      volume.addEventListener('input', () => { shown.textContent = `${volume.value}%`; });
      const opacity = element('input'); opacity.type = 'range'; opacity.min = 0; opacity.max = 1; opacity.step = 0.02; opacity.value = s.box_opacity ?? 0.28;
      const anchor = element('select');
      for (const value of ['bottom-centre', 'centre', 'top-centre']) {
        const option = element('option', '', value.replace('-', ' ')); option.value = value; option.selected = s.anchor === value; anchor.append(option);
      }
      const save = element('button', 'go', 'Save on that PC');
      save.type = 'button';
      save.addEventListener('click', async () => {
        try {
          await post('/api/commands/node/notification-settings', {schema_version: 1, node_id: node.value, command: {set: {
            anchor: anchor.value, box_opacity: String(opacity.value), sound_volume: Number(volume.value),
            no_sound: !sound.checked, default_sound: sound.checked && s.sound_enabled === false}}});
          toast('Saved on that PC.');
        } catch (error) { toast(error.message, 'bad'); }
      });
      const fields = [['sound', sound], ['volume', volume, shown], ['box opacity', opacity], ['position', anchor]];
      out.replaceChildren(...fields.map(([label, input, extra]) => { const f = element('label', 'inline', label); f.append(input); if (extra) f.append(extra); return f; }), save,
        element('p', 'dim small', 'Applies only where that PC allows remote settings. The person at that PC can always change them there.'));
    } catch (error) { out.replaceChildren(element('p', 'dim', error.message)); }
  };
  node.addEventListener('change', load);
  const right = element('div', 'list');
  right.append(element('h3', '', 'this coordinator'));
  const c = state.status?.coordinator ?? {};
  const coord = coordinatorCard(state.status ?? {}, state.link, Date.now());
  for (const [label, value] of coord.rows) right.append(line(label.toLowerCase(), value));
  right.append(line('runtime', state.status?.runtime_id ?? '—'), line('pc', c.pc ?? '—'));
  page.append(left, right);
  setTimeout(load, 0);
  return page;
}

// Each page: label, group, icon (monoline paths in a 24-unit box), builder.
const ICONS = {
  network: ['M12 12m-3 0a3 3 0 1 0 6 0a3 3 0 1 0 -6 0', 'M5 5m-2 0a2 2 0 1 0 4 0a2 2 0 1 0 -4 0', 'M19 19m-2 0a2 2 0 1 0 4 0a2 2 0 1 0 -4 0', 'M19 5m-2 0a2 2 0 1 0 4 0a2 2 0 1 0 -4 0', 'M6.5 6.5L9.8 9.8M14.2 14.2L17.5 17.5M14.2 9.8L17.5 6.5'],
  nodes: ['M3 5h18v11H3z', 'M8 20h8M12 16v4'],
  jobs: ['M4 6h10M4 12h16M4 18h7', 'M17 4l3 2-3 2'],
  models: ['M12 3l8 4.5v9L12 21l-8-4.5v-9z', 'M12 12l8-4.5M12 12v9M12 12L4 7.5'],
  notifications: ['M6 16V11a6 6 0 0 1 12 0v5l2 2H4z', 'M10 20a2 2 0 0 0 4 0'],
  modules: ['M4 4h7v7H4zM13 4h7v7h-7zM4 13h7v7H4z', 'M16.5 13v7M13 16.5h7'],
  settings: ['M12 12m-3 0a3 3 0 1 0 6 0a3 3 0 1 0 -6 0', 'M12 2v3M12 19v3M2 12h3M19 12h3M4.9 4.9l2.1 2.1M17 17l2.1 2.1M4.9 19.1L7 17M17 7l2.1-2.1'],
};
const PAGES = {
  network: ['network', 'your network', networkPage], nodes: ['eef nodes', 'your network', nodesPage],
  jobs: ['jobs', 'work', jobsPage], models: ['models', 'work', modelsPage],
  notifications: ['notices', 'setup', notificationsPage], modules: ['modules', 'setup', modulesPage],
  settings: ['settings', 'setup', settingsPage],
};
function icon(name) {
  const box = svg('svg', {viewBox: '0 0 24 24', class: 'icon', 'aria-hidden': 'true'});
  for (const d of ICONS[name]) box.append(svg('path', {d}));
  return box;
}

// Pages with forms are built once (again when the first data arrives), so
// typing is never lost; the others follow every refresh.
const LIVE = new Set(['network', 'nodes', 'jobs', 'models', 'modules']);
let builtPage = null, builtWithData = false;
function render(force = true) {
  const page = state.page;
  for (const link of document.querySelectorAll('#nav a')) {
    const on = link.dataset.page === page;
    link.classList.toggle('on', on);
    if (on) link.setAttribute('aria-current', 'page'); else link.removeAttribute('aria-current');
  }
  $('role').textContent = state.status ? roleText(state.status) : 'connecting…';
  $('page-title').textContent = PAGES[page][0];
  if (!force && builtPage === page && !LIVE.has(page) && builtWithData) { renderPanel(); return; }
  builtWithData = Boolean(state.status);
  const view = PAGES[page][2]();
  if (builtPage !== page) view.classList.add('enter');
  builtPage = page;
  if ($('view').firstChild !== view) $('view').replaceChildren(view);
  renderPanel();
}

function searchBox() {
  const input = $('search');
  const list = $('results');
  let items = [];
  const show = () => {
    items = searchItems(state.status, state.graphs, input.value);
    list.replaceChildren(...items.map((item, i) => {
      const a = element('a', `result${i === 0 ? ' first' : ''}`);
      a.href = item.kind === 'model' ? '#models' : routeHash(state.page, item);
      a.append(element('span', '', item.label), element('span', 'dim', item.hint));
      a.addEventListener('click', () => { input.value = ''; show(); input.blur(); });
      return a;
    }));
    list.hidden = !items.length;
  };
  input.addEventListener('input', show);
  input.addEventListener('keydown', e => {
    if (e.key === 'Enter' && items[0]) { list.firstChild.click(); location.hash = list.firstChild.getAttribute('href'); }
    if (e.key === 'Escape') { input.value = ''; show(); input.blur(); e.stopPropagation(); }
  });
}

// ---- refresh -----------------------------------------------------------
const REFRESH_MS = 2000;
let timer = null, tick = 0;
async function refresh() {
  try {
    const slow = tick % 3 === 0;
    tick += 1;
    const [status, trust, graphs, ui] = await Promise.all([
      get('/api/status'), get('/api/commands/nodes'),
      slow ? get('/api/commands/graphs') : null, slow ? get('/api/commands/ui') : null,
    ]);
    state.status = status;
    state.trust = trust;
    if (graphs) state.graphs = graphs.graphs ?? [];
    if (ui) state.ui = ui;
    remember(state.history, status, Date.now());
    saveHistory();
    state.link = {last_ok_ms: Date.now(), failures: 0, since_ms: null};
    $('conn').className = 'conn ok';
    $('conn').textContent = 'live';
  } catch {
    state.link.failures += 1;
    state.link.since_ms ??= Date.now();
    $('conn').className = 'conn bad';
    $('conn').textContent = 'coordinator not answering';
  }
  render(false);
}
function schedule() {
  clearTimeout(timer);
  if (document.visibilityState === 'visible') refresh().finally(() => { timer = setTimeout(schedule, REFRESH_MS); });
}

function start() {
  const mark = logo(150);
  $('brand').append(mark.mark);
  intro(mark);
  const nav = $('nav');
  let group = null, index = 0;
  for (const [id, [label, section]] of Object.entries(PAGES)) {
    index += 1;
    if (section !== group) { group = section; nav.append(element('p', 'group', section)); }
    const a = element('a');
    a.href = `#${id}`;
    a.dataset.page = id;
    a.append(icon(id), element('span', '', label), element('kbd', '', String(index)));
    nav.append(a);
  }
  searchBox();
  const route = () => {
    const {page, panel} = parseRoute(location.hash);
    const pageChanged = page !== state.page;
    state.page = page;
    state.panel = panel;
    if (panel && mapView?.hint && !mapView.hint.hidden) { mapView.hint.hidden = true; localStorage.setItem(HINT_KEY, '1'); }
    render(pageChanged);
  };
  addEventListener('hashchange', route);
  addEventListener('keydown', e => {
    const typing = /^(INPUT|TEXTAREA|SELECT)$/.test(document.activeElement?.tagName ?? '');
    if (e.key === 'Escape' && state.panel) { closePanel(); return; }
    if (typing || e.ctrlKey || e.metaKey || e.altKey) return;
    if (e.key === '/') { e.preventDefault(); $('search').focus(); return; }
    const page = Object.keys(PAGES)[Number(e.key) - 1];
    if (page) location.hash = `#${page}`;
  });
  state.history = loadHistory();
  state.page = null;
  route();
  document.addEventListener('visibilitychange', schedule);
  schedule();
}
start();
