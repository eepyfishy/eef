// The dashboard updates in place: a field being typed in keeps its text,
// focus and caret across refreshes, while the data around it still changes.
// Runs the real module in headless Chrome against a small mock coordinator,
// driven over the DevTools protocol (no packages needed).
import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync} from 'node:fs';
import {createServer} from 'node:http';
import {tmpdir} from 'node:os';
import {join} from 'node:path';

const browserPath = [
  process.env.EEF_TEST_BROWSER,
  'C:/Program Files/Google/Chrome/Application/chrome.exe',
  'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe',
  '/usr/bin/google-chrome', '/usr/bin/chromium', '/usr/bin/chromium-browser',
].find(path => path && existsSync(path));
if (!browserPath) {
  console.log('Dashboard refresh test skipped: no Chrome found (set EEF_TEST_BROWSER)');
  process.exit(process.env.CI ? 1 : 0);
}

const moduleDir = new URL('../modules/eef.dashboard/', import.meta.url);
// What the coordinator and eefn send with every page.
const policy = "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'; object-src 'none'; frame-ancestors 'self'; base-uri 'none'; form-action 'self'";
const types = {js: 'text/javascript', css: 'text/css', html: 'text/html', svg: 'image/svg+xml'};
let statusCalls = 0;
const posts = [], moduleCalls = [];
const MB = 1024 ** 2, GB = 1024 ** 3, T0 = Date.now();
const names = {'node-a': 'Laptop', 'node-b': 'Desk', 'node-c': 'Old PC'}, own = {...names};
const device = (id, connected, cpu, ram) => ({node_id: id, name: names[id], connected, last_seen_ms: Date.now() - (connected ? 0 : 9e6), capabilities: ['system.info', 'notify.show'],
  // An offline node keeps what it last said.
  telemetry: cpu === undefined ? null : {cpu, ram_total_bytes: ram * GB, ram_used_bytes: ram * GB * 0.6, disk_free_gb: 32}});
const part = (part_id, placed_on, state, from, to, depends_on = []) => ({part_id, node_id: placed_on, placed_on, status: state, depends_on, capability: 'http.request',
  attempts: from ? 1 : 0, windows: 0, moves: 0, timeline: {windows: [], moves: [], attempts: from ? [{node_id: placed_on, started_ms: T0 - from * 1000, finished_ms: to === null ? null : T0 - to * 1000, outcome: to === null ? null : 'succeeded'}] : []}});
function status() {
  statusCalls += 1;
  return {version: '0.5.0-test', coordinator: {id: 'coordinator', pc: 'Desk', state: 'active', connected_nodes: 2, firewall_blocks: true}, world: {uptime: 7200,
    devices: [device('node-a', true, 0.2 + statusCalls % 10 / 100, 8 + statusCalls), device('node-b', true, 0.6, 32), device('node-c', false, 0.12, 16)], active_tasks: []},
    models: [{node_id: 'node-b', model_id: 'gemma4:latest', backend: 'llamacpp', status: 'loaded'}, {node_id: 'node-a', model_id: 'gemma4:latest', backend: 'ollama', status: 'unloaded'}]};
}
const groups = {network: {}, groups: [{id: 'games', name: 'Games', members: ['node-b'], preset: {}}], nodes: {}, apply_on_connect: false};
// One-use invites (docs/INVITES.md); the old PC used one of them.
let trustC = 'borrowed';
const signIn = {allow_legacy: true};
const invites = [{invite_id: 'i-used', label: 'for Sam', state: 'used', used_by: 'node-c', used_ms: T0 - 60e3, expires_ms: T0 + 60e3}];
const invited = extra => ({schema_version: 1, success: true, runtime_id: 'r', invites, ...extra});
function inviteReply({schema_version, expected_runtime_id, command}) {
  assert.deepEqual([schema_version, expected_runtime_id], [1, 'r']);
  if (command.operation === 'cancel') { invites.find(i => i.invite_id === command.id).state = 'cancelled'; return invited({cancelled: true}); }
  const created = {invite_id: `i-${invites.length}`, label: command.label, node_id: command.node ?? null, state: 'open', expires_ms: Date.now() + command.minutes * 60e3};
  invites.push(created);
  return invited({created, code: inviteCode});
}
const inviteCode = btoa(JSON.stringify({schema_version: 3, invite_id: 'i-1', secret: 's'}));
// Handing over: an offer on the main, or one from the main on a backup.
let offer = null, offered = null;
const api = {
  '/api/status': status,
  '/api/coordinator/backups': () => ({backups: [{node_id: 'node-a', coordinator_id: 'second', on: true, see: false, place: 1, asked_ms: Date.now() - 20000}]}),
  '/api/coordinator/follow-main': () => offered ? {on: true, main: 'Desk', problem: null, copied_ms: Date.now() - 9000} : {on: false, problem: null},
  '/api/coordinator/takeover-key': () => ({on: false, copy: null, mains_copy: null, moved_away: false, handover: {offer, offered}}),
  '/api/commands/invites': () => invited({}),
  '/api/commands/credentials': () => ({applied_policy: signIn}),
  '/api/commands/nodes': () => ({schema_version: 1, runtime_id: 'r', nodes: [
    {node_id: 'node-a', trust: 'owner_controlled', busy: true, busy_reasons: ['gpu_in_use'], link: {grade: 'good', rtt_ms: 12, jitter_ms: 2, loss_percent: 0}, way: 'radmin', traffic: {per_second: {sent: 125000, received: 125000}, today: {sent: 1e6, received: 2e6, uses: {models: {sent: 1e6, received: 2e6}}}, month: {sent: 4e8, received: 8e8, uses: {chat: {sent: 0, received: 1e8}, models: {sent: 4e8, received: 7e8}}}, speed: {way: 'connect_helper', at_ms: Date.now() - 60000, ping_ms: 12, to_node_mbit: 160.2, from_node_mbit: 5.5, bytes_used: 9}}},
    {node_id: 'node-b', trust: 'owner_controlled', busy: false, link: {grade: 'good', rtt_ms: 1, jitter_ms: 0, loss_percent: 0}}, {node_id: 'node-c', trust: trustC, busy: false}]}),
  '/api/commands/graphs': () => ({runtime_id: 'r', report_type: 'coordinator_job_graphs', graphs: [
    {graph_id: 'movie-night', status: 'running', created_ms: T0 - 600e3, approved_ms: T0 - 590e3, updated_ms: T0 - 5e3, parts: [
      part('split', 'node-b', 'succeeded', 580, 420), part('left', 'node-a', 'running', 410, null, ['split']), part('right', 'node-b', 'running', 400, null, ['split']), part('join', 'node-b', 'waiting', 0, 0, ['left', 'right'])]},
    {graph_id: 'photo-sort', status: 'succeeded', created_ms: T0 - 900e3, approved_ms: T0 - 890e3, updated_ms: T0 - 500e3, parts: [part('sort', 'node-a', 'succeeded', 880, 500)]},
    {graph_id: 'backup-docs', status: 'proposed', created_ms: T0 - 60e3, updated_ms: T0 - 60e3, parts: [part('copy', 'node-a', 'waiting', 0, 0)]}]}),
  '/api/commands/ui': () => ({active: 'eef.dashboard', dashboards: [{id: 'eef.dashboard', version: '0.5.0'}, {id: 'someone.dark', version: '1.0.0', description: 'A dark one'}, {id: 'lights', version: '1.0.0'}], pages: [{module_id: 'lights', id: 'main', title: 'Lights', path: 'index.html'}], blocks: [{module_id: 'lights', id: 'now', title: 'Lights now', path: 'now.html'}]}),
  '/api/events': after => ({events: after ? [] : [{topic: 'node.local_activity', timestamp_ms: T0 - 200e3, data: {node_id: 'node-a', busy: true, reasons: ['gpu_in_use']}}], latest_seq: 1, next_after: 1}),
  '/api/commands/node-groups': () => ({schema_version: 1, groups, nodes: []}),
  '/api/commands/modules/catalogue': () => ({schema_version: 1, report_type: 'module_catalogue', success: true, modules: [
    {id: 'eef.chat', description: 'Text chat', requires: [], capabilities: ['chat.message'], permissions: []},
    {id: 'eef.connect', description: 'Connects PCs', requires: [], capabilities: [], permissions: []}]}),
  '/api/commands/node-ratings': () => ({schema_version: 1, nodes: [{node_id: 'node-b', tier: 'high', score: 74, auto_score: 74, source: 'eef', reasons: {gpu: ['vram_mb:6144'], memory: ['ram_mb:32768'], compute: []}, missing: []},
    {node_id: 'node-a', tier: 'low', score: 21, auto_score: 21, source: 'eef', reasons: {gpu: ['no_gpu_reported'], memory: ['ram_mb:8192'], compute: []}, missing: ['gpu']}]}),
};
// Chat as the eef node on this PC answers it (docs/CHAT.md).
const code = '123456789012345678901234567890098765432109876543210987654321';
const person = (node_id, chat = 'ready', online = true) => ({node_id, name: names[node_id], online, borrowed: node_id === 'node-c', chat, verified: false, safety_code: code});
const said = (id, ago, from_node, conversation, text, more = {}) => ({id, at_ms: T0 - ago * 1000, from_node, from_name: names[from_node], conversation, kind: 'text', text, likes: [], seen_by: [], deleted: false, ...more});
const film = 'room:11111111-1111-4111-8111-111111111111';
const talk = {key: 'ready', messages: [
  said('m1', 5000, 'node-a', 'everyone', 'hi all'), said('m2', 4000, 'node-b', 'everyone', 'hello', {state: 'delivered', skipped: ['node-c'], likes: ['node-a']}),
  said('m3', 300, 'node-a', 'pc:node-a', 'only for you'), said('m4', 200, 'node-b', 'pc:node-a', 'thanks', {state: 'delivered', seen_by: ['node-a'], reply_to: 'm3'}),
  said('m5', 100, 'node-a', film, 'eight tonight?'), said('m6', 90, 'node-a', film, '', {deleted: true}), {...said('m7', 80, 'node-a', film, 'Laptop joined the room'), kind: 'room'}]};
const rooms = [{id: film, kind: 'room', name: 'Film night', owner: 'node-b', members: ['node-a', 'node-b'], left: false}];
let revision = 1;
function chatReply(body) {
  posts.push(['chat', body]);
  const inside = id => talk.messages.filter(m => m.conversation === id), at = talk.messages.find(m => m.id === body.message);
  const row = c => ({unread: 0, revision, last: inside(c.id).at(-1) ?? null, ...c});
  if (body.operation !== 'state' && body.operation !== 'messages') revision += 1;
  if (body.operation === 'messages') return {messages: structuredClone(inside(body.conversation)), more: false};
  if (body.operation === 'send') { const m = said(`n${revision}`, 0, 'node-b', body.conversation, body.text, {...(body.file ? {file: {name: body.file_name, bytes: 5, state: 'sent'}} : {}), at_ms: Date.now(), state: 'waiting', waiting_for: ['node-a'], reply_to: body.reply_to}); talk.messages.push(m); return {message: m}; }
  if (body.operation === 'like') at.likes = body.on ? [...at.likes, 'node-b'] : at.likes.filter(n => n !== 'node-b');
  if (body.operation === 'delete') Object.assign(at, {deleted: true, text: ''});
  if (body.operation === 'file_save') Object.assign(at.file, {state: 'saving', received: 4e6});
  if (body.operation === 'file_cancel') at.file.state = 'offered';
  if (body.operation === 'accept_key') talk.key = 'ready';
  if (body.operation === 'room_create') rooms.push({id: `room:22222222-2222-4222-8222-22222222222${rooms.length}`, kind: 'room', name: body.name, owner: 'node-b', members: ['node-b', ...body.members], left: false});
  return {available: true, node_id: 'node-b', enabled: true, problem: talk.problem ?? null, features: ['rooms', 'replies', 'likes', 'delete', 'seen', 'people', 'files'],
    people: [person('node-a', talk.key), person('node-b'), person('node-c', 'needs_update', false)], conversations: [row({id: 'everyone', kind: 'everyone', name: 'Everyone'}), row({id: 'pc:node-a', kind: 'pc', name: 'Laptop'}), ...rooms.map(row)],
    settings: {notices: 'all', show_text: true, seen: true, keep_days: null}};
}
let memories = null;
let lending = null;
// A page a module's program shows, such as eve's; a change answers who waits.
let show = null, showWaits = [];
const showing = view => { show = {revision: (show?.revision ?? 0) + 1, view}; for (const answer of showWaits.splice(0)) answer(show); };
const talkPage = (...said) => ({title: 'Pal', badge: '', blocks: [{type: 'thread', entries: said.map(([from, text], i) => ({id: `t${i}`, from, mine: from === 'you', text, at_ms: T0 + i * 1000}))},
  {type: 'ask', name: 'say', label: 'Write to Pal', button: 'Send'}, {type: 'heading', text: 'What I know'}, {type: 'list', items: [{id: 'a', title: 'Likes tea', text: 'told today', buttons: [{name: 'forget', label: 'Forget', value: 'a', kind: 'remove'}]}]}]});
function showReply({operation, module, after}) {
  if (!show) return {schema_version: 1, pages: []};
  if (operation === 'list') return {schema_version: 1, pages: [{module: 'someone.pal', title: show.view.title, badge: show.view.badge, revision: show.revision}]};
  if (operation === 'do') return {schema_version: 1, sent: true};
  const page = () => ({schema_version: 1, module, ...show});
  return after === show.revision ? new Promise(done => showWaits.push(() => done(page()))) : page();
}
function lendingReply(call) {
  if (!lending) return {error: 'an older eef node'};
  if (call.roles) Object.assign(lending, ...Object.entries(call.roles).map(([way, on]) => ({[`${way}s_by_role`]: on})));
  if (call.pictures) lending.pictures = !call.pictures.off;
  if (call.to) lending.lends_to = [...lending.lends_to.filter(id => id !== call.to.node), ...(call.to.off ? [] : [call.to.node])];
  if (call.invite) return {schema_version: 1, ...lending, invite: {id: 'i-f', code: inviteCode, expires_ms: Date.now() + 864e5, private: true}};
  if (call.from) lending.asks = call.from.off ? null : call.from.node;
  return {schema_version: 1, ...lending, ...(call.show ? {nodes: [{node: 'device-attic', name: 'Attic PC'}]} : {})};
}
const memoryCalls = [];
function memoryReply(call) {
  if (!memories) return {error: 'an older eef node'};
  memoryCalls.push(call);
  if (call.key) return {schema_version: 1, recovery_key: 'ABCD-EFGH-JKMN-PQRS-TVWX-YZ01-2345-6789'};
  if (call.save) { memories[0].saved_ms = Date.now(); memories[0].copies = {'node-b': Date.now(), 'node-c': 1}; return {schema_version: 1, saved: call.save.module, ...call.save}; }
  if (call.restore) return {schema_version: 1, restored: 'someone.memory', new_records: 3};
  return {schema_version: 1, modules: memories};
}
const replies = {
  '/api/chat': () => ({reply: 'Done.'}),
  '/api/commands/node-names': body => { names[body.node_id] = body.name ?? own[body.node_id]; return {ok: true}; },
  '/api/commands/node-groups': body => {
    if (body.create) groups.groups.push({...body.create, members: [], preset: {}});
    if (body.add) groups.groups.find(g => g.id === body.add.id).members.push(body.add.node);
    return {groups};
  },
  '/api/commands/ui/module-token': () => ({token: 'page-token', expires_ms: Date.now() + 600e3, principal_id: 'p', header: 'x-eef-module-token'}),
  '/api/commands/chat': chatReply,
  '/api/commands/modules': moduleReply,
  '/api/v1/settings/devices': call => {
    if (call.use) chosen[call.use.kind] = call.use.name;
    // It listens for a while, and the page may be drawn again meanwhile.
    return call.try ? sleep(700).then(() => ({kind: 'microphone', loudness: 40})) : devices();
  },
  '/api/v1/settings/dev-mode': ({enabled}) => dev = {...dev, enabled, takes: 'stable, test and nightly builds', note: 'No key yet.'},
  '/api/update/check': () => feedError ? {success: false, error: feedError} : ({update_available: true, latest_version: '0.5.1', test_build: true, test_feed_error: null}),
  '/api/v1/memory': memoryReply,
  '/api/v1/lending': lendingReply,
  '/api/config': body => { nodeConfig = body.config; return {saved: true}; },
  '/api/startup': body => ({supported: true, enabled: body.enabled}),
  '/api/commands/connection/join': () => ({success: true}),
  // As eefn does it: only for the runtime and the permissions that were read.
  '/api/commands/permissions': ({expected_runtime_id, command}) => {
    if (expected_runtime_id !== 'run-1' || (command.operation === 'set' && command.expected_digest !== 'seen')) return {error: 'inspect again'};
    if (command.operation === 'set') { if (command.feature !== 'camera') return {error: 'not in this test'}; nodeConfig = {...nodeConfig, permissions: {...nodeConfig.permissions, media: {camera: command.enabled}}}; }
    return {saved_digest: 'seen', features: [{feature: 'camera', saved: 'feature_wide', applied: 'feature_wide'}]};
  },
  '/api/commands/module-views': showReply,
  '/api/pick': ({kind}) => ({path: kind === 'folder' ? 'D:\\' : 'D:\\old.eef'}),
  '/api/v1/settings/bypass': ({enabled}) => bypass = {...bypass, enabled, restart_needed: false},
  '/api/commands/chat/file': text => ({file: `upload-${text}`}),
  '/api/commands/invites': inviteReply,
  '/api/diagnostics/speed': () => ({success: true, speed: {way: 'radmin', at_ms: Date.now(), ping_ms: 12, to_node_mbit: 17, from_node_mbit: 12, bytes_used: 9}}),
  // The coordinator answers for a PC that asks the person there first.
  '/api/commands/node/busy': () => ({type: 'response', success: true, data: {success: false, prompt_required: true}}),
  '/api/commands/nodes': ({command}) => { trustC = command.owned ? 'owner_controlled' : 'borrowed'; return api['/api/commands/nodes'](); },
  '/api/coordinator/handover': ({to, accept}) => { offer = to ? {node_id: to, until_ms: Date.now() + 9e5} : null; if (accept) offered = null; return {offer, offered}; },
  '/api/network/pause': ({paused}) => { nodePaused = paused; return {success: true}; },
  '/api/commands/connection/join': () => ({success: true, report_type: 'node_joined'}),
};
// This PC's eef node (eefn on port 51336) serves the same module at /.
let onBackup = false;
let nodeCalls = 0, nodePaused = false;
let nodeConfig = {node_id: 'n1', name: 'Laptop', psk: 'x'.repeat(16), endpoints: [{address: '10.0.0.2:51335', priority: 100}],
  metadata: {area: ['Home'], resources: []}, permissions: {filesystem: {read: true}, full_access: []}, models: {provider: 'auto'}, update: {policy: 'prompt'}};
let feedError = '';
let dev = {schema_version: 1, enabled: false, takes: 'stable releases only', test_feed_ready: true, note: null, keeps: ['Your update setting stays']};
let bypass = {enabled: false, since_ms: null, skips: ['Asking before a module uses this PC'], keeps: ['Stop']};
// Modules of this PC; one asks for full access (docs/MODULE-SANDBOX.md).
const warning = 'This module can do anything you can do on this PC.';
const nodeModules = [{id: 'eef.python', description: 'Python runtime', version: '3.11.9', update: {version: '3.12.1', size_bytes: 12e6}, installed: true, enabled: true, level: null, needs_full_access: false},
  {id: 'someone.lights', description: 'Lights on a timer', requires: ['someone.weather'], installed: true, enabled: true, level: 'sandboxed', needs_full_access: false},
  {id: 'someone.backup', description: 'Copies files at night', installed: true, enabled: false, level: 'full_access', needs_full_access: true}];
function moduleReply(body) {
  if (body.available) return {modules: [{entry: {id: 'someone.weather', version: '1.0.0', description: 'Weather for your area', size_bytes: 3e6}, get: 'eefn modules get someone.weather'}]};
  const [action, fields] = Object.entries(body)[0], id = fields.module ?? fields.id ?? 'someone.file';
  if (['get', 'allow', 'install'].includes(action) && fields.full_access !== id) return {success: false, applied: false, needs_full_access: {name: id, version: '1.0.0', description: 'What it says about itself', warning, type_to_continue: id}};
  if (action === 'get') nodeModules.push({id, description: 'Weather', installed: true, enabled: false, level: 'full_access', needs_full_access: false});
  if (action === 'allow' || action === 'disallow') nodeModules.find(m => m.id === id).needs_full_access = action === 'disallow';
  if (action === 'permit') { const m = nodeModules.find(m => m.id === id); m.permitted = [...(m.permitted ?? []).filter(w => w !== fields.what), ...(fields.off ? [] : [fields.what])]; }
  if (action === 'enable' || action === 'disable') nodeModules.find(m => m.id === id).enabled = action === 'enable';
  if (action === 'update') for (const m of nodeModules) if (fields.ids.includes(m.id)) { m.version = m.update.version; m.update = null; }
  if (action === 'uninstall') nodeModules.splice(nodeModules.findIndex(m => m.id === id), 1);
  return {success: true, modules: nodeModules};
}
const chosen = {camera: 'Doorbell', microphone: null};
const devices = () => ({camera: {chosen: chosen.camera, found: ['Desk', 'Phone']}, microphone: {chosen: chosen.microphone, found: ['Headset']}});
let logOpen = false;
const logLines = [...Array(3)].map((_, i) => ({seq: 9 - i, at_ms: Date.now() - i * 60000, kind: 'nodes', text: `Lamp ${9 - i} connected.`}));
const nodeApi = {
  '/api/log': () => logOpen ? {schema_version: 1, allowed: true, lines: logLines, next_before: 7} : {schema_version: 1, allowed: false},
  '/api/v1/settings/bypass': () => bypass,
  '/api/v1/settings/dev-mode': () => dev,
  '/api/v1/settings/devices': () => devices(),
  '/api/ui': () => ({role: 'device'}),
  '/api/status': () => { nodeCalls += 1; return {name: 'Laptop', version: '0.5.0-test', connection: {state: nodePaused ? 'paused' : 'connected', ...(onBackup ? {backup: true} : {})},
    hardware: {cpu_name: `CPU ${nodeCalls}`, ram_mb: 8192}, models: [], permissions: {filesystem: {read: true}}}; },
  '/api/diagnostics': () => ({runtime_id: 'run-1'}),
  '/api/config': () => ({config: nodeConfig}),
  '/api/startup': () => ({supported: true, enabled: false}),
  '/api/v1/settings/remote': () => ({mode: 'prompt', disruptive_mode: 'prompt', waiting: [], recent_changes: []}),
  '/api/jobs': () => ({jobs: [], storage: {count: 0, max_count: 100}}),
  '/api/models': () => ({backend: 'llamacpp', installed: [], catalog: [{id: 'm', name: 'Small', description: 'test', bytes: 1e9, recommended_ram_gb: 4}]}),
};
function serve(prefix, routes) {
  const server = createServer((request, response) => {
    const url = new URL(request.url, 'http://x');
    // The eef node also answers /chat (the tray's Chat item) with the page.
    const after = Number(url.searchParams.get('after_seq') ?? 0);
    const path = prefix === '/' && url.pathname === '/chat' ? '/' : url.pathname;
    const file = path.startsWith(prefix) && path.slice(prefix.length).match(/^(|index\.html|app\.js|lib\.js|app\.css|icon\.svg)$/);
    if (file) {
      const name = file[1] || 'index.html';
      response.writeHead(200, {'content-type': types[name.split('.').pop()] ?? 'text/plain', 'content-security-policy': policy});
      response.end(readFileSync(new URL(name, prefix === '/app/eef.workbench/' ? new URL('../eef.workbench/', moduleDir) : moduleDir)));
      return;
    }
    if (['POST', 'PUT'].includes(request.method) && replies[url.pathname]) {
      let text = '';
      request.on('data', chunk => { text += chunk; }).on('end', async () => {
        const body = request.headers['content-type'] === 'application/octet-stream' ? text : JSON.parse(text || '{}');
        if (url.pathname !== '/api/commands/chat') posts.push([url.pathname, body]);
        const reply = await replies[url.pathname](body);
        response.writeHead(reply?.error ? 400 : 200, {'content-type': 'application/json'});
        response.end(JSON.stringify(reply));
      });
      return;
    }
    if (url.pathname.startsWith('/app/lights/')) {
      // The policy a page of a module is served with (docs/MODULE-PAGES.md).
      const script = url.pathname.endsWith('.js');
      response.writeHead(200, {'content-type': script ? 'text/javascript' : 'text/html', 'content-security-policy': "sandbox allow-scripts; default-src 'none'; script-src 'self' http://127.0.0.1:*; connect-src 'none'; frame-ancestors 'self'"});
      response.end(script ? "onmessage = e => { document.body.textContent = `${e.data.status} ${e.data.body.version}`; parent.postMessage({id: 2, path: 'http:/' + '/example.com/api/x'}, '*'); }; parent.postMessage({id: 1, path: '/api/commands/module-status'}, '*');"
        : '<body><script src="page.js"></script>');
      return;
    }
    if (request.headers['x-eef-module-token']) moduleCalls.push([url.pathname, request.headers['x-eef-module-token']]);
    const handler = routes[url.pathname];
    response.writeHead(handler ? 200 : 404, {'content-type': 'application/json'});
    response.end(JSON.stringify(handler ? handler(after) : {error: 'not found'}));
  });
  return new Promise(resolve => server.listen(0, '127.0.0.1', () => resolve(server)));
}
const server = await serve('/app/eef.dashboard/', api);
const nodeServer = await serve('/', nodeApi);
const benchServer = await serve('/app/eef.workbench/', api);
const base = `http://127.0.0.1:${server.address().port}`;
const nodeBase = `http://127.0.0.1:${nodeServer.address().port}`;

const profile = mkdtempSync(join(tmpdir(), 'eef-dashboard-test-'));
const chrome = spawn(browserPath, ['--headless=new', '--remote-debugging-port=0', `--user-data-dir=${profile}`,
  '--no-first-run', '--no-default-browser-check', '--disable-gpu', '--no-sandbox',
  // A mouse, as on a PC; headless Chrome reports none.
  '--blink-settings=primaryHoverType=2,availableHoverTypes=2,primaryPointerType=4,availablePointerTypes=4', 'about:blank'], {stdio: 'ignore'});
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
async function until(check, what, ms = 20_000) {
  const end = Date.now() + ms;
  for (;;) {
    const value = await check();
    if (value) return value;
    if (Date.now() > end) throw new Error(`timed out waiting for ${what}`);
    await sleep(100);
  }
}
try {
  const port = await until(() => {
    try { return readFileSync(join(profile, 'DevToolsActivePort'), 'utf8').split('\n')[0]; } catch { return null; }
  }, 'Chrome to start', 60_000);
  // Script errors on the page fail the test.
  const errors = [];
  const open = async url => {
  const target = await (await fetch(`http://127.0.0.1:${port}/json/new?about:blank`, {method: 'PUT'})).json();
  const socket = new WebSocket(target.webSocketDebuggerUrl);
  await new Promise((resolve, reject) => { socket.onopen = resolve; socket.onerror = reject; });
  let nextId = 0;
  const pending = new Map();
  socket.onmessage = message => {
    const reply = JSON.parse(message.data);
    if (pending.has(reply.id)) { pending.get(reply.id)(reply); pending.delete(reply.id); }
    if (reply.method === 'Runtime.exceptionThrown') errors.push(reply.params.exceptionDetails.exception?.description ?? reply.params.exceptionDetails.text);
  };
  const cdp = (method, params = {}) => new Promise(resolve => {
    nextId += 1;
    pending.set(nextId, resolve);
    socket.send(JSON.stringify({id: nextId, method, params}));
  });
  const run = async expression => {
    const reply = await cdp('Runtime.evaluate', {expression, awaitPromise: true, returnByValue: true});
    if (reply.result?.exceptionDetails) throw new Error(JSON.stringify(reply.result.exceptionDetails));
    return reply.result?.result?.value;
  };
  await cdp('Runtime.enable');
  await cdp('Page.navigate', {url});
  return {cdp, run, socket};
  };
  const noErrors = () => assert.deepEqual(errors, [], 'no script errors on the page');
  let {cdp, run, socket} = await open(`${base}/app/eef.dashboard/#chat`);
  // The tab icon the page names is served and is a picture the browser can draw.
  const iconLoads = () => run(`(async () => { const i = new Image(); i.src = document.querySelector('link[rel=icon]').href;
    try { await i.decode(); return i.naturalWidth > 0; } catch { return false; } })()`);
  await until(() => run(`document.querySelector('link[rel=icon]') !== null`), 'the page icon');
  assert(await iconLoads(), 'the coordinator dashboard icon loads');
  async function typeAndWait(selector, text, caret, calls = () => statusCalls) {
    await until(() => run(`Boolean(document.querySelector(${JSON.stringify(selector)}))`), selector);
    await run(`(() => { const f = document.querySelector(${JSON.stringify(selector)}); f.__probe = true; f.focus(); })()`);
    await cdp('Input.insertText', {text});
    await run(`document.activeElement.setSelectionRange(${caret}, ${caret})`);
    const start = calls();
    await until(() => calls() >= start + 5, '5 refreshes', 30_000);
    await sleep(400);
    return run(`(() => { const f = document.activeElement;
      return {probe: f.__probe === true, value: f.value, caret: f.selectionStart}; })()`);
  }
  // Chat: a message being written.
  const chat = await typeAndWait('#view .chat-form textarea:enabled', 'hello world', 5);
  assert.deepEqual(chat, {probe: true, value: 'hello world', caret: 5}, 'chat message survives refreshes');
  const click = async selector => { await until(() => run(`Boolean(document.querySelector(${JSON.stringify(selector)}))`), selector); await run(`document.querySelector(${JSON.stringify(selector)}).click()`); };
  const asked = (operation, check = () => true) => until(() => posts.some(([path, b]) => path === 'chat' && b.operation === operation && check(b)), `chat to be asked to ${operation}`);
  const shown = (text, where = '#shell') => until(() => run(`document.querySelector('${where}').textContent.includes(${JSON.stringify(text)})`), `"${text}"`);
  const fill = (selector, text) => run(`(() => { const f = document.querySelector('${selector}'); f.value = ${JSON.stringify(text)}; f.dispatchEvent(new Event('input', {bubbles: true})); f.dispatchEvent(new Event('change', {bubbles: true})); })()`);
  const shots = process.env.EEF_TEST_SHOTS;
  const shoot = async (name, width = 1400, height = 900) => {
    if (!shots) return;
    await cdp('Emulation.setDeviceMetricsOverride', {width, height, deviceScaleFactor: 1, mobile: false});
    await sleep(500);
    const shot = await cdp('Page.captureScreenshot', {format: 'png'});
    writeFileSync(join(shots, `${name}.png`), Buffer.from(shot.result.data, 'base64'));
  };
  // A direct message: what was said, a reply, a like and a deleted message.
  await click('.conv[data-id="pc:node-a"]');
  await shown('only for you', '.chat-log');
  await shown('Seen', '.chat-log');
  await click('[data-key="m3"] [data-do="reply"]');
  await fill('.chat-form textarea', 'hi Laptop');
  await run(`document.querySelector('.chat-form').requestSubmit()`);
  await asked('send', b => b.conversation === 'pc:node-a' && b.text === 'hi Laptop' && b.reply_to === 'm3' && /^[0-9a-f-]{36}$/.test(b.client_id));
  await shown('Waiting for Laptop', '.chat-log');
  assert.equal(await run(`document.querySelector('.chat-form textarea').value`), '', 'the box is empty after sending');
  await click('[data-key="m3"] [data-do="like"]');
  await until(() => run(`document.querySelector('[data-key="m3"] [data-do="like"]').getAttribute('aria-pressed') === 'true'`), 'the like');
  await run(`window.confirm = () => true`);
  await click('[data-key="m4"] [data-do="unsay"]');
  await until(() => run(`document.querySelector('[data-key="m4"] p').textContent === 'Message deleted'`), 'the message to be deleted');
  // Files: one to send with no text, and one from the other PC.
  await run(`(() => { const input = document.querySelector('.attach input'), data = new DataTransfer(); data.items.add(new File(['hello'], 'notes.txt')); input.files = data.files; input.dispatchEvent(new Event('change', {bubbles: true})); })()`);
  await shown('notes.txt', '.chat-form');
  await sleep(2300);
  await shown('notes.txt', '.chat-form');
  await run(`document.querySelector('.chat-form').requestSubmit()`);
  await asked('send', b => b.file === 'upload-hello' && b.file_name === 'notes.txt' && b.text === '');
  await shown('notes.txt', '.chat-log');
  await until(() => run(`!document.querySelector('.chat-form').textContent.includes('notes.txt')`), 'the file to leave the form');
  talk.messages.push(said('f1', 0, 'node-a', 'pc:node-a', 'the film', {file: {name: 'film night <b>.mp4', bytes: 12e6, state: 'offered'}})); revision += 1;
  await click('[data-key="f1"] [data-do="file-save"]');
  await asked('file_save', b => b.message === 'f1');
  await shown('4.0 MB of 12.0 MB', '.chat-log');
  await shoot('chat-direct');
  await click('[data-key="f1"] [data-do="file-cancel"]');
  await asked('file_cancel', b => b.message === 'f1');
  talk.problem = 'storage';
  await shown('cannot store messages', '.room');
  talk.problem = 'offline';
  await shown('is sent when it is back', '.room');
  assert.equal(await run(`document.querySelector('.chat-form textarea').disabled`), false, 'writing goes on while offline');
  talk.problem = null;
  // A changed key stops sending until the person accepts exactly the code shown.
  talk.key = 'key_changed'; revision += 1;
  await until(() => run(`document.querySelector('.chat-form textarea').disabled`), 'sending to stop');
  await shoot('chat-key-changed');
  await click('[data-do="accept-key"]');
  await asked('accept_key', b => b.node === 'node-a' && b.safety_code === code);
  await until(() => run(`!document.querySelector('.chat-form textarea').disabled`), 'sending to work again');
  // Rooms: a new one from a group, and the panel of one.
  await click('.people [data-do="open"][data-id="new"]');
  await shown('Make the room', '#panel');
  await click('.room-form [type=checkbox][data-id="node-a"]');
  await fill('.room-form [name=name]', 'Garden');
  await sleep(2300);
  assert.equal(await run(`document.querySelector('.room-form [name=name]').value + document.querySelector('.room-form [data-id="node-a"]').checked`), 'Gardentrue', 'a room being made survives refreshes');
  assert.equal(await run(`document.querySelector('.room-form [data-id="node-c"]').disabled`), true, 'a PC that cannot chat cannot be added');
  await shoot('chat-new-room');
  await run(`document.querySelector('.room-form').requestSubmit()`);
  await asked('room_create', b => b.name === 'Garden' && b.members.join() === 'node-a');
  await shown('Garden', '.room header');
  for (const [id, text] of [[film, 'only you can change who is in it'], ['pc:node-a', '12345 67890'], ['everyone', 'only as private as the network'], ['settings', 'Keep messages']]) {
    await run(`location.hash = '#chat/talk/${encodeURIComponent(id)}'`);
    await shown(text, '#panel');
    await shoot(`chat-panel-${id.split(':')[0]}`);
    noErrors();
  }
  await run(`location.hash = '#chat/talk/${encodeURIComponent(film)}'`);
  await click('#panel [data-do="room-member"][data-to="Kick"][data-id="node-a"]');
  await asked('room_set', b => b.conversation === film && b.members.join() === 'node-b');
  await run(`location.hash = '#chat/talk/settings'`);
  await shown('Keep messages', '#panel');
  await fill('#panel [name=notices]', 'direct');
  await asked('settings', b => b.changes.notices === 'direct');
  await click(`.conv[data-id="${film}"]`);
  await shown('eight tonight?', '.chat-log');
  await shoot('chat-room');
  await run(`document.querySelector('.msg [data-do=reply]').focus()`);
  await shoot('chat-room-hover');
  // PCs: a name being typed among data that changes on every refresh.
  await run(`location.hash = '#pcs'`);
  await until(() => run(`document.querySelector('#view')?.textContent.includes('Laptop')`), 'the PCs page');
  await run(`document.querySelector('#view').firstChild.__root = true`);
  await click('#view [data-key$="/node-a"] [data-do="rename"]');
  await until(() => run(`document.activeElement?.classList.contains('rename')`), 'the name field');
  await run(`document.activeElement.select()`);
  const before = await run(`document.querySelector('#view').textContent`);
  const nodes = await typeAndWait('#view input.rename', 'Upstairs', 2);
  assert.deepEqual(nodes, {probe: true, value: 'Upstairs', caret: 2}, 'a name being typed survives refreshes');
  assert(await run(`document.querySelector('#view').firstChild.__root === true`), 'the page was updated in place, not rebuilt');
  assert.notEqual(await run(`document.querySelector('#view').textContent`), before, 'data around the field still updates');
  await cdp('Input.dispatchKeyEvent', {type: 'keyDown', key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13, text: '\r'});
  await cdp('Input.dispatchKeyEvent', {type: 'keyUp', key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13});
  await until(() => run(`document.querySelector('#view').textContent.includes('Upstairs')`), 'the new name');
  assert.deepEqual(posts.filter(([path, b]) => path !== 'chat' || b.operation !== 'state').at(-1), ['/api/commands/node-names', {node_id: 'node-a', name: 'Upstairs'}]);
  // Emptied, it is called what it was called first.
  await click('#view [data-key$="/node-a"] [data-do="rename"]');
  await until(() => run(`document.activeElement?.classList.contains('rename')`), 'the name field again');
  await run(`document.activeElement.value = ''`);
  await cdp('Input.dispatchKeyEvent', {type: 'keyDown', key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13, text: '\r'});
  await cdp('Input.dispatchKeyEvent', {type: 'keyUp', key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13});
  await until(() => run(`document.querySelector('#view [data-key$="/node-a"]').textContent.includes('Laptop')`), 'its first name');
  assert.deepEqual(posts.filter(([path, b]) => path !== 'chat' || b.operation !== 'state').at(-1), ['/api/commands/node-names', {node_id: 'node-a'}]);
  // Asking is not doing: a PC that asks first has changed nothing yet.
  await run(`location.hash = '#pcs/node/node-a'`);
  await until(() => run(`Boolean(document.querySelector('#panel [data-do="busy"]'))`), 'the PC panel');
  await click('#panel [data-do="busy"]');
  await until(() => run(`[...document.querySelectorAll('.toast')].some(t => t.textContent.startsWith('Asked the person'))`), 'the page to say it only asked');
  // Adding a PC: a one-use invite, one cancelled, and the PC that joined.
  await run(`location.hash = '#pcs/add/pc'`);
  await shown('for Sam', '#panel');
  // The older code is there only where the coordinator still accepts it.
  const oldCode = () => run(`Boolean(document.querySelector('#panel [data-key="old"]'))`);
  await until(oldCode, 'the older code');
  signIn.legacy_this_pc_only = true;
  await run(`location.hash = '#pcs'`);
  await until(() => run(`!document.querySelector('#panel .invite-form')`), 'the panel to close');
  await run(`location.hash = '#pcs/add/pc'`);
  await shown('for Sam', '#panel');
  await until(async () => !await oldCode(), 'the older code to be gone');
  await fill('.invite-form [name=label]', 'for Kim');
  await fill('.invite-form [name=minutes]', '1440');
  await sleep(2300);
  await shoot('add-pc');
  await click('.invite-form [data-do="invite"]');
  await until(() => run(`document.querySelector('#panel textarea[readonly]')?.value === ${JSON.stringify(inviteCode)}`), 'the invite');
  assert.deepEqual(posts.filter(([path, b]) => path !== 'chat' || b.operation !== 'state').at(-1), ['/api/commands/invites', {schema_version: 1, expected_runtime_id: 'r', command: {operation: 'create', minutes: 1440, addresses: [], label: 'for Kim'}}]);
  await shown('24 h left', '#panel');
  await shoot('add-pc-invite');
  await click('#panel [data-do="cancel-invite"]');
  await until(() => run(`document.querySelector('.invite-form') !== null`), 'the form after cancelling');
  await click('#panel [data-do="mine"]');
  await until(() => run(`document.querySelector('#panel [data-do="mine"]') === null`), 'the PC to be marked');
  assert.deepEqual(posts.filter(([path, b]) => path !== 'chat' || b.operation !== 'state').at(-1)[1].command, {operation: 'trust', node: 'node-c', owned: true, borrowed: false});
  await run(`location.hash = '#pcs/node/node-c'`);
  await shown('This PC is', '#panel');
  await fill('#panel [data-on="trust"]', 'borrowed');
  await until(() => trustC === 'borrowed', 'the PC to be borrowed again');
  await shoot('pc-panel');
  await click('#panel [data-do="pair-again"]');
  await shown('Invite for Old PC', '#panel');
  assert.deepEqual(posts.filter(([path, b]) => path !== 'chat' || b.operation !== 'state').at(-1)[1].command, {operation: 'create', node: 'node-c', owned: false, rejoin: true, label: 'Old PC'});
  noErrors();
  await run(`location.hash = '#pcs'`);
  // Bars follow the data under the page's real security policy.
  const barWidth = () => run(`document.querySelector('#view [data-key$="/node-a"] .bar b').style.width`);
  const width = await barWidth();
  assert.notEqual(width, '', 'bars have a width');
  await until(async () => await barWidth() !== width, 'a bar to move');
  // Every page builds, in every official layout and theme.
  const menuPages = await run(`[...document.querySelectorAll('#nav a')].map(a => a.dataset.page)`);
  assert.deepEqual(menuPages.slice(0, 9), ['home', 'pcs', 'network', 'jobs', 'models', 'modules', 'chat', 'notices', 'settings']);
  // The Modules page lists what eef says it ships, and does not claim to
  // know about a module that no PC reports.
  await run(`location.hash = '#modules'`);
  await until(() => run(`document.querySelectorAll('#view .grid tbody tr').length === 2`), 'the modules eef ships');
  assert.deepEqual(await run(`[...document.querySelectorAll('#view .grid tbody tr')].map(r => r.querySelector('td').textContent)`), ['not on', 'not reported']);
  for (const page of [...menuPages.slice(0, 9), 'x/lights/main', 'pcs/node/node-a', 'pcs/add/pc', 'jobs/job/movie-night', 'modules/module/eef.connect']) {
    await run(`location.hash = '#${page}'`);
    await until(() => run(`document.querySelector('#view .page, #view iframe') !== null && !document.querySelector('#view').textContent.includes('reading…')`), `the ${page} page`);
    if (page.split('/')[0] !== 'x' && page.includes('/')) assert(await run(`!document.querySelector('#panel').hidden && document.querySelector('#panel').textContent.length > 20`), `the ${page} panel`);
    for (const [size, w] of [['', 1400], ['-phone', 390]]) await shoot(`${page.replaceAll('/', '-')}${size}`, w);
    noErrors();
  }
  assert.equal(await run(`(location.hash = '#x/lights/main', new Promise(r => setTimeout(() => r(document.querySelector('#view iframe').getAttribute('sandbox')), 300)))`), 'allow-scripts', 'a module page has no way into this one');
  await until(() => moduleCalls.length, 'the call a module page asked for');
  await sleep(300);
  assert(moduleCalls.every(([path, token]) => path === '/api/commands/module-status' && token === 'page-token'), 'a module page calls with its own token, and only this coordinator');
  await run(`location.hash = '#home'`);
  await click('#look');
  await until(() => run(`document.querySelectorAll('#panel .presets button').length >= 4`), 'the Look panel');
  assert.equal(await run(`document.documentElement.dataset.look + ' ' + document.documentElement.dataset.theme`), 'minimal plain', 'the default look');
  await cdp('Emulation.setEmulatedMedia', {features: [{name: 'prefers-color-scheme', value: 'dark'}]});
  await shoot('look-plain-in-the-dark');
  await cdp('Emulation.setEmulatedMedia', {features: []});
  for (const kind of ['themes', 'presets']) {
    const count = await run(`document.querySelectorAll('#panel .${kind} button').length`);
    for (let i = 0; i < count; i++) {
      await run(`document.querySelectorAll('#panel .${kind} button')[${i}].click()`);
      await sleep(150);
      const now = await run(`document.documentElement.dataset.look + '-' + document.documentElement.dataset.theme`);
      await shoot(`look-${now}`);
      noErrors();
    }
  }
  noErrors();
  socket.close();
  // This PC's eef node: every page builds, and a settings field being typed
  // in keeps its text and caret while the page around it refreshes.
  ({cdp, run, socket} = await open(`${nodeBase}/chat`));
  await cdp('Emulation.setDeviceMetricsOverride', {width: 1400, height: 900, deviceScaleFactor: 1, mobile: false});
  try { await until(() => run(`document.querySelector('#view .chat-log')?.textContent.includes('hi all') === true`), 'the eef node chat page'); }
  finally { noErrors(); }
  assert(await iconLoads(), 'the eef node page icon loads');
  assert.equal(await run('location.pathname + location.hash'), '/#chat', '/chat opens the chat page');
  const pages = await run(`[...document.querySelectorAll('#nav a')].map(a => a.dataset.page)`);
  assert.deepEqual(pages, ['pc', 'chat', 'models', 'modules', 'jobs', 'permissions', 'requests', 'network', 'settings', 'advanced']);
  // The log is there only once a role opens it, and older lines stay.
  await run(`location.hash = '#log'`);
  await until(() => run(`document.querySelector('#view').textContent.includes('No role of this node opens the log')`), 'the closed log');
  logOpen = true;
  await until(() => run(`document.querySelector('#view').textContent.includes('Lamp 9 connected.')`), 'the open log');
  logLines.splice(0, 3, {seq: 6, at_ms: Date.now() - 600000, kind: 'nodes', text: 'Lamp 6 connected.'});
  await run(`[...document.querySelectorAll('#view button')].find(b => b.textContent.toLowerCase() === 'show older').click()`);
  await until(() => run(`document.querySelector('#view').textContent.includes('Lamp 6 connected.') && document.querySelector('#view').textContent.includes('Lamp 9 connected.')`), 'older lines under the others');
  await run(`location.hash = '#pc'`);
  await until(() => run(`document.querySelector('#nav a[data-page=log]') !== null`), 'the log in the menu');
  for (const page of pages) {
    await run(`location.hash = '#${page}'`);
    await until(() => run(`document.querySelector('#view .page') !== null && !document.querySelector('#view').textContent.includes('reading…')`), `the ${page} page`);
    // EEF_TEST_SHOTS=<folder> saves a picture of each page for a person to look at.
    if (process.env.EEF_TEST_SHOTS) {
      await cdp('Emulation.setDeviceMetricsOverride', {width: 1400, height: 1000, deviceScaleFactor: 1, mobile: false});
      await sleep(700);
      const shot = await cdp('Page.captureScreenshot', {format: 'png'});
      writeFileSync(join(process.env.EEF_TEST_SHOTS, `node-${page}.png`), Buffer.from(shot.result.data, 'base64'));
    }
    assert.equal(await run(`document.querySelector('#page-title').textContent`), (await run(`document.querySelector('#nav a[data-page="${page}"] span').textContent`)));
  }
  // What is set up by hand is tucked away, and stays open while it is used.
  await run(`location.hash = '#network'`);
  const byHand = `document.querySelector('[data-key="by-hand"]')`;
  await until(() => run(`Boolean(${byHand})`), 'the part to set up by hand');
  assert.equal(await run(`${byHand}.open`), false);
  await run(`${byHand}.querySelector('summary').click()`);
  const addresses = await run(`${byHand}.querySelectorAll('.trow').length`);
  await run(`[...${byHand}.querySelectorAll('button')].find(b => b.textContent === 'add an address').click()`);
  await until(() => run(`${byHand}.querySelectorAll('.trow').length === ${addresses + 1}`), 'the new address');
  assert.equal(await run(`${byHand}.open`), true, 'its own button does not close it');
  await run(`[...document.querySelectorAll('#node-save button')].find(b => /discard/i.test(b.textContent)).click()`);
  // A module has one button for on and off, and red text to uninstall it.
  nodeModules.push({id: 'someone.clock', description: 'A clock', installed: true, enabled: true, removable: true, level: 'sandboxed', needs_full_access: false});
  await run(`location.hash = '#modules'`);
  await run(`[...document.querySelectorAll('#view button')].find(b => b.textContent === 'check again')?.click()`);
  const row = `document.querySelector('[data-key="someone.clock"]')`, buttons = `[...${row}.querySelectorAll('button')]`;
  await until(() => run(`Boolean(${row})`), 'the clock module');
  const onOff = `${row}.querySelector('.onoff')`, uninstall = `${row}.querySelector('.remove')`;
  assert.deepEqual(await run(`${buttons}.map(b => b.textContent).sort()`), ['on', 'uninstall']);
  assert(await run(`getComputedStyle(${uninstall}).color !== getComputedStyle(${onOff}).color`), 'uninstall is red');
  // The row is short; what is inside shows when it is chosen, and stays open.
  assert.equal(await run(`${uninstall}.checkVisibility()`), false, 'closed at first');
  assert(await run(`${row}.compareDocumentPosition(document.querySelector('[data-key="eef.python"]')) & Node.DOCUMENT_POSITION_FOLLOWING`), 'one’s own modules come first');
  await run(`${row}.querySelector('summary').click()`);
  assert.equal(await run(`${uninstall}.checkVisibility()`), true, 'open when chosen');
  assert(!await run(`document.querySelector('[data-key="eef.python"]').textContent.includes('uninstall')`), 'what came with eefn stays');
  if (process.env.EEF_TEST_SHOTS) writeFileSync(join(process.env.EEF_TEST_SHOTS, 'node-module-row.png'), Buffer.from((await cdp('Page.captureScreenshot', {format: 'png'})).result.data, 'base64'));
  await run(`${onOff}.click()`);
  await until(() => run(`${onOff}.textContent === 'off' && ${onOff}.getAttribute('aria-pressed') === 'false'`), 'the module to be off');
  assert.equal(await run(`${row}.querySelector('details').open`), true, 'a change does not close it');
  posts.length = 0;
  await run(`window.confirm = () => false`);
  await run(`${uninstall}.click()`);
  await sleep(300);
  assert(!posts.some(([, body]) => body?.uninstall), 'nothing is uninstalled without a yes');
  await run(`window.confirm = () => true`);
  await run(`${uninstall}.click()`);
  await until(() => run(`${row} === null`), 'the module to be gone');
  assert.deepEqual(posts.filter(([, body]) => body?.uninstall).map(([, body]) => body), [{uninstall: {id: 'someone.clock'}}]);
  // Asking the network goes to the coordinator only, never to the chat.
  await run(`location.hash = '#pc'`);
  await until(() => run(`Boolean(document.querySelector('.ask-form textarea'))`), 'the ask box');
  posts.length = 0;
  await run(`(() => { const f = document.querySelector('.ask-form textarea'); f.focus(); f.value = 'my private question'; f.dispatchEvent(new Event('input', {bubbles: true})); f.form.requestSubmit(); })()`);
  await until(() => posts.some(([path]) => path === '/api/chat'), 'the question to be sent');
  await sleep(500);
  assert.deepEqual(posts.filter(([, body]) => JSON.stringify(body).includes('my private question')), [['/api/chat', {message: 'my private question'}]]);
  // Bypass: last on this PC's own settings page, asked once when turned on.
  await run(`location.hash = '#settings'`);
  await until(() => run(`document.querySelector('#view .page')?.lastElementChild.textContent.includes('Bypass everything') === true`), 'the bypass switch, last');
  // Dev mode sits just above it, says what stays, and marks a test build.
  assert(await run(`(t => t.includes('Take test versions') && t.includes('Your update setting stays'))(document.querySelector('#view .page').lastElementChild.previousElementSibling.textContent)`), 'dev mode is just above the bypass');
  await run(`document.querySelector('#view .page').lastElementChild.previousElementSibling.querySelector('input').click()`);
  await until(() => dev.enabled, 'dev mode to be on');
  await until(() => run(`document.querySelector('#view').textContent.includes('No key yet.')`), 'the note about the key');
  await run(`[...document.querySelectorAll('#view button')].find(b => b.textContent.toLowerCase() === 'check for updates').click()`);
  await until(() => run(`document.querySelector('#view').textContent.includes('0.5.1 (test build) is available.')`), 'the offer to be marked');
  feedError = 'This eef has no key for test builds yet.';
  await run(`[...document.querySelectorAll('#view button')].find(b => b.textContent.toLowerCase() === 'check for updates').click()`);
  await until(() => run(`document.querySelector('#view').textContent.includes('This eef has no key for test builds yet.')`), 'the reason a check failed, on the page');
  feedError = '';
  await run(`window.confirm = () => false`);
  posts.length = 0;
  await run(`document.querySelector('#view .page').lastElementChild.querySelector('input').click()`);
  await sleep(300);
  assert(!posts.some(([path]) => path.endsWith('/bypass')), 'nothing is sent when the question is declined');
  assert.equal(await run(`document.querySelector('#view .page').lastElementChild.querySelector('input').checked`), false);
  await run(`window.confirm = () => true`);
  await run(`document.querySelector('#view .page').lastElementChild.querySelector('input').click()`);
  await until(() => bypass.enabled, 'bypass to be on');
  await until(() => run(`document.querySelector('#view .page').textContent.includes('asks and checks nothing on this node')`), 'the note');
  if (process.env.EEF_TEST_SHOTS) {
    await run(`document.querySelector('#view .page').lastElementChild.scrollIntoView()`);
    const shot = await cdp('Page.captureScreenshot', {format: 'png'});
    writeFileSync(join(process.env.EEF_TEST_SHOTS, 'node-bypass.png'), Buffer.from(shot.result.data, 'base64'));
  }
  await run(`location.hash = '#network'`);
  await until(() => run(`document.querySelector('#view').textContent.includes('bypass is on')`), 'the note on another page');
  await run(`[...document.querySelectorAll('#view button')].find(b => b.textContent === 'turn it off').click()`);
  await until(() => !bypass.enabled, 'bypass to be off');
  await until(() => run(`!document.querySelector('#view').textContent.includes('bypass is on')`), 'the note to go');
  // Full access: the warning as it is, and nothing until the name is typed.
  await run(`location.hash = '#modules'`);
  await until(() => run(`document.querySelectorAll('#view .mod').length === 3 && document.querySelector('[data-key="someone.weather"]') !== null`), 'the modules of this PC');
  const press = text => run(`[...document.querySelectorAll('dialog button, #view button')].find(b => b.textContent.toLowerCase().startsWith(${JSON.stringify(text)})).click()`);
  const askedAccess = () => until(() => run(`document.querySelector('dialog.access')?.open === true`), 'the question');
  const picture = async name => { if (process.env.EEF_TEST_SHOTS) writeFileSync(join(process.env.EEF_TEST_SHOTS, `${name}.png`), Buffer.from((await cdp('Page.captureScreenshot', {format: 'png'})).result.data, 'base64')); };
  await picture('node-modules-levels');
  const typeName = text => run(`(() => { const f = document.querySelector('dialog input'); f.value = ${JSON.stringify(text)}; f.dispatchEvent(new Event('input', {bubbles: true})); return document.querySelector('dialog .btn.main').disabled; })()`);
  await run(`location.hash = '#pc'`);
  await until(() => run(`document.querySelector('#view').textContent.includes('Python 3.12.1')`), 'the newer version on the first page');
  await picture('node-home-newer');
  await run(`location.hash = '#modules'`);
  await until(() => run(`document.querySelectorAll('#view .mod').length === 3`), 'the modules again');
  // A newer version of a part of eef, and a module that needs another first.
  await press('update (12');
  await until(() => run(`!document.querySelector('#view').textContent.includes('update (')`), 'the update');
  assert.equal(nodeModules[0].version, '3.12.1');
  const flipLights = () => run(`document.querySelector('[data-key="someone.lights"] .onoff').click()`);
  await flipLights();
  await until(() => run(`document.querySelector('[data-key="someone.lights"] .onoff').textContent === 'off'`), 'it to be off');
  await run(`window.confirm = text => { window.asked = text; return false; }`);
  await flipLights();
  assert.match(await run(`window.asked`), /needs weather \(3(\.0)? MB\)/);
  assert(!nodeModules[1].enabled, 'it stays off after a no');
  nodeModules[1].requires = [];
  await run(`delete window.confirm`);
  await press('get (');
  await askedAccess();
  assert.equal(await run(`document.querySelector('dialog .danger').textContent`), warning);
  assert.notEqual(await run(`getComputedStyle(document.querySelector('dialog .danger')).color`), await run(`getComputedStyle(document.querySelector('dialog h2')).color`), 'the warning is red');
  assert.equal(await typeName('someone'), true, 'a wrong name does not go on');
  await picture('node-full-access');
  await press('cancel');
  await sleep(300);
  assert(!nodeModules.some(m => m.id === 'someone.weather'), 'nothing is installed after Cancel');
  await press('get (');
  await askedAccess();
  assert.equal(await typeName('someone.weather'), false);
  await press('give it full access');
  await until(() => nodeModules.some(m => m.id === 'someone.weather'), 'the module to be installed');
  await press('answer');
  await askedAccess();
  await typeName('someone.backup');
  await press('give it full access');
  await until(() => run(`!document.querySelector('#view').textContent.includes('waits for your answer')`), 'the answer to count');
  // The button that takes its place must ask, not run the old button's action.
  await press('take full access away');
  await until(() => run(`document.querySelector('#view').textContent.includes('waits for your answer')`), 'full access to be taken away');
  await press('answer');
  await askedAccess();
  await press('cancel');
  // What modules remember: saved with its name and day, the key only when asked.
  memories = [{module: 'someone.memory', saved_ms: null, bytes: 2_400_000}];
  await run(`location.hash = '#pc'`);
  await sleep(300);
  await run(`location.hash = '#modules'`);
  await until(() => run(`document.querySelector('#view').textContent.includes('Never saved')`), 'what modules remember');
  assert(await run(`document.querySelector('#view').textContent.includes('2.4 MB. It is only on this PC')`), 'its size, and that one copy is a risk');
  assert(!await run(`document.querySelector('#view').textContent.includes('ABCD-')`), 'the key is not shown by itself');
  await press('show the recovery key');
  await until(() => run(`document.querySelector('#view').textContent.includes('ABCD-EFGH')`), 'the recovery key');
  await run(`document.querySelector('#view .mono').scrollIntoView({block: 'center'})`);
  await picture('node-memory');
  await press('save a copy');
  await until(() => run(`document.querySelector('#view').textContent.includes('Last saved')`), 'when it was saved');
  assert(await run(`document.querySelector('#view').textContent.includes(${JSON.stringify(`Another copy is on ${names['node-b']}`)})`), 'by its name');
  assert(await run(`(t => t.includes('Another copy is on') && !t.includes('only on this PC'))(document.querySelector('#view').textContent)`), 'where else it is');
  assert.match(memoryCalls.find(call => call.save).save.file, /^D:\\someone\.memory-\d{4}-\d\d-\d\d\.eef$/);
  await run(`(() => { const f = document.querySelector('#view input[placeholder^="only when it was saved"]'); f.value = ' ABCD '; f.dispatchEvent(new Event('input', {bubbles: true})); })()`);
  await press('put a saved file back');
  await until(() => memoryCalls.some(call => call.restore), 'the file to be put back');
  assert.deepEqual(memoryCalls.at(-1), {restore: {file: 'D:\\old.eef', key: 'ABCD'}});
  // A model lent to another node, and another node's asked.
  lending = {lends_to: [], asks: null, pictures: false};
  await run(`location.hash = '#models'`);
  await until(() => run(`document.querySelector('#view').textContent.includes('lend your model')`), 'who may ask the model');
  await press('invite a friend');
  await until(() => run(`document.querySelector('#view textarea[readonly]')?.value === ${JSON.stringify(inviteCode)}`), 'the invite for a friend');
  assert(await run(`document.querySelector('[data-key="device-attic"]').textContent.includes('Attic PC')`), 'a node that has no chat, by its name');
  // The network's roles decide only where the person says so, each way apart.
  const tick = text => run(`[...document.querySelectorAll('#view label.tick')].find(l => l.textContent.includes(${JSON.stringify(text)})).querySelector('input').click()`);
  const ticked = () => run(`[...document.querySelectorAll('#view label.tick')].filter(l => l.textContent.includes('role')).map(l => l.querySelector('input').checked).join()`);
  assert.equal(await ticked(), 'false,false');
  await tick('Let the roles of the network');
  await until(() => lending.lends_by_role === true, 'roles to count for lending');
  assert.equal(lending.asks_by_role, undefined);
  await until(async () => await ticked() === 'true,false', 'the tick to show it');
  await tick('my role allows it');
  await until(() => lending.asks_by_role === true, 'roles to count for asking');
  await tick('Let it see pictures');
  await until(() => lending.pictures === true, 'pictures to go to the other node');
  await tick('Let the roles of the network');
  await until(() => lending.lends_by_role === false, 'roles not to count for lending');
  await press('let it ask');
  await until(() => lending.lends_to.length === 1, 'the node to be let in');
  await until(() => run(`document.querySelector('#view').textContent.includes('may ask')`), 'that it may ask');
  await run(`window.confirm = text => { window.asked = text; return true; }`);
  await press('ask this one');
  await until(() => lending.asks, 'the other model to be chosen');
  assert(await run(`window.asked.includes('can be read there')`), 'who can read it is said first');
  await run(`[...document.querySelectorAll('#view button')].find(b => b.textContent === 'take it back').scrollIntoView({block: 'center'})`);
  await picture('node-lending');
  await press('take it back');
  await until(() => lending.lends_to.length === 0, 'the node to be shut out');
  await press('stop asking it');
  await until(() => lending.asks === null, 'the other model not to be asked');
  // A permission counts at once: nothing is left to save.
  await run(`location.hash = '#permissions'`);
  const flip = name => run(`[...document.querySelectorAll('#view .switch')].find(s => s.querySelector('b').textContent.toLowerCase() === '${name}').querySelector('input').click()`);
  await until(() => run(`document.querySelectorAll('#view .switch').length === 14`), 'the permission switches');
  await flip('camera');
  await until(() => nodeConfig.permissions.media?.camera === true, 'the camera to be allowed');
  await until(() => run(`document.querySelector('#toasts').textContent.includes('Allowed now.')`), 'that it counts');
  assert(!await run(`Boolean(document.querySelector('#node-save:not([hidden])'))`), 'nothing to save');
  await flip('speakers');
  await until(() => run(`document.querySelector('#toasts').textContent.includes('not in this test')`), 'why it was refused');
  assert(!await run(`[...document.querySelectorAll('#view .switch')].find(s => s.querySelector('b').textContent.toLowerCase() === 'speakers').querySelector('input').checked`), 'a refused switch goes back');
  // Which camera and microphone: the missing one is shown as such, never swapped.
  const devRow = kind => `document.querySelector('#view [data-key="${kind}"]')`;
  await until(() => run(`${devRow('camera')}?.querySelector('select')?.selectedOptions[0].textContent === 'Doorbell (not connected)'`), 'the chosen camera that is not there');
  const pick = name => run(`(() => { const s = ${devRow('camera')}.querySelector('select'); s.value = '${name}'; s.dispatchEvent(new Event('change', {bubbles: true})); })()`);
  await pick('Phone');
  await run(`${devRow('microphone')}.querySelector('button').click()`);
  await until(() => chosen.camera === 'Phone', 'the phone to be chosen');
  await until(() => run(`${devRow('microphone')}?.textContent.includes('40 of 100')`), 'how loud it was');
  await pick('Desk');
  await until(() => run(`${devRow('camera')}?.textContent.includes('not connected') === false && ${devRow('camera')}.querySelector('select').value === 'Desk'`), 'the desk camera to be chosen');
  assert(await run(`${devRow('microphone')}.textContent.includes('40 of 100')`), 'choosing a camera keeps what the test showed');
  // Settings in a link: joining is ticked, the rest is the person's choice.
  const joins = () => posts.filter(([path]) => path === '/api/commands/connection/join');
  await run(`location.hash = '#settings?name=From+a+link&start=on&camera=on&invite=${inviteCode}'`);
  await until(() => run(`document.querySelector('#view').textContent.toLowerCase().includes('settings from a link')`), 'the settings of the link');
  assert.deepEqual(await run(`[...document.querySelectorAll('#view .box.wide input[type=checkbox]')].slice(0, 3).map(t => t.checked)`), [true, false, false]);
  assert(await run(`document.querySelector('#view').textContent.includes('they stay as they are: camera.')`), 'what a link cannot set');
  assert.equal(joins().length, 0, 'nothing happens by itself');
  await press('apply');
  await until(() => joins().length === 1, 'to join');
  assert.equal(joins()[0][1].code, inviteCode.replace(/=+$/, ''));
  assert.notEqual(nodeConfig.name, 'From a link', 'what was not ticked stays');
  await until(() => run(`location.hash === '#settings'`), 'the invite to leave the address');
  // A new PC: the first page asks for the invite, then what a module wants, and opens its page.
  showing(talkPage(['you', 'hi'], ['Pal', 'Hello.']));
  nodePaused = true;
  await run(`location.hash = '#pc'`);
  await until(() => run(`Boolean(document.querySelector('#view textarea[placeholder="invite"]'))`), 'the invite box on the first page');
  // eefn adds it only now: the page notices by itself.
  nodeModules.push({id: 'someone.pal', description: 'Someone to talk to', installed: true, enabled: true, level: 'sandboxed', needs_full_access: false, permissions: ['models', 'notices'], permitted: []});
  await until(() => run(`document.querySelector('#view').textContent.includes('Pal would like to think with the AI model')`), 'what the module asks');
  await run(`$('view').scrollTop = 0`).catch(() => {});
  await picture('node-first-steps');
  await press('allow');
  await until(() => nodeModules.at(-1).permitted.length === 1, 'the yes to be kept');
  await until(() => run(`!document.querySelector('#view').textContent.includes('Pal would like to think with the AI model')`), 'the answered one to go');
  await press('not now');
  await until(() => run(`!document.querySelector('#view').textContent.includes('would like to')`), 'the rest to go');
  assert.deepEqual(nodeModules.at(-1).permitted, ['models'], 'not now is not a yes');
  nodePaused = false;
  await run(`[...document.querySelectorAll('nav a')].find(a => a.textContent === 'Pal').click()`);
  await until(() => run(`document.querySelector('.show-log')?.textContent.includes('Hello.')`), 'its page');
  await until(() => showWaits.length > 0, 'the page to wait for news');
  await run(`(() => { const t = document.querySelector('.show-form textarea'); t.focus(); t.value = 'half a'; t.dispatchEvent(new Event('input', {bubbles: true})); })()`);
  showing(talkPage(['you', 'hi'], ['Pal', 'Hello.'], ['Pal', 'Still there?']));
  await until(() => run(`document.querySelector('.show-log').textContent.includes('Still there?')`), 'news to show by itself');
  assert.equal(await run(`document.querySelector('.show-form textarea').value`), 'half a', 'what is being written stays');
  await picture('node-show');
  await run(`document.querySelector('.show-form').requestSubmit()`);
  await until(() => posts.some(([path, b]) => path === '/api/commands/module-views' && b.operation === 'do' && b.name === 'say' && b.value === 'half a'), 'what was written to be sent');
  await until(() => run(`document.querySelector('.show-form textarea').value === ''`), 'the field to be empty');
  await press('forget');
  await until(() => posts.some(([, b]) => b.operation === 'do' && b.name === 'forget' && b.value === 'a'), 'the button to be told');
  // Joining a network with an invite.
  await run(`location.hash = '#network'`);
  await until(() => run(`Boolean(document.querySelector('#view textarea[placeholder="invite"]'))`), 'the invite box');
  // A button that gets another label must also get that label's action.
  for (const [label, next, paused] of [['stop connection', 'resume', true], ['resume', 'stop connection', false]]) {
    await run(`[...document.querySelectorAll('#view button')].find(b => b.textContent === '${label}').click()`);
    await until(() => run(`[...document.querySelectorAll('#view button')].some(b => b.textContent === '${next}')`), `the button to say ${next}`);
    assert.equal(nodePaused, paused, `${label} does what it says`);
  }
  await run(`(() => { const t = document.querySelector('#view textarea[placeholder="invite"]'); t.value = ${JSON.stringify(inviteCode)}; [...document.querySelectorAll('#view button')].find(b => b.textContent === 'join').click(); })()`);
  await until(() => posts.some(([path]) => path === '/api/commands/connection/join'), 'the PC to join');
  assert.deepEqual(posts.find(([path]) => path === '/api/commands/connection/join')[1], {schema_version: 1, expected_node_id: 'n1', code: inviteCode, replace: false});
  // One from a friend also offers a model; what that means is said first.
  await until(() => run(`[...document.querySelectorAll('#view button')].some(b => b.textContent === 'join' && !b.disabled) && document.querySelector('#view textarea[placeholder="invite"]').value === ''`), 'the first invite to be done');
  const friendly = btoa(JSON.stringify({schema_version: 3, invite_id: 'i-2', secret: 's', model_from: 'node-b'}));
  await run(`window.confirm = text => { window.asked = text; return true; }`);
  await run(`(() => { const t = document.querySelector('#view textarea[placeholder="invite"]'); t.value = ${JSON.stringify(friendly)}; [...document.querySelectorAll('#view button')].find(b => b.textContent === 'join').click(); })()`);
  await until(() => posts.some(([path, b]) => path === '/api/commands/connection/join' && b.ask_model === true), 'the PC to join and ask the model');
  assert(await run(`window.asked.includes('read there')`), 'who can read it is said before joining');
  await run(`location.hash = '#settings'`);
  await until(() => run(`Boolean(document.querySelector('#view input[maxlength="100"]'))`), 'the settings page');
  await run(`document.querySelector('#view input[maxlength="100"]').select()`);
  const typed = await typeAndWait('#view input[maxlength="100"]', 'Laptop upstairs', 6, () => nodeCalls);
  assert.deepEqual(typed, {probe: true, value: 'Laptop upstairs', caret: 6}, 'eef node settings field survives refreshes');
  assert.equal(await run(`!document.getElementById('node-save').hidden`), true, 'unsaved changes are shown');
  assert(await run(`document.querySelector('#role').textContent.includes('connected')`));
  onBackup = true;
  await until(() => run(`document.querySelector('#role').textContent.includes('connected to the backup')`), 'the backup coordinator to be named');
  onBackup = false;
  noErrors();
  socket.close();
  // The newer dashboard: data use and speed on its Network page.
  ({cdp, run, socket} = await open(`http://127.0.0.1:${benchServer.address().port}/app/eef.workbench/#network`));
  const says = text => until(() => run(`Boolean(document.body?.textContent.includes(${JSON.stringify(text)}))`), `"${text}"`);
  for (const text of ['2 Mbit/s', '3.0 MB', '1.2 GB', 'eve and AI models', 'Radmin VPN', '160 Mbit/s', '5.5 Mbit/s', ', by iroh']) await says(text);
  await until(() => run(`(() => { const i = document.getElementById('intro'); return !i || i.hidden || !i.getClientRects().length || getComputedStyle(i).visibility === 'hidden' || getComputedStyle(i).opacity === '0'; })()`), 'the start animation to end', 30_000);
  await run(`document.querySelector('[data-do="speed"][data-id="node-a"]').scrollIntoView({block: 'center'})`);
  await cdp('Emulation.setDeviceMetricsOverride', {width: 1400, height: 1000, deviceScaleFactor: 1, mobile: false});
  await picture('bench-network');
  await cdp('Emulation.setDeviceMetricsOverride', {width: 390, height: 844, deviceScaleFactor: 1, mobile: true});
  await sleep(300);
  await run(`document.querySelector('[data-do="speed"][data-id="node-a"]').scrollIntoView({block: 'center'})`);
  await picture('bench-network-phone');
  assert.equal(await run(`Boolean(document.querySelector('[data-do="speed"][data-id="node-c"]'))`), false, 'no test for an offline node');
  await run(`document.querySelector('[data-do="speed"][data-id="node-a"]').click()`);
  await until(() => posts.some(([path, b]) => path === '/api/diagnostics/speed' && b.node_id === 'node-a'), 'the speed test to start');
  await says('17 Mbit/s to it, 12 Mbit/s from it, ping 12 ms.');
  await until(() => run(`document.querySelector('[data-do="speed"][data-id="node-a"]').textContent === 'Test speed'`), 'the button to be ready again');
  await run(`location.hash = '#home'`);
  await says('The firewall on Desk blocks eef');
  await run(`document.querySelector('[data-key="firewall"] summary').click()`);
  await picture('bench-home');
  // Handing the network over: asked here, then taken on the other PC.
  await run(`window.confirm = text => { window.askedFor = text; return true; }; location.hash = '#settings/general'`);
  await until(() => run(`Boolean(document.querySelector('[data-do="handover"][data-id="node-a"]'))`), 'the transfer button');
  await picture('bench-transfer');
  await run(`document.querySelector('[data-do="handover"]').click()`);
  await says('Say yes there now');
  assert(await run(`window.askedFor.includes('do not. Nodes')`), 'it says what does not move');
  assert(posts.some(([path, b]) => path === '/api/coordinator/handover' && b.to === 'node-a'));
  await run(`document.querySelector('[data-do="handover"]:not([data-id])').click()`);
  await until(() => run(`Boolean(document.querySelector('[data-do="handover"][data-id="node-a"]'))`), 'the offer to end');
  offered = {main: 'Desk', until_ms: Date.now() + 9e5};
  await run(`location.hash = '#home'`);
  await sleep(300);
  await run(`location.hash = '#settings/general'`);
  await says('Desk wants to hand this network over');
  await picture('bench-take');
  await run(`document.querySelector('[data-do="take"]').click()`);
  await until(() => posts.some(([path, b]) => path === '/api/coordinator/handover' && b.accept === true), 'the yes to be sent');
  offered = null;
  await run(`location.hash = '#nodes/node-c'`);
  await says('Offline. Last heard 2 h ago, with:');
  await says('12%');
  await run(`location.hash = '#nodes'`);
  await says('Last heard 2 h ago, with');
  await picture('bench-nodes');
  await run(`location.hash = '#nodes/node-a'`);
  await says('Data use this month');
  await cdp('Emulation.setDeviceMetricsOverride', {width: 1400, height: 1700, deviceScaleFactor: 1, mobile: false});
  await picture('bench-node');
  noErrors();
  socket.close();
  console.log(`Dashboard refresh passed: focus, text and caret kept over ${statusCalls} coordinator and ${nodeCalls} eef node refreshes; all eef node pages build`);
} finally {
  chrome.kill();
  server.close();
  nodeServer.close();
  benchServer.close();
  await sleep(300);
  try { rmSync(profile, {recursive: true, force: true}); } catch { /* Chrome may still hold files */ }
}
