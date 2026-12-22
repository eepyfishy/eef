// Node chat with the real applications: one coordinator and three eef nodes on
// this PC, each with its own credential. Checks that messages arrive where
// they should, and that no text is in any file, API or log of the coordinator.
import {readLoopbackCoordinatorTemplate} from './local-test-network.mjs';
import assert from 'node:assert/strict';
import {mkdir, mkdtemp, readFile, readdir, rm, writeFile} from 'node:fs/promises';
import {resolve, join} from 'node:path';
import {spawn} from 'node:child_process';
import {createServer} from 'node:net';
import {randomUUID} from 'node:crypto';

const root = resolve(import.meta.dirname, '..');
await mkdir(join(root, '.validation'), {recursive: true});
const scratch = await mkdtemp(join(root, '.validation/chat-'));
const bin = resolve(process.env.EEF_TEST_BINARY_DIR || join(root, 'target/debug'));
const suffix = process.platform === 'win32' ? '.exe' : '';
const env = {...process.env, EEF_NODE_PSK: '', APPDATA: join(scratch, 'appdata'),
  EEF_DISCOVERY_DIR: join(scratch, 'discovery')};
const children = [];
const SECRETS = ['meet at nine', 'hello everyone', 'secret plan', 'Friday surprise', 'after ploy left'];

function launch(name, args, extra = {}) {
  const child = spawn(join(bin, name + suffix), args, {cwd: scratch, windowsHide: true, env: {...env, ...extra}, stdio: ['ignore', 'pipe', 'pipe']});
  child.output = '';
  child.stdout.on('data', data => child.output += data);
  let errors = '';
  child.stderr.on('data', data => { child.output += data; errors += data; });
  let out = '';
  child.stdout.on('data', data => out += data);
  child.result = new Promise((done, fail) => {
    child.on('error', fail);
    child.on('close', code => done({code, out, errors}));
  });
  children.push(child);
  return child;
}
async function cli(name, config, args, code = 0) {
  const child = launch(name, ['--config', config, '--json', ...args]);
  const timer = setTimeout(() => child.kill(), 30000);
  const result = await child.result;
  clearTimeout(timer);
  assert.equal(result.code, code, `${name} ${args.join(' ')}: ${result.errors}${result.out}`);
  return result.out ? JSON.parse(result.out) : null;
}
async function until(check, label) {
  const deadline = Date.now() + 45000;
  let last;
  while (Date.now() < deadline) {
    try { if (await check()) return; } catch (error) { last = error; }
    await new Promise(done => setTimeout(done, 150));
  }
  throw Error(`Timeout: ${label} ${last ?? ''}`);
}
async function port() {
  const server = createServer();
  await new Promise(done => server.listen(0, '127.0.0.1', done));
  const {port} = server.address();
  await new Promise(done => server.close(done));
  return port;
}
async function post(url, body, status = 200, headers = {}) {
  const response = await fetch(url, {method: 'POST', body: JSON.stringify(body),
    headers: {'Content-Type': 'application/json', ...headers}, signal: AbortSignal.timeout(20000)});
  assert.equal(response.status, status, `${url} ${JSON.stringify(body)}`);
  return status === 403 ? null : response.json();
}
const get = async url => (await fetch(url, {signal: AbortSignal.timeout(5000)})).json();
async function files(directory) {
  const found = [];
  for (const entry of await readdir(directory, {withFileTypes: true, recursive: true}))
    if (entry.isFile()) found.push(join(entry.parentPath, entry.name));
  return found;
}

try {
  const [webPort, gatewayPort] = [await port(), await port()];
  const base = `http://127.0.0.1:${webPort}`, eefConfig = join(scratch, 'coordinator', 'eef.yaml');
  await mkdir(join(scratch, 'coordinator'));
  await writeFile(eefConfig, (await readLoopbackCoordinatorTemplate())
    .replace('port: 51334', `port: ${webPort}`).replace('port: 51335', `port: ${gatewayPort}`)
    .replace('policy: prompt', 'policy: off'));
  const coordinator = launch('eef', ['--config', eefConfig, '--database', join(scratch, 'coordinator', 'eef.db'), '--no-brain', '--no-ui'],
    {EEF_NODE_PSK: randomUUID()});
  const diagnostics = () => get(base + '/api/diagnostics');
  await until(async () => (await diagnostics()).initialized, 'coordinator startup');

  const nodes = {};
  for (const name of ['mika', 'ploy', 'desk']) {
    const folder = join(scratch, name), config = join(folder, 'config.json'), apiPort = await port();
    await mkdir(folder);
    const id = (await cli('eefn', config, ['network', 'set', '--name', name])).node_id;
    await writeFile(config, JSON.stringify({node_id: id, name, psk: '', endpoints: [], auto_local: false, local_pairing: false,
      dashboard: {enabled: true, host: '127.0.0.1', port: apiPort}, permissions: {remote_updates: false},
      models: {provider: 'llamacpp', llamacpp: {slots: []}}, update: {policy: 'off'}}));
    const invitation = await cli('eef', eefConfig, ['credentials', 'provision', '--node', id, '--address', `127.0.0.1:${gatewayPort}`]);
    const code = join(folder, 'code.json');
    await writeFile(code, JSON.stringify(invitation));
    nodes[name] = {id, config, folder, code, api: `http://127.0.0.1:${apiPort}`};
  }
  const before = (await diagnostics()).runtime_id;
  await cli('eef', eefConfig, ['restart']);
  await until(async () => { const now = await diagnostics(); return now.initialized && now.runtime_id !== before; }, 'credentials applied');
  // The last eef node started is this PC's own, which the coordinator's page uses.
  for (const node of Object.values(nodes)) {
    await cli('eefn', node.config, ['modules', 'enable', 'eef.chat']);
    node.process = launch('eefn', ['--config', node.config, '--no-ui']);
    await until(async () => (await get(node.api + '/api/status')).node_id === node.id, 'eef node startup');
    await cli('eefn', node.config, ['connection', 'pair', '--code-file', node.code]);
    await until(async () => (await get(node.api + '/api/status')).connection?.state === 'connected', 'eef node connected');
  }
  const {mika, ploy, desk} = nodes;
  const chat = (node, command, status) => post(node.api + '/api/commands/chat', command, status);
  const state = node => chat(node, {operation: 'state'});
  const texts = async (node, conversation) => (await chat(node, {operation: 'messages', conversation}))
    .messages.filter(m => m.kind === 'text').map(m => m.text);
  const ready = (reply, count) => reply.people.filter(p => p.chat === 'ready' && p.online).length === count;
  for (const node of Object.values(nodes))
    await until(async () => ready(await state(node), 2), 'everyone sees everyone');
  assert.equal((await state(mika)).people.find(p => p.node_id === ploy.id).name, 'ploy');

  // A direct message, sent from the command line.
  const sent = await cli('eefn', mika.config, ['chat', 'send', `pc:${ploy.id}`, 'meet at nine', '--show']);
  await until(async () => (await texts(ploy, `pc:${mika.id}`)).includes('meet at nine'), 'direct message');
  await until(async () => (await chat(mika, {operation: 'messages', conversation: `pc:${ploy.id}`})).messages[0].state === 'delivered', 'delivery news');
  assert.deepEqual(await texts(desk, `pc:${mika.id}`), []);
  await chat(ploy, {operation: 'like', message: sent.message.id, on: true});
  await until(async () => (await chat(mika, {operation: 'messages', conversation: `pc:${ploy.id}`})).messages[0].likes.length === 1, 'like');

  // The coordinator's page writes as this PC's eef node.
  const through = command => post(base + '/api/commands/chat', command);
  assert.equal((await through({operation: 'state'})).node_id, desk.id);
  await through({operation: 'send', conversation: 'everyone', text: 'hello everyone'});
  for (const node of [mika, ploy]) await until(async () => (await texts(node, 'everyone')).includes('hello everyone'), 'channel');
  assert.equal((await cli('eef', eefConfig, ['chat', 'state'])).node_id, desk.id);

  // A room, from which one member is removed.
  const room = (await chat(mika, {operation: 'room_create', name: 'Friday surprise', members: [ploy.id, desk.id]})).conversation;
  await until(async () => (await state(ploy)).conversations.some(c => c.id === room), 'room arrives');
  await chat(ploy, {operation: 'send', conversation: room, text: 'secret plan'});
  await until(async () => (await texts(desk, room)).includes('secret plan'), 'room message');
  await chat(mika, {operation: 'room_set', conversation: room, members: [desk.id]});
  await until(async () => (await state(ploy)).conversations.find(c => c.id === room).left, 'removal arrives');
  await chat(mika, {operation: 'send', conversation: room, text: 'after ploy left'});
  await until(async () => (await texts(desk, room)).includes('after ploy left'), 'later room message');
  assert(!(await texts(ploy, room)).includes('after ploy left'));
  const refused = await chat(ploy, {operation: 'send', conversation: room, text: 'x'}, 409);
  assert.equal(refused.code, 'not_member');

  // Notices: only eef's own overlay gets the text; the stored list never has it.
  const notices = JSON.stringify(await get(ploy.api + '/api/v1/notifications'));
  assert(notices.includes('New message') && !SECRETS.some(text => notices.includes(text)));
  const drawn = await post(ploy.api + '/api/v1/notifications/deliver', {renderer: 'eef.tray-overlay'});
  assert(drawn.notices.some(n => n.private && n.body.startsWith('meet at nine')));

  // Other web pages cannot ask, and a missed message waits for a PC that is off.
  await post(mika.api + '/api/commands/chat', {operation: 'state'}, 403, {Origin: 'https://untrusted.example'});
  ploy.process.kill();
  await ploy.process.result;
  await until(async () => ready(await state(mika), 1), 'ploy seen as offline');
  const id = randomUUID();
  for (let n = 0; n < 2; n++)
    await chat(mika, {operation: 'send', conversation: `pc:${ploy.id}`, text: 'meet at nine again', client_id: id});
  await until(async () => (await readFile(join(await relayFolder(), 'chat-relay.json'), 'utf8')).includes(ploy.id), 'waiting at the coordinator');
  ploy.process = launch('eefn', ['--config', ploy.config, '--no-ui']);
  await until(async () => (await texts(ploy, `pc:${mika.id}`)).length === 2, 'delivered after a restart, once');

  // Turning chat off withdraws the PC.
  await cli('eefn', ploy.config, ['modules', 'disable', 'eef.chat']);
  await until(async () => (await state(mika)).people.find(p => p.node_id === ploy.id).chat === 'off', 'chat off is seen');
  assert.equal((await chat(ploy, {operation: 'messages', conversation: 'everyone'}, 409)).code, 'off');

  // Removing a PC takes effect at once: its card and what waits for it go.
  desk.process.kill();
  await desk.process.result;
  const last = await chat(mika, {operation: 'send', conversation: `pc:${desk.id}`, text: 'meet at nine, desk'});
  const relay = async () => readFile(join(await relayFolder(), 'chat-relay.json'), 'utf8');
  await until(async () => (await relay()).includes(last.message.id), 'waiting for the removed PC');
  await cli('eef', eefConfig, ['credentials', 'revoke', '--node', desk.id]);
  const cards = async () => Object.keys(JSON.parse(await relay()).cards);
  await until(async () => !(await cards()).includes(desk.id), 'the removed PC has no card');
  await until(async () => (await state(mika)).people.find(p => p.node_id === desk.id).chat === 'off', 'removal is seen');
  await until(async () => (await chat(mika, {operation: 'messages', conversation: `pc:${desk.id}`})).messages.at(-1).state === 'failed', 'not called delivered');

  // Nothing readable anywhere at the coordinator, nor on any PC's disk.
  const events = JSON.stringify([await get(base + '/api/events?limit=500'), await get(base + '/api/logs?limit=500'), await diagnostics()]);
  const output = children.filter(c => c.spawnargs.includes('--no-ui')).map(c => c.output).join('\n');
  for (const text of SECRETS) {
    assert(!events.includes(text), `the coordinator's API shows "${text}"`);
    assert(!output.includes(text), `a log shows "${text}"`);
  }
  for (const file of await files(scratch)) {
    const bytes = await readFile(file).catch(() => Buffer.alloc(0));
    for (const text of SECRETS) assert(!bytes.includes(text), `${file} holds "${text}"`);
  }
  assert(coordinator.pid);
  console.log(JSON.stringify({passed: true, test: 'chat'}));
} catch (error) {
  for (const child of children.filter(c => c.spawnargs.includes('--no-ui'))) console.error(child.output.slice(-3000));
  throw error;
} finally {
  for (const child of children) child.kill();
  await Promise.all(children.map(child => child.result.catch(() => {})));
  await rm(scratch, {recursive: true, force: true});
}

async function relayFolder() {
  const found = (await files(scratch)).find(file => file.endsWith('chat-relay.json'));
  return resolve(found, '..');
}
