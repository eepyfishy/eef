// The dashboard updates in place: a field being typed in keeps its text,
// focus and caret across refreshes, while the data around it still changes.
// Runs the real module in headless Chrome against a small mock coordinator,
// driven over the DevTools protocol (no packages needed).
import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {existsSync, mkdtempSync, readFileSync, rmSync} from 'node:fs';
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
const types = {js: 'text/javascript', css: 'text/css', html: 'text/html'};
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
const server = createServer((request, response) => {
  const url = new URL(request.url, 'http://x');
  const file = url.pathname.match(/^\/app\/eef\.dashboard\/(.*)$/);
  if (file) {
    const name = file[1] || 'index.html';
    response.writeHead(200, {'content-type': types[name.split('.').pop()] ?? 'text/plain'});
    response.end(readFileSync(new URL(name, moduleDir)));
    return;
  }
  const handler = api[url.pathname];
  response.writeHead(200, {'content-type': 'application/json'});
  response.end(JSON.stringify(handler ? handler() : {}));
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
const base = `http://127.0.0.1:${server.address().port}`;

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
  const target = await (await fetch(`http://127.0.0.1:${port}/json/new?${base}/app/eef.dashboard/%23chat`, {method: 'PUT'})).json();
  const socket = new WebSocket(target.webSocketDebuggerUrl);
  await new Promise((resolve, reject) => { socket.onopen = resolve; socket.onerror = reject; });
  let nextId = 0;
  const pending = new Map();
  socket.onmessage = message => {
    const reply = JSON.parse(message.data);
    if (pending.has(reply.id)) { pending.get(reply.id)(reply); pending.delete(reply.id); }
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
  async function typeAndWait(selector, text, caret) {
    await until(() => run(`Boolean(document.querySelector(${JSON.stringify(selector)}))`), selector);
    await run(`(() => { const f = document.querySelector(${JSON.stringify(selector)}); f.__probe = true; f.focus(); })()`);
    await cdp('Input.insertText', {text});
    await run(`document.activeElement.setSelectionRange(${caret}, ${caret})`);
    const start = statusCalls;
    await until(() => statusCalls >= start + 5, '5 refreshes', 30_000);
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
  socket.close();
  console.log(`Dashboard refresh passed: focus, text and caret kept over ${statusCalls} refreshes`);
} finally {
  chrome.kill();
  server.close();
  await sleep(300);
  try { rmSync(profile, {recursive: true, force: true}); } catch { /* Chrome may still hold files */ }
}
