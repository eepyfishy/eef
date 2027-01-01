// The backup coordinator (docs/BACKUP-COORDINATOR.md) with the real
// applications on one PC: a main coordinator, a backup and two eef nodes that
// are paired with both, each by its own credential. No model. It checks:
// - a short outage: both eef nodes use the backup and return by themselves;
// - a takeover by hand while the main is down, with a job on the main;
// - jobs on the backup during the outage;
// - the old main, started again, gets no eef node and runs nothing again;
// - handing back, without a restart of the backup, which stands in again at
//   the next outage;
// - an automatic takeover: never while the main works or for a minority of
//   the witnesses, once per outage, and also after a handback;
// - chat waits during the outage and arrives afterwards;
// - of several backups, every node uses the one with the highest priority;
// - a node that cannot reach the main comes to it through the backup;
// - the backup keeps the main's setup, and a node removed there cannot use it.
import {readLoopbackCoordinatorTemplate, coordinatorTemplatePorts} from './local-test-network.mjs';
import assert from 'node:assert/strict';
import {mkdir, mkdtemp, readFile, rm, writeFile} from 'node:fs/promises';
import {dirname, join, resolve} from 'node:path';
import {spawn} from 'node:child_process';
import {createServer} from 'node:net';
import {randomUUID} from 'node:crypto';

const root = resolve(import.meta.dirname, '..');
await mkdir(join(root, '.validation'), {recursive: true});
const scratch = await mkdtemp(join(root, '.validation/failover-'));
const bin = resolve(process.env.EEF_TEST_BINARY_DIR || join(root, 'target/debug'));
const suffix = process.platform === 'win32' ? '.exe' : '';
const children = [], observed = {};
const sleep = ms => new Promise(done => setTimeout(done, ms));

function launch(name, args, extra = {}) {
  const env = {...process.env, EEF_NODE_PSK: '', APPDATA: join(scratch, 'appdata'),
    EEF_DISCOVERY_DIR: join(scratch, 'discovery'), ...extra};
  // A coordinator keeps data under its working directory, so each has its own.
  const child = spawn(join(bin, name + suffix), args, {cwd: dirname(args[1]), windowsHide: true, env, stdio: ['ignore', 'pipe', 'pipe']});
  child.name = `${name} ${args[1]}`;
  child.out = child.errors = '';
  child.stdout.on('data', data => child.out += data);
  child.stderr.on('data', data => child.errors += data);
  child.result = new Promise((done, fail) => {
    child.on('error', fail);
    child.on('close', code => done(code));
  });
  children.push(child);
  return child;
}
// A hard kill, like a crash or a power loss.
async function kill(child) {
  child.kill('SIGKILL');
  await child.result;
}
async function cli(name, config, args) {
  const child = launch(name, ['--config', config, '--json', ...args]);
  const timer = setTimeout(() => child.kill(), 30000);
  const code = await child.result;
  clearTimeout(timer);
  assert.equal(code, 0, `${name} ${args.join(' ')}: ${child.errors}${child.out}`);
  return child.out ? JSON.parse(child.out) : null;
}
async function until(check, label, ms = 45000) {
  const started = Date.now();
  let last;
  while (Date.now() - started < ms) {
    try { if (await check()) return Date.now() - started; } catch (error) { last = error; }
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
async function get(url) {
  const response = await fetch(url, {signal: AbortSignal.timeout(5000)});
  assert(response.ok, url);
  return response.json();
}
const step = text => console.log('Failover: ' + text);

async function newCoordinator(name, priority = 100) {
  const folder = join(scratch, name), config = join(folder, 'eef.yaml');
  const web = await port(), gateway = await port();
  await mkdir(folder);
  await writeFile(config, coordinatorTemplatePorts(await readLoopbackCoordinatorTemplate(), web, gateway)
    .replace('policy: prompt', 'policy: off').replace('id: ""', `id: "${name}"`).replace('priority: 100', `priority: ${priority}`));
  const api = `http://127.0.0.1:${web}`, key = randomUUID();
  const it = {
    name, folder, config, gateway, api,
    eef: (...args) => cli('eef', config, args),
    async start() {
      it.process = launch('eef', ['--config', config, '--database', join(folder, 'eef.db'), '--no-brain', '--no-ui'], {EEF_NODE_PSK: key});
      await until(async () => (await get(api + '/api/diagnostics')).initialized, name + ' starts');
    },
    epoch: () => it.eef('coordinator', 'status'),
    async takeOver() {
      const {epoch} = await it.epoch();
      return it.eef('coordinator', 'takeover', '--expected-epoch', String(epoch), '--yes');
    },
    graph: async id => (await it.eef('graphs', 'show', '--graph', id)).graphs[0],
    async run(id, part) {
      const spec = join(folder, id + '.json');
      await writeFile(spec, JSON.stringify({parts: [{part_id: 'part', capability: 'system.info', action: 'run',
        max_execution_ms: 5000, yield_to_user: false, ...part}]}));
      await it.eef('graphs', 'propose', '--graph', id, '--spec', '@' + spec);
      await it.eef('graphs', 'approve', '--graph', id);
    },
  };
  return it;
}

async function newNode(name) {
  const folder = join(scratch, name), config = join(folder, 'config.json'), apiPort = await port();
  await mkdir(folder);
  const {node_id: id} = await cli('eefn', config, ['network', 'set', '--name', name]);
  await writeFile(config, JSON.stringify({node_id: id, name, psk: '', endpoints: [], auto_local: false, local_pairing: false,
    heartbeat_seconds: 0.5, dashboard: {enabled: true, host: '127.0.0.1', port: apiPort}, permissions: {remote_updates: false},
    models: {provider: 'llamacpp', llamacpp: {slots: []}}, update: {policy: 'off'}}));
  const api = `http://127.0.0.1:${apiPort}`;
  return {
    name, id, config, folder,
    async start(extra) {
      this.process = launch('eefn', ['--config', config, '--no-ui'], extra);
      await until(async () => (await get(api + '/api/status')).node_id === id, name + ' starts');
    },
    connection: async () => (await get(api + '/api/status')).connection,
    async chat(command) {
      const response = await fetch(api + '/api/commands/chat', {method: 'POST', body: JSON.stringify(command),
        headers: {'Content-Type': 'application/json'}, signal: AbortSignal.timeout(20000)});
      assert(response.ok, JSON.stringify(command));
      return response.json();
    },
  };
}

let passed = false;
try {
  const main = await newCoordinator('main'), backup = await newCoordinator('backup');
  const a = await newNode('a'), b = await newNode('b'), nodes = [a, b];
  const isOn = async (node, coordinator) => {
    const connection = await node.connection();
    return connection?.state === 'connected' && connection.address === `127.0.0.1:${coordinator.gateway}`
      && (connection.backup === true) === (coordinator === backup);
  };
  const allOn = (coordinator, label, ms) =>
    until(async () => (await Promise.all(nodes.map(node => isOn(node, coordinator)))).every(Boolean), label, ms);

  step('pair both eef nodes with the main and with the backup');
  await Promise.all([main, backup].map(async coordinator => {
    await coordinator.start();
    for (const node of nodes) {
      const code = await coordinator.eef('credentials', 'provision', '--node', node.id, '--address', `127.0.0.1:${coordinator.gateway}`);
      await writeFile(join(node.folder, coordinator.name + '.json'), JSON.stringify(code));
      await coordinator.eef('nodes', 'trust', '--node', node.id, '--owned');
    }
    const before = (await coordinator.eef('diagnostics')).runtime_id;
    await coordinator.eef('restart');
    await until(async () => (await coordinator.eef('diagnostics')).runtime_id !== before, 'credentials applied');
  }));
  for (const node of nodes) {
    await cli('eefn', node.config, ['modules', 'enable', 'eef.chat']);
    await node.start();
    await cli('eefn', node.config, ['connection', 'pair', '--code-file', join(node.folder, 'main.json')]);
    await until(() => isOn(node, main), 'eef node on the main');
    const added = await cli('eefn', node.config, ['connection', 'add-backup', '--code-file', join(node.folder, 'backup.json')]);
    assert.equal(added.backup_coordinators.length, 1);
    const {psk} = JSON.parse(await readFile(join(node.folder, 'backup-coordinators.json'), 'utf8')).backups[0];
    assert(!JSON.stringify(added).includes(psk), 'no secret in the answer');
  }
  await allOn(main, 'both on the main');
  const seesB = async () => (await a.chat({operation: 'state'})).people.some(p => p.node_id === b.id && p.chat === 'ready');
  await until(seesB, 'chat works on the main');

  step('the backup keeps the setup of the main');
  // Both nodes run on one PC here; the one that started last, b, counts as the
  // one beside the backup.
  const follow = () => backup.eef('coordinator', 'follow-main', '--on');
  const follows = async on => {
    const response = await fetch(backup.api + '/api/coordinator/follow-main', {method: 'POST',
      headers: {'Content-Type': 'application/json'}, body: JSON.stringify({schema_version: 1, on})});
    return response.ok;
  };
  assert.equal((await backup.eef('coordinator', 'follow-main')).on, false, 'off until it is turned on');
  await main.eef('nodes', 'trust', '--node', b.id, '--borrowed');
  assert.equal(await follows(true), false, 'the main tells a borrowed node nothing');
  assert.equal((await backup.eef('coordinator', 'follow-main')).on, false, 'and it stays off');
  await main.eef('nodes', 'trust', '--node', b.id, '--owned');
  await main.eef('nodes', 'rename', a.id, 'First');
  await main.eef('nodes', 'trust', '--node', a.id, '--borrowed');
  await main.eef('roles', 'create', 'helpers', '--name', 'Helpers');
  await main.eef('roles', 'give', 'helpers', '--node', a.id);
  const following = await follow();
  assert.deepEqual([following.on, following.main, following.problem], [true, 'main', null]);
  assert.equal((await backup.eef('status')).coordinator.follows, 'main');
  const copied = async () => {
    const [names, roles, {nodes: known}] = await Promise.all(['node-names', 'roles', 'nodes'].map(what => get(`${backup.api}/api/commands/${what}`)));
    return [names.names[a.id], roles.roles.map(r => [r.id, r.members]), known.find(n => n.node_id === a.id).trust];
  };
  assert.deepEqual(await copied(), ['First', [['helpers', [a.id]]], 'borrowed']);
  await main.eef('nodes', 'trust', '--node', a.id, '--owned');
  await main.eef('roles', 'delete', 'helpers');
  await follow();
  assert.deepEqual(await copied(), ['First', [], 'owner_controlled']);
  const itself = await fetch(main.api + '/api/coordinator/follow-main', {method: 'POST',
    headers: {'Content-Type': 'application/json'}, body: JSON.stringify({schema_version: 1, on: true})});
  assert(!itself.ok, 'the main does not follow itself');

  step('a node that cannot reach the main comes to it through the backup');
  // Another folder for what the programs on one PC know of each other, as on
  // a PC of its own: it does not find the main here.
  const elsewhere = {EEF_DISCOVERY_DIR: join(scratch, 'elsewhere')};
  const pointAt = async address => {
    const saved = JSON.parse(await readFile(a.config, 'utf8'));
    await writeFile(a.config, JSON.stringify({...saved, endpoints: [{address, priority: 0}]}));
  };
  const onMain = async () => (await get(main.api + '/api/diagnostics')).registered_node_count === 2;
  await kill(a.process);
  await pointAt(`127.0.0.1:${await port()}`);
  await a.start(elsewhere);
  await until(() => isOn(a, backup), 'without it, a uses the backup');
  assert.equal((await backup.eef('coordinator', 'follow-main', '--pass-on')).pass_on, true);
  const through = async () => { const c = await a.connection(); return c?.state === 'connected' && c.through_backup === true && !c.backup; };
  observed.through_backup_ms = await until(through, 'a is on the main through the backup');
  await until(onMain, 'the main has both');
  await until(seesB, 'chat works that way');
  await until(async () => (await get(backup.api + '/api/diagnostics')).registered_node_count === 0, 'the backup has nobody');
  assert.equal((await backup.eef('coordinator', 'follow-main', '--no-pass-on')).pass_on, false);
  await until(() => isOn(a, backup), 'turned off, it ends');
  await backup.eef('coordinator', 'follow-main', '--pass-on');
  await until(through, 'a goes back to the main through the backup');
  await kill(main.process);
  await until(() => isOn(a, backup), 'the backup stands in when the main is off');
  await main.start();
  await until(through, 'and passes on again');
  await kill(a.process);
  await pointAt(`127.0.0.1:${main.gateway}`);
  await a.start(elsewhere);
  await allOn(main, 'both on the main by themselves');

  step('a short outage, without a takeover');
  await kill(main.process);
  observed.to_backup_ms = await allOn(backup, 'both on the backup');
  await main.start();
  observed.back_to_main_ms = await allOn(main, 'both back on the main by themselves');
  assert.equal((await backup.epoch()).epoch, 0);

  step('the main fails during a job, and the backup takes over');
  await main.run('watch', {node_id: a.id, repeat_safe: true, max_execution_ms: 2000,
    continuous: {session_ms: 600000, interval_ms: 300}});
  await until(async () => (await main.graph('watch')).parts[0].windows >= 2, 'the job runs on the main');
  await kill(main.process);
  await allOn(backup, 'both on the backup again');
  const taken = await backup.takeOver();
  assert.equal(taken.epoch, 1);
  for (const node of nodes)
    await until(async () => JSON.parse(await readFile(join(node.folder, 'coordinator-epoch.json'), 'utf8')).epoch === 1, 'takeover recorded');

  step('jobs on the backup during the outage');
  for (const node of nodes) {
    await backup.run('during-' + node.name, {node_id: node.id});
    await until(async () => (await backup.graph('during-' + node.name)).status === 'succeeded', 'a job on the backup');
  }
  await a.chat({operation: 'send', conversation: `pc:${b.id}`, text: 'sent during the outage'});
  await until(async () => (await a.chat({operation: 'state'})).problem === 'offline', 'chat waits');

  step('the old main comes back and gets nothing');
  await main.start();
  await until(async () => (await main.epoch()).superseded, 'the main knows that it was replaced');
  await until(async () => (await main.graph('watch')).status === 'interrupted', 'its job is interrupted');
  const {windows, attempts} = (await main.graph('watch')).parts[0];
  for (let i = 0; i < 12; i++) {
    await sleep(1000);
    for (const node of nodes) assert(await isOn(node, backup), node.name + ' stays on the backup');
  }
  const after = (await main.graph('watch')).parts[0];
  assert.deepEqual([after.windows, after.attempts], [windows, attempts], 'nothing ran again');

  step('hand back to the main');
  assert.equal((await main.takeOver()).epoch, 2);
  observed.handed_back_ms = await allOn(main, 'both on the main after the handback');
  await main.run('after', {node_id: b.id});
  await until(async () => (await main.graph('after')).status === 'succeeded', 'a job on the main again');
  await until(async () => (await b.chat({operation: 'messages', conversation: `pc:${a.id}`}))
    .messages.some(m => m.text === 'sent during the outage'), 'the message arrives');

  step('no automatic takeover while the main works, or for one of two');
  await kill(backup.process);
  await writeFile(backup.config, (await readFile(backup.config, 'utf8')).replace(/^coordinator:\r?\n/m,
    `coordinator:\n  auto_takeover:\n    enabled: true\n    witnesses: [${a.id}, ${b.id}]\n    delay_seconds: 10\n`));
  await backup.start();
  await sleep(17000);
  assert.equal((await backup.epoch()).epoch, 1);
  for (const node of nodes) assert(await isOn(node, main), node.name + ' stays on the main');
  await kill(b.process);
  await kill(main.process);
  observed.after_handback_ms = await until(() => isOn(a, backup), 'the backup stands in after a handback, without a takeover');
  await sleep(25000);
  assert.equal((await backup.epoch()).epoch, 1, 'one of two is no majority');
  assert(await isOn(a, backup), 'still on the backup');

  step('an automatic takeover after a handback, once');
  await b.start();
  observed.automatic_ms = await until(async () => (await backup.epoch()).epoch === 3, 'automatic takeover', 60000);
  await allOn(backup, 'both on the backup after the automatic takeover');
  await sleep(17000);
  assert.equal((await backup.epoch()).epoch, 3, 'once per outage');

  step('hand back again');
  await main.start();
  await until(async () => (await main.epoch()).superseded, 'the main knows that it was replaced again');
  assert.equal((await main.takeOver()).epoch, 4);
  await allOn(main, 'both on the main at the end');

  step('a removed backup that took over last does not keep the main away');
  await kill(main.process);
  await until(async () => (await backup.epoch()).epoch === 5, 'the last automatic takeover', 60000);
  await until(() => isOn(a, backup), 'on the backup');
  await main.start();
  const [{coordinator_fingerprint: fingerprint}] = (await cli('eefn', a.config, ['connection', 'show'])).backup_coordinators;
  const removed = await cli('eefn', a.config, ['connection', 'remove-backup', '--fingerprint', fingerprint]);
  assert.deepEqual(removed.backup_coordinators, []);
  await until(() => isOn(a, main), 'on the main, which is at a lower epoch');

  step('an invite adds a backup, and the main stays');
  // The backup knows this eef node, so the invite is one to come back with.
  const {code} = await backup.eef('invites', 'create', '--node', a.id, '--rejoin', '--address', `127.0.0.1:${backup.gateway}`);
  const invited = await cli('eefn', a.config, ['connection', 'join', code, '--backup']);
  assert.equal(invited.backup_coordinators.length, 1);
  await until(() => isOn(a, main), 'still on the main');
  await kill(main.process);
  await until(() => isOn(a, backup), 'on the backup that was added with an invite');

  step('a node that the main removed is removed on the backup too');
  await main.start();
  await until(async () => (await main.epoch()).superseded, 'the main knows that it was replaced once more');
  await main.takeOver();
  await allOn(main, 'both on the main for the last time');
  await main.eef('credentials', 'revoke', '--node', b.id);
  // Now a counts as the node beside the backup.
  await kill(a.process);
  await a.start();
  await until(() => isOn(a, main), 'a is on the main');
  await follow();
  const may = (await backup.eef('credentials', 'show')).saved_policy.identities.find(x => x.node_id === b.id);
  assert.notEqual(may.state, 'provisioned');
  await sleep(6000);
  assert.notEqual((await b.connection())?.state, 'connected', 'b is out');

  step('the backup knows after a restart how far the main is');
  await kill(backup.process);
  await backup.start();
  const {epoch: mains} = await main.epoch();
  assert(mains > (await backup.epoch()).epoch);
  assert.equal((await backup.epoch()).epoch_seen, mains, 'before any node comes');

  step('of two backups the one with the higher priority goes first');
  // Without the main's setup each has the number in its own settings.
  await backup.eef('coordinator', 'follow-main', '--off');
  const first = await newCoordinator('first', 200);
  await first.start();
  await first.eef('nodes', 'trust', '--node', a.id, '--owned');
  const {code: second} = await first.eef('invites', 'create', '--node', a.id, '--address', `127.0.0.1:${first.gateway}`);
  // The one that was added last.
  assert.equal((await cli('eefn', a.config, ['connection', 'join', second, '--backup'])).backup_coordinators.length, 2);
  const uses = async coordinator => {
    const connection = await a.connection();
    return connection?.state === 'connected' && connection.address === `127.0.0.1:${coordinator.gateway}`;
  };
  await until(() => uses(main), 'a uses the main while it is there');
  await kill(main.process);
  observed.first_backup_ms = await until(() => uses(first), 'a uses the backup that goes first');
  await kill(first.process);
  await until(() => uses(backup), 'the other backup is next');
  await first.start();
  observed.back_to_first_ms = await until(() => uses(first), 'a moves to the one that goes first');
  await main.start();
  await until(() => uses(main), 'the main goes before every backup');

  step('the main chooses which backup may stand in');
  // a is the node beside the backup, which keeps the main's setup.
  await follow();
  const listed = async () => (await main.eef('coordinator', 'backups')).backups;
  assert.deepEqual((await listed()).map(x => [x.node_id, x.coordinator_id, x.on, x.place]), [[a.id, 'backup', true, 1]]);
  await follow();
  await kill(main.process);
  await until(() => uses(backup), 'the one the main has on its list goes before one with its own number');
  await main.start();
  await until(() => uses(main), 'on the main again');
  // It sees what the main shows only when the main allows it, and nothing else.
  const seen = async path => {
    const response = await fetch(`${backup.api}/api/coordinator/main-view?address=${encodeURIComponent(path)}`);
    return response.ok ? (await response.json()).body : null;
  };
  assert.equal(await seen('/api/commands/nodes'), null, 'off at first');
  await main.eef('coordinator', 'backups', '--node', a.id, '--see');
  await until(async () => await seen('/api/commands/nodes'), 'the backup sees the main');
  assert.equal((await seen('/api/coordinator/backups')).backups[0].see, true);
  assert.equal((await seen('/api/coordinator/epoch')).coordinator_id, 'main');
  for (const path of ['/api/config', '/api/coordinator/takeover-copy', '/api/commands/credentials', '/api/commands/invites'])
    assert.equal(await seen(path), null, path);
  await main.eef('coordinator', 'backups', '--node', a.id, '--no-see');
  assert.equal(await seen('/api/commands/nodes'), null, 'off again at once');
  await main.eef('coordinator', 'backups', '--node', a.id, '--off');
  await follow();
  assert.equal((await backup.eef('coordinator', 'follow-main')).standing.on, false);
  // It keeps that after a restart, when nobody can be asked.
  await kill(main.process);
  await kill(backup.process);
  await backup.start();
  await until(() => uses(first), 'the backup that may not stand in is left out');
  await sleep(6000);
  assert(await uses(first), 'and stays left out');
  await backup.takeOver();
  await until(() => uses(backup), 'a takeover by hand counts more');

  step('with the takeover key the backup becomes the main');
  await main.start();
  await until(async () => (await main.epoch()).superseded, 'the main hears of the takeover');
  await main.takeOver();
  await until(() => uses(main), 'the main is in charge again');
  const about = coordinator => coordinator.eef('coordinator', 'takeover-key');
  assert.equal((await about(main)).on, false, 'no key until the owner makes one');
  const {key} = await main.eef('coordinator', 'takeover-key', '--new');
  assert(!JSON.stringify(await about(main)).includes(key), 'it is shown once');
  for (const name of ['takeover-key.json', 'takeover-copy.json'])
    assert(!(await readFile(join(main.folder, 'data', name), 'utf8')).includes(key), name);
  await follow();
  assert.equal((await about(backup)).mains_copy.coordinator_id, 'main');
  const become = async (typed, ...args) => {
    const child = spawn(join(bin, 'eef' + suffix), ['--config', backup.config, '--json', 'coordinator', 'become-main', ...args],
      {cwd: backup.folder, windowsHide: true, stdio: ['pipe', 'pipe', 'ignore']});
    let out = '';
    child.stdout.on('data', data => out += data);
    child.stdin.end(typed + '\n');
    const code = await new Promise(done => child.on('close', done));
    return code === 0 ? JSON.parse(out) : null;
  };
  assert.equal(await become('00000-00000-00000-00000-00000-00000-00', '--yes'), null, 'another key opens nothing');
  const found = await become(key.toLowerCase());
  assert.deepEqual([found.coordinator_id, found.applied], ['main', false]);
  assert.equal((await backup.epoch()).coordinator_id, 'backup', 'looking changes nothing');
  await kill(main.process);
  const {runtime_id: was} = await get(backup.api + '/api/diagnostics');
  assert.equal((await become(key, '--yes')).applied, true);
  await until(async () => (await get(backup.api + '/api/diagnostics')).runtime_id !== was, 'it restarts');
  assert.equal((await backup.epoch()).coordinator_id, 'main');
  observed.moved_ms = await until(async () => await uses(backup) && (await a.connection()).backup !== true, 'a signs in to the main at its new place', 90000);

  step('the old main steps aside');
  await main.start();
  await kill(a.process);
  await a.start();
  await until(async () => await uses(backup) && (await a.connection()).backup !== true, 'a stays with the new one', 90000);
  await until(async () => (await about(main)).moved_away, 'the old one knows that it moved');
  await kill(main.process);
  await main.start();
  assert.equal((await about(main)).moved_away, true, 'also after a restart');
  await kill(main.process);

  step('handing over while both run, without a key');
  // At its new place, the main is the process called backup here. The other PC
  // starts again as a backup of it, beside b.
  const third = await newCoordinator('third');
  await third.start();
  for (const node of nodes) {
    const code = await third.eef('credentials', 'provision', '--node', node.id, '--address', `127.0.0.1:${third.gateway}`);
    await writeFile(join(node.folder, 'third.json'), JSON.stringify(code));
    await third.eef('nodes', 'trust', '--node', node.id, '--owned');
  }
  const thirdWas = (await third.eef('diagnostics')).runtime_id;
  await third.eef('restart');
  await until(async () => (await third.eef('diagnostics')).runtime_id !== thirdWas, 'third restarts');
  for (const node of nodes) await cli('eefn', node.config, ['connection', 'add-backup', '--code-file', join(node.folder, 'third.json')]);
  await until(async () => await uses(backup) && (await a.connection()).backup !== true, 'a is on the main');
  await until(async () => (await third.eef('coordinator', 'follow-main', '--on')).on, 'third keeps the setup of the main');
  const fails = async (coordinator, ...args) => {
    const child = launch('eef', ['--config', coordinator.config, '--json', 'coordinator', 'handover', ...args]);
    assert.notEqual(await child.result, 0, args.join(' '));
    return child.errors + child.out;
  };
  await fails(third, '--accept');
  await fails(backup, '--to', 'nobody');
  const [{node_id: beside}] = (await backup.eef('coordinator', 'backups')).backups.filter(x => x.coordinator_id === 'third');
  await backup.eef('coordinator', 'handover', '--to', beside);
  assert.equal((await backup.eef('coordinator', 'handover', '--cancel')).offer, null);
  await fails(third, '--accept');
  await backup.eef('coordinator', 'handover', '--to', beside);
  await third.eef('coordinator', 'follow-main', '--on');
  assert.equal((await third.eef('status')).coordinator.offered.main, 'main');
  const keyMade = (await about(backup)).on;
  const runs = async coordinator => (await get(coordinator.api + '/api/diagnostics')).runtime_id;
  const before = [await runs(backup), await runs(third)];
  const started = Date.now();
  assert.equal((await third.eef('coordinator', 'handover', '--accept')).coordinator_id, 'main');
  await until(async () => await runs(third) !== before[1] && await runs(backup) !== before[0], 'both restart');
  assert.deepEqual([(await third.epoch()).coordinator_id, (await backup.epoch()).coordinator_id], ['main', 'third']);
  await until(async () => await uses(third) && (await a.connection()).backup !== true, 'a follows the main', 90000);
  observed.handed_over_ms = Date.now() - started;
  assert.equal((await about(third)).on, keyMade, 'the key of the owner goes along');
  assert.equal((await about(backup)).moved_away, false);
  // The old main is a backup like any other now.
  await until(async () => (await backup.eef('coordinator', 'follow-main', '--on')).on, 'it follows the new main');
  await until(async () => (await third.eef('coordinator', 'backups')).backups.some(x => x.coordinator_id === 'third' && x.on), 'the main lists it');
  await kill(third.process);
  observed.old_main_stands_in_ms = await until(async () => await uses(backup) && (await a.connection()).backup === true, 'the old main stands in', 90000);
  await third.start();
  await until(() => uses(third), 'and hands back');
  passed = true;
  console.log('Failover passed: ' + JSON.stringify(observed));
} catch (error) {
  console.error(error);
  for (const child of children.filter(child => child.name.match(/(eef\.yaml|config\.json)$/)))
    if (child.out.length + child.errors.length > 0 && child.spawnargs.includes('--no-ui'))
      console.error(`--- ${child.name}\n${(child.out + child.errors).slice(-3000)}`);
  process.exitCode = 1;
} finally {
  for (const child of children) if (child.exitCode === null && child.signalCode === null) child.kill('SIGKILL');
  await Promise.race([Promise.allSettled(children.map(child => child.result)), sleep(10000)]);
  if (passed) await rm(scratch, {recursive: true, force: true, maxRetries: 5, retryDelay: 500});
}
