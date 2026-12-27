// A module's shared store with the real applications: one coordinator and
// three eef nodes on this PC, each with a small sandboxed module that keeps
// notes (tools/shared-store-helper.rs). Two nodes are the owner's own and end up
// with the same notes; the borrowed one gets none.
import {readLoopbackCoordinatorTemplate} from './local-test-network.mjs';
import assert from 'node:assert/strict';
import {mkdir, mkdtemp, readFile, readdir, rename, rm, writeFile} from 'node:fs/promises';
import {resolve, join} from 'node:path';
import {execFileSync, spawn} from 'node:child_process';
import {createServer} from 'node:net';
import {createHash, randomUUID} from 'node:crypto';
import {crc32} from 'node:zlib';

const root = resolve(import.meta.dirname, '..');
await mkdir(join(root, '.validation'), {recursive: true});
const scratch = await mkdtemp(join(root, '.validation/store-'));
const bin = resolve(process.env.EEF_TEST_BINARY_DIR || join(root, 'target/debug'));
const suffix = process.platform === 'win32' ? '.exe' : '';
const env = {...process.env, EEF_NODE_PSK: '', APPDATA: join(scratch, 'appdata'),
  EEF_DISCOVERY_DIR: join(scratch, 'discovery')};
const children = [];
const SECRETS = ['likes tea', 'works at night', 'favourite-drink', 'only once', 'while away', 'after borrowing', 'someone private', 'asked a friend'];
const MODULE = 'someone.memory';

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
async function until(check, label, describe, limit = 45000) {
  const deadline = Date.now() + limit;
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
    throw Error(`${url}: ${error.cause?.code ?? error}`, {cause: error});
  }
}
const get = async url => (await request(url, {signal: AbortSignal.timeout(5000)})).json();
async function files(directory) {
  const found = [];
  for (const entry of await readdir(directory, {withFileTypes: true, recursive: true}))
    if (entry.isFile()) found.push(join(entry.parentPath, entry.name));
  return found;
}

// A plain zip without compression.
function zip(files) {
  const parts = [], directory = [];
  let offset = 0;
  for (const [name, data] of files) {
    const label = Buffer.from(name), common = Buffer.alloc(26);
    common.writeUInt16LE(20, 0); common.writeUInt16LE(0x21, 8); common.writeUInt32LE(crc32(data), 10);
    common.writeUInt32LE(data.length, 14); common.writeUInt32LE(data.length, 18); common.writeUInt16LE(label.length, 22);
    const local = Buffer.concat([Buffer.from([0x50, 0x4b, 3, 4]), common, label, data]);
    const tail = Buffer.alloc(14);
    tail.writeUInt32LE((0o100755 << 16) >>> 0, 6); tail.writeUInt32LE(offset, 10);
    directory.push(Buffer.concat([Buffer.from([0x50, 0x4b, 1, 2, 20, 3]), common, tail, label]));
    parts.push(local);
    offset += local.length;
  }
  const central = Buffer.concat(directory), end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0); end.writeUInt16LE(files.length, 8); end.writeUInt16LE(files.length, 10);
  end.writeUInt32LE(central.length, 12); end.writeUInt32LE(offset, 16);
  return Buffer.concat([...parts, central, end]);
}

try {
  // The module, stated as sandboxed, with a line to eefn.
  const program = join(scratch, 'helper' + suffix), command = 'bin/helper' + suffix;
  execFileSync('rustc', ['--edition', '2024', '-C', 'target-feature=+crt-static', '-o', program,
    join(root, 'tools/shared-store-helper.rs')], {stdio: 'inherit'});
  const engine = (await readFile(join(root, 'Cargo.toml'), 'utf8')).match(/^version\s*=\s*"([^"]+)"/m)[1];
  const manifest = {schema_version: 1, id: MODULE, version: '1.0.0', kind: 'runtime', description: 'Keeps notes for a test',
    min_engine: engine, level: 'sandboxed', permissions: ['status', 'jobs', 'models'], service: {command, args: ['{data}'], restart: 'always', link: true}};
  const archive = join(scratch, 'memory.zip');
  const packed = zip([['module.json', Buffer.from(JSON.stringify(manifest))], [command, await readFile(program)]]);
  await writeFile(archive, packed);
  const sha256 = createHash('sha256').update(packed).digest('hex');

  const [webPort, gatewayPort] = [await port(), await port()];
  const base = `http://127.0.0.1:${webPort}`, eefConfig = join(scratch, 'coordinator', 'eef.yaml');
  await mkdir(join(scratch, 'coordinator'));
  await writeFile(eefConfig, (await readLoopbackCoordinatorTemplate())
    .replace('port: 51334', `port: ${webPort}`).replace('port: 51335', `port: ${gatewayPort}`)
    .replace('policy: prompt', 'policy: off'));
  launch('eef', ['--config', eefConfig, '--database', join(scratch, 'coordinator', 'eef.db'), '--no-brain', '--no-ui'],
    {EEF_NODE_PSK: randomUUID()});
  const diagnostics = () => get(base + '/api/diagnostics');
  await until(async () => (await diagnostics()).initialized, 'coordinator startup');

  const nodes = {};
  for (const name of ['mika', 'desk', 'lent']) {
    const folder = join(scratch, name), config = join(folder, 'config.json'), apiPort = await port();
    await mkdir(folder);
    const id = (await cli('eefn', config, ['network', 'set', '--name', name])).node_id;
    await writeFile(config, JSON.stringify({node_id: id, name, psk: '', endpoints: [], auto_local: false, local_pairing: false,
      dashboard: {enabled: true, host: '127.0.0.1', port: apiPort}, permissions: {remote_updates: false},
      models: {provider: 'llamacpp', llamacpp: {slots: []}}, update: {policy: 'off'}}));
    const invitation = await cli('eef', eefConfig, ['credentials', 'provision', '--node', id, '--address', `127.0.0.1:${gatewayPort}`]);
    const code = join(folder, 'code.json');
    await writeFile(code, JSON.stringify(invitation));
    nodes[name] = {id, name, config, code, apiPort, api: `http://127.0.0.1:${apiPort}`,
      files: join(folder, 'module-data', MODULE, 'files')};
  }
  const before = (await diagnostics()).runtime_id;
  await cli('eef', eefConfig, ['restart']);
  await until(async () => { const now = await diagnostics(); return now.initialized && now.runtime_id !== before; }, 'credentials applied');
  const trust = (node, how) => cli('eef', eefConfig, ['nodes', 'trust', '--node', node.id, how]);
  const {mika, desk, lent} = nodes;
  await trust(mika, '--owned');
  await trust(desk, '--owned');
  await trust(lent, '--borrowed');
  const start = async node => {
    node.process = launch('eefn', ['--config', node.config, '--no-ui']);
    await until(async () => (await get(node.api + '/api/status')).node_id === node.id, 'eef node startup');
  };
  const connected = node => until(async () => (await get(node.api + '/api/status')).connection?.state === 'connected', 'eef node connected');
  for (const node of Object.values(nodes)) {
    await cli('eefn', node.config, ['modules', 'install', archive, '--sha256', sha256]);
    await start(node);
    await cli('eefn', node.config, ['connection', 'pair', '--code-file', node.code]);
    await connected(node);
  }

  // One line through the helper of a node: it answers from inside its sandbox.
  const line = async (node, text, limit) => {
    const answer = join(node.files, 'answer');
    await until(async () => { await writeFile(join(node.files, 'next'), text); return true; }, 'helper folder');
    await rename(join(node.files, 'next'), join(node.files, 'ask'));
    let reply;
    await until(async () => { reply = await readFile(answer, 'utf8'); await rm(answer); return true; }, `helper of ${node.name} answers`,
      async () => JSON.stringify(await cli('eefn', node.config, ['modules', 'services'])), limit);
    return reply;
  };
  let id = 0;
  const call = async (node, name, params) => {
    const reply = JSON.parse(await line(node, JSON.stringify({id: ++id, call: name, params})));
    assert.equal(reply.id, id);
    assert.equal(reply.error, undefined, `${name}: ${reply.error}`);
    return reply.result;
  };
  const add = (node, text) => call(node, 'store.add', {kind: 'fact', data: text});
  const notes = async node => (await call(node, 'store.notes', {limit: 100})).notes.map(note => note.change.data);
  const same = (node, wanted, label, limit) => until(async () => {
    const found = await notes(node);
    assert.deepEqual(found.toSorted(), wanted.toSorted());
    return true;
  }, label, undefined, limit);

  // Written on one, there on the other, both ways.
  const once = (await add(mika, 'only once')).note;
  await call(mika, 'store.set', {name: 'favourite-drink', data: 'likes tea'});
  await same(desk, ['only once'], 'a note reaches the other node');
  await until(async () => (await call(desk, 'store.get', {name: 'favourite-drink'})).data === 'likes tea', 'a value reaches the other node');
  const started = Date.now();
  await add(desk, 'works at night');
  await same(mika, ['only once', 'works at night'], 'and the other way');
  const took = Date.now() - started;
  assert(took < 15000, `a change is announced, not only found by looking once a minute: ${took} ms`);

  // Each program hears that the other node wrote something, and a moment one of
  // them asked for comes to exactly one of them.
  const events = async node => (await readFile(join(node.files, 'events'), 'utf8').catch(() => ''))
    .split('\n').filter(Boolean).map(text => JSON.parse(text));
  for (const node of [mika, desk])
    await until(async () => (await events(node)).some(e => e.event === 'store' && e.person === null), `${node.name} hears of news`);
  const at = Date.now() + 4000;
  await call(desk, 'wake.at', {name: 'reminder', at_ms: at});
  const reminders = async () => [...await events(mika), ...await events(desk)].filter(e => e.event === 'time');
  await until(async () => (await reminders()).length > 0, 'the moment comes');
  assert(Date.now() >= at, 'not before its time');
  await new Promise(done => setTimeout(done, 4000));
  assert.deepEqual(await reminders(), [{event: 'time', person: null, name: 'reminder', at_ms: at}]);

  // Its page is on this PC, through the coordinator's address too, and says what the person did there.
  const views = async (url, command) => {
    const reply = await request(url + '/api/commands/module-views', {method: 'POST', headers: {'content-type': 'application/json'}, body: JSON.stringify(command), signal: AbortSignal.timeout(40000)});
    return {status: reply.status, ...await reply.json()};
  };
  await call(mika, 'page.show', {title: 'Memory', blocks: [{type: 'text', text: 'someone private'}, {type: 'ask', name: 'say', label: 'Write', button: 'Send'}]});
  assert.deepEqual((await views(mika.api, {operation: 'list'})).pages.map(page => page.title), ['Memory']);
  const page = await views(mika.api, {operation: 'show', module: MODULE});
  assert.equal(page.view.blocks[0].text, 'someone private');
  assert.deepEqual((await views(desk.api, {operation: 'list'})).pages, [], 'a page is only where its program shows it');
  const newer = views(mika.api, {operation: 'show', module: MODULE, after: page.revision});
  await call(mika, 'page.show', {title: 'Memory', blocks: []});
  assert.deepEqual((await newer).view.blocks, []);
  assert.equal((await views(mika.api, {operation: 'do', module: MODULE, name: 'say', value: 'hello there'})).sent, true);
  await until(async () => (await events(mika)).some(e => e.event === 'page' && e.name === 'say' && e.value === 'hello there'), 'the program hears what was written');
  const through = await views(base, {operation: 'list'});
  assert.equal(through.status, 200, JSON.stringify(through));
  // How the nodes are: only after a yes, only the owner's own, and only figures.
  const statuses = async node => (await events(node)).filter(e => e.event === 'status');
  assert.deepEqual(await statuses(mika), []);
  for (const node of [mika, lent]) await cli('eefn', node.config, ['modules', 'permit', MODULE, 'status']);
  await until(async () => (await statuses(mika)).length > 0, 'the program hears how the nodes are');
  const seen = (await statuses(mika))[0];
  assert.deepEqual(seen.nodes.map(node => node.name).sort(), ['desk', 'mika']);
  const own = seen.nodes.find(node => node.name === 'mika');
  assert.equal(own.connected, true);
  assert(own.ram_total_bytes > 0 && own.disks.length > 0 && own.disks.every(disk => disk.free_bytes <= disk.total_bytes), JSON.stringify(own));
  assert.equal(own.specs ?? own.telemetry ?? own.modules, undefined);

  // Work it asks for waits for the owner, also when a role allows work; it hears how that ends.
  const looks = {title: 'Look at the desk', why: 'someone asked how it is', parts: [{part: 'look', node: desk.id, capability: 'system.info', action: 'run'}]};
  const asks = async (node, params) => JSON.parse(await line(node, JSON.stringify({id: ++id, call: 'job.propose', params})));
  assert.match((await asks(mika, looks)).error, /not allowed yet/);
  for (const node of [mika, lent]) await cli('eefn', node.config, ['modules', 'permit', MODULE, 'jobs']);
  assert.match((await asks(lent, looks)).error, /does not do that/);
  assert.match((await asks(mika, {...looks, parts: [{...looks.parts[0], node: lent.id}]})).error, /does not do that/);
  await cli('eef', eefConfig, ['roles', 'set', 'everyone', 'work', 'allow']);
  const graphs = async (...args) => (await cli('eef', eefConfig, ['graphs', ...args])).graphs;
  const ends = async (job, state) => { let found; await until(async () => (found = (await events(mika)).find(e => e.event === 'job' && e.job === job && e.state === state)), `the program hears ${state}`); return found; };
  const yes = (await asks(mika, looks)).result.job;
  await new Promise(done => setTimeout(done, 4000));
  const [waits] = await graphs('show');
  assert.equal(waits.status, 'proposed', 'a role does not say yes for a program');
  assert.deepEqual([waits.asked.module_id, waits.asked.node_id, waits.asked.title], [MODULE, mika.id, 'Look at the desk']);
  assert.deepEqual(waits.parts[0].params, {});
  await cli('eef', eefConfig, ['graphs', 'approve', '--graph', waits.graph_id]);
  const done = await ends(yes, 'succeeded');
  assert(done.parts[0].part === 'look' && done.parts[0].data, JSON.stringify(done));
  const no = (await asks(mika, looks)).result.job, refused = (await graphs('show')).find(g => g.status === 'proposed');
  await cli('eef', eefConfig, ['graphs', 'withdraw', '--graph', refused.graph_id]);
  assert.equal((await ends(no, 'refused')).parts, undefined);
  await cli('eef', eefConfig, ['roles', 'set', 'everyone', 'work', 'no']);
  assert((await asks(mika, looks)).error, 'a node that may not ask cannot through its program');
  await cli('eef', eefConfig, ['roles', 'set', 'everyone', 'work', 'ask']);

  // The lists: what a node's programs may ask of others, and what may be done on a node.
  const LOOK = 'system.info', rule = (who, choice) => cli('eef', eefConfig, ['commands', 'set', who, MODULE, LOOK, choice]);
  const there = async choice => {
    await cli('eefn', desk.config, ['modules', 'command', MODULE, LOOK, choice]);
    await until(async () => { const list = await cli('eef', eefConfig, ['commands', 'list']); return (list.nodes.find(n => n.node_id === desk.id)?.on_it?.modules?.[MODULE]?.[LOOK] ?? 'ask') === choice; }, `the coordinator hears that ${LOOK} is ${choice} there`);
  };
  const openTo = async node => Object.fromEntries((await call(node, 'job.commands', {})).nodes.map(n => [n.node, n.commands[LOOK]]));
  // The coordinator knows by itself which nodes have a module that may ask.
  await until(async () => {
    const {modules} = await cli('eef', eefConfig, ['commands', 'list']);
    return [mika, desk, lent].every(n => modules[MODULE]?.includes(n.id));
  }, 'the coordinator hears which nodes have a module that may ask');
  assert.deepEqual(await openTo(mika), {[mika.id]: 'ask', [desk.id]: 'ask'});
  assert.deepEqual(await openTo(lent), {}, 'a borrowed node learns nothing');
  await rule('everyone', 'allow');
  assert.equal((await openTo(mika))[desk.id], 'ask', 'the other node has not agreed');
  await there('allow');
  assert.equal((await openTo(mika))[desk.id], 'allow');
  const alone = await ends((await asks(mika, looks)).result.job, 'succeeded');
  assert(alone.parts[0].data, 'both lists say yes, so nobody is asked');
  assert.match((await asks(lent, looks)).error, /does not do that/, 'a yes for every node is not one for a borrowed node');
  await rule(`node:${lent.id}`, 'ask');
  assert.deepEqual(await openTo(lent), {[desk.id]: 'ask', [mika.id]: 'ask'});
  assert((await asks(lent, looks)).result.job);
  const fromLent = (await graphs('show')).find(g => g.status === 'proposed');
  assert.equal(fromLent.asked.node_id, lent.id);
  await cli('eef', eefConfig, ['graphs', 'withdraw', '--graph', fromLent.graph_id]);
  await there('off');
  for (const node of [mika, lent]) assert.match((await asks(node, looks)).error, /does not do that/);
  const {refused: tries} = await cli('eef', eefConfig, ['commands', 'list']);
  assert(tries.find(t => t.node_id === lent.id && t.command === LOOK).count >= 3, JSON.stringify(tries));
  await there('ask');
  await rule('everyone', 'unset');
  await cli('eef', eefConfig, ['commands', 'sync', lent.id]);
  assert.deepEqual(await openTo(lent), {});

  // It may not think with a model before someone says yes.
  assert.match(JSON.parse(await line(mika, JSON.stringify({id: ++id, call: 'model.run', params: {messages: [{role: 'user', content: 'hello'}]}}))).error, /not allowed yet/);

  // A node without a model asks one that lends its own, once both people chose
  // that. There is no model here, so what comes back is what that node says.
  const thinks = async (node, limit) => JSON.parse(await line(node, JSON.stringify({id: ++id, call: 'model.run',
    params: {messages: [{role: 'user', content: 'asked a friend'}], waited_for: true}}), limit)).error;
  const lend = (node, ...args) => cli('eefn', node.config, ['lend', ...args]);
  await cli('eefn', lent.config, ['modules', 'permit', MODULE, 'models']);
  assert.match(await thinks(lent), /no model on this PC can answer now/, 'by itself it asks nobody else');
  await lend(lent, 'from', mika.id);
  assert.match(await thinks(lent), /off or not connected/);
  await lend(mika, 'to', desk.id);
  await new Promise(done => setTimeout(done, 8000));
  assert.match(await thinks(lent), /off or not connected/, 'only whom the person there named');
  const lends = await lend(mika, 'to', lent.id);
  assert.deepEqual([lends.lends_to, lends.asks], [[desk.id, lent.id].sort(), null]);
  let said;
  await until(async () => /the PC with the model says: .*model/.test(said = await thinks(lent)), 'the other node answers', async () => said);
  // The network's no goes before what the two people chose.
  const mayAsk = choice => cli('eef', eefConfig, ['roles', 'set', 'everyone', 'ask_models', choice]);
  await mayAsk('no');
  assert.match(await thinks(lent), /has not let you use it/, 'a role can stop it');
  await mayAsk('unset');
  assert.match(await thinks(lent), /the PC with the model says/, 'and let it go on');
  await lend(mika, 'to', lent.id, '--off');
  assert.match(await thinks(lent), /has not let you use it/, 'a no comes at once');
  await until(async () => /off or not connected/.test(said = await thinks(lent)), 'and not when it is taken back', async () => said);
  await lend(lent, 'from', mika.id, '--off');

  // A friend joins with an invite that lets them ask the model of the node that made it.
  const {invite} = await lend(mika, 'invite', '--label', 'a friend');
  assert.equal(JSON.parse(Buffer.from(invite.code, 'base64')).model_from, mika.id);
  const place = join(scratch, 'friend'), friend = {name: 'friend', config: join(place, 'config.json'), files: join(place, 'module-data', MODULE, 'files')};
  await mkdir(place);
  friend.id = (await cli('eefn', friend.config, ['network', 'set', '--name', 'friend'])).node_id;
  const friendPort = await port();
  friend.api = `http://127.0.0.1:${friendPort}`;
  await writeFile(friend.config, JSON.stringify({node_id: friend.id, name: 'friend', psk: '', endpoints: [], auto_local: false, local_pairing: false,
    dashboard: {enabled: true, host: '127.0.0.1', port: friendPort}, permissions: {remote_updates: false},
    models: {provider: 'llamacpp', llamacpp: {slots: []}}, update: {policy: 'off'}}));
  await cli('eefn', friend.config, ['modules', 'install', archive, '--sha256', sha256]);
  await start(friend);
  await writeFile(join(place, 'invite'), invite.code);
  const joined = await cli('eefn', friend.config, ['connection', 'join', '--code-file', join(place, 'invite'), '--ask-model']);
  assert.equal(joined.asks_model_of, mika.id);
  await connected(friend);
  await cli('eefn', friend.config, ['modules', 'permit', MODULE, 'models']);
  // Its helper starts again after joining, and a question to the one before gets no answer.
  await until(async () => /the PC with the model says: .*model/.test(said = await thinks(friend, 10000)), 'the friend may ask', async () => said);
  assert.deepEqual((await lend(mika, 'show')).lends_to, [desk.id, friend.id].sort(), 'and nobody else was let in');
  const trusted = (await cli('eef', eefConfig, ['nodes', 'show'])).nodes.find(n => n.node_id === friend.id);
  assert.equal(trusted.trust, 'borrowed', 'a friend is a guest');
  friend.process.kill();
  await friend.process.result;

  // Forgotten on one, gone on both.
  await call(desk, 'store.forget', {note: once});
  await same(mika, ['works at night'], 'forgetting reaches the other node');

  // One is off meanwhile and catches up when it is back.
  desk.process.kill();
  await desk.process.result;
  await add(mika, 'while away');
  await start(desk);
  await connected(desk);
  await same(desk, ['works at night', 'while away'], 'it catches up');

  // Someone's own store: known on both nodes, apart from the rest, and removed on both.
  const {person} = await call(mika, 'people.add', {});
  await call(mika, 'store.add', {person, kind: 'fact', data: 'someone private'});
  const theirs = async node => (await call(node, 'store.notes', {person, limit: 10})).notes.map(note => note.change.data);
  await until(async () => (await call(desk, 'people.list', {})).people.includes(person), 'the person is known on the other node');
  await until(async () => (await theirs(desk)).includes('someone private'), 'with what belongs to them');
  await same(desk, ['works at night', 'while away'], 'and only there');
  const folder = node => files(join(node.files, '..', 'people')).catch(() => []);
  assert((await folder(desk)).length > 0);
  await call(desk, 'people.remove', {person});
  for (const node of [mika, desk])
    await until(async () => (await folder(node)).length === 0, `nothing of them is left on ${node.name}`);

  // The borrowed node has the module, and none of it.
  assert.deepEqual(await notes(lent), []);
  assert.deepEqual(await statuses(lent), [], 'a borrowed node does not learn how the owner\'s nodes are');
  // One that is no longer the owner's own hears nothing new.
  await trust(desk, '--borrowed');
  await add(mika, 'after borrowing');
  await new Promise(done => setTimeout(done, 5000));
  await same(desk, ['works at night', 'while away'], 'it keeps what it had');
  await trust(desk, '--owned');
  // It looks once a minute.
  await same(desk, ['works at night', 'while away', 'after borrowing'], 'and hears it once it is the owner\'s own again', 90000);

  // A node says that it restarts before it goes.
  const announced = async () => (await get(base + '/api/events?after_seq=0&topics=node.leaving&limit=100')).events
    .filter(e => e.data.node_id === lent.id).map(e => [e.data.why, e.data.in_s]);
  assert.deepEqual(await announced(), []);
  await cli('eefn', lent.config, ['restart', '--wait-seconds', '20']);
  await connected(lent);
  assert.deepEqual(await announced(), [['restart', 0]], 'the restart was announced once');
  const back = (await get(base + '/api/status')).world.devices.find(d => d.node_id === lent.id);
  assert.equal(back.leaving, undefined, 'and is over when it is back');
  // The tray says it when Windows ends, and the coordinator when it restarts.
  assert.equal((await request(lent.api + '/api/session-ends', {method: 'POST', signal: AbortSignal.timeout(5000)})).status, 200);
  await until(async () => (await announced()).some(([why]) => why === 'windows'), 'the end of Windows is announced');
  const heard = async () => (await get(lent.api + '/api/status')).coordinator_leaving_ms;
  assert.equal(await heard(), null);
  await cli('eef', eefConfig, ['restart']);
  await until(async () => Number.isFinite(await heard()), 'the node hears that the coordinator restarts');
  await connected(lent);
  await until(async () => (await heard()) === null, 'and that it is back');
  for (const node of [mika, desk]) await connected(node);

  // The sandbox: no way to this PC's ports, only the line.
  if (process.platform === 'win32')
    assert.equal(await line(mika, `connect 127.0.0.1:${mika.apiPort}`), 'refused');

  // Nothing readable in any API, log or file outside the module's own folder.
  const logged = await get(base + '/api/events?after_seq=0&limit=500');
  assert(logged.events.length > 0);
  const shown = JSON.stringify([logged, await get(base + '/api/logs?limit=500'), await diagnostics()]);
  const output = children.filter(c => c.spawnargs.includes('--no-ui')).map(c => c.output).join('\n');
  for (const text of SECRETS) {
    assert(!shown.includes(text), `the coordinator's API shows "${text}"`);
    assert(!output.includes(text), `a log shows "${text}"`);
  }
  for (const file of await files(scratch)) {
    const bytes = await readFile(file).catch(() => Buffer.alloc(0));
    for (const text of SECRETS) assert(!bytes.includes(text), `${file} holds "${text}"`);
  }
  console.log(JSON.stringify({passed: true, test: 'shared-store', change_seen_ms: took}));
} catch (error) {
  for (const child of children.filter(c => c.spawnargs.includes('--no-ui'))) console.error(child.output.slice(-3000));
  throw error;
} finally {
  for (const child of children) child.kill();
  await Promise.all(children.map(child => child.result.catch(() => {})));
  await rm(scratch, {recursive: true, force: true, maxRetries: 10, retryDelay: 300});
}
