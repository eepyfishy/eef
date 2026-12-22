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
const names = {'node-a': 'Laptop', 'node-b': 'Desk', 'node-c': 'Old PC'};
const device = (id, connected, cpu, ram) => ({node_id: id, name: names[id], connected, last_seen_ms: Date.now() - (connected ? 0 : 9e6), capabilities: ['system.info', 'notify.show'],
  telemetry: connected ? {cpu, ram_total_bytes: ram * GB, ram_used_bytes: ram * GB * 0.6, disk_free_gb: 32} : null});
const part = (part_id, placed_on, state, from, to, depends_on = []) => ({part_id, node_id: placed_on, placed_on, status: state, depends_on, capability: 'http.request',
  attempts: from ? 1 : 0, windows: 0, moves: 0, timeline: {windows: [], moves: [], attempts: from ? [{node_id: placed_on, started_ms: T0 - from * 1000, finished_ms: to === null ? null : T0 - to * 1000, outcome: to === null ? null : 'succeeded'}] : []}});
function status() {
  statusCalls += 1;
  return {version: '0.5.0-test', coordinator: {id: 'coordinator', pc: 'Desk', state: 'active', connected_nodes: 2}, world: {uptime: 7200,
    devices: [device('node-a', true, 0.2 + statusCalls % 10 / 100, 8 + statusCalls), device('node-b', true, 0.6, 32), device('node-c', false)], active_tasks: []},
    models: [{node_id: 'node-b', model_id: 'gemma4:latest', backend: 'llamacpp', status: 'loaded'}, {node_id: 'node-a', model_id: 'gemma4:latest', backend: 'ollama', status: 'unloaded'}]};
}
const groups = {network: {}, groups: [{id: 'games', name: 'Games', members: ['node-b'], preset: {}}], nodes: {}, apply_on_connect: false};
const api = {
  '/api/status': status,
  '/api/commands/nodes': () => ({schema_version: 1, nodes: [
    {node_id: 'node-a', trust: 'owner_controlled', busy: true, busy_reasons: ['gpu_in_use'], link: {grade: 'good', rtt_ms: 12, jitter_ms: 2, loss_percent: 0}},
    {node_id: 'node-b', trust: 'owner_controlled', busy: false, link: {grade: 'good', rtt_ms: 1, jitter_ms: 0, loss_percent: 0}}]}),
  '/api/commands/graphs': () => ({runtime_id: 'r', report_type: 'coordinator_job_graphs', graphs: [
    {graph_id: 'movie-night', status: 'running', created_ms: T0 - 600e3, approved_ms: T0 - 590e3, updated_ms: T0 - 5e3, parts: [
      part('split', 'node-b', 'succeeded', 580, 420), part('left', 'node-a', 'running', 410, null, ['split']), part('right', 'node-b', 'running', 400, null, ['split']), part('join', 'node-b', 'waiting', 0, 0, ['left', 'right'])]},
    {graph_id: 'photo-sort', status: 'succeeded', created_ms: T0 - 900e3, approved_ms: T0 - 890e3, updated_ms: T0 - 500e3, parts: [part('sort', 'node-a', 'succeeded', 880, 500)]},
    {graph_id: 'backup-docs', status: 'proposed', created_ms: T0 - 60e3, updated_ms: T0 - 60e3, parts: [part('copy', 'node-a', 'waiting', 0, 0)]}]}),
  '/api/commands/ui': () => ({active: 'eef.dashboard', dashboards: [{id: 'eef.dashboard', version: '0.5.0'}, {id: 'someone.dark', version: '1.0.0', description: 'A dark one'}, {id: 'lights', version: '1.0.0'}], pages: [{module_id: 'lights', id: 'main', title: 'Lights', path: 'index.html'}], blocks: [{module_id: 'lights', id: 'now', title: 'Lights now', path: 'now.html'}]}),
  '/api/events': after => ({events: after ? [] : [{topic: 'node.local_activity', timestamp_ms: T0 - 200e3, data: {node_id: 'node-a', busy: true, reasons: ['gpu_in_use']}}], latest_seq: 1, next_after: 1}),
  '/api/node-chat': () => ({coordinator: 'coordinator', messages: [
    {id: '1', at_ms: T0 - 50e3, from_node: 'node-b', from_name: 'Desk', text: 'hi'}, {id: '2', at_ms: T0 - 40e3, from_node: 'node-a', from_name: 'Laptop', text: 'hello everyone'},
    {id: '3', at_ms: T0 - 30e3, from_node: 'node-a', from_name: 'Laptop', to: 'node-b', text: 'only for you'}, {id: '4', at_ms: T0 - 20e3, from_node: 'node-a', from_name: 'Laptop', to: 'node-c', text: 'not yours'}]}),
  '/api/commands/module-status': () => ({running: true, version: '0.5.0-test', eef_nodes: 3, eef_nodes_online: 2, time_ms: Date.now()}),
  '/api/commands/node-groups': () => ({schema_version: 1, groups, nodes: []}),
  '/api/commands/node-ratings': () => ({schema_version: 1, nodes: [{node_id: 'node-b', tier: 'high', score: 74, auto_score: 74, source: 'eef', reasons: {gpu: ['vram_mb:6144'], memory: ['ram_mb:32768'], compute: []}, missing: []},
    {node_id: 'node-a', tier: 'low', score: 21, auto_score: 21, source: 'eef', reasons: {gpu: ['no_gpu_reported'], memory: ['ram_mb:8192'], compute: []}, missing: ['gpu']}]}),
};
const replies = {
  '/api/chat': () => ({reply: 'Done.'}),
  '/api/commands/node-names': body => { names[body.node_id] = body.name; return {ok: true}; },
  '/api/commands/node-groups': body => {
    if (body.create) groups.groups.push({...body.create, members: [], preset: {}});
    if (body.add) groups.groups.find(g => g.id === body.add.id).members.push(body.add.node);
    return {groups};
  },
  '/api/commands/ui/module-token': () => ({token: 'page-token', expires_ms: Date.now() + 600e3, principal_id: 'p', header: 'x-eef-module-token'}),
  '/api/node-chat': () => ({ok: true}), '/api/v1/chat': () => ({ok: true}),
};
// This PC's eef node (eefn on port 51336) serves the same module at /.
let nodeCalls = 0;
const nodeConfig = {node_id: 'n1', name: 'Laptop', psk: 'x'.repeat(16), endpoints: [{address: '10.0.0.2:51335', priority: 100}],
  metadata: {area: ['Home'], resources: []}, permissions: {filesystem: {read: true}, full_access: []}, models: {provider: 'auto'}, update: {policy: 'prompt'}};
const nodeApi = {
  '/api/ui': () => ({role: 'device'}),
  '/api/status': () => { nodeCalls += 1; return {name: 'Laptop', version: '0.5.0-test', connection: {state: 'connected'},
    hardware: {cpu_name: `CPU ${nodeCalls}`, ram_mb: 8192}, models: [], permissions: {filesystem: {read: true}}}; },
  '/api/config': () => ({config: nodeConfig}),
  '/api/startup': () => ({supported: true, enabled: false}),
  '/api/v1/chat': () => ({enabled: true, node_id: 'n1', messages: [{at_ms: 1, from_node: 'n2', from_name: 'Desk', text: 'hi'}]}),
  '/api/v1/settings/remote': () => ({mode: 'prompt', disruptive_mode: 'prompt', waiting: [], recent_changes: []}),
  '/api/jobs': () => ({jobs: [], storage: {count: 0, max_count: 100}}),
  '/api/models': () => ({backend: 'llamacpp', installed: [], catalog: [{id: 'm', name: 'Small', description: 'test', bytes: 1e9, recommended_ram_gb: 4}]}),
  '/api/commands/modules': () => ({modules: []}),
};
function serve(prefix, routes) {
  const server = createServer((request, response) => {
    const url = new URL(request.url, 'http://x');
    // The eef node also answers /chat (the tray's Chat item) with the page.
    const after = Number(url.searchParams.get('after_seq') ?? 0);
    const path = prefix === '/' && url.pathname === '/chat' ? '/' : url.pathname;
    const file = path.startsWith(prefix) && path.slice(prefix.length).match(/^(|index\.html|app\.js|app\.css|icon\.svg)$/);
    if (file) {
      const name = file[1] || 'index.html';
      response.writeHead(200, {'content-type': types[name.split('.').pop()] ?? 'text/plain', 'content-security-policy': policy});
      response.end(readFileSync(new URL(name, moduleDir)));
      return;
    }
    if (request.method === 'POST' && replies[url.pathname]) {
      let text = '';
      request.on('data', chunk => { text += chunk; }).on('end', () => {
        const body = JSON.parse(text || '{}');
        posts.push([url.pathname, body]);
        response.writeHead(200, {'content-type': 'application/json'});
        response.end(JSON.stringify(replies[url.pathname](body)));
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
const base = `http://127.0.0.1:${server.address().port}`;
const nodeBase = `http://127.0.0.1:${nodeServer.address().port}`;

const profile = mkdtempSync(join(tmpdir(), 'eef-dashboard-test-'));
const chrome = spawn(browserPath, ['--headless=new', '--remote-debugging-port=0', `--user-data-dir=${profile}`,
  '--no-first-run', '--no-default-browser-check', '--disable-gpu', '--no-sandbox', 'about:blank'], {stdio: 'ignore'});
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
  }, 'Chrome to start');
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
  const chat = await typeAndWait('#view .chat-form textarea', 'hello world', 5);
  assert.deepEqual(chat, {probe: true, value: 'hello world', caret: 5}, 'chat message survives refreshes');
  // Direct messages: this side's own, not what two other PCs say to each other.
  const click = selector => run(`document.querySelector(${JSON.stringify(selector)}).click()`);
  await click('#view .conv[data-id="node-a"]');
  await until(() => run(`document.querySelector('.chat-log').textContent.includes('only for you')`), 'the direct messages');
  assert(!await run(`document.querySelector('.chat').textContent.includes('not yours')`), 'messages between two other PCs stay theirs');
  await cdp('Input.insertText', {text: 'x'});
  await run(`(() => { const f = document.querySelector('.chat-form textarea'); f.value = 'hi Laptop'; f.dispatchEvent(new Event('input', {bubbles: true})); f.form.requestSubmit(); })()`);
  await until(() => posts.some(([path, body]) => path === '/api/node-chat' && body.to === 'node-a' && body.text === 'hi Laptop'), 'the direct message to be sent');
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
  assert.deepEqual(posts.at(-1), ['/api/commands/node-names', {node_id: 'node-a', name: 'Upstairs'}]);
  // Bars follow the data under the page's real security policy.
  const barWidth = () => run(`document.querySelector('#view [data-key$="/node-a"] .bar b').style.width`);
  const width = await barWidth();
  assert.notEqual(width, '', 'bars have a width');
  await until(async () => await barWidth() !== width, 'a bar to move');
  // Every page builds, in every official layout and theme.
  const shots = process.env.EEF_TEST_SHOTS;
  const shoot = async (name, width = 1400, height = 900) => {
    if (!shots) return;
    await cdp('Emulation.setDeviceMetricsOverride', {width, height, deviceScaleFactor: 1, mobile: false});
    await sleep(500);
    const shot = await cdp('Page.captureScreenshot', {format: 'png'});
    writeFileSync(join(shots, `${name}.png`), Buffer.from(shot.result.data, 'base64'));
  };
  const menuPages = await run(`[...document.querySelectorAll('#nav a')].map(a => a.dataset.page)`);
  assert.deepEqual(menuPages.slice(0, 9), ['home', 'pcs', 'network', 'jobs', 'models', 'modules', 'chat', 'notices', 'settings']);
  for (const page of [...menuPages.slice(0, 9), 'x/lights/main', 'pcs/node/node-a', 'pcs/add/pc', 'jobs/job/movie-night', 'modules/module/eef.media']) {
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
  try { await until(() => run(`document.querySelector('#view .chat-log')?.textContent.includes('hi') === true`), 'the eef node chat page'); }
  finally { noErrors(); }
  assert(await iconLoads(), 'the eef node page icon loads');
  assert.equal(await run('location.pathname + location.hash'), '/#chat', '/chat opens the chat page');
  const pages = await run(`[...document.querySelectorAll('#nav a')].map(a => a.dataset.page)`);
  assert.deepEqual(pages, ['pc', 'chat', 'models', 'jobs', 'permissions', 'requests', 'network', 'settings', 'advanced']);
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
  // Asking the network goes to the coordinator only, never to the chat.
  await run(`location.hash = '#pc'`);
  await until(() => run(`Boolean(document.querySelector('.ask-form textarea'))`), 'the ask box');
  posts.length = 0;
  await run(`(() => { const f = document.querySelector('.ask-form textarea'); f.focus(); f.value = 'my private question'; f.dispatchEvent(new Event('input', {bubbles: true})); f.form.requestSubmit(); })()`);
  await until(() => posts.some(([path]) => path === '/api/chat'), 'the question to be sent');
  await sleep(500);
  assert.deepEqual(posts.filter(([, body]) => JSON.stringify(body).includes('my private question')), [['/api/chat', {message: 'my private question'}]]);
  await run(`location.hash = '#settings'`);
  await until(() => run(`Boolean(document.querySelector('#view input[maxlength="100"]'))`), 'the settings page');
  await run(`document.querySelector('#view input[maxlength="100"]').select()`);
  const typed = await typeAndWait('#view input[maxlength="100"]', 'Laptop upstairs', 6, () => nodeCalls);
  assert.deepEqual(typed, {probe: true, value: 'Laptop upstairs', caret: 6}, 'eef node settings field survives refreshes');
  assert.equal(await run(`!document.getElementById('node-save').hidden`), true, 'unsaved changes are shown');
  assert(await run(`document.querySelector('#role').textContent.includes('connected')`));
  noErrors();
  socket.close();
  console.log(`Dashboard refresh passed: focus, text and caret kept over ${statusCalls} coordinator and ${nodeCalls} eef node refreshes; all eef node pages build`);
} finally {
  chrome.kill();
  server.close();
  nodeServer.close();
  await sleep(300);
  try { rmSync(profile, {recursive: true, force: true}); } catch { /* Chrome may still hold files */ }
}
