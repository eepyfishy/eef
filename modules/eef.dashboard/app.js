// The default eef dashboard module. It uses only the public API, with the
// same sign-in and grants as any other client. The look is kept in this
// browser; modules can add pages and blocks, or replace all of this.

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

// The coordinator's recent pings to an eef node.
const linkText = link => {
  if (!link) return null;
  const parts = [];
  if (Number.isFinite(link.rtt_ms)) parts.push(`${link.rtt_ms} ms`);
  if (Number.isFinite(link.jitter_ms)) parts.push(`±${link.jitter_ms} ms`);
  parts.push(`${link.loss_percent}% lost`);
  return parts.join(', ');
};


// The coordinator this page talks to: which PC, its state, whether this page
// still reaches it, and any eef node that advertises itself as a standby.
// `link` is {last_ok_ms, failures, since_ms} kept by the page.
function coordinatorRows(status, link, now) {
  const c = status?.coordinator ?? {}, uptime = status?.world?.uptime, unknown = 'not reported';
  const standby = (status?.world?.devices ?? []).filter(d => d?.network?.coordinator?.state === 'standby').map(d => `${d.name || d.node_id} (${d.connected ? 'connected' : 'offline'})`);
  return [['PC', c.pc || unknown], ['id', c.id || unknown], ['state', c.state === 'waiting_for_node' ? 'waiting for an eef node' : c.state ? String(c.state).replaceAll('_', ' ') : unknown],
    // An eef node holds a higher epoch, so another coordinator took over and
    // eef nodes that know it refuse this one.
    c.epoch_seen > c.epoch ? ['warning', 'taken over by another coordinator'] : null,
    ['priority', c.priority ?? unknown], ['nodes connected', c.connected_nodes ?? 0], ['version', status?.version ?? unknown],
    ['running for', Number.isFinite(uptime) ? ago(now - uptime * 1000, now)?.replace(' ago', '') ?? unknown : unknown],
    link.failures > 0 ? ['unreachable', `${link.failures} tr${link.failures === 1 ? 'y' : 'ies'} since ${ago(link.since_ms, now) ?? 'just now'}`] : null,
    ['last answer', ago(link.last_ok_ms, now) ?? 'none yet'], ['standby coordinator', standby.join(', ') || 'none']].filter(Boolean).map(([k, v]) => [k, String(v)]);
}

// Recent samples kept by the page: {node_id: {cpu: [[ms, 0..100]], ram: [...]}}.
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

// An SVG path for samples [[ms, 0..100]] drawn into width × height, the newest
// at the right edge, `span` ms across. A gap longer than `gap` breaks the line.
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

// The coordinator's history; this browser fills its gaps.
function mergeSeries(server, local, step = 5000) {
  const kept = [...(server ?? [])];
  const near = ms => kept.some(([at]) => Math.abs(at - ms) < step);
  const merged = kept.concat((local ?? []).filter(([ms]) => !near(ms)));
  return merged.sort((a, b) => a[0] - b[0]);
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
  const pct = (v, limit, label) => [label, Number.isFinite(v) ? `${Math.round(v)}%` : '–',
    Number.isFinite(v) ? v / 100 : null, limit > 0 ? limit / 100 : null];
  const vramMax = Math.max(l.vram_mb || 0, usage.vram_mb || 0) * 1.25 || 1;
  return [
    pct(usage.cpu_percent, l.cpu_percent, 'CPU'),
    pct(usage.ram_percent, l.ram_percent, 'RAM'),
    pct(usage.gpu_percent, l.gpu_percent, 'GPU'),
    ['VRAM', Number.isFinite(usage.vram_mb) ? `${Math.round(usage.vram_mb)} MiB` : '–',
      Number.isFinite(usage.vram_mb) ? usage.vram_mb / vramMax : null, l.vram_mb > 0 ? l.vram_mb / vramMax : null],
  ];
}

// Models per eef node: [{node_id, name, models: [...]}].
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
// Routes: #<page>, plus /node/<id>, /job/<id>, /module/<id> or /add/pc when
// a panel is open, so Back closes the panel and a link opens straight to it.
// A module's page is #x/<module>/<page>.
const PAGE_IDS = ['home', 'pcs', 'network', 'jobs', 'models', 'modules', 'chat', 'notices', 'settings'];
const OLD_IDS = {overview: 'home', nodes: 'pcs', notifications: 'notices'};
function parseRoute(hash) {
  let [page, ...rest] = String(hash ?? '').replace(/^#\/?/, '').split('?')[0].split('/');
  page = OLD_IDS[page] ?? page;
  if (page === 'now' && rest.length) page = `now/${rest.shift()}`;
  if (page === 'x' && rest.length >= 2) page = `x/${rest.splice(0, 2).join('/')}`;
  const [kind, ...ids] = rest;
  let id = '';
  try { id = decodeURIComponent(ids.join('/')); } catch { /* not a link of ours */ }
  return {page: PAGE_IDS.includes(page) || /^(x|now)\//.test(page) ? page : PAGE_IDS[0],
    panel: ['node', 'job', 'module', 'add', 'talk'].includes(kind) && id ? {kind, id} : null};
}
function routeHash(page, panel) {
  return `#${page}${panel ? `/${panel.kind}/${encodeURIComponent(panel.id)}` : ''}`;
}

// Settings in a link: #settings?name=…&start=on&invite=…. It only suggests
// them; the person at the PC applies them. Nothing that reaches into the PC,
// such as its files or camera, can be in a link.
const ON_OFF = ['on', 'off'], LINK_SETS = {name: null, area: null, start: ON_OFF, updates: ['ask', 'auto', 'off'], speakers: ON_OFF, voice: ON_OFF, model: ON_OFF};
function readLink(hash) {
  const at = String(hash ?? '').match(/^#\/?settings\?(.+)$/s);
  if (!at) return null;
  const out = {set: {}, invite: null, refused: []};
  for (const [key, raw] of new URLSearchParams(at[1])) {
    const v = raw.trim();
    if (key === 'invite') out.invite = v.replace(/-/g, '+').replace(/_/g, '/');
    else if (Object.hasOwn(LINK_SETS, key) && v && v.length <= 100 && (LINK_SETS[key]?.includes(v) ?? true)) out.set[key] = v;
    else out.refused.push(key.slice(0, 40));
  }
  return out;
}
const linkTo = (code, set) => `${location.protocol}//127.0.0.1:51336/#settings?${new URLSearchParams({...set, invite: code.replace(/\s+/g, '').replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '')})}`;

// The coordinator's event stream as plain lines: [ms, text]. Topics that
// say nothing to a person return null.
function eventLine(event, names) {
  const d = event?.data ?? {};
  const who = names?.[d.node_id] ?? (d.node_id ? String(d.node_id).slice(0, 14) : 'a node');
  const short = id => String(id ?? '').slice(0, 8);
  const text = {
    'node.connected': () => `${who} joined`,
    'node.leaving': () => d.why === 'computer' && d.in_s ? `${who} restarts in ${d.in_s} s` : `${who} is ${{stop: 'closing', update: 'updating', windows: 'shutting down or restarting'}[d.why] ?? 'restarting'}`,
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
  const old = Object.fromEntries((before ?? []).map(g => [g.graph_id, g.status])), said = status => String(status).replaceAll('_', ' ');
  return (after ?? []).filter(g => old[g.graph_id] !== g.status).map(g => [g.updated_ms ?? now,
    old[g.graph_id] === undefined ? `job ${g.graph_id} ${said(g.status)}` : `job ${g.graph_id}: ${said(old[g.graph_id])} → ${said(g.status)}`]);
}

// Link status in plain words.
function linkWords(link, connected) {
  if (!connected) return 'offline';
  if (!link) return 'not measured';
  return {good: 'good', degraded: 'ok', bad: 'poor'}[link.grade] ?? 'not measured';
}

// Each link's round trip: history[id].rtt = [[ms, value], ...].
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
// Names for the modules eef ships; the list itself comes from eef.
const MODULE_NAMES = {'eef.python': 'Python', 'eef.media': 'Camera, sound and screen', 'eef.chat': 'Chat', 'eef.connect': 'Connect helper', 'eef.input': 'Mouse and keyboard',
  'eef.llamacpp': 'llama.cpp', 'eef.llamacpp-cuda': 'llama.cpp for NVIDIA', 'eef.llamacpp-vulkan': 'llama.cpp for most graphics cards', 'eef.cuda-runtime': 'NVIDIA libraries'};
// The modules eef ships, then any others that a PC reports.
function moduleList(devices, shipped) {
  const more = new Set((devices ?? []).flatMap(d => d.telemetry?.modules ?? []));
  for (const m of shipped) more.delete(m.id);
  return [...shipped, ...[...more].sort().map(id => ({id, description: 'Added at a node', requires: [], capabilities: [], permissions: []}))];
}
// Whether this PC's report can show that it runs a module. An older eef node
// does not list its modules; only what they offer shows.
const moduleSeen = (m, d) => !!d.telemetry?.modules || m.capabilities.length > 0 || m.id === 'eef.llamacpp';
// Which PCs have a module on: listed as enabled, or seen from what the PC
// offers. eef.python counts where any module needing it runs.
function modulesOn(devices, catalogue) {
  const on = Object.fromEntries(catalogue.map(m => [m.id, []]));
  for (const d of devices ?? []) {
    const caps = new Set(d.capabilities ?? []), own = d.telemetry?.modules ?? [];
    for (const m of catalogue) if (own.includes(m.id) || m.capabilities.some(c => caps.has(c))
      || (m.id === 'eef.llamacpp' && d.telemetry?.backends?.llamacpp?.installed && !own.some(id => id.startsWith('eef.llamacpp-')))) on[m.id].push(d.node_id);
  }
  for (const m of catalogue) if (on[m.id].length) for (const r of m.requires) for (const n of on[m.id]) if (!on[r]?.includes(n)) on[r]?.push(n);
  return on;
}
// A queue of changes ({id, node, action: 'enable'|'disable'}) turned into a
// plan: requirements added, dependents of a disabled module disabled with
// it, and the permissions the change asks for.
function modulePlan(queue, on, catalogue) {
  const byId = Object.fromEntries(catalogue.map(m => [m.id, m]));
  const steps = new Map(), notes = [];
  const add = (id, node, action, why) => {
    const key = `${node}|${id}`;
    const had = steps.get(key);
    if (had && had.action !== action) { notes.push(`${id}: both enable and disable asked on one node; left out`); steps.delete(key); return; }
    if (!had) steps.set(key, {id, node, action, why});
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
// or null when none is near.
function nearestSample(samples, t, within = 20000) {
  let best = null;
  for (const p of samples ?? []) if (!best || Math.abs(p[0] - t) < Math.abs(best[0] - t)) best = p;
  return best && Math.abs(best[0] - t) <= within ? best : null;
}
function chartRange(view, now, span) {
  return view?.from && view?.to && view.to > view.from ? [view.from, view.to] : [now - span, now];
}
// A legend click cycles a series: highlighted, shown alone, back.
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
  // Ollama in use means llama.cpp, the usual one, could not be: say why.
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
// What Home can hold, the official presets and the colour themes. A preset
// is a layout and its blocks; the theme is separate, so any pair works.
const BLOCKS = {line: 'One sentence', figs: 'Key numbers', pcs: 'Your nodes', tracks: 'Timeline of jobs', map: 'Network map', chart: 'Last 10 minutes', act: 'Activity'};
const PRESETS = {
  minimal: {name: 'Minimal', hint: 'calm', blocks: ['line', 'pcs']},
  timeline: {name: 'Timeline', hint: 'jobs over time', blocks: ['figs', 'tracks', 'chart', 'act']},
  map: {name: 'Map', hint: 'your network first', blocks: ['map', 'pcs', 'act']},
  console: {name: 'Console', hint: 'everything, small', blocks: ['figs', 'pcs', 'chart', 'map', 'act', 'tracks']},
};
const THEMES = {plain: 'Plain', reef: 'Reef', berry: 'Berry', cobalt: 'Cobalt', day: 'Daylight'};
// The look saved in this browser, checked piece by piece: anything unknown
// is dropped rather than breaking the page. Blocks named m/… come from modules.
function readLook(saved) {
  const blocks = (list, otherwise) => Array.isArray(list)
    ? [...new Set(list.filter(b => typeof b === 'string' && (Object.hasOwn(BLOCKS, b) || b.startsWith('m/'))))] : [...otherwise];
  const preset = Object.hasOwn(PRESETS, saved?.preset ?? '') ? saved.preset : 'minimal';
  return {
    preset, blocks: blocks(saved?.blocks, PRESETS[preset].blocks),
    theme: Object.hasOwn(THEMES, saved?.theme ?? '') ? saved.theme : 'plain',
    mine: (Array.isArray(saved?.mine) ? saved.mine : []).filter(m => typeof m?.name === 'string' && Object.hasOwn(PRESETS, m.preset ?? '')).slice(0, 12)
      .map(m => ({name: m.name.slice(0, 40), preset: m.preset, blocks: blocks(m.blocks, PRESETS[m.preset].blocks)})),
    hidden: (Array.isArray(saved?.hidden) ? saved.hidden : []).filter(k => typeof k === 'string'),
  };
}
// Pages and Home blocks that switched-on modules add (GET /api/commands/ui).
// Each is a file inside the module's own folder; any other path is left out.
function moduleViews(ui) {
  const views = {pages: [], blocks: []};
  for (const kind of ['pages', 'blocks']) for (const v of ui?.[kind] ?? []) {
    const id = v?.module_id, parts = String(v?.path ?? '').split('/');
    if (!/^[A-Za-z0-9][\w.-]*$/.test(id ?? '') || !/^[\w-]+$/.test(v.id ?? '') || !parts.every(p => /^[\w-][\w.-]*$/.test(p))) continue;
    views[kind].push({key: `${kind === 'pages' ? 'x' : 'm'}/${id}/${v.id}`, module: id, title: String(v.title || v.id).slice(0, 40), src: `/app/${id}/${parts.join('/')}`,
      about: v.module_description ?? '', routes: v.api_routes ?? [], principal: v.principal_id ?? ''});
  }
  return views;
}
const isNotice = graph => String(graph?.graph_id ?? '').startsWith('notice-');
const placedOn = part => part.placed_on || part.node_id;
const listed = words => words.length < 2 ? words.join('') : `${words.slice(0, -1).join(', ')} and ${words.at(-1)}`;
// Full memory alone does not mean that someone is at the PC.
const busyWord = reasons => reasons?.length && reasons.every(r => r === 'ram_in_use') ? 'low on memory' : 'in use';
// Home's one sentence and the line under it.
function sentence(status, trust, graphs) {
  const devices = status?.world?.devices ?? [];
  const running = (graphs ?? []).filter(g => g.status === 'running' && !isNotice(g));
  const on = new Set(running.flatMap(g => (g.parts ?? []).filter(p => p.status === 'running').map(placedOn))).size;
  const busy = new Map((trust?.nodes ?? []).filter(n => n.busy).map(n => [n.node_id, busyWord(n.busy_reasons)]));
  const named = list => listed(list.map(d => d.name || d.node_id));
  const used = word => devices.filter(d => d.connected && busy.get(d.node_id) === word), says = ['in use', 'low on memory'].map(w => [w, used(w)]).filter(([, list]) => list.length), gone = devices.filter(d => !d.connected);
  const title = !devices.length ? 'No node has joined yet' : !running.length ? 'Nothing is running'
    : `${running.length} job${running.length === 1 ? ' is' : 's are'} running${on ? ` on ${on} node${on === 1 ? '' : 's'}` : ''}`;
  if (!devices.length) return [title, 'Add one from the Nodes page.'];
  return [title, [...says.map(([w, list]) => `${named(list)} ${list.length === 1 ? 'is' : 'are'} ${w}.`), !says.length && gone.length < devices.length ? 'Every node online is free.' : '',
    gone.length ? `${named(gone)} ${gone.length === 1 ? 'is' : 'are'} offline.` : ''].filter(Boolean).join(' ')];
}
// When each PC was in use, from the events and what holds now:
// {node_id: [[from, to or null]]}.
function busySpans(events, trust) {
  const spans = {};
  for (const e of events ?? []) {
    if (e?.topic !== 'node.local_activity' || !e.data?.node_id) continue;
    const list = spans[e.data.node_id] ??= [], open = list.at(-1)?.[1] === null;
    const used = e.data.busy && busyWord(e.data.reasons) === 'in use';
    if (used && !open) list.push([e.timestamp_ms, null]);
    if (!used && open) list.at(-1)[1] = e.timestamp_ms;
  }
  for (const n of trust?.nodes ?? []) if (!n.busy && spans[n.node_id]?.at(-1)?.[1] === null) spans[n.node_id].pop();
  return spans;
}
const PART_STATE = {succeeded: 'done', running: 'run', failed: 'bad', interrupted: 'bad', stopped: 'stop'};
// Every part of every job as blocks on a time axis, one row per PC. Jobs from
// before eef kept part times use the job's own (`about`). Parts not started
// follow `now` in order; blocks that overlap get their own lane.
function timelineBlocks(graphs, now, step = 30000) {
  const rows = {};
  const put = (node, block) => (rows[node] ??= []).push(block);
  for (const g of graphs ?? []) {
    if (isNotice(g) || !g.approved_ms) continue;
    const parts = g.parts ?? [], byId = new Map(parts.map(p => [p.part_id, p]));
    const depth = (id, seen = []) => seen.includes(id) ? 0 : (byId.get(id)?.depends_on ?? [])
      .reduce((most, d) => byId.get(d)?.status === 'succeeded' ? most : Math.max(most, 1 + depth(d, [...seen, id])), 0);
    for (const p of parts) {
      const base = {job: g.graph_id, part: p.part_id, needs: p.depends_on ?? []};
      const tries = p.timeline?.attempts?.length ? p.timeline.attempts : p.timeline?.windows ?? [];
      const attempts = tries.filter(a => Number.isFinite(a?.started_ms));
      const state = PART_STATE[p.status];
      if (attempts.length) {
        attempts.forEach((a, i) => {
          const last = i === attempts.length - 1;
          put(a.node_id || placedOn(p), {...base, key: `${g.graph_id}/${p.part_id}/${i}`, from: a.started_ms,
            to: a.finished_ms ?? (last && state === 'run' ? now : a.started_ms),
            state: last && state ? state : a.outcome === 'succeeded' ? 'done' : 'stop', moved: !last && a.node_id !== attempts[i + 1].node_id});
        });
      } else if (state) {
        const from = p.session_started_ms ?? g.approved_ms;
        put(placedOn(p), {...base, key: `${g.graph_id}/${p.part_id}`, from, about: true, to: state === 'run' ? now : Math.max(from, g.updated_ms ?? from), state});
      }
      if (!state && g.status === 'running') {
        const from = now + step * (depth(p.part_id) + 0.4);
        put(placedOn(p), {...base, key: `${g.graph_id}/${p.part_id}/next`, from, to: from + step * 0.9, state: 'wait'});
      }
    }
  }
  for (const list of Object.values(rows)) {
    const ends = [];
    list.sort((a, b) => a.from - b.from || a.key.localeCompare(b.key));
    for (const b of list) {
      let lane = ends.findIndex(end => end <= b.from);
      if (lane < 0) lane = ends.length;
      ends[lane] = b.to;
      b.lane = lane;
    }
  }
  return rows;
}
// eef's hardware rating in plain words (docs/RESOURCE-GROUPS.md).
const TIERS = {high: ['Strong', 'big models and heavy jobs'], mid: ['Medium', 'small models and everyday jobs'], low: ['Light', 'files, notices and background jobs']};
function ratingText(r) {
  if (!r || !TIERS[r.tier]) return ['not rated yet', 'eef rates a node once it reports its hardware.'];
  const say = reason => {
    const [key, v] = String(reason).split(':');
    return {vram_mb: () => `${Math.round(v / 1024)} GB graphics memory`, ram_mb: () => `${Math.round(v / 1024)} GB memory`,
      threads: () => `${v} threads`, no_gpu_reported: () => 'no graphics card reported'}[key]?.();
  };
  const missing = (r.missing ?? []).map(m => ({gpu: 'graphics card', memory: 'memory', compute: 'processor'}[m] ?? m));
  return [`${TIERS[r.tier][0]}${Number.isFinite(r.auto_score ?? r.score) ? `, rated ${Math.round(r.auto_score ?? r.score)} of 100` : ''}`,
    [...new Set(Object.values(r.reasons ?? {}).flat().map(say).filter(Boolean)), missing.length ? `${listed(missing)} not measured` : null].filter(Boolean).join(', ')];
}
// The rows of the PCs page: one plain list, the owner's groups, or eef's
// ratings. A PC in several groups shows in each.
function pcSections(by, devices, groups, ratings) {
  if (by === 'mine') {
    const grouped = new Set((groups ?? []).flatMap(g => g.members ?? []));
    const rest = devices.filter(d => !grouped.has(d.node_id));
    return [...(groups ?? []).map(g => ({id: g.id, name: g.name, own: true, list: devices.filter(d => (g.members ?? []).includes(d.node_id))})),
      ...(rest.length ? [{id: '', name: 'No group', list: rest}] : [])];
  }
  if (by === 'strength') {
    const tier = id => (ratings ?? []).find(r => r.node_id === id)?.tier;
    return [...Object.entries(TIERS).map(([id, [name, use]]) => ({id: `tier-${id}`, name, hint: `good for ${use}`, list: devices.filter(d => tier(d.node_id) === id)})),
      {id: 'tier-none', name: 'Not rated yet', list: devices.filter(d => !TIERS[tier(d.node_id)])}].filter(s => s.list.length);
  }
  return [{id: 'all', flat: true, list: devices}];
}
// Chat's conversations in the order they are listed: everyone, the rooms, then
// one per PC, the latest first. A PC nobody wrote with yet has one too.
function chatList(chat) {
  const list = [...(chat?.conversations ?? [])], late = c => c.last?.at_ms ?? 0, order = {everyone: 0, room: 1, pc: 2};
  if (!list.some(c => c.kind === 'everyone')) list.push({id: 'everyone', kind: 'everyone', name: 'Everyone', unread: 0});
  for (const p of chat?.people ?? []) {
    if (p.node_id === chat.node_id || p.chat === 'off' && !p.online || list.some(c => c.id === `pc:${p.node_id}`)) continue;
    list.push({id: `pc:${p.node_id}`, kind: 'pc', name: p.name, unread: 0});
  }
  const named = c => c.kind === 'everyone' ? 'Everyone' : (chat?.people ?? []).find(p => c.id === `pc:${p.node_id}`)?.name ?? c.name ?? c.id;
  return list.map(c => ({...c, name: named(c)})).sort((a, b) => order[a.kind] - order[b.kind] || late(b) - late(a) || a.name.localeCompare(b.name));
}
const sizeText = b => b >= 1e9 ? `${(b / 1e9).toFixed(1)} GB` : b >= 1e6 ? `${(b / 1e6).toFixed(1)} MB` : `${Math.max(1, Math.round(b / 1e3))} KB`;
// What a message says in a line of its own: its text, or its file's name.
const gist = m => m.deleted ? 'message deleted' : m.text || m.file?.name || '';
const fullSentence = text => `${text[0].toUpperCase()}${text.slice(1)}${/[.!?]$/.test(text) ? '' : '.'}`;
// A file in a message: what to say about it and what can be done, in order.
function fileText(file, from) {
  const size = sizeText(file.bytes);
  switch (file.state) {
    case 'offered': return [size, 'Save'];
    case 'waiting': return [`${size}, waits until ${from} is online`, 'Cancel'];
    case 'saving': return [`${sizeText(file.received ?? 0)} of ${size}`, 'Cancel'];
    case 'saved': return [`Saved to ${file.path ?? 'this PC'}`, 'Save again'];
    case 'failed': return [fullSentence(file.error ?? 'it could not be saved'), 'Try again'];
    case 'gone': return [`${size}, no longer available`, null];
    default: return [size, null];
  }
}
// How long an invite still works.
function leftText(ms) {
  const minutes = Math.max(1, Math.round(ms / 60000));
  if (minutes < 90) return `${minutes} min left`;
  return minutes < 2880 ? `${Math.round(minutes / 60)} h left` : `${Math.round(minutes / 1440)} days left`;
}
// Whether a code is a one-use invite, the older reusable code, or neither.
function codeKind(text) {
  let v;
  try { v = JSON.parse(new TextDecoder().decode(Uint8Array.from(atob(text.replace(/\s+/g, '')), c => c.charCodeAt(0)))); } catch { return {kind: null}; }
  if (v?.schema_version === 3 && typeof v.invite_id === 'string') return {kind: 'invite', modelFrom: typeof v.model_from === 'string' ? v.model_from : null};
  return typeof v?.address === 'string' && typeof v.psk === 'string' && v.psk.length >= 12 ? {kind: 'shared', value: v} : {kind: null};
}
const CHAT_WORDS = {off: 'chat is off there or needs an update', needs_update: 'needs an update to chat', pair_again: 'pair it again to chat', key_changed: 'has a new key'};
// What became of a message this PC sent.
function deliveryText(m, name) {
  if (m.state === 'failed') return 'Not delivered: nobody can get it any more';
  const seen = m.seen_by ?? [], waiting = m.waiting_for ?? [], skipped = m.skipped ?? [];
  const text = [seen.length ? `Seen${m.conversation?.startsWith('pc:') ? '' : ` by ${listed(seen.map(name))}`}` : m.state === 'delivered' ? 'Delivered' : '',
    waiting.length ? `waiting for ${listed(waiting.map(name))}` : '', skipped.length ? `not sent to ${listed(skipped.map(name))}` : ''].filter(Boolean).join(', ') || 'Sending…';
  return text[0].toUpperCase() + text.slice(1);
}
// A preset with one value set, or cleared.
function presetWith(preset, section, key, value) {
  const next = {notices: {...preset?.notices}, busy: {...preset?.busy}};
  if (value === undefined) delete next[section][key]; else next[section][key] = value;
  return next;
}
// What a PC or group gets when it sets nothing itself.
function usualValue(groups, target, section, key) {
  if (target === 'network') return undefined;
  let value = groups?.network?.[section]?.[key];
  if (target.startsWith('node:')) {
    const id = target.slice(5);
    for (const g of [...(groups?.groups ?? [])].sort((a, b) => a.id < b.id ? -1 : 1)) if ((g.members ?? []).includes(id)) value = g.preset?.[section]?.[key] ?? value;
  }
  return value;
}
// Search: names that start with the text come first.
function matchItems(items, text, limit = 7) {
  const q = String(text ?? '').trim().toLowerCase();
  if (!q) return [];
  return items.map((item, order) => ({item, order, at: item.label.toLowerCase().indexOf(q)})).filter(m => m.at >= 0)
    .sort((a, b) => (a.at !== 0) - (b.at !== 0) || a.order - b.order).slice(0, limit).map(m => m.item);
}
// view:end

// ---- page
const SVG = 'http://www.w3.org/2000/svg';
const $ = id => document.getElementById(id);
const hear = (el, ...more) => el.addEventListener(...more);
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

// The o-v-o mark, drawn as tray intro 2A (tools/gen_logo.py): the v, the
// bridges, then the lenses.
const MARK = [
  ['M128 157.2 L150 122.5', 'M128 157.2 L106 122.5'],
  ['M150 122.5 L172.6 122.5', 'M106 122.5 L83.4 122.5'],
  ['M172.6 122.5 A34.7 34.7 0 0 1 241.9 122.5 A34.7 34.7 0 0 1 172.6 122.5',
    'M83.4 122.5 A34.7 34.7 0 0 0 14 122.5 A34.7 34.7 0 0 0 83.4 122.5'],
];
// gen_logo.py's timeline: v 0-0.28, bridges 0.28-0.60, lenses 0.60-1, smoothstep.
const MARK_PHASES = [[0, 0.28], [0.28, 0.32], [0.60, 0.40]];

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
// overlay.rs); later loads show the mark in place. Times in ms.
const INTRO = {build: 1000, pause: 250, move: 400, fade: 450};
const INTRO_KEY = 'eef.workbench-intro'; // one opening for the network and this node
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
  link: {last_ok_ms: null, failures: 0, since_ms: null}, page: 'home', panel: null, feed: [], events: [], eventSeq: null, groups: null, ratings: null, unread: 0,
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

// The coordinator on this PC shows these pages as well, under /this-node/.
const BASE = location.pathname.startsWith('/this-node/') ? '/this-node' : '';
async function reach(path, method = 'GET', body) {
  try {
    return await fetch(BASE + path, {method, headers: {'Content-Type': 'application/json', Accept: 'application/json'}, body: body === undefined ? undefined : JSON.stringify(body)});
  } catch { throw new Error(`${NODE.on ? 'This PC’s eef node' : 'The coordinator'} is not answering. Try again in a moment.`); }
}
async function get(path) {
  const response = await reach(path);
  if (!response.ok) throw new Error(`${path} answered ${response.status}`);
  return response.json();
}
async function send(method, path, body) {
  const response = await reach(path, method, body), value = await response.json().catch(() => ({}));
  if (!response.ok) throw new Error(value.error || value.message || `${path} answered ${response.status}`);
  return value;
}
async function post(path, body) {
  const value = await send('POST', path, body);
  if (value.success === false && value.prompt_required !== true) throw new Error(value.error || value.message || 'That did not work.');
  return value;
}
// What a PC was asked to do is not done yet when the person there decides.
// A command sent on to a PC has that PC's answer inside.
const asked = reply => [reply, reply?.data, reply?.result].some(r => r?.prompt_required);
const told = (reply, text) => toast(asked(reply) ? 'Asked the person at that node. It happens only if they accept within 15 minutes.' : text);
// The network's default notice sound: a WAV file every eef node uses unless
// the person at that PC chose their own (docs/NOTIFICATIONS.md).
function networkSoundForm() {
  const now = h('div', {class: 'facts'}, missing('reading…')), shown = num('100%');
  const show = s => now.replaceChildren(line('sound', s ? `${(s.bytes / 1024).toFixed(0)} KB · ${s.volume_percent}% · ${s.sha256.slice(0, 12)}` : 'none: each node uses its own'));
  get('/api/commands/network-sound').then(v => show(v.sound)).catch(() => now.replaceChildren(missing('not available')));
  const file = entry({type: 'file', accept: '.wav,audio/wav'}), volume = entry({type: 'range', min: 0, max: 200, step: 5, value: 100});
  hear(volume, 'input', () => { shown.textContent = `${volume.value}%`; });
  return h('div', {class: 'form'}, now, inline('wav file', file), inline('volume', volume, shown),
    button('Use for the network', async () => {
      const chosen = file.files?.[0];
      if (!chosen) throw new Error('Choose a WAV file first.');
      if (chosen.size > 1024 * 1024) throw new Error('The sound is larger than 1 MiB.');
      const bytes = new Uint8Array(await chosen.arrayBuffer()), digest = new Uint8Array(await crypto.subtle.digest('SHA-256', bytes));
      let binary = '';
      for (let i = 0; i < bytes.length; i += 0x8000) binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
      const reply = await send('PUT', '/api/commands/network-sound', {sha256: [...digest].map(b => b.toString(16).padStart(2, '0')).join(''), volume_percent: Number(volume.value), wav_base64: btoa(binary)});
      show(reply.sound);
      toast(`Shared with ${(reply.nodes ?? []).filter(n => !n.error).length} connected eef node(s).`);
    }, 'go'), button('Remove', async () => { show((await send('DELETE', '/api/commands/network-sound')).sound); toast('Removed; each node uses its own sound.'); }, ''),
    smallP('A node whose person chose their own sound keeps it; sound turned off on a node stays off.'));
}
async function putConfig(config) {
  const response = await fetch(`${BASE}/api/config`, {method: 'PUT', headers: {'Content-Type': 'application/json', Accept: 'application/json'}, body: JSON.stringify({config})});
  const value = await response.json().catch(() => ({}));
  if (!response.ok) throw new Error(value.error || `/api/config answered ${response.status}`);
  return value;
}
function jobStorageForm() {
  const count = entry({type: 'number', min: 1}), size = entry({type: 'number', min: 1}), status = dim('reading…');
  count.dataset.field = 'jobs.max_count';
  size.dataset.field = 'jobs.max_bytes';
  const save = h('button', {type: 'submit', class: 'chip on'}, 'save');
  const restart = button('restart the coordinator to apply', async () => { await post('/api/restart', {}); status.textContent = 'restarting…'; });
  restart.hidden = true;
  const form = h('form', {class: 'form job-storage'}, field('jobs kept', count), field('space (MiB)', size), save, restart, status);
  let config = null;
  get('/api/config').then(reply => {
    config = reply.config ?? reply;
    count.value = config.jobs?.max_count ?? '';
    size.value = config.jobs?.max_bytes ? Math.round(config.jobs.max_bytes / 1048576) : '';
    status.textContent = '';
  }).catch(error => { status.textContent = error.message; save.disabled = true; });
  hear(form, 'input', () => form.classList.add('editing'));
  hear(form, 'submit', async event => {
    event.preventDefault();
    if (!config) return;
    save.disabled = true;
    try {
      const next = structuredClone(config);
      next.jobs = {...next.jobs, max_count: Number(count.value), max_bytes: Number(size.value) * 1048576};
      await putConfig(next);
      config = next;
      form.classList.remove('editing');
      status.textContent = 'saved';
      restart.hidden = false;
    } catch (error) { status.textContent = error.message; }
    save.disabled = false;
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

// Charts: hover for values, click to pin, drag to zoom.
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
    hear(b, 'click', () => { Object.assign(view, legendStep(view, k)); draw(); legendButtons(); });
    legend.append(b);
  }
  const legendButtons = () => [...legend.children].slice(0, lines.length).forEach((b, i) => {
    const k = lines[i][0];
    b.classList.toggle('on', view.focus === k);
    b.classList.toggle('dim', Boolean(view.focus) && view.focus !== k);
  });
  const reset = element('button', 'chip reset', 'reset zoom');
  reset.type = 'button';
  hear(reset, 'click', () => { view.from = view.to = null; draw(); });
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
        ...(rows.length ? [] : [dim('no reading here')]),
        ...(view.pin === at ? [dim('pinned · click to unpin')] : []));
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
  hear(plot, 'pointermove', e => {
    const {t, px} = timeAt(e);
    if (view.drag) view.drag[1] = px;
    view.hover = t;
    draw();
  });
  hear(plot, 'pointerleave', () => { view.hover = null; if (view.drag) view.drag = null; draw(); });
  hear(plot, 'pointerdown', e => { const {t, px} = timeAt(e); view.drag = [px, px]; view.dragFrom = t; plot.setPointerCapture?.(e.pointerId); });
  hear(plot, 'pointerup', e => {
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

// ---- building elements
// h('div', {class, vars: {'--x': 1}, 'data-do': 'act'}, ...children).
// Text is always set as text. Clicks and changes go by the name in data-do and
// data-on (ACT), so an element updated in place acts on what it shows now.
function h(tag, props, ...children) {
  const node = document.createElement(tag);
  const late = [];
  for (const [key, v] of Object.entries(props ?? {})) {
    if (v === undefined || v === null || v === false) continue;
    if (key === 'class') node.className = v;
    else if (key === 'vars') for (const [name, x] of Object.entries(v)) node.style.setProperty(name, x);
    else if (key === 'value' || key === 'checked') late.push([key, v]);
    else node.setAttribute(key, v === true ? '' : v);
  }
  node.append(...children.flat(Infinity).filter(c => c !== null && c !== undefined && c !== false));
  for (const [key, v] of late) node[key] = v;
  return node;
}
const btn = (text, act, props = {}, className = 'btn') => h('button', {type: 'button', class: className, 'data-do': act, ...props}, text);
// An input with these properties, and a table row that keeps its place.
const entry = props => Object.assign(element('input'), props);
const keyRow = (key, ...inside) => h('div', {class: 'trow', 'data-key': key}, ...inside);
const made = (tag, name) => (...inside) => h(tag, {class: name}, ...inside);
const dim = made('span', 'dim'), titled = made('span', 'title'), danger = made('span', 'danger'), dimP = made('p', 'dim'), smallP = made('p', 'dim small'), actsRow = made('div', 'acts'), listOf = made('ul', 'list'), inline = made('label', 'inline'), fieldOf = made('label', 'field');
const options = (list, value) => list.map(([v, text]) => h('option', {value: v, selected: String(v) === String(value)}, text));
const ACT = {};
function acted(event, name) {
  const el = event.target.closest?.(`[data-${name}]`);
  if (!el) return;
  // A control inside a clickable row acts for itself.
  const inner = event.target.closest('a,button,input,select,textarea,label,summary');
  if (name === 'do' && inner && inner !== el && el.contains(inner)) return;
  Promise.resolve().then(() => ACT[el.dataset[name]]?.(el, event)).catch(error => toast(error.message, 'bad'));
}
addEventListener('click', event => acted(event, 'do'));
addEventListener('change', event => acted(event, 'on'));

// ---- the look
const LOOK_KEY = 'eef.look.v1', COLOUR_KEY = 'eef.pc-colours.v1';
const stored = (key, otherwise) => { try { return JSON.parse(localStorage.getItem(key)) ?? otherwise; } catch { return otherwise; } };
const store = (key, v) => { try { localStorage.setItem(key, JSON.stringify(v)); } catch { /* kept for this visit only */ } };
let look = readLook(stored(LOOK_KEY, null));
let lookOpen = false;
function applyLook() {
  Object.assign(document.documentElement.dataset, {look: look.preset, theme: look.theme});
}
function setLook(change) {
  look = readLook({...look, ...change});
  store(LOOK_KEY, look);
  applyLook();
  menu();
  render();
}
// Each PC keeps the colour it first got in this browser.
const colours = stored(COLOUR_KEY, {});
function colourOf(id) {
  if (!Number.isInteger(colours[id])) {
    colours[id] = Object.keys(colours).length % 6;
    store(COLOUR_KEY, colours);
  }
  return `var(--p${colours[id] % 6})`;
}
const pcVars = id => ({'--pc': colourOf(id)});
const jobColour = id => `var(--j${[...String(id)].reduce((n, c) => (n * 31 + c.charCodeAt(0)) >>> 0, 7) % 8})`;
const ring = () => h('i', {class: 'ring'});
const dot = id => h('i', {class: 'dot', vars: {background: jobColour(id)}});

const views = () => moduleViews(state.ui);
function pageOf(id) {
  if (PAGES[id]) return PAGES[id];
  const show = NODE.shows.find(p => p.key === id);
  if (show) return [show.title, () => showPage(show.module), 'var(--p5)'];
  const own = views().pages.find(p => p.key === id);
  return own ? [own.title, () => modulePage(own), 'var(--p5)'] : null;
}
// The menu: eef's own pages, then the pages of modules. Unticked ones
// sit under More.
function menu() {
  const tab = (id, title) => {
    const a = h('a', {href: `#${id}`, 'data-page': id, 'data-key': id, class: state.page === id ? 'on' : '', 'aria-current': state.page === id ? 'page' : null}, h('span', null, title));
    const unread = id === 'chat' ? state.unread : id === 'requests' ? NODE.remote?.waiting?.length : NODE.shows.find(p => p.key === id)?.badge;
    if (unread) a.append(h('i', {class: 'n'}, String(unread)));
    return a;
  };
  const own = [...NODE.shows, ...views().pages], shown = own.filter(p => !look.hidden.includes(p.key) || p.key === state.page);
  const rest = own.filter(p => !shown.includes(p));
  const nav = h('nav', null, Object.entries(PAGES).filter(([id]) => id !== 'log' || NODE.log?.allowed || state.page === 'log').map(([id, [title]]) => tab(id, title)),
    shown.length ? h('i', {class: 'sep', 'data-key': 'sep'}) : null, shown.map(p => tab(p.key, p.title)),
    rest.length ? h('button', {type: 'button', 'data-do': 'more', 'data-key': 'more', 'aria-haspopup': 'true'}, 'More') : null);
  morphChildren($('nav'), nav);
  morphChildren($('more'), h('div', null, rest.map(p => h('a', {href: `#${p.key}`}, p.title, h('small', null, p.module)))));
}
ACT.more = el => {
  const box = $('more'), at = el.getBoundingClientRect();
  box.hidden = !box.hidden;
  box.style.left = `${Math.min(at.left, innerWidth - box.offsetWidth - 8)}px`;
  box.style.top = `${at.bottom + 6}px`;
};
// On a phone the pages are behind this button.
const openMenu = open => { $('nav').classList.toggle('open', open); $('menu').setAttribute('aria-expanded', String(open)); };
$('menu').addEventListener('click', () => openMenu(!$('nav').classList.contains('open')));
$('nav').addEventListener('click', () => openMenu(false));
addEventListener('click', event => { if (!event.target.closest('[data-do=more]')) $('more').hidden = true; }, true);

// A module's file in a frame of its own. Without allow-same-origin it cannot
// reach this page, its storage or the API (docs/MODULE-PAGES.md).
const moduleFrame = v => h('iframe', {class: 'module-frame', 'data-async': '', src: v.src, title: v.title, sandbox: 'allow-scripts', 'data-module': v.module, referrerpolicy: 'no-referrer'});
const modulePage = v => h('div', {class: 'page module-page'}, dimP(`Added by ${v.module}. `, h('a', {class: 'jump', href: '#modules'}, 'Manage modules')), moduleFrame(v));
// What a module's page may ask for: {id, path}, always a read, answered with
// {id, status, body}. The call carries the module's own short-lived token, so
// the coordinator allows only what its manifest lists and the owner granted.
const moduleTokens = new Map();
async function moduleToken(module_id) {
  const held = moduleTokens.get(module_id);
  if (held && held.expires_ms - Date.now() > 60000) return held;
  const fresh = await post('/api/commands/ui/module-token', {module_id});
  moduleTokens.set(module_id, fresh);
  return fresh;
}
async function moduleCall(module, {path}) {
  const url = new URL(String(path), location.origin);
  if (url.origin !== location.origin || !url.pathname.startsWith('/api/')) return {status: 400, body: {error: 'ask for a path under /api/'}};
  for (let attempt = 0; ; attempt += 1) {
    const {token, header} = await moduleToken(module);
    const response = await fetch(url, {headers: {Accept: 'application/json', [header]: token}});
    // The coordinator forgets tokens when it restarts.
    if (response.status === 401 && !attempt) { moduleTokens.delete(module); continue; }
    return {status: response.status, body: await response.json().catch(() => null)};
  }
}
addEventListener('message', async event => {
  const frame = [...document.querySelectorAll('iframe[data-module]')].find(f => f.contentWindow === event.source);
  if (!frame || !event.data || typeof event.data !== 'object' || event.data.path === undefined) return;
  const answer = await moduleCall(frame.dataset.module, event.data).catch(error => ({status: 502, body: {error: error.message}}));
  // Its origin is opaque, so there is no origin to name; the source is checked above.
  event.source.postMessage({id: event.data.id, ...answer}, '*');
});

const swatch = theme => h('span', {class: 'swatch', 'data-theme': theme}, h('i'), h('i'), h('i'));
function thumb(blocks, side) {
  const wide = ['line', 'figs', 'tracks'];
  return h('span', {class: `thumb${side ? ' side' : ''}`}, blocks.slice(0, 5).map(b => h('i', {class: `${b.startsWith('m/') ? 'act' : b}${wide.includes(b) || blocks.length < 3 ? ' wide' : ''}`})));
}
function lookPanel() {
  const extra = views();
  const name = b => BLOCKS[b] ?? extra.blocks.find(x => x.key === b)?.title;
  const same = (preset, blocks) => look.preset === preset && look.blocks.join() === blocks.join();
  const card = (p, i, own) => h('button', {type: 'button', 'data-do': 'preset', 'data-id': i, 'data-own': own, 'aria-pressed': String(same(own ? p.preset : i, p.blocks))},
    thumb(p.blocks, (own ? p.preset : i) === 'map'), h('b', null, p.name), h('small', null, own ? 'yours' : p.hint));
  const on = look.blocks.filter(name), off = [...Object.keys(BLOCKS), ...extra.blocks.map(b => b.key)].filter(b => !on.includes(b));
  const tick = (b, checked) => h('label', {class: 'tick'}, h('input', {type: 'checkbox', 'data-on': 'block', 'data-id': b, checked}), name(b));
  return [
    dimP('Pick a preset, then change what you like. Every page stays, whichever you choose. This is saved in this browser.'),
    h('div', {class: 'presets'}, Object.entries(PRESETS).map(([id, p]) => card(p, id)), look.mine.map((p, i) => card(p, i, true))),
    h('h3', null, 'Colours'),
    h('div', {class: 'themes'}, Object.entries(THEMES).map(([id, title]) => h('button', {type: 'button', 'data-do': 'theme', 'data-id': id, 'aria-pressed': String(look.theme === id)}, swatch(id), title))),
    NODE.on ? null : [h('h3', null, 'Home page'),
      listOf(on.map((b, i) => h('li', {'data-key': b}, tick(b, true),
        btn('↑', 'block-up', {'data-id': b, disabled: i === 0, 'aria-label': `Move ${name(b)} up`}, 'mini-btn'),
        btn('↓', 'block-down', {'data-id': b, disabled: i === on.length - 1, 'aria-label': `Move ${name(b)} down`}, 'mini-btn'))),
      off.map(b => h('li', {'data-key': b}, tick(b, false)))),
      actsRow(btn('Save as my preset', 'keep'), look.mine.some(p => same(p.preset, p.blocks)) ? btn('Forget this preset', 'forget') : null),
      extra.pages.length ? [h('h3', null, 'Pages from modules'), extra.pages.map(p => h('label', {class: 'tick'},
        h('input', {type: 'checkbox', 'data-on': 'pin', 'data-id': p.key, checked: !look.hidden.includes(p.key)}), p.title)),
        smallP('Ticked pages sit in the menu. The rest are under More.')] : null,
      smallP('Modules can add pages and blocks, or replace the whole dashboard.')],
  ];
}
ACT.look = () => { lookOpen = !lookOpen; if (lookOpen && state.panel) closePanel(); render(); };
ACT.theme = el => setLook({theme: el.dataset.id});
ACT.preset = el => {
  const p = el.dataset.own ? look.mine[el.dataset.id] : {preset: el.dataset.id, blocks: PRESETS[el.dataset.id].blocks};
  setLook({preset: p.preset, blocks: p.blocks});
  if (!NODE.on && state.page !== 'home') location.hash = '#home';
};
ACT.block = el => setLook({blocks: el.checked ? [...look.blocks, el.dataset.id] : look.blocks.filter(b => b !== el.dataset.id)});
const moveBlock = by => el => {
  const list = [...look.blocks], i = list.indexOf(el.dataset.id);
  if (!list[i + by]) return;
  [list[i], list[i + by]] = [list[i + by], list[i]];
  setLook({blocks: list});
};
ACT['block-up'] = moveBlock(-1);
ACT['block-down'] = moveBlock(1);
ACT.keep = () => { setLook({mine: [...look.mine, {name: `My preset ${look.mine.length + 1}`, preset: look.preset, blocks: look.blocks}]}); toast('Saved with your presets.'); };
ACT.forget = () => setLook({mine: look.mine.filter(p => p.preset !== look.preset || p.blocks.join() !== look.blocks.join())});
ACT.pin = el => setLook({hidden: el.checked ? look.hidden.filter(k => k !== el.dataset.id) : [...look.hidden, el.dataset.id]});

// ---- the side panel
// Opening or closing one changes the address, so Back closes it.
const openPanel = (kind, id) => { lookOpen = false; location.hash = routeHash(state.page, {kind, id}); };
const closePanel = () => { location.hash = routeHash(state.page, null); };
// Opened with the keyboard, a panel takes the focus and gives it back.
let opener = null;
ACT.open = el => {
  opener = el.matches(':focus-visible') ? el : null;
  openPanel(el.dataset.kind, el.dataset.id);
  if (opener) setTimeout(() => $('panel').querySelector('.x')?.focus(), 60);
};
ACT.close = () => {
  if (lookOpen) { lookOpen = false; render(); } else closePanel();
  opener?.focus();
  opener = null;
};
const panelLink = (kind, id, text) => h('a', {class: 'jump', href: routeHash(state.page, {kind, id})}, text);
const PANELS = {node: pcPanel, job: jobPanel, module: modulePanel, add: addPanel, talk: talkPanel};
function renderPanel() {
  const panel = $('panel');
  const content = lookOpen ? ['Look', lookPanel()] : state.panel ? PANELS[state.panel.kind](state.panel.id) : null;
  panel.hidden = !content;
  if (!content) { panel.replaceChildren(); return; }
  const [title, body, vars] = content;
  const key = lookOpen ? 'look' : `${state.panel.kind}/${state.panel.id}`;
  morphChildren(panel, h('aside', null, h('div', {'data-key': key, vars}, h('div', {class: 'panel-top'}, typeof title === 'string' ? h('h2', null, title) : title,
    btn('×', 'close', {'aria-label': 'Close'}, 'x')), body)));
}

// ---- find or do anything
function findItems() {
  const go = hash => () => { location.hash = hash; };
  const out = Object.entries(PAGES).map(([id, [label]]) => ({label, hint: 'page', run: go(`#${id}`)}));
  for (const p of views().pages) out.push({label: p.title, hint: `${p.module}`, run: go(`#${p.key}`)});
  for (const d of state.status?.world?.devices ?? []) {
    const name = d.name || d.node_id;
    out.push({label: name, hint: 'node', run: go(routeHash('pcs', {kind: 'node', id: d.node_id}))},
      {label: `Rename ${name}`, hint: `eef nodes rename ${d.node_id} "…"`, run: () => { location.hash = '#pcs'; setTimeout(() => startRename('node', d.node_id, name), 50); }},
      {label: `Message ${name}`, hint: `eef chat send --to ${d.node_id} "…"`, run: () => goTalk(`pc:${d.node_id}`)});
  }
  for (const g of state.graphs.filter(g => !isNotice(g))) out.push({label: g.graph_id, hint: `job, ${words(g.status)}`, run: go(routeHash('jobs', {kind: 'job', id: g.graph_id}))});
  for (const id of new Set((state.status?.models ?? []).map(m => m.model_id))) out.push({label: id, hint: `eef models run ${id} "…"`, run: go('#models')});
  out.push({label: 'Add a node', hint: 'eef invites create', run: go('#pcs/add/pc')}, {label: 'Send a notice', hint: 'eef notify --title "…"', run: go('#notices')});
  for (const [id, p] of Object.entries(PRESETS)) out.push({label: `${p.name} look`, hint: 'preset', run: () => setLook({preset: id, blocks: p.blocks})});
  for (const [id, name] of Object.entries(THEMES)) out.push({label: `${name} colours`, hint: 'theme', run: () => setLook({theme: id})});
  return out;
}
function searchBox() {
  const input = $('search'), list = $('results');
  let found = [];
  const show = () => {
    found = matchItems(findItems(), input.value);
    list.replaceChildren(...found.map((item, i) => {
      const b = h('button', {type: 'button', class: i === 0 ? 'first' : ''}, h('span', null, item.label), h('code', null, item.hint));
      hear(b, 'click', () => pick(item));
      return b;
    }));
    list.hidden = !found.length;
  };
  const pick = item => { input.value = ''; show(); input.blur(); item.run(); };
  hear(input, 'input', show);
  hear(input, 'keydown', e => {
    if (e.key === 'Enter' && found[0]) { e.preventDefault(); pick(found[0]); }
    if (e.key === 'Escape') { input.value = ''; show(); input.blur(); e.stopPropagation(); }
  });
  hear(input, 'blur', () => setTimeout(() => { list.hidden = true; }, 200));
  hear(input, 'focus', show);
}
const words = text => String(text ?? '').replaceAll('_', ' ');
const dateTime = ms => new Date(ms).toLocaleString([], {day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit', hour12: false});
const clock = (ms, seconds = false) => new Date(ms).toLocaleTimeString([], {hour: '2-digit', minute: '2-digit', ...(seconds ? {second: '2-digit'} : {}), hour12: false});

// ---- renaming in place
// A name is a button; pressing it swaps in a field. Enter saves, Esc leaves.
let renaming = null;
function startRename(kind, id, name) {
  renaming = {kind, id, name};
  render();
  const field = document.querySelector('#view input.rename') ?? document.querySelector('#panel input.rename');
  field?.focus();
  field?.select();
}
function nameOf(kind, id, name) {
  if (renaming?.kind === kind && renaming.id === id) return h('input', {class: 'rename', 'data-key': `rename-${id}`, value: renaming.name, maxlength: 64, 'aria-label': 'New name', 'data-kind': kind, 'data-id': id});
  return h('button', {type: 'button', class: 'title', 'data-key': `name-${id}`, title: 'Rename', 'data-do': 'rename', 'data-kind': kind, 'data-id': id, 'data-name': name}, name);
}
ACT.rename = el => startRename(el.dataset.kind, el.dataset.id, el.dataset.name);
async function endRename(field, save) {
  if (!renaming) return;
  const {kind, id, name} = renaming, next = field.value.trim();
  renaming = null;
  try {
    // An empty name brings back the one the node came with; a group needs one.
    if (save && next !== name && (next || kind === 'node')) {
      if (kind === 'node') {
        await post('/api/commands/node-names', next ? {node_id: id, name: next} : {node_id: id});
        const device = deviceOf(id);
        if (device) device.name = next || device.node_name || device.name;
      } else {
        await changeGroups({rename: {id, name: next}});
      }
      toast(next ? `Renamed to ${next}.` : 'Back to the name it came with.');
    }
  } catch (error) { toast(error.message, 'bad'); }
  field.blur();
  render();
}
addEventListener('keydown', event => {
  if (!event.target.matches?.('input.rename')) return;
  if (event.key === 'Enter') endRename(event.target, true);
  if (event.key === 'Escape') { event.stopPropagation(); endRename(event.target, false); }
}, true);
addEventListener('focusout', event => { if (event.target.matches?.('input.rename')) endRename(event.target, true); });

// ---- shared pieces
const pcLabel = d => [ring(), h('span', {class: 'pcname'}, d.name || d.node_id)];
const devicesNow = () => state.status?.world?.devices ?? [];
const hubName = () => state.status?.coordinator?.pc;
const isHub = d => Boolean(hubName()) && (d.specs?.hostname === hubName() || d.name === hubName());
const runningOn = id => state.graphs.filter(g => g.status === 'running' && !isNotice(g)).flatMap(g => (g.parts ?? [])
  .filter(p => p.status === 'running' && placedOn(p) === id).map(p => ({job: g.graph_id, part: p.part_id})));
// A node says before it goes. One that is not back after five minutes is offline.
const goes = d => { const l = d.leaving, now = Date.now(); if (!l || now > l.at_ms + 300000) return null;
  return l.why === 'stop' || l.why === 'windows' ? (d.connected ? {stop: 'closing', windows: 'shutting down'}[l.why] : null) : d.connected && l.at_ms > now + 5000 ? 'restarts soon' : l.why === 'update' ? 'updating' : 'restarting'; };
const stateText = d => {
  const trust = trustOf(d.node_id);
  return [isHub(d) ? 'coordinator' : null, goes(d) ?? (!d.connected ? 'offline' : trust.busy ? busyWord(trust.busy_reasons) : 'free'), trust.trust === 'borrowed' ? 'borrowed' : null].filter(Boolean).join(', ');
};
const stateWord = d => { const w = busyWord(trustOf(d.node_id).busy_reasons); return w === 'in use' ? 'in use by the person there' : w; };
const stateMark = d => h('span', {class: `state${!d.connected ? ' gone' : trustOf(d.node_id).busy ? ' inuse' : ''}`}, stateText(d));
function useBar(value, text = value === null ? '–' : `${Math.round(value * 100)}%`) {
  return h('span', {class: 'use'}, value === null ? null : h('i', {class: 'bar'}, h('b', {vars: {width: `${Math.min(100, value * 100)}%`}})), text);
}
function tableOf(heads, rows, none) {
  return h('div', {class: 'scroll'}, h('table', null, h('thead', null, h('tr', null, heads.map(t => h('th', null, t)))),
    h('tbody', null, rows.length ? rows : h('tr', null, h('td', {colspan: heads.length, class: 'dim'}, none)))));
}
const openRow = (kind, id, props, ...cells) => h('tr', {'data-key': id, 'data-do': 'open', 'data-kind': kind, 'data-id': id, tabindex: 0,
  ...props, class: `open ${props?.class ?? ''}${state.panel?.kind === kind && state.panel.id === id ? ' on' : ''}`}, ...cells);
const segment = (act, list, value) => h('div', {class: 'seg'}, list.map(([v, text]) => h('button', {type: 'button', 'data-do': act, 'data-id': v, 'aria-pressed': String(v === value)}, text)));

// ---- Home
const HALF = ['pcs', 'chart', 'act'];
let chartKey = 'cpu';
const BLOCK_VIEWS = {
  line: () => {
    const [title, under] = state.status ? sentence(state.status, state.trust, state.graphs) : ['Connecting…', ''];
    const mark = logo(400);
    mark.paint(1);
    return h('section', {class: 'line'}, h('div', null, h('h1', null, title), h('p', null, under)), mark.mark);
  },
  figs: () => {
    const all = devicesNow(), online = all.filter(d => d.connected);
    const jobs = state.graphs.filter(g => g.status === 'running' && !isNotice(g)).length;
    return h('div', {class: 'figs'}, [[`${online.length} of ${all.length}`, 'nodes online'], [jobs, `job${jobs === 1 ? '' : 's'} running`],
      [online.filter(d => !trustOf(d.node_id).busy).length, 'nodes free for work'], [(state.status?.models ?? []).filter(m => m.status === 'loaded').length, 'models loaded']]
      .map(([n, text]) => h('div', null, h('b', null, String(n)), h('span', null, text))));
  },
  pcs: () => h('section', null, h('h3', null, 'Nodes'), devicesNow().length ? h('ul', {class: 'plist'}, devicesNow().map(d => {
    const jobs = [...new Set(runningOn(d.node_id).map(r => r.job))];
    return h('li', {'data-key': d.node_id, vars: pcVars(d.node_id), class: d.connected ? '' : 'away', 'data-do': 'open', 'data-kind': 'node', 'data-id': d.node_id, tabindex: 0},
      h('span', {class: 'who'}, ring(), nameOf('node', d.node_id, d.name || d.node_id)),
      h('span', {class: 'doing'}, goes(d) ? goes(d) : !d.connected ? 'offline' : jobs.length ? jobs.map(j => h('span', {class: 'job'}, dot(j), j)) : trustOf(d.node_id).busy ? stateWord(d) : 'free'),
      d.connected ? useBar(useOf(d).cpu[0]) : h('span'));
  })) : empty('No node has joined yet. Add one from the Nodes page.')),
  tracks: () => tracks(),
  map: () => h('section', null, networkMap()),
  chart: () => h('section', null, h('div', {class: 'head'}, h('h3', null, 'Last 10 minutes'),
    segment('chart', [['cpu', 'CPU'], ['gpu', 'GPU'], ['ram', 'Memory']], chartKey)), pcLines(chartKey)),
  act: () => h('section', null, h('h3', null, 'Activity'), feedList(state.feed.slice(-8).reverse(), 'Nothing yet. Joins, jobs and notices show up here.')),
};
const feedList = (lines, none) => h('ol', {class: 'feed'}, lines.length ? lines.map(([ms, text]) => h('li', null, h('span', {class: 'num'}, clock(ms)), h('span', null, text))) : h('li', {class: 'dim'}, none));
ACT.chart = el => { chartKey = el.dataset.id; render(); };
function pcLines(key) {
  const now = Date.now(), online = devicesNow().filter(d => series(d.node_id, key).length);
  const plot = svg('svg', {viewBox: '0 0 600 150', preserveAspectRatio: 'none', class: 'chart many'});
  for (const d of online) {
    const path = svg('path', {d: linePath(series(d.node_id, key), 600, 146, now, HISTORY_SPAN_MS)});
    path.style.stroke = colourOf(d.node_id);
    plot.append(path);
  }
  return [plot, h('div', {class: 'names'}, online.length ? online.map(d => h('span', {vars: pcVars(d.node_id)}, h('i'), d.name || d.node_id)) : dim('No readings yet.'))];
}
function homePage() {
  const extra = views().blocks, out = [];
  const shown = look.blocks.filter(b => BLOCK_VIEWS[b] || extra.some(x => x.key === b));
  const half = b => HALF.includes(b) || b.startsWith('m/') || (b === 'map' && look.preset === 'console');
  let open = false;
  shown.forEach((b, i) => {
    const own = extra.find(x => x.key === b);
    const el = own ? h('section', null, h('h3', null, own.title), moduleFrame(own)) : BLOCK_VIEWS[b]();
    el.dataset.key = `block-${b}`;
    const pair = half(b) && (open || (shown[i + 1] && half(shown[i + 1])));
    if (pair) el.classList.add('half');
    if (pair && open) el.classList.add('second');
    open = pair && !open;
    out.push(el);
  });
  return h('div', {class: 'page home'}, out.length ? out : h('section', {class: 'line'}, h('div', null, h('h1', null, 'An empty page'), h('p', null, 'Add blocks from Look.'))));
}

// ---- the timeline
// A row per PC. Parts of jobs are blocks in the job's colour, hatching shows
// when someone was using the PC, dashed blocks are still to come.
const line_ = {span: 900, back: 0};
ACT.span = el => { line_.span = Number(el.dataset.id); line_.back = 0; render(); };
ACT.now = () => { line_.back = 0; render(); };
function tracks() {
  const now = Date.now(), span = line_.span * 1000, from = now - line_.back - span * 0.72, to = from + span;
  const at = t => ((t - from) / span) * 100;
  const rows = timelineBlocks(state.graphs, now, span / 18), busy = busySpans(state.events, state.trust);
  const picked = state.panel?.kind === 'job' ? state.panel.id : null;
  const step = {300: 60000, 900: 180000, 3600: 600000}[line_.span];
  const ruler = h('div', {class: 'time', id: 'ruler'});
  for (let t = Math.ceil(from / step) * step; t < to; t += step) if (Math.abs(at(t) - at(now)) > (innerWidth > 900 ? 5 : 22) && at(t) > 2 && at(t) < 98) ruler.append(h('span', {vars: {left: `${at(t)}%`}}, clock(t)));
  const row = d => {
    const id = d.node_id, blocks = (rows[id] ?? []).filter(b => b.to > from && b.from < to), lanes = Math.max(1, ...blocks.map(b => b.lane + 1));
    const time = h('div', {class: 'time', 'data-drag': ''});
    const load = svg('svg', {class: 'load', viewBox: '0 0 600 100', preserveAspectRatio: 'none'});
    const cpu = series(id, 'cpu').filter(([ms]) => ms >= from && ms <= to);
    if (cpu.length > 1) load.append(svg('path', {d: `M${(at(cpu[0][0]) * 6).toFixed(1)} 100${cpu.map(([ms, v]) => `L${(at(ms) * 6).toFixed(1)} ${(100 - v * 0.92).toFixed(1)}`).join('')}V100Z`}));
    time.append(load);
    (busy[id] ?? []).forEach(([a, b]) => {
      const left = Math.max(0, at(a)), right = Math.min(100, at(b ?? now));
      if (right > left) time.append(h('div', {class: 'inuse', 'data-key': `use-${a}`, vars: {left: `${left}%`, width: `${right - left}%`}}, right - left > 9 ? h('span', null, 'in use') : null));
    });
    for (const b of blocks) {
      const left = Math.max(-1, at(b.from)), width = Math.max(0.35, Math.min(101, at(b.to)) - left);
      const label = `${b.job}: ${b.part} on ${d.name || id}${b.about ? ', times are approximate' : ''}`;
      time.append(h('button', {type: 'button', class: `blk ${b.state}${picked === b.job ? ' pick' : picked ? ' fade' : ''}`, 'data-key': b.key, 'data-do': 'open', 'data-kind': 'job', 'data-id': b.job,
        'data-part': b.part, 'data-needs': b.needs.join(' '), title: label, 'aria-label': label,
        vars: {'--c': jobColour(b.job), left: `${left}%`, width: `${width}%`, '--lane-at': b.lane, '--lanes': lanes}}, width > 4 ? [b.job, h('small', null, ` ${b.part}${b.moved ? ', moved' : ''}`)] : null));
    }
    const use = useOf(d), meter = (label, v) => h('span', {class: 'tmeter'}, label, h('i', {class: 'bar'}, h('b', {vars: {width: `${(v ?? 0) * 100}%`}})), h('span', null, v === null ? '–' : `${Math.round(v * 100)}%`));
    return h('div', {class: `trk${d.connected ? '' : ' off'}${state.panel?.id === id ? ' sel' : ''}`, 'data-key': id, vars: pcVars(id)},
      h('div', {class: 'name', 'data-do': 'open', 'data-kind': 'node', 'data-id': id, tabindex: 0}, ring(), h('b', {class: 'title'}, d.name || id), h('small', null, stateText(d)),
        d.connected ? [meter('CPU', use.cpu[0]), use.gpu[0] === null ? null : meter('GPU', use.gpu[0])] : null), time);
  };
  const nowAt = at(now);
  return h('section', {class: 'tl'}, h('div', {class: 'head'}, h('h3', null, 'Timeline'), line_.back ? btn('Back to now', 'now') : null, segment('span', [['300', '5 min'], ['900', '15 min'], ['3600', '1 hour']], String(line_.span))),
    h('div', {class: 'tracks', id: 'tracks'}, h('div', {class: 'trk ruler'}, h('div'), ruler), devicesNow().length ? devicesNow().map(row) : h('p', {class: 'empty pad'}, 'No node has joined yet.'),
      nowAt >= 0 && nowAt <= 100 ? h('div', {class: 'nowline', 'data-key': 'now', vars: {'--at': nowAt / 100}}) : null, (() => { const w = svg('svg', {id: 'wires', 'data-async': ''}); return w; })()));
}
// Lines from each part of the picked job to the parts that wait for it,
// drawn over the finished layout.
function drawWires() {
  const layer = $('wires');
  if (!layer) return;
  const box = $('ruler').getBoundingClientRect();
  layer.style.left = `${$('ruler').parentNode.firstChild.offsetWidth}px`;
  const blocks = [...document.querySelectorAll('#tracks .blk.pick')].map(el => ({part: el.dataset.part, needs: el.dataset.needs.split(' '), r: el.getBoundingClientRect()}));
  layer.replaceChildren(...blocks.flatMap(b => blocks.filter(a => b.needs.includes(a.part) && a.r.left <= b.r.left).map(a => {
    const x1 = a.r.right - box.left, y1 = a.r.top + a.r.height / 2 - box.bottom, x2 = b.r.left - box.left, y2 = b.r.top + b.r.height / 2 - box.bottom, m = Math.max(7, (x2 - x1) / 2);
    return svg('path', {d: `M${x1} ${y1}C${x1 + m} ${y1} ${x2 - m} ${y2} ${x2} ${y2}`});
  })));
}
// Drag the timeline sideways to look back.
addEventListener('pointerdown', event => {
  const time = event.target.closest?.('[data-drag]');
  if (!time || event.button) return;
  const start = event.clientX, back = line_.back;
  let moved = false;
  const move = e => {
    if (Math.abs(e.clientX - start) > 5) moved = true;
    if (moved) { line_.back = Math.max(0, back + ((e.clientX - start) / time.clientWidth) * line_.span * 1000); render(); }
  };
  const up = () => {
    removeEventListener('pointermove', move);
    removeEventListener('pointerup', up);
    removeEventListener('pointercancel', up);
    if (moved) addEventListener('click', e => { e.stopPropagation(); e.preventDefault(); }, {capture: true, once: true});
  };
  addEventListener('pointermove', move);
  addEventListener('pointerup', up);
  addEventListener('pointercancel', up);
});

// ---- the map
const short = name => name.length > 22 ? `${name.slice(0, 21)}…` : name;
function networkMap() {
  const wide = innerWidth > 700 ? 1000 : 560, {hub, spots} = mapLayout(devicesNow(), hubName(), wide, 440);
  const map = svg('svg', {viewBox: `0 0 ${wide} 440`, class: 'map', role: 'img', 'aria-label': 'Map of the nodes in this network'});
  for (const {device: d, x, y} of spots) {
    const words_ = linkWords(trustOf(d.node_id).link, d.connected);
    const wire = svg('line', {x1: hub.x, y1: hub.y, x2: x, y2: y, class: words_ === 'poor' ? 'poor' : d.connected ? '' : 'gone', 'data-key': `wire-${d.node_id}`});
    wire.style.setProperty('--pc', colourOf(d.node_id));
    map.append(wire);
    if (runningOn(d.node_id).length) {
      const move = svg('circle', {r: 7, class: 'move', 'data-key': `move-${d.node_id}`});
      move.append(svg('animateMotion', {dur: '2s', repeatCount: 'indefinite', path: `M${hub.x} ${hub.y}L${x} ${y}`}));
      map.append(move);
    }
  }
  for (const {device: d, x, y, r} of [{...hub, r: 44}, ...spots.map(s => ({...s, r: 30}))]) {
    const g = svg('g', {class: d && !d.connected ? 'gone' : '', 'data-key': `pc-${d?.node_id ?? 'hub'}`, ...(d ? {'data-do': 'open', 'data-kind': 'node', 'data-id': d.node_id} : {})});
    if (d) g.style.setProperty('--pc', colourOf(d.node_id));
    const rtt = trustOf(d?.node_id).link?.rtt_ms;
    g.append(svg('circle', {cx: x, cy: y, r}), svgText({x, y: y > 220 ? y + r + 24 : y - r - 13}, short(d?.name || d?.node_id || hubName() || 'coordinator')),
      svgText({x, y: y + 5, class: 't2'}, r === 44 ? 'hub' : !d.connected ? 'off' : Number.isFinite(rtt) ? `${Math.round(rtt)} ms` : '–'));
    map.append(g);
  }
  return map;
}
function networkPage() {
  const page = h('div', {class: 'page'}), devices = devicesNow(), others = devices.filter(d => !isHub(d));
  const ms = v => Number.isFinite(v) ? `${Math.round(v)} ms` : '–';
  page.append(devices.length ? networkMap() : empty('No node has joined yet.'));
  page.append(h('h2', null, 'Links'), tableOf(['Link to', 'Quality', 'Ping', 'Slowest 5%', 'Varies by', 'Lost', 'Last 10 minutes'], others.map(d => {
    const link = trustOf(d.node_id).link, quality = linkWords(link, d.connected), rtt = state.history[d.node_id]?.rtt ?? [], top = Math.max(1, ...rtt.map(p => p[1]));
    const spark = svg('svg', {viewBox: '0 0 150 30', preserveAspectRatio: 'none', class: 'spark'});
    spark.append(svg('path', {d: linePath(rtt.map(([t, v]) => [t, (v / top) * 100]), 150, 28, Date.now(), HISTORY_SPAN_MS)}));
    return openRow('node', d.node_id, {class: d.connected ? '' : 'away', vars: pcVars(d.node_id)}, h('th', null, pcLabel(d)), h('td', null, h('span', {class: quality === 'poor' ? 'warn' : ''}, quality)),
      h('td', null, ms(link?.rtt_ms)), h('td', null, ms(link?.rtt_p95_ms)), h('td', null, ms(link?.jitter_ms)), h('td', null, link ? `${link.loss_percent}%` : '–'), h('td', null, spark));
  }), 'No other node has joined, so there is no link to measure yet.'),
  smallP('Measured with the coordinator’s own pings over the last few minutes. Good is under 60 ms with nothing lost; poor is over 150 ms or 2% lost. Speed is not measured.'));
  page.append(h('div', {class: 'two'}, h('section', null, h('h2', null, 'How each node connects'), tableOf(['Node', 'Address', 'State'], devices.map(d => h('tr', {'data-key': d.node_id, vars: pcVars(d.node_id)}, h('th', null, pcLabel(d)),
    h('td', null, d.network?.advertised_address ?? 'not reported'), h('td', null, d.connected ? `online${d.connected_since_ms ? ` since ${dateTime(d.connected_since_ms)}` : ''}` : 'offline'))), 'No node yet.')),
  h('section', null, h('h2', null, 'Joining and leaving'), feedList(state.feed.filter(([, text]) => /joined|left|coordinator/.test(text)).slice(-10).reverse(), 'Nothing seen yet.'))));
  return page;
}

// ---- PCs
let groupBy = 'none';
const ratingOf = id => (state.ratings?.nodes ?? []).find(r => r.node_id === id);
const groupList = () => state.groups?.groups?.groups ?? [];
async function readGroups() {
  const [groups, ratings] = await Promise.all([get('/api/commands/node-groups').catch(() => null), get('/api/commands/node-ratings').catch(() => null)]);
  state.groups = groups ?? state.groups;
  state.ratings = ratings ?? state.ratings;
}
async function changeGroups(change) {
  const reply = await send('POST', '/api/commands/node-groups', change);
  state.groups = {...state.groups, groups: reply.groups};
  render();
}
ACT.by = el => { groupBy = el.value; render(); };
ACT['new-group'] = async () => {
  const taken = groupList().map(g => g.id);
  let n = 1;
  while (taken.includes(`group-${n}`)) n += 1;
  await changeGroups({create: {id: `group-${n}`, name: 'New group'}});
  startRename('group', `group-${n}`, 'New group');
};
ACT['delete-group'] = async el => {
  const g = groupList().find(x => x.id === el.dataset.id);
  if (!g || !confirm(`Delete the group ${g.name}? Its nodes stay; its settings go.`)) return;
  await changeGroups({delete: {id: g.id}});
};
// A group can let its PCs work without asking.
const joins = async to => (await get('/api/commands/roles').catch(() => 0))?.group_permissions?.[to]?.work !== 'allow' || confirm('Nodes in this group run work without asking you. Go on?');
ACT.member = async el => {
  const {id, node} = el.dataset, on = el.checked;
  if (on && !await joins(id)) el.checked = false;
  else await changeGroups({[on ? 'add' : 'remove']: {id, node}});
};
function pcsPage() {
  const devices = devicesNow(), heads = ['Name', 'State', 'CPU', 'GPU', 'GPU temp', 'Memory', 'Disk free', 'Strength'];
  const row = (d, section) => {
    const use = useOf(d), t = d.telemetry ?? {}, sp = d.specs ?? {}, on = d.connected;
    return openRow('node', d.node_id, {'data-key': `${section.id}/${d.node_id}`, vars: pcVars(d.node_id), class: on ? '' : 'away', draggable: groupBy === 'mine' ? 'true' : null, 'data-from': section.own ? section.id : ''},
      h('th', null, ring(), nameOf('node', d.node_id, d.name || d.node_id), h('small', null, t.gpus?.gpus?.[0]?.name || t.adapters?.[0]?.name || sp.gpu_model || 'graphics not reported')),
      h('td', null, stateMark(d)), h('td', null, on ? useBar(use.cpu[0]) : '–'), h('td', null, on ? useBar(use.gpu[0]) : '–'), h('td', null, on ? use.temp[1].replace('°', ' °') : '–'),
      h('td', null, on && t.ram_total_bytes ? `${(t.ram_used_bytes / 1024 ** 3).toFixed(1)} of ${gb(t.ram_total_bytes)}` : '–'), h('td', null, Number.isFinite(t.disk_free_gb) ? `${t.disk_free_gb} GB` : '–'),
      h('td', null, TIERS[ratingOf(d.node_id)?.tier]?.[0] ?? '–'));
  };
  const sections = pcSections(groupBy, devices, groupList(), state.ratings?.nodes);
  return h('div', {class: 'page'}, h('div', {class: 'head'},
    inline('Group by', h('select', {'data-on': 'by'}, options([['none', 'nothing'], ['mine', 'my groups'], ['strength', 'strength, rated by eef']], groupBy))),
    groupBy === 'mine' ? btn('New group', 'new-group') : null, btn('Add a node', 'open', {'data-kind': 'add', 'data-id': 'pc'}, 'btn main')),
  tableOf(heads, sections.flatMap(s => [
    s.flat ? null : h('tr', {class: 'group', 'data-key': `g-${s.id}`, 'data-drop': s.own ? s.id : s.id === '' ? '-' : null}, h('th', {colspan: heads.length}, s.own ? nameOf('group', s.id, s.name) : h('b', null, s.name),
      ' ', dim(s.hint ?? (s.list.length ? '' : 'drag a node here')), s.own ? btn('Delete', 'delete-group', {'data-id': s.id}, 'mini-btn right') : null)),
    ...s.list.map(d => row(d, s))]).filter(Boolean), 'No node has joined yet. Press Add a node.'),
  smallP(`Click a name to rename it, or a row for everything about that node.${groupBy === 'mine' ? ' Drag a row onto a group to move it there.' : ''}`));
}
let dragged = null;
addEventListener('dragstart', e => {
  const row = e.target.closest?.('tr[draggable]');
  if (!row) return;
  dragged = {node: row.dataset.id, from: row.dataset.from};
  e.dataTransfer.effectAllowed = 'move';
  e.dataTransfer.setData('text/plain', dragged.node);
});
const dropOn = e => dragged && e.target.closest?.('tr[data-drop]');
addEventListener('dragover', e => {
  const over = dropOn(e);
  for (const el of document.querySelectorAll('tr.over')) if (el !== over) el.classList.remove('over');
  if (over) { e.preventDefault(); over.classList.add('over'); }
});
addEventListener('drop', async e => {
  const over = dropOn(e);
  if (!over) return;
  e.preventDefault();
  over.classList.remove('over');
  const {node, from} = dragged, to = over.dataset.drop;
  if (to === from) return;
  try {
    if (!await joins(to)) return;
    if (to !== '-') await changeGroups({add: {id: to, node}});
    if (from) await changeGroups({remove: {id: from, node}});
  } catch (error) { toast(error.message, 'bad'); }
});
addEventListener('dragend', () => { dragged = null; });

ACT.busy = async el => {
  const id = el.dataset.id, on = el.dataset.on_ === 'yes';
  const reply = await post('/api/commands/node/busy', {schema_version: 1, node_id: id, command: on ? {clear: {}} : {set: {mode: 'busy', reason: 'asked from the dashboard'}}});
  told(reply, on ? 'Marked as free. eef may use it again.' : 'Marked as busy. Its work moves to a free node.');
  refresh();
};
ACT.tier = async el => {
  const id = el.dataset.id;
  await post('/api/commands/node-ratings', el.value ? {set: {node_id: id, tier: el.value}} : {clear: {node_id: id}});
  await readGroups();
  render();
};
ACT.recheck = async el => told(await manage(el.dataset.id, 'recheck_backends'), 'Checking. It shows here in a few seconds.');
function pcPanel(id) {
  const d = deviceOf(id);
  if (!d) return ['This PC', empty('This PC is no longer listed.')];
  const trust = trustOf(id), t = d.telemetry ?? {}, sp = d.specs ?? {}, use = useOf(d), held = t.local_usage?.override, card = t.gpus?.gpus?.[0];
  const rating = ratingOf(id), [strength, why] = ratingText(rating), rtt = trust.link?.rtt_ms;
  const usage = usageRows(t.local_usage), models = modelsByNode(state.status).find(g => g.node_id === id)?.models ?? [];
  const facts = [['system', [sp.platform, sp.hostname].filter(Boolean).join(', ')], ['processor', sp.cpu_name?.trim() ? `${sp.cpu_name.trim()}, ${sp.cpu_cores ?? '?'} threads` : null],
    ['graphics', gpuText(t.gpus) ?? (t.adapters?.map(a => a.name).join(', ') || sp.gpu_model)], ['video memory', card?.vram_total_mb ? `${(card.vram_used_mb / 1024).toFixed(1)} of ${(card.vram_total_mb / 1024).toFixed(1)} GB` : null],
    ['cuda', cudaText(t.gpus)], ['memory', t.ram_total_bytes ? `${gb(t.ram_used_bytes)} of ${gb(t.ram_total_bytes)}` : null], ['disk', Number.isFinite(t.disk_free_gb) ? `${t.disk_free_gb} GB free` : null],
    ['displays', displayText(t.displays ?? trust.displays)], ['model backends', backendText(t.backends)], ['address', d.network?.advertised_address], ['link', linkText(trust.link)],
    ['gets work', trust.schedulable === false ? 'only when a job names it' : trust.schedulable ? 'yes' : null],
    ['last heard', ago(d.last_seen_ms ?? t.received_ms, Date.now())], ['own name', d.node_name && d.node_name !== d.name ? d.node_name : null], ['id', id]];
  return [h('div', {class: 'who grow'}, ring(), nameOf('node', id, d.name || id)), [
    dimP(stateText(d), trust.busy && !held && trust.busy_reasons?.length ? ` (${words(trust.busy_reasons.join(', '))})` : ''),
    h('div', {class: 'three'}, [[use.cpu[1], 'CPU'], [use.gpu[1], 'GPU'], [Number.isFinite(rtt) ? `${Math.round(rtt)} ms` : '–', 'ping']].map(([v, k]) => h('div', null, h('b', null, d.connected ? v : '–'), k))),
    d.connected ? [actsRow(btn(held?.mode === 'busy' ? 'Mark as free' : 'Mark as busy', 'busy', {'data-id': id, 'data-on_': held?.mode === 'busy' ? 'yes' : 'no'}, 'btn main'),
      isHub(d) ? null : btn('Message', 'message', {'data-id': id})),
    smallP(held ? `Set to ${held.mode} by ${words(held.set_by)}${held.reason ? `: ${held.reason}` : ''}.` : 'Work on it moves to a free node when you need it.')] : null,
    trust.trust ? inline('This PC is', h('select', {'data-on': 'trust', 'data-id': id}, options([['mine', 'mine'], ['borrowed', 'borrowed']], trust.trust === 'borrowed' ? 'borrowed' : 'mine'))) : null,
    trust.trust === 'borrowed' ? smallP('eef gives it work only when a job names it, and it never controls your nodes.') : null,
    h('h3', null, 'Strength'), h('p', null, strength), smallP(why),
    inline('Set by', h('select', {'data-on': 'tier', 'data-id': id}, options([['', 'eef'], ...Object.entries(TIERS).map(([v, [name]]) => [v, `me: ${name.toLowerCase()}`])], rating?.source === 'owner' ? rating.override?.tier ?? rating.override ?? rating.tier : ''))),
    h('h3', null, 'Working on'), listOf(runningOn(id).map(r => h('li', null, dot(r.job), panelLink('job', r.job, r.job), dim(r.part))), runningOn(id).length ? null : h('li', {class: 'dim'}, 'Nothing right now')),
    h('h3', null, 'Groups'), groupList().length ? groupList().map(g => h('label', {class: 'tick'}, h('input', {type: 'checkbox', 'data-on': 'member', 'data-id': g.id, 'data-node': id, checked: (g.members ?? []).includes(id)}), g.name))
      : smallP('No groups yet. Make one on the Nodes page.'),
    h('h3', null, 'Last 10 minutes'), pcChart(`panel:${id}`, id),
    usage.length ? [h('h3', null, 'Own use against the busy limits'), usage.map(([label, text, v, limit]) => h('div', {class: 'meter'}, h('span', {class: 'k'}, label),
      h('div', {class: `limit${v !== null && limit !== null && v >= limit ? ' over' : ''}`}, h('i', {vars: {width: `${Math.min(100, (v ?? 0) * 100)}%`}}), limit === null ? null : h('b', {vars: {left: `${limit * 100}%`}})), num(text)))] : null,
    h('h3', null, 'Details'), facts.filter(([, v]) => v).map(([k, v]) => line(k, v)),
    line('models', models.map(m => m.id).join(', ') || 'none'), line('can do', (d.capabilities ?? []).filter(c => !c.startsWith('pipeline.')).map(capabilityName).join(', ') || 'nothing reported'),
    isHub(d) ? null : h('details', {'data-key': 'pair'}, h('summary', null, 'Pair it again'), smallP('For a PC that was installed again or still uses the old shared key. This makes an invite only this PC can use, and its new sign-in replaces the old one.'),
      btn('Make an invite for it', 'pair-again', {'data-id': id}, 'chip')),
    d.connected ? [btn('Check model backends again', 'recheck', {'data-id': id}, 'chip'),
      h('details', {'data-key': 'own-settings'}, h('summary', null, 'Settings on this PC'), configureForm(d)),
      h('details', {'data-key': 'restart'}, h('summary', null, 'Restart it, end a program, or use its mouse'), disruptiveForm(d))] : null,
  ], pcVars(id)];
}
async function readInvites() {
  // The older code is refused where the shared key only works on this PC.
  const applied = (await get('/api/commands/credentials').catch(() => null))?.applied_policy;
  state.oldCode = applied?.allow_legacy === true && applied.legacy_this_pc_only !== true;
  try { state.invites = await get('/api/commands/invites'); } catch (error) { state.invites = {error: error.message}; }
}
const inviteDo = async command => {
  const {runtime_id} = await get('/api/commands/invites');
  return state.invites = await post('/api/commands/invites', {schema_version: 1, expected_runtime_id: runtime_id, command});
};
async function makeInvite(fields) {
  const {created, code} = await inviteDo({operation: 'create', ...fields});
  state.invite = {...created, code};
  render();
}
ACT.invite = () => {
  const {label, minutes, addresses} = Object.fromEntries(new FormData(document.querySelector('.invite-form')));
  return makeInvite({minutes: Number(minutes), addresses: addresses.split(/[\s,]+/).filter(Boolean), ...(label.trim() ? {label: label.trim()} : {})});
};
ACT['cancel-invite'] = async el => {
  await inviteDo({operation: 'cancel', id: el.dataset.id});
  if (state.invite?.invite_id === el.dataset.id) state.invite = null;
  render();
};
ACT['pair-again'] = async el => {
  const id = el.dataset.id;
  await makeInvite({node: id, owned: trustOf(id).trust === 'owner_controlled', rejoin: true, label: names()[id]?.slice(0, 64) || id});
  location.hash = '#pcs/add/pc';
};
ACT['old-invite'] = async () => { state.oldInvite = (await send('POST', '/api/network/invite', {})).code; render(); };
async function setTrust(node, owned) {
  const {runtime_id} = await get('/api/commands/nodes');
  state.trust = await post('/api/commands/nodes', {schema_version: 1, expected_runtime_id: runtime_id, command: {operation: 'trust', node, owned, borrowed: !owned}});
  toast(owned ? 'Marked as your own node.' : 'Marked as borrowed.');
  render();
}
ACT.mine = el => setTrust(el.dataset.id, true);
ACT.trust = el => setTrust(el.dataset.id, el.value === 'mine');
ACT.copy = async el => { await navigator.clipboard.writeText(el.dataset.text); toast('Copied.'); };
const codeBox = (code, label) => [h('textarea', {readonly: true, rows: 5, value: code, 'aria-label': label}), actsRow(btn('Copy it', 'copy', {'data-text': code}, 'btn main'))];
function addPanel() {
  const all = state.invites?.invites ?? [], made = all.find(i => i.invite_id === state.invite?.invite_id) ?? state.invite, open = all.filter(i => i.state === 'open');
  const used = all.filter(i => i.state === 'used' && deviceOf(i.used_by)).sort((a, b) => b.used_ms - a.used_ms).slice(0, 5);
  return ['Add a node', [h('ol', {class: 'steps'}, h('li', null, 'Install eefn on the other PC and open it.'), h('li', null, 'Make an invite here and paste it on that PC’s Network page.'), h('li', null, 'The node shows up on the Nodes page once it connects.')),
    state.invites?.error ? h('p', {class: 'warn'}, `Invites are not available: ${state.invites.error}`) : null,
    made?.state === 'open' ? h('div', {'data-key': 'made'}, h('h3', null, made.node_id ? `Invite for ${names()[made.node_id] ?? made.node_id}` : 'Your invite'), codeBox(state.invite.code, 'Invite'),
      smallP(`It works once, ${leftText(made.expires_ms - Date.now())}. Whoever uses it first joins, so send it privately. eef cannot show it again later.`), actsRow(btn('Make another', 'another')))
      : h('form', {class: 'form invite-form', 'data-key': 'make'}, made?.state === 'used' ? h('p', null, `${names()[made.used_by] ?? made.used_by} joined with your last invite.`) : null,
        fieldOf(h('span', null, 'Who is it for? (a note for you)'), h('input', {name: 'label', maxlength: 64})),
        fieldOf(h('span', null, 'It works for'), h('select', {name: 'minutes'}, options([['60', '1 hour'], ['1440', '1 day'], ['10080', '7 days']], '60'))),
        h('details', {'data-key': 'where'}, h('summary', null, 'Address of this PC'), smallP('eef puts in the addresses it finds. Fill this in only if the other PC needs a different one, such as 26.1.2.3:51335.'), h('input', {name: 'addresses', 'aria-label': 'Address of this PC'})),
        actsRow(btn('Make an invite', 'invite', {}, 'btn main'))),
    open.length ? [h('h3', null, 'Not used yet'), listOf(open.map(i => h('li', {'data-key': i.invite_id}, h('div', {class: 'grow'}, i.label ?? 'Invite', h('small', null, leftText(i.expires_ms - Date.now()))), btn('Cancel', 'cancel-invite', {'data-id': i.invite_id}, 'mini-btn'))))] : null,
    used.length ? [h('h3', null, 'Joined'), listOf(used.map(i => h('li', {'data-key': i.invite_id, vars: pcVars(i.used_by)}, ring(), h('div', null, panelLink('node', i.used_by, names()[i.used_by] ?? i.used_by), h('small', null, [i.label, ago(i.used_ms, Date.now())].filter(Boolean).join(', '))),
      trustOf(i.used_by).trust === 'borrowed' ? btn('It is mine', 'mine', {'data-id': i.used_by}, 'mini-btn') : null)))] : null,
    smallP('A new node starts as borrowed: it gets work only when a job names it. In a terminal: eef invites create'),
    state.oldCode ? h('details', {'data-key': 'old'}, h('summary', null, 'The other PC still has eef 0.4'), smallP('It needs the older code, which holds your network’s shared key. Anyone who has the code can join, any number of times. Updating that PC first is safer.'),
      state.oldInvite ? codeBox(state.oldInvite, 'Older connection code') : btn('Show the older code', 'old-invite')) : null]];
}
ACT.another = () => { state.invite = null; render(); };

// ---- Jobs
let jobFilter = 'all', jobText = '';
const JOB_GROUPS = {all: () => true, running: g => g.status === 'running', waiting: g => ['proposed', 'approved'].includes(g.status),
  finished: g => ['succeeded', 'failed', 'interrupted', 'refused'].includes(g.status), stopped: g => ['stopped', 'withdrawn'].includes(g.status)};
ACT.jobs = el => { jobFilter = el.dataset.id; render(); };
ACT.stop = async el => {
  el.disabled = true;
  try { await graphCommand({operation: 'stop', graph: el.dataset.id}); toast('Stop sent. Running parts are asked to end.'); } finally { el.disabled = false; }
  refresh();
};
const took = g => {
  if (!g.approved_ms) return '–';
  const s = Math.max(0, Math.round(((g.status === 'running' ? Date.now() : g.updated_ms) - g.approved_ms) / 1000));
  return s < 3600 ? `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}` : `${Math.floor(s / 3600)} h ${Math.floor(s / 60) % 60} min`;
};
function jobsPage() {
  const all = state.graphs.filter(g => !isNotice(g)).sort((a, b) => b.created_ms - a.created_ms);
  const shown = all.filter(JOB_GROUPS[jobFilter]).filter(g => g.graph_id.includes(jobText));
  const find = h('input', {type: 'search', class: 'filter', placeholder: 'Filter by name', value: jobText, 'aria-label': 'Filter by name'});
  hear(find, 'input', () => { jobText = find.value; render(); });
  return h('div', {class: 'page'}, tracks(), h('div', {class: 'head'}, segment('jobs', Object.keys(JOB_GROUPS).map(k => [k, `${k[0].toUpperCase()}${k.slice(1)}`]), jobFilter), find),
    tableOf(['Job', 'State', 'Parts done', 'Nodes', 'Started', 'Took', ''], shown.slice(0, 200).map(g => {
      const parts = g.parts ?? [];
      return openRow('job', g.graph_id, {}, h('th', null, dot(g.graph_id), g.graph_id), h('td', null, h('span', {class: ['failed', 'interrupted', 'refused'].includes(g.status) ? 'warn' : ''}, words(g.status))),
        h('td', null, `${parts.filter(p => p.status === 'succeeded').length} of ${parts.length}`), h('td', null, [...new Set(parts.map(p => names()[placedOn(p)] ?? 'a node'))].join(', ')),
        h('td', null, dateTime(g.created_ms)), h('td', null, took(g)),
        h('td', {class: 'right'}, g.status === 'running' ? btn('Stop', 'stop', {'data-id': g.graph_id}) : null));
    }), all.length ? 'Nothing here with this filter.' : 'No jobs yet. Try one in a terminal: eef models run <model> "hello"'));
}
function jobPanel(id) {
  const g = state.graphs.find(x => x.graph_id === id);
  if (!g) return ['Job', empty('This job is no longer listed.')];
  const parts = g.parts ?? [];
  return [g.graph_id, [dimP(`${words(g.status)}, on ${new Set(parts.map(placedOn)).size} node${new Set(parts.map(placedOn)).size === 1 ? '' : 's'}`),
    g.status === 'running' ? actsRow(btn('Stop this job', 'stop', {'data-id': id}, 'btn main')) : null,
    h('h3', null, 'Parts'), listOf(parts.map(p => h('li', {'data-key': p.part_id}, h('i', {class: `dot ${PART_STATE[p.status] ?? 'wait'}`, vars: {'--c': jobColour(id)}}),
      h('span', null, p.part_id, h('small', null, `${capabilityName(p.capability)} on `, panelLink('node', placedOn(p), names()[placedOn(p)] ?? 'a node'), p.depends_on?.length ? `, after ${listed(p.depends_on)}` : ''),
        p.refusal || p.pause_reason ? h('small', {class: 'warn'}, words(p.refusal || p.pause_reason)) : null),
      dim(words(p.status ?? 'waiting'))))),
    (g.parts ?? []).some(p => p.timeline?.moves?.length) ? [h('h3', null, 'Moved'), listOf(parts.flatMap(p => (p.timeline?.moves ?? []).map(m => h('li', null, h('span', {class: 'num'}, clock(m.at_ms)),
      h('span', null, `${p.part_id}: ${names()[m.from_node] ?? m.from_node} to ${names()[m.to_node] ?? m.to_node}`), dim(words(m.reason))))))] : null,
    h('h3', null, 'Times'), line('created', new Date(g.created_ms).toLocaleString()), line('approved', g.approved_ms ? new Date(g.approved_ms).toLocaleString() : 'not yet'), line('took', took(g)),
    g.status === 'proposed' ? h('p', null, 'It waits for your approval, given in a terminal:') : null,
    h('code', {class: 'cmd'}, `eef graphs ${g.status === 'proposed' ? 'approve' : 'show'} --graph ${id}`)]];
}

// ---- Models and Modules: what is where
// Both are a grid of things by PC. Pressing a cell queues a change; nothing
// happens until Apply.
const queue = {models: new Map(), modules: new Map()};
const applying = new Map();
ACT.cell = el => {
  const q = queue[el.dataset.kind], key = `${el.dataset.node}|${el.dataset.id}`;
  if (q.has(key)) q.delete(key); else q.set(key, {node: el.dataset.node, id: el.dataset.id, action: el.dataset.act});
  render();
};
ACT.unqueue = el => { queue[el.dataset.kind].clear(); render(); };
function grid(kind, first, rows, cellOf) {
  const devices = devicesNow();
  return h('div', {class: 'scroll'}, h('table', {class: 'grid'}, h('thead', null, h('tr', null, h('th', null, first), devices.map(d => h('th', {vars: pcVars(d.node_id)}, pcLabel(d))))),
    h('tbody', null, rows.map(r => h('tr', {'data-key': r.id}, h('th', null, r.head, h('small', null, r.note)), devices.map(d => {
      const c = cellOf(r, d), queued = queue[kind].get(`${d.node_id}|${r.id}`), doing = applying.get(`${d.node_id}/${r.id}`);
      return h('td', {vars: pcVars(d.node_id), class: queued ? 'queue' : c.class}, c.act && !doing ? h('button', {type: 'button', 'data-do': 'cell', 'data-kind': kind, 'data-node': d.node_id, 'data-id': r.id, 'data-act': c.act,
        'aria-label': `${r.id} on ${d.name || d.node_id}: ${queued ? `will ${c.act}` : c.text}`}, queued ? `will ${c.act}` : c.text) : h('span', null, doing ? words(doing) : c.text));
    }))))));
}
const planBar = (kind, text, extra) => queue[kind].size ? h('div', {class: 'plan', 'data-key': 'plan'}, h('div', null, h('b', null, text), extra), btn('Clear', 'unqueue', {'data-kind': kind}), btn('Apply', `apply-${kind}`, {}, 'btn main')) : null;
function modelsPage() {
  const raw = state.status?.models ?? [], ids = [...new Set(raw.map(m => m.model_id))].sort();
  const rows = ids.map(id => {
    const m = raw.find(x => x.model_id === id), takes = m.model_metadata?.input_modalities ?? [];
    return {id, head: h('span', {class: 'mono'}, id), note: [m.size_bytes ? gb(m.size_bytes) : null, m.vram_needed_mb ? `${(m.vram_needed_mb / 1024).toFixed(1)} GB video memory` : null, takes.join(' and ') || 'text'].filter(Boolean).join(', ')};
  });
  const n = queue.models.size;
  return h('div', {class: 'page'}, dimP('Press a square to load or unload that model there. Nothing happens until you apply. Models that are not loaded load by themselves on first use.'),
    rows.length ? grid('models', 'Model', rows, (r, d) => {
      const m = raw.find(x => x.node_id === d.node_id && x.model_id === r.id);
      if (!d.connected) return {text: 'offline', class: 'none'};
      if (!m) return {text: 'not here', class: 'none'};
      const loaded = m.status === 'loaded', able = ['ollama', 'llamacpp'].includes(m.backend);
      return {text: loaded ? 'loaded' : 'on disk', class: loaded ? 'loaded' : 'disk', act: able ? (loaded ? 'unload' : 'load') : null};
    }) : empty('No node offers a model yet. On a node, open its own eef page and choose Models to add one.'),
    planBar('models', `${n} change${n === 1 ? '' : 's'} ready`),
    h('h2', null, 'What runs them'), tableOf(['Node', 'llama.cpp', 'Ollama, optional'], devicesNow().filter(d => d.connected).map(d => {
      const b = backendRows(d.telemetry?.backends);
      return h('tr', {'data-key': d.node_id, vars: pcVars(d.node_id)}, h('th', null, pcLabel(d)), b ? b.map(([, text]) => h('td', {class: 'wrap'}, text)) : [h('td', {class: 'dim'}, 'not reported'), h('td', {class: 'dim'}, 'not reported')]);
    }), 'No node is online.'),
    h('h2', null, 'Try one'), h('p', null, 'In a terminal: ', h('code', null, `eef models run ${ids[0] ?? '<model>'} "hello"`)), smallP('Each run is a job, so it shows on the Jobs page and Stop works.'));
}
// Load or unload one model. llama.cpp: that PC starts or stops the model's
// own server, waiting for running requests. Ollama: it prepares or releases
// the installed model. Both follow that PC's remote settings mode.
async function changeModel({node, id, action}) {
  const key = `${node}/${id}`, m = (state.status?.models ?? []).find(x => x.node_id === node && x.model_id === id), unload = action === 'unload', pc = names()[node] ?? 'That node';
  const mark = text => { applying.set(key, text); if (state.page === 'models') render(); };
  mark('asking');
  try {
    const ask = command => post('/api/commands/node/model-lifecycle', {schema_version: 1, expected_node_id: node, ...command});
    const result = r => r.result ?? r.data ?? r;
    const report = result(await ask({expected_runtime_id: null, command: {operation: 'show', operation_id: null}}));
    if (!report.runtime_id) throw new Error(`${pc} has no model runtime to load into.`);
    const operation_id = crypto.randomUUID(), slot = (report.models ?? []).find(x => x.model_id === id);
    if (m?.backend === 'llamacpp' && !slot) throw new Error(`${id} is not a selected llama.cpp model on ${pc}.`);
    const command = m?.backend === 'llamacpp' ? {operation: unload ? 'unload' : 'load', model: id, generation: slot.generation, operation_id}
      : {operation: unload ? 'release_ollama' : 'prepare_ollama', model: id, operation_id};
    const sent = await ask({expected_runtime_id: report.runtime_id, command});
    if (asked(sent)) { toast(`${pc} asks the person there first.`); return; }
    for (let i = 0; i < 240; i += 1) {
      await new Promise(r => setTimeout(r, 1000));
      const phase = result(await ask({expected_runtime_id: null, command: {operation: 'show', operation_id}})).receipt?.phase ?? 'running';
      mark(phase);
      if (['failed', 'cancelled', 'interrupted'].includes(phase)) throw new Error(`${id} on ${pc}: ${phase}.`);
      if (phase === 'completed') { toast(`${id} is ${unload ? 'unloaded from' : 'loaded on'} ${pc}.`); return; }
    }
    toast(`${id} on ${pc} is still working. The grid shows it when it is done.`);
  } finally { applying.delete(key); refresh(); }
}
ACT['apply-models'] = async () => {
  const list = [...queue.models.values()];
  queue.models.clear();
  render();
  for (const r of await Promise.allSettled(list.map(changeModel))) if (r.status === 'rejected') toast(r.reason.message, 'bad');
};

const moduleQueue = () => [...queue.modules.values()].map(q => ({...q, action: q.action === 'turn on' ? 'enable' : 'disable'}));
function modulesPage() {
  const allViews = [...views().pages, ...views().blocks];
  const list = moduleList(devicesNow(), state.catalogue ?? []), on = modulesOn(devicesNow(), list), plan = modulePlan(moduleQueue(), on, list), dashboards = (state.ui?.dashboards ?? []).filter(d => d.id === state.ui.active || !allViews.some(v => v.module === d.id)), added = Object.values(Object.groupBy(allViews, v => v.module));
  const along = plan.steps.filter(s => s.why);
  return h('div', {class: 'page'}, dimP('Press a square to turn a module on or off there. You see the whole plan before anything changes.'),
    state.catalogue ? null : empty('Reading…'),
    grid('modules', 'Module', list.map(m => ({...m, head: btn(MODULE_NAMES[m.id] ?? m.id, 'open', {'data-kind': 'module', 'data-id': m.id}, 'title'), note: m.description})), (m, d) => {
      if (!d.connected) return {text: 'offline', class: 'none'};
      const here = on[m.id].includes(d.node_id), step = along.find(s => s.id === m.id && s.node === d.node_id);
      if (step) return {text: `${step.action === 'enable' ? 'on' : 'off'} as well`, class: 'queue'};
      return here ? {text: 'on', class: 'loaded', act: 'turn off'} : {text: moduleSeen(m, d) ? 'not on' : 'not reported', class: 'none', act: 'turn on'};
    }),
    planBar('modules', `${plan.steps.length} step${plan.steps.length === 1 ? '' : 's'} ready`, [h('ol', null, plan.steps.map(s => h('li', null, `${names()[s.node]}: turn ${s.action === 'enable' ? 'on' : 'off'} ${s.id}${s.why ? `, ${s.why}` : ''}`))),
      plan.permissions.length ? h('p', null, `Asks for: ${plan.permissions.join(', ')}`) : null, plan.notes.map(n => h('p', null, n)), h('p', null, 'It starts at each node’s next restart of eefn.')]),
    state.moduleNote ? h('div', {class: 'note-box'}, state.moduleNote.map(t => h('p', null, t))) : null,
    smallP('Where a module runs is read from what each node reports. New modules are installed at the node itself: eefn modules available'),
    added.length ? [h('h2', null, 'Modules with pages'), dimP('A page runs in a frame of its own. It sees only a short status of this network; anything more needs your permission, given with the command shown. If a module changes what it wants to use, you are asked again.'),
      tableOf(['Module', 'Adds', 'Wants to use', 'To allow it'], added.map(([v, ...more]) => h('tr', {'data-key': v.module}, h('th', null, v.module, h('small', null, v.about)),
        h('td', null, [v, ...more].map(p => p.title).join(', ')), h('td', {class: 'wrap'}, v.routes.map(r => `${r.method} ${r.path}`).join(', ') || 'nothing'),
        h('td', {class: 'wrap'}, v.routes.length ? h('code', null, `eef standing-grants add --principal ${v.principal} --class module_api`) : '–'))), '')] : null,
    h('h2', null, 'Dashboards'), tableOf(['Dashboard', 'Version', 'About', ''], dashboards.map(d => h('tr', {'data-key': d.id}, h('th', null, d.id), h('td', null, d.version ?? '–'), h('td', {class: 'wrap'}, d.description ?? ''),
      h('td', {class: 'right'}, d.id === state.ui.active ? 'in use' : h('code', null, `eef ui use ${d.id}`)))), 'None listed.'),
    smallP('A dashboard is a module too. It works fully only while it is the one in use; the command switches to it.'));
}
ACT['apply-modules'] = async () => {
  const list = moduleList(devicesNow(), state.catalogue), plan = modulePlan(moduleQueue(), modulesOn(devicesNow(), list), list), notes = [];
  for (const node of new Set(plan.steps.map(s => s.node))) {
    const steps = plan.steps.filter(s => s.node === node), ids = action => steps.filter(s => s.action === action).map(s => s.id);
    try {
      await post('/api/commands/node/modules', {schema_version: 1, node_id: node, enable: ids('enable'), disable: ids('disable'), apply: true});
      notes.push(`${names()[node]}: done. Restart eefn there to start it.`);
      for (const s of steps) queue.modules.delete(`${node}|${s.id}`);
    } catch (error) { notes.push(error.message.includes(node) ? error.message.replace(node, names()[node]) : `${names()[node]}: ${error.message}`); }
  }
  state.moduleNote = notes;
  render();
};
function modulePanel(id) {
  const list = state.catalogue && moduleList(devicesNow(), state.catalogue), m = list?.find(x => x.id === id);
  if (!m) return ['Module', empty(list ? 'eef does not know this module.' : 'Reading…')];
  const on = modulesOn(devicesNow(), list)[id];
  return [MODULE_NAMES[id] ?? id, [dimP(m.description), line('id', id), line('on', on.map(n => names()[n]).join(', ') || (devicesNow().every(d => moduleSeen(m, d)) ? 'no node' : 'not reported')), line('needs', m.requires.join(', ') || 'nothing'),
    line('needed by', list.filter(o => o.requires.includes(id)).map(o => o.id).join(', ') || 'nothing'), line('adds', m.capabilities.map(capabilityName).join(', ') || 'nothing of its own'),
    line('permissions', m.permissions.join(', ') || 'none'), h('code', {class: 'cmd'}, `eef modules plan --node <id> --enable ${id}`)]];
}

// ---- Chat
// The same page here and on each PC, through the eef node on this PC: only the
// PCs in a conversation can read it (docs/CHAT.md). That eef node keeps the
// history, the unread counts and the keys; the page keeps drafts, until it closes.
const chat = {open: 'everyone', state: null, error: null, lists: {}, drafts: {}, replies: {}, ids: {}, files: {}, show: false, room: {name: '', members: new Set()}};
const chatDo = (operation, fields = {}) => post('/api/commands/chat', {operation, ...fields});
async function readChat() {
  try {
    chat.state = await chatDo('state');
    chat.error = null;
    state.unread = chatList(chat.state).reduce((n, c) => n + (c.unread ?? 0), 0);
    if (state.page === 'chat') await readTalk();
  } catch (error) { chat.error = error.message; }
}
// The open conversation, read again only when its revision moved.
async function readTalk() {
  const id = chat.open, talk = chatList(chat.state).find(c => c.id === id), held = chat.lists[id];
  if (!talk || talk.revision === undefined) return;
  if (held?.revision !== talk.revision) {
    const {messages, more} = await chatDo('messages', {conversation: id, limit: Math.max(100, Math.min(500, held?.messages.length ?? 0))});
    chat.lists[id] = {revision: talk.revision, messages, more};
  }
  const last = chat.lists[id].messages.at(-1);
  if (talk.unread && last && document.visibilityState === 'visible') { await chatDo('read', {conversation: id, message: last.id}); state.unread -= talk.unread; talk.unread = 0; }
}
// Do something in chat, say what went wrong, and show the result at once.
async function chatAct(operation, fields, done) {
  try {
    const reply = await chatDo(operation, fields);
    if (done) toast(done);
    return reply;
  } catch (error) { toast(error.message, 'bad'); return null; } finally { await readChat(); render(); }
}
const chatPeople = () => chat.state?.people ?? [];
const chatPerson = id => chatPeople().find(p => p.node_id === id);
const chatCan = feature => (chat.state?.features ?? []).includes(feature);
const chatName = id => id === chat.state?.node_id ? 'You' : chatPerson(id)?.name ?? (NODE.on ? null : names()[id]) ?? id;
const senderOf = m => chatPerson(m.from_node)?.name ?? m.from_name ?? m.from_node;
const pcOf = talk => talk?.id.startsWith('pc:') ? talk.id.slice(3) : '';
function goTalk(id) {
  chat.open = id;
  location.hash = '#chat';
  render();
  document.querySelector('.chat-form textarea')?.focus();
  readChat().then(() => render());
}
ACT.talk = el => goTalk(el.dataset.id);
ACT.message = el => goTalk(`pc:${el.dataset.id}`);
ACT.reply = el => { chat.replies[chat.open] = el.dataset.id; render(); document.querySelector('.chat-form textarea')?.focus(); };
ACT['no-reply'] = () => { delete chat.replies[chat.open]; render(); };
ACT.like = el => chatAct('like', {message: el.dataset.id, on: el.dataset.on_ !== 'true'});
ACT.unsay = el => { if (confirm('Delete this message? The other nodes are asked to delete it too. One that is offline does so when it is back, and eef cannot undo a copy someone made. A file someone already saved stays with them.')) chatAct('delete', {message: el.dataset.id}); };
ACT.earlier = async () => {
  const id = chat.open, held = chat.lists[id];
  try {
    const {messages, more} = await chatDo('messages', {conversation: id, before: held.messages[0]?.id, limit: 100});
    const log = document.querySelector('.chat-log'), fromEnd = log.scrollHeight - log.scrollTop;
    held.messages = [...messages, ...held.messages];
    held.more = more;
    render();
    log.scrollTop = log.scrollHeight - fromEnd;
  } catch (error) { toast(error.message, 'bad'); }
};
// A picture of the message being answered, shortened.
const quote = (m, tag = 'q') => h(tag, {class: 'quote'}, h('b', null, m ? chatName(m.from_node) : ''), ' ', !m ? 'an earlier message' : gist(m));
function fileRow(m) {
  const f = m.file, [about, action] = fileText(f, senderOf(m));
  return h('div', {class: 'file', 'data-key': 'file'}, h('b', null, f.name), h('small', {class: f.state === 'failed' ? 'warn' : 'dim'}, about),
    f.state === 'saving' ? h('div', {class: 'bar'}, h('i', {vars: {width: `${Math.min(100, (f.received ?? 0) / Math.max(1, f.bytes) * 100)}%`}})) : null,
    action ? btn(action, action === 'Cancel' ? 'file-cancel' : 'file-save', {'data-id': m.id, 'data-key': action}, 'mini-btn') : null);
}
ACT['file-save'] = el => chatAct('file_save', {message: el.dataset.id});
ACT['file-cancel'] = el => chatAct('file_cancel', {message: el.dataset.id});
// The file that goes with the next message of the open conversation.
function attach(file) {
  if (!file) return;
  if (file.size > 100 * 1024 ** 2) { toast('A file can be up to 100 MB.', 'bad'); return; }
  if (!file.size) { toast('This file is empty.', 'bad'); return; }
  chat.files[chat.open] = {file, key: crypto.randomUUID()};
  render();
}
ACT.attach = el => { attach(el.files[0]); el.value = ''; };
ACT.detach = () => { delete chat.files[chat.open]; render(); };
async function upload(held) {
  if (held.id) return held.id;
  const response = await fetch(`${BASE}/api/commands/chat/file`, {method: 'POST', headers: {'Content-Type': 'application/octet-stream', Accept: 'application/json'}, body: held.file});
  const reply = await response.json().catch(() => ({}));
  if (!response.ok || !reply.file) throw new Error(reply.error || 'The file could not be sent.');
  return held.id = reply.file;
}
const dropHere = event => chatCan('files') && event.dataTransfer?.types.includes('Files') && event.target.closest?.('.room') && !document.querySelector('.chat-form textarea')?.disabled;
addEventListener('dragover', event => { if (dropHere(event)) event.preventDefault(); });
addEventListener('drop', event => { if (dropHere(event)) { event.preventDefault(); attach(event.dataTransfer.files[0]); } });
function messageRow(m, fresh, list, isLast) {
  const mine = m.from_node === chat.state.node_id, likes = m.likes ?? [], liked = likes.includes(chat.state.node_id);
  if (m.kind === 'room') return h('li', {class: 'day', 'data-key': m.id}, m.text);
  const said = mine && (isLast || m.state === 'failed') ? deliveryText(m, chatName) : null;
  return h('li', {class: `msg${mine ? ' me' : ''}${fresh ? ' fresh' : ''}${m.deleted ? ' dim' : ''}`, 'data-key': m.id, vars: mine ? {} : pcVars(m.from_node)},
    fresh ? h('b', null, mine ? '' : senderOf(m), h('span', null, clock(m.at_ms))) : null,
    m.reply_to && !m.deleted ? quote(list.find(x => x.id === m.reply_to)) : null,
    m.deleted || m.text || !m.file ? h('p', null, m.deleted ? 'Message deleted' : m.text) : null,
    m.file && !m.deleted ? fileRow(m) : null,
    m.deleted ? null : h('div', {class: `msg-acts${likes.length ? ' some' : ''}`},
      chatCan('likes') ? h('button', {type: 'button', 'data-do': 'like', 'data-id': m.id, 'data-on_': String(liked), 'aria-pressed': String(liked), title: likes.length ? `Liked by ${listed(likes.map(chatName))}` : 'Like'}, `♥${likes.length ? ` ${likes.length}` : ''}`) : null,
      chatCan('replies') ? btn('Reply', 'reply', {'data-id': m.id}, '') : null,
      mine && chatCan('delete') ? btn('Delete', 'unsay', {'data-id': m.id}, '') : null),
    said ? h('small', {class: m.state === 'failed' ? 'warn' : 'dim'}, said) : null);
}
// Why nothing can be written here right now, or null.
function chatStop(talk) {
  if (chat.error) return chat.error;
  const s = chat.state;
  if (!s) return 'Reading…';
  if (s.available === false) return s.reason ?? 'Chat needs an eef node on the coordinator’s PC.';
  if (!s.enabled) return 'Chat is off on this PC. Turn it on with: eefn modules enable eef.chat';
  if (s.problem === 'pair_again') return 'This PC still uses the old shared network key, so chat could not be private. Pair it again to use chat.';
  if (s.problem === 'needs_update') return 'The coordinator needs an update before chat works.';
  if (s.problem === 'storage') return 'This PC cannot store messages right now. Its disk may be full. New ones wait on the other nodes until this is solved.';
  if (talk?.left) return 'You are no longer in this room. What you already received stays here.';
  return {pair_again: 'That node still uses the old shared network key. Pair it again to chat with it.', needs_update: 'That node needs an eef update before it can chat.',
    key_changed: 'Sending is paused until you accept that node’s new key.'}[chatPerson(pcOf(talk))?.chat] ?? null;
}
const bottom = new WeakSet();
function chatPage() {
  const list = chatList(chat.state), talk = list.find(c => c.id === chat.open) ?? list[0], person = chatPerson(pcOf(talk)), stop = chatStop(talk);
  const held = chat.lists[talk.id], messages = held?.messages ?? [];
  const item = c => {
    const last = c.last, who = chatPerson(pcOf(c));
    return h('button', {type: 'button', class: 'conv', 'data-key': c.id, 'data-do': 'talk', 'data-id': c.id, 'aria-current': c.id === talk.id ? 'true' : null, vars: who ? pcVars(who.node_id) : {}},
      h('i', {class: who ? (who.online ? 'on' : '') : 'many'}), h('b', null, c.name), c.unread ? h('span', {class: 'n'}, String(c.unread)) : h('span'),
      h('small', null, last ? `${last.kind === 'room' ? '' : last.from_node === chat.state.node_id ? 'You: ' : who ? '' : `${senderOf(last)}: `}${gist(last)}` : who && CHAT_WORDS[who.chat] || 'No messages yet'));
  };
  const group = (title, kind, extra) => { const some = list.filter(c => c.kind === kind); return some.length || extra ? [h('div', {class: 'head', 'data-key': `h-${kind}`}, h('h3', null, title), extra), some.map(item)] : null; };
  const log = h('ol', {class: 'chat-log', 'data-key': `log-${talk.id}`});
  if (held?.more) log.append(h('li', {class: 'day', 'data-key': 'earlier'}, btn('Show earlier messages', 'earlier', {}, 'mini-btn')));
  let day = null, before = null;
  for (const m of messages) {
    const today = new Date(m.at_ms).toDateString();
    if (today !== day) { day = today; before = null; log.append(h('li', {class: 'day', 'data-key': `day-${today}`}, today === new Date().toDateString() ? 'Today' : new Date(m.at_ms).toLocaleDateString([], {weekday: 'long', day: 'numeric', month: 'long'}))); }
    log.append(messageRow(m, before?.kind === 'room' || before?.from_node !== m.from_node || m.at_ms - before.at_ms > 300000 || Boolean(m.reply_to), messages, m === messages.at(-1)));
    before = m;
  }
  if (!messages.length) log.append(h('li', {class: 'day'}, stop ? '' : 'No messages yet.'));
  const shut = Boolean(stop), hint = `Message ${talk.name}`, answered = messages.find(m => m.id === chat.replies[talk.id]);
  queueMicrotask(() => {
    const shown = document.querySelector('.chat-log');
    if (shown && !bottom.has(shown) && messages.length) { shown.scrollTop = shown.scrollHeight; bottom.add(shown); }
  });
  const about = talk.kind === 'everyone' ? 'Every node the network’s owner adds can read this' : talk.kind === 'room' ? listed([...(talk.members ?? []).filter(id => id !== chat.state?.node_id).map(chatName), ...(talk.left ? [] : ['you'])])
    : [person?.online ? 'online' : 'offline, gets it when it is back within 7 days', person?.verified ? 'code compared' : '', CHAT_WORDS[person?.chat]].filter(Boolean).join(', ');
  return h('div', {class: 'page chat'}, h('nav', {class: 'people', 'aria-label': 'Conversations'}, item(list[0]),
      group('Rooms', 'room', chatCan('rooms') ? btn('New room', 'open', {'data-kind': 'talk', 'data-id': 'new'}, 'mini-btn') : null), group('Direct messages', 'pc'),
      list.length < 2 && !stop ? h('p', {class: 'dim small', 'data-key': 'none'}, 'Other nodes show up here once chat is on there.') : null,
      chat.state?.enabled ? btn('Chat settings', 'open', {'data-kind': 'talk', 'data-id': 'settings', 'data-key': 'chat-settings'}, 'mini-btn') : null),
    h('section', {class: 'room'}, h('header', {vars: person ? pcVars(person.node_id) : {}}, h('div', null, h('h2', null, talk.name), dimP(about)),
        chat.state?.enabled ? btn('Details', 'open', {'data-kind': 'talk', 'data-id': talk.id}) : null),
      stop ? h('div', {class: 'note-box', 'data-key': 'stop'}, h('p', null, stop), person?.chat === 'key_changed' ? keyChanged(person) : null) : null,
      !stop && chat.state?.problem === 'offline' ? h('div', {class: 'note-box', 'data-key': 'offline'}, h('p', null, 'This PC is not connected to the coordinator. What you write is sent when it is back.')) : null,
      log, h('form', {class: 'chat-form', 'data-key': 'say'},
        chat.replies[talk.id] ? h('div', {class: 'replying', 'data-key': 'replying'}, quote(answered, 'span'), btn('×', 'no-reply', {'aria-label': 'Do not reply to it'}, 'x')) : null,
        chat.files[talk.id] ? h('div', {class: 'replying', 'data-key': 'attached'}, h('span', {class: 'quote'}, h('b', null, chat.files[talk.id].file.name), ` ${sizeText(chat.files[talk.id].file.size)}`), btn('×', 'detach', {'aria-label': 'Do not send this file'}, 'x')) : null,
        h('textarea', {rows: 1, maxlength: 4096, 'data-key': `say-${talk.id}`, placeholder: hint, 'aria-label': hint, value: chat.drafts[talk.id] ?? '', disabled: shut}),
        chatCan('files') ? h('label', {class: `btn attach${shut ? ' shut' : ''}`, 'data-key': 'attach'}, 'File', h('input', {type: 'file', 'data-on': 'attach', 'aria-label': 'Send a file', disabled: shut})) : null,
        h('button', {type: 'submit', class: 'btn main', disabled: shut}, 'Send'),
        h('label', {class: 'tick small dim'}, h('input', {type: 'checkbox', 'data-on': 'chat-show', checked: chat.show, disabled: shut}), 'Also show it on their screen'))));
}
ACT['chat-show'] = el => { chat.show = el.checked; };
addEventListener('input', event => {
  if (!event.target.matches?.('.chat-form textarea')) return;
  chat.drafts[chat.open] = event.target.value;
  event.target.style.height = 'auto';
  event.target.style.height = `${Math.min(130, event.target.scrollHeight + 2)}px`;
});
addEventListener('keydown', event => {
  if (event.key === 'Enter' && !event.shiftKey && !event.isComposing && event.target.matches?.('.chat-form textarea')) { event.preventDefault(); event.target.form.requestSubmit(); }
});
addEventListener('submit', async event => {
  if (!event.target.matches?.('.chat-form')) return;
  event.preventDefault();
  const field = event.target.querySelector('textarea'), text = field.value, id = chat.open, file = chat.files[id], button = event.target.querySelector('[type=submit]');
  if (!(text.trim() || file) || button.disabled) return;
  button.disabled = true;
  // The same id until it went through, so trying again cannot send it twice.
  const same = chat.ids[id]?.text === text && chat.ids[id].file === file?.key;
  const held = same ? chat.ids[id] : (chat.ids[id] = {text, file: file?.key, client_id: crypto.randomUUID()});
  try {
    const extra = file ? {file: await upload(file), file_name: file.file.name} : {};
    await chatDo('send', {conversation: id, text, client_id: held.client_id, ...extra, ...(chat.replies[id] ? {reply_to: chat.replies[id]} : {}), ...(chat.show ? {show: true} : {})});
    delete chat.drafts[id]; delete chat.replies[id]; delete chat.ids[id]; delete chat.files[id];
    chat.show = false;
    if (chat.open === id) { field.value = ''; field.style.height = ''; bottom.delete(document.querySelector('.chat-log')); }
  } catch (error) { toast(error.message, 'bad'); }
  button.disabled = false;
  await readChat();
  render();
});

// ---- Chat's side panel: a conversation, a new room, the settings
const codeText = code => h('code', {class: 'safety'}, String(code ?? '').replace(/(\d{5})(?=\d)/g, '$1 '));
const keyChanged = p => [h('p', null, `${p.name} has a new key. That happens when eef is installed again there, but it could also be someone in between. Read this code to the person at ${p.name}; theirs must be the same.`),
  codeText(p.safety_code), actsRow(btn('The codes match, accept it', 'accept-key', {'data-id': p.node_id, 'data-code': p.safety_code}, 'btn main'))];
ACT['accept-key'] = el => chatAct('accept_key', {node: el.dataset.id, safety_code: el.dataset.code}, 'Accepted. You can write again.');
ACT.verify = el => chatAct('verify', {node: el.dataset.id, verified: el.dataset.to === 'true', safety_code: el.dataset.code});
ACT['clear-talk'] = el => { if (confirm('Clear this conversation on this PC? The others keep theirs.')) chatAct('clear', {conversation: el.dataset.id}, 'Cleared on this PC.'); };
ACT['leave-room'] = el => { if (confirm('Leave this room? You keep what you already received and get nothing new.')) chatAct('room_leave', {conversation: el.dataset.id}, 'You left the room.'); };
const personRow = (p, tail) => h('li', {'data-key': p.node_id, vars: pcVars(p.node_id), class: p.online || p.node_id === chat.state.node_id ? '' : 'away'}, ring(),
  h('div', null, chatName(p.node_id), h('small', null, [p.borrowed ? 'borrowed node' : '', CHAT_WORDS[p.chat]].filter(Boolean).join(', '))), tail);
const roomTicks = (members, on) => listOf(chatPeople().filter(p => p.node_id !== chat.state.node_id)
  .map(p => personRow(p, h('input', {type: 'checkbox', 'aria-label': p.name, 'data-on': on, 'data-id': p.node_id, checked: members.has(p.node_id), disabled: !members.has(p.node_id) && p.chat !== 'ready'}))));
const roomPeople = (which, act) => {
  const some = chatPeople().filter(p => p.node_id !== chat.state.node_id && which(p));
  return some.length ? listOf(some.map(p => personRow(p, act ? btn(act, 'room-member', {'data-id': p.node_id, 'data-to': act, 'aria-label': `${act} ${p.name}`}, 'mini-btn') : null))) : dimP(act === 'Add' ? 'Nobody else has chat on.' : 'Nobody else.');
};
function talkPanel(id) {
  if (!chat.state?.enabled) return ['Chat', h('p', null, chatStop())];
  if (id === 'new') return ['New room', newRoom()];
  if (id === 'settings') return ['Chat settings', chatSettings()];
  const talk = chatList(chat.state).find(c => c.id === id), p = chatPerson(pcOf(talk));
  if (!talk) return ['Chat', h('p', null, 'This conversation is gone.')];
  const clear = actsRow(btn('Clear on this PC', 'clear-talk', {'data-id': id}));
  if (p) return [p.name, [dimP('Only your two nodes can read this.'), h('h3', null, 'Is it really them?'),
    p.chat === 'key_changed' ? keyChanged(p) : p.safety_code ? [h('p', null, p.verified ? 'You compared this code. eef warns you if it ever changes.' : `Read this code to the person at ${p.name}, by voice or side by side. Theirs must be the same.`), codeText(p.safety_code),
      actsRow(btn(p.verified ? 'Forget that we compared' : 'The codes match', 'verify', {'data-id': p.node_id, 'data-code': p.safety_code, 'data-to': String(!p.verified)}))]
      : dimP(`${CHAT_WORDS[p.chat] ?? 'No key from this PC yet'}.`), clear], pcVars(p.node_id)];
  if (talk.kind === 'everyone') return ['Everyone', [h('p', null, 'The network’s owner decides which nodes are in it, so it is only as private as the network. A node that joins later sees nothing from before.'),
    h('h3', null, 'Who reads this'), listOf(chatPeople().map(x => personRow(x))), clear]];
  const mine = talk.owner === chat.state.node_id && !talk.left, members = new Set(talk.members ?? []);
  return [mine ? h('input', {class: 'title', 'data-on': 'room-name', 'data-id': id, value: talk.name, maxlength: 64, 'aria-label': 'Name of the room'}) : talk.name,
    [dimP(`Only the nodes in it can read this. ${mine ? 'You made this room, so only you can change who is in it.' : `${chatName(talk.owner)} decides who is in it.`} Someone you add sees nothing from before.`),
      h('h3', null, 'In this room'), roomPeople(p => members.has(p.node_id), mine && 'Kick'), mine ? [h('h3', null, 'Add'), roomPeople(p => !members.has(p.node_id) && p.chat === 'ready', 'Add')] : null, actsRow(talk.left ? null : btn('Leave', 'leave-room', {'data-id': id}), btn('Clear on this PC', 'clear-talk', {'data-id': id}))]];
}
ACT['room-name'] = el => { if (el.value.trim()) chatAct('room_set', {conversation: el.dataset.id, name: el.value.trim()}, 'Renamed.'); };
ACT['room-member'] = el => {
  const talk = chatList(chat.state).find(c => c.id === state.panel?.id), members = new Set(talk.members);
  if (el.dataset.to === 'Add') members.add(el.dataset.id);
  else if (confirm(`Kick ${chatName(el.dataset.id)} from this room? What they already received stays with them.`)) members.delete(el.dataset.id);
  else return;
  return chatAct('room_set', {conversation: talk.id, members: [...members]});
};
function newRoom() {
  const groups = NODE.on ? [] : groupList(), {name, members} = chat.room;
  return h('form', {class: 'form room-form'}, h('input', {name: 'name', 'data-on': 'new-room-name', value: name, maxlength: 64, placeholder: 'Name of the room', 'aria-label': 'Name of the room'}),
    groups.length ? h('select', {'data-on': 'new-room-group', 'aria-label': 'Start from a group'}, options([['', 'Start from a group…'], ...groups.map(g => [g.id, g.name])], '')) : null,
    roomTicks(members, 'new-room-member'), smallP('Only these nodes can read the room, not even the coordinator. Changing a group later does not change the room.'),
    h('button', {type: 'submit', class: 'btn main'}, 'Make the room'));
}
ACT['new-room-name'] = el => { chat.room.name = el.value; };
ACT['new-room-member'] = el => { if (el.checked) chat.room.members.add(el.dataset.id); else chat.room.members.delete(el.dataset.id); };
ACT['new-room-group'] = el => {
  const group = groupList().find(g => g.id === el.value);
  if (!group) return;
  chat.room.members = new Set((group.members ?? []).filter(id => id !== chat.state.node_id && chatPerson(id)?.chat === 'ready'));
  for (const box of document.querySelectorAll('.room-form [type=checkbox]')) box.checked = chat.room.members.has(box.dataset.id);
  chat.room.name ||= group.name;
  el.form.elements.name.value = chat.room.name;
};
addEventListener('submit', async event => {
  if (!event.target.matches?.('.room-form')) return;
  event.preventDefault();
  const name = event.target.elements.name.value.trim(), members = [...chat.room.members];
  if (!name || !members.length) { toast(name ? 'Tick at least one node.' : 'Give the room a name.', 'bad'); return; }
  const before = new Set(chatList(chat.state).map(c => c.id));
  if (!await chatAct('room_create', {name, members})) return;
  chat.room = {name: '', members: new Set()};
  goTalk(chatList(chat.state).find(c => c.kind === 'room' && !before.has(c.id))?.id ?? chat.open);
});
function chatSettings() {
  const s = chat.state.settings ?? {}, tick = (key, label, about) => h('label', {class: 'switch'}, h('input', {type: 'checkbox', 'data-on': 'chat-set', name: key, checked: s[key]}), h('span', null, h('b', null, label), h('small', {class: 'dim'}, about)));
  return h('div', {class: 'form'}, fieldOf(h('span', null, 'Show new messages on this screen'), h('select', {name: 'notices', 'data-on': 'chat-set'},
      options([['all', 'all of them'], ['direct', 'direct messages and rooms'], ['asked', 'only those sent to my screen'], ['none', 'none']], s.notices))),
    tick('show_text', 'Show the text', 'Off shows only who wrote.'), tick('seen', 'Say when I have read a message', 'In direct messages and rooms. Off also hides it from you.'),
    fieldOf(h('span', null, 'Keep messages for this many days'), h('input', {type: 'number', name: 'keep_days', min: 1, max: 3650, value: s.keep_days || '', placeholder: 'the newest 5,000', 'data-on': 'chat-set'})),
    chatCan('files') ? fieldOf(h('span', null, 'Save files in this folder'), h('input', {name: 'files_to', maxlength: 1024, value: s.files_to ?? '', placeholder: 'the Downloads folder', 'data-on': 'chat-set'})) : null,
    smallP('These are for this PC only. History is kept encrypted on this PC.'));
}
// A refused value goes back to the one that counts.
ACT['chat-set'] = async el => { await chatAct('settings', {changes: {[el.name]: el.type === 'checkbox' ? el.checked : el.type === 'number' ? (el.value === '' ? null : Number(el.value)) : el.value}}, 'Saved.'); touched.delete(el); render(); };

// ---- Notices
async function sendNotice(nodes, title, body) {
  const graph = `notice-${Date.now()}`, params = {title, ...(body ? {body} : {})};
  const parts = nodes.map((node_id, i) => ({part_id: nodes.length === 1 ? 'notice' : `notice-${i + 1}`, node_id, capability: 'notify.show', action: 'show', params,
    resource_id: null, model_id: null, backend: null, model_role: null, max_execution_ms: 10000, max_result_bytes: 4096,
    depends_on: [], repeat_safe: false, max_attempts: 1, continuous: null, yield_to_user: true, alternates: []}));
  await graphCommand({operation: 'propose', graph, spec: {parts}});
  await graphCommand({operation: 'approve', graph});
}
function noticesPage() {
  const online = devicesNow().filter(d => d.connected && (d.capabilities ?? []).includes('notify.show'));
  const sent = state.graphs.filter(isNotice).sort((a, b) => b.created_ms - a.created_ms).slice(0, 40);
  return h('div', {class: 'page two'}, h('section', null, h('h2', null, 'Sent'), tableOf(['When', 'To', 'Notice', 'State'], sent.map(g => h('tr', {'data-key': g.graph_id}, h('td', null, dateTime(g.created_ms)),
      h('td', {class: 'wrap'}, listed((g.parts ?? []).map(p => names()[p.node_id] ?? 'a node'))), h('td', {class: 'wrap'}, g.parts?.[0]?.title ?? 'Notice'), h('td', {class: 'dim'}, g.status === 'succeeded' ? 'shown' : words(g.status)))), 'Nothing sent yet.')),
    h('section', null, h('h2', null, 'Send one'), dimP('It appears on screen over whatever they are doing, and never takes the keyboard or mouse.'),
      h('form', {class: 'form notice-form'}, h('select', {name: 'to', 'aria-label': 'Send to'}, options([['', 'Everyone'], ...groupList().map(g => [`group:${g.id}`, g.name]), ...online.map(d => [d.node_id, d.name || d.node_id])], '')),
        h('input', {name: 'title', maxlength: 120, placeholder: 'What should it say?', 'aria-label': 'Notice'}), h('textarea', {name: 'body', rows: 3, placeholder: 'More text, if you like', 'aria-label': 'More text'}),
        h('button', {type: 'submit', class: 'btn main', disabled: !online.length}, 'Show it')),
      smallP(online.length ? 'Sound, volume and position are under Settings.' : 'No node that can show notices is online.')));
}
addEventListener('submit', async event => {
  if (!event.target.matches?.('.notice-form')) return;
  event.preventDefault();
  const form = event.target, to = form.elements.to.value, title = form.elements.title.value.trim(), button = form.querySelector('[type=submit]');
  const able = devicesNow().filter(d => d.connected && (d.capabilities ?? []).includes('notify.show')).map(d => d.node_id);
  const nodes = to.startsWith('group:') ? able.filter(id => groupList().find(g => g.id === to.slice(6))?.members?.includes(id)) : to ? [to] : able;
  button.disabled = true;
  try {
    if (!title) throw new Error('Write what it should say first.');
    if (!nodes.length) throw new Error('No node there is online.');
    await sendNotice(nodes.slice(0, 64), title, form.elements.body.value.trim());
    form.elements.title.value = form.elements.body.value = '';
    toast('Sent.');
    refresh();
  } catch (error) { toast(error.message, 'bad'); }
  button.disabled = false;
});

// ---- Settings
// One list for every PC, a group or one PC. An empty value means the usual
// one: the group's, then the network's, then what eef starts with.
let settingsFor = 'network';
const YES_NO = [['true', 'yes'], ['false', 'no']];
const SETTINGS = [
  ['Notices', 'notices', [['enabled', 'Show notices', YES_NO], ['sound_volume', 'Sound volume', 'percent, 0 to 200', [0, 200]],
    ['anchor', 'Where they show', [['bottom-centre', 'bottom'], ['centre', 'middle'], ['top-centre', 'top'], ['free-space', 'where there is room']]], ['box_opacity', 'Darkness behind the text', 'percent, 0 to 100', [0, 100]]]],
  ['When a node counts as in use', 'busy', [['enabled', 'Notice it by itself', YES_NO], ['cpu', 'Other programs use this much CPU', 'percent, 0 is off', [0, 100]], ['gpu', 'Other programs use this much GPU', 'percent, 0 is off', [0, 100]],
    ['ram', 'Memory is this full', 'percent, 0 is off', [0, 100]], ['vram_mb', 'Other programs hold this much video memory', 'MB, 0 is off', [0, 1048576]], ['sustain_seconds', 'For at least this long', 'seconds', [1, 3600]], ['fullscreen', 'Full screen counts as in use', YES_NO]]],
];
const presetFor = target => {
  const g = state.groups?.groups;
  return target === 'network' ? g?.network : target.startsWith('node:') ? g?.nodes?.[target.slice(5)] : g?.groups?.find(x => x.id === target)?.preset;
};
ACT['settings-for'] = el => { settingsFor = el.value; builtPage = null; render(); };
ACT.setting = async el => {
  const {section, id} = el.dataset, raw = el.value.trim();
  let v = raw === '' ? undefined : raw === 'true' ? true : raw === 'false' ? false : el.type === 'number' ? Number(raw) : raw;
  if (typeof v === 'number' && (!Number.isInteger(v) || v < Number(el.min) || v > Number(el.max))) throw new Error(`Use a whole number from ${el.min} to ${el.max}.`);
  if (id === 'box_opacity' && v !== undefined) v = String(v / 100);
  await changeGroups({preset: {target: settingsFor, preset: presetWith(presetFor(settingsFor), section, id, v)}});
  toast('Saved. Send it to the nodes when you are ready.');
};
ACT['send-settings'] = async () => {
  const reply = await send('POST', '/api/commands/node-groups/apply', settingsFor.startsWith('node:') ? {node: settingsFor.slice(5)} : {});
  state.applied = (reply.nodes ?? []).map(n => `${names()[n.node_id] ?? n.node_id}: ${(n.requests ?? []).map(q => words(q.outcome)).join(', ') || 'nothing to send'}`);
  if (!state.applied.length) state.applied = ['No node is connected.'];
  builtPage = null;
  render();
};
ACT['on-connect'] = el => changeGroups({apply_on_connect: {enabled: el.checked}});
function settingsPage() {
  const groups = state.groups?.groups, own = presetFor(settingsFor);
  const row = (section, [id, label, kind, range]) => {
    const show = v => v === undefined ? undefined : id === 'box_opacity' ? Math.round(Number(v) * 100) : v;
    const mine = show(own?.[section]?.[id]), usual = show(usualValue(groups, settingsFor, section, id));
    const named = Array.isArray(kind) ? kind.find(([v]) => v === String(usual))?.[1] : usual;
    const props = {'data-on': 'setting', 'data-section': section, 'data-id': id, 'data-key': `${settingsFor}/${section}/${id}`};
    return h('label', {class: 'opt'}, h('span', null, label, Array.isArray(kind) ? null : h('small', null, kind)), Array.isArray(kind)
      ? h('select', props, options([['', named === undefined ? 'not set' : `usual: ${named}`], ...kind], mine ?? ''))
      : h('input', {...props, type: 'number', min: range[0], max: range[1], step: 1, placeholder: named === undefined ? 'not set' : `usual: ${named}`, value: mine ?? ''}));
  };
  const lazy = (path, show) => {
    const out = h('div', {class: 'facts'}, missing('reading…'));
    get(path).then(v => out.replaceChildren(...show(v))).catch(() => out.replaceChildren(missing('not available')));
    return out;
  };
  return h('div', {class: 'page'},
    inline('Settings for', h('select', {'data-on': 'settings-for'}, options([['network', 'every node'], ...groupList().map(g => [g.id, `the group ${g.name}`]), ...devicesNow().map(d => [`node:${d.node_id}`, d.name || d.node_id])], settingsFor))),
    SETTINGS.map(([title, section, list]) => h('section', {class: 'opts'}, h('h2', null, title), list.map(s => row(section, s)))),
    actsRow(btn('Send to the connected nodes', 'send-settings', {}, 'btn main'), h('label', {class: 'tick'}, h('input', {type: 'checkbox', 'data-on': 'on-connect', checked: groups?.apply_on_connect === true}), 'Also send them whenever a node connects')),
    state.applied ? h('div', {class: 'note-box'}, state.applied.map(t => h('p', null, t))) : null,
    smallP('Each node decides whether it takes settings from here. The person at a node can always change them there.'),
    h('div', {class: 'cols', 'data-async': ''},
      box('sound for the whole network', 'Every node uses it, unless the person there chose their own.', [networkSoundForm()]),
      box('finished jobs', 'How many each node keeps, and how much space they may use.', [jobStorageForm()]),
      box('updates', 'Change it with eef update.', [lazy('/api/update/status', u => [line('version', u.current_version ?? '–'), line('latest', u.latest_version ?? '–'), line('updates', u.enabled ? `on, ${words(u.policy ?? '')}` : 'off'),
        line('feed', u.feed_paused ? 'paused' : 'active'), line('last checked', ago(u.last_checked_ms, Date.now()) ?? '–')])]),
      box('automatic permissions', 'Each node checks every permission again by itself.', [lazy('/api/commands/standing-grants', g => [line('automatic', g.auto_grant?.enabled ? 'on' : 'off'),
        line('safe kinds', words((g.auto_grant?.safe ?? []).join(', ')) || '–'), line('never automatic', (g.never_automatic ?? []).join('; ') || '–')])]),
      box('this coordinator', 'The part of eef that hands out work.', coordinatorRows(state.status, state.link, Date.now()).map(([k, v]) => line(k, v)))),
    smallP('If this page ever breaks, the ', h('a', {class: 'jump', href: '/app/recovery'}, 'built-in page'), ' always works.'));
}

// Each page: title, builder and the colour it has in the coloured themes.
const PAGES = {
  home: ['Home', homePage, 'var(--hero)'], pcs: ['Nodes', pcsPage, 'var(--p1)'], network: ['Network', networkPage, 'var(--p3)'], jobs: ['Jobs', jobsPage, 'var(--p0)'],
  models: ['Models', modelsPage, 'var(--p4)'], modules: ['Modules', modulesPage, 'var(--p2)'], chat: ['Chat', chatPage, 'var(--p1)'], notices: ['Notices', noticesPage, 'var(--p5)'], settings: ['Settings', settingsPage, 'var(--p3)'],
};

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

// Change an eef node's own settings from here, through the coordinator
// (POST /api/devices/{id}/manage). The node applies them only when it allows
// remote management; a restart of that node applies them.
const manage = (nodeId, action, params = {}) => post(`/api/devices/${encodeURIComponent(nodeId)}/manage`, {action, params});
// Restart that PC or end one program on it. The person at that PC is asked
// first unless they chose Always there (docs/OWNER-CONTROL.md).
function disruptiveForm(d) {
  const who = d.name || d.node_id, reason = 'asked from the eef dashboard';
  const act = (text, prepare) => button(text, async () => {
    const [action, params, question] = prepare();
    if (question && !confirm(question)) return;
    told(await manage(d.node_id, action, {...params, reason}), 'Done on that node.');
  });
  const delay = entry({type: 'number', min: 30, max: 3600, value: 60}), minutes = entry({type: 'number', min: 1, max: 30, value: 10});
  const pid = entry({type: 'number', min: 1, placeholder: 'process id'}), name = entry({placeholder: 'game.exe'});
  const label = (text, ...controls) => inline(text, controls);
  return h('div', {class: 'form'}, label('warning, seconds', delay),
    act('Restart this PC', () => ['restart_pc', {delay_s: Number(delay.value)}, `Restart ${who} after ${delay.value} seconds? Unsaved work there may be lost.`]),
    label('program', pid, name), act('End this program', () => {
      const program = name.value.trim();
      if (!pid.value || !program) throw new Error('Give the process id and the program file name.');
      return ['end_program', {pid: Number(pid.value), name: program}, `End ${program} (${pid.value}) on ${who}? Unsaved work in it is lost.`];
    }), label('minutes', minutes), act('Ask for mouse and keyboard', () => ['input_control_session', {minutes: Number(minutes.value)}]),
    smallP('The person at that node is asked first unless they chose Always there.'));
}
function configureForm(d) {
  const status = dim('Loads this PC\'s settings when opened.'), fields = element('div', 'fields');
  const close = () => { form.classList.remove('editing'); render(true); };
  const load = button('configure this PC', async () => {
    form.classList.add('editing');
    status.textContent = 'asking the node…';
    let config;
    try {
      const reply = await manage(d.node_id, 'get');
      config = reply.config ?? reply;
    } catch (error) {
      status.textContent = error.message;
      setTimeout(close, 4000);
      return;
    }
    const input = (label, path, value) => { const control = entry({value: value ?? ''}); control.dataset.field = path; return field(label, control); };
    const save = h('button', {type: 'submit', class: 'chip on'}, 'save on this PC');
    fields.replaceChildren(input('name', 'name', config.name), input('area, outer first (Home / Study)', 'metadata.area', (config.metadata?.area ?? []).join(' / ')),
      ...(config.metadata?.resources ?? []).map((r, i) => input(`${r.capability ?? 'resource'} ${r.id ?? i + 1}`, `metadata.resources.${i}.name`, r.name)), save, button('cancel', close));
    load.hidden = true;
    status.textContent = 'Change and save; it restarts to apply.';
    form.onsubmit = async event => {
      event.preventDefault();
      save.disabled = true;
      try {
        const next = structuredClone(config);
        for (const {dataset, value} of fields.querySelectorAll('input[data-field]')) {
          pathSet(next, dataset.field, dataset.field === 'metadata.area' ? value.split('/').map(a => a.trim()).filter(Boolean) : value.trim());
        }
        await manage(d.node_id, 'save', {config: next});
        status.textContent = 'saved; restarting that eef node to apply…';
        const again = await manage(d.node_id, 'restart').catch(() => null);
        form.classList.remove('editing');
        toast(`Saved on ${d.name || d.node_id}.${again && !asked(again) ? '' : ' It applies after eef restarts there.'}`);
      } catch (error) {
        status.textContent = error.message;
        save.disabled = false;
      }
    };
  });
  const form = h('form', {class: 'form configure', 'data-node': d.node_id}, load, status, fields);
  return form;
}

// ---- updating in place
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
const keyOf = el => (el.nodeType === 1 ? el.dataset?.key || el.id || '' : '');
const sameKind = (a, b) => a.nodeType === b.nodeType && a.nodeName === b.nodeName && keyOf(a) === keyOf(b);
const FIELD = /^(INPUT|TEXTAREA|SELECT)$/;
// UI state that the person changed on screen and a rebuild does not know.
const KEPT_CLASSES = ['editing', 'over'];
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
    if (name === 'style') { if (from.style.cssText !== to.style.cssText) from.style.cssText = to.style.cssText; continue; }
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
  // A field in use keeps its text, but one that may no longer be used is shut.
  if (inUse(from)) { if (to.disabled && !from.disabled) from.disabled = true; twins.set(to, from); return from; }
  // A plain button with another label does something else, so its action goes too.
  const relabelled = to.nodeName === 'BUTTON' && !to.children.length && from.textContent !== to.textContent;
  if (relabelled || to.hasAttribute('data-replace') || to.classList.contains('ichart')) { from.replaceWith(to); return to; }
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
// Pages with settings are built once (again when the first data arrives), so
// typing is never lost; the others follow every refresh.
const LIVE = new Set(['home', 'pcs', 'network', 'jobs', 'models', 'modules', 'chat', 'notices']);
const isLive = page => LIVE.has(page) || /^(x|now)\//.test(page);
let builtPage = null, builtWithData = false;
function render(force = true) {
  let def = pageOf(state.page);
  // A module's page whose module is not there (yet, or any more).
  if (!def) def = [state.ui ? 'Page not found' : '…', () => h('div', {class: 'page'}, empty(state.ui ? 'The module with this page is off or removed.' : 'reading…')), 'var(--p0)'];
  const [title, build, colour] = def;
  document.documentElement.style.setProperty('--tab', colour);
  $('page-title').textContent = title;
  $('page-title').className = ['home', 'chat'].includes(state.page) ? 'unseen' : '';
  if (force || builtPage !== state.page || isLive(state.page) || !builtWithData) {
    builtWithData = Boolean(state.status) && (NODE.on || Boolean(state.groups));
    // Chat follows new messages only when it is already at the end.
    const log = document.querySelector('.chat-log'), follow = log && log.scrollHeight - log.scrollTop - log.clientHeight < 50;
    const view = build(), current = $('view').firstChild;
    if (builtPage !== state.page || !current) { $('view').replaceChildren(view); $('view').scrollTop = 0; } else morph(current, view);
    if (follow && log.isConnected) log.scrollTop = log.scrollHeight;
    builtPage = state.page;
  }
  menu();
  if (force) $('nav').querySelector('.on')?.scrollIntoView({block: 'nearest', inline: 'center'});
  renderPanel();
  drawWires();
  $('role').textContent = NODE.on ? nodeRole() : state.status ? `eef ${state.status.version ?? ''} on ${hubName() ?? 'this PC'}` : 'connecting…';
}
function answering(problem) {
  $('conn').hidden = !problem;
  $('conn').textContent = problem;
}

// ---- refresh
// The coordinator's event stream, read from where the last read ended.
async function readEvents() {
  try {
    if (state.eventSeq === null) {
      const head = await get('/api/events?limit=1');
      state.eventSeq = Math.max(0, (head.latest_seq ?? 0) - 80);
    }
    const page = await get(`/api/events?after_seq=${state.eventSeq}&limit=80`);
    const names_ = names();
    state.events.push(...(page.events ?? []));
    if (state.events.length > 400) state.events.splice(0, state.events.length - 400);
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
const REFRESH_MS = 2000;
let timer = null, tick = 0;
async function refresh() {
  try {
    const slow = tick % 3 === 0;
    tick += 1;
    const [status, trust, graphs, ui] = await Promise.all([
      get('/api/status'), get('/api/commands/nodes'),
      slow || state.graphs.some(g => g.status === 'running') ? get('/api/commands/graphs') : null, slow ? get('/api/commands/ui') : null,
      slow ? readGroups() : null, slow || state.page === 'chat' ? readChat() : null,
      state.panel?.kind === 'add' ? readInvites() : null,
      state.catalogue ? null : get('/api/commands/modules/catalogue').then(r => { state.catalogue = r.modules; }, () => {}),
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
    if (ui) state.ui = ui;
    remember(state.history, status, Date.now());
    saveHistory();
    state.link = {last_ok_ms: Date.now(), failures: 0, since_ms: null};
    answering('');
  } catch {
    state.link.failures += 1;
    state.link.since_ms ??= Date.now();
    answering(`The coordinator is not answering${state.link.last_ok_ms ? `. Last answer ${ago(state.link.last_ok_ms, Date.now())}` : ''}. This page reconnects by itself.`);
  }
  render(false);
}
function schedule() {
  clearTimeout(timer);
  if (document.visibilityState === 'visible') (NODE.on ? nodeRefresh() : refresh()).finally(() => { clearTimeout(timer); timer = setTimeout(schedule, REFRESH_MS); });
}

// ---- this PC's eef node
// The same dashboard, served by the eef node on this PC (eefn, port 51336),
// shows this PC's own pages: its connection, models, permissions, requests
// from other PCs, jobs and settings. It talks only to that eef node's local
// API. Settings are edited in a working copy and saved together.
const NODE = {on: false, status: null, config: null, saved: null, models: null, modules: null, offers: null,
  llama: null, remote: null, chat: null, jobs: null, job: null, jobId: null, startup: null, bypass: null, dev: null, reply: '',
  shows: [], shown: null, asking: null, update: '', found: null, modelSearch: '', pending: false};
async function local(path, method, body) {
  const response = await reach(path, method, body);
  let reply;
  try { reply = await response.json(); } catch { throw new Error('The eef node is restarting or not reachable; this page reconnects by itself.'); }
  if (!response.ok) throw new Error(reply.error || `${path} answered ${response.status}`);
  return reply;
}
const askModules = action => local('/api/commands/modules', 'POST', action);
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
  hear(b, 'click', attempt(async () => { b.disabled = true; try { await action(); } finally { b.disabled = false; } }));
  return b;
}
function saveBar() {
  let bar = $('node-save');
  if (!bar) {
    bar = element('div', 'save-bar');
    bar.id = 'node-save';
    bar.append(element('span', '', 'unsaved changes on this node'),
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
  const input = entry({type, placeholder, maxLength: max});
  const v = pathGet(NODE.config, path);
  input.value = area ? (Array.isArray(v) ? v.join(' / ') : '') : (v ?? '');
  hear(input, 'input', () => nodeEdit(path, area ? input.value.split('/').map(s => s.trim()).filter(Boolean) : input.value));
  return field(label, input, help);
}
function cfgSelect(label, path, list, help) {
  const select = h('select', null, options(list, pathGet(NODE.config, path) ?? list[0][0]));
  hear(select, 'change', () => nodeEdit(path, select.value));
  return field(label, select, help);
}
// A permission switch. It counts at once, apart from the settings that wait
// for Save, so those keep their edits.
async function permit(feature, enabled) {
  const {runtime_id} = await local('/api/diagnostics');
  const ask = command => local('/api/commands/permissions', 'POST', {schema_version: 1, expected_node_id: NODE.config.node_id, expected_runtime_id: runtime_id, command});
  const {saved_digest} = await ask({operation: 'show'});
  const done = await ask({operation: 'set', feature, enabled, expected_digest: saved_digest});
  if (NODE.devices?.[feature]) NODE.devices = null;
  const {config} = await local('/api/config');
  for (const path of [PERMITS[feature], 'permissions.full_access']) for (const copy of [NODE.config, NODE.saved]) pathSet(copy, path, structuredClone(pathGet(config, path)));
  saveBar();
  const waits = done.features.some(f => f.feature === feature && f.saved !== f.applied);
  toast(waits ? 'Saved. A restart applies it.' : enabled ? 'Allowed now.' : 'Off now.');
}
const PERMITS = {filesystem_read: 'permissions.filesystem.read', filesystem_write: 'permissions.filesystem.write', process_execution: 'permissions.process.enabled', applications: 'permissions.applications.enabled',
  http_requests: 'permissions.http.enabled', wake_on_lan: 'permissions.wake_on_lan.enabled', microphone: 'permissions.media.microphone', audio_output: 'permissions.media.audio_output', text_to_speech: 'permissions.media.tts',
  speech_to_text: 'permissions.stt.enabled', camera: 'permissions.media.camera', screen_capture: 'permissions.media.screen_capture', input_control: 'permissions.media.input_control', remote_updates: 'permissions.remote_updates'};
// What the bypass skips decides nothing while it is on: dark, fixed, and why.
const HELD = 'Bypass everything is on: allowed, and can’t be changed here.';
function held(node, why = HELD) {
  if (!NODE.bypass?.enabled) return node;
  node.classList.add('held');
  node.title = why;
  for (const x of node.querySelectorAll('input, select, button')) x.disabled = true;
  return node;
}
function permitSwitch(feature, label, help, risk = false) {
  // Speech recognition needs its service, bypass or not.
  const fixed = NODE.bypass?.enabled && feature !== 'speech_to_text';
  if (fixed) [help, risk] = [HELD, false];
  const row = element('label', 'switch'), tick = entry({type: 'checkbox', checked: fixed || pathGet(NODE.config, PERMITS[feature]) === true}), words = element('span');
  hear(tick, 'change', attempt(async () => { tick.disabled = true; try { await permit(feature, tick.checked); } catch (error) { tick.checked = !tick.checked; throw error; } finally { tick.disabled = false; } }));
  words.append(element('b', '', label), element('small', risk ? 'risk' : 'dim', help));
  row.append(tick, words);
  return fixed ? held(row) : row;
}
const CONNECTION = {
  paused: ['connection stopped', 'This eef node is not connecting. Resume when you are ready; models and settings are kept.'],
  checking: ['checking', 'Checking that the coordinator is reachable before connecting.'],
  connected: ['connected', 'Connected to the coordinator; this node offers what you allowed.'],
  backup: ['connected to the backup coordinator', 'The main coordinator is not answering. This node goes back to it by itself; chat waits until then.'],
  connecting: ['connecting', 'Signing in to the coordinator.'],
  retrying: ['reconnecting', 'The coordinator is not reachable; retrying in the background.'],
  disconnected: ['disconnected', 'The connection was lost. Retry, or choose another coordinator on the network page.'],
  leaving: ['the coordinator is restarting', 'It said so before it went. This node connects again by itself.'],
  waiting: ['waiting for a coordinator', 'Join with an invite on the Network page.'],
  starting: ['starting', 'Preparing this eef node.'],
  error: ['needs attention', 'Something could not start. The details are on the network page.'],
};
const connectionWords = s => /clocks of this PC/.test(s?.connection?.last_error) && s.connection.state !== 'connected' ? ['the clock is wrong', 'The clocks of this PC and the coordinator are more than 5 minutes apart. Set the time in the Windows settings; it connects again by itself.'] : CONNECTION[s?.connection?.state === 'connected' && s.connection.backup ? 'backup'
  : ['retrying', 'checking', 'connecting', 'disconnected'].includes(s?.connection?.state) && Date.now() < (s.coordinator_leaving_ms || 0) + 300000 ? 'leaving' : s?.connection?.state] ?? ['not reachable', 'This eef node is not answering. It may be restarting.'];
function nodeRole() {
  const s = NODE.status;
  return s ? `${s.name || 'This node'} · ${connectionWords(s)[0]} · eefn ${s.version ?? '?'}` : 'connecting…';
}
function capabilityName(id) {
  return ({'llm.infer': 'text AI', 'vlm.analyze': 'image understanding', 'system.info': 'node information', 'filesystem': 'files',
    'process.exec': 'programs', 'application.control': 'apps', 'http.request': 'web access', 'stt.transcribe': 'speech recognition',
    'network.wol': 'waking nodes', 'audio.capture': 'microphone', 'audio.play': 'speakers', 'tts.speak': 'voice',
    'camera.capture': 'camera', 'screen.capture': 'screen', 'input.control': 'mouse and keyboard'})[id] ?? id;
}
// Skipping eef's own checks on this PC. Only this PC's page has the switch.
const BYPASS = 'Modules, and the owner of the network this node is in, can then do anything your Windows account can here without asking. Requests from friends’ nodes still need that owner’s approval.';
async function setBypass(enabled) {
  NODE.bypass = await local('/api/v1/settings/bypass', 'PUT', {enabled});
  builtPage = null;
  toast(NODE.bypass.enabled ? 'eef no longer asks on this node.' : 'eef asks on this node again.');
  rebuild();
}
async function setDev(enabled) {
  NODE.dev = await local('/api/v1/settings/dev-mode', 'PUT', {enabled});
  toast(`This node takes ${NODE.dev.takes}.`);
  rebuild();
}
// A switch with its own file on this PC, and what it does and leaves alone.
function ownSwitch(title, name, about, now, set, question) {
  const tick = entry({type: 'checkbox', checked: now.enabled});
  const list = (title, items) => items?.length ? [element('b', '', title), h('ul', {class: 'skips'}, items.map(text => h('li', null, text)))] : [];
  hear(tick, 'change', attempt(async () => {
    const on = tick.checked;
    tick.checked = !on;
    if (on && question && !confirm(question)) return;
    await set(on);
  }));
  return box(title, '', [h('label', {class: 'switch'}, tick, h('span', null, h('b', null, name), about)),
    ...(now.note ? [h('p', {class: 'warn'}, now.note)] : []), ...list('It skips', now.skips), ...list('It does not change', now.keeps)], {className: 'wide'});
}
const offered = u => `${u.latest_version}${u.test_build ? ' (test build)' : ''}`;
async function findUpdate() {
  NODE.update = 'checking…'; render();
  let u = {};
  try {
    u = await local('/api/update/check', 'POST', {});
    NODE.update = (u.update_available ? `${offered(u)} is available.` : 'Up to date.') + (u.test_feed_error ? ` Test builds could not be checked: ${u.test_feed_error}` : '');
  } catch (error) { NODE.update = error.message; }
  render();
  return u;
}
function banners() {
  const out = [];
  if (NODE.bypass?.enabled) {
    out.push(box('bypass is on', 'eef asks and checks nothing on this node. Dark settings wait until you turn it off.', [], {className: 'wide note-box', actions: [
      button('turn it off', () => setBypass(false), 'chip on')]}));
  }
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
  const told_ = `${job?.id} ${job?.state}`;
  if (job?.state && job.state !== 'idle' && NODE.seen !== told_) {
    const known = Number.isFinite(job.completed) && Number.isFinite(job.total) && job.total > 0;
    const text = job.state === 'downloading'
      ? `${job.phase ?? 'downloading'}${known ? ` · ${sizeText(job.completed)} of ${sizeText(job.total)}` : ''}`
      : job.error ?? job.message ?? job.state;
    const bar = element('progress');
    bar.max = 100;
    if (known) bar.value = Math.min(100, Math.round(100 * job.completed / job.total));
    out.push(box(`model download: ${job.name ?? job.model_id ?? 'model'}`, text, job.state === 'downloading' ? [bar] : [],
      {className: 'wide', actions: job.state !== 'downloading' ? [button('hide', () => { NODE.seen = told_; rebuild(); })]
        : job.cancel_requested ? [] : [button('cancel', () => local('/api/models/cancel', 'POST', {id: job.id}))]}));
  }
  return out;
}

function nodePage(name) {
  const page = element('div', name);
  page.append(...banners());
  return page;
}
// ---- what programs of modules on this PC show, such as eve. They describe it
// in blocks (docs/MODULE-LINK.md) and this draws it; none of it is their code.
const askShows = (operation, fields = {}) => local('/api/commands/module-views', 'POST', {operation, ...fields});
const readShows = () => askShows('list').then(({pages}) => { NODE.shows = (pages ?? []).map(p => ({...p, key: `now/${p.module}`})); }).catch(() => {});
const pressShow = (module, b) => button(b.label, () => askShows('do', {module, name: b.name, value: b.value ?? ''}), {main: 'chip on', remove: 'remove'}[b.kind] ?? 'chip');
function sayForm(module, b) {
  const form = h('form', {class: 'show-form', 'data-key': `ask-${b.name}`}), text = h('textarea', {rows: 1, maxlength: 4096, 'aria-label': b.label, placeholder: b.label});
  hear(text, 'input', () => form.classList.toggle('editing', text.value !== ''));
  hear(text, 'keydown', event => { if (event.key === 'Enter' && !event.shiftKey && !event.isComposing) { event.preventDefault(); form.requestSubmit(); } });
  hear(form, 'submit', attempt(async () => {
    const value = text.value.trim();
    if (!value) return;
    await askShows('do', {module, name: b.name, value});
    text.value = '';
    form.classList.remove('editing');
  }));
  form.append(text, h('button', {type: 'submit', class: 'btn main'}, b.button));
  return form;
}
const SHOWN = {
  heading: b => h('h2', null, b.text),
  text: b => h('p', {class: b.quiet ? 'dim' : null}, b.text),
  thread: b => h('ol', {class: 'chat-log show-log', 'data-key': 'log'}, b.entries.length ? b.entries.map(e => h('li', {class: e.mine ? 'mine' : e.from ? null : 'event', 'data-key': e.id},
    e.from ? h('small', null, [e.from, e.at_ms ? new Date(e.at_ms).toLocaleTimeString([], {hour: '2-digit', minute: '2-digit'}) : null].filter(Boolean).join(', ')) : null, e.text)) : h('li', {class: 'event'}, 'Nothing yet.')),
  list: (b, m) => h('div', {class: 'table'}, b.items.map(i => keyRow(i.id, h('div', {class: 'title'}, i.title, i.text ? h('small', {class: 'dim'}, i.text) : null), ...i.buttons.map(x => pressShow(m, x))))),
  buttons: (b, m) => actsRow(b.buttons.map(x => pressShow(m, x))),
  ask: (b, m) => sayForm(m, b),
};
function showPage(module) {
  follow();
  const page = nodePage('page shows'), s = NODE.shown?.module === module ? NODE.shown : null;
  const asks = asksOf().filter(m => m.id === module);
  if (asks.length) page.append(asksBox(asks));
  if (!s?.view) page.append(empty(s ? 'It is not running now.' : 'reading…'));
  // It opens at the newest line.
  queueMicrotask(() => {
    const log = document.querySelector('.show-log');
    if (log && !bottom.has(log)) { log.scrollTop = log.scrollHeight; bottom.add(log); }
  });
  if (s?.view) page.append(...s.view.blocks.map(b => SHOWN[b.type]?.(b, module) ?? empty('This needs a newer dashboard.')));
  return page;
}
const showing = () => state.page?.startsWith('now/') && document.visibilityState === 'visible' ? state.page.slice(4) : null;
// While such a page is open, one question stays open until there is news.
let following = null;
async function follow() {
  const module = showing();
  if (!module || following === module) return;
  following = module;
  while (showing() === module) {
    const after = NODE.shown?.module === module ? NODE.shown.revision : null;
    try {
      const next = await askShows('show', {module, after});
      if (showing() !== module) break;
      if (next.revision !== after) { NODE.shown = next; render(false); }
    } catch { await new Promise(done => setTimeout(done, 3000)); }
  }
  if (following === module) following = null;
}
// What a module that is on would like to use, until the person here answered.
const LATER = 'eef.modules.later';
const asksOf = () => (NODE.modules ?? []).filter(m => m.enabled && !stored(LATER, []).includes(m.id)).map(m => ({id: m.id, uses: usesOf(m).filter(u => !u.on)})).filter(m => m.uses.length);
const shownAs = id => MODULE_NAMES[id] ?? NODE.shows.find(p => p.module === id)?.title ?? id.split('.').pop();
const asksBox = asks => box('a module asks', 'You choose what it may do. You can change each one later on the Modules page.', asks.map(({id, uses}) => h('div', {class: 'table', 'data-key': id},
  uses.map(u => keyRow(u.what, h('div', {class: 'title whole'}, `${shownAs(id)} would like to ${USES[u.what]}`, u.what === 'models' ? h('small', {class: 'dim'}, 'It cannot answer you without this.') : null), button('allow', () => moduleDo('permit', {module: id, what: u.what, off: false}, 'Allowed.'), 'chip on'))),
  button('not now', async () => { store(LATER, [...stored(LATER, []), id]); rebuild(); }))), {className: 'wide'});
function pcPage() {
  const s = NODE.status ?? {};
  const page = nodePage('page cols');
  const [title, help] = connectionWords(s);
  const hw = s.hardware ?? {};
  const on = Object.values(s.permissions ?? {}).flatMap(v => Object.values(v ?? {})).filter(v => v === true).length;
  const paused = s.connection?.state === 'paused';
  // First things first: joining, then what modules ask, then their pages.
  if (NODE.config && NODE.config.auth_mode !== 'node_credential' && s.connection?.state !== 'connected') page.append(joinBox());
  const asks = asksOf(), here = new Set((NODE.modules ?? []).map(m => m.id)), came = (NODE.offers ?? []).filter(o => o.index === 'this eef node' && !here.has(o.entry.id)), newer = (NODE.modules ?? []).filter(m => m.update);
  const offers = (title, help, rows) => rows.length && page.append(box(title, help, rows.map(([id, words, name, act]) => h('div', {class: 'table', 'data-key': id}, keyRow('get', h('div', {class: 'title whole'}, words), button(name, act, 'chip on'))))));
  if (NODE.modules) offers('came with eef', 'Not installed yet. Get it if you want it.', came.map(({entry: e}) => [e.id, e.description, `get ${e.id.split('.').pop()}`, () => getModule(e.id)]));
  offers('newer versions', 'Yours keeps working until you choose this.', newer.map(m => [m.id, `${shownAs(m.id)} ${m.update.version}`, newerSize(m), () => updateModule(m)]));
  if (asks.length) page.append(asksBox(asks));
  if (NODE.shows.length) page.append(box('on this node', '', NODE.shows.map(p => h('a', {class: 'btn main', href: `#${p.key}`}, `Open ${p.title}`))));
  page.append(box(title, help, [
    line('name', s.name || 'not named'),
    line('coordinator', s.coordinator_name || pathGet(NODE.config, 'coordinator_name') || s.connection?.address || 'not chosen'),
    line('processor', hw.cpu_name || missing()),
    line('memory', hw.ram_mb ? gb(hw.ram_mb * 1048576) : missing()),
    line('graphics', hw.gpu_model || missing()),
    line('permissions on', String(on)),
    line('models offered', String(s.models?.length ?? 0)),
  ], {actions: [button(paused ? 'resume connection' : 'stop connection', async () => {
    await local('/api/network/pause', 'POST', {paused: !paused});
    await nodeLoadConfig();
  }), button('restart', nodeRestart)]}));
  // Ask the network through this eef node.
  // Not a .chat-form: what is typed here goes to the coordinator, never to chat.
  const form = element('form', 'form ask-form');
  const text = element('textarea');
  text.rows = 2;
  text.placeholder = 'ask your network';
  hear(text, 'input', () => form.classList.toggle('editing', text.value !== ''));
  const ask = element('button', 'chip on', NODE.asking ? 'waiting…' : 'send');
  ask.type = 'submit';
  ask.disabled = Boolean(NODE.asking);
  const stop = button('stop waiting', async () => NODE.asking?.abort());
  stop.hidden = !NODE.asking;
  form.append(text, ask, stop);
  hear(form, 'submit', attempt(async () => {
    if (!text.value.trim() || NODE.asking) return;
    if (NODE.status?.connection?.state !== 'connected') throw new Error('Connect this eef node first.');
    const controller = new AbortController();
    NODE.asking = controller;
    NODE.reply = 'waiting for your network…';
    render();
    try {
      const response = await fetch(`${BASE}/api/chat`, {method: 'POST', headers: {'Content-Type': 'application/json'},
        body: JSON.stringify({message: text.value}), signal: controller.signal});
      const reply = await response.json();
      if (!response.ok) throw new Error(reply.error || 'The request failed.');
      NODE.reply = /interpreter_unavailable/.test(reply.reply) ? 'Nothing ran: no model in this network is chosen to understand requests yet. Your request is saved.' : reply.reply || 'Done.';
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

const lendTick = (on, text, small, call) => { const t = entry({type: 'checkbox', checked: Boolean(on)}), l = element('label', 'tick'); hear(t, 'change', attempt(async () => { try { NODE.lending = {nodes: NODE.lending?.nodes, ...await local(LENDING, 'POST', call(t.checked))}; } finally { rebuild(); } })); l.append(t, h('span', null, text, h('small', null, small))); return l; };
const byRole = (way, on, text, small) => lendTick(on, text, small, now => ({roles: {[way]: now}}));
const pictureTick = () => NODE.lending.pictures === undefined ? '' : lendTick(NODE.lending.pictures, 'Let it see pictures of this node', 'When eve looks at this screen or through this camera, the picture goes to that node. Only to a node marked as yours, never to a friend’s.', now => ({pictures: {off: !now}}));
const nodeCalled = id => NODE.lending?.nodes?.find(n => n.node === id)?.name || chatPeople().find(p => p.node_id === id)?.name || id;
// Whose model asks whom (docs/MODEL-LENDING.md). Counts right away.
const LENDING = '/api/v1/lending';
async function lendDo(way, node, off) { NODE.lending = {nodes: NODE.lending?.nodes, ...await local(LENDING, 'POST', {[way]: {node, off}})}; rebuild(); }
// The settings go into the link, so a friend only installs and presses Apply.
function friendLink(code) {
  const name = entry({placeholder: 'their node’s own name', maxLength: 100}), tick = (text, on) => { const t = entry({type: 'checkbox', checked: on}), l = element('label', 'inline', text); l.prepend(t); return [t, l]; };
  const [start, a] = tick('suggest starting eef when they sign in', false), [sound, b] = tick('suggest letting eve make sound', false), updates = h('select', null, options([['', 'suggest nothing'], ['ask', 'ask them before updating'], ['auto', 'install updates by itself']]));
  const copy = async text => { await navigator.clipboard.writeText(text); toast('Copied.'); };
  return [field('name for their node', name), a, b, field('updates', updates),
    h('textarea', {readonly: true, rows: 3, value: code, 'aria-label': 'Invite for a friend'}),
    button('copy the link', () => copy(linkTo(code, {...(name.value.trim() ? {name: name.value.trim()} : {}), ...(start.checked ? {start: 'on'} : {}), ...(updates.value ? {updates: updates.value} : {}), ...(sound.checked ? {speakers: 'on', voice: 'on'} : {}), model: 'on'})), 'chip on'),
    button('copy only the invite', () => copy(code)), smallP('They install eef first, then open the link on that node. They tick the settings they want and press Apply.')];
}
function lendingBoxes() {
  const {lends_to, asks, nodes = []} = NODE.lending, invite = NODE.friendInvite;
  const ids = [...new Set([...nodes.map(n => n.node), ...chatPeople().map(p => p.node_id), ...lends_to, ...(asks ? [asks] : [])])].filter(id => id !== NODE.status?.node_id);
  const rows = make => ids.length ? h('div', {class: 'table'}, ids.map(id => keyRow(id, titled(nodeCalled(id)), ...make(id)))) : empty('No nodes to show yet.');
  return [box('lend your model', 'Nodes that may ask the model on this node. They get answers and nothing else, and wait while you need this PC, such as for a game.', [
    byRole('lend', NODE.lending.lends_by_role, 'Let the roles of the network decide too', 'Nodes whose role allows it may ask here, when this node is marked as the owner’s.'),
    rows(id => lends_to.includes(id) ? [element('span', 'status ok', 'may ask'), button('take it back', () => lendDo('to', id, true), 'remove')] : [button('let it ask', () => lendDo('to', id, false))]),
    invite ? h('div', null, h('h3', null, 'For your friend'), ...friendLink(invite.code), smallP(`Send it privately: whoever uses it first joins your network as a borrowed node and may ask your model. It works once, until ${new Date(invite.expires_ms).toLocaleString()}.`))
      : button('invite a friend', async () => { const {invite: made, ...lending} = await local(LENDING, 'POST', {invite: {}}); NODE.friendInvite = made; NODE.lending = {nodes: NODE.lending?.nodes, ...lending}; rebuild(); })]),
  box('ask another node’s model', 'Used when no model on this node can answer.', [
    byRole('ask', NODE.lending.asks_by_role, 'Use the network’s models when my role allows it', 'What modules here ask, such as your conversation with eve, can be read on the node that answers.'),
    pictureTick(),
    rows(id => asks === id ? [element('span', 'status ok', 'asked'), button('stop asking it', () => lendDo('from', id, true), 'remove')]
      : [button('ask this one', () => confirm(`Ask the model on ${nodeCalled(id)}? What modules here ask it, such as your conversation with eve, can be read there.`) && lendDo('from', id, false))]),
    smallP('Its owner has to let this node ask too, and that node has to be on.')])];
}
function nodeModelsPage() {
  const m = NODE.models;
  const page = nodePage('page cols');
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
    const row = keyRow(model.id);
    row.append(titled(model.name ?? model.id),
      dim(`${model.source ?? 'local file'}${model.size || model.bytes ? ` · ${sizeText(model.size || model.bytes)}` : ''}`),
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
  page.append(box('models on this node', ollama ? 'From the Ollama service on this PC.' : 'Run by the bundled llama.cpp.',
    [installed.length ? list : empty('No models yet. Install one below or add your own file.'),
      dimP(m.storage ? `${m.storage.free_bytes != null ? `${sizeText(m.storage.free_bytes)} free. ` : ''}${m.storage.message ?? ''}` : '')],
    {actions: [button('check again', nodeLoadModels)]}));
  if (NODE.lending) page.append(...lendingBoxes());
  // Catalogue: nothing downloads until Install.
  const search = entry({type: 'search', placeholder: 'find a model', value: NODE.modelSearch});
  hear(search, 'input', () => { NODE.modelSearch = search.value; render(); });
  const catalogue = element('div', 'table');
  const ram = Number(NODE.status?.hardware?.ram_mb ?? 0) / 1024;
  for (const c of (m.catalog ?? []).filter(c => `${c.name} ${c.description ?? ''}`.toLowerCase().includes(NODE.modelSearch.toLowerCase()))) {
    const row = keyRow(c.id);
    row.append(h('div', {class: 'title rest'}, c.name, h('small', {class: 'dim'}, [c.description, sizeText(c.bytes), c.recommended_ram_gb ? `about ${c.recommended_ram_gb} GB memory${ram && ram < c.recommended_ram_gb ? ' (more than this PC has)' : ''}` : ''].filter(Boolean).join(' · '))),
      installed.some(x => x.id === c.id && x.available !== false) ? element('span', 'status ok', 'installed') : button('install', async () => { await local('/api/models/install', 'POST', {id: c.id}); toast('Downloading. It is not offered until you choose it.'); await nodeLoadModels(); }));
    catalogue.append(row);
  }
  page.append(box('get a model', 'Downloads start only when you choose Install.', [search, catalogue]));
  // Your own models.
  const own = element('div', 'form');
  const inputs = [['name', 'my-model'], ['https address of the .gguf', 'https:…/model.gguf'], ['SHA-256', '64 hex characters'], ['size in bytes', '']].map(([label, placeholder]) => {
    const input = entry({placeholder});
    own.append(field(label, input));
    return input;
  });
  own.append(button('add to the list', async () => {
    const [id, url, sha256, bytes] = inputs.map(i => i.value.trim());
    await local('/api/models/custom', 'POST', {id, name: id, url, sha256: sha256.toLowerCase(), bytes: Number(bytes)});
    toast('Added. Install it from the list when you want it.');
    await nodeLoadModels();
  }));
  const file = entry({placeholder: 'a .gguf file on this PC'});
  const fileName = entry({placeholder: 'name for it'});
  own.append(element('h3', '', 'a model file on this PC'), field('file', file), button('choose file…', async () => { file.value = (await local('/api/pick', 'POST', {kind: 'model'})).path ?? ''; }),
    field('name', fileName), button('use this file', async () => { selectFile(fileName.value, file.value); toast('Chosen. Save and restart to offer it.'); render(); }));
  const ollamaName = entry({placeholder: 'name from the Ollama library'});
  own.append(element('h3', '', 'from Ollama'), field('model', ollamaName),
    button('download', async () => { await local('/api/models/install', 'POST', {id: ollamaName.value.trim()}); await nodeLoadModels(); }));
  page.append(box('your own models', 'eef checks the size and SHA-256 you give before using a download.', [
    cfgSelect('model runtime', 'models.provider', [['auto', 'automatic: llama.cpp, or Ollama when it is running'], ['llamacpp', 'llama.cpp (GGUF files)'], ['ollama', 'Ollama on this PC']]),
    own]));
  // Runtime builds.
  const l = NODE.llama;
  const offered = moduleOffers(), need = (l?.suggested ?? []).filter(id => !(NODE.modules ?? []).some(x => x.id === id && x.installed)).reverse();
  // Without the one for NVIDIA to download, the one for most cards does it too.
  const other = 'eef.llamacpp-vulkan', gets = need.length && need.every(id => offered.has(id)) ? need : offered.has(other) ? [other] : [];
  const size = gets.reduce((sum, id) => sum + offered.get(id).size_bytes, 0), card = Boolean(l?.in_use && l.in_use !== 'eef.llamacpp');
  page.append(box('graphics card', !l ? 'Looking at the graphics card…' : card ? `Models run on it, with ${shownAs(l.in_use)}.`
    : `Models run on the processor now, which is slow. One download lets them use the graphics card${need.length ? '' : ', if this node has one with enough memory'}.`,
  [card ? null : gets.length ? button(`use the graphics card (${sizeText(size)})`, async () => { for (const id of gets) await getModule(id); await nodeLoadModels(); toast('Models use the graphics card when they load next.'); }, 'chip on')
    : dim('The download is not listed here. Add an index that has it on the Modules page.')].filter(Boolean)));
  return page;
}
const moduleOffers = () => new Map((NODE.offers ?? []).filter(o => o.get).map(o => [o.entry.id, o.entry]));
// Full access is given here only, by the person at this PC, who reads the
// warning and types the module's name (docs/MODULE-SANDBOX.md).
function askAccess({name, version, description, warning, type_to_continue}, wrong) {
  return new Promise(done => {
    const typed = h('input', {autocomplete: 'off', spellcheck: 'false', 'aria-label': 'Name of the module'}), yes = h('button', {class: 'btn main', disabled: true}, 'Give it full access');
    hear(typed, 'input', () => { yes.disabled = typed.value.trim() !== type_to_continue; });
    const form = h('form', {method: 'dialog'}, h('h2', null, `${name}${version ? ` ${version}` : ''}`), description ? h('p', null, description) : null, h('p', {class: 'danger'}, warning), wrong ? h('p', {class: 'warn'}, wrong) : null,
      fieldOf(h('span', null, `Type ${type_to_continue} to go on`), typed), actsRow(yes, button('Cancel', () => dialog.close(), 'btn')));
    const dialog = h('dialog', {class: 'access'}, form);
    hear(form, 'submit', () => { dialog.returnValue = typed.value; });
    hear(dialog, 'close', () => { dialog.remove(); done(dialog.returnValue || null); });
    document.body.append(dialog);
    dialog.showModal();
  });
}
// Whether the change was made; not when the person chose to leave it.
async function moduleDo(action, fields, done) {
  const ask = more => askModules({[action]: {...fields, ...more}});
  let reply = await ask();
  for (let wrong; reply.needs_full_access;) {
    const full_access = await askAccess(reply.needs_full_access, wrong);
    if (!full_access) return false;
    try { reply = await ask({full_access}); } catch (error) { wrong = error.message; }
  }
  toast(done);
  await nodeLoadModules();
  return true;
}
// What a module may use here, of what its manifest asks for (docs/MODULE-LINK.md).
const USES = {models: 'think with the AI model of this PC, or of the PC you chose', notices: 'show notices on this screen', overlay: 'show things over this screen, with its name; Ctrl+Alt+End hides them', status: 'see how your PCs are doing', jobs: 'do things you ask for; each one still needs your yes, or a permission you gave before', settings: 'change some permissions here, and which camera or microphone is used, only when you ask for something', groups: 'have group chats on its own page with people at other nodes'};
const usesOf = m => m.installed && !m.needs_full_access ? Object.keys(USES).filter(w => m.permissions?.includes(w)).map(what => ({id: m.id, what, on: !!m.permitted?.includes(what)})) : [];
// Everything a module remembers in one locked file (docs/SHARED-STORE.md).
const askMemory = body => local('/api/v1/memory', 'POST', body);
const pick = async kind => (await local('/api/pick', 'POST', {kind})).path;
async function saveMemory(module) {
  const folder = await pick('folder');
  if (!folder) return;
  const now = new Date(), day = [now.getFullYear(), now.getMonth() + 1, now.getDate()].map(n => String(n).padStart(2, '0')).join('-');
  const file = `${folder.replace(/[\\/]+$/, '')}\\${module}-${day}.eef`;
  await askMemory({save: {module, file}});
  toast(`Saved: ${file}`);
  NODE.memory = await askMemory({list: {}});
  rebuild();
}
// Another node of yours that had all of it within the last days counts.
const copiesOf = m => Object.entries(m.copies ?? {}).filter(([, at]) => Date.now() - at < 7 * 864e5).map(([id]) => nodeCalled(id));
function memoryBox() {
  const key = element('p', 'mono'), typed = entry({autocomplete: 'off', placeholder: 'only when it was saved on another PC'});
  return h('details', {'data-key': 'memory'}, h('summary', null, 'Saved memories and the recovery key'),
    smallP('What a module remembers can be opened only by this Windows account on this disk. A saved file opens elsewhere with the recovery key. Write the key down and keep it away from this PC. Anyone with the key and a saved file can read everything in it; without the key nobody can.'),
    NODE.memory.modules.filter(m => !(NODE.modules ?? []).some(x => x.id === m.module && x.installed)).map(m => memoryRow(m, `${shownAs(m.module)}, not installed: `)),
    button('show the recovery key', async () => { key.textContent = (await askMemory({key: {}})).recovery_key; }), key,
    field('recovery key', typed),
    button('put a saved file back…', async () => {
      const file = await pick('memory');
      if (!file) return;
      const {new_records} = await askMemory({restore: {file, ...(typed.value.trim() ? {key: typed.value.trim()} : {})}});
      typed.value = '';
      toast(new_records ? 'It is back.' : 'Everything in that file is already here.');
    }), smallP('This only adds what is missing here.'));
}
const newerSize = m => `update (${sizeText(m.update.size_bytes)})`;
const updateModule = m => { toast(`Getting ${shownAs(m.id)} ${m.update.version}…`); return moduleDo('update', {ids: [m.id]}, `${shownAs(m.id)} is up to date.`); };
// Such as Python for the camera: what it needs and is not here yet comes first.
async function turnOnModule(m) {
  const offered = moduleOffers(), here = new Set(NODE.modules.filter(x => x.installed).map(x => x.id)), missing = (m.requires ?? []).filter(id => !here.has(id) && offered.has(id));
  for (const id of missing) if (!confirm(`${shownAs(m.id)} needs ${shownAs(id)} (${sizeText(offered.get(id).size_bytes)}). Get it now?`) || !await getModule(id)) return;
  await moduleDo('enable', {id: m.id}, 'Enabled.');
}
const getModule = id => { toast(`Getting ${MODULE_NAMES[id] ?? id}…`); return moduleDo('get', {id}, 'Installed and in use.'); };
// One row for each module; everything about it is inside, and nowhere else.
const moduleLine = (key, words, ...acts) => keyRow(key, h('div', {class: 'title rest'}, words), ...acts);
function memoryRow(kept, name = '') {
  const copies = copiesOf(kept);
  return moduleLine(`memory-${kept.module}`, [name, `Remembers ${sizeText(kept.bytes ?? 0)}. `, copies.length ? `Another copy is on ${copies.join(', ')}. ` : danger('It is only on this PC. '), kept.saved_ms ? `Last saved ${new Date(kept.saved_ms).toLocaleString()}.` : 'Never saved to a file.'],
    button('save a copy…', () => saveMemory(kept.module)));
}
function moduleRow(m) {
  const kept = NODE.memory?.modules.find(x => x.module === m.id), shows = NODE.shows.find(p => p.module === m.id), full = m.level === 'full_access';
  const flip = button(m.enabled ? 'on' : 'off', () => m.enabled ? moduleDo('disable', {id: m.id}, 'Disabled.') : turnOnModule(m), 'chip onoff');
  flip.setAttribute('aria-pressed', String(Boolean(m.enabled)));
  flip.setAttribute('aria-label', `${shownAs(m.id)} is ${m.enabled ? 'on' : 'off'}`);
  return h('div', {class: 'mod', 'data-key': m.id},
    h('details', {'data-key': 'about'}, h('summary', null, h('b', null, shownAs(m.id)), m.needs_full_access ? danger('waits for your answer') : null, h('small', {class: 'dim'}, m.description)),
      usesOf(m).map(({what, on}) => moduleLine(what, `${on ? 'May' : 'May not'} ${USES[what]}`,
        button(on ? 'stop allowing' : 'allow', () => moduleDo('permit', {module: m.id, what, off: on}, on ? 'It can no longer do that.' : 'Allowed.'), on ? 'chip' : 'chip on'))),
      kept ? memoryRow(kept) : null,
      full ? moduleLine('access', danger('Has full access: it can do anything you can on this PC.'), button('take full access away', () => moduleDo('disallow', {module: m.id}, 'It no longer has full access.')))
        : m.level ? moduleLine('access', 'Sandboxed: it sees only its own folder and what eef hands it.') : null,
      keyRow('end', h('div', {class: 'title rest dim'}, [m.id, m.version].filter(Boolean).join(' ')), m.removable ? button('uninstall', () => confirm(`Uninstall ${shownAs(m.id)}? Its files are deleted. Its settings stay.`) && moduleDo('uninstall', {id: m.id}, 'Uninstalled.'), 'remove') : null)),
    actsRow(m.update ? button(newerSize(m), () => updateModule(m), 'chip on') : null, shows && m.enabled ? h('a', {class: 'chip', href: `#${shows.key}`}, 'open') : null,
      m.needs_full_access ? button('answer', () => moduleDo('allow', {module: m.id}, 'It has full access now.'), 'chip on') : flip));
}
function nodeModulesPage() {
  const page = nodePage('page');
  if (!NODE.modules) { page.append(box('modules', 'reading…')); return page; }
  const offered = moduleOffers(), here = NODE.modules.filter(m => m.installed), known = new Set(here.map(m => m.id));
  const own = here.filter(m => !m.id.startsWith('eef.')), parts = here.filter(m => m.id.startsWith('eef.'));
  const rest = [...NODE.modules.filter(m => !m.installed), ...[...offered.values()].filter(e => !known.has(e.id) && !NODE.modules.some(m => m.id === e.id))];
  const again = {actions: [button('check again', nodeLoadModules)]};
  if (own.length) page.append(box('your modules', 'Choose one to see what it may do.', [h('div', {class: 'mods'}, own.map(moduleRow))], again));
  page.append(box('parts of eef', 'They come with eef. Turn off what you do not need.', [h('div', {class: 'mods'}, parts.map(moduleRow))], own.length ? {} : again));
  page.append(box('not installed', 'Nothing is installed until you choose Get.', [rest.length ? h('div', {class: 'table'}, rest.map(m => keyRow(m.id, h('div', {class: 'title rest', title: m.id}, shownAs(m.id), h('small', {class: 'dim'}, m.description ?? '', offered.has(m.id) ? '' : ' · not offered here')),
    offered.has(m.id) ? button(`get (${sizeText(offered.get(m.id).size_bytes)})`, () => getModule(m.id)) : null))) : empty('Nothing more is offered. Add an index with: eefn modules add-index <file>')]));
  const archive = entry({placeholder: 'full path of the .zip'}), sha256 = entry({placeholder: '64 hex characters'});
  page.append(box('more', '', [NODE.memory ? memoryBox() : null, h('details', {'data-key': 'file'}, h('summary', null, 'Install from a file'),
    smallP('The SHA-256 comes from whoever made the module. eef checks the file against it.'), field('file', archive), field('SHA-256', sha256),
    button('install', async () => {
      if (!archive.value.trim()) throw new Error('Give the path of the module’s .zip file.');
      if (await moduleDo('install', {archive: archive.value.trim(), ...(sha256.value.trim() ? {sha256: sha256.value.trim().toLowerCase()} : {})}, 'Installed and in use.')) archive.value = sha256.value = '';
    }))]));
  return page;
}
function selectFile(name, file) {
  if (!String(name ?? '').trim() || !String(file ?? '').trim()) throw new Error('Choose a model file and give it a name.');
  const slots = pathGet(NODE.config, 'models.llamacpp.slots') ?? [];
  if (slots.some(s => s.model_id === name)) throw new Error('That model is already chosen.');
  let port = 8082;
  while (slots.some(s => s.port === port)) port += 1;
  nodeEdit('models.provider', 'llamacpp');
  nodeEdit('models.llamacpp.slots', [...slots, {model_id: name, model_path: file, port, context: 16384, gpu_layers: -1}]);
}
async function nodeLoadModels() { NODE.models = await local('/api/models'); render(); }
async function nodeLoadModules() {
  const [mods, offers, llama] = await Promise.all([askModules({list: {}}),
    askModules({available: {}}).catch(() => ({modules: []})),
    askModules({suggest_llama: {}}).catch(() => null)]);
  NODE.modules = mods.modules ?? [];
  NODE.offers = offers.modules ?? [];
  NODE.llama = llama;
  render();
}

const PERMISSION_GROUPS = [
  ['files and apps', [['filesystem_read', 'read files', 'Any file this Windows account can read.'],
    ['filesystem_write', 'change files', 'Create or change files this account can write.', true],
    ['process_execution', 'run programs', 'Programs and commands with this account’s access.', true],
    ['applications', 'control apps', 'List, start and close apps.', true]]],
  ['network', [['http_requests', 'websites and APIs', 'HTTP requests to internet and local services.', true],
    ['wake_on_lan', 'wake other nodes', 'Send Wake-on-LAN signals.']]],
  ['sound', [['microphone', 'microphone', 'Record audio when asked.', true], ['audio_output', 'speakers', 'Play audio here.'],
    ['text_to_speech', 'voice', 'Read text aloud with the system voice.'], ['speech_to_text', 'speech recognition', 'Send audio to the speech service you choose.', true]]],
  ['camera and screen', [['camera', 'camera', 'Take pictures with this PC’s camera.', true], ['screen_capture', 'screen', 'Capture what is on screen.', true]]],
  ['mouse and keyboard', [['input_control', 'mouse and keyboard', 'Click and type on this PC. Other nodes also need the person here to accept a session, unless set to Always on the requests page.', true]]],
  ['updates', [['remote_updates', 'remote updates', 'Let whoever runs this network’s coordinator update this PC. They choose the file, and an update is a program, so allow it only to someone you would let use this PC.', true]]],
];
const PRIVATE = '/api/v1/settings/private-folders';
async function privateDo(action, folder) { NODE.private = await local(PRIVATE, 'PUT', {[action]: {folder}}); rebuild(); }
const DEVICES = '/api/v1/settings/devices';
async function devicesDo(action) { NODE.devices = await local(DEVICES, 'PUT', action); render(); }
// What a test shows, kept while the page is drawn again and gone with the page.
let tried = {};
// Which camera and microphone, by name. Listing the names opens none of them.
function devicePick(kind, usual) {
  const {chosen, found, why_not} = NODE.devices[kind], pick = element('select'), result = element('div');
  const show = (...nodes) => { if (state.page !== 'permissions') return; tried[kind] = nodes; render(); };
  if (!found) return keyRow(kind, field(kind, smallP(why_not)));
  const add = (value, words) => { const o = element('option', '', words); o.value = value; pick.append(o); };
  result.append(...tried[kind] ?? []);
  add('', usual);
  for (const name of found) add(name, name);
  if (chosen && !found.includes(chosen)) add(chosen, `${chosen} (not connected)`);
  pick.value = chosen ?? '';
  hear(pick, 'change', attempt(() => devicesDo({use: {kind, name: pick.value || null}})));
  return keyRow(kind, field(kind, pick), button('test', async () => {
    show(smallP(kind === 'camera' ? 'Taking one picture…' : 'Say something. Listening for 3 seconds…'));
    try {
      const r = await local(DEVICES, 'PUT', {try: {kind}});
      if (kind === 'camera') {
        const picture = element('img', 'tried');
        picture.alt = 'what the camera sees';
        picture.src = `data:image/jpeg;base64,${r.picture}`;
        show(picture, ...(r.still ? [smallP('This picture does not move. Is the camera on and connected?')] : []), button('close', () => show()));
      } else show(smallP(r.loudness < 2 ? 'Heard nothing. Is it muted, or the wrong one?' : `It hears you: ${r.loudness} of 100 at the loudest.`));
    } catch (error) { show(); throw error; }
  }), result);
}
function permissionsPage() {
  const page = nodePage('page cols');
  if (!NODE.config) { page.append(box('permissions', 'reading…')); return page; }
  const hw = NODE.status?.hardware ?? {};
  page.append(box('what this node may do for eef', 'Each switch allows its feature with your Windows account’s access, never administrator rights. A change counts right away.', [
    dimP(hw.inventory_available ? `Found here: ${(hw.devices ?? []).map(d => d.Name).join(' · ') || 'no camera, microphone or screen reported'}.` : 'This node did not report its cameras and microphones.')], {className: 'wide'}));
  for (const [name, switches] of PERMISSION_GROUPS) {
    page.append(box(name, '', switches.map(s => permitSwitch(...s))));
  }
  if (NODE.devices) page.append(box('which camera and microphone', 'eef and eve use these. One that is not connected is never replaced by another.', [
    devicePick('camera', 'the first one'), devicePick('microphone', 'the one Windows uses'), smallP('A test shows only here, and nothing of it is kept.')]));
  if (NODE.private) page.append(box('private folders', 'eef never reads, lists or changes anything in these for anyone, with every switch above on too. This counts right away.', [
    ...NODE.private.folders.map(folder => keyRow(folder, titled(folder), button('open it again', () => confirm(`Let eef use ${folder} again?`) && privateDo('remove', folder), 'remove'))),
    button('add a folder…', async () => { const {path} = await local('/api/pick', 'POST', {kind: 'folder'}); if (path) await privateDo('add', path); }), smallP(NODE.private.limits)]));
  page.append(box('speech service', 'Used by speech recognition.', [
    cfgText('address', 'permissions.stt.endpoint', {placeholder: 'from your speech service'}), cfgText('model', 'permissions.stt.model')]));
  return page;
}

// True once joined, false when the person stays in the network they are in.
const JOIN = '/api/commands/connection/join', joining = (code, more) => local(JOIN, 'POST', {schema_version: 1, expected_node_id: NODE.config.node_id, code, ...more});
async function joinWith(code, ask_model) {
  const join = replace => joining(code, {replace, ...(ask_model ? {ask_model} : {})});
  try { await join(false); } catch (error) {
    if (!/already belongs to a network/.test(error.message)) throw error;
    if (!confirm('This node is already in a network. Leave it and join this one?')) return false;
    await join(true);
  }
  await nodeLoadConfig().catch(() => {});
  return true;
}
function joinBox() {
  const code = element('textarea');
  code.rows = 3;
  code.spellcheck = false;
  code.placeholder = 'invite';
  const member = NODE.config?.auth_mode === 'node_credential', backup = entry({type: 'checkbox'}), only = element('label', 'tick');
  only.append(backup, element('span', '', 'Stay in my network and use this one only as a backup, while my coordinator is off'));
  return box('join a network', 'Paste the invite you got. For your own network, make one in the dashboard of the node with the coordinator: Invites, Invite people.', [code, member ? only : null,
    button('join', async () => {
      if (nodeDirty()) throw new Error('Save or discard your changes first.');
      const {kind, value, modelFrom} = codeKind(code.value);
      if (!kind) throw new Error('This invite is not complete. Copy it again.');
      if (backup.checked) {
        if (kind === 'shared') throw new Error('A backup needs an invite from its coordinator.');
        await joining(code.value, {backup: true});
        code.value = '';
        backup.checked = false;
        toast('Backup added. This node uses it when your coordinator is off.');
        return;
      }
      if (kind === 'shared') {
        Object.assign(NODE.config, {endpoints: [{address: value.address, priority: 100}], psk: value.psk, coordinator_name: value.name || 'eef', auto_local: false, local_pairing: false});
        code.value = '';
        await nodeSave(true);
        return;
      }
      const ask_model = !!modelFrom && confirm('This invite also lets modules here, such as eve, ask the model on your friend’s node. What you write to them can then be read there. Use it? Cancel joins without it.');
      if (!await joinWith(code.value, ask_model)) return;
      code.value = '';
      toast('Joined. This node connects in a moment.');
    }, 'chip on')].filter(Boolean));
}
function nodeNetworkPage() {
  const s = NODE.status ?? {};
  const page = nodePage('page cols');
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
    s.connection?.state === 'connected' ? null : button('connect to the coordinator on this PC', async () => {
      if (nodeDirty() && !confirm('Discard unsaved changes?')) return;
      await local('/api/network/local', 'POST', {});
      await nodeLoadConfig();
      toast('Looking for a coordinator here.');
    })].filter(Boolean)}));
  page.append(joinBox());
  if (!NODE.config) return page;
  const endpoints = NODE.config.endpoints ?? [];
  const rows = endpoints.map((e, i) => {
    const row = element('div', 'trow');
    const address = entry({value: typeof e === 'string' ? e : e.address});
    const priority = entry({type: 'number', value: e.priority ?? 0});
    const change = () => {
      NODE.config.endpoints[i] = {address: address.value, priority: Number(priority.value)};
      NODE.config.auto_local = false;
      NODE.config.local_pairing = false;
      saveBar();
    };
    hear(address, 'input', change);
    hear(priority, 'input', change);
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
  const key = entry({type: 'password'});
  key.autocomplete = 'off';
  key.value = NODE.config.psk ?? '';
  hear(key, 'input', () => nodeEdit('psk', key.value));
  // An invite fills all of this in; only few ever need it.
  const byHand = h('details', {'data-key': 'by-hand'}, h('summary', null, 'Set up by hand'));
  byHand.append(element('h3', '', 'saved coordinators'), dimP('Higher priority is tried first when reconnecting.'), ...rows,
    button('add an address', async () => { NODE.config.endpoints ??= []; NODE.config.endpoints.push({address: '', priority: 0}); saveBar(); rebuild(); }),
    element('h3', '', 'on this network'), dimP('Only a coordinator whose owner turned discovery on answers; finding one grants nothing.'),
    button('look on this network', async () => { NODE.found = (await local('/api/v1/discover')).found ?? []; rebuild(); }), found,
    field('network key', key));
  // Its own buttons build the page anew: it stays as it was left.
  byHand.open = !!NODE.byHand;
  byHand.addEventListener('toggle', () => { NODE.byHand = byHand.open; });
  page.append(byHand);
  return page;
}

function requestsPage() {
  const r = NODE.remote;
  const set = change => attempt(async () => { NODE.remote = await local('/api/v1/settings/remote', 'PUT', change()); toast('Saved.'); render(); });
  const page = nodePage('page cols');
  if (!r) { page.append(box('requests from other nodes', 'reading…')); return page; }
  const mode = h('select', null, options([['disabled', 'never: refuse them'], ['prompt', 'ask me here first'], ['always', 'always: apply them and list them here']], r.mode));
  hear(mode, 'change', set(() => ({mode: mode.value})));
  const disruptive = h('select', null, options([['prompt', 'ask me here first'], ['always', 'always: do it and list it here'], ['disabled', 'never']], r.disruptive_mode || 'prompt'));
  hear(disruptive, 'change', set(() => ({disruptive: disruptive.value})));
  const session = r.input_control_until_ms ? [line('mouse and keyboard', `allowed until ${new Date(r.input_control_until_ms).toLocaleTimeString()}`),
    button('end it now', async () => { NODE.remote = await local('/api/commands/remote', 'POST', {end_input: {}}); render(); })] : [];
  const why = 'Bypass everything is on: done without asking, and can’t be changed here.', note = () => NODE.bypass?.enabled ? why : undefined;
  page.append(box('how this node answers', 'Set only here. Use Always only on a network you trust.', [
    held(field('settings changes from other nodes', mode, note()), why), held(field('restarting this PC, ending a program, mouse and keyboard', disruptive, note()), why), ...session]));
  const waiting = element('div', 'table');
  for (const p of r.waiting ?? []) {
    const row = keyRow(p.id);
    const answer = accept => button(accept ? 'accept' : 'decline', async () => {
      const reply = await local(`/api/v1/remote-requests/${encodeURIComponent(p.id)}/${accept ? 'accept' : 'decline'}`, 'POST', {});
      toast(accept ? (reply.success === false ? `Accepted, but it did not apply: ${reply.note || reply.error || ''}` : 'Accepted.') : 'Declined.');
      NODE.remote = await local('/api/v1/settings/remote');
      render();
    }, accept ? 'chip on' : 'chip');
    row.append(element('b', 'asks', p.summary), dim(`asked ${new Date(p.asked_ms).toLocaleTimeString()}, expires ${new Date(p.expires_ms).toLocaleTimeString()}`), actsRow(answer(true), answer(false)));
    waiting.append(row);
  }
  page.append(box('waiting for your answer', '', [r.waiting?.length ? waiting : empty('Nothing waiting.')]));
  const HOW_ANSWERED = {accepted: 'accepted by you', declined: 'declined by you', bypass: 'applied (bypass)', here: 'done here'};
  const log = element('div', 'table');
  for (const c of r.recent_changes ?? []) {
    const row = element('div', 'trow dated');
    row.append(dim(dateTime(c.at_ms)), element('b', 'asks', c.summary),
      element('span', `status${c.how === 'declined' ? '' : c.applied ? ' ok' : ' failed'}`, `${HOW_ANSWERED[c.how] || 'applied (always)'}${c.error ? ` · ${c.error}` : ''}`));
    log.append(row);
  }
  page.append(box('recent changes', '', [r.recent_changes?.length ? log : empty('None yet.')], {className: 'wide'}));
  return page;
}

const JOB_WORDS = {pending: 'queued', running: 'running', pausing: 'pausing', paused: 'paused', stopping: 'stopping', cancelled: 'stopped',
  interrupted: 'interrupted, review needed', completed: 'completed', failed: 'failed', skipped: 'skipped'};
function nodeJobsPage() {
  const page = nodePage('page');
  const data = NODE.jobs;
  const list = element('div', 'table');
  for (const j of data?.jobs ?? []) {
    const finished = ['completed', 'failed', 'cancelled'].includes(j.status);
    const row = keyRow(j.id);
    const control = action => button(action, async () => {
      const ask = {resume: 'Resume the unfinished safe steps?', stop: 'Stop later steps? Actions already sent may still finish.', remove: 'Remove this finished job’s history? It cannot be undone.'}[action];
      if (ask && !confirm(ask)) return;
      if (action === 'remove') await local(`/api/jobs/${encodeURIComponent(j.id)}`, 'DELETE');
      else await local(`/api/jobs/${encodeURIComponent(j.id)}/${action}`, 'POST', {});
      await nodeLoadJobs();
    });
    row.append(titled(NODE.jobNames?.[j.id] ?? j.description ?? 'job'), element('span', `status ${j.status}`, JOB_WORDS[j.status] ?? j.status),
      dim(`${j.completed_tasks} of ${j.task_count} ${j.task_count === 1 ? 'step' : 'steps'} · ${dateTime(j.updated_at_ms)}`),
      button('steps', async () => { NODE.jobId = j.id; await nodeLoadJobs(); }),
      ...(['pending', 'running'].includes(j.status) ? [control('pause')] : []), ...(j.can_resume ? [control('resume')] : []),
      control(finished ? 'remove' : 'stop'));
    list.append(row);
  }
  page.append(box('jobs sent through this node', data?.storage ? `The last ${data.storage.max_count} are kept.` : '',
    [data ? (data.jobs?.length ? list : empty('No saved jobs yet.')) : empty(NODE.jobsNote ?? 'reading…')]));
  if (NODE.job) {
    const steps = (NODE.job.tasks ?? []).map(t => line(`${capabilityName(t.capability)} · ${t.action}`,
      `${JOB_WORDS[t.status] ?? t.status} · tried ${t.attempts === 1 ? 'once' : `${t.attempts} times`}${t.assignment ? ` · on ${t.assignment.node_id}` : ''}${t.error ? ` · ${t.error}` : ''}`));
    page.append(box(NODE.jobNames?.[NODE.jobId] ?? NODE.job.description ?? 'job', JOB_WORDS[NODE.job.status] ?? NODE.job.status, steps));
  }
  return page;
}
async function nodeLoadJobs() {
  try { NODE.jobs = await local('/api/jobs'); } catch { NODE.jobs = null; NODE.jobsNote = 'The coordinator keeps these jobs and is not reachable now.'; render(); return; }
  // One nobody named is called by what it does.
  NODE.jobNames ??= {};
  for (const {id} of (NODE.jobs.jobs ?? []).filter(j => j.description === 'Explicit request' && !NODE.jobNames[j.id]).slice(0, 20)) {
    const {tasks = []} = await local(`/api/jobs/${encodeURIComponent(id)}`).catch(() => ({}));
    if (tasks.length) NODE.jobNames[id] = [...new Set(tasks.map(t => capabilityName(t.capability)))].join(', ');
  }
  NODE.job = NODE.jobId ? await local(`/api/jobs/${encodeURIComponent(NODE.jobId)}`).catch(() => null) : null;
  render();
}

const LINK_WORDS = {name: 'Name of this node', area: 'Where it is', start: 'Start eef when you sign in', updates: 'Updates of eef', speakers: 'Play sound here', voice: 'Read text aloud here', model: 'Let modules here, such as eve, ask the model on your friend’s node. What you write to them can then be read there. Without a model on this PC they cannot answer otherwise'};
function linkBox() {
  const {set, invite, refused} = NODE.link, kind = invite ? codeKind(invite) : null, joins = kind?.kind === 'invite', ticks = {};
  const row = (key, text) => { ticks[key] = entry({type: 'checkbox', checked: key === 'invite'}); const l = element('label', 'inline', text); l.prepend(ticks[key]); return l; };
  const done = () => { NODE.link = null; history.replaceState(null, '', '#settings'); rebuild(); };
  return box('settings from a link', 'Someone sent you these. Tick what you want. Nothing changes until you press Apply.', [
    joins ? row('invite', 'Join the network of whoever sent it') : invite ? element('p', 'risk', 'The invite in this link is not complete. Ask for the link again.') : null,
    ...Object.entries(set).filter(([key]) => key !== 'model' || (joins && kind.modelFrom)).map(([key, v]) => row(key, `${LINK_WORDS[key]}${key === 'model' ? '' : `: ${v}`}`)),
    refused.length ? smallP(`A link cannot set these, so they stay as they are: ${refused.join(', ')}.`) : null,
    button('apply', async () => {
      if (nodeDirty()) throw new Error('Save or discard your changes first.');
      const want = key => ticks[key]?.checked ? set[key] : undefined, next = structuredClone(NODE.config);
      if (want('name')) next.name = want('name');
      if (want('area')) pathSet(next, 'metadata.area', want('area').split('/').map(s => s.trim()).filter(Boolean));
      if (want('updates')) pathSet(next, 'update.policy', want('updates') === 'ask' ? 'prompt' : want('updates'));
      if (want('speakers')) pathSet(next, 'permissions.media.audio_output', want('speakers') === 'on');
      if (want('voice')) pathSet(next, 'permissions.media.tts', want('voice') === 'on');
      const changed = JSON.stringify(next) !== JSON.stringify(NODE.config);
      if (changed) { await local('/api/config', 'PUT', {config: next}); await nodeLoadConfig(); }
      if (want('start')) NODE.startup = await local('/api/startup', 'PUT', {enabled: want('start') === 'on'});
      const joining = joins && ticks.invite.checked;
      if (joining && !await joinWith(invite, want('model') === 'on')) return;
      done();
      if (joining) toast('Joined. This node connects in a moment.'); else if (changed) await nodeRestart(); else toast('Done.');
    }, 'chip on'), button('ignore it', done)].filter(Boolean), {className: 'wide'});
}

const RESOURCE_TYPES = [['camera.capture', 'camera'], ['audio.capture', 'microphone'], ['screen.capture', 'screen'], ['audio.play', 'speakers'], ['tts.speak', 'voice']];
function nodeSettingsPage() {
  const page = nodePage('page cols');
  if (!NODE.config) { page.append(box('settings', 'reading…')); return page; }
  if (NODE.link) page.append(linkBox());
  page.append(box('this node', 'Renaming keeps the same identity and permissions.', [
    cfgText('name', 'name', {max: 100, placeholder: NODE.status?.hostname, help: 'Leave it empty for the name of this PC.'}),
    cfgText('area', 'metadata.area', {area: true, placeholder: 'Home / Upstairs / Office', help: 'Building / floor / room. Nearby resources are preferred.'}),
    cfgText('kind of device', 'metadata.hardware_type', {placeholder: 'desktop, laptop or sensor'})]));
  const resources = NODE.config.metadata?.resources ?? [];
  const rows = resources.map(r => {
    const row = keyRow(r.id);
    const name = entry({value: r.name ?? ''});
    hear(name, 'input', () => { r.name = name.value; saveBar(); });
    const area = entry({value: (r.area ?? []).join(' / '), placeholder: 'the node’s area'});
    hear(area, 'input', () => { r.area = area.value.split('/').map(s => s.trim()).filter(Boolean); saveBar(); });
    const offered = entry({type: 'checkbox', checked: r.available !== false});
    hear(offered, 'change', () => { r.available = offered.checked; saveBar(); });
    const offer = element('label', 'inline', 'offered');
    offer.prepend(offered);
    row.append(dim(capabilityName(r.capability)), field('name', name), field('area', area), offer,
      button('remove', async () => { resources.splice(resources.indexOf(r), 1); saveBar(); rebuild(); }));
    return row;
  });
  const kind = h('select', null, options(RESOURCE_TYPES));
  page.append(box('named cameras, microphones and outputs', 'Names tell them apart on the network. Naming one does not turn its permission on.', [
    ...(rows.length ? rows : [empty('None named yet. eef uses the ones Windows uses.')]), kind,
    button('add', async () => {
      NODE.config.metadata ??= {};
      NODE.config.metadata.resources ??= [];
      NODE.config.metadata.resources.push({id: crypto.randomUUID(), name: capabilityName(kind.value), capability: kind.value, area: [], available: true});
      saveBar();
      rebuild();
    })]));
  const startup = entry({type: 'checkbox', checked: NODE.startup?.enabled === true, disabled: NODE.startup?.supported === false});
  hear(startup, 'change', attempt(async () => {
    try { NODE.startup = await local('/api/startup', 'PUT', {enabled: startup.checked}); toast('Saved.'); } catch (error) { startup.checked = !startup.checked; throw error; }
  }));
  const start = element('label', 'inline', 'start this eef node when I sign in');
  start.prepend(startup);
  page.append(box('startup and updates', `eefn ${NODE.status?.version ?? ''}`, [start,
    cfgSelect('updates', 'update.policy', [['prompt', 'ask me before updating'], ['auto', 'install updates automatically'], ['off', 'do not check automatically']]),
    button('check for updates', findUpdate),
    button('install update', async () => {
      if (nodeDirty()) throw new Error('Save or discard your changes first.');
      const u = await findUpdate();
      if (!u.update_available || !confirm(`Download and install ${offered(u)}?`)) return;
      NODE.update = 'downloading and checking…'; render();
      await local('/api/update/apply', 'POST', {});
      NODE.pending = true;
      NODE.update = 'Installed. Restart to use it.';
      render();
    }),
    dimP(NODE.update)]));
  if (NODE.dev) page.append(ownSwitch('dev mode', 'Take test versions', h('small', null, 'Also offers test and nightly builds of eef. They are newer and less tested.'), NODE.dev, setDev));
  if (NODE.bypass) page.append(ownSwitch('bypass', 'Bypass everything', h('small', {class: 'risk'}, BYPASS), NODE.bypass, setBypass, `Skip every eef check on this node? ${BYPASS}`));
  return page;
}

function advancedPage() {
  const page = nodePage('page cols');
  if (!NODE.config) { page.append(box('advanced', 'reading…')); return page; }
  const raw = element('textarea');
  raw.rows = 22;
  raw.spellcheck = false;
  raw.ariaLabel = 'all settings';
  raw.value = JSON.stringify(NODE.config, null, 2);
  page.append(box('all settings (JSON)', 'Saving checks them and keeps a backup. The eef node id never changes.', [raw,
    button('use these edits', async () => {
      let v;
      try { v = JSON.parse(raw.value); } catch (error) { throw new Error(`These settings are not complete JSON: ${error.message}`); }
      if (!v || Array.isArray(v) || typeof v !== 'object') throw new Error('Settings must be a JSON object.');
      NODE.config = v;
      saveBar();
      toast('Loaded; save to check and apply them.');
    }),
    button('restore the previous settings', async () => {
      if (!confirm('Restore the previous saved settings? Unsaved changes are dropped.')) return;
      await local('/api/config/restore', 'POST', {});
      await nodeLoadConfig();
      toast('Restored. A restart applies it.');
      NODE.pending = true;
      rebuild();
    }),
    button('reset this eef node', async () => {
      if (!confirm('Reset this eef node’s settings? Permissions turn off. This node stays in its network and keeps its id and models. The bypass switch and modules with full access also stay as they are.')) return;
      await local('/api/config/reset', 'POST', {});
      await nodeLoadConfig();
      toast('Reset. A restart applies it.');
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

// The network's log (docs/LOGS.md): in the menu only when a role opens it.
async function readLog(before) {
  const r = await local(`/api/log?limit=100${before ? `&before=${before}` : ''}`), old = NODE.log?.lines ?? [];
  if (!r.allowed || !NODE.log?.allowed) NODE.log = r;
  else if (before) NODE.log = {...r, lines: [...old, ...r.lines]};
  else {
    const last = r.lines.at(-1)?.seq ?? 0, joins = old.some(l => l.seq >= last);
    NODE.log = joins ? {...r, lines: [...r.lines, ...old.filter(l => l.seq < last)], next_before: NODE.log.next_before} : r;
  }
  if (state.page === 'log') rebuild();
}
function logPage() {
  const page = nodePage('page'), log = NODE.log;
  if (!log?.allowed) {
    page.append(box('log', '', [empty(log ? 'No role of this node opens the log. The person at the coordinator can allow it under Roles.' : 'Reading…')]));
    return page;
  }
  for (const [day, lines] of Map.groupBy(log.lines, l => new Date(l.at_ms).toLocaleDateString([], {weekday: 'long', day: 'numeric', month: 'long'})))
    page.append(box(day, '', lines.map(l => { const row = line(new Date(l.at_ms).toLocaleTimeString([], {hour: '2-digit', minute: '2-digit', hour12: false}), l.text); row.classList.add(`k-${l.kind}`, `t-${l.tone}`); return row; })));
  if (!log.lines.length) page.append(box('log', '', [empty('Nothing yet.')]));
  if (log.next_before) page.append(box('', '', [button('Show older', () => readLog(log.next_before))]));
  return page;
}
const NODE_PAGES = {
  pc: ['This node', pcPage, 'var(--p0)'], chat: ['Chat', chatPage, 'var(--p1)'], models: ['Models', nodeModelsPage, 'var(--p4)'], modules: ['Modules', nodeModulesPage, 'var(--p2)'], jobs: ['Jobs', nodeJobsPage, 'var(--p0)'],
  permissions: ['Permissions', permissionsPage, 'var(--p2)'], requests: ['Requests', requestsPage, 'var(--p5)'], network: ['Network', nodeNetworkPage, 'var(--p3)'], log: ['Log', logPage, 'var(--p1)'],
  settings: ['Settings', nodeSettingsPage, 'var(--p3)'], advanced: ['Advanced', advancedPage, 'var(--p4)'],
};
const NODE_LIVE = ['pc', 'chat', 'models', 'modules', 'jobs', 'requests', 'network', 'permissions', 'settings'];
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
    if (page !== 'permissions') tried = {};
    const loads = [readShows()];
    if (page === 'chat' || slow) loads.push(readChat());
    if (page === 'requests' || (page === 'pc' && slow)) loads.push(local('/api/v1/settings/remote').then(r => { NODE.remote = r; }));
    if (slow) loads.push(local('/api/v1/settings/bypass').then(v => {
      if (NODE.bypass?.enabled !== v.enabled) builtPage = null;
      NODE.bypass = v;
    }), local('/api/v1/settings/dev-mode').then(v => {
      if (NODE.dev?.enabled !== v.enabled) builtPage = null;
      NODE.dev = v;
    }));
    if (page === 'permissions' && !NODE.devices) loads.push(local(DEVICES).then(r => { NODE.devices = r; rebuild(); }));
    if (page === 'permissions' && !NODE.private) loads.push(local(PRIVATE).then(r => { NODE.private = r; rebuild(); }));
    if (page === 'modules' && !NODE.memory) loads.push(askMemory({list: {}}).then(r => { NODE.memory = r; rebuild(); }));
    if (page === 'models' && !NODE.lending) loads.push(local(LENDING, 'POST', {show: {}}).then(r => { NODE.lending = r; rebuild(); }));
    if (page === 'jobs' && slow) loads.push(nodeLoadJobs());
    if (page === 'log' ? slow || !NODE.log : nodeTick % 30 === 2) loads.push(readLog());
    if (page === 'models' && (slow || !NODE.models)) loads.push(local('/api/models').then(m => { NODE.models = m; }));
    if ((['pc', 'models', 'modules'].includes(page) || page.startsWith('now/')) && !NODE.modules) loads.push(nodeLoadModules());
    // On its first start eefn is still adding what came with the installer.
    else if (page === 'pc' && slow) loads.push(askModules({list: {}}).then(r => { NODE.modules = r.modules ?? NODE.modules; }));
    await Promise.allSettled(loads);
    answering('');
  } catch {
    answering('This node is not answering. It may be restarting; this page reconnects by itself.');
  }
  render(false);
}
function startNodeApp() {
  NODE.on = true;
  document.documentElement.classList.add('node');
  for (const key of Object.keys(PAGES)) delete PAGES[key];
  Object.assign(PAGES, NODE_PAGES);
  PAGE_IDS.splice(0, PAGE_IDS.length, ...Object.keys(NODE_PAGES));
  LIVE.clear();
  for (const page of NODE_LIVE) LIVE.add(page);
  $('find').hidden = true;
  $('brand').href = '#pc';
  $('which').hidden = !BASE;
  document.title = 'eef node';
  // The tray's Chat item opens /chat.
  if (location.pathname === `${BASE}/chat`) history.replaceState(null, '', `${BASE}/#chat`);
  addEventListener('beforeunload', event => { if (nodeDirty()) { event.preventDefault(); event.returnValue = ''; } });
}

async function start() {
  applyLook();
  // Served by the eef node on this PC: show this PC's pages instead.
  if (await isNodeApp()) startNodeApp();
  const mark = logo(112);
  $('brand').append(mark.mark);
  intro(mark);
  searchBox();
  const route = () => {
    const {page, panel} = parseRoute(location.hash);
    const changed = page !== state.page, link = NODE.on ? readLink(location.hash) : null;
    if (link || NODE.link) { NODE.link = link; builtPage = null; }
    state.page = page;
    state.panel = NODE.on && panel?.kind !== 'talk' ? null : panel;
    if (panel || changed) lookOpen = false;
    render(changed);
    // This PC's pages read what they show when opened, not at the next tick.
    if (NODE.on && changed && NODE.status) { nodeTick = 0; schedule(); }
  };
  addEventListener('hashchange', route);
  addEventListener('keydown', e => {
    const typing = /^(INPUT|TEXTAREA|SELECT)$/.test(document.activeElement?.tagName ?? '');
    if (e.key === 'F5' || ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'r')) { e.preventDefault(); fullReload(); return; }
    if (e.key === 'Escape' && (state.panel || lookOpen)) { ACT.close(); return; }
    if (typing || e.ctrlKey || e.metaKey || e.altKey) return;
    if (e.key === 'Enter' && e.target.matches?.('[data-do][tabindex]')) { e.target.dispatchEvent(new MouseEvent('click', {bubbles: true})); return; }
    if (e.key === '/' && !NODE.on) { e.preventDefault(); $('search').focus(); return; }
    const page = Object.keys(PAGES)[Number(e.key) - 1];
    if (page) location.hash = `#${page}`;
  });
  // Tidy the address after a force reload.
  if (location.search.startsWith('?r=')) history.replaceState(null, '', `${location.pathname}${location.hash}`);
  if (!NODE.on) state.history = loadHistory();
  state.page = null;
  route();
  hear(document, 'visibilitychange', schedule);
  schedule();
}
start();
