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
  // Backup coordinator: an eef node holds a higher epoch, so another
  // coordinator took over and eef nodes that know it refuse this one.
  if (Number.isFinite(c.epoch) && c.epoch_seen > c.epoch) badges.push(['taken over by another coordinator', 'off']);
  const standby = (status?.world?.devices ?? [])
    .filter(d => d?.network?.coordinator?.state === 'standby')
    .map(d => `${d.name || d.node_id} (${d.connected ? 'connected' : 'offline'})`);
  const uptime = status?.world?.uptime;
  const rows = [
    ['PC', c.pc || 'not reported'],
    ['Coordinator ID', c.id || 'not reported'],
    ['Priority', Number.isFinite(c.priority) ? String(c.priority) : 'not reported'],
    ['nodes connected', String(c.connected_nodes ?? 0)],
    ['Version', status?.version ?? 'not reported'],
    ['Running for', Number.isFinite(uptime) ? ago(now - uptime * 1000, now)?.replace(' ago', '') ?? 'not reported' : 'not reported'],
    ['Last answer', ago(link.last_ok_ms, now) ?? 'none yet'],
    ['Standby coordinator', standby.length ? standby.join(', ') : 'none'],
    ['Epoch', Number.isFinite(c.epoch) ? `${c.epoch}${c.epoch_seen > c.epoch ? ` (eef nodes hold ${c.epoch_seen})` : ''}` : 'not reported'],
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
    `${count} node${count === 1 ? '' : 's'} connected`;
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
    const card = t.gpus?.gpus?.[0];
    const gpu = Number.isFinite(card?.util_percent) ? card.util_percent : null;
    const temp = Number.isFinite(card?.temp_c) ? card.temp_c : null;
    const entry = history[device.node_id] ??= {cpu: [], ram: []};
    for (const [key, value] of [['cpu', cpu], ['ram', ram], ['gpu', gpu], ['temp', temp]]) {
      if (value === null) continue;
      (entry[key] ??= []).push([now, value]);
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
const PAGE_IDS = ['overview', 'nodes', 'network', 'jobs', 'models', 'chat', 'modules', 'notifications', 'settings'];
function parseRoute(hash) {
  const [page, kind, ...rest] = String(hash ?? '').replace(/^#\/?/, '').split('/');
  const id = rest.length ? decodeURIComponent(rest.join('/')) : '';
  return {page: PAGE_IDS.includes(page) ? page : PAGE_IDS[0],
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
// One line of totals across the PCs that are online, as text.
function totalsText(status, graphs) {
  const devices = status?.world?.devices ?? [];
  const online = devices.filter(d => d.connected);
  const cpus = online.map(d => percent(d.telemetry?.cpu)).filter(v => v !== null);
  const used = online.reduce((sum, d) => sum + (d.telemetry?.ram_used_bytes ?? 0), 0);
  const total = online.reduce((sum, d) => sum + (d.telemetry?.ram_total_bytes ?? 0), 0);
  const gb = bytes => (bytes / 1024 ** 3).toFixed(1);
  const running = (graphs ?? []).filter(g => g.status === 'running').length;
  const models = new Set((status?.models ?? []).map(m => `${m.node_id}/${m.model_id}`)).size;
  return [
    `${online.length}/${devices.length} PCs online`,
    cpus.length ? `${Math.round(cpus.reduce((a, b) => a + b, 0) / cpus.length)}% CPU` : null,
    total ? `${gb(used)}/${gb(total)} GB memory` : null,
    `${running} job${running === 1 ? '' : 's'} running`,
    `${models} model${models === 1 ? '' : 's'}`,
  ].filter(Boolean).join(' · ');
}

// The coordinator's event stream as plain lines: [ms, text]. Topics that
// say nothing to a person return null.
function eventLine(event, names) {
  const d = event?.data ?? {};
  const who = names?.[d.node_id] ?? (d.node_id ? String(d.node_id).slice(0, 14) : 'a PC');
  const short = id => String(id ?? '').slice(0, 8);
  const text = {
    'node.connected': () => `${who} joined`,
    'node.disconnected': () => `${who} left`,
    'node.local_activity': () => d.busy
      ? `${who} is busy (${(d.reasons ?? []).join(', ').replaceAll('_', ' ') || 'override'})` : `${who} is free`,
    'runtime.started': () => `coordinator started${d.version ? ` (eef ${d.version})` : ''}`,
    'runtime.stopped': () => 'coordinator stopped',
    'model.state': () => `${who}: ${(d.models ?? []).map(m => m.model_id).join(', ') || 'no models'}`,
    'model.used': () => `model ${d.model_id ?? d.model ?? ''} used`.trim(),
    'job.updated': () => d.removed ? `request ${short(d.job_id)} removed` : `request ${short(d.job_id)} ${String(d.status ?? 'updated').replaceAll('_', ' ')}`,
    'approval.recorded': () => `request ${short(d.job_id)} approved`,
    'node.submission': () => `${who} asked: ${String(d.kind ?? 'a request').replaceAll('.', ' ')}`,
    'task.started': () => `task ${short(d.task_id ?? d.id)} started`,
    'task.completed': () => `task ${short(d.task_id ?? d.id)} finished`,
    'grant.auto': () => 'an automatic grant was used',
    'update.available': () => `update available${d.version ? `: ${d.version}` : ''}`,
    'update.installed': () => `update installed${d.version ? `: ${d.version}` : ''}`,
    'update.failed': () => 'an update failed',
    'network.changed': () => 'network settings changed',
    'config.saved': () => 'settings saved',
    'node.remote_request': () => d.state === 'asked'
      ? `${who} is asking the person there: ${d.summary ?? d.action}`
      : `${who}: ${d.summary ?? d.action} ${d.state}${d.state === 'accepted' ? (d.applied ? ' and done' : ` but failed${d.error ? `: ${d.error}` : ''}`) : ''}`,
    'node.notice_answered': () => `${who} answered "${d.title ?? 'a notice'}"${d.choice ? `: ${d.choice}` : ''}${d.text ? ` (${d.text})` : ''}`,
  }[event?.topic];
  return text && Number.isFinite(event.timestamp_ms) ? [event.timestamp_ms, text()] : null;
}

// Changes between two reads of the job graphs, as feed lines.
function graphChanges(before, after, now) {
  const old = Object.fromEntries((before ?? []).map(g => [g.graph_id, g.status]));
  return (after ?? []).filter(g => old[g.graph_id] !== g.status).map(g => [g.updated_ms ?? now,
    old[g.graph_id] === undefined ? `job ${g.graph_id} ${String(g.status).replaceAll('_', ' ')}`
      : `job ${g.graph_id}: ${String(old[g.graph_id]).replaceAll('_', ' ')} → ${String(g.status).replaceAll('_', ' ')}`]);
}

// Link status in plain words.
function linkWords(link, connected) {
  if (!connected) return 'offline';
  if (!link) return 'not measured';
  return {good: 'good', degraded: 'ok', bad: 'poor'}[link.grade] ?? 'not measured';
}

// Remember each link's round trip: history[id].rtt = [[ms, value], ...].
function rememberLinks(history, trust, now) {
  for (const n of trust?.nodes ?? []) {
    const rtt = n.link?.last_rtt_ms ?? n.link?.rtt_ms;
    if (!Number.isFinite(rtt)) continue;
    const entry = history[n.node_id] ??= {cpu: [], ram: []};
    (entry.rtt ??= []).push([now, rtt]);
    if (entry.rtt.length > HISTORY_POINTS) entry.rtt.splice(0, entry.rtt.length - HISTORY_POINTS);
  }
  return history;
}
// The modules eef ships (the same manifests as crates/eefn/src/modules.rs).
// There is no module index to download from yet; this is the catalogue.
const CATALOGUE = [
  {id: 'eef.python', name: 'Python runtime', kind: 'runtime', description: 'Bundled Python runtime for plugins', requires: [], capabilities: [], permissions: [], platforms: ['windows']},
  {id: 'eef.media', name: 'Media', kind: 'capabilities', description: 'Camera, microphone, screen capture, audio output and speech', requires: ['eef.python'],
    capabilities: ['audio.capture', 'audio.play', 'camera.capture', 'screen.capture', 'tts.speak'],
    permissions: ['media.audio_output', 'media.camera', 'media.microphone', 'media.screen_capture', 'media.tts'], platforms: ['windows']},
  {id: 'eef.llamacpp', name: 'llama.cpp', kind: 'runtime', description: 'llama.cpp server for GGUF models, the default model backend', requires: [], capabilities: [], permissions: [], platforms: ['windows'], backend: 'llamacpp'},
  {id: 'eef.input', name: 'Input control', kind: 'capabilities', description: 'Keyboard and mouse control', requires: ['eef.python'],
    capabilities: ['input.control', 'keyboard'], permissions: ['media.input_control'], platforms: ['windows']},
];
// Which PCs show a module running, from what they advertise. eef.python
// counts where any module needing it runs.
function modulesOn(devices, catalogue = CATALOGUE) {
  const on = Object.fromEntries(catalogue.map(m => [m.id, []]));
  for (const d of devices ?? []) {
    const caps = new Set(d.capabilities ?? []);
    for (const m of catalogue) if (m.capabilities.some(c => caps.has(c)) || (m.backend && d.telemetry?.backends?.[m.backend]?.installed)) on[m.id].push(d.node_id);
  }
  for (const m of catalogue) if (on[m.id].length) for (const r of m.requires) for (const n of on[m.id]) if (!on[r]?.includes(n)) on[r]?.push(n);
  return on;
}
// A queue of changes ({id, node, action: 'enable'|'disable'}) turned into a
// plan: requirements added, things that depend on a disabled module
// disabled with it, permissions the change asks for, and the eefn command
// for each step (only the person at that PC can change its modules).
function modulePlan(queue, on, catalogue = CATALOGUE) {
  const byId = Object.fromEntries(catalogue.map(m => [m.id, m]));
  const steps = new Map(), notes = [];
  const add = (id, node, action, why) => {
    const key = `${node}|${id}`;
    const had = steps.get(key);
    if (had && had.action !== action) { notes.push(`${id}: both enable and disable asked on one PC; left out`); steps.delete(key); return; }
    if (!had) steps.set(key, {id, node, action, why, command: `eefn modules ${action} ${id}`});
  };
  for (const q of queue ?? []) {
    const m = byId[q.id];
    if (!m) { notes.push(`${q.id} is not a known module`); continue; }
    const running = (on?.[q.id] ?? []).includes(q.node);
    if (q.action === 'enable') {
      for (const r of m.requires) if (!(on?.[r] ?? []).includes(q.node)) add(r, q.node, 'enable', `needed by ${q.id}`);
      if (!running) add(q.id, q.node, 'enable', null);
    } else {
      for (const other of catalogue) if (other.requires.includes(q.id) && (on?.[other.id] ?? []).includes(q.node)) add(other.id, q.node, 'disable', `needs ${q.id}`);
      if (running) add(q.id, q.node, 'disable', null);
    }
  }
  // Per PC: requirements are enabled first, dependents disabled first.
  const rank = step => (step.action === 'enable' ? 1 : -1) * byId[step.id].requires.length;
  const list = [...steps.values()].sort((x, y) => x.node.localeCompare(y.node) || rank(x) - rank(y));
  const permissions = [...new Set(list.filter(s => s.action === 'enable').flatMap(s => byId[s.id].permissions))];
  return {steps: list, permissions, notes};
}
// The sample nearest to time `t` (samples are [[ms, value]] in time order),
// or null when none lies within `within` ms.
function nearestSample(samples, t, within = 20000) {
  let best = null;
  for (const p of samples ?? []) if (!best || Math.abs(p[0] - t) < Math.abs(best[0] - t)) best = p;
  return best && Math.abs(best[0] - t) <= within ? best : null;
}
// The time window a chart shows: its zoom, or the last `span` ms.
function chartRange(view, now, span) {
  return view?.from && view?.to && view.to > view.from ? [view.from, view.to] : [now - span, now];
}
// A legend click cycles a series: highlighted, then the only one shown, then back.
function legendStep(view, key) {
  if (view.focus !== key) return {...view, focus: key, only: false};
  if (!view.only) return {...view, only: true};
  return {...view, focus: null, only: false};
}
// An NVIDIA card in words, and what CUDA it offers.
function gpuText(gpus) {
  const cards = gpus?.gpus ?? [];
  if (!cards.length) return null;
  return cards.map(c => `${c.name}${c.compute_capability ? ` (compute ${c.compute_capability})` : ''}`).join(' · ')
    + (gpus.driver_version ? ` · driver ${gpus.driver_version}` : '');
}
function cudaText(gpus) {
  if (!gpus?.gpus?.length) return null;
  return [gpus.cuda_driver ? `driver supports CUDA ${gpus.cuda_driver}` : 'CUDA version not reported',
    gpus.cuda_toolkit ? `toolkit ${gpus.cuda_toolkit} installed` : 'no toolkit'].join(' · ');
}
// Model backends one eef node reports: llama.cpp (the default) and the
// optional Ollama. [name, text, available] per backend, or null.
function backendRows(b) {
  if (b?.schema_version !== 1) return null;
  const l = b.llamacpp ?? {}, o = b.ollama ?? {};
  // Ollama in use means llama.cpp, the default, could not be: say why.
  const fallback = b.active === 'ollama'
    ? (!l.installed ? 'llama.cpp is not installed' : !l.models ? 'no GGUF model is set up for llama.cpp' : 'llama.cpp is not usable') : null;
  const use = name => b.active === name ? (fallback ? ` · in use instead of llama.cpp: ${fallback}` : ' · in use') : '';
  const unused = fallback && l.installed ? ' · not in use: no GGUF model' : '';
  return [
    ['llama.cpp', l.installed ? `${l.version ?? 'version not reported'} · ${l.models} GGUF model${l.models === 1 ? '' : 's'}${use('llamacpp')}${unused}` : 'not installed', !!l.installed && !fallback],
    ['Ollama', o.running ? `running${o.version ? ` ${o.version}` : ''} · ${o.models ?? 0} model${o.models === 1 ? '' : 's'}${use('ollama')}`
      : o.installed ? 'installed, not running' : 'not installed', !!o.running],
  ];
}
function backendText(b) {
  const rows = backendRows(b);
  return rows ? rows.map(([name, text]) => `${name}: ${text}`).join(' · ') : null;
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
  link: {last_ok_ms: null, failures: 0, since_ms: null}, page: 'network', panel: null, selectedGraph: null, feed: [], eventSeq: null,
};
const names = () => Object.fromEntries((state.status?.world?.devices ?? []).map(d => [d.node_id, d.name || d.node_id]));
const trustOf = id => (state.trust?.nodes ?? []).find(n => n.node_id === id) ?? {};
const deviceOf = id => (state.status?.world?.devices ?? []).find(d => d.node_id === id);
// Coordinator history first; this browser's cached samples fill the rest.
const series = (id, key) => mergeSeries(
  historySeries(trustOf(id).history, {cpu: 1, ram: 2, gpu: 3, temp: 4}[key]), state.history[id]?.[key]);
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
  if (!response.ok || (value.success === false && value.prompt_required !== true)) throw new Error(value.error || value.message || `${path} answered ${response.status}`);
  return value;
}
async function send(method, path, body) {
  const response = await fetch(path, {method, headers: {'Content-Type': 'application/json', Accept: 'application/json'}, body: body === undefined ? undefined : JSON.stringify(body)});
  const value = await response.json().catch(() => ({}));
  if (!response.ok) throw new Error(value.error || `${path} answered ${response.status}`);
  return value;
}
// The network's default notice sound: a WAV file every eef node uses unless
// the person at that PC chose their own (docs/NOTIFICATIONS.md).
function networkSoundForm() {
  const form = element('div', 'form');
  const now = element('div', 'facts');
  const show = s => now.replaceChildren(s
    ? line('sound', `${(s.bytes / 1024).toFixed(0)} KB · ${s.volume_percent}% · ${s.sha256.slice(0, 12)}`)
    : line('sound', 'none: each PC uses its own'));
  now.append(missing('reading…'));
  get('/api/commands/network-sound').then(v => show(v.sound)).catch(() => now.replaceChildren(missing('not available')));
  const file = element('input'); file.type = 'file'; file.accept = '.wav,audio/wav';
  const volume = element('input'); volume.type = 'range'; volume.min = 0; volume.max = 200; volume.step = 5; volume.value = 100;
  const shown = num('100%');
  volume.addEventListener('input', () => { shown.textContent = `${volume.value}%`; });
  const save = element('button', 'go', 'Use for the network'); save.type = 'button';
  const clear = element('button', '', 'Remove'); clear.type = 'button';
  save.addEventListener('click', async () => {
    const chosen = file.files?.[0];
    if (!chosen) { toast('Choose a WAV file first.', 'bad'); return; }
    if (chosen.size > 1024 * 1024) { toast('The sound is larger than 1 MiB.', 'bad'); return; }
    try {
      const bytes = new Uint8Array(await chosen.arrayBuffer());
      const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', bytes));
      let binary = '';
      for (let i = 0; i < bytes.length; i += 0x8000) binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
      const reply = await send('PUT', '/api/commands/network-sound', {
        sha256: [...digest].map(b => b.toString(16).padStart(2, '0')).join(''),
        volume_percent: Number(volume.value), wav_base64: btoa(binary)});
      show(reply.sound);
      toast(`Shared with ${(reply.nodes ?? []).filter(n => !n.error).length} connected eef node(s).`);
    } catch (error) { toast(error.message, 'bad'); }
  });
  clear.addEventListener('click', async () => {
    try { show((await send('DELETE', '/api/commands/network-sound')).sound); toast('Removed; each PC uses its own sound.'); }
    catch (error) { toast(error.message, 'bad'); }
  });
  const pickFile = element('label', 'inline', 'wav file'); pickFile.append(file);
  const pickVolume = element('label', 'inline', 'volume'); pickVolume.append(volume, shown);
  form.append(now, pickFile, pickVolume, save, clear,
    element('p', 'dim small', 'A PC whose person chose their own sound keeps it; sound turned off on a PC stays off.'));
  return form;
}
async function putConfig(config) {
  const response = await fetch('/api/config', {method: 'PUT', headers: {'Content-Type': 'application/json', Accept: 'application/json'}, body: JSON.stringify({config})});
  const value = await response.json().catch(() => ({}));
  if (!response.ok) throw new Error(value.error || `/api/config answered ${response.status}`);
  return value;
}
function jobStorageForm() {
  const form = element('form', 'form job-storage');
  const count = element('input'), size = element('input');
  count.dataset.field = 'jobs.max_count';
  size.dataset.field = 'jobs.max_bytes';
  count.type = size.type = 'number';
  count.min = size.min = '1';
  const status = element('span', 'dim', 'reading…');
  const save = element('button', 'chip on', 'save');
  const restart = element('button', 'chip', 'restart the coordinator to apply');
  save.type = 'submit';
  restart.type = 'button';
  restart.hidden = true;
  const field = (label, control) => { const box = element('label', 'field'); box.append(element('span', 'k', label), control); return box; };
  form.append(field('jobs kept', count), field('space (MiB)', size), save, restart, status);
  let config = null;
  get('/api/config').then(reply => {
    config = reply.config ?? reply;
    count.value = config.jobs?.max_count ?? '';
    size.value = config.jobs?.max_bytes ? Math.round(config.jobs.max_bytes / 1048576) : '';
    status.textContent = '';
  }).catch(error => { status.textContent = error.message; save.disabled = true; });
  for (const control of [count, size]) control.addEventListener('input', () => form.classList.add('editing'));
  form.addEventListener('submit', async event => {
    event.preventDefault();
    if (!config) return;
    save.disabled = true;
    try {
      const next = structuredClone(config);
      next.jobs ??= {};
      next.jobs.max_count = Number(count.value);
      next.jobs.max_bytes = Number(size.value) * 1048576;
      await putConfig(next);
      config = next;
      form.classList.remove('editing');
      status.textContent = 'saved';
      restart.hidden = false;
    } catch (error) {
      status.textContent = error.message;
    }
    save.disabled = false;
  });
  restart.addEventListener('click', async () => {
    restart.disabled = true;
    try { await post('/api/restart', {}); status.textContent = 'restarting…'; } catch (error) { status.textContent = error.message; restart.disabled = false; }
  });
  return form;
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

// Charts you can read: hover for the time and each value, click to pin a
// point, drag to zoom into a stretch (reset to go back), and click a legend
// entry to highlight a series, again to show only it, again to undo.
// A chart's zoom, pin and highlight survive the page's refreshes.
const chartViews = new Map();
const SERIES = {cpu: ['cpu', 'a', '%'], ram: ['ram', 'b', '%'], gpu: ['gpu', 'c', '%'], temp: ['gpu temp', 'd', '°C']};
function pcChart(key, id, {height = 110} = {}) {
  const keys = Object.keys(SERIES).filter(k => k !== 'temp' || series(id, 'temp').length);
  return interactiveChart(key, keys.map(k => [k, series(id, k)]), {height});
}
function interactiveChart(key, lines, {height = 110, span = HISTORY_SPAN_MS} = {}) {
  const view = chartViews.get(key) ?? {from: null, to: null, pin: null, focus: null, only: false, hover: null};
  chartViews.set(key, view);
  const width = 600;
  const box = element('div', 'ichart');
  const legend = element('div', 'legend');
  for (const [k] of lines) {
    const [label, cls] = SERIES[k];
    const b = element('button', `key ${cls}${view.focus === k ? ' on' : ''}${view.focus && view.focus !== k ? ' dim' : ''}`, label);
    b.type = 'button';
    b.title = 'click: highlight · again: only this · again: all';
    b.addEventListener('click', () => { Object.assign(view, legendStep(view, k)); draw(); legendButtons(); });
    legend.append(b);
  }
  const legendButtons = () => [...legend.children].slice(0, lines.length).forEach((b, i) => {
    const k = lines[i][0];
    b.classList.toggle('on', view.focus === k);
    b.classList.toggle('dim', Boolean(view.focus) && view.focus !== k);
  });
  const reset = element('button', 'chip reset', 'reset zoom');
  reset.type = 'button';
  reset.addEventListener('click', () => { view.from = view.to = null; draw(); });
  legend.append(reset);
  const plot = svg('svg', {viewBox: `0 0 ${width} ${height}`, preserveAspectRatio: 'none', class: 'chart'});
  const tip = element('div', 'tip');
  tip.hidden = true;
  const stage = element('div', 'ichart-stage');
  stage.append(plot, tip);
  box.append(stage, legend);
  const draw = () => {
    const now = Date.now();
    const [from, to] = chartRange(view, now, span);
    reset.hidden = !view.from;
    const x = t => ((t - from) / (to - from)) * width;
    const y = v => height - 2 - (Math.max(0, Math.min(100, v)) / 100) * (height - 4);
    const parts = [svg('line', {x1: 0, x2: width, y1: height - 0.5, y2: height - 0.5, class: 'base'})];
    for (const [k, samples] of lines) {
      if (view.only && view.focus !== k) continue;
      const shown = samples.filter(([t]) => t >= from && t <= to);
      const d = linePath(shown, width, height - 2, to, to - from);
      if (d) parts.push(svg('path', {d, class: `stroke ${SERIES[k][1]}${view.focus && view.focus !== k ? ' faint' : ''}${view.focus === k ? ' strong' : ''}`}));
    }
    const at = view.hover ?? view.pin;
    if (view.drag) parts.push(svg('rect', {x: Math.min(view.drag[0], view.drag[1]), y: 0, width: Math.abs(view.drag[1] - view.drag[0]), height, class: 'brush'}));
    if (at !== null && at >= from && at <= to) {
      parts.push(svg('line', {x1: x(at), x2: x(at), y1: 0, y2: height, class: `cross${view.pin === at && view.hover === null ? ' pinned' : ''}`}));
      const rows = [];
      for (const [k, samples] of lines) {
        if (view.only && view.focus !== k) continue;
        const p = nearestSample(samples, at, Math.max(20000, (to - from) / 12));
        if (!p) continue;
        parts.push(svg('circle', {cx: x(p[0]), cy: y(p[1]), r: 3, class: `pt ${SERIES[k][1]}`}));
        rows.push([k, p[1]]);
      }
      tip.replaceChildren(element('b', '', new Date(at).toLocaleTimeString([], {hour12: false})),
        ...rows.map(([k, v]) => { const r = element('span', `key ${SERIES[k][1]}`); r.textContent = `${SERIES[k][0]} ${Math.round(v)}${SERIES[k][2]}`; return r; }),
        ...(rows.length ? [] : [element('span', 'dim', 'no reading here')]),
        ...(view.pin === at ? [element('span', 'dim', 'pinned · click to unpin')] : []));
      tip.hidden = false;
      const left = (x(at) / width) * 100;
      tip.style.left = left > 60 ? '' : `calc(${left}% + 10px)`;
      tip.style.right = left > 60 ? `calc(${100 - left}% + 10px)` : '';
    } else tip.hidden = true;
    plot.replaceChildren(...parts);
  };
  const timeAt = e => {
    const r = plot.getBoundingClientRect();
    const [from, to] = chartRange(view, Date.now(), span);
    const f = Math.max(0, Math.min(1, (e.clientX - r.left) / r.width));
    return {t: from + f * (to - from), px: f * width};
  };
  plot.addEventListener('pointermove', e => {
    const {t, px} = timeAt(e);
    if (view.drag) view.drag[1] = px;
    view.hover = t;
    draw();
  });
  plot.addEventListener('pointerleave', () => { view.hover = null; if (view.drag) view.drag = null; draw(); });
  plot.addEventListener('pointerdown', e => { const {t, px} = timeAt(e); view.drag = [px, px]; view.dragFrom = t; plot.setPointerCapture?.(e.pointerId); });
  plot.addEventListener('pointerup', e => {
    const {t, px} = timeAt(e);
    const moved = view.drag ? Math.abs(px - view.drag[0]) : 0;
    view.drag = null;
    if (moved > 8) { view.from = Math.min(view.dragFrom, t); view.to = Math.max(view.dragFrom, t); view.pin = null; }
    else view.pin = view.pin !== null && Math.abs(view.pin - t) < (chartRange(view, Date.now(), span)[1] - chartRange(view, Date.now(), span)[0]) / 60 ? null : t;
    draw();
  });
  draw();
  return box;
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
  const close = element('button', 'close', 'close  esc');
  close.setAttribute('aria-label', 'Close details');
  close.addEventListener('click', closePanel);
  const body = state.panel.kind === 'node' ? nodePanel(state.panel.id) : jobPanel(state.panel.id);
  const fresh = element('aside');
  fresh.append(close, ...body);
  morphChildren(panel, fresh);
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
  out.push(pcChart(`panel:${id}`, id));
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
// Overview: the network itself. Each PC is a lens with its CPU (outer) and
// memory (inner) as arcs, its use as thin bars under it, and running parts
// travelling along the links. Built once and then updated in place, so
// hover, focus and moving dots are never reset.
let mapView = null;
const HINT_KEY = 'eef.map-hint-seen';
const BARS = [['cpu', 'cpu'], ['ram', 'ram'], ['gpu', 'gpu'], ['vram', 'vram'], ['temp', 'temp']];
function mapShape() {
  const devices = state.status?.world?.devices ?? [];
  return `${state.status?.coordinator?.pc ?? ''}|${devices.map(d => d.node_id).join(',')}`;
}
// Fractions (0..1) and labels of a PC's use: CPU and RAM from telemetry,
// GPU and VRAM where the eef node reports its own use.
function useOf(d) {
  const t = d?.telemetry ?? {};
  const rows = Object.fromEntries(usageRows(t.local_usage).map(([label, text, value]) => [label.toLowerCase(), [value, text]]));
  const cpu = percent(t.cpu);
  const ram = t.ram_total_bytes ? t.ram_used_bytes / t.ram_total_bytes : null;
  const card = t.gpus?.gpus?.[0];
  return {
    cpu: [cpu === null ? null : cpu / 100, cpu === null ? '–' : `${cpu}%`],
    ram: [ram, ram === null ? '–' : `${Math.round(ram * 100)}%`],
    gpu: Number.isFinite(card?.util_percent) ? [card.util_percent / 100, `${Math.round(card.util_percent)}%`] : rows.gpu ?? [null, '–'],
    vram: card?.vram_total_mb ? [card.vram_used_mb / card.vram_total_mb, `${(card.vram_used_mb / 1024).toFixed(1)}/${(card.vram_total_mb / 1024).toFixed(0)}G`] : rows.vram ?? [null, '–'],
    temp: Number.isFinite(card?.temp_c) ? [card.temp_c / 100, `${Math.round(card.temp_c)}°C`] : [null, '–'],
  };
}
function overviewPage() {
  if (mapView && mapView.shape === mapShape()) { updateMap(); return mapView.page; }
  const page = element('div', 'page overview');
  const width = 900, height = 470;
  const devices = state.status?.world?.devices ?? [];
  const {hub, spots} = mapLayout(devices, state.status?.coordinator?.pc, width, height - 90);
  const plot = svg('svg', {viewBox: `0 0 ${width} ${height}`, class: 'map'});
  const wires = svg('g'), dots = svg('g'), pcs = svg('g');
  plot.append(wires, dots, pcs);
  const view = {shape: mapShape(), page, wires: new Map(), pcs: new Map(), dots, dotKey: '', charts: new Map()};
  for (const spot of spots) {
    const id = spot.device.node_id;
    const path = `M${hub.x} ${hub.y} L${spot.x.toFixed(1)} ${spot.y.toFixed(1)}`;
    const group = svg('g', {class: 'link', tabindex: '0', role: 'button'});
    const hit = svg('path', {d: path, class: 'wire-hit'});
    const wire = svg('path', {d: path, class: 'wire'});
    const label = svgText({x: (hub.x + spot.x) / 2, y: (hub.y + spot.y) / 2 - 12, class: 'wire-label'}, '');
    group.append(hit, wire, label);
    group.addEventListener('click', () => { location.hash = '#network'; });
    group.addEventListener('keydown', e => { if (e.key === 'Enter') location.hash = '#network'; });
    wires.append(group);
    view.wires.set(id, {wire, label, path});
  }
  const pc = (spot, isHub) => {
    const d = spot.device;
    const g = svg('g', {class: 'pc', transform: `translate(${spot.x.toFixed(1)} ${spot.y.toFixed(1)})`, tabindex: '0', role: 'button'});
    g.append(svg('rect', {x: -80, y: -62, width: 160, height: 260, class: 'hit'}), svg('circle', {r: 46, class: 'halo'}));
    // The o-v-o lens: one clean ring, like the logo.
    g.append(svg('circle', {r: 34, class: 'lens'}));
    const name = svgText({y: 66, class: 'name'}, d?.name ?? state.status?.coordinator?.pc ?? 'coordinator');
    const role = svgText({y: 82, class: 'detail'}, '');
    g.append(name, role);
    const bars = {};
    BARS.forEach(([key, label], i) => {
      const y = 100 + i * 14;
      g.append(svgText({x: -64, y: y + 3.5, class: 'bar-label'}, label), svg('line', {x1: -30, x2: 38, y1: y, y2: y, class: 'bar-track'}));
      const fill = svg('line', {x1: -30, x2: -30, y1: y, y2: y, class: `bar-fill ${key}`});
      const value = svgText({x: 66, y: y + 3.5, class: 'bar-value'}, '–');
      g.append(fill, value);
      bars[key] = {fill, value};
    });
    const doing = svgText({y: 100 + BARS.length * 14 + 6, class: 'doing'}, '');
    g.append(doing);
    if (d) {
      g.setAttribute('aria-label', `${d.name || d.node_id}: open details`);
      g.addEventListener('click', () => openPanel('node', d.node_id));
      g.addEventListener('keydown', e => { if (e.key === 'Enter') openPanel('node', d.node_id); });
    }
    pcs.append(g);
    view.pcs.set(d?.node_id ?? '', {g, role, bars, doing, isHub, id: d?.node_id});
  };
  pc(hub, true);
  for (const spot of spots) pc(spot, false);
  const totals = element('p', 'totals');
  const stage = element('div', 'stage');
  const hint = element('p', 'hint', 'Click a PC for details, a link for its quality. Keys 1–8 switch pages, / searches.');
  if (localStorage.getItem(HINT_KEY)) hint.hidden = true;
  stage.append(plot, hint);
  const feed = element('ol', 'feed');
  const history = element('div', 'histories');
  page.append(
    box('your network', '', [totals, stage], {className: 'map-box'}),
    box('activity', 'Live from the coordinator: joins, busy changes, requests and jobs.', [feed], {className: 'rail'}),
    box('last 10 minutes', 'CPU, memory and GPU per PC; kept in this browser across reloads.', [history], {className: 'wide'}));
  if (!devices.length) {
    stage.append(element('p', 'empty', 'No PC has joined yet. On another PC, run eef invite here and paste the code into eefn there.'));
  }
  Object.assign(view, {totals, hint, feed, history});
  mapView = view;
  // Fit the drawing to its contents, so two PCs fill the space as well as six.
  requestAnimationFrame(() => {
    try {
      const b = plot.getBBox();
      if (!b.width) return;
      const w = Math.max(b.width + 60, 560), h = b.height + 40;
      plot.setAttribute('viewBox', `${(b.x + b.width / 2 - w / 2).toFixed(0)} ${(b.y - 20).toFixed(0)} ${w.toFixed(0)} ${h.toFixed(0)}`);
    } catch { /* not drawn yet */ }
  });
  updateMap();
  return page;
}
function updateMap() {
  const view = mapView;
  const devices = state.status?.world?.devices ?? [];
  const links = Object.fromEntries((state.trust?.nodes ?? []).map(n => [n.node_id, n.link]));
  const running = state.graphs.filter(g => g.status === 'running')
    .flatMap(g => (g.parts ?? []).filter(p => p.status === 'running').map(p => ({graph: g.graph_id, part: p.part_id, node: p.placed_on || p.node_id})));
  view.totals.textContent = totalsText(state.status, state.graphs);
  for (const d of devices) {
    const wire = view.wires.get(d.node_id);
    if (wire) {
      const link = links[d.node_id];
      wire.wire.setAttribute('class', `wire ${d.connected ? (link?.grade ?? 'unmeasured') : 'down'}`);
      wire.label.textContent = !d.connected ? 'offline' : link
        ? `${link.rtt_ms?.toFixed?.(0) ?? '?'} ms · ${linkWords(link, true)}` : 'link not measured yet';
    }
  }
  for (const item of view.pcs.values()) {
    const d = item.id ? deviceOf(item.id) : null;
    const use = useOf(d);
    const trust = trustOf(item.id);
    item.role.textContent = [item.isHub ? 'coordinator' : null, d?.connected === false ? 'offline' : trust.busy ? 'busy' : 'free',
      trust.trust === 'borrowed' ? 'borrowed' : null].filter(Boolean).join(' · ');
    for (const [key] of BARS) {
      const [fraction, text] = use[key];
      item.bars[key].fill.setAttribute('x2', String(-30 + 68 * Math.min(1, fraction ?? 0)));
      item.bars[key].value.textContent = text;
    }
    const here = running.filter(r => r.node === item.id);
    item.doing.textContent = here.length ? `running ${here.map(r => r.part).join(', ')}` : 'idle';
    const selected = state.panel?.kind === 'node' && state.panel.id === item.id;
    item.g.setAttribute('class', `pc${d?.connected === false ? ' down' : ''}${trust.busy ? ' busy' : ''}${item.isHub ? ' hub' : ''}${selected ? ' selected' : ''}`);
  }
  // Moving dots are re-made only when the running parts change.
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
  // The activity feed, newest first.
  const lines = state.feed.slice(-40).reverse();
  fill(view.feed, ...(lines.length ? lines.map(([ms, text]) => {
    const li = element('li');
    li.append(num(new Date(ms).toLocaleTimeString([], {hour: '2-digit', minute: '2-digit', second: '2-digit', hour12: false})), element('span', '', text));
    return li;
  }) : [element('li', 'dim', 'Nothing yet. Joins, busy changes, jobs and notices appear here as they happen.')]));
  // History along the bottom: one row per PC.
  for (const d of devices) {
    let row = view.charts.get(d.node_id);
    if (!row) {
      row = {box: element('div', 'history'), chart: element('div', 'history-chart')};
      const head = element('p', 'history-head');
      head.append(element('span', '', d.name || d.node_id));
      row.box.append(head, row.chart);
      view.history.append(row.box);
      view.charts.set(d.node_id, row);
    }
    // Redrawn only while the pointer is not on it, so hover and drag stay smooth.
    if (!row.chart.matches(':hover')) row.chart.replaceChildren(pcChart(`overview:${d.node_id}`, d.node_id, {height: 80}));
  }
}

// Network: the quality of each link, in words and numbers.
function networkPage() {
  const page = element('div', 'page');
  const devices = state.status?.world?.devices ?? [];
  const hub = state.status?.coordinator?.pc ?? 'coordinator';
  const table = element('div', 'links-table');
  const head = element('div', 'lrow head');
  for (const h of ['link', 'status', 'latency', 'p95', 'jitter', 'loss', 'pings', 'speed', 'last 10 min']) head.append(element('span', '', h));
  table.append(head);
  const others = devices.filter(d => d.name !== hub);
  for (const d of others) {
    const link = trustOf(d.node_id).link;
    const words = linkWords(link, d.connected);
    const row = element('a', `lrow ${words.replace(' ', '-')}`);
    row.href = routeHash('network', {kind: 'node', id: d.node_id});
    const ms = v => Number.isFinite(v) ? `${v.toFixed(0)} ms` : '–';
    const rtt = state.history[d.node_id]?.rtt ?? [];
    const top = Math.max(1, ...rtt.map(p => p[1]));
    const spark = chartSvg([[rtt.map(([at, v]) => [at, (v / top) * 100]), 'a']], {width: 200, height: 26});
    row.append(element('span', 'title', `${hub} ↔ ${d.name || d.node_id}`), element('span', `status ${words.replace(' ', '-')}`, words),
      num(ms(link?.rtt_ms)), num(ms(link?.rtt_p95_ms)), num(link ? `±${ms(link.jitter_ms)}` : '–'),
      num(link ? `${link.loss_percent}%` : '–'), num(link ? `${link.samples - link.lost}/${link.samples}` : '–'),
      element('span', 'dim', 'not measured'), spark);
    table.append(row);
  }
  const measured = others.some(d => trustOf(d.node_id).link);
  page.append(box('links', 'Each PC\'s connection to the coordinator.', [others.length ? table : empty('No other PC has joined, so there is no link to measure yet. Pair one with eef invite.'), element('p', 'dim small note', measured
    ? 'Measured by the coordinator\'s heartbeat pings to each eef node over the last few minutes: good under 60 ms with no loss, ok up to 150 ms or 2% loss, poor beyond. Speed (bandwidth) is not measured yet; links between two eef nodes directly are not measured either.'
    : 'Link quality comes from the coordinator\'s heartbeat pings. The eef installed now (0.5.0-alpha.3) does not measure them yet; the next test build does. Speed (bandwidth) is not measured yet.')]));
  const how = element('div', 'table');
  for (const d of devices) {
    const r = element('div', 'trow conn-row');
    const address = d.network?.advertised_address;
    r.append(element('span', 'title', d.name || d.node_id), element('span', 'dim', d.name === hub ? 'runs the coordinator' : 'eef node'),
      element('span', 'dim', address ? `reached at ${address}` : 'connects to the coordinator; address not reported'),
      element('span', `status ${d.connected ? 'running' : 'stopped'}`, d.connected ? `online ${ago(d.connected_since_ms, Date.now()) ?? ''}`.trim() : 'offline'));
    how.append(r);
  }
  const events = state.feed.filter(([, text]) => /joined|left|coordinator/.test(text)).slice(-12).reverse();
  const log = element('ol', 'feed');
  log.append(...(events.length ? events.map(([ms, text]) => { const li = element('li'); li.append(num(new Date(ms).toLocaleTimeString([], {hour12: false})), element('span', '', text)); return li; })
    : [element('li', 'dim', 'No joins or departures seen yet.')]));
  page.append(box('how each PC connects', 'Address, role and how long it has been online.', [how]), box('connection events', 'PCs joining and leaving, and coordinator restarts.', [log]));
  return page;
}

// A bounded section: title, a short description, optional actions, body.
function box(title, description, children = [], {className = '', actions = []} = {}) {
  const section = element('section', `box ${className}`.trim());
  const head = element('header', 'box-head');
  const words = element('div');
  words.append(element('h2', '', title));
  if (description) words.append(element('p', 'box-sub', description));
  head.append(words);
  if (actions.length) { const act = element('div', 'box-actions'); act.append(...actions); head.append(act); }
  const body = element('div', 'box-body');
  body.append(...children.filter(Boolean));
  section.append(head, body);
  return section;
}
const missing = (text = 'not reported by this PC yet') => element('span', 'v missing', text);
const value = v => (v === null || v === undefined || v === '' || v === 0) ? missing() : String(v);
const gb = bytes => `${(bytes / 1024 ** 3).toFixed(1)} GB`;
function empty(text) { return element('p', 'empty', text); }

// Nodes: one expandable row per PC with everything known about it.
const closedNodes = new Set();
function nodesPage() {
  const page = element('div', 'page');
  const devices = state.status?.world?.devices ?? [];
  const list = element('div', 'node-list');
  for (const d of devices) {
    const t = d.telemetry ?? {}, sp = d.specs ?? {}, trust = trustOf(d.node_id);
    const item = element('details', 'node-item');
    item.open = !closedNodes.has(d.node_id);
    item.addEventListener('toggle', () => { if (item.open) closedNodes.delete(d.node_id); else closedNodes.add(d.node_id); });
    const summary = element('summary', 'node-summary');
    const use = useOf(d);
    const figures = element('span', 'node-figures');
    for (const key of ['cpu', 'ram', 'gpu', 'vram', 'temp']) {
      const cell = element('span', 'fig');
      const bar = element('i', 'mini');
      const fill = element('b');
      fill.style.width = `${Math.min(100, (use[key][0] ?? 0) * 100)}%`;
      bar.append(fill);
      cell.append(element('span', 'k', key), bar, num(use[key][1]));
      figures.append(cell);
    }
    const name = element('span', 'node-name');
    name.append(element('span', `dot ${d.connected ? 'on' : 'off'}`), element('span', 'title', d.name || d.node_id));
    summary.append(name, element('span', 'dim', [d.name === state.status?.coordinator?.pc ? 'coordinator' : 'node',
      trust.trust === 'borrowed' ? 'borrowed' : 'yours', d.connected ? (trust.busy ? 'busy' : 'free') : 'offline'].join(' · ')),
      figures, element('span', 'chev', '›'));
    const grid = element('div', 'facts');
    const facts = [
      ['system', sp.platform ? `${sp.platform}${sp.hostname ? ` · ${sp.hostname}` : ''}` : null],
      ['processor', sp.cpu_name?.trim() ? `${sp.cpu_name.trim()} · ${sp.cpu_cores ?? '?'} threads${sp.cpu_freq_mhz ? ` · ${(sp.cpu_freq_mhz / 1000).toFixed(1)} GHz` : ''}` : null],
      ['graphics', gpuText(t.gpus) ?? (sp.gpu_model || null)],
      ['video memory', t.gpus?.gpus?.[0]?.vram_total_mb ? `${(t.gpus.gpus[0].vram_used_mb / 1024).toFixed(1)} GB used of ${(t.gpus.gpus[0].vram_total_mb / 1024).toFixed(1)} GB`
        : sp.gpu_vram_mb ? `${(sp.gpu_vram_mb / 1024).toFixed(1)} GB` : null],
      ['gpu temperature', Number.isFinite(t.gpus?.gpus?.[0]?.temp_c) ? `${Math.round(t.gpus.gpus[0].temp_c)} °C${Number.isFinite(t.gpus.gpus[0].power_w) ? ` · ${t.gpus.gpus[0].power_w.toFixed(0)} W` : ''}` : null],
      ['cuda', cudaText(t.gpus)],
      ['model backends', backendText(t.backends)],
      ['memory', t.ram_total_bytes ? `${gb(t.ram_used_bytes)} used of ${gb(t.ram_total_bytes)}` : sp.ram_mb ? `${Math.round(sp.ram_mb / 1024)} GB` : null],
      ['disk', Number.isFinite(t.disk_free_gb) ? `${t.disk_free_gb} GB free${sp.storage_gb ? ` of ${sp.storage_gb} GB` : ''}` : null],
      ['displays', displayText(t.displays ?? trust.displays) || null],
      ['address', d.network?.advertised_address ?? null],
      ['link', linkText(trust.link) ?? (d.connected ? null : 'offline')],
      ['eef version', null],
      ['online since', d.connected_since_ms ? new Date(d.connected_since_ms).toLocaleString() : null],
      ['last heard', ago(d.last_seen_ms ?? t.received_ms, Date.now())],
      ['trust', trust.trust ? `${trust.trust === 'borrowed' ? 'borrowed (never controls your PCs)' : 'yours'}${trust.schedulable === false ? ' · not scheduled' : ''}` : null],
      ['busy', trust.busy ? (trust.busy_reasons ?? []).join(', ').replaceAll('_', ' ') || 'yes' : 'no'],
    ];
    for (const [label, v] of facts) grid.append(line(label, value(v)));
    const limits = element('div', 'limits');
    const rows = usageRows(t.local_usage);
    if (rows.length) {
      for (const [label, text, frac, limit] of rows) {
        const bar = element('div', 'limit');
        const fill = element('i');
        fill.style.width = `${Math.min(100, (frac ?? 0) * 100)}%`;
        if (frac !== null && limit !== null && frac >= limit) bar.classList.add('over');
        bar.append(fill);
        if (limit !== null) { const tick = element('b'); tick.style.left = `${limit * 100}%`; bar.append(tick); }
        const row = element('div', 'meter');
        row.append(element('span', 'k', label), bar, num(text));
        limits.append(row);
      }
    } else limits.append(missing('own use against busy limits: not reported by this PC yet'));
    const caps = (d.capabilities ?? []).filter(c => !c.startsWith('pipeline.'));
    const models = modelsByNode(state.status).find(g => g.node_id === d.node_id)?.models ?? [];
    const running = state.graphs.filter(g => g.status === 'running').flatMap(g => (g.parts ?? [])
      .filter(p => p.status === 'running' && (p.placed_on || p.node_id) === d.node_id).map(p => `${g.graph_id}/${p.part_id}`));
    const lists = element('div', 'facts');
    lists.append(line('can do', caps.length ? caps.join(' · ') : missing('nothing advertised')),
      line('models', models.length ? models.map(m => `${m.id} (${m.status})`).join(' · ') : missing('none')),
      line('running', running.length ? running.join(' · ') : 'nothing'));
    const chart = pcChart(`nodes:${d.node_id}`, d.node_id, {height: 100});
    const recheck = element('button', 'chip', 'check backends again'); recheck.type = 'button';
    recheck.disabled = !d.connected;
    recheck.addEventListener('click', async () => {
      try { await manage(d.node_id, 'recheck_backends'); toast('Checking; the next heartbeat shows it.'); } catch (error) { toast(error.message, 'bad'); }
    });
    lists.append(recheck);
    const open = element('a', 'jump', 'open details panel');
    open.href = routeHash('nodes', {kind: 'node', id: d.node_id});
    const body = element('div', 'node-body');
    const left = element('div'), right = element('div');
    left.append(grid);
    right.append(element('h3', '', 'last 10 minutes'), chart, element('h3', '', 'own use against busy limits'), limits, lists, open);
    if (d.connected) left.append(element('h3', '', 'settings on this PC'), configureForm(d), element('h3', '', 'restart or end a program'), disruptiveForm(d));
    body.append(left, right);
    item.append(summary, body);
    list.append(item);
  }
  page.append(box('your PCs', `${devices.filter(d => d.connected).length} of ${devices.length} online. Each row shows its hardware, limits, history and what it can do; click a name to fold it.`,
    devices.length ? [list] : [empty('No PC has joined yet. On another PC, install eefn and pair it with the code from eef invite.')]));
  page.append(box('groups', 'Groups of PCs with presets of notice settings and busy limits: network defaults, then each group, then a PC\'s own. Presets never grant permissions; applying follows each PC\'s remote settings mode.', [groupsPanel(devices)]));
  return page;
}

// Node groups (docs/NODE-GROUPS.md): read when opened, changed one step at a time.
function groupsPanel(devices) {
  const wrap = element('div', 'form');
  const out = element('div');
  out.dataset.async = '';
  const nameOf = id => devices.find(d => d.node_id === id)?.name || String(id).slice(0, 14);
  const show = async () => {
    out.textContent = 'reading…';
    try {
      const r = await send('GET', '/api/commands/node-groups');
      out.replaceChildren();
      const groups = r.groups?.groups ?? [];
      if (!groups.length) out.append(empty('No groups yet.'));
      for (const g of groups) {
        const row = element('div', 'facts');
        const preset = Object.entries({...(g.preset?.notices ?? {}), ...(g.preset?.busy ?? {})}).map(([k, v]) => `${k} ${JSON.stringify(v)}`).join(' · ');
        row.append(line(`${g.name} (${g.id})`, `${[...(g.members ?? [])].map(nameOf).join(', ') || 'no PCs'}${preset ? ` — ${preset}` : ''}`));
        const pick = element('select');
        for (const d of devices) { const o = element('option', '', d.name || d.node_id); o.value = d.node_id; pick.append(o); }
        const add = element('button', 'chip', 'add PC'); add.type = 'button';
        add.addEventListener('click', () => change({add: {id: g.id, node: pick.value}}));
        const rm = element('button', 'chip', 'remove PC'); rm.type = 'button';
        rm.addEventListener('click', () => change({remove: {id: g.id, node: pick.value}}));
        row.append(pick, add, rm);
        out.append(row);
      }
    } catch (error) { out.textContent = error.message; }
  };
  const change = async body => {
    try { await send('POST', '/api/commands/node-groups', body); await show(); } catch (error) { toast(error.message, 'bad'); }
  };
  const id = element('input'); id.placeholder = 'id, such as games';
  const name = element('input'); name.placeholder = 'name';
  const create = element('button', 'chip', 'create group'); create.type = 'button';
  create.addEventListener('click', () => change({create: {id: id.value.trim(), name: name.value.trim() || id.value.trim()}}));
  const load = element('button', 'chip', 'show groups'); load.type = 'button';
  load.addEventListener('click', show);
  const apply = element('button', '', 'apply presets to connected PCs'); apply.type = 'button';
  apply.addEventListener('click', async () => {
    try {
      const r = await send('POST', '/api/commands/node-groups/apply', {});
      toast((r.nodes ?? []).map(n => `${nameOf(n.node_id)}: ${(n.requests ?? []).map(q => q.outcome).join(', ') || 'nothing to send'}`).join(' · ') || 'No PC connected.');
    } catch (error) { toast(error.message, 'bad'); }
  });
  wrap.append(load, id, name, create, apply, out, element('p', 'dim small', 'Presets are set with eef groups preset <target> <file>.'));
  return wrap;
}

// Change an eef node's own settings from here, through the coordinator
// (POST /api/devices/{id}/manage). The node applies them only when it allows
// remote management; a restart of that node applies them.
const manage = (nodeId, action, params = {}) => post(`/api/devices/${encodeURIComponent(nodeId)}/manage`, {action, params});
// Restart that PC or end one program on it. The person at that PC is asked
// first unless they chose Always there (docs/OWNER-CONTROL.md).
function disruptiveForm(d) {
  const form = element('div', 'form');
  const ask = async (action, params) => {
    try {
      const reply = await send('POST', `/api/devices/${encodeURIComponent(d.node_id)}/manage`, {action, params});
      toast(reply.prompt_required ? 'Asked the person at that PC; it happens only if they accept within 15 minutes.' : 'Done on that PC.');
    } catch (error) { toast(error.message, 'bad'); }
  };
  const delay = element('input'); delay.type = 'number'; delay.min = 30; delay.max = 3600; delay.value = 60;
  const restart = element('button', '', 'Restart this PC'); restart.type = 'button';
  restart.addEventListener('click', () => {
    if (confirm(`Restart ${d.name || d.node_id} after ${delay.value} seconds? Unsaved work there may be lost.`)) ask('restart_pc', {delay_s: Number(delay.value), reason: 'asked from the eef dashboard'});
  });
  const pid = element('input'); pid.type = 'number'; pid.min = 1; pid.placeholder = 'process id';
  const name = element('input'); name.placeholder = 'game.exe';
  const end = element('button', '', 'End this program'); end.type = 'button';
  end.addEventListener('click', () => {
    if (!pid.value || !name.value.trim()) { toast('Give the process id and the program file name.', 'bad'); return; }
    if (confirm(`End ${name.value.trim()} (${pid.value}) on ${d.name || d.node_id}? Unsaved work in it is lost.`)) ask('end_program', {pid: Number(pid.value), name: name.value.trim(), reason: 'asked from the eef dashboard'});
  });
  const minutes = element('input'); minutes.type = 'number'; minutes.min = 1; minutes.max = 30; minutes.value = 10;
  const control = element('button', '', 'Ask for mouse and keyboard'); control.type = 'button';
  control.addEventListener('click', () => ask('input_control_session', {minutes: Number(minutes.value), reason: 'asked from the eef dashboard'}));
  const session = element('label', 'inline', 'minutes'); session.append(minutes);
  const warn = element('label', 'inline', 'warning, seconds'); warn.append(delay);
  const which = element('label', 'inline', 'program'); which.append(pid, name);
  form.append(warn, restart, which, end, session, control, element('p', 'dim small', 'The person at that PC is asked first unless they chose Always there.'));
  return form;
}
function configureForm(d) {
  const form = element('form', 'form configure');
  form.dataset.node = d.node_id;
  const status = element('span', 'dim', 'Loads this PC\'s settings when opened.');
  const fields = element('div', 'fields');
  const load = element('button', 'chip', 'configure this PC');
  load.type = 'button';
  form.append(load, status, fields);
  load.addEventListener('click', async () => {
    load.disabled = true;
    form.classList.add('editing');
    status.textContent = 'asking the PC…';
    try {
      const reply = await manage(d.node_id, 'get');
      const config = reply.config ?? reply;
      const input = (label, field, value) => {
        const box = element('label', 'field');
        const control = element('input');
        control.dataset.field = field;
        control.value = value ?? '';
        control.addEventListener('input', () => form.classList.add('editing'));
        box.append(element('span', 'k', label), control);
        fields.append(box);
        return control;
      };
      fields.replaceChildren();
      input('name', 'name', config.name);
      input('area, outer first (Home / Study)', 'metadata.area', (config.metadata?.area ?? []).join(' / '));
      (config.metadata?.resources ?? []).forEach((r, i) => input(`${r.capability ?? 'resource'} ${r.id ?? i + 1}`, `metadata.resources.${i}.name`, r.name));
      const save = element('button', 'chip on', 'save on this PC');
      const cancel = element('button', 'chip', 'cancel');
      save.type = 'submit';
      cancel.type = 'button';
      cancel.addEventListener('click', () => { form.classList.remove('editing'); render(true); });
      fields.append(save, cancel);
      form.onsubmit = async event => {
        event.preventDefault();
        save.disabled = true;
        try {
          const next = structuredClone(config);
          for (const control of fields.querySelectorAll('input[data-field]')) {
            const path = control.dataset.field.split('.');
            let item = next;
            for (const key of path.slice(0, -1)) item = item[key] ??= {};
            const value = control.value.trim();
            item[path.at(-1)] = path.join('.') === 'metadata.area' ? value.split('/').map(a => a.trim()).filter(Boolean) : value;
          }
          await manage(d.node_id, 'save', {config: next});
          status.textContent = 'saved; restarting that eef node to apply…';
          await manage(d.node_id, 'restart').catch(() => {});
          form.classList.remove('editing');
          toast(`Saved on ${d.name || d.node_id}.`);
        } catch (error) {
          status.textContent = error.message;
          save.disabled = false;
        }
      };
      status.textContent = 'Change and save; that PC restarts its eef node to apply.';
    } catch (error) {
      status.textContent = error.message;
      load.disabled = false;
      setTimeout(() => { form.classList.remove('editing'); render(true); }, 4000);
    }
  });
  return form;
}

// Node chat: text between the people at the PCs (docs/CHAT.md). PCs take
// part once their owner enables eef.chat; this page writes as the
// coordinator's PC.
let chatTo = '';
const chatSeen = new WeakSet();
function chatLine(m, names) {
  const to = m.to ? ` → ${names[m.to] ?? m.to}` : '';
  return [new Date(m.at_ms).toLocaleTimeString(), `${m.from_name}${to}`, m.text];
}
function chatPage() {
  const page = element('div', 'page');
  const names = Object.fromEntries((state.status?.world?.devices ?? []).map(d => [d.node_id, d.name || d.node_id]));
  const log = element('div', 'chat-log');
  log.id = 'chat-log';
  log.dataset.async = '';
  log.append(missing('reading…'));
  get('/api/node-chat?limit=200').then(reply => {
    const messages = reply.messages ?? [];
    const target = live(log);
    // Follow new messages only when already at the bottom.
    const atBottom = target.scrollHeight - target.scrollTop - target.clientHeight < 40;
    fill(log, ...(messages.length ? messages.map(m => {
      const [time, who, text] = chatLine(m, names);
      const row = element('div', `chat-row${m.to ? ' direct' : ''}`);
      row.dataset.key = `${m.at_ms}:${m.from ?? m.from_name}`;
      row.append(element('span', 'dim', time), element('span', 'title', who), element('span', 'chat-text', text));
      return row;
    }) : [empty('No messages yet. PCs join once their owner runs eefn modules enable eef.chat.')]));
    if (atBottom || !chatSeen.has(target)) target.scrollTop = target.scrollHeight;
    chatSeen.add(target);
  }).catch(error => fill(log, missing(error.message)));
  const form = element('form', 'form chat-form');
  const to = element('select');
  const everyone = element('option', '', 'everyone');
  everyone.value = '';
  to.append(everyone);
  for (const d of (state.status?.world?.devices ?? []).filter(d => d.connected)) {
    const option = element('option', '', d.name || d.node_id);
    option.value = d.node_id;
    to.append(option);
  }
  to.value = chatTo;
  to.addEventListener('change', () => { chatTo = to.value; });
  const text = element('textarea');
  text.rows = 2;
  text.maxLength = 4096;
  text.placeholder = 'message';
  text.addEventListener('input', () => form.classList.toggle('editing', text.value !== ''));
  const send = element('button', 'chip on', 'send');
  send.type = 'submit';
  form.append(to, text, send);
  form.addEventListener('submit', async event => {
    event.preventDefault();
    if (!text.value.trim()) return;
    send.disabled = true;
    try {
      await post('/api/node-chat', chatTo ? {text: text.value, to: chatTo} : {text: text.value});
      text.value = '';
      form.classList.remove('editing');
      render(true);
    } catch (error) { toast(error.message, 'bad'); }
    send.disabled = false;
  });
  text.addEventListener('keydown', event => { if (event.key === 'Enter' && !event.shiftKey) { event.preventDefault(); form.requestSubmit(); } });
  page.append(box('chat', 'Between the people at the PCs of this network. Shown on each PC that has eef.chat enabled.', [log, form]));
  return page;
}

// Jobs: every job graph, filterable, with a timeline.
let jobFilter = 'all', jobText = '';
function jobsPage() {
  const page = element('div', 'page');
  const all = [...state.graphs].reverse();
  const groups = {all: () => true, running: g => ['running', 'approved', 'proposed'].includes(g.status),
    succeeded: g => g.status === 'succeeded', failed: g => ['failed', 'interrupted', 'refused'].includes(g.status), stopped: g => ['stopped', 'withdrawn'].includes(g.status)};
  const filters = element('div', 'filters');
  for (const key of Object.keys(groups)) {
    const b = element('button', `chip${jobFilter === key ? ' on' : ''}`, `${key} ${all.filter(groups[key]).length}`);
    b.type = 'button';
    b.addEventListener('click', () => { jobFilter = key; render(true); });
    filters.append(b);
  }
  const find = element('input', 'filter-text');
  find.type = 'search'; find.placeholder = 'filter by name'; find.value = jobText;
  find.addEventListener('input', () => { jobText = find.value; render(true); find.focus(); });
  filters.append(find);
  const shown = all.filter(groups[jobFilter]).filter(g => !jobText || g.graph_id.includes(jobText));
  const table = element('div', 'table jobs-table');
  const head = element('div', 'trow head');
  for (const h of ['job', 'outcome', 'parts', 'on', 'created', 'took']) head.append(element('span', '', h));
  table.append(head);
  for (const g of shown) {
    const parts = g.parts ?? [];
    const row = element('a', `trow ${g.status}`);
    row.href = routeHash('jobs', {kind: 'job', id: g.graph_id});
    const pcs = [...new Set(parts.map(p => names()[p.placed_on || p.node_id] ?? 'a PC'))];
    const took = g.approved_ms && g.updated_ms && g.status !== 'running' ? `${((g.updated_ms - g.approved_ms) / 1000).toFixed(1)} s` : g.status === 'running' ? 'running' : '–';
    row.append(element('span', 'title', g.graph_id), element('span', `status ${g.status}`, String(g.status).replaceAll('_', ' ')),
      num(`${parts.filter(p => p.status === 'succeeded').length}/${parts.length}`), element('span', 'dim', pcs.join(', ')),
      num(new Date(g.created_ms).toLocaleString([], {month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit', hour12: false})), num(took));
    table.append(row);
  }
  page.append(box('job graphs', 'Every graph this coordinator has run. Open one for its parts by PC, and Stop while it runs.',
    [filters, shown.length ? table : empty(all.length ? 'Nothing matches this filter.' : 'No jobs yet. Try one: eef models run gemma4:latest "hello", or send a test notice from notices.')],
    {actions: []}));
  // Timeline: when each job ran, on one time axis.
  const recent = all.filter(g => g.created_ms).slice(0, 20).reverse();
  if (recent.length) {
    const start = Math.min(...recent.map(g => g.created_ms)), end = Math.max(Date.now(), ...recent.map(g => g.updated_ms ?? g.created_ms));
    const span = Math.max(1, end - start);
    const tl = element('div', 'timeline');
    for (const g of recent) {
      const row = element('div', 'tl-row');
      const bar = element('i', `tl-bar ${g.status}`);
      const from = (g.approved_ms ?? g.created_ms) - start, to = (g.status === 'running' ? Date.now() : g.updated_ms ?? g.created_ms) - start;
      bar.style.left = `${(from / span) * 100}%`;
      bar.style.width = `max(3px, ${((to - from) / span) * 100}%)`;
      const track = element('div', 'tl-track');
      track.append(bar);
      row.append(element('span', 'dim small', g.graph_id), track);
      tl.append(row);
    }
    const axis = element('p', 'tl-axis');
    axis.append(num(new Date(start).toLocaleString([], {month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit'})), num('now'));
    page.append(box('timeline', 'The last 20 jobs on one time axis, from approval to their end.', [tl, axis]));
  }
  return page;
}

// Load a model ahead of its first use, or unload it now. llama.cpp: the
// eef node starts or stops that model's own llama-server (an unload waits
// for running requests and never forces). Ollama: it prepares the one model
// installed under that name (reading the digest itself), or asks Ollama to
// drop it. Under that PC's remote settings mode.
const loading = new Map();
function loadButton(nodeId, m) {
  const key = `${nodeId}/${m.id}`;
  const phase = loading.get(key);
  if (m.backend !== 'ollama' && m.backend !== 'llamacpp') return element('span', 'dim', m.status === 'loaded' ? 'loaded' : 'on first use');
  if (phase) return element('span', `status ${phase === 'failed' ? 'failed' : ''}`, phase.replaceAll('_', ' '));
  const unload = m.status === 'loaded';
  const b = element('button', 'chip', unload ? 'unload' : 'load');
  b.type = 'button';
  b.addEventListener('click', async () => {
    loading.set(key, 'asking');
    render(true);
    try {
      const ask = command => post('/api/commands/node/model-lifecycle', {schema_version: 1, expected_node_id: nodeId, ...command});
      const shown = await ask({expected_runtime_id: null, command: {operation: 'show', operation_id: null}});
      const report = shown.result ?? shown.data ?? shown;
      const runtime = report.runtime_id;
      if (!runtime) throw new Error('That PC has no model runtime to load into.');
      const id = crypto.randomUUID();
      let command;
      if (m.backend === 'llamacpp') {
        const slot = (report.models ?? []).find(x => x.model_id === m.id);
        if (!slot) throw new Error(`${m.id} is not a selected llama.cpp model on that PC.`);
        command = {operation: unload ? 'unload' : 'load', model: m.id, generation: slot.generation, operation_id: id};
      } else {
        command = {operation: unload ? 'release_ollama' : 'prepare_ollama', model: m.id, operation_id: id};
      }
      const sent = await ask({expected_runtime_id: runtime, command});
      if (sent.prompt_required) {
        loading.set(key, 'asking the person there');
        toast(`${deviceOf(nodeId)?.name ?? 'That PC'} asks the person there first.`);
        setTimeout(() => { loading.delete(key); if (builtPage === 'models') render(true); }, 8000);
        return;
      }
      loading.set(key, 'queued');
      for (let i = 0; i < 240; i += 1) {
        await new Promise(r => setTimeout(r, 1000));
        const r = await ask({expected_runtime_id: null, command: {operation: 'show', operation_id: id}});
        const now = (r.result ?? r.data ?? r).receipt?.phase ?? 'running';
        loading.set(key, now);
        if (builtPage === 'models') render(true);
        if (['completed', 'failed', 'cancelled', 'interrupted'].includes(now)) break;
      }
      toast(loading.get(key) === 'completed' ? `${m.id} is ${unload ? 'unloaded from' : 'loaded on'} ${deviceOf(nodeId)?.name ?? 'that PC'}.` : `${unload ? 'Unloading' : 'Loading'} ${m.id}: ${loading.get(key)}.`,
        loading.get(key) === 'completed' ? '' : 'bad');
    } catch (error) {
      loading.set(key, 'failed');
      toast(error.message, 'bad');
    }
    setTimeout(() => { loading.delete(key); if (builtPage === 'models') render(true); }, 8000);
    refresh();
  });
  return b;
}

// Models: per PC, everything the eef node reports about each model.
function modelsPage() {
  const page = element('div', 'page');
  const groups = modelsByNode(state.status);
  const raw = state.status?.models ?? [];
  const pcs = (state.status?.world?.devices ?? []).filter(d => d.connected);
  const backends = element('div', 'table backends-table');
  const bhead = element('div', 'trow head');
  for (const h of ['PC', 'llama.cpp (default)', 'Ollama (optional)']) bhead.append(element('span', '', h));
  backends.append(bhead);
  for (const d of pcs) {
    const rows = backendRows(d.telemetry?.backends);
    const row = element('div', 'trow');
    row.append(element('span', 'title', d.name || d.node_id));
    if (rows) for (const [, text, ok] of rows) row.append(element('span', ok ? 'status running' : 'dim', text));
    else row.append(missing('not reported by this PC yet'), missing('not reported by this PC yet'));
    backends.append(row);
  }
  page.append(box('backends on each PC', 'eef runs GGUF models with llama.cpp by default; Ollama is used only where it is installed and no GGUF is set up. Checked every 3 minutes.',
    [pcs.length ? backends : empty('No PC is online.')]));
  for (const group of groups) {
    const table = element('div', 'table models-table');
    const head = element('div', 'trow head');
    for (const h of ['model', 'state', 'backend', 'takes', 'size', 'video memory', 'load', 'try it']) head.append(element('span', '', h));
    table.append(head);
    for (const m of group.models) {
      const r = raw.find(x => x.node_id === group.node_id && x.model_id === m.id) ?? {};
      const row = element('div', 'trow');
      row.append(element('span', 'title mono', m.id), element('span', `status ${m.status}`, m.status), element('span', 'dim', m.backend),
        element('span', 'dim', `${m.inputs.join(' + ') || 'text'} → text`),
        r.size_bytes ? num(gb(r.size_bytes)) : missing('not reported'), r.vram_needed_mb ? num(`${(r.vram_needed_mb / 1024).toFixed(1)} GB`) : missing('not reported'),
        loadButton(group.node_id, m), element('code', 'try', `eef models run ${m.id} "hello"`));
      table.append(row);
    }
    const pc = deviceOf(group.node_id);
    page.append(box(group.name, `${group.models.length} model${group.models.length === 1 ? '' : 's'} · ${pc?.specs?.gpu_model || 'graphics not reported'} · ${pc?.telemetry?.ram_total_bytes ? `${gb(pc.telemetry.ram_total_bytes - pc.telemetry.ram_used_bytes)} memory free` : 'memory not reported'}`, [table]));
  }
  if (!groups.length) page.append(box('models', '', [empty('No PC advertises a model. Point each PC at GGUF files with eefn models; Ollama models are listed where Ollama runs.')]));
  page.append(box('running a model', 'Every run is an ordinary job graph you approve, so it shows in jobs and Stop works.', [
    line('one prompt', element('code', 'try', 'eef models run gemma4:latest "hello"')),
    line('time limit', 'up to 10 minutes with --timeout, loading included; each PC may set less'),
    line('live answer', 'the text is shown as it is written (next test build)'),
    line('load / unload', 'load or unload a model with its button (the PC must allow remote management)'),
    line('chat', 'lives in eve, built on this same API'),
  ]));
  return page;
}

function noticeForm() {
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
  return form;
}

function notificationsPage() {
  const page = element('div', 'page cols');
  const items = noticeLog(state.graphs, names());
  const log = element('div', 'table');
  const head = element('div', 'trow head notice-row');
  for (const h of ['notice', 'outcome', 'pc', 'when']) head.append(element('span', '', h));
  log.append(head);
  for (const item of items.slice(0, 40)) {
    const row = element('div', 'trow notice-row');
    row.append(element('span', 'title', item.title), element('span', `status ${item.status}`, item.status),
      element('span', 'dim', item.node), num(ago(item.ms, Date.now()) ?? ''));
    log.append(row);
  }
  const showing = (state.status?.world?.devices ?? []).filter(d => (d.capabilities ?? []).includes('notify.show'));
  page.append(
    box('send a test notice', 'It appears on that PC as the o-v-o overlay, without taking focus.', [noticeForm()]),
    box('how notices show', 'Each PC draws its own notices and keeps its own sound settings.', [
      line('renderer', 'eef overlay: the logo draws in, then the text appears below it'),
      line('can show them', showing.length ? showing.map(d => d.name).join(', ') : missing('no PC advertises notify.show')),
      line('sound & volume', 'set per PC under settings (0–200%); the person at that PC can always change it'),
      line('quiet hours', missing('planned: eef provides it, eve decides when')),
    ]),
    box('sent from this coordinator', `${items.length} notice${items.length === 1 ? '' : 's'}`, [items.length ? log : empty('Nothing sent yet. Use the form to send one.')], {className: 'wide'}));
  return page;
}

// Modules, like a mod manager: one table of every module with what runs
// where, tick changes into a queue, review the plan, then run it on each PC.
const moduleState = {tab: 'all', text: '', queue: [], pick: null, node: null};
function modulesPage() {
  const page = element('div', 'page mods');
  const devices = state.status?.world?.devices ?? [];
  const on = modulesOn(devices);
  const name = id => deviceOf(id)?.name ?? id;
  moduleState.node ??= devices.find(d => d.connected)?.node_id ?? null;
  const dashboards = (state.ui?.dashboards ?? []).map(d => ({id: d.id, name: d.id, kind: 'dashboard', description: d.description ?? '',
    version: d.version, requires: [], capabilities: [], permissions: [], platforms: ['any browser'], dashboard: true}));
  const rows = [...CATALOGUE.map(m => ({...m, version: null})), ...dashboards];
  const installed = m => m.dashboard || (on[m.id] ?? []).length > 0;
  const tabs = {all: () => true, installed, 'not installed': m => !installed(m), upgradable: () => false,
    incompatible: m => !m.platforms.some(p => p === 'any browser' || devices.some(d => d.specs?.platform === p))};
  const bar = element('div', 'filters');
  for (const key of Object.keys(tabs)) {
    const b = element('button', `chip${moduleState.tab === key ? ' on' : ''}`, `${key} ${rows.filter(tabs[key]).length}`);
    b.type = 'button';
    b.addEventListener('click', () => { moduleState.tab = key; render(true); });
    bar.append(b);
  }
  const find = element('input', 'filter-text');
  find.type = 'search'; find.placeholder = 'search modules'; find.value = moduleState.text;
  find.addEventListener('input', () => { moduleState.text = find.value; render(true); find.focus(); });
  const pcPick = element('select', 'pc-pick');
  for (const d of devices) { const o = element('option', '', `changes on ${d.name}`); o.value = d.node_id; o.selected = d.node_id === moduleState.node; pcPick.append(o); }
  pcPick.addEventListener('change', () => { moduleState.node = pcPick.value; render(true); });
  bar.append(pcPick, find);
  const table = element('div', 'table mods-table');
  const head = element('div', 'trow head');
  for (const h of ['', 'module', 'id', 'kind', 'version', 'size', 'runs on', 'on PCs', 'source']) head.append(element('span', '', h));
  table.append(head);
  const text = moduleState.text.toLowerCase();
  const shown = rows.filter(tabs[moduleState.tab]).filter(m => !text || `${m.id} ${m.name} ${m.description}`.toLowerCase().includes(text));
  // What the queue pulls in or takes away with it, shown on its own row.
  const plan = modulePlan(moduleState.queue, on);
  const along = Object.fromEntries(plan.steps.filter(s => s.why && s.node === moduleState.node).map(s => [s.id, s]));
  for (const m of shown) {
    const row = element('div', `trow${moduleState.pick === m.id ? ' picked' : ''}`);
    const tick = element('input');
    tick.type = 'checkbox';
    const here = (on[m.id] ?? []).includes(moduleState.node);
    const queued = moduleState.queue.find(q => q.id === m.id && q.node === moduleState.node);
    tick.checked = m.dashboard || (queued ? queued.action === 'enable' : here);
    tick.disabled = Boolean(m.dashboard) || !moduleState.node;
    tick.title = m.dashboard ? 'dashboards are changed with eef ui' : here ? 'untick to disable on this PC' : 'tick to enable on this PC';
    tick.addEventListener('click', e => e.stopPropagation());
    tick.addEventListener('change', () => {
      moduleState.queue = moduleState.queue.filter(q => !(q.id === m.id && q.node === moduleState.node));
      if (tick.checked !== here) moduleState.queue.push({id: m.id, node: moduleState.node, action: tick.checked ? 'enable' : 'disable'});
      render(true);
    });
    const pcs = m.dashboard ? [state.status?.coordinator?.pc ?? 'coordinator'] : (on[m.id] ?? []).map(name);
    row.append(tick, element('span', 'title', m.name), element('span', 'mono dim', m.id), element('span', 'dim', m.kind),
      m.version ? num(m.version) : element('span', 'dim', `bundled`), missing('–'), element('span', 'dim', m.platforms.join(', ')),
      pcs.length ? element('span', '', pcs.join(', ')) : element('span', 'v missing', 'none'),
      element('span', 'dim', m.dashboard ? 'dashboard module' : 'bundled with eef'));
    if (queued) row.classList.add(`queued-${queued.action}`);
    const comes = along[m.id];
    if (comes) {
      row.classList.add(`queued-${comes.action}`, 'along');
      tick.checked = comes.action === 'enable';
      tick.indeterminate = true;
      tick.disabled = true;
      const cause = comes.why.split(' ').pop();
      const note = element('span', `along-note ${comes.action}`);
      const link = element('a', '', cause);
      link.href = '#modules';
      link.addEventListener('click', e => { e.preventDefault(); e.stopPropagation(); moduleState.pick = cause; render(true); });
      note.append(element('i', '', comes.action === 'enable' ? '+' : '−'),
        `will be ${comes.action === 'enable' ? 'enabled' : 'disabled'} with `, link);
      row.children[1].append(note);
    }
    row.addEventListener('click', () => { moduleState.pick = moduleState.pick === m.id ? null : m.id; render(true); });
    table.append(row);
  }
  page.append(box('modules', 'Every module eef knows and where it runs. Tick or untick to queue a change on the PC chosen above; click a row for details.',
    [bar, shown.length ? table : empty('No module matches.'), element('p', 'dim small note',
      'No module index exists yet, so this lists the modules bundled with eef and the dashboards installed here. Where a module runs is read from what each PC advertises. Versions and sizes are not reported by eef nodes yet.')], {className: 'wide'}));
  // Details of the picked module.
  const m = rows.find(r => r.id === moduleState.pick);
  if (m) {
    page.append(box(m.name, m.description, [
      line('id', m.id), line('kind', m.kind), line('needs', m.requires.join(', ') || 'nothing'),
      line('needed by', CATALOGUE.filter(o => o.requires.includes(m.id)).map(o => o.id).join(', ') || 'nothing'),
      line('APIs it adds', m.capabilities.join(' · ') || (m.dashboard ? `the page /app/${m.id}/` : 'none of its own')),
      line('permissions', m.permissions.join(' · ') || 'none'),
      line('runs on', (on[m.id] ?? []).map(name).join(', ') || (m.dashboard ? 'this coordinator' : missing('no PC'))),
      line('changes', missing('no changelog published yet')),
    ], {className: 'detail'}));
  }
  // Review: the plan for the queue.
  const steps = element('ol', 'plan');
  for (const step of plan.steps) {
    const li = element('li', `plan-${step.action}`);
    li.append(element('span', 'title', `${name(step.node)}: ${step.action} ${step.id}`), step.why ? element('span', 'dim', step.why) : '',
      element('code', 'try', step.command));
    steps.append(li);
  }
  const clear = element('button', 'chip', 'clear queue');
  clear.type = 'button';
  clear.addEventListener('click', () => { moduleState.queue = []; render(true); });
  const copy = element('button', 'go', 'Copy commands');
  copy.type = 'button';
  copy.disabled = !plan.steps.length;
  copy.addEventListener('click', async () => {
    try { await navigator.clipboard.writeText(plan.steps.map(s => `# on ${name(s.node)}\n${s.command}`).join('\n')); toast('Copied. Run them on each PC.'); }
    catch { toast('Could not copy; select the commands instead.', 'bad'); }
  });
  page.append(box('review changes', 'The full plan before anything changes. Each PC changes its own modules: run the commands there, and they take effect at its next start.',
    plan.steps.length ? [steps,
      line('new permissions', plan.permissions.length ? plan.permissions.join(' · ') : 'none'),
      line('download', 'nothing: bundled modules are already on each PC'),
      ...plan.notes.map(n => line('note', n)), (() => { const a = element('div', 'box-actions'); a.append(clear, copy); return a; })()]
      : [empty('Nothing queued. Tick or untick a module above.'), ...plan.notes.map(n => line('note', n))], {className: 'review'}));
  return page;
}

function settingsPage() {
  const page = element('div', 'page cols');
  const c = state.status?.coordinator ?? {};
  const coord = coordinatorCard(state.status ?? {}, state.link, Date.now());
  const here = [...coord.rows.map(([label, v]) => line(label.toLowerCase(), v)), line('runtime', state.status?.runtime_id ?? '—')];
  page.append(box('this coordinator', 'Set on this PC.', here));
  const updates = element('div', 'facts');
  const grants = element('div', 'facts');
  updates.append(missing('reading…'));
  grants.append(missing('reading…'));
  get('/api/update/status').then(u => updates.replaceChildren(
    line('version', u.current_version ?? '–'), line('latest', u.latest_version ?? '–'), line('updates', u.enabled ? `on · ${u.policy ?? ''}` : 'off'),
    line('feed', u.feed_paused ? 'paused' : 'active'), line('last checked', ago(u.last_checked_ms, Date.now()) ?? '–'),
    line('test builds', u.prerelease_blocked ? 'not offered' : 'offered when you choose them'))).catch(() => updates.replaceChildren(missing('not available')));
  get('/api/commands/standing-grants').then(g => grants.replaceChildren(
    line('automatic grants', g.auto_grant?.enabled ? 'on' : 'off (default)'), line('safe classes', (g.auto_grant?.safe ?? []).join(', ').replaceAll('_', ' ') || '–'),
    line('never automatic', (g.never_automatic ?? []).slice(0, 3).join('; ') + ((g.never_automatic ?? []).length > 3 ? '…' : '')))).catch(() => grants.replaceChildren(missing('not available')));
  page.append(box('updates', 'Set on this PC with eef update.', [updates]), box('permissions', 'Set on this PC; eef nodes check every grant again themselves.', [grants]));
  page.append(box('job storage', 'How many finished jobs each eef node keeps, and how much space they may use. Applied when the coordinator restarts.', [jobStorageForm()]));
  const node = element('select');
  for (const d of (state.status?.world?.devices ?? []).filter(d => d.connected)) {
    const option = element('option', '', d.name || d.node_id);
    option.value = d.node_id;
    node.append(option);
  }
  const pick = element('label', '', 'pc');
  pick.append(node);
  const out = element('div', 'form');
  const load = async () => {
    out.replaceChildren(missing('reading…'));
    try {
      const reply = await post('/api/commands/node/notification-settings', {schema_version: 1, node_id: node.value, command: {show: {}}});
      const s = reply.data?.settings ?? reply.settings ?? {};
      const sound = element('input'); sound.type = 'checkbox'; sound.checked = s.sound_enabled !== false;
      const volume = element('input'); volume.type = 'range'; volume.min = 0; volume.max = 200; volume.step = 5; volume.value = s.sound_volume_percent ?? 100;
      const shown = num(`${volume.value}%`);
      volume.addEventListener('input', () => { shown.textContent = `${volume.value}%`; });
      const opacity = element('input'); opacity.type = 'range'; opacity.min = 0; opacity.max = 1; opacity.step = 0.02; opacity.value = s.box_opacity ?? 0.28;
      const anchor = element('select');
      for (const v of ['bottom-centre', 'centre', 'top-centre']) {
        const option = element('option', '', v.replace('-', ' ')); option.value = v; option.selected = s.anchor === v; anchor.append(option);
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
  page.append(box('notices on a PC', 'Set on that PC; changed from here only where it allows it.', [pick, out]));
  page.append(box('network sound', 'The default notice sound for every eef node.', [networkSoundForm()]));
  setTimeout(load, 0);
  return page;
}

// Each page: label, group, icon (monoline paths in a 24-unit box), builder.
const ICONS = {
  overview: ['M3 12h4l3-7 4 14 3-7h4'],
  network: ['M12 12m-3 0a3 3 0 1 0 6 0a3 3 0 1 0 -6 0', 'M5 5m-2 0a2 2 0 1 0 4 0a2 2 0 1 0 -4 0', 'M19 19m-2 0a2 2 0 1 0 4 0a2 2 0 1 0 -4 0', 'M19 5m-2 0a2 2 0 1 0 4 0a2 2 0 1 0 -4 0', 'M6.5 6.5L9.8 9.8M14.2 14.2L17.5 17.5M14.2 9.8L17.5 6.5'],
  nodes: ['M3 5h18v11H3z', 'M8 20h8M12 16v4'],
  chat: ['M4 5h16v11H9l-5 4z'],
  jobs: ['M4 6h10M4 12h16M4 18h7', 'M17 4l3 2-3 2'],
  models: ['M12 3l8 4.5v9L12 21l-8-4.5v-9z', 'M12 12l8-4.5M12 12v9M12 12L4 7.5'],
  notifications: ['M6 16V11a6 6 0 0 1 12 0v5l2 2H4z', 'M10 20a2 2 0 0 0 4 0'],
  modules: ['M4 4h7v7H4zM13 4h7v7h-7zM4 13h7v7H4z', 'M16.5 13v7M13 16.5h7'],
  settings: ['M12 12m-3 0a3 3 0 1 0 6 0a3 3 0 1 0 -6 0', 'M12 2v3M12 19v3M2 12h3M19 12h3M4.9 4.9l2.1 2.1M17 17l2.1 2.1M4.9 19.1L7 17M17 7l2.1-2.1'],
};
const PAGES = {
  overview: ['overview', 'your network', overviewPage], nodes: ['nodes', 'your network', nodesPage],
  network: ['network', 'your network', networkPage],
  jobs: ['jobs', 'work', jobsPage], models: ['models', 'work', modelsPage],
  chat: ['chat', 'work', chatPage],
  modules: ['modules', 'modules', modulesPage],
  notifications: ['notices', 'setup', notificationsPage], settings: ['settings', 'setup', settingsPage],
};
function icon(name) {
  const box = svg('svg', {viewBox: '0 0 24 24', class: 'icon', 'aria-hidden': 'true'});
  for (const d of ICONS[name]) box.append(svg('path', {d}));
  return box;
}

// ---- updating in place --------------------------------------------------
// A refresh builds the page again off-screen and then changes only what
// differs in the one on screen: text, attributes and new or removed rows.
// Elements stay where they are, so focus, the caret, a selection, scroll
// positions, open details and anything typed survive every refresh. Never
// touched: the focused field, a form being edited, a chart under the
// pointer, and a part filled in on its own (`data-async`). Charts and
// elements marked `data-replace` hold data in their handlers, so they are
// swapped whole when not in use.
const twins = new WeakMap();
const touched = new WeakSet();
addEventListener('input', event => touched.add(event.target), true);
addEventListener('change', event => touched.add(event.target), true);
// The element on screen that stands for `el` (built in a later refresh).
const live = el => twins.get(el) ?? el;
const keyOf = el => (el.nodeType === 1 ? el.dataset?.key || el.id || '' : '');
const sameKind = (a, b) => a.nodeType === b.nodeType && a.nodeName === b.nodeName && keyOf(a) === keyOf(b);
const FIELD = /^(INPUT|TEXTAREA|SELECT)$/;
// UI state that the person changed on screen and a rebuild does not know.
const KEPT_CLASSES = ['open', 'editing', 'gone', 'enter', 'selected-by-user'];
function inUse(el) {
  if (el === document.activeElement && FIELD.test(el.tagName)) return true;
  if (el.matches?.('form.editing, .ichart:hover')) return true;
  return false;
}
function syncAttributes(from, to) {
  for (const {name} of [...from.attributes]) {
    if (name === 'class' || (name === 'open' && from.tagName === 'DETAILS')) continue;
    if (!to.hasAttribute(name)) from.removeAttribute(name);
  }
  for (const {name, value} of [...to.attributes]) {
    if (name === 'class' || (name === 'open' && from.tagName === 'DETAILS')) continue;
    if (from.getAttribute(name) !== value) from.setAttribute(name, value);
  }
  const kept = KEPT_CLASSES.filter(c => from.classList.contains(c) && !to.classList.contains(c));
  const next = [to.getAttribute('class') ?? '', ...kept].join(' ').trim();
  if ((from.getAttribute('class') ?? '') !== next) {
    if (next) from.setAttribute('class', next); else from.removeAttribute('class');
  }
}
function morph(from, to) {
  if (from === to) return from;
  if (!sameKind(from, to)) { from.replaceWith(to); return to; }
  if (from.nodeType !== 1) { if (from.nodeValue !== to.nodeValue) from.nodeValue = to.nodeValue; return from; }
  if (inUse(from)) { twins.set(to, from); return from; }
  if (to.hasAttribute('data-replace') || to.classList.contains('ichart')) { from.replaceWith(to); return to; }
  twins.set(to, from);
  syncAttributes(from, to);
  if (!to.hasAttribute('data-async') || !from.hasChildNodes()) morphChildren(from, to);
  if (FIELD.test(from.tagName) && !touched.has(from)) {
    if (from.type === 'checkbox' || from.type === 'radio') from.checked = to.checked;
    else if (from.value !== to.value) from.value = to.value;
  }
  if ('disabled' in from && from.disabled !== to.disabled) from.disabled = to.disabled;
  if ('hidden' in from && from.hidden !== to.hidden) from.hidden = to.hidden;
  return from;
}
function morphChildren(from, to) {
  const olds = [...from.childNodes];
  const keyed = new Map(olds.filter(keyOf).map(n => [keyOf(n), n]));
  const used = new Set();
  const result = [];
  let cursor = 0;
  for (const fresh of [...to.childNodes]) {
    let match = null;
    const key = keyOf(fresh);
    if (key) {
      const candidate = keyed.get(key);
      if (candidate && !used.has(candidate) && candidate.nodeName === fresh.nodeName) match = candidate;
    } else {
      while (cursor < olds.length && (used.has(olds[cursor]) || keyOf(olds[cursor]))) cursor += 1;
      if (cursor < olds.length && sameKind(olds[cursor], fresh)) { match = olds[cursor]; cursor += 1; }
    }
    if (match) { used.add(match); result.push(morph(match, fresh)); } else result.push(fresh);
  }
  for (const old of olds) if (!used.has(old) && !result.includes(old)) old.remove();
  result.forEach((node, index) => {
    if (from.childNodes[index] !== node) from.insertBefore(node, from.childNodes[index] ?? null);
  });
}
// Fill a part of the page that loads on its own, in place.
function fill(el, ...children) {
  const target = live(el);
  const fresh = document.createElement(target.tagName);
  fresh.append(...children);
  morphChildren(target, fresh);
  return target;
}

// Pages with forms are built once (again when the first data arrives), so
// typing is never lost; the others follow every refresh.
const LIVE = new Set(['overview', 'network', 'nodes', 'jobs', 'models', 'chat', 'modules']);
let builtPage = null, builtWithData = false;
function render(force = true) {
  const page = state.page;
  for (const link of document.querySelectorAll('#nav a')) {
    const on = link.dataset.page === page;
    link.classList.toggle('on', on);
    if (on) link.setAttribute('aria-current', 'page'); else link.removeAttribute('aria-current');
  }
  $('role').textContent = NODE.on ? nodeRole() : state.status ? roleText(state.status) : 'connecting…';
  statusBar();
  $('page-title').textContent = PAGES[page][0];
  if (!force && builtPage === page && !LIVE.has(page) && builtWithData) { renderPanel(); return; }
  builtWithData = Boolean(state.status);
  const view = PAGES[page][2]();
  const current = $('view').firstChild;
  if (builtPage !== page || !current) {
    view.classList.add('enter');
    $('view').replaceChildren(view);
  } else if (current !== view) {
    // The same page again: only what changed is updated.
    morph(current, view);
  }
  builtPage = page;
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
// The coordinator's event stream, read from where the last read ended.
async function readEvents() {
  try {
    if (state.eventSeq === null) {
      const head = await get('/api/events?limit=1');
      state.eventSeq = Math.max(0, (head.latest_seq ?? 0) - 80);
    }
    const page = await get(`/api/events?after_seq=${state.eventSeq}&limit=80`);
    const names_ = names();
    for (const event of page.events ?? []) {
      const line_ = eventLine(event, names_);
      if (line_) state.feed.push(line_);
    }
    state.eventSeq = page.next_after ?? state.eventSeq;
    state.feed.sort((x, y) => x[0] - y[0]);
    if (state.feed.length > 200) state.feed.splice(0, state.feed.length - 200);
  } catch { /* the feed waits for the next read */ }
}

// Force reload, like Ctrl+F5: drop any service worker and Cache Storage,
// download every file of this module again past the browser cache, then
// open the page at a fresh address so nothing in memory survives. Only the
// 10-minute chart history (kept in this browser) stays. The logo intro
// plays again, as in a new window; moving between pages never replays it.
async function fullReload() {
  document.body.classList.add('reloading');
  saveHistory();
  try { sessionStorage.removeItem(INTRO_KEY); } catch { /* the intro plays anyway */ }
  try {
    for (const worker of await navigator.serviceWorker?.getRegistrations?.() ?? []) await worker.unregister();
    if (globalThis.caches) for (const key of await caches.keys()) await caches.delete(key);
  } catch { /* nothing cached that way */ }
  await Promise.allSettled(['app.js', 'app.css', './'].map(file => fetch(file, {cache: 'reload'})));
  location.replace(`${location.pathname}?r=${Date.now()}${location.hash}`);
}
function statusBar() {
  if (NODE.on) {
    $('sb-coordinator').textContent = NODE.status ? `${NODE.status.name || 'this PC'} · ${connectionWords(NODE.status)[0]}` : 'connecting…';
    $('sb-version').textContent = NODE.status?.version ? `eefn ${NODE.status.version}` : '';
    $('sb-clock').textContent = new Date().toLocaleTimeString();
    return;
  }
  const c = state.status?.coordinator ?? {};
  $('sb-coordinator').textContent = state.status ? `${c.pc ?? 'coordinator'} · ${c.state ?? '?'}` : 'connecting…';
  $('sb-version').textContent = state.status?.version ? `eef ${state.status.version}` : '';
  $('sb-clock').textContent = new Date().toLocaleTimeString();
}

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
    if (graphs) {
      if (state.graphsRead) state.feed.push(...graphChanges(state.graphs, graphs.graphs ?? [], Date.now()));
      state.graphs = graphs.graphs ?? [];
      state.graphsRead = true;
    }
    await readEvents();
    rememberLinks(state.history, trust, Date.now());
    if (ui) { state.ui = ui; moduleLinks(); }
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
  if (document.visibilityState === 'visible') (NODE.on ? nodeRefresh() : refresh()).finally(() => { timer = setTimeout(schedule, REFRESH_MS); });
}

// Other installed dashboard modules add themselves to the sidebar, under
// modules. Nothing about any one module is built in here.
function moduleLinks() {
  const box = $('nav-modules');
  if (!box) return;
  const others = (state.ui?.dashboards ?? []).filter(d => d.id !== state.ui.active);
  box.replaceChildren(...others.map(d => {
    const a = element('a', 'external');
    a.href = `/app/${encodeURIComponent(d.id)}/`;
    a.title = d.description ?? '';
    a.append(icon('modules'), element('span', '', d.id), element('kbd', '', '↗'));
    return a;
  }));
}
// ---- this PC's eef node ------------------------------------------------
// The same dashboard, served by the eef node on this PC (eefn, port 51336),
// shows this PC's own pages: its connection, models, permissions, requests
// from other PCs, jobs and settings. It talks only to that eef node's local
// API. Settings are edited in a working copy and saved together.
const NODE = {on: false, status: null, config: null, saved: null, models: null, modules: null, offers: null,
  llama: null, remote: null, chat: null, jobs: null, job: null, jobId: null, startup: null, reply: '',
  asking: null, update: '', found: null, modelSearch: '', pending: false};
async function local(path, method = 'GET', body) {
  const response = await fetch(path, {method, headers: {'Content-Type': 'application/json', Accept: 'application/json'},
    body: body === undefined ? undefined : JSON.stringify(body)});
  let reply;
  try { reply = await response.json(); } catch { throw new Error('The eef node is restarting or not reachable; this page reconnects by itself.'); }
  if (!response.ok) throw new Error(reply.error || `${path} answered ${response.status}`);
  return reply;
}
async function isNodeApp() {
  try { return (await local('/api/ui')).role === 'device'; } catch { return false; }
}
const pathGet = (object, path) => path.split('.').reduce((v, k) => v?.[k], object);
function pathSet(object, path, v) {
  const keys = path.split('.');
  let item = object;
  for (const key of keys.slice(0, -1)) item = item[key] ??= {};
  item[keys.at(-1)] = v;
}
const nodeDirty = () => NODE.config !== null && JSON.stringify(NODE.config) !== JSON.stringify(NODE.saved);
function nodeEdit(path, v) { pathSet(NODE.config, path, v); saveBar(); }
// Rebuild the page from the working copy (after load, discard or a list edit).
function rebuild() { builtPage = null; render(); }
const attempt = fn => async event => {
  event?.preventDefault?.();
  try { await fn(event); } catch (error) { toast(error.message, 'bad'); }
};
function button(text, action, className = 'chip') {
  const b = element('button', className, text);
  b.type = 'button';
  b.addEventListener('click', attempt(async () => { b.disabled = true; try { await action(); } finally { b.disabled = false; } }));
  return b;
}
function saveBar() {
  let bar = $('node-save');
  if (!bar) {
    bar = element('div', 'save-bar');
    bar.id = 'node-save';
    bar.append(element('span', '', 'unsaved changes on this PC'),
      button('discard', async () => { NODE.config = structuredClone(NODE.saved); saveBar(); rebuild(); }),
      button('save', () => nodeSave(false), 'chip on'), button('save and restart', () => nodeSave(true), 'chip on'));
    document.body.append(bar);
  }
  bar.hidden = !nodeDirty();
}
async function nodeLoadConfig() {
  const reply = await local('/api/config');
  NODE.config = reply.config;
  NODE.saved = structuredClone(reply.config);
  saveBar();
}
async function nodeSave(restart) {
  await local('/api/config', 'PUT', {config: NODE.config});
  NODE.saved = structuredClone(NODE.config);
  NODE.pending = true;
  saveBar();
  toast('Saved. A restart applies it.');
  if (restart) await nodeRestart();
  render();
}
async function nodeRestart() {
  if (nodeDirty()) throw new Error('Save or discard your changes before restarting.');
  await local('/api/restart', 'POST', {});
  NODE.pending = false;
  toast('Restarting this eef node; it reconnects by itself.');
}
function field(label, control, help) {
  const box = element('label', 'field');
  box.append(element('span', 'k', label), control);
  if (help) box.append(element('small', 'dim', help));
  return box;
}
function cfgText(label, path, {placeholder = '', area = false, max = 200, help = '', type = 'text'} = {}) {
  const input = element('input');
  input.type = type;
  input.placeholder = placeholder;
  input.maxLength = max;
  const v = pathGet(NODE.config, path);
  input.value = area ? (Array.isArray(v) ? v.join(' / ') : '') : (v ?? '');
  input.addEventListener('input', () => nodeEdit(path, area ? input.value.split('/').map(s => s.trim()).filter(Boolean) : input.value));
  return field(label, input, help);
}
function cfgSelect(label, path, options, help) {
  const select = element('select');
  for (const [v, text] of options) { const o = element('option', '', text); o.value = v; select.append(o); }
  select.value = pathGet(NODE.config, path) ?? options[0][0];
  select.addEventListener('change', () => nodeEdit(path, select.value));
  return field(label, select, help);
}
// A permission switch; some also hold a full grant of their feature.
const FEATURE_GRANTS = {'filesystem.read': 'filesystem.read', 'filesystem.write': 'filesystem.write', 'process.enabled': 'process.exec',
  'applications.enabled': 'application.control', 'http.enabled': 'http.request', 'wake_on_lan.enabled': 'network.wol'};
function cfgSwitch(label, path, help, risk = false) {
  const row = element('label', 'switch');
  const tick = element('input');
  tick.type = 'checkbox';
  tick.checked = pathGet(NODE.config, path) === true;
  const grant = FEATURE_GRANTS[path.replace(/^permissions\./, '')];
  tick.addEventListener('change', () => {
    nodeEdit(path, tick.checked);
    if (grant) {
      const grants = new Set(pathGet(NODE.config, 'permissions.full_access') ?? []);
      if (tick.checked) grants.add(grant); else grants.delete(grant);
      nodeEdit('permissions.full_access', [...grants]);
    }
  });
  const words = element('span');
  words.append(element('b', '', label), element('small', risk ? 'risk' : 'dim', help));
  row.append(tick, words);
  return row;
}
const CONNECTION = {
  paused: ['connection stopped', 'This eef node is not connecting. Resume when you are ready; models and settings are kept.'],
  checking: ['checking', 'Checking that the coordinator is reachable before connecting.'],
  connected: ['connected', 'Connected to the coordinator; this PC offers what you allowed.'],
  connecting: ['connecting', 'Signing in to the coordinator.'],
  retrying: ['reconnecting', 'The coordinator is not reachable; retrying in the background.'],
  disconnected: ['disconnected', 'The connection was lost. Retry, or choose another coordinator on the network page.'],
  waiting: ['waiting for a coordinator', 'Start eef on this PC, or add a connection code from another PC on the network page.'],
  starting: ['starting', 'Preparing this eef node.'],
  error: ['needs attention', 'Something could not start. The details are on the network page.'],
};
const connectionWords = s => CONNECTION[s?.connection?.state] ?? ['not reachable', 'This eef node is not answering. It may be restarting.'];
function nodeRole() {
  const s = NODE.status;
  return s ? `This PC's eef node${s.name ? ` (${s.name})` : ''} · ${connectionWords(s)[0]} · eefn ${s.version ?? '?'}` : 'connecting…';
}
function capabilityName(id) {
  return ({'llm.infer': 'text AI', 'vlm.analyze': 'image understanding', 'system.info': 'PC information', 'filesystem': 'files',
    'process.exec': 'programs', 'application.control': 'apps', 'http.request': 'web access', 'stt.transcribe': 'speech recognition',
    'network.wol': 'waking PCs', 'audio.capture': 'microphone', 'audio.play': 'speakers', 'tts.speak': 'voice',
    'camera.capture': 'camera', 'screen.capture': 'screen', 'input.control': 'mouse and keyboard'})[id] ?? id;
}
function banners() {
  const out = [];
  if (NODE.pending || NODE.status?.pending_restart) {
    out.push(box('restart needed', 'Saved changes apply after a restart of this eef node.', [], {className: 'wide note-box',
      actions: [button('restart now', nodeRestart, 'chip on')]}));
  }
  if (NODE.status?.proposal_pending) {
    out.push(box('the coordinator asks to change settings here', 'Review them before anything changes.', [], {className: 'wide note-box',
      actions: [button('review', async () => {
        if (nodeDirty() && !confirm('Replace your unsaved changes with the proposed settings?')) return;
        NODE.config = (await local('/api/proposal')).config;
        saveBar();
        location.hash = '#permissions';
        rebuild();
        toast('Review the proposed settings; save only if you agree.');
      }, 'chip on'), button('reject', async () => { await local('/api/proposal', 'DELETE'); toast('Rejected.'); })]}));
  }
  const job = NODE.status?.download ?? NODE.models?.download;
  if (job && job.state && job.state !== 'idle') {
    const known = Number.isFinite(job.completed) && Number.isFinite(job.total) && job.total > 0;
    const text = job.state === 'downloading'
      ? `${job.phase ?? 'downloading'}${known ? ` · ${gb(job.completed)} of ${gb(job.total)}` : ''}`
      : job.error ?? job.message ?? job.state;
    const bar = element('progress');
    bar.max = 100;
    if (known) bar.value = Math.min(100, Math.round(100 * job.completed / job.total));
    out.push(box(`model download: ${job.name ?? job.model_id ?? 'model'}`, text, job.state === 'downloading' ? [bar] : [],
      {className: 'wide', actions: job.state === 'downloading' && !job.cancel_requested
        ? [button('cancel', () => local('/api/models/cancel', 'POST', {id: job.id}))] : []}));
  }
  return out;
}

function pcPage() {
  const s = NODE.status ?? {};
  const page = element('div', 'page cols');
  page.append(...banners());
  const [title, help] = connectionWords(s);
  const hw = s.hardware ?? {};
  const on = Object.values(s.permissions ?? {}).flatMap(v => Object.values(v ?? {})).filter(v => v === true).length;
  const paused = s.connection?.state === 'paused';
  page.append(box(title, help, [
    line('name', s.name || 'not named'),
    line('coordinator', s.coordinator_name || pathGet(NODE.config, 'coordinator_name') || 'not chosen'),
    line('processor', hw.cpu_name || missing()),
    line('memory', hw.ram_mb ? gb(hw.ram_mb * 1048576) : missing()),
    line('graphics', hw.gpu_model || missing()),
    line('permissions on', String(on)),
    line('models offered', String(s.models?.length ?? 0)),
    line('last request', s.last_activity ? capabilityName(s.last_activity) : 'none yet'),
  ], {actions: [button(paused ? 'resume connection' : 'stop connection', async () => {
    await local('/api/network/pause', 'POST', {paused: !paused});
    await nodeLoadConfig();
  }), button('restart', nodeRestart)]}));
  // Ask the network through this eef node.
  const form = element('form', 'form chat-form');
  const text = element('textarea');
  text.rows = 2;
  text.placeholder = 'ask your network';
  text.addEventListener('input', () => form.classList.toggle('editing', text.value !== ''));
  const ask = element('button', 'chip on', NODE.asking ? 'waiting…' : 'send');
  ask.type = 'submit';
  ask.disabled = Boolean(NODE.asking);
  const stop = button('stop waiting', async () => NODE.asking?.abort());
  stop.hidden = !NODE.asking;
  form.append(text, ask, stop);
  form.addEventListener('submit', attempt(async () => {
    if (!text.value.trim() || NODE.asking) return;
    if (NODE.status?.connection?.state !== 'connected') throw new Error('Connect this eef node first.');
    const controller = new AbortController();
    NODE.asking = controller;
    NODE.reply = 'waiting for your network…';
    render();
    try {
      const response = await fetch('/api/chat', {method: 'POST', headers: {'Content-Type': 'application/json'},
        body: JSON.stringify({message: text.value}), signal: controller.signal});
      const reply = await response.json();
      if (!response.ok) throw new Error(reply.error || 'The request failed.');
      NODE.reply = reply.reply || 'Done.';
      text.value = '';
      form.classList.remove('editing');
    } catch (error) {
      NODE.reply = controller.signal.aborted ? 'Stopped waiting. Work may still run on the network; nothing was sent again.' : error.message;
    } finally { NODE.asking = null; render(); }
  }));
  const reply = element('p', 'note', NODE.reply);
  page.append(box('ask your network', 'This eef node sends it to the coordinator and shows the answer here.', [form, reply]));
  return page;
}

function nodeChatPage() {
  const c = NODE.chat;
  const page = element('div', 'page');
  const log = element('div', 'chat-log');
  log.id = 'chat-log';
  for (const m of (c?.messages ?? []).slice(-200)) {
    const row = element('div', `chat-row${m.to ? ' direct' : ''}`);
    row.dataset.key = `${m.at_ms}:${m.from ?? m.from_name}`;
    const to = m.to ? ` → ${m.to === c.node_id ? 'you' : m.to}` : '';
    row.append(element('span', 'dim', new Date(m.at_ms).toLocaleTimeString()), element('span', 'title', `${m.from_name}${to}`),
      element('span', 'chat-text', m.text));
    log.append(row);
  }
  if (!log.hasChildNodes()) log.append(empty(c ? 'No messages yet.' : 'reading…'));
  const form = element('form', 'form chat-form');
  const text = element('textarea');
  text.rows = 2;
  text.maxLength = 4096;
  text.placeholder = 'message';
  const to = element('input');
  to.placeholder = 'to one eef node (optional)';
  to.maxLength = 128;
  text.addEventListener('input', () => form.classList.toggle('editing', text.value !== ''));
  const sendIt = element('button', 'chip on', 'send');
  sendIt.type = 'submit';
  sendIt.disabled = c ? !c.enabled : true;
  form.append(text, to, sendIt);
  form.addEventListener('submit', attempt(async () => {
    if (!text.value.trim()) return;
    const target = to.value.trim();
    await local('/api/v1/chat', 'POST', target ? {text: text.value, to: target} : {text: text.value});
    text.value = '';
    form.classList.remove('editing');
    NODE.chat = await local('/api/v1/chat');
    render();
  }));
  text.addEventListener('keydown', event => { if (event.key === 'Enter' && !event.shiftKey) { event.preventDefault(); form.requestSubmit(); } });
  page.append(box('chat', c && !c.enabled ? 'Chat is off on this PC. Turn it on with: eefn modules enable eef.chat'
    : 'With the people at the other PCs of your network. New messages also show as notices.', [log, form]));
  queueMicrotask(() => { const shown = live(log); if (!chatSeen.has(shown) || shown.scrollHeight - shown.scrollTop - shown.clientHeight < 60) shown.scrollTop = shown.scrollHeight; chatSeen.add(shown); });
  return page;
}

function nodeModelsPage() {
  const m = NODE.models;
  const page = element('div', 'page cols');
  page.append(...banners());
  if (!m || !NODE.config) { page.append(box('models', 'reading…')); return page; }
  const ollama = m.backend === 'ollama';
  const path = ollama ? 'models.ollama.selected' : 'models.llamacpp.slots';
  const selected = pathGet(NODE.config, path) ?? [];
  const installed = ollama ? (m.ollama_models ?? []).map(x => ({id: x.name, name: x.name, size: x.size, source: 'Ollama'}))
    : [...(m.installed ?? []), ...selected.filter(s => !(m.installed ?? []).some(x => x.id === s.model_id))
      .map(s => ({id: s.model_id, name: s.model_id, path: s.model_path, source: 'your model file'}))];
  const list = element('div', 'table');
  for (const model of installed) {
    const chosen = selected.some(s => s.model_id === model.id);
    const row = element('div', 'trow');
    row.dataset.key = model.id;
    row.append(element('span', 'title', model.name ?? model.id),
      element('span', 'dim', `${model.source ?? 'local file'}${model.size || model.bytes ? ` · ${gb(model.size || model.bytes)}` : ''}`),
      element('span', `status${chosen ? ' ok' : ''}`, model.available === false ? 'file missing' : chosen ? 'offered' : 'not offered'),
      chosen ? button('stop offering', async () => { nodeEdit(path, selected.filter(s => s.model_id !== model.id)); render(); })
        : button('offer it', async () => {
          if (ollama) {
            const details = await local('/api/models/inspect', 'POST', {id: model.id});
            if (details.capabilities_known && !details.modality) throw new Error('This model reports no text or image generation.');
            nodeEdit(path, [...selected, {model_id: model.id, modality: details.modality ?? 'text'}]);
          } else selectFile(model.id, model.path);
          toast('Chosen. Save and restart to offer it.');
          render();
        }));
    list.append(row);
  }
  page.append(box('models on this PC', ollama ? 'From the Ollama service on this PC.' : 'Run by the bundled llama.cpp.',
    [installed.length ? list : empty('No models yet. Install one below or add your own file.'),
      element('p', 'dim', m.storage ? `${m.storage.free_bytes != null ? `${gb(m.storage.free_bytes)} free. ` : ''}${m.storage.message ?? ''}` : '')],
    {actions: [button('check again', nodeLoadModels)]}));
  // Catalogue: nothing downloads until Install.
  const search = element('input');
  search.type = 'search';
  search.placeholder = 'find a model';
  search.value = NODE.modelSearch;
  search.addEventListener('input', () => { NODE.modelSearch = search.value; render(); });
  const catalogue = element('div', 'table');
  const ram = Number(NODE.status?.hardware?.ram_mb ?? 0) / 1024;
  for (const c of (m.catalog ?? []).filter(c => `${c.name} ${c.description}`.toLowerCase().includes(NODE.modelSearch.toLowerCase()))) {
    const row = element('div', 'trow');
    row.dataset.key = c.id;
    row.append(element('span', 'title', c.name), element('span', 'dim', `${c.description} · ${gb(c.bytes)} · about ${c.recommended_ram_gb ?? '?'} GB RAM${ram && ram < c.recommended_ram_gb ? ' (more than this PC has)' : ''}`),
      button('install', async () => { await local('/api/models/install', 'POST', {id: c.id}); toast('Downloading. It is not offered until you choose it.'); await nodeLoadModels(); }));
    catalogue.append(row);
  }
  page.append(box('get a model', 'Downloads start only when you choose Install.', [search, catalogue]));
  // Your own models.
  const own = element('div', 'form');
  const inputs = {};
  for (const [key, label, placeholder] of [['ggufId', 'name', 'my-model'], ['ggufUrl', 'https address of the .gguf', 'https:…/model.gguf'],
    ['ggufSha', 'SHA-256', '64 hex characters'], ['ggufBytes', 'size in bytes', '']]) {
    inputs[key] = element('input');
    inputs[key].placeholder = placeholder;
    own.append(field(label, inputs[key]));
  }
  own.append(button('add to the list', async () => {
    await local('/api/models/custom', 'POST', {id: inputs.ggufId.value.trim(), name: inputs.ggufId.value.trim(), url: inputs.ggufUrl.value.trim(),
      sha256: inputs.ggufSha.value.trim().toLowerCase(), bytes: Number(inputs.ggufBytes.value)});
    toast('Added. Install it from the list when you want it.');
    await nodeLoadModels();
  }));
  const file = element('input');
  file.placeholder = 'a .gguf file on this PC';
  const fileName = element('input');
  fileName.placeholder = 'name for it';
  own.append(element('h3', '', 'a model file on this PC'), field('file', file), button('choose file…', async () => { file.value = (await local('/api/pick', 'POST', {kind: 'model'})).path ?? ''; }),
    field('name', fileName), button('use this file', async () => { selectFile(fileName.value, file.value); toast('Chosen. Save and restart to offer it.'); render(); }));
  const ollamaName = element('input');
  ollamaName.placeholder = 'name from the Ollama library';
  own.append(element('h3', '', 'from Ollama'), field('model', ollamaName),
    button('download', async () => { await local('/api/models/install', 'POST', {id: ollamaName.value.trim()}); await nodeLoadModels(); }));
  page.append(box('your own models', 'eef checks the size and SHA-256 you give before using a download.', [
    cfgSelect('model runtime', 'models.provider', [['auto', 'automatic: llama.cpp, or Ollama when it is running'], ['llamacpp', 'llama.cpp (GGUF files)'], ['ollama', 'Ollama on this PC']]),
    own]));
  // Runtime builds and modules.
  const mods = element('div', 'table');
  const offered = new Map((NODE.offers ?? []).filter(o => o.get).map(o => [o.entry.id, o.entry]));
  for (const mod of NODE.modules ?? []) {
    const row = element('div', 'trow');
    row.dataset.key = mod.id;
    const tick = element('input');
    tick.type = 'checkbox';
    tick.checked = mod.enabled;
    tick.addEventListener('change', attempt(async () => {
      await local('/api/commands/modules', 'POST', tick.checked ? {enable: {id: mod.id}} : {disable: {id: mod.id}});
      toast('Saved. Modules change from the next restart.');
      await nodeLoadModules();
    }));
    row.append(tick, element('span', 'title', mod.id), element('span', 'dim', `${mod.description ?? ''}${mod.installed ? '' : ' · not installed'}`),
      !mod.installed && offered.has(mod.id) ? button(`get (${gb(offered.get(mod.id).size_bytes)})`, () => getModule(mod.id)) : element('span'));
    mods.append(row);
  }
  const l = NODE.llama;
  const suggestion = l ? `In use: ${l.in_use || 'the bundled CPU build'}. Suggested here: ${l.suggested?.length ? l.suggested.join(' + ') : 'the bundled CPU build'}${l.why ? ` (${l.why})` : ''}.` : 'checking this PC’s graphics card…';
  const gets = (l?.suggested ?? []).filter(id => !(NODE.modules ?? []).some(x => x.id === id && x.installed))
    .map(id => offered.has(id) ? button(`get ${id} (${gb(offered.get(id).size_bytes)})`, () => getModule(id), 'chip on') : element('span', 'dim', `${id} is not in your module indexes`));
  page.append(box('model runtime on this PC', 'Graphics-card builds are optional modules; nothing downloads until you choose Get. Used from the next restart.',
    [element('p', '', suggestion), ...gets, element('h3', '', 'modules'), mods]));
  return page;
}
async function getModule(id) {
  toast(`Downloading ${id}…`);
  await local('/api/commands/modules', 'POST', {get: {id}});
  toast('Installed. It is used from the next restart.');
  await nodeLoadModules();
}
function selectFile(name, file) {
  if (!String(name ?? '').trim() || !String(file ?? '').trim()) throw new Error('Choose a model file and give it a name.');
  const slots = pathGet(NODE.config, 'models.llamacpp.slots') ?? [];
  if (slots.some(s => s.model_id === name)) throw new Error('That model is already chosen.');
  let port = 8082;
  while (slots.some(s => s.port === port)) port += 1;
  nodeEdit('models.provider', 'llamacpp');
  nodeEdit('models.llamacpp.slots', [...slots, {model_id: name, model_path: file, port, context: 2048, gpu_layers: 0}]);
}
async function nodeLoadModels() { NODE.models = await local('/api/models'); render(); }
async function nodeLoadModules() {
  const [mods, offers, llama] = await Promise.all([local('/api/commands/modules', 'POST', {list: {}}),
    local('/api/commands/modules', 'POST', {available: {}}).catch(() => ({modules: []})),
    local('/api/commands/modules', 'POST', {suggest_llama: {}}).catch(() => null)]);
  NODE.modules = mods.modules ?? [];
  NODE.offers = offers.modules ?? [];
  NODE.llama = llama;
  render();
}

const PERMISSION_GROUPS = [
  ['files and apps', [['filesystem.read', 'read files', 'Any file this Windows account can read.'],
    ['filesystem.write', 'change files', 'Create or change files this account can write.', true],
    ['process.enabled', 'run programs', 'Programs and commands with this account’s access.', true],
    ['applications.enabled', 'control apps', 'List, start and close apps.', true]]],
  ['network', [['http.enabled', 'websites and APIs', 'HTTP requests to internet and local services.', true],
    ['wake_on_lan.enabled', 'wake other PCs', 'Send Wake-on-LAN signals.']]],
  ['sound', [['media.microphone', 'microphone', 'Record audio when asked.', true], ['media.audio_output', 'speakers', 'Play audio here.'],
    ['media.tts', 'voice', 'Read text aloud with the system voice.'], ['stt.enabled', 'speech recognition', 'Send audio to the speech service you choose.', true]]],
  ['camera and screen', [['media.camera', 'camera', 'Take pictures with this PC’s camera.', true], ['media.screen_capture', 'screen', 'Capture what is on screen.', true]]],
  ['mouse and keyboard', [['media.input_control', 'mouse and keyboard', 'Click and type on this PC. Other PCs also need the person here to accept a session, unless set to Always on the requests page.', true]]],
  ['updates', [['remote_updates', 'remote updates', 'Let eef install updates from your update feed.', true]]],
];
function permissionsPage() {
  const page = element('div', 'page cols');
  page.append(...banners());
  if (!NODE.config) { page.append(box('permissions', 'reading…')); return page; }
  const hw = NODE.status?.hardware ?? {};
  page.append(box('what this PC may do for eef', 'Each switch allows its feature with your Windows account’s access, never administrator rights. Changes apply after saving and a restart.', [
    element('p', 'dim', hw.inventory_available ? `Found here: ${(hw.devices ?? []).map(d => d.Name).join(' · ') || 'no camera, microphone or screen reported'}.` : 'This PC did not report its cameras and microphones.')], {className: 'wide'}));
  for (const [name, switches] of PERMISSION_GROUPS) {
    page.append(box(name, '', switches.map(([key, label, help, risk]) => cfgSwitch(label, `permissions.${key}`, help, risk))));
  }
  page.append(box('speech service', 'Used by speech recognition.', [
    cfgText('address', 'permissions.stt.endpoint', {placeholder: 'from your speech service'}), cfgText('model', 'permissions.stt.model')]));
  return page;
}

function nodeNetworkPage() {
  const s = NODE.status ?? {};
  const page = element('div', 'page cols');
  page.append(...banners());
  const [title, help] = connectionWords(s);
  const paused = s.connection?.state === 'paused';
  const details = element('details');
  details.append(element('summary', '', 'connection details'), element('pre', 'dim', JSON.stringify(s.connection ?? {}, null, 2)));
  page.append(box(title, help, [details], {actions: [
    button(paused ? 'resume' : 'stop connection', async () => {
      if (nodeDirty()) throw new Error('Save or discard your changes first.');
      await local('/api/network/pause', 'POST', {paused: !paused});
      await nodeLoadConfig();
    }),
    button('connect to eef on this PC', async () => {
      if (nodeDirty() && !confirm('Discard unsaved changes?')) return;
      await local('/api/network/local', 'POST', {});
      await nodeLoadConfig();
      toast('Looking for eef on this PC.');
    })]}));
  const code = element('textarea');
  code.rows = 3;
  code.spellcheck = false;
  code.placeholder = 'connection code from the other PC';
  page.append(box('connect to another PC', 'On the coordinator’s PC run eef invite and paste the code here. Keep it private.', [code,
    button('save connection', async () => {
      let v;
      try { v = JSON.parse(new TextDecoder().decode(Uint8Array.from(atob(code.value.trim()), c => c.charCodeAt(0)))); } catch { throw new Error('This connection code is not valid. Copy it again.'); }
      if (typeof v.address !== 'string' || typeof v.psk !== 'string' || v.psk.length < 12) throw new Error('This connection code is incomplete.');
      Object.assign(NODE.config, {endpoints: [{address: v.address, priority: 100}], psk: v.psk, coordinator_name: v.name || 'eef', auto_local: false, local_pairing: false});
      code.value = '';
      await nodeSave(true);
    }, 'chip on')]));
  if (!NODE.config) return page;
  const endpoints = NODE.config.endpoints ?? [];
  const rows = endpoints.map((e, i) => {
    const row = element('div', 'trow');
    const address = element('input');
    address.value = typeof e === 'string' ? e : e.address;
    const priority = element('input');
    priority.type = 'number';
    priority.value = e.priority ?? 0;
    const change = () => {
      NODE.config.endpoints[i] = {address: address.value, priority: Number(priority.value)};
      NODE.config.auto_local = false;
      NODE.config.local_pairing = false;
      saveBar();
    };
    address.addEventListener('input', change);
    priority.addEventListener('input', change);
    row.append(field('address', address), field('priority', priority), button('remove', async () => { NODE.config.endpoints.splice(i, 1); saveBar(); rebuild(); }));
    return row;
  });
  const found = element('div');
  for (const f of NODE.found ?? []) {
    const address = `${f.address.replace(/:\d+$/, '')}:${f.node_port}`;
    found.append(line(f.name, address), button('add this address', async () => {
      NODE.config.endpoints ??= [];
      if (!NODE.config.endpoints.some(e => (typeof e === 'string' ? e : e.address) === address)) NODE.config.endpoints.push({address, priority: 0});
      saveBar();
      rebuild();
    }));
  }
  if (NODE.found && !NODE.found.length) found.append(empty('No coordinator answered. Discovery is off unless its owner turned it on.'));
  const key = element('input');
  key.type = 'password';
  key.autocomplete = 'off';
  key.value = NODE.config.psk ?? '';
  key.addEventListener('input', () => nodeEdit('psk', key.value));
  page.append(box('saved coordinators', 'Higher priority is tried first when reconnecting.', [...rows,
    button('add an address', async () => { NODE.config.endpoints ??= []; NODE.config.endpoints.push({address: '', priority: 0}); saveBar(); rebuild(); }),
    element('h3', '', 'on this network'), element('p', 'dim', 'Only a coordinator whose owner turned discovery on answers; finding one grants nothing.'),
    button('look on this network', async () => { NODE.found = (await local('/api/v1/discover')).found ?? []; rebuild(); }), found,
    field('network key', key)]));
  return page;
}

function requestsPage() {
  const r = NODE.remote;
  const page = element('div', 'page cols');
  if (!r) { page.append(box('requests from other PCs', 'reading…')); return page; }
  const mode = element('select');
  for (const [v, text] of [['disabled', 'never: refuse them'], ['prompt', 'ask me here first'], ['always', 'always: apply them and list them here']]) {
    const o = element('option', '', text); o.value = v; mode.append(o);
  }
  mode.value = r.mode;
  mode.addEventListener('change', attempt(async () => { NODE.remote = await local('/api/v1/settings/remote', 'PUT', {mode: mode.value}); toast('Saved.'); render(); }));
  const disruptive = element('select');
  for (const [v, text] of [['prompt', 'ask me here first'], ['always', 'always: do it and list it here'], ['disabled', 'never']]) {
    const o = element('option', '', text); o.value = v; disruptive.append(o);
  }
  disruptive.value = r.disruptive_mode || 'prompt';
  disruptive.addEventListener('change', attempt(async () => { NODE.remote = await local('/api/v1/settings/remote', 'PUT', {disruptive: disruptive.value}); toast('Saved.'); render(); }));
  const session = r.input_control_until_ms ? [line('mouse and keyboard', `allowed until ${new Date(r.input_control_until_ms).toLocaleTimeString()}`),
    button('end it now', async () => { NODE.remote = await local('/api/commands/remote', 'POST', {end_input: {}}); render(); })] : [];
  page.append(box('how this PC answers', 'Set only here. Use Always only on a network you trust.', [
    field('settings changes from other PCs', mode), field('restarting this PC, ending a program, mouse and keyboard', disruptive), ...session]));
  const waiting = element('div', 'table');
  for (const p of r.waiting ?? []) {
    const row = element('div', 'trow');
    row.dataset.key = p.id;
    const answer = accept => button(accept ? 'accept' : 'decline', async () => {
      const reply = await local(`/api/v1/remote-requests/${encodeURIComponent(p.id)}/${accept ? 'accept' : 'decline'}`, 'POST', {});
      toast(accept ? (reply.success === false ? `Accepted, but it did not apply: ${reply.note || reply.error || ''}` : 'Accepted.') : 'Declined.');
      NODE.remote = await local('/api/v1/settings/remote');
      render();
    }, accept ? 'chip on' : 'chip');
    row.append(element('span', 'title', p.summary), element('span', 'dim', `asked ${new Date(p.asked_ms).toLocaleTimeString()}, expires ${new Date(p.expires_ms).toLocaleTimeString()}`), answer(true), answer(false));
    waiting.append(row);
  }
  page.append(box('waiting for your answer', '', [r.waiting?.length ? waiting : empty('Nothing waiting.')]));
  const log = element('div', 'table');
  for (const c of r.recent_changes ?? []) {
    const row = element('div', 'trow');
    row.append(element('span', 'dim', new Date(c.at_ms).toLocaleString()), element('span', 'title', c.summary),
      element('span', `status${c.applied ? ' ok' : ' failed'}`, `${c.how === 'accepted' ? 'accepted by you' : 'applied (always)'}${c.error ? ` · ${c.error}` : ''}`));
    log.append(row);
  }
  page.append(box('recent changes from other PCs', '', [r.recent_changes?.length ? log : empty('None yet.')], {className: 'wide'}));
  return page;
}

const JOB_WORDS = {pending: 'queued', running: 'running', pausing: 'pausing', paused: 'paused', stopping: 'stopping', cancelled: 'stopped',
  interrupted: 'interrupted, review needed', completed: 'completed', failed: 'failed', skipped: 'skipped'};
function nodeJobsPage() {
  const page = element('div', 'page');
  const data = NODE.jobs;
  const list = element('div', 'table');
  for (const j of data?.jobs ?? []) {
    const finished = ['completed', 'failed', 'cancelled'].includes(j.status);
    const row = element('div', 'trow');
    row.dataset.key = j.id;
    const control = action => button(action, async () => {
      const ask = {resume: 'Resume the unfinished safe steps?', stop: 'Stop later steps? Actions already sent may still finish.', remove: 'Remove this finished job’s history? It cannot be undone.'}[action];
      if (ask && !confirm(ask)) return;
      if (action === 'remove') await local(`/api/jobs/${encodeURIComponent(j.id)}`, 'DELETE');
      else await local(`/api/jobs/${encodeURIComponent(j.id)}/${action}`, 'POST', {});
      await nodeLoadJobs();
    });
    row.append(element('span', 'title', j.description || 'job'), element('span', `status ${j.status}`, JOB_WORDS[j.status] ?? j.status),
      element('span', 'dim', `${j.completed_tasks} of ${j.task_count} steps · ${new Date(j.updated_at_ms).toLocaleString()}`),
      button('steps', async () => { NODE.jobId = j.id; await nodeLoadJobs(); }),
      ...(['pending', 'running'].includes(j.status) ? [control('pause')] : []), ...(j.can_resume ? [control('resume')] : []),
      control(finished ? 'remove' : 'stop'));
    list.append(row);
  }
  page.append(box('jobs sent through this PC', data?.storage ? `${data.storage.count} of ${data.storage.max_count} history slots used.` : '',
    [data ? (data.jobs?.length ? list : empty('No saved jobs yet.')) : empty('reading…')]));
  if (NODE.job) {
    const steps = (NODE.job.tasks ?? []).map(t => line(`${capabilityName(t.capability)} · ${t.action}`,
      `${JOB_WORDS[t.status] ?? t.status} · ${t.attempts} attempt(s)${t.assignment ? ` · on ${t.assignment.node_id}` : ''}${t.error ? ` · ${t.error}` : ''}`));
    page.append(box(NODE.job.description ?? 'job', JOB_WORDS[NODE.job.status] ?? NODE.job.status, steps));
  }
  return page;
}
async function nodeLoadJobs() {
  NODE.jobs = await local('/api/jobs');
  NODE.job = NODE.jobId ? await local(`/api/jobs/${encodeURIComponent(NODE.jobId)}`).catch(() => null) : null;
  render();
}

const RESOURCE_TYPES = [['camera.capture', 'camera'], ['audio.capture', 'microphone'], ['screen.capture', 'screen'], ['audio.play', 'speakers'], ['tts.speak', 'voice']];
function nodeSettingsPage() {
  const page = element('div', 'page cols');
  page.append(...banners());
  if (!NODE.config) { page.append(box('settings', 'reading…')); return page; }
  page.append(box('this PC', 'Renaming keeps the same identity and permissions.', [
    cfgText('name', 'name', {max: 100}),
    cfgText('area', 'metadata.area', {area: true, placeholder: 'Home / Upstairs / Office', help: 'Building / floor / room. Nearby resources are preferred.'}),
    cfgText('kind of PC', 'metadata.hardware_type', {placeholder: 'desktop, laptop or sensor'})]));
  const resources = NODE.config.metadata?.resources ?? [];
  const rows = resources.map(r => {
    const row = element('div', 'trow');
    row.dataset.key = r.id;
    const name = element('input');
    name.value = r.name ?? '';
    name.addEventListener('input', () => { r.name = name.value; saveBar(); });
    const area = element('input');
    area.value = (r.area ?? []).join(' / ');
    area.placeholder = 'the PC’s area';
    area.addEventListener('input', () => { r.area = area.value.split('/').map(s => s.trim()).filter(Boolean); saveBar(); });
    const offered = element('input');
    offered.type = 'checkbox';
    offered.checked = r.available !== false;
    offered.addEventListener('change', () => { r.available = offered.checked; saveBar(); });
    const offer = element('label', 'inline', 'offered');
    offer.prepend(offered);
    row.append(element('span', 'dim', capabilityName(r.capability)), field('name', name), field('area', area), offer,
      button('remove', async () => { resources.splice(resources.indexOf(r), 1); saveBar(); rebuild(); }));
    return row;
  });
  const kind = element('select');
  for (const [v, text] of RESOURCE_TYPES) { const o = element('option', '', text); o.value = v; kind.append(o); }
  page.append(box('named cameras, microphones and outputs', 'Names tell them apart on the network. Naming one does not turn its permission on.', [
    ...(rows.length ? rows : [empty('None named yet; enabled features use their defaults.')]), kind,
    button('add', async () => {
      NODE.config.metadata ??= {};
      NODE.config.metadata.resources ??= [];
      NODE.config.metadata.resources.push({id: crypto.randomUUID(), name: capabilityName(kind.value), capability: kind.value, area: [], available: true});
      saveBar();
      rebuild();
    })]));
  const startup = element('input');
  startup.type = 'checkbox';
  startup.checked = NODE.startup?.enabled === true;
  startup.disabled = NODE.startup?.supported === false;
  startup.addEventListener('change', attempt(async () => {
    try { NODE.startup = await local('/api/startup', 'PUT', {enabled: startup.checked}); toast('Saved.'); } catch (error) { startup.checked = !startup.checked; throw error; }
  }));
  const start = element('label', 'inline', 'start this eef node when I sign in');
  start.prepend(startup);
  page.append(box('startup and updates', `eefn ${NODE.status?.version ?? ''}`, [start,
    cfgSelect('updates', 'update.policy', [['prompt', 'ask me before updating'], ['auto', 'install updates automatically'], ['off', 'do not check automatically']]),
    button('check for updates', async () => {
      NODE.update = 'checking…'; render();
      const u = await local('/api/update/check', 'POST', {});
      NODE.update = u.update_available ? `${u.latest_version} is available.` : 'Up to date.';
      render();
    }),
    button('install update', async () => {
      if (nodeDirty()) throw new Error('Save or discard your changes first.');
      const u = await local('/api/update/check', 'POST', {});
      if (!u.update_available) { NODE.update = 'Up to date.'; render(); return; }
      if (!confirm(`Download and install ${u.latest_version}?`)) return;
      NODE.update = 'downloading and checking…'; render();
      await local('/api/update/apply', 'POST', {});
      NODE.pending = true;
      NODE.update = 'Installed. Restart to use it.';
      render();
    }),
    element('p', 'dim', NODE.update)]));
  return page;
}

function advancedPage() {
  const page = element('div', 'page cols');
  if (!NODE.config) { page.append(box('advanced', 'reading…')); return page; }
  const raw = element('textarea');
  raw.rows = 22;
  raw.spellcheck = false;
  raw.value = JSON.stringify(NODE.config, null, 2);
  page.append(box('all settings (JSON)', 'Saving checks them and keeps a backup. The eef node id never changes.', [raw,
    button('use these edits', async () => {
      const v = JSON.parse(raw.value);
      if (!v || Array.isArray(v) || typeof v !== 'object') throw new Error('Settings must be a JSON object.');
      NODE.config = v;
      saveBar();
      toast('Loaded; save to check and apply them.');
    }),
    button('restore the previous settings', async () => {
      if (!confirm('Restore the previous saved settings? Unsaved changes are dropped.')) return;
      await local('/api/config/restore', 'POST', {});
      await nodeLoadConfig();
      NODE.pending = true;
      rebuild();
    }),
    button('reset this eef node', async () => {
      if (!confirm('Reset this eef node’s settings? Permissions turn off; the id and downloaded models stay.')) return;
      await local('/api/config/reset', 'POST', {});
      await nodeLoadConfig();
      NODE.pending = true;
      rebuild();
    })], {className: 'wide'}));
  page.append(box('diagnostics', 'For a bug report; nothing is sent anywhere.', [
    button('download a diagnostic report', async () => {
      const s = NODE.status ?? {};
      const a = element('a');
      a.href = URL.createObjectURL(new Blob([JSON.stringify({version: s.version, connection: s.connection, hardware: s.hardware, capabilities: s.capabilities}, null, 2)], {type: 'application/json'}));
      a.download = 'eef-diagnostics.json';
      a.click();
      URL.revokeObjectURL(a.href);
    })]));
  return page;
}

const NODE_PAGES = {
  pc: ['this PC', 'this PC', pcPage], chat: ['chat', 'this PC', nodeChatPage],
  models: ['models', 'this PC', nodeModelsPage], jobs: ['jobs', 'this PC', nodeJobsPage],
  permissions: ['permissions', 'settings', permissionsPage], requests: ['requests', 'settings', requestsPage],
  network: ['network', 'settings', nodeNetworkPage], settings: ['settings', 'settings', nodeSettingsPage],
  advanced: ['advanced', 'settings', advancedPage],
};
const NODE_LIVE = ['pc', 'chat', 'models', 'jobs', 'requests', 'network', 'permissions', 'settings'];
let nodeTick = 0;
async function nodeRefresh() {
  try {
    const slow = nodeTick % 3 === 0;
    nodeTick += 1;
    NODE.status = await local('/api/status');
    state.status = NODE.status;
    if (NODE.config === null) await nodeLoadConfig();
    if (NODE.startup === null) NODE.startup = await local('/api/startup').catch(() => ({supported: false}));
    const page = state.page;
    const loads = [];
    if (page === 'chat') loads.push(local('/api/v1/chat').then(c => { NODE.chat = c; }));
    if (page === 'requests' || (page === 'pc' && slow)) loads.push(local('/api/v1/settings/remote').then(r => { NODE.remote = r; }));
    if (page === 'jobs' && slow) loads.push(nodeLoadJobs());
    if (page === 'models' && (slow || !NODE.models)) loads.push(local('/api/models').then(m => { NODE.models = m; }));
    if (page === 'models' && !NODE.modules) loads.push(nodeLoadModules());
    await Promise.allSettled(loads);
    $('conn').className = 'conn ok';
    $('conn').textContent = 'live';
  } catch {
    $('conn').className = 'conn bad';
    $('conn').textContent = 'eef node not answering';
  }
  render(false);
}
function startNodeApp() {
  NODE.on = true;
  for (const key of Object.keys(PAGES)) delete PAGES[key];
  Object.assign(PAGES, NODE_PAGES);
  PAGE_IDS.splice(0, PAGE_IDS.length, ...Object.keys(NODE_PAGES));
  LIVE.clear();
  for (const page of NODE_LIVE) LIVE.add(page);
  Object.assign(ICONS, {
    pc: ICONS.nodes, permissions: ['M12 3l8 3v6c0 5-3.5 8-8 9-4.5-1-8-4-8-9V6z', 'M9 12l2 2 4-4'],
    requests: ['M4 4h16v12H8l-4 4z', 'M8 9h8M8 12h5'], advanced: ['M4 6h10M18 6h2M4 12h4M12 12h8M4 18h12M20 18h0', 'M16 4v4M10 10v4M18 16v4'],
  });
  document.querySelector('.find').hidden = true;
  document.querySelector('.side-foot a').hidden = true;
  $('brand').href = '#pc';
  document.title = 'eef node';
  // The tray's Chat item opens /chat.
  if (location.pathname === '/chat') history.replaceState(null, '', `/#chat`);
  addEventListener('beforeunload', event => { if (nodeDirty()) { event.preventDefault(); event.returnValue = ''; } });
}

async function start() {
  // Served by the eef node on this PC: show this PC's pages instead.
  if (await isNodeApp()) startNodeApp();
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
    if (id === 'modules') { const extra = element('div'); extra.id = 'nav-modules'; nav.append(extra); }
  }
  searchBox();
  setInterval(statusBar, 1000);
  const route = () => {
    const {page, panel} = parseRoute(location.hash);
    const pageChanged = page !== state.page;
    state.page = page;
    state.panel = panel;
    if (panel && !NODE.on && mapView?.hint && !mapView.hint.hidden) { mapView.hint.hidden = true; localStorage.setItem(HINT_KEY, '1'); }
    render(pageChanged);
  };
  addEventListener('hashchange', route);
  addEventListener('keydown', e => {
    const typing = /^(INPUT|TEXTAREA|SELECT)$/.test(document.activeElement?.tagName ?? '');
    if (e.key === 'F5' || ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'r')) { e.preventDefault(); fullReload(); return; }
    if (e.key === 'Escape' && state.panel) { closePanel(); return; }
    if (typing || e.ctrlKey || e.metaKey || e.altKey) return;
    if (e.key === '/') { e.preventDefault(); $('search').focus(); return; }
    const page = Object.keys(PAGES)[Number(e.key) - 1];
    if (page) location.hash = `#${page}`;
  });
  // Tidy the address after a force reload.
  if (location.search.startsWith('?r=')) history.replaceState(null, '', `${location.pathname}${location.hash}`);
  if (!NODE.on) state.history = loadHistory();
  state.page = null;
  route();
  document.addEventListener('visibilitychange', schedule);
  schedule();
}
start();
