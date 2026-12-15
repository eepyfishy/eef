// The default eef dashboard module. It uses only the public API, with the
// same sign-in and grants as any other client. It refreshes every 2 s while
// the tab is visible and not at all while it is hidden.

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
// other PCs on a circle around it.
function mapLayout(devices, coordinatorPc, width, height) {
  const cx = width / 2, cy = height / 2, radius = Math.min(width, height) * 0.36;
  const centre = devices.find(d => d.specs?.hostname === coordinatorPc || d.name === coordinatorPc);
  const others = devices.filter(d => d !== centre);
  const spots = others.map((d, i) => {
    const angle = -Math.PI / 2 + (2 * Math.PI * i) / Math.max(1, others.length);
    return {device: d, x: cx + radius * Math.cos(angle), y: cy + radius * Math.sin(angle)};
  });
  return {hub: {device: centre ?? null, x: cx, y: cy}, spots};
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

// The o-v-o mark, drawn in place (geometry of tools/gen_logo.py, 256 units).
function logo(size) {
  const mark = svg('svg', {viewBox: '0 30 256 190', width: size, height: size * 190 / 256, class: 'logo', 'aria-hidden': 'true'});
  for (const d of ['M106 122.5 L128 157.2 L150 122.5', 'M83.4 122.5 H106', 'M150 122.5 H172.6',
    'M14 122.5 a34.7 34.7 0 1 0 69.4 0 a34.7 34.7 0 1 0 -69.4 0',
    'M172.6 122.5 a34.7 34.7 0 1 0 69.4 0 a34.7 34.7 0 1 0 -69.4 0']) {
    mark.append(svg('path', {d, pathLength: '1'}));
  }
  return mark;
}

const state = {
  status: null, trust: null, graphs: [], ui: null, history: {}, selectedGraph: null,
  link: {last_ok_ms: null, failures: 0, since_ms: null}, page: 'overview', readOnly: false,
};
const PALETTE = ['#7aa2ff', '#5fd1b0', '#f0b45a', '#e07ad0', '#9ad35f', '#ff8a7a'];
const names = () => Object.fromEntries((state.status?.world?.devices ?? []).map(d => [d.node_id, d.name || d.node_id]));
const colorOf = id => {
  const ids = (state.status?.world?.devices ?? []).map(d => d.node_id).sort();
  return PALETTE[Math.max(0, ids.indexOf(id)) % PALETTE.length];
};

async function get(path) {
  const response = await fetch(path, {headers: {Accept: 'application/json'}});
  if (!response.ok) throw new Error(`${path} answered ${response.status}`);
  return response.json();
}
async function post(path, body) {
  if (state.readOnly) throw new Error('this is a read-only preview; nothing was sent');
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

// ---- pieces ------------------------------------------------------------
function chart(title, key, height = 150) {
  const box = element('section', 'panel chart');
  const head = element('div', 'panel-head');
  head.append(element('h3', '', title));
  const legend = element('div', 'legend');
  const width = 600, now = Date.now(), span = 6 * 60 * 1000;
  const plot = svg('svg', {viewBox: `0 0 ${width} ${height}`, preserveAspectRatio: 'none', class: 'plot'});
  for (const y of [0.25, 0.5, 0.75]) plot.append(svg('line', {x1: 0, x2: width, y1: height * y, y2: height * y, class: 'grid'}));
  for (const device of state.status?.world?.devices ?? []) {
    const samples = state.history[device.node_id]?.[key];
    if (!samples?.length) continue;
    const d = linePath(samples, width, height, now, span);
    const color = colorOf(device.node_id);
    plot.append(svg('path', {d: `${d} L${width} ${height} L${d.split(' ')[0].slice(1)} ${height} Z`, class: 'area', fill: color}));
    plot.append(svg('path', {d, class: 'line', stroke: color}));
    const item = element('span', 'key');
    const dot = element('i');
    dot.style.background = color;
    item.append(dot, `${device.name}  ${samples.at(-1)[1]}%`);
    legend.append(item);
  }
  if (!legend.childElementCount) legend.append(element('span', 'muted', 'Collecting samples…'));
  head.append(legend);
  box.append(head, plot, element('p', 'axis muted', 'last 6 minutes, since this page opened'));
  return box;
}

function sparkline(samples, color) {
  const plot = svg('svg', {viewBox: '0 0 120 28', preserveAspectRatio: 'none', class: 'spark'});
  const d = linePath(samples, 120, 28, Date.now(), 3 * 60 * 1000);
  if (d) plot.append(svg('path', {d, stroke: color, class: 'line'}));
  return plot;
}

function badgeRow(badges) {
  const row = element('div', 'badges');
  for (const [text, kind] of badges) row.append(element('span', `badge ${kind}`, text));
  return row;
}

function rows(list) {
  const dl = element('dl');
  for (const [label, value] of list) dl.append(element('dt', '', label), element('dd', '', value));
  return dl;
}

function statusPill(status) {
  return element('span', `pill ${status}`, String(status ?? 'unknown').replaceAll('_', ' '));
}

// ---- pages -------------------------------------------------------------
function overviewPage() {
  const page = element('div', 'page');
  const tiles = element('div', 'tiles');
  for (const [label, value, note] of overviewTiles(state.status, state.graphs)) {
    const tile = element('div', 'tile');
    tile.append(element('span', 'tile-label', label), element('strong', '', value), element('span', 'muted', note));
    tiles.append(tile);
  }
  const charts = element('div', 'two');
  charts.append(chart('CPU', 'cpu'), chart('Memory', 'ram'));
  const lower = element('div', 'two');
  const coordinator = coordinatorCard(state.status ?? {}, state.link, Date.now());
  const coord = element('section', 'panel');
  coord.append(element('h3', '', 'Coordinator'), badgeRow(coordinator.badges), rows(coordinator.rows));
  const work = element('section', 'panel');
  work.append(element('h3', '', 'Work'));
  const recent = state.graphs.filter(g => !g.graph_id.startsWith('notice-')).slice(-6).reverse();
  if (!recent.length) work.append(element('p', 'muted', 'No job graphs yet. Propose one with eef graphs propose.'));
  for (const graph of recent) {
    const line = element('button', 'listrow');
    line.append(element('span', '', graph.graph_id), element('span', 'muted', `${graph.parts?.length ?? 0} parts`), statusPill(graph.status));
    line.addEventListener('click', () => { state.selectedGraph = graph.graph_id; go('jobs'); });
    work.append(line);
  }
  lower.append(coord, work);
  page.append(tiles, charts, lower);
  return page;
}

function nodesPage() {
  const page = element('div', 'page cards');
  const cards = nodeCards(state.status, state.trust, Date.now());
  if (!cards.length) page.append(element('p', 'muted', 'No eef node has connected yet. Pair one with eef invite.'));
  const devices = Object.fromEntries((state.status?.world?.devices ?? []).map(d => [d.node_id, d]));
  for (const card of cards) {
    const device = devices[card.id] ?? {};
    const box = element('article', 'panel node');
    box.style.setProperty('--accent', colorOf(card.id));
    const head = element('div', 'node-head');
    head.append(element('h3', '', card.name), badgeRow(card.badges));
    const specs = device.specs ?? {};
    const sub = [specs.cpu_name?.trim(), specs.cpu_cores ? `${specs.cpu_cores} threads` : null, specs.ram_mb ? `${Math.round(specs.ram_mb / 1024)} GB RAM` : null].filter(Boolean).join(' · ');
    const meters = element('div', 'meters');
    const history = state.history[card.id] ?? {};
    for (const [label, key] of [['CPU', 'cpu'], ['Memory', 'ram']]) {
      const meter = element('div', 'meter-row');
      const last = history[key]?.at(-1)?.[1];
      meter.append(element('span', 'muted', label), sparkline(history[key], colorOf(card.id)), element('strong', '', last === undefined ? '—' : `${last}%`));
      meters.append(meter);
    }
    const gpu = specs.gpu_model || specs.gpu_family;
    const extra = [
      ['GPU', gpu ? `${gpu}${specs.gpu_vram_mb ? `, ${Math.round(specs.gpu_vram_mb / 1024)} GB` : ''}` : 'not reported by this eef node'],
      ['Temperatures', 'not reported by this eef node'],
    ];
    box.append(head, element('p', 'muted small', sub || ' '), meters,
      rows([...card.rows.filter(([label]) => !['CPU', 'RAM'].includes(label)).map(([l, v]) => [l, v]), ...extra]));
    page.append(box);
  }
  return page;
}

function jobsPage() {
  const page = element('div', 'page jobs');
  const list = element('section', 'panel joblist');
  list.append(element('h3', '', 'Job graphs'));
  const graphs = [...state.graphs].reverse();
  if (!graphs.length) list.append(element('p', 'muted', 'No job graphs yet.'));
  state.selectedGraph ??= graphs.find(g => g.status === 'running')?.graph_id ?? graphs[0]?.graph_id;
  for (const graph of graphs) {
    const line = element('button', `listrow${graph.graph_id === state.selectedGraph ? ' on' : ''}`);
    line.append(element('span', '', graph.graph_id), statusPill(graph.status));
    line.addEventListener('click', () => { state.selectedGraph = graph.graph_id; render(); });
    list.append(line);
  }
  const view = element('section', 'panel graph');
  const graph = state.graphs.find(g => g.graph_id === state.selectedGraph);
  if (graph) {
    const head = element('div', 'panel-head');
    head.append(element('h3', '', graph.graph_id), statusPill(graph.status));
    if (graph.status === 'running') {
      const stop = element('button', 'danger', 'Stop');
      stop.addEventListener('click', async () => {
        stop.disabled = true;
        try { await graphCommand({operation: 'stop', graph: graph.graph_id}); toast('Stop sent. Running parts are asked to end.', 'ok'); }
        catch (error) { toast(error.message, 'bad'); stop.disabled = false; }
      });
      head.append(stop);
    }
    view.append(head);
    const layout = graphLanes(graph, names());
    const lanes = element('div', 'lanes');
    lanes.style.setProperty('--columns', Math.max(1, layout.columns));
    for (const lane of layout.lanes) {
      const row = element('div', 'lane');
      const label = element('div', 'lane-name', lane.name);
      label.style.setProperty('--accent', colorOf(lane.node_id));
      const track = element('div', 'track');
      for (const part of lane.parts) {
        const box = element('div', `part ${part.status}`);
        box.style.gridColumn = String(part.column + 1);
        box.append(element('strong', '', part.part_id), element('span', 'muted', `${part.capability} · ${part.action}`),
          element('span', 'small', [String(part.status).replaceAll('_', ' '),
            part.attempts ? `${part.attempts} attempt${part.attempts === 1 ? '' : 's'}` : null,
            part.windows ? `${part.windows} windows` : null,
            part.depends_on?.length ? `after ${part.depends_on.join(', ')}` : null].filter(Boolean).join(' · ')));
        track.append(box);
      }
      row.append(label, track);
      lanes.append(row);
    }
    view.append(lanes, rows([
      ['Created', new Date(graph.created_ms).toLocaleString()],
      ['Updated', ago(graph.updated_ms, Date.now()) ?? '—'],
      ['Approved', graph.approved_ms ? new Date(graph.approved_ms).toLocaleString() : 'not yet'],
    ]));
  } else view.append(element('p', 'muted', 'Pick a job graph.'));
  page.append(list, view);
  return page;
}

function networkPage() {
  const page = element('div', 'page');
  const panel = element('section', 'panel map');
  panel.append(element('h3', '', 'Network'));
  const width = 900, height = 460;
  const devices = state.status?.world?.devices ?? [];
  const links = Object.fromEntries((state.trust?.nodes ?? []).map(n => [n.node_id, n.link]));
  const {hub, spots} = mapLayout(devices, state.status?.coordinator?.pc, width, height);
  const plot = svg('svg', {viewBox: `0 0 ${width} ${height}`, class: 'netmap'});
  const place = (spot, label, sub, ok, color) => {
    const g = svg('g', {class: `pc ${ok ? 'up' : 'down'}`, transform: `translate(${spot.x.toFixed(1)} ${spot.y.toFixed(1)})`});
    g.append(svg('circle', {r: 30, class: 'halo'}), svg('circle', {r: 22, class: 'disc', stroke: color}));
    const name = svg('text', {y: 50, class: 'name'}); name.textContent = label;
    const detail = svg('text', {y: 68, class: 'detail'}); detail.textContent = sub;
    g.append(name, detail);
    return g;
  };
  for (const spot of spots) {
    const link = links[spot.device.node_id];
    const grade = spot.device.connected ? (link?.grade ?? 'unknown') : 'down';
    plot.append(svg('line', {x1: hub.x, y1: hub.y, x2: spot.x, y2: spot.y, class: `wire ${grade}`}));
    const mid = svg('text', {x: ((hub.x + spot.x) / 2 + 14).toFixed(1), y: ((hub.y + spot.y) / 2 + 4).toFixed(1), class: 'wire-label'});
    mid.textContent = !spot.device.connected ? 'offline' : link ? linkText(link) : 'link not measured';
    plot.append(mid);
  }
  plot.append(place(hub, hub.device?.name ?? state.status?.coordinator?.pc ?? 'coordinator', 'coordinator', true, '#ffffff'));
  for (const spot of spots) {
    const d = spot.device;
    plot.append(place(spot, d.name || d.node_id, d.connected ? `${percent(d.telemetry?.cpu) ?? '—'}% CPU` : 'offline', d.connected, colorOf(d.node_id)));
  }
  panel.append(plot, element('p', 'muted small', 'Lines show the coordinator\'s pings to each eef node: green good, amber degraded, red bad, grey not measured. Positions are arranged automatically.'));
  page.append(panel);
  return page;
}

function notificationsPage() {
  const page = element('div', 'page two');
  const send = element('section', 'panel');
  send.append(element('h3', '', 'Send a test notice'));
  const form = element('form', 'form');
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
  body.placeholder = 'Optional text';
  const button = element('button', 'primary', 'Send');
  button.type = 'submit';
  for (const [label, input] of [['PC', node], ['Title', title], ['Text', body]]) {
    const field = element('label', '', label);
    field.append(input);
    form.append(field);
  }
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
      toast('Sent. It shows on that PC\'s screen.', 'ok');
      refresh();
    } catch (error) { toast(error.message, 'bad'); }
    button.disabled = false;
  });
  send.append(form);
  const log = element('section', 'panel');
  log.append(element('h3', '', 'Sent from this coordinator'));
  const items = noticeLog(state.graphs, names());
  if (!items.length) log.append(element('p', 'muted', 'Nothing sent yet.'));
  for (const item of items.slice(0, 30)) {
    const line = element('div', 'listrow');
    line.append(element('span', '', item.title), element('span', 'muted', `${item.node} · ${ago(item.ms, Date.now()) ?? ''}`), statusPill(item.status));
    log.append(line);
  }
  page.append(send, log);
  return page;
}

function modulesPage() {
  const page = element('div', 'page two');
  const ui = element('section', 'panel');
  ui.append(element('h3', '', 'Dashboards'));
  for (const d of state.ui?.dashboards ?? []) {
    const line = element('div', 'listrow');
    line.append(element('span', '', `${d.id} ${d.version}`), element('span', 'muted', d.description ?? ''));
    if (d.id === state.ui.active) line.append(element('span', 'pill succeeded', 'open'));
    else {
      const use = element('button', '', 'Use');
      use.addEventListener('click', () => toast(`Switch with: eef ui use ${d.id}`));
      line.append(use);
    }
    ui.append(line);
  }
  ui.append(element('p', 'muted small', 'Switch or remove dashboards with eef ui use|remove. The built-in page is always at /app/recovery.'));
  const node = element('section', 'panel');
  node.append(element('h3', '', 'On each eef node'));
  node.append(element('p', 'muted', 'Python, media and input are modules on each eef node. They are installed and switched on that PC (eefn modules list|install|enable), never from here.'));
  for (const d of state.status?.world?.devices ?? []) {
    const caps = d.capabilities ?? [];
    const line = element('div', 'listrow');
    line.append(element('span', '', d.name), element('span', 'muted', caps.filter(c => !c.startsWith('pipeline.')).join(', ')));
    node.append(line);
  }
  page.append(ui, node);
  return page;
}

function settingsPage() {
  const page = element('div', 'page two');
  const panel = element('section', 'panel');
  panel.append(element('h3', '', 'Notifications on an eef node'));
  const node = element('select');
  for (const d of (state.status?.world?.devices ?? []).filter(d => d.connected)) {
    const option = element('option', '', d.name || d.node_id);
    option.value = d.node_id;
    node.append(option);
  }
  const form = element('form', 'form');
  const out = element('div');
  const load = async () => {
    out.replaceChildren(element('p', 'muted', 'Reading…'));
    try {
      const reply = await post('/api/commands/node/notification-settings', {schema_version: 1, node_id: node.value, command: {show: {}}});
      const s = reply.data?.settings ?? {};
      const sound = element('input'); sound.type = 'checkbox'; sound.checked = s.sound_enabled !== false;
      const volume = element('input'); volume.type = 'range'; volume.min = 0; volume.max = 200; volume.step = 5; volume.value = s.sound_volume_percent ?? 100;
      const shown = element('span', 'muted', `${volume.value}%`);
      volume.addEventListener('input', () => { shown.textContent = `${volume.value}%`; });
      const opacity = element('input'); opacity.type = 'range'; opacity.min = 0; opacity.max = 1; opacity.step = 0.02; opacity.value = s.box_opacity ?? 0.28;
      const anchor = element('select');
      for (const value of ['bottom-centre', 'centre', 'top-centre']) {
        const option = element('option', '', value.replace('-', ' ')); option.value = value; option.selected = s.anchor === value; anchor.append(option);
      }
      const save = element('button', 'primary', 'Save on that PC');
      save.type = 'button';
      save.addEventListener('click', async () => {
        try {
          await post('/api/commands/node/notification-settings', {schema_version: 1, node_id: node.value, command: {set: {
            anchor: anchor.value, box_opacity: String(opacity.value), sound_volume: Number(volume.value),
            no_sound: !sound.checked, default_sound: sound.checked && s.sound_enabled === false}}});
          toast('Saved on that PC.', 'ok');
        } catch (error) { toast(error.message, 'bad'); }
      });
      const fields = [['Sound', sound], ['Volume', volume, shown], ['Box opacity', opacity], ['Position', anchor]];
      out.replaceChildren(...fields.map(([label, input, extra]) => { const f = element('label', 'inline', label); f.append(input); if (extra) f.append(extra); return f; }), save,
        element('p', 'muted small', 'A change applies only where that PC allows remote settings. The person at that PC can always change them there.'));
    } catch (error) { out.replaceChildren(element('p', 'muted', error.message)); }
  };
  node.addEventListener('change', load);
  const pick = element('label', 'inline', 'PC');
  pick.append(node);
  form.append(pick);
  panel.append(form, out);
  const about = element('section', 'panel');
  about.append(element('h3', '', 'This coordinator'));
  const c = state.status?.coordinator ?? {};
  about.append(rows([['PC', c.pc ?? '—'], ['ID', c.id ?? '—'], ['Version', state.status?.version ?? '—'], ['Runtime', state.status?.runtime_id ?? '—']]),
    element('p', 'muted small', 'Everything on these pages comes from the public API, the same one eef and scripts use.'));
  page.append(panel, about);
  setTimeout(load, 0);
  return page;
}

const PAGES = {overview: ['Overview', overviewPage], nodes: ['eef nodes', nodesPage], jobs: ['Jobs', jobsPage],
  network: ['Network', networkPage], notifications: ['Notifications', notificationsPage],
  modules: ['Modules', modulesPage], settings: ['Settings', settingsPage]};

function go(page) {
  location.hash = page;
}

// Pages with forms are not rebuilt on every refresh, so typing is never lost.
const LIVE = new Set(['overview', 'nodes', 'jobs', 'network']);
let builtPage = null, builtWithData = false;
function render(force = true) {
  const page = PAGES[state.page] ? state.page : 'overview';
  for (const link of document.querySelectorAll('nav a')) link.classList.toggle('on', link.dataset.page === page);
  $('title').textContent = PAGES[page][0];
  $('role').textContent = state.status ? roleText(state.status) : 'Connecting…';
  // Pages with forms are built once, but again when the first data arrives.
  if (!force && builtPage === page && !LIVE.has(page) && builtWithData) return;
  builtWithData = Boolean(state.status);
  const view = PAGES[page][1]();
  if (builtPage !== page) view.classList.add('enter');
  builtPage = page;
  $('view').replaceChildren(view);
}

// ---- refresh -----------------------------------------------------------
const REFRESH_LIVE_MS = 2000;
let timer = null, tick = 0;
async function refresh() {
  try {
    const wantSlow = tick % 3 === 0;
    tick += 1;
    const [status, trust, graphs, ui] = await Promise.all([
      get('/api/status'), get('/api/commands/nodes'),
      wantSlow ? get('/api/commands/graphs') : null, wantSlow ? get('/api/commands/ui') : null,
    ]);
    state.status = status;
    state.trust = trust;
    if (graphs) state.graphs = graphs.graphs ?? [];
    if (ui) state.ui = ui;
    remember(state.history, status, Date.now());
    try { sessionStorage.setItem('eef.history', JSON.stringify(state.history)); } catch {}
    state.link = {last_ok_ms: Date.now(), failures: 0, since_ms: null};
    $('conn').className = 'conn ok';
    $('conn').textContent = 'live';
  } catch (error) {
    state.link.failures += 1;
    state.link.since_ms ??= Date.now();
    $('conn').className = 'conn bad';
    $('conn').textContent = 'coordinator not answering';
  }
  render(false);
}
function schedule() {
  clearTimeout(timer);
  if (document.visibilityState === 'visible') refresh().finally(() => { timer = setTimeout(schedule, REFRESH_LIVE_MS); });
}

function start() {
  $('brand').prepend(logo(46));
  const nav = $('nav');
  for (const [id, [label]] of Object.entries(PAGES)) {
    const a = element('a', '', label);
    a.href = `#${id}`;
    a.dataset.page = id;
    nav.append(a);
  }
  state.readOnly = document.documentElement.dataset.preview === 'read-only';
  try { state.history = JSON.parse(sessionStorage.getItem('eef.history')) ?? {}; } catch { state.history = {}; }
  const route = () => { state.page = location.hash.slice(1) || 'overview'; render(true); };
  addEventListener('hashchange', route);
  route();
  document.addEventListener('visibilitychange', schedule);
  schedule();
}
start();
