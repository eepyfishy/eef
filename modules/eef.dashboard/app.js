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
const HISTORY_POINTS = 180;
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
function linePath(samples, width, height, now, span) {
  const points = (samples ?? []).filter(([ms]) => now - ms <= span);
  if (points.length === 0) return '';
  return points.map(([ms, value], index) => {
    const x = width - ((now - ms) / span) * width;
    const y = height - (Math.max(0, Math.min(100, value)) / 100) * height;
    return `${index === 0 ? 'M' : 'L'}${x.toFixed(1)} ${y.toFixed(1)}`;
  }).join(' ');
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
  if (matchMedia('(prefers-reduced-motion: reduce)').matches) { paint(1); return mark; }
  paint(0);
  let began = null;
  const step = now => {
    began ??= now;
    const t = Math.min(1, (now - began) / MARK_MS);
    paint(t);
    if (t < 1) requestAnimationFrame(step);
  };
  requestAnimationFrame(step);
  return mark;
}

const state = {
  status: null, trust: null, graphs: [], ui: null, history: {},
  link: {last_ok_ms: null, failures: 0, since_ms: null}, page: 'network', panel: null, selectedGraph: null,
};
const names = () => Object.fromEntries((state.status?.world?.devices ?? []).map(d => [d.node_id, d.name || d.node_id]));
const trustOf = id => (state.trust?.nodes ?? []).find(n => n.node_id === id) ?? {};
const deviceOf = id => (state.status?.world?.devices ?? []).find(d => d.node_id === id);
// Coordinator history first; the page's own samples when the coordinator keeps none.
const series = (id, key) => {
  const kept = historySeries(trustOf(id).history, key === 'cpu' ? 1 : key === 'ram' ? 2 : 3);
  return kept.length ? kept : state.history[id]?.[key] ?? [];
};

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
function openPanel(kind, id) {
  state.panel = {kind, id};
  renderPanel();
}
function renderPanel() {
  const panel = $('panel');
  if (!state.panel) { panel.classList.remove('open'); panel.replaceChildren(); return; }
  const close = element('button', 'close', '×');
  close.setAttribute('aria-label', 'Close');
  close.addEventListener('click', () => { state.panel = null; renderPanel(); });
  const body = state.panel.kind === 'node' ? nodePanel(state.panel.id) : jobPanel(state.panel.id);
  panel.replaceChildren(close, ...body);
  panel.classList.add('open');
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
  const running = state.graphs.filter(g => g.status === 'running').flatMap(g => (g.parts ?? [])
    .filter(p => p.status === 'running' && (p.placed_on || p.node_id) === id).map(p => `${g.graph_id} / ${p.part_id}`));
  out.push(line('running', running.length ? running.join(', ') : 'nothing'));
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
    row.append(element('span', 'lane-name', lane.name));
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
function networkPage() {
  const page = element('section', 'map-page');
  const width = 1000, height = 600;
  const devices = state.status?.world?.devices ?? [];
  const {hub, spots} = mapLayout(devices, state.status?.coordinator?.pc, width, height);
  const plot = svg('svg', {viewBox: `0 0 ${width} ${height}`, class: 'map'});
  const links = Object.fromEntries((state.trust?.nodes ?? []).map(n => [n.node_id, n.link]));
  const running = state.graphs.filter(g => g.status === 'running').flatMap(g => (g.parts ?? []).filter(p => p.status === 'running'));
  for (const spot of spots) {
    const d = spot.device, link = links[d.node_id];
    const grade = d.connected ? (link?.grade ?? 'unmeasured') : 'down';
    const path = `M${hub.x} ${hub.y} L${spot.x.toFixed(1)} ${spot.y.toFixed(1)}`;
    plot.append(svg('path', {d: path, class: `wire ${grade}`}));
    const mx = (hub.x + spot.x) / 2, my = (hub.y + spot.y) / 2;
    plot.append(svgText({x: mx, y: my - 12, class: 'wire-label'},
      !d.connected ? 'offline' : link ? `${link.rtt_ms?.toFixed?.(0) ?? '?'} ms  ±${link.jitter_ms?.toFixed?.(0) ?? '?'}  ${link.loss_percent ?? 0}% lost` : 'link not measured'));
    for (const [index] of running.filter(p => (p.placed_on || p.node_id) === d.node_id).entries()) {
      const dot = svg('circle', {r: 4, class: 'work'});
      dot.append(svg('animateMotion', {dur: '1.6s', repeatCount: 'indefinite', path, begin: `${index * 0.4}s`}));
      plot.append(dot);
    }
  }
  const pc = (spot, isHub) => {
    const d = spot.device;
    const g = svg('g', {class: `pc${d?.connected === false ? ' down' : ''}${trustOf(d?.node_id).busy ? ' busy' : ''}${isHub ? ' hub' : ''}`,
      transform: `translate(${spot.x.toFixed(1)} ${spot.y.toFixed(1)})`, tabindex: '0', role: 'button'});
    const cpu = percent(d?.telemetry?.cpu);
    const t = d?.telemetry ?? {};
    const ram = t.ram_total_bytes ? Math.round((t.ram_used_bytes / t.ram_total_bytes) * 100) : null;
    g.append(svg('circle', {r: 58, class: 'hit'}));
    for (const [r, value, cls] of [[46, cpu, 'arc-cpu'], [40, ram, 'arc-ram']]) {
      g.append(svg('circle', {r, class: 'track'}));
      if (value !== null) g.append(svg('circle', {r, class: cls, pathLength: 100, 'stroke-dasharray': `${value} 100`, transform: 'rotate(-90)'}));
    }
    g.append(svg('circle', {r: 30, class: 'lens'}));
    if (isHub) g.append(svg('circle', {r: 24, class: 'lens inner'}));
    g.append(svgText({y: 6, class: 'big'}, cpu === null ? '–' : `${cpu}`));
    g.append(svgText({y: 82, class: 'name'}, d?.name ?? state.status?.coordinator?.pc ?? 'coordinator'));
    g.append(svgText({y: 100, class: 'detail'}, [isHub ? 'coordinator' : null, d?.connected === false ? 'offline' : `cpu ${cpu ?? '–'}  ram ${ram ?? '–'}`].filter(Boolean).join(' · ')));
    if (d) {
      const open = () => openPanel('node', d.node_id);
      g.addEventListener('click', open);
      g.addEventListener('keydown', e => { if (e.key === 'Enter') open(); });
    }
    return g;
  };
  plot.append(pc(hub, true));
  for (const spot of spots) plot.append(pc(spot, false));
  const foot = element('p', 'map-foot');
  const online = devices.filter(d => d.connected).length;
  foot.append(num(`${online}/${devices.length}`), ' PCs online   ', num(`${running.length}`), ' parts running   ',
    element('span', 'dim', 'outer arc cpu · inner arc memory · click a PC'));
  page.append(plot, foot);
  if (!devices.length) page.append(element('p', 'dim', 'No eef node has connected yet. Pair one with eef invite.'));
  return page;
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

const PAGES = {network: ['network', networkPage], nodes: ['eef nodes', nodesPage], jobs: ['jobs', jobsPage],
  models: ['models', modelsPage], notifications: ['notices', notificationsPage],
  modules: ['modules', modulesPage], settings: ['settings', settingsPage]};

// Pages with forms are built once (again when the first data arrives), so
// typing is never lost; the others follow every refresh.
const LIVE = new Set(['network', 'nodes', 'jobs', 'models', 'modules']);
let builtPage = null, builtWithData = false;
function render(force = true) {
  const page = PAGES[state.page] ? state.page : 'network';
  for (const link of document.querySelectorAll('nav a')) link.classList.toggle('on', link.dataset.page === page);
  $('role').textContent = state.status ? roleText(state.status) : 'connecting…';
  if (!force && builtPage === page && !LIVE.has(page) && builtWithData) { if (state.panel) renderPanel(); return; }
  builtWithData = Boolean(state.status);
  const view = PAGES[page][1]();
  if (builtPage !== page) view.classList.add('enter');
  builtPage = page;
  $('view').replaceChildren(view);
  if (state.panel) renderPanel();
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
  $('brand').prepend(logo(54));
  const nav = $('nav');
  for (const [id, [label]] of Object.entries(PAGES)) {
    const a = element('a', '', label);
    a.href = `#${id}`;
    a.dataset.page = id;
    nav.append(a);
  }
  const route = () => { state.page = location.hash.slice(1) || 'network'; render(true); };
  addEventListener('hashchange', route);
  addEventListener('keydown', e => { if (e.key === 'Escape' && state.panel) { state.panel = null; renderPanel(); } });
  route();
  document.addEventListener('visibilitychange', schedule);
  schedule();
}
start();
