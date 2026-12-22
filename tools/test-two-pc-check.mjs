// tools/two-pc-check.ps1 with the real applications: one coordinator and two
// eef nodes on this PC stand in for the two PCs, and each runs the script.
import {readLoopbackCoordinatorTemplate} from './local-test-network.mjs';
import assert from 'node:assert/strict';
import {mkdir, mkdtemp, readdir, rm, writeFile} from 'node:fs/promises';
import {join, resolve} from 'node:path';
import {spawn} from 'node:child_process';
import {createServer} from 'node:net';
import {randomUUID} from 'node:crypto';

const root = resolve(import.meta.dirname, '..');
await mkdir(join(root, '.validation'), {recursive: true});
const scratch = await mkdtemp(join(root, '.validation/two-pc-'));
const bin = resolve(process.env.EEF_TEST_BINARY_DIR || join(root, 'target/debug'));
const windows = process.platform === 'win32';
const powershell = process.env.EEF_TEST_POWERSHELL || (windows ? 'powershell' : 'pwsh');
const env = {...process.env, EEF_NODE_PSK: '', APPDATA: join(scratch, 'appdata'), EEF_DISCOVERY_DIR: join(scratch, 'discovery')};
const children = [];

function launch(file, args, extra = {}) {
  const child = spawn(file, args, {cwd: scratch, windowsHide: true, env: {...env, ...extra}, stdio: ['ignore', 'pipe', 'pipe']});
  Object.assign(child, {out: '', errors: ''});
  child.stdout.on('data', data => child.out += data);
  child.stderr.on('data', data => child.errors += data);
  child.result = new Promise((done, fail) => child.on('error', fail).on('close', done));
  child.result.catch(() => {});
  children.push(child);
  return child;
}
const app = (name, ...rest) => launch(join(bin, name + (windows ? '.exe' : '')), ...rest);
async function cli(name, config, ...args) {
  const child = app(name, ['--config', config, '--json', ...args]);
  assert.equal(await child.result, 0, `${name} ${args.join(' ')}: ${child.errors}${child.out}`);
  return child.out ? JSON.parse(child.out) : null;
}
async function until(check, label) {
  const deadline = Date.now() + 45000;
  let last = '';
  while (Date.now() < deadline) {
    try { if (await check()) return; } catch (error) { last = error; }
    await new Promise(done => setTimeout(done, 150));
  }
  throw Error(`Timeout: ${label} ${last}`);
}
async function port() {
  const server = createServer();
  await new Promise(done => server.listen(0, '127.0.0.1', done));
  const {port} = server.address();
  await new Promise(done => server.close(done));
  return port;
}
const get = async url => (await fetch(url, {signal: AbortSignal.timeout(5000)})).json();
const chat = async (node, command) => (await fetch(node.api + '/api/commands/chat', {method: 'POST', body: JSON.stringify(command),
  headers: {'Content-Type': 'application/json'}, signal: AbortSignal.timeout(10000)})).json();

try {
  const [webPort, gateway, closed] = [await port(), await port(), await port()];
  const base = `http://127.0.0.1:${webPort}`, eefConfig = join(scratch, 'coordinator', 'eef.yaml');
  await mkdir(join(scratch, 'coordinator'));
  await writeFile(eefConfig, (await readLoopbackCoordinatorTemplate())
    .replace('port: 51334', `port: ${webPort}`).replace('port: 51335', `port: ${gateway}`).replace('policy: prompt', 'policy: off'));
  app('eef', ['--config', eefConfig, '--database', join(scratch, 'coordinator', 'eef.db'), '--no-brain', '--no-ui'], {EEF_NODE_PSK: randomUUID()});
  await until(async () => (await get(base + '/api/diagnostics')).initialized, 'coordinator startup');

  const nodes = {};
  for (const name of ['desk', 'laptop']) {
    const folder = join(scratch, name), config = join(folder, 'config.json'), own = await port();
    const received = join(folder, 'received');
    await mkdir(received, {recursive: true});
    const id = (await cli('eefn', config, 'network', 'set', '--name', name)).node_id;
    await writeFile(config, JSON.stringify({node_id: id, name, psk: '', endpoints: [], auto_local: false, local_pairing: false,
      dashboard: {enabled: true, host: '127.0.0.1', port: own}, permissions: {remote_updates: false},
      models: {provider: 'llamacpp', llamacpp: {slots: []}}, update: {policy: 'off'}}));
    const code = join(folder, 'code.txt');
    await writeFile(code, (await cli('eef', eefConfig, 'invites', 'create', '--node', id, '--address', `127.0.0.1:${gateway}`)).code);
    await cli('eefn', config, 'modules', 'enable', 'eef.chat');
    const node = nodes[name] = {id, config, received, port: own, api: `http://127.0.0.1:${own}`};
    app('eefn', ['--config', config, '--no-ui']);
    await until(async () => (await get(node.api + '/api/status')).node_id === id, 'eef node startup');
    await cli('eefn', config, 'connection', 'join', '--code-file', code);
    await until(async () => (await get(node.api + '/api/status')).connection?.state === 'connected', 'eef node connected');
    await until(async () => (await chat(node, {operation: 'settings', changes: {files_to: received}})).error === undefined, 'chat settings');
  }
  const {desk, laptop} = nodes;
  const check = (node, coordinator, minutes = 3) => launch(powershell, ['-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass',
    '-File', join(root, 'tools/two-pc-check.ps1'), '-NodePort', node.port, '-CoordinatorPort', coordinator, '-WaitMinutes', minutes].map(String));
  const clean = async () => {
    for (const node of [desk, laptop]) {
      assert.deepEqual(await readdir(node.received), [], 'the received files are removed');
      for (const other of [desk, laptop].filter(n => n !== node))
        await until(async () => (await chat(node, {operation: 'messages', conversation: `pc:${other.id}`})).messages.every(m => m.deleted), 'its messages are deleted');
    }
  };
  for (const deskFirst of [true, false]) {
    // The one that is started second finds the other one waiting.
    const start = {desk: () => check(desk, webPort), laptop: () => check(laptop, closed)};
    const first = start[deskFirst ? 'desk' : 'laptop']();
    await new Promise(done => setTimeout(done, 4000));
    const second = start[deskFirst ? 'laptop' : 'desk']();
    const [leader, answerer] = deskFirst ? [first, second] : [second, first];
    assert.equal(await leader.result, 0, leader.out + leader.errors + answerer.out + answerer.errors);
    assert.equal(await answerer.result, 0, answerer.out + answerer.errors);
    assert.equal(leader.out.match(/^  pass /gm).length, windows ? 12 : 10, leader.out);
    assert.equal((leader.out.match(/^  skip /gm) ?? []).length, windows ? 0 : 2, leader.out);
    for (const text of [leader.out, answerer.out]) assert(!/\d+\.\d+\.\d+\.\d+/.test(text), 'no address: ' + text);
    await clean();
  }
  // Nobody answers: it says so, still checks the rest, and leaves nothing.
  const alone = check(desk, webPort, 1);
  assert.equal(await alone.result, 1);
  assert.match(alone.out, /FAIL +A message back/);
  assert.match(alone.out, /pass +One job split across both PCs/);
  await clean();
  console.log(alone.out);
  console.log(JSON.stringify({passed: true, test: 'two-pc-check'}));
} catch (error) {
  for (const child of children) console.error((child.out + child.errors).slice(-1500));
  throw error;
} finally {
  for (const child of children) child.kill();
  await Promise.all(children.map(child => child.result.catch(() => {})));
  await rm(scratch, {recursive: true, force: true});
}
