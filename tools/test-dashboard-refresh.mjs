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
const types = {js: 'text/javascript', css: 'text/css', html: 'text/html', svg: 'image/svg+xml'};
let statusCalls = 0;
const device = (id, name) => ({node_id: id, name, connected: true, last_seen_ms: Date.now(), capabilities: ['system.info'],
  telemetry: {cpu: 0.2, ram_total_bytes: 8e9, ram_used_bytes: 4e9}});
function status() {
  statusCalls += 1;
  return {version: '0.5.0-test', coordinator: {id: 'coordinator', pc: 'mock', state: 'running', connected_nodes: 2},
    world: {devices: [device('node-a', `Laptop ${statusCalls}`), device('node-b', 'Desk')], active_tasks: []}, models: []};
}
const api = {
  '/api/status': status,
  '/api/commands/nodes': () => ({schema_version: 1, nodes: []}),
  '/api/commands/graphs': () => ({runtime_id: 'r', report_type: 'coordinator_job_graphs', graphs: []}),
  '/api/commands/ui': () => ({active: 'eef.dashboard', dashboards: []}),
  '/api/events': () => ({events: [], latest_seq: 0, next_after: 0}),
  '/api/node-chat': () => ({messages: [{at_ms: 1, from: 'node-b', from_name: 'Desk', text: 'hi'}]}),
  '/api/commands/node-groups': () => ({schema_version: 1, groups: {schema_version: 1, groups: []}, nodes: []}),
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
  '/api/v1/chat': () => ({enabled: true, node_id: 'n1', messages: [{at_ms: 1, from: 'n2', from_name: 'Desk', text: 'hi'}]}),
  '/api/v1/settings/remote': () => ({mode: 'prompt', disruptive_mode: 'prompt', waiting: [], recent_changes: []}),
  '/api/jobs': () => ({jobs: [], storage: {count: 0, max_count: 100}}),
  '/api/models': () => ({backend: 'llamacpp', installed: [], catalog: [{id: 'm', name: 'Small', description: 'test', bytes: 1e9, recommended_ram_gb: 4}]}),
  '/api/commands/modules': () => ({modules: []}),
};
function serve(prefix, routes) {
  const server = createServer((request, response) => {
    const url = new URL(request.url, 'http://x');
    // The eef node also answers /chat (the tray's Chat item) with the page.
    const path = prefix === '/' && url.pathname === '/chat' ? '/' : url.pathname;
    const file = path.startsWith(prefix) && path.slice(prefix.length).match(/^(|index\.html|app\.js|app\.css|icon\.svg)$/);
    if (file) {
      const name = file[1] || 'index.html';
      response.writeHead(200, {'content-type': types[name.split('.').pop()] ?? 'text/plain'});
      response.end(readFileSync(new URL(name, moduleDir)));
      return;
    }
    const handler = routes[url.pathname];
    response.writeHead(handler ? 200 : 404, {'content-type': 'application/json'});
    response.end(JSON.stringify(handler ? handler() : {error: 'not found'}));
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
  // Nodes: a field among data that changes on every refresh.
  await run(`location.hash = '#nodes'`);
  await until(() => run(`document.querySelector('#view')?.textContent.includes('Laptop')`), 'the nodes page');
  await run(`document.querySelector('#view').firstChild.__root = true`);
  const nodes = await typeAndWait('#view input[placeholder^="id"]', 'games', 2);
  assert.deepEqual(nodes, {probe: true, value: 'games', caret: 2}, 'group id survives refreshes');
  const shown = await run(`(() => ({root: document.querySelector('#view').firstChild.__root === true,
    text: document.querySelector('#view').textContent}))()`);
  assert(shown.root, 'the page was updated in place, not rebuilt');
  assert(shown.text.includes(`Laptop ${statusCalls}`) || shown.text.includes(`Laptop ${statusCalls - 1}`),
    'data around the field still updates');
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
