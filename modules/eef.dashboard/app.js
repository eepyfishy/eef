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
      const cpu = percent(t.cpu);
      const used = Number.isFinite(t.ram_used_bytes) ? t.ram_used_bytes : null;
      const total = Number.isFinite(t.ram_total_bytes) ? t.ram_total_bytes : null;
      const rows = [
        ['CPU', cpu === null ? 'not reported' : `${cpu}%`, cpu],
        ['RAM', used !== null && total ? `${bytes(used)} of ${bytes(total)}` : 'not reported',
          used !== null && total ? Math.round((used / total) * 100) : null],
        ['Disk free', Number.isFinite(t.disk_free_gb) ? `${t.disk_free_gb} GB` : 'not reported', null],
        ['Displays', displayText(record.displays ?? t.displays) ?? 'not reported', null],
        ['Last heard', ago(device.last_seen_ms, now) ?? 'not reported', null],
      ];
      return {id: device.node_id, name: device.name || device.node_id, badges, rows};
    })
    .sort((a, b) => a.name.localeCompare(b.name));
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

function renderCards(cards) {
  const root = document.getElementById('nodes');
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
    document.getElementById('role').textContent = roleText(status);
    renderCards(nodeCards(status, trust, Date.now()));
    const names = (ui.dashboards ?? []).map(d => d.id + (d.id === ui.active ? ' (open)' : ''));
    document.getElementById('dashboards').textContent =
      `${names.join(', ') || 'none installed'}. Switch with eef ui use <id>.`;
    state.textContent = '';
  } catch (error) {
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
