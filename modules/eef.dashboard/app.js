// The default eef dashboard module. It uses only the public API, with the
// same sign-in and grants as any other client, and keeps an idle tab cheap:
// one refresh every 5 s while visible, none while hidden.
const REFRESH_MS = 5000;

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
// view:end

const element = (tag, className, text) => {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
};

function renderCards(cards, id = 'nodes') {
  const root = document.getElementById(id);
  if (cards.length === 0) {
    root.replaceChildren(element('p', 'muted', 'No eef node has connected yet. Pair one with eef invite.'));
    return;
  }
  root.replaceChildren(...cards.map(card => {
    const box = element('article', 'card');
    box.append(element('h3', '', card.name));
    const badges = element('div', 'badges');
    for (const [text, kind] of card.badges) badges.append(element('span', `badge ${kind}`, text));
    const list = element('dl');
    for (const [label, value, level] of card.rows) {
      list.append(element('dt', '', label));
      const cell = element('dd', '', value);
      if (level !== null) {
        const meter = element('div', 'meter');
        const fill = element('span');
        fill.style.width = `${Math.max(0, Math.min(100, level))}%`;
        meter.append(fill);
        cell.append(meter);
      }
      list.append(cell);
    }
    box.append(badges, list);
    return box;
  }));
}

// Kept across refreshes: when this page last reached the coordinator.
const link = {last_ok_ms: null, failures: 0, since_ms: null};
let lastStatus = null;

async function get(path) {
  const response = await fetch(path, {headers: {Accept: 'application/json'}});
  if (!response.ok) throw new Error(`${path} answered ${response.status}`);
  return response.json();
}

let timer = null;
async function refresh() {
  const state = document.getElementById('state');
  try {
    const [status, trust, ui] = await Promise.all([
      get('/api/status'), get('/api/commands/nodes'), get('/api/commands/ui'),
    ]);
    link.last_ok_ms = Date.now();
    link.failures = 0;
    link.since_ms = null;
    lastStatus = status;
    document.getElementById('role').textContent = roleText(status);
    renderCards([coordinatorCard(status, link, Date.now())], 'coordinator');
    renderCards(nodeCards(status, trust, Date.now()));
    const names = (ui.dashboards ?? []).map(d => d.id + (d.id === ui.active ? ' (open)' : ''));
    document.getElementById('dashboards').textContent =
      `${names.join(', ') || 'none installed'}. Switch with eef ui use <id>.`;
    state.textContent = '';
  } catch (error) {
    link.failures += 1;
    link.since_ms ??= Date.now();
    renderCards([coordinatorCard(lastStatus ?? {}, link, Date.now())], 'coordinator');
    state.textContent = `Cannot reach the coordinator right now (${error.message}). Retrying.`;
  }
}

function schedule() {
  clearTimeout(timer);
  if (document.visibilityState === 'visible') {
    refresh().finally(() => { timer = setTimeout(schedule, REFRESH_MS); });
  }
}

document.addEventListener('visibilitychange', schedule);
schedule();
