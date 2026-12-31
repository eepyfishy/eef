// Building blocks for the workbench: elements, updating a page in place,
// calls to the coordinator, and pure functions (tested by
// tools/test-workbench-module.mjs). Nothing here knows about a page.

// view:begin
export const percent = v => Number.isFinite(v) ? `${Math.round(v)}%` : '–';
export const gib = b => `${(b / 1024 ** 3).toFixed(1)} GB`;
// What a setting gets when `target` sets nothing itself: from its groups (the
// last id wins, as on the coordinator), every node, or eef's own default.
export function inherited(reply, target, section, key) {
  const groups = reply?.groups, node = target.startsWith('node:') ? target.slice(5) : null;
  const group = node && [...(groups?.groups ?? [])].sort((a, b) => a.id < b.id ? 1 : -1).find(g => g.members?.includes(node) && g.preset?.[section]?.[key] !== undefined);
  if (group) return {value: group.preset[section][key], from: 'group', group: group.name};
  const every = groups?.network?.[section]?.[key];
  return target !== 'network' && every !== undefined ? {value: every, from: 'network'} : {value: reply?.defaults?.[section]?.[key], from: 'default'};
}
// What Sync covers, as on the coordinator: functions that are on or off. The
// ones where one node differs from the levels above: set for it here, or
// reported by it (`limits`).
const SYNCED = [['notices', 'enabled'], ['busy', 'enabled'], ['busy', 'fullscreen']];
export function differs(reply, node, limits) {
  const own = reply?.groups?.nodes?.[node];
  return SYNCED.filter(([part, id]) => {
    const has = own?.[part]?.[id] ?? (part === 'busy' ? limitOf(limits, id) : undefined), above = inherited(reply, `node:${node}`, part, id).value;
    return has !== undefined && above !== undefined && has !== above;
  }).map(f => f.join('.'));
}
// Full memory alone does not mean that someone is at the PC.
export const busyWord = reasons => reasons?.length && reasons.every(r => r === 'ram_in_use') ? 'low on memory' : 'in use';
// What a node may do on the network when nothing is set for it alone, in the
// coordinator's order: its groups (the last id first), its roles, everyone.
// A group itself gives no value here: each of its nodes' roles decide.
export function mayInherit(roles, groups, target, permission) {
  const known = roles.permissions.find(p => p.id === permission);
  if (target === 'network') return {value: known?.default, from: 'default'};
  if (!target.startsWith('node:')) return {value: undefined, from: 'roles'};
  const node = target.slice(5), said = c => c?.[permission];
  const group = [...(groups ?? [])].sort((a, b) => a.id < b.id ? 1 : -1).find(g => g.members?.includes(node) && said(roles.group_permissions?.[g.id]));
  if (group) return {value: said(roles.group_permissions[group.id]), from: 'group', name: group.name};
  const role = roles.roles.find(r => r.members.includes(node) && said(r.permissions));
  return role ? {value: said(role.permissions), from: 'role', name: role.name} : {value: said(roles.everyone) ?? known?.default, from: 'everyone'};
}
// The permissions set for one node alone that are not what it would get.
export const mayDiffers = (roles, groups, node) => Object.entries(roles?.node_permissions?.[node] ?? {}).filter(([p, v]) => mayInherit(roles, groups, `node:${node}`, p).value !== v).map(([p]) => p);
// The same for a command of a module (docs/MODULE-COMMANDS.md). A borrowed node
// starts with nothing, and what is set for every node is not for it.
export function commandInherit(lists, groups, target, own, module, command) {
  if (target === 'network') return {value: 'ask', from: 'default'};
  if (!target.startsWith('node:')) return {value: undefined, from: 'nodes'};
  const node = target.slice(5), said = list => list?.[module]?.[command];
  const group = [...(groups ?? [])].sort((a, b) => a.id < b.id ? 1 : -1).find(g => g.members?.includes(node) && said(lists.groups?.[g.id]));
  if (group) return {value: said(lists.groups[group.id]), from: 'group', name: group.name};
  return own ? {value: said(lists.everyone) ?? 'ask', from: 'everyone'} : {value: 'off', from: 'borrowed'};
}
export const commandDiffers = (lists, groups, node, own) => Object.entries(lists?.node_lists?.[node] ?? {}).flatMap(([module, set]) => Object.entries(set).filter(([c, v]) => commandInherit(lists, groups, `node:${node}`, own, module, c).value !== v).map(([c]) => `${module} ${c}`));
// Every command there is now or that something is set for.
export function commandsOf(lists, module) {
  const set = [lists.everyone, ...Object.values(lists.groups ?? {}), ...Object.values(lists.node_lists ?? {})].flatMap(l => Object.keys(l?.[module] ?? {}));
  return [...new Set([...(lists.nodes ?? []).flatMap(n => n.commands ?? []), ...set])].sort();
}
// A node reports its limits with the unit in the name.
export const limitOf = (limits, id) => limits?.[id] ?? limits?.[`${id}_percent`];
// Free room on each drive; older nodes only send one total.
export const diskText = t => t?.disks?.length ? t.disks.map(d => `${d.name} ${gib(d.free_bytes)}`).join(', ') : Number.isFinite(t?.disk_free_gb) ? `${t.disk_free_gb} GB` : null;
export const words = t => String(t ?? '').replaceAll('_', ' ');
export const plural = (n, one, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;
export const listed = list => list.length < 2 ? list.join('') : `${list.slice(0, -1).join(', ')} and ${list.at(-1)}`;
export function ago(ms, now) {
  if (!Number.isFinite(ms)) return 'not known';
  const s = Math.max(0, Math.round((now - ms) / 1000));
  return s < 60 ? 'just now' : s < 3600 ? `${Math.floor(s / 60)} min ago` : s < 172800 ? `${Math.floor(s / 3600)} h ago` : `${Math.floor(s / 86400)} days ago`;
}
// #page or #page/one/two: ids may hold anything, so each part is encoded.
export function parseRoute(hash) {
  const [page, ...rest] = String(hash ?? '').replace(/^#/, '').split('/').map(p => { try { return decodeURIComponent(p); } catch { return ''; } });
  return {page: page || 'home', rest};
}
export const routeTo = (...parts) => `#${parts.map(encodeURIComponent).join('/')}`;
// One node's use now. A figure it does not report is null and is not shown.
export function useOf(d) {
  const t = d?.telemetry ?? {}, card = t.gpus?.gpus?.[0], own = t.local_usage;
  const n = v => Number.isFinite(v) ? v : null;
  return {cpu: n(t.cpu) === null ? null : t.cpu * 100, memory: t.ram_total_bytes > 0 ? t.ram_used_bytes / t.ram_total_bytes * 100 : null,
    gpu: n(card?.util_percent) ?? n(own?.gpu_percent), temp: n(card?.temp_c),
    vram: card?.vram_total_mb > 0 ? [card.vram_used_mb / 1024, card.vram_total_mb / 1024] : null};
}
// Chart points: samples [[ms, 0..100]] into width x height, newest at the
// right. A gap longer than `gap`, or a missing value, breaks the line.
export function chartRuns(samples, width, height, now, span, gap = 30000) {
  const runs = [];
  let last = null;
  for (const [ms, v] of samples ?? []) {
    if (now - ms > span || ms > now) continue;
    if (!Number.isFinite(v)) { last = null; continue; }
    if (last === null || ms - last > gap) runs.push([]);
    last = ms;
    runs.at(-1).push([width - (now - ms) / span * width, height - Math.max(0, Math.min(100, v)) / 100 * height]);
  }
  return runs;
}
const at = ([x, y]) => `${x.toFixed(1)} ${y.toFixed(1)}`;
// A lone point becomes a dot through the line's round ends.
export const linePath = runs => runs.map(r => `M${(r.length < 2 ? [r[0], r[0]] : r).map(at).join('L')}`).join('');
// A round top for a scale that holds every value: 10, 20, 50, 100, …
export function niceTop(values) {
  const most = Math.max(10, ...values.filter(Number.isFinite)), ten = 10 ** Math.floor(Math.log10(most));
  return [1, 2, 5, 10].map(n => n * ten).find(n => n >= most);
}
// The map in its own pixels; it scales as a whole.
export const MAP_WIDTH = 1168, HUB_R = 84, NODE_R = 58, BEAK = 11;
// Where each node sits on the map, in percent: the coordinator's PC in the
// middle and the others on an ellipse. One other node sits beside it.
export function mapSpots(devices, isHub) {
  if (!devices.length) return [];
  const hub = devices.find(isHub) ?? null, others = devices.filter(d => d !== hub), n = others.length;
  // Half a step round where a line would otherwise run straight up.
  const turn = n % 4 === 0 ? 0.5 : 0;
  return [{device: hub, x: 50, y: 50, hub: true}, ...others.map((device, i) => {
    const angle = 2 * Math.PI * (i + turn) / n;
    return {device, x: 50 + 40 * Math.cos(angle), y: 50 + 33 * Math.sin(angle), hub: false};
  })];
}
export const mapHeight = others => others < 3 ? 360 : Math.max(640, 82 * others);
// A line between two circles with the owl's beak in its middle, pointing down
// at the ping. In the map's own pixels.
export function beakLine(hub, spot, height) {
  const at = s => [s.x / 100 * MAP_WIDTH, s.y / 100 * height], [ax, ay] = at(hub), [bx, by] = at(spot);
  const length = Math.hypot(bx - ax, by - ay), u = [(bx - ax) / length, (by - ay) / length], mid = (HUB_R + length - NODE_R) / 2;
  const down = u[0] > 0 || (Math.abs(u[0]) < 1e-9 && u[1] < 0) ? [-u[1], u[0]] : [u[1], -u[0]];
  const point = (along, below) => [ax + u[0] * along + down[0] * below, ay + u[1] * along + down[1] * below];
  const text = ([x, y]) => `${x.toFixed(1)} ${y.toFixed(1)}`, [px, py] = point(mid, BEAK * 1.5 + 6 + 25 * Math.abs(down[0]) + 9 * Math.abs(down[1]));
  return {d: `M${text([ax, ay])}L${text(point(mid - BEAK, 0))}L${text(point(mid, BEAK * 1.5))}L${text(point(mid + BEAK, 0))}L${text([bx, by])}`, x: px / MAP_WIDTH * 100, y: py / height * 100};
}
// The o-v-o, as the tray draws it (crates/tray/src/logo.rs): the beak from its
// tip, the bars out of it, then each eye around from its bar.
export const LOGO = {
  beak: ['M128 157.2L106 122.5', 'M128 157.2L150 122.5'],
  bars: ['M106 122.5H83.4', 'M150 122.5H172.6'],
  eyes: ['M83.4 122.5a34.7 34.7 0 1 0-69.4 0a34.7 34.7 0 1 0 69.4 0', 'M172.6 122.5a34.7 34.7 0 1 1 69.4 0a34.7 34.7 0 1 1-69.4 0'],
};
export const LOGO_MIDDLE = 'M83.4 122.5H106L128 157.2L150 122.5H172.6';
// Data used, in the units people know from their phone.
export const dataText = b => { let i = 0; b = b || 0; while (b >= 1000 && i < 4) { b /= 1000; i++; } return `${i && b < 10 ? b.toFixed(1) : Math.round(b)} ${['B', 'KB', 'MB', 'GB', 'TB'][i]}`; };
export const speedText = mbit => `${mbit < 10 ? Math.round(mbit * 10) / 10 : Math.round(mbit)} Mbit/s`;
export const WAYS = {this_pc: 'On this PC', connect_helper: 'iroh', local_network: 'Local network', radmin: 'Radmin VPN', tailscale: 'Tailscale', internet: 'Internet'};
export const USES = {models: 'eve and AI models', media: 'Camera, screen and sound', chat: 'Chat and files', modules: 'Modules', speed_test: 'Speed tests', other: 'Everything else'};
// What used data, the most first.
export const usesOf = part => Object.entries(part?.uses ?? {}).map(([use, b]) => [USES[use] ?? words(use), b.sent + b.received]).filter(u => u[1] > 0).sort((a, b) => b[1] - a[1]);
export const linkWord = (link, connected) => !connected ? 'Offline' : {good: 'Good', degraded: 'OK', bad: 'Poor'}[link?.grade] ?? 'Not measured';
export const isNotice = g => String(g?.graph_id ?? '').startsWith('notice-');
export const placedOn = p => p.placed_on || p.node_id;
const STATES = {succeeded: 'Finished', running: 'Running', proposed: 'Waiting for your OK', approved: 'Starting', failed: 'Failed', stopped: 'Stopped', interrupted: 'Interrupted', withdrawn: 'Withdrawn', refused: 'Refused'};
// What a job is called: what a module wrote for it, else its id.
export const jobTitle = g => g.asked?.title ?? g.graph_id;
// Everything a part would do, for the owner's yes: nothing is left out.
export const paramsText = params => Object.entries(params ?? {}).map(([k, v]) => `${words(k)}: ${typeof v === 'string' ? v : JSON.stringify(v)}`).join('\n');
export const jobState = s => STATES[s] ?? (words(s).charAt(0).toUpperCase() + words(s).slice(1));
export const jobBad = s => ['failed', 'interrupted', 'refused', 'stopped'].includes(s);
export function tookText(g, now) {
  if (!g.approved_ms) return '–';
  const s = Math.max(0, Math.round(((g.status === 'running' ? now : g.updated_ms) - g.approved_ms) / 1000));
  return s < 60 ? `${s} s` : s < 3600 ? `${Math.floor(s / 60)} min ${s % 60} s` : `${Math.floor(s / 3600)} h ${Math.floor(s / 60) % 60} min`;
}
// A saved layout with unknown or doubled blocks dropped. `known` may still be
// missing a module's block while it loads, so keep those apart.
export function readLayout(saved, usual) {
  if (!Array.isArray(saved)) return [...usual];
  return [...new Set(saved.filter(id => typeof id === 'string' && id.length <= 200))].slice(0, 40);
}
export function moveIn(list, id, by) {
  const from = list.indexOf(id), to = from + by, next = [...list];
  if (from < 0 || to < 0 || to >= list.length) return next;
  next.splice(to, 0, next.splice(from, 1)[0]);
  return next;
}
// Pages and blocks other modules add (docs/MODULE-PAGES.md). Only plain
// paths inside the module's own folder are used.
export function moduleViews(ui) {
  const out = {pages: [], blocks: []};
  for (const kind of ['pages', 'blocks']) for (const v of ui?.[kind] ?? []) {
    const parts = String(v?.path ?? '').split('/');
    if (!/^[A-Za-z0-9][\w.-]*$/.test(v?.module_id ?? '') || !/^[\w-]+$/.test(v.id ?? '') || !parts.every(p => /^[\w-][\w.-]*$/.test(p))) continue;
    out[kind].push({key: `${kind === 'pages' ? 'x' : 'm'}:${v.module_id}:${v.id}`, module: v.module_id, id: v.id, title: String(v.title || v.id).slice(0, 64),
      src: `/app/${v.module_id}/${parts.join('/')}`, about: v.module_description ?? '', routes: v.api_routes ?? [], principal: v.principal_id ?? ''});
  }
  return out;
}
// Which nodes have a module on, from what each one reports.
export function moduleOn(device, m) {
  const own = device.telemetry?.modules;
  if (own?.includes(m.id)) return true;
  // llama.cpp comes with eefn: a node with no other build of it runs this one.
  if (m.id === 'eef.llamacpp') return Boolean(device.telemetry?.backends?.llamacpp?.installed) && !own?.some(id => id.startsWith('eef.llamacpp-'));
  return (m.capabilities ?? []).some(c => (device.capabilities ?? []).includes(c));
}
// The full set of changes for a queue of {node, id, on}: what a module needs
// is turned on with it, and what needs it is turned off with it.
export function modulePlan(queue, list, isOn) {
  const byId = new Map(list.map(m => [m.id, m])), steps = new Map();
  const add = (node, id, on, why) => {
    const key = `${node}|${id}`;
    if (steps.has(key) || !byId.has(id) || isOn(node, id) === on) return;
    if (on) for (const r of byId.get(id).requires ?? []) add(node, r, true, id);
    steps.set(key, {node, id, on, why});
    if (!on) for (const m of list) if ((m.requires ?? []).includes(id)) add(node, m.id, false, id);
  };
  for (const q of queue) add(q.node, q.id, q.on, null);
  return [...steps.values()];
}
export function presetWith(preset, section, key, value) {
  const next = {notices: {...preset?.notices}, busy: {...preset?.busy}};
  if (value === undefined) delete next[section][key]; else next[section][key] = value;
  return next;
}
// Conversations: everyone, rooms, then one for each PC.
export function chatList(chat) {
  const list = (chat?.conversations ?? []).filter(c => !(c.kind === 'room' && c.left)), people = chat?.people ?? [];
  if (!list.some(c => c.kind === 'everyone')) list.push({id: 'everyone', kind: 'everyone', name: 'Everyone', unread: 0});
  for (const p of people) if (p.node_id !== chat.node_id && !list.some(c => c.id === `pc:${p.node_id}`)) list.push({id: `pc:${p.node_id}`, kind: 'pc', name: p.name, unread: 0});
  const order = {everyone: 0, room: 1, pc: 2};
  return list.map(c => ({...c, name: c.kind === 'everyone' ? 'Everyone' : c.name || c.id})).sort((a, b) => order[a.kind] - order[b.kind] || (b.last?.at_ms ?? 0) - (a.last?.at_ms ?? 0) || a.name.localeCompare(b.name));
}
export function matchItems(items, text, limit = 8) {
  const q = String(text ?? '').trim().toLowerCase();
  return !q ? [] : items.map((item, i) => ({item, i, at: item.label.toLowerCase().indexOf(q)})).filter(m => m.at >= 0)
    .sort((a, b) => (a.at > 0) - (b.at > 0) || a.i - b.i).slice(0, limit).map(m => m.item);
}
// The text a model run answered with, whichever shape its backend uses.
export function answerText(output) {
  const d = output?.data ?? {};
  return ['content', 'response', 'text', 'output'].map(k => d[k]).find(v => typeof v === 'string') ?? d.message?.content ?? output?.live_text ?? '';
}
// The list beside the pages: online nodes under their highest role that is
// shown separately, the rest
// under Online, those away at the end.
export function flockGroups(list, roles) {
  const top = d => roles.findIndex(r => r.separate !== false && r.members.includes(d.node_id)), up = list.filter(d => d.connected);
  return [...roles.map((r, i) => [r.name, up.filter(d => top(d) === i)]), ['Online', up.filter(d => top(d) < 0)], ['Offline', list.filter(d => !d.connected)]].filter(([, of]) => of.length);
}
// An id for a new role from its name, unlike the ones there are.
export function roleId(name, roles) {
  const base = name.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '').slice(0, 50) || 'role', used = new Set(['everyone', ...roles.map(r => r.id)]);
  let id = base;
  for (let n = 2; used.has(id); n += 1) id = `${base}-${n}`;
  return id;
}
// A backup coordinator has no connected node while the main one runs, though
// the node on this PC still knows others in its network.
export const standsBy = (devices, chat) => !devices.some(d => d.connected) && !chat?.problem && (chat?.people ?? []).some(p => p.node_id !== chat.node_id);
// Which part this coordinator plays when there are two (docs/BACKUP-COORDINATOR.md).
export const partOf = (c, devices, chat) => {
  const here = devices.some(d => d.connected);
  if (c?.follows && here) return c.epoch > 0 && c.epoch >= c.epoch_seen ? 'in charge' : 'standing in';
  if (!c?.follows && !here && c?.epoch_seen > c?.epoch) return 'replaced';
  return standsBy(devices, chat) ? 'spare' : null;
};
// view:end

export const $ = id => document.getElementById(id);
// h('p', {class: 'x', 'data-key': 'a'}, 'text', child): text is always text.
export function h(tag, props, ...children) {
  const el = document.createElement(tag), late = [];
  for (const [k, v] of Object.entries(props ?? {})) {
    if (v === undefined || v === null || v === false) continue;
    if (k === 'vars') for (const [name, x] of Object.entries(v)) el.style.setProperty(name, x);
    else if (k === 'value' || k === 'checked') late.push([k, v]);
    else el.setAttribute(k, v === true ? '' : v);
  }
  el.append(...children.flat(Infinity).filter(c => c !== null && c !== undefined && c !== false));
  for (const [k, v] of late) el[k] = v;
  return el;
}
export function svg(tag, props = {}, ...children) {
  const el = document.createElementNS('http://www.w3.org/2000/svg', tag);
  for (const [k, v] of Object.entries(props)) if (v !== null && v !== undefined) el.setAttribute(k, v);
  el.append(...children);
  return el;
}

// Update `from` to look like `to`, keeping what the person is using: focus,
// typed text, open details, scroll positions and module frames.
const typed = new WeakSet();
for (const kind of ['input', 'change']) addEventListener(kind, e => typed.add(e.target), true);
const FIELD = /^(INPUT|TEXTAREA|SELECT)$/, keyOf = n => n.nodeType === 1 ? n.dataset?.key ?? '' : '';
export function morph(from, to) {
  if (from.nodeType !== to.nodeType || from.nodeName !== to.nodeName || keyOf(from) !== keyOf(to)) { from.replaceWith(to); return to; }
  if (from.nodeType !== 1) { if (from.nodeValue !== to.nodeValue) from.nodeValue = to.nodeValue; return from; }
  if (from.nodeName === 'IFRAME' && from.getAttribute('src') === to.getAttribute('src')) return from;
  if (from === document.activeElement && from.nodeName === 'SELECT') return from;
  for (const {name} of [...from.attributes]) if (!to.hasAttribute(name) && !(name === 'open' && from.nodeName === 'DETAILS')) from.removeAttribute(name);
  for (const {name, value} of [...to.attributes]) {
    if (name === 'style') { if (from.style.cssText !== to.style.cssText) from.style.cssText = to.style.cssText; }
    else if (from.getAttribute(name) !== value) from.setAttribute(name, value);
  }
  if (from.nodeName !== 'TEXTAREA') morphChildren(from, to);
  if (FIELD.test(from.nodeName) && !typed.has(from) && from !== document.activeElement) {
    if (from.type === 'checkbox') from.checked = to.checked; else if (from.value !== to.value) from.value = to.value;
  }
  return from;
}
export function morphChildren(from, to) {
  const old = [...from.childNodes], keyed = new Map(old.filter(keyOf).map(n => [keyOf(n), n])), used = new Set();
  let i = 0;
  const next = [...to.childNodes].map(fresh => {
    const key = keyOf(fresh);
    let match = key ? keyed.get(key) : null;
    if (!key) { while (i < old.length && (used.has(old[i]) || keyOf(old[i]))) i += 1; match = old[i] ?? null; }
    if (!match || used.has(match) || match.nodeName !== fresh.nodeName) return fresh;
    used.add(match);
    return morph(match, fresh);
  });
  for (const n of old) if (!next.includes(n)) n.remove();
  next.forEach((n, at) => { if (from.childNodes[at] !== n) from.insertBefore(n, from.childNodes[at] ?? null); });
}
export const forget = el => typed.delete(el);

// A backup shows its main coordinator under /main/, only to look at.
export const MAIN = location.pathname.startsWith('/main/');
export async function send(method, path, body) {
  if (MAIN && method !== 'GET') throw new Error('Only the main coordinator can change this.');
  let response;
  try {
    response = await fetch(MAIN ? `/main${path}` : path, {method, headers: {Accept: 'application/json', ...(body === undefined ? {} : {'Content-Type': 'application/json'})}, body: body === undefined ? undefined : JSON.stringify(body)});
  } catch { throw new Error('The coordinator is not answering. Try again in a moment.'); }
  const value = await response.json().catch(() => ({}));
  if (!response.ok || value.success === false && !value.prompt_required) throw new Error(value.error || value.message || `${path} answered ${response.status}`);
  return value;
}
export const get = path => send('GET', path);
export const post = (path, body) => send('POST', path, body);
export function toast(text, bad = false) {
  const box = h('div', {class: bad ? 'bad' : null}, text);
  $('toasts').append(box);
  setTimeout(() => box.remove(), bad ? 9000 : 5000);
}
export const stored = (key, usual) => { try { return JSON.parse(localStorage.getItem(key)) ?? usual; } catch { return usual; } };
export const store = (key, v) => { try { localStorage.setItem(key, JSON.stringify(v)); } catch { /* kept for this visit only */ } };
