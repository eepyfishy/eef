// Node chat with the real applications: one coordinator and three eef nodes on
// this PC, each with its own credential. Checks that messages arrive where
// they should, and that no text is in any file, API or log of the coordinator.
import {readLoopbackCoordinatorTemplate} from './local-test-network.mjs';
import assert from 'node:assert/strict';
import {mkdir, mkdtemp, readFile, readdir, rm, writeFile} from 'node:fs/promises';
import {resolve, join} from 'node:path';
import {spawn} from 'node:child_process';
import {createServer} from 'node:net';
import {randomBytes, randomUUID} from 'node:crypto';

const root = resolve(import.meta.dirname, '..');
await mkdir(join(root, '.validation'), {recursive: true});
const scratch = await mkdtemp(join(root, '.validation/chat-'));
const bin = resolve(process.env.EEF_TEST_BINARY_DIR || join(root, 'target/debug'));
const suffix = process.platform === 'win32' ? '.exe' : '';
const env = {...process.env, EEF_NODE_PSK: '', APPDATA: join(scratch, 'appdata'),
  EEF_DISCOVERY_DIR: join(scratch, 'discovery')};
const children = [];
const SECRETS = ['meet at nine', 'hello everyone', 'secret plan', 'Friday surprise', 'after ploy left', 'holiday-photo'];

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
async function until(check, label, describe) {
  const deadline = Date.now() + 45000;
  let last;
  while (Date.now() < deadline) {
    try { if (await check()) return; } catch (error) { last = error; }
    await new Promise(done => setTimeout(done, 150));
  }
  throw Error(`Timeout: ${label} ${last ?? ''} ${await describe?.().catch(String) ?? ''}`);
}
async function port() {
  const server = createServer();
  await new Promise(done => server.listen(0, '127.0.0.1', done));
  const {port} = server.address();
  await new Promise(done => server.close(done));
  return port;
}
// A failed fetch does not say which one it was.
async function request(url, options) {
  try { return await fetch(url, options); } catch (error) {
    const body = typeof options.body === 'string' ? options.body.slice(0, 200) : `${options.body?.length ?? 0} bytes`;
    throw Error(`${options.method ?? 'GET'} ${url} (${body}): ${error.cause?.code ?? error}`, {cause: error});
  }
}
async function post(url, body, status = 200, headers = {}) {
  const response = await request(url, {method: 'POST', body: JSON.stringify(body),
    headers: {'Content-Type': 'application/json', ...headers}, signal: AbortSignal.timeout(20000)});
  assert.equal(response.status, status, `${url} ${JSON.stringify(body)}`);
  return status === 403 ? null : response.json();
}
const get = async url => (await request(url, {signal: AbortSignal.timeout(5000)})).json();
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
    // Chat is on for a new node; nobody turns it on here.
    node.process = launch('eefn', ['--config', node.config, '--no-ui']);
    await until(async () => (await get(node.api + '/api/status')).node_id === node.id, 'eef node startup');
    await cli('eefn', node.config, ['connection', 'pair', '--code-file', node.code]);
    await until(async () => (await get(node.api + '/api/status')).connection?.state === 'connected', 'eef node connected');
  }
  const {mika, ploy, desk} = nodes;
  const chat = (node, command, status) => post(node.api + '/api/commands/chat', command, status);
  const state = node => chat(node, {operation: 'state'});
  // A new node shows direct messages and rooms on its screen, not the channel for everyone.
  for (const node of Object.values(nodes)) {
    assert.equal((await state(node)).settings.notices, 'direct');
    await chat(node, {operation: 'settings', changes: {notices: 'all'}});
  }
  const texts = async (node, conversation) => (await chat(node, {operation: 'messages', conversation}))
    .messages.filter(m => m.kind === 'text' && !m.deleted).map(m => m.text);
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

  // Files: from the command line, and from the coordinator's page.
  const plain = Buffer.concat(Array(60000).fill(Buffer.from('holiday-photo '))), received = join(scratch, 'received');
  await mkdir(received);
  const source = join(scratch, 'source.jpg');
  await writeFile(source, plain);
  assert((await state(ploy)).features.includes('files'));
  await chat(ploy, {operation: 'settings', changes: {files_to: received}});
  const file = async (node, conversation, message) => (await chat(node, {operation: 'messages', conversation}))
    .messages.find(m => m.id === message)?.file;
  const withFile = (await cli('eefn', mika.config, ['chat', 'send', `pc:${ploy.id}`, '--file', source, '--file-name', 'beach.jpg'])).message.id;
  await until(async () => (await file(ploy, `pc:${mika.id}`, withFile))?.state === 'offered', 'file offered');
  await cli('eefn', ploy.config, ['chat', 'file-save', withFile]);
  await until(async () => (await file(ploy, `pc:${mika.id}`, withFile)).state === 'saved', 'file saved');
  const saved = await file(ploy, `pc:${mika.id}`, withFile);
  assert.deepEqual([saved.name, saved.bytes, saved.path], ['beach.jpg', plain.length, join(received, 'beach.jpg')]);
  assert((await readFile(saved.path)).equals(plain));
  // Windows warns before opening it: it is marked as from another computer.
  const fromElsewhere = async path => process.platform !== 'win32'
    || /ZoneId=3/.test(await readFile(path + ':Zone.Identifier', 'utf8'));
  assert(await fromElsewhere(saved.path), 'a received file is marked as from another computer');
  const upload = async (url, body, status = 200, headers = {}) => {
    const response = await request(url + '/api/commands/chat/file', {method: 'POST', body, signal: AbortSignal.timeout(60000),
      headers: {'Content-Type': 'application/octet-stream', ...headers}});
    assert.equal(response.status, status, `upload to ${url}`);
    return status === 403 ? null : response.json();
  };
  // Small ones: another page's request is refused without reading the rest.
  const few = plain.subarray(0, 1000);
  await upload(mika.api, few, 403, {Origin: 'https://untrusted.example'});
  await upload(base, few, 403, {Origin: 'https://untrusted.example'});
  assert((await upload(base, Buffer.alloc(0), 400)).error);
  assert((await upload(base, Buffer.alloc(100 * 1024 * 1024 + 1), 400)).error);
  // A large file. Its sender goes away in the middle and comes back.
  const big = randomBytes(16 * 1024 * 1024);
  const {file: bigFile} = await upload(base, big);
  const bigId = (await through({operation: 'send', conversation: `pc:${ploy.id}`, text: '', file: bigFile, file_name: 'beach.jpg'})).message.id;
  const bigOne = () => file(ploy, `pc:${desk.id}`, bigId);
  await until(async () => (await bigOne())?.state === 'offered', 'large file offered');
  await chat(ploy, {operation: 'file_save', message: bigId});
  await until(async () => (await bigOne()).received > 0, 'large file under way');
  desk.process.kill();
  await desk.process.result;
  await until(async () => (await bigOne()).state === 'waiting', 'waits for the sender');
  assert.equal((await bigOne()).received < big.length, true);
  // Nothing half-finished has the file's name, and a cancel removes it.
  await chat(ploy, {operation: 'file_cancel', message: bigId});
  await until(async () => (await readdir(received)).length === 1, 'cancelled');
  assert.equal((await bigOne()).state, 'offered');
  await chat(ploy, {operation: 'file_save', message: bigId});
  await until(async () => (await bigOne()).state === 'waiting', 'waits again');
  desk.process = launch('eefn', ['--config', desk.config, '--no-ui']);
  await until(async () => (await bigOne()).state === 'saved', 'large file continues by itself');
  assert.equal((await bigOne()).path, join(received, 'beach (2).jpg'));
  assert((await readFile(join(received, 'beach (2).jpg'))).equals(big));
  await until(async () => ready(await state(desk), 2), 'desk is back');
  // Deleting the message deletes the sender's copy.
  const kept = async node => (await files(node.folder)).filter(path => /module-data.eef\.chat.files/.test(path)).length;
  assert.equal(await kept(mika), 1);
  await chat(mika, {operation: 'delete', message: withFile});
  assert.equal(await kept(mika), 0);
  // A file Windows would open by itself keeps its name but cannot run.
  await writeFile(source, '[InternetShortcut]\r\nURL=https://example.invalid/\r\n');
  const shortcut = (await cli('eefn', mika.config, ['chat', 'send', `pc:${ploy.id}`, '--file', source, '--file-name', 'test.url'])).message.id;
  await until(async () => (await file(ploy, `pc:${mika.id}`, shortcut))?.state === 'offered', 'shortcut offered');
  await cli('eefn', ploy.config, ['chat', 'file-save', shortcut]);
  await until(async () => (await file(ploy, `pc:${mika.id}`, shortcut)).state === 'saved', 'shortcut saved');
  assert.equal((await file(ploy, `pc:${mika.id}`, shortcut)).path, join(received, 'test.url.download'));
  assert(await fromElsewhere(join(received, 'test.url.download')));
  // A name Windows keeps for a device, with dots and spaces at the end, gets a safe name.
  await writeFile(source, plain);
  const device = (await cli('eefn', mika.config, ['chat', 'send', `pc:${ploy.id}`, '--file', source, '--file-name', 'CON. .'])).message.id;
  await until(async () => (await file(ploy, `pc:${mika.id}`, device))?.state === 'offered', 'device name offered');
  await cli('eefn', ploy.config, ['chat', 'file-save', device]);
  await until(async () => (await file(ploy, `pc:${mika.id}`, device)).state === 'saved', 'device name saved');
  assert.equal((await file(ploy, `pc:${mika.id}`, device)).path, join(received, '_CON'));
  assert((await readFile(join(received, '_CON'))).equals(plain));
  await rm(received, {recursive: true});
  await rm(source);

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
  await until(async () => (await texts(ploy, `pc:${mika.id}`)).filter(text => text === 'meet at nine again').length === 1, 'delivered after a restart, once');

  // Turning chat off withdraws the PC. A failure says which side did not follow.
  const chatNow = async () => JSON.stringify({ploy: await state(ploy), mika: {problem: (await state(mika)).problem},
    cards: Object.keys(JSON.parse(await readFile(join(await relayFolder(), 'chat-relay.json'), 'utf8')).cards), ids: {mika: mika.id, ploy: ploy.id}});
  await cli('eefn', ploy.config, ['modules', 'disable', 'eef.chat']);
  await until(async () => (await state(mika)).people.find(p => p.node_id === ploy.id).chat === 'off', 'chat off is seen', chatNow);
  assert.equal((await chat(ploy, {operation: 'messages', conversation: 'everyone'}, 409)).code, 'off');
  // Also when it is turned off while its eef node does not run.
  await cli('eefn', ploy.config, ['modules', 'enable', 'eef.chat']);
  await until(async () => (await state(mika)).people.find(p => p.node_id === ploy.id).chat === 'ready', 'chat on is seen');
  ploy.process.kill();
  await ploy.process.result;
  await cli('eefn', ploy.config, ['modules', 'disable', 'eef.chat']);
  ploy.process = launch('eefn', ['--config', ploy.config, '--no-ui']);
  await until(async () => (await state(mika)).people.find(p => p.node_id === ploy.id).chat === 'off', 'chat off is seen after a start', chatNow);

  // Removing a PC takes effect at once: its card and what waits for it go.
  // A file it was sending is dropped, and nothing half-finished is left.
  const unfinished = join(scratch, 'unfinished');
  await mkdir(unfinished, {recursive: true});
  await chat(mika, {operation: 'settings', changes: {files_to: unfinished}});
  // Straight to desk: the coordinator's page now uses ploy, started last.
  const {file: lastFile} = await upload(desk.api, big);
  const lastId = (await chat(desk, {operation: 'send', conversation: `pc:${mika.id}`, text: '', file: lastFile, file_name: 'last.bin'})).message.id;
  const lastOne = () => file(mika, `pc:${desk.id}`, lastId);
  await until(async () => (await lastOne())?.state === 'offered', 'last file offered');
  await chat(mika, {operation: 'file_save', message: lastId});
  await until(async () => (await lastOne()).received > 0, 'last file under way');
  desk.process.kill();
  await desk.process.result;
  await until(async () => (await lastOne()).state === 'waiting', 'last file waits for the sender');
  const last = await chat(mika, {operation: 'send', conversation: `pc:${desk.id}`, text: 'meet at nine, desk'});
  const relay = async () => readFile(join(await relayFolder(), 'chat-relay.json'), 'utf8');
  await until(async () => (await relay()).includes(last.message.id), 'waiting for the removed PC');
  await cli('eef', eefConfig, ['credentials', 'revoke', '--node', desk.id]);
  const cards = async () => Object.keys(JSON.parse(await relay()).cards);
  await until(async () => !(await cards()).includes(desk.id), 'the removed PC has no card');
  await until(async () => (await state(mika)).people.find(p => p.node_id === desk.id).chat === 'off', 'removal is seen');
  await until(async () => !['waiting', 'saving', 'saved'].includes((await lastOne())?.state), 'the removed PC\'s file is dropped',
    async () => JSON.stringify(await lastOne()));
  await until(async () => (await readdir(unfinished)).length === 0, 'no part is left', async () => JSON.stringify(await readdir(unfinished)));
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
