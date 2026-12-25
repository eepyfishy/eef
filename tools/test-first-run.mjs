// The first hour with eef, as a person has it: real eef and eefn processes and
// the real pages in headless Chrome, clicked through over the DevTools
// protocol (no packages needed). No model runs and nothing is downloaded: a
// small stand-in plays Ollama. It checks:
// - eefn starts without eef, and a second start uses the running one;
// - eef on the same PC is found and paired by itself;
// - a second PC joins with an invite made and pasted on the pages;
// - renaming, a permission, stopping and resuming the connection, a change
//   that the coordinator asks for, a model, a notice;
// - everything is still there after both restart;
// - no page has a script error or is wider than a phone.
import {readLoopbackCoordinatorTemplate, coordinatorTemplatePorts} from './local-test-network.mjs';
import assert from 'node:assert/strict';
import {cp, mkdir, mkdtemp, readFile, rm, writeFile} from 'node:fs/promises';
import {existsSync, readFileSync} from 'node:fs';
import {dirname, join, resolve} from 'node:path';
import {spawn} from 'node:child_process';
import {createServer} from 'node:net';
import {createServer as createHttpServer} from 'node:http';
import {randomBytes} from 'node:crypto';

const root = resolve(import.meta.dirname, '..');
const browserPath = [
  process.env.EEF_TEST_BROWSER,
  'C:/Program Files/Google/Chrome/Application/chrome.exe',
  'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe',
  '/usr/bin/google-chrome', '/usr/bin/chromium', '/usr/bin/chromium-browser',
].find(path => path && existsSync(path));
if (!browserPath) {
  console.log('First-run test skipped: no Chrome found (set EEF_TEST_BROWSER)');
  process.exit(process.env.CI ? 1 : 0);
}
await mkdir(join(root, '.validation'), {recursive: true});
const scratch = await mkdtemp(join(root, '.validation/first-run-'));
const bin = resolve(process.env.EEF_TEST_BINARY_DIR || join(root, 'target/debug'));
const suffix = process.platform === 'win32' ? '.exe' : '';
const children = [];
const sleep = ms => new Promise(done => setTimeout(done, ms));
const step = text => console.log('First run: ' + text);

// Each PC has its own folder for accounts and for finding eef on the same PC.
function launch(name, args, pc, extra = {}) {
  const child = spawn(join(bin, name + suffix), args, {cwd: dirname(args[1]), windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'],
    env: {...process.env, EEF_NODE_PSK: '', APPDATA: join(scratch, pc, 'appdata'), LOCALAPPDATA: join(scratch, pc, 'localappdata'),
      EEF_DISCOVERY_DIR: join(scratch, pc, 'discovery'), ...extra}});
  child.name = `${name} on ${pc}`;
  child.output = '';
  for (const stream of [child.stdout, child.stderr]) stream.on('data', data => child.output = (child.output + data).slice(-65536));
  child.result = new Promise((done, fail) => { child.on('error', fail); child.on('close', done); });
  children.push(child);
  return child;
}
async function until(check, label, ms = 45000) {
  const end = Date.now() + ms;
  let last;
  while (Date.now() < end) {
    try { const value = await check(); if (value) return value; } catch (error) { last = error; }
    await sleep(150);
  }
  throw Error(`Timeout: ${label} ${last ?? ''}`);
}
const used = new Set();
async function port() {
  for (;;) {
    const server = createServer();
    await new Promise(done => server.listen(0, '127.0.0.1', done));
    const {port} = server.address();
    await new Promise(done => server.close(done));
    if (!used.has(port)) return used.add(port), port;
  }
}
async function call(url, method = 'GET', body) {
  const response = await fetch(url, {method, headers: {'Content-Type': 'application/json'},
    body: body && JSON.stringify(body), signal: AbortSignal.timeout(20000)});
  const reply = await response.json();
  assert(response.ok, `${url}: ${JSON.stringify(reply)}`);
  return reply;
}

// ---- The browser
const scriptErrors = [];
async function startBrowser() {
  const profile = join(scratch, 'browser');
  const chrome = spawn(browserPath, ['--headless=new', '--remote-debugging-port=0', `--user-data-dir=${profile}`,
    '--no-first-run', '--no-default-browser-check', '--disable-gpu', '--no-sandbox', 'about:blank'], {stdio: 'ignore'});
  chrome.name = 'browser';
  chrome.output = '';
  chrome.result = new Promise(done => chrome.on('close', done));
  children.push(chrome);
  const devtools = await until(() => readFileSync(join(profile, 'DevToolsActivePort'), 'utf8').split('\n')[0], 'Chrome starts');
  return async url => {
    const target = await (await fetch(`http://127.0.0.1:${devtools}/json/new?about:blank`, {method: 'PUT'})).json();
    const socket = new WebSocket(target.webSocketDebuggerUrl);
    await new Promise((done, fail) => { socket.onopen = done; socket.onerror = fail; });
    let last = 0;
    const waiting = new Map();
    socket.onmessage = ({data}) => {
      const reply = JSON.parse(data);
      waiting.get(reply.id)?.(reply);
      waiting.delete(reply.id);
      if (reply.method === 'Runtime.exceptionThrown') {
        const {exception, text} = reply.params.exceptionDetails;
        scriptErrors.push(exception?.description ?? text);
      }
      // "Are you sure?" is answered with yes.
      if (reply.method === 'Page.javascriptDialogOpening') cdp('Page.handleJavaScriptDialog', {accept: true});
    };
    const cdp = (method, params = {}) => new Promise(done => {
      waiting.set(last += 1, done);
      socket.send(JSON.stringify({id: last, method, params}));
    });
    // Run a function in the page. It gets `find`, which knows only what a
    // person can see: a button or link by its words, a field by its label.
    const run = async (work, ...args) => {
      const expression = `(${work})((${findIn})(), ...${JSON.stringify(args)})`;
      const {result} = await cdp('Runtime.evaluate', {expression, awaitPromise: true, returnByValue: true});
      if (result.exceptionDetails) throw Error(result.exceptionDetails.exception?.description ?? result.exceptionDetails.text);
      return result.result.value;
    };
    await cdp('Runtime.enable');
    await cdp('Page.enable');
    // Pages in the background refresh as if someone looked at each.
    await cdp('Emulation.setFocusEmulationEnabled', {enabled: true});
    await cdp('Page.navigate', {url});
    const page = {
      cdp, run,
      go: hash => run((_, hash) => { location.hash = hash; }, hash),
      sees: (text, ms) => until(() => run((_, text) => document.body.innerText.toLowerCase().includes(text.toLowerCase()), text), `"${text}" on the page`, ms)
        .catch(async error => { throw Error(`${error.message}\nThe page says: ${await run(() => document.body.innerText.slice(0, 1500))}`); }),
      press: (text, within = 'body') => until(() => run((find, text, within) => {
        const button = find.button(text, within);
        if (!button || button.disabled) return false;
        button.click();
        return true;
      }, text, within), `a button "${text}"`),
      async type(label, text) {
        await until(() => run((find, label) => {
          const field = find.field(label);
          if (!field) return false;
          field.focus();
          field.select?.();
          return true;
        }, label), `a field "${label}"`);
        await cdp('Input.insertText', {text});
        await run(() => document.activeElement.dispatchEvent(new Event('change', {bubbles: true})));
      },
      enter: async () => {
        for (const type of ['keyDown', 'keyUp'])
          await cdp('Input.dispatchKeyEvent', {type, key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13, text: '\r'});
      },
    };
    return page;
  };
}
function findIn() {
  const seen = element => element.checkVisibility();
  const words = element => element.textContent.trim().toLowerCase();
  return {
    button: (text, within) => [...document.querySelectorAll(within)].flatMap(area => [...area.querySelectorAll('button, a, label.switch')])
      .find(b => seen(b) && (words(b) === text.toLowerCase() || words(b.querySelector('b') ?? b) === text.toLowerCase())),
    field: label => [...document.querySelectorAll('input, textarea, select')].find(f => seen(f) && !f.readOnly
      && [f.getAttribute('aria-label'), f.placeholder, f.closest('label')?.querySelector('span')?.textContent].includes(label)),
  };
}

// ---- The two PCs
async function newNode(pc, settings = {}) {
  const folder = join(scratch, pc, 'eefn'), config = join(folder, 'config.json'), apiPort = await port();
  await mkdir(folder, {recursive: true});
  const first = JSON.parse(await readFile(join(root, 'config/node.example.json'), 'utf8'));
  first.dashboard.port = apiPort;
  first.update.policy = 'off';
  await writeFile(config, JSON.stringify({...first, ...settings}));
  const api = `http://127.0.0.1:${apiPort}`;
  return {
    pc, config, api,
    start() { return this.process = launch('eefn', ['--config', config], pc); },
    status: () => call(api + '/api/status'),
    connection: async () => (await call(api + '/api/status')).connection.state,
    saved: async () => (await call(api + '/api/config')).config,
  };
}

let passed = false, ollama;
try {
  // Ollama, as far as adding one model needs it.
  let downloads = 0, installed = false;
  ollama = createHttpServer((request, response) => {
    request.resume();
    response.setHeader('Content-Type', 'application/json');
    if (request.url === '/api/tags') return response.end(JSON.stringify({models: installed ? [{name: 'test-model:tiny', size: 1024}] : []}));
    if (request.url === '/api/show') return response.end(JSON.stringify({capabilities: ['completion']}));
    if (request.url === '/api/pull') {
      downloads += 1;
      installed = true;
      return response.end(JSON.stringify({status: 'success', completed: 1024, total: 1024}) + '\n');
    }
    response.writeHead(404).end();
  });
  await new Promise(done => ollama.listen(0, '127.0.0.1', done));
  // The dashboard lies beside the programs, as the installer puts it.
  await cp(join(root, 'modules/eef.dashboard'), join(bin, 'modules/eef.dashboard'), {recursive: true});
  const open = await startBrowser();

  step('eefn alone');
  const desk = await newNode('desk'), laptop = await newNode('laptop', {auto_local: false, local_pairing: false,
    models: {provider: 'ollama', ollama: {base_url: `http://127.0.0.1:${ollama.address().port}`, selected: []}, llamacpp: {slots: []}}});
  desk.start();
  laptop.start();
  const [deskFirst, laptopFirst] = await Promise.all([desk, laptop].map(node => until(async () => {
    const status = await node.status();
    return status.connection?.state === 'waiting' && status.models && status;
  }, `eefn on ${node.pc} starts`)));
  assert.match(deskFirst.node_id, /^device-/);
  assert.notEqual(deskFirst.node_id, laptopFirst.node_id);
  assert.equal(deskFirst.models.length, 0);
  const deskPage = await open(desk.api), laptopPage = await open(laptop.api);
  await deskPage.sees('waiting for a coordinator');
  assert.equal(await launch('eefn', ['--config', desk.config], 'desk').result, 0, 'a second start uses the running one');

  step('eef on the same PC');
  const eefFolder = join(scratch, 'desk', 'eef'), eefConfig = join(eefFolder, 'eef.yaml');
  const [web, gateway] = [await port(), await port()], eef = `http://127.0.0.1:${web}`;
  await mkdir(eefFolder);
  await writeFile(eefConfig, coordinatorTemplatePorts(await readLoopbackCoordinatorTemplate(), web, gateway).replace('policy: prompt', 'policy: off'));
  launch('eef', ['--config', eefConfig, '--database', join(eefFolder, 'eef.db'), '--no-brain'], 'desk', {EEF_NODE_PSK: randomBytes(32).toString('hex')});
  const devices = async () => (await call(eef + '/api/status')).world.devices;
  const device = async node_id => (await devices()).find(d => d.node_id === node_id);
  await until(async () => (await device(deskFirst.node_id))?.connected, 'pairing on the same PC');
  await deskPage.sees('Connected to the coordinator');
  // Without its own sign-in this PC could run no job and show no notice.
  await until(async () => { const s = await desk.status(); return s.connection.transport === 'pinned_tls13' && s.connection.state === 'connected'; }, 'the PC gets its own sign-in');
  assert.equal((await call(eef + '/api/commands/nodes')).nodes.find(n => n.node_id === deskFirst.node_id).trust, 'owner_controlled');
  const page = await open(eef + '/');
  // Shown at / itself: no redirect, and the address stays when it reloads.
  assert.equal((await fetch(eef + '/', {redirect: 'manual'})).status, 200);
  const shown = () => page.run(() => !window.before && location.pathname === '/' && document.querySelector('nav a, nav button') !== null);
  await until(shown, 'the dashboard opens');
  await page.run(() => { window.before = true; location.reload(); });
  await until(shown, 'the dashboard opens again at the same address');

  step('a second PC joins with an invite');
  await page.go('#pcs/add/pc');
  await page.type('Who is it for? (a note for you)', 'the laptop');
  await page.press('Make an invite');
  const invite = await until(() => page.run(() => document.querySelector('textarea[aria-label="Invite"]')?.value), 'the invite');
  await laptopPage.go('#network');
  await laptopPage.type('invite', invite);
  await laptopPage.press('join');
  await until(async () => await laptop.connection() === 'connected', 'the laptop connects');
  await page.sees('joined with your last invite');
  await page.press('It is mine');
  await until(async () => (await call(eef + '/api/commands/nodes')).nodes.find(n => n.node_id === laptopFirst.node_id).trust === 'owner_controlled', 'marked as own');

  step('names');
  await page.go('#pcs');
  await page.press(laptopFirst.name, `[data-key$="${laptopFirst.node_id}"]`);
  await page.type('New name', 'Kitchen laptop');
  await page.enter();
  await until(async () => (await device(laptopFirst.node_id)).name === 'Kitchen laptop', 'renamed at the coordinator');
  assert.equal((await device(laptopFirst.node_id)).node_name, laptopFirst.name, 'the PC keeps its own name');

  step('a permission');
  const before = await laptop.saved();
  await laptopPage.go('#permissions');
  await laptopPage.press('websites and APIs');
  await laptopPage.sees('unsaved changes on this PC');
  await laptopPage.press('save', '#node-save');
  await laptopPage.sees('restart needed');
  assert(!(await laptop.status()).permissions.http.enabled, 'not before the restart');
  await laptopPage.press('restart now');
  await until(async () => { const s = await laptop.status(); return s.permissions.http.enabled && s.connection.state === 'connected'; }, 'the permission applies');
  const after = await laptop.saved();
  assert.deepEqual(after.permissions, {...before.permissions, http: {...before.permissions.http, enabled: true},
    full_access: [...before.permissions.full_access ?? [], 'http.request']}, 'nothing else was allowed');
  assert.equal(after.psk, '__KEEP_EXISTING_SECRET__', 'the page never gets the secret');

  step('stop and resume the connection');
  await laptopPage.go('#network');
  await laptopPage.press('stop connection');
  await until(async () => await laptop.connection() === 'paused', 'stopped');
  await until(async () => !(await device(laptopFirst.node_id)).connected, 'the coordinator sees it');
  await call(laptop.api + '/api/restart', 'POST', {});
  await sleep(2000);
  await until(async () => await laptop.connection() === 'paused', 'still stopped after a restart');
  // On the same page, without loading it again.
  await laptopPage.press('resume');
  await until(async () => await laptop.connection() === 'connected', 'resumed');

  step('the coordinator asks for a change');
  const wanted = {...await laptop.saved(), metadata: {area: ['Home', 'Kitchen'], resources: []}};
  const asked = await call(`${eef}/api/devices/${laptopFirst.node_id}/manage`, 'POST', {action: 'save', params: {config: wanted}});
  assert.equal(asked.approval_required, true);
  await laptopPage.press('review');
  assert.notDeepEqual((await laptop.saved()).metadata?.area, ['Home', 'Kitchen'], 'nothing changes before the person agrees');
  await laptopPage.press('save and restart', '#node-save');
  await until(async () => (await laptop.status()).metadata?.area?.at(-1) === 'Kitchen', 'the change applies');

  step('a model');
  assert.equal(downloads, 0, 'nothing is downloaded unasked');
  await laptopPage.go('#models');
  await laptopPage.type('name from the Ollama library', 'test-model:tiny');
  await laptopPage.press('download');
  await laptopPage.press('check again');
  await laptopPage.press('offer it');
  await laptopPage.press('save and restart', '#node-save');
  await until(async () => (await call(eef + '/api/status')).models.some(m => m.model_id === 'test-model:tiny'), 'the network has the model');
  assert.equal(downloads, 1);
  await page.go('#models');
  await page.sees('test-model:tiny');

  step('a notice');
  await until(async () => (await device(laptopFirst.node_id)).connected, 'the laptop is back');
  await page.go('#notices');
  await page.type('Notice', 'Dinner is ready');
  await page.press('Show it');
  for (const node of [desk, laptop])
    await until(async () => JSON.stringify(await call(node.api + '/api/v1/notifications')).includes('Dinner is ready'), `the notice arrives on ${node.pc}`);
  await until(async () => (await call(eef + '/api/commands/graphs')).graphs[0].status === 'succeeded', 'the notice counts as shown');

  step('both restart');
  const runtime = (await call(eef + '/api/status')).runtime_id;
  await call(eef + '/api/restart', 'POST', {});
  await call(laptop.api + '/api/restart', 'POST', {});
  await until(async () => (await call(eef + '/api/status')).runtime_id !== runtime, 'eef restarts');
  await until(async () => (await devices()).filter(d => d.connected).length === 2, 'both PCs are back');
  assert.equal((await device(laptopFirst.node_id)).name, 'Kitchen laptop');
  assert.equal((await call(eef + '/api/commands/nodes')).nodes.find(n => n.node_id === laptopFirst.node_id).trust, 'owner_controlled');
  await page.go('#pcs');
  await page.sees('Kitchen laptop');
  for (const url of [eef, laptop.api]) {
    const foreign = await fetch(url + '/api/restart', {method: 'POST', headers: {Origin: 'https://untrusted.example'}});
    assert.equal(foreign.status, 403, 'another web page cannot do this');
  }

  step('eef moves to another port');
  const moved = await port(), config = await readFile(eefConfig, 'utf8');
  assert(config.includes(`port: ${gateway}`));
  await writeFile(eefConfig, config.replace(`port: ${gateway}`, `port: ${moved}`));
  await call(eef + '/api/restart', 'POST', {});
  await until(async () => (await desk.status()).connection.address === `127.0.0.1:${moved}` && await desk.connection() === 'connected', 'the PC finds it again');

  step('a removed PC stays out');
  const revoke = launch('eef', ['--config', eefConfig, '--json', 'credentials', 'revoke', '--node', deskFirst.node_id], 'desk');
  assert.equal(await revoke.result, 0, revoke.output);
  await until(async () => await desk.connection() !== 'connected', 'the removed PC is cut off');
  // Even one that forgot its credential and pairs itself like a new one.
  desk.process.kill();
  await desk.process.result;
  const forgotten = JSON.parse(await readFile(desk.config, 'utf8'));
  await writeFile(desk.config, JSON.stringify({...forgotten, auth_mode: 'legacy', psk: '', coordinator_certificate: null,
    endpoints: [], auto_local: true, local_pairing: true}));
  desk.start();
  await sleep(16000);
  assert.match(desk.process.output, /no credential of its own yet/, 'it asked, and was refused');
  assert.notEqual(await desk.connection(), 'connected');
  assert.equal((await desk.saved()).auth_mode, 'legacy');
  assert(!(await call(eef + '/api/commands/invites')).invites.some(i => i.state === 'open'), 'no invite is left open');

  step('every page on a phone');
  for (const shown of [page, laptopPage]) {
    await shown.cdp('Emulation.setDeviceMetricsOverride', {width: 390, height: 844, deviceScaleFactor: 1, mobile: true});
    const pages = await shown.run(() => [...document.querySelectorAll('#nav a')].map(a => a.dataset.page));
    assert(pages.length >= 5, String(pages));
    for (const name of pages) {
      await shown.go('#' + name);
      await sleep(400);
      const {inner, scroll} = await shown.run(() => ({inner: innerWidth, scroll: document.documentElement.scrollWidth}));
      assert(scroll <= inner, `${name} is ${scroll} wide on a screen of ${inner}`);
    }
  }
  assert.deepEqual(scriptErrors, [], 'no script errors');
  passed = true;
  console.log('First run passed.');
} catch (error) {
  console.error(error, scriptErrors);
  for (const child of children) if (child.exitCode === null) console.error(`--- ${child.name}\n${child.output.slice(-2000)}`);
  process.exitCode = 1;
} finally {
  for (const child of children) if (child.exitCode === null && child.signalCode === null) child.kill();
  await Promise.race([Promise.allSettled(children.map(child => child.result)), sleep(10000)]);
  ollama?.closeAllConnections();
  ollama?.close();
  if (passed) await rm(scratch, {recursive: true, force: true, maxRetries: 10, retryDelay: 500}).catch(() => {});
}
