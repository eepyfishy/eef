// The workbench dashboard module (modules/eef.workbench): manifest, size,
// nothing its Content-Security-Policy would stop, documented routes only,
// and its pure functions.
import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
const dir = new URL('../modules/eef.workbench/', import.meta.url), read = name => readFileSync(new URL(name, dir), 'utf8');
const files = readdirSync(dir), manifest = JSON.parse(read('module.json'));
assert.equal(manifest.schema_version, 1);
assert.equal(manifest.id, 'eef.workbench');
assert.equal(manifest.kind, 'ui.dashboard');
assert.match(manifest.version, /^\d+\.\d+\.\d+$/);
assert(!('capabilities' in manifest), 'a dashboard advertises no capabilities');
assert.deepEqual(files.sort(), ['app.css', 'app.js', 'icon.svg', 'index.html', 'lib.js', 'module.json']);
assert(files.reduce((n, f) => n + Buffer.byteLength(read(f)), 0) <= 176 * 1024, 'over its 176 KiB budget');
const html = read('index.html'), app = read('app.js'), lib = read('lib.js'), css = read('app.css');
// It parses: a stray bracket would leave the page empty.
const scratch = mkdtempSync(join(tmpdir(), 'workbench-'));
try { writeFileSync(join(scratch, 'app.mjs'), app); execFileSync(process.execPath, ['--check', join(scratch, 'app.mjs')], {stdio: 'pipe'}); } finally { rmSync(scratch, {recursive: true}); }
for (const [name, body] of Object.entries({html, app, lib, css})) assert(!/https?:\/\//.test(body.replaceAll("'http://www.w3.org/2000/svg'", '')), `${name} must not reach another host`);
assert(!/<script(?![^>]*\bsrc=)[^>]*>|\son[a-z]+=|\sstyle=/i.test(html), 'no inline scripts, handlers or styles');
assert(!/innerHTML|outerHTML|insertAdjacentHTML|eval\(|new Function|setAttribute\('style'/.test(app + lib), 'text is set as text, never as markup');
// A choice shows its plain value, never the word "default".
for (const body of [app, readFileSync(new URL('../modules/eef.dashboard/app.js', import.meta.url), 'utf8')]) assert.doesNotMatch(body, /'Default'|, the default'|['`]default: |’s default/);
const routes = JSON.parse(readFileSync(new URL('../docs/api/v1/routes.json', import.meta.url), 'utf8')).routes;
const called = [...app.matchAll(/\b(get|post)\([`']([^`'?$]+)/g)].map(([, method, path]) => [method.toUpperCase(), path]);
assert(called.length > 15);
// '/api/node/' before a value in the middle stands for '/api/node/{node_id}/…'.
for (const [method, path] of called) assert(routes.some(r => r.method === method && (r.path === path || path.endsWith('/') && r.path.startsWith(`${path}{`))), `${method} ${path} is not a documented route`);
// Every button and field that names an action has one.
const actions = new Set([...app.matchAll(/ACT(?:\.([\w]+)|\['([\w-]+)'\]) = /g)].map(m => m[1] ?? m[2]));
for (const [, name] of app.matchAll(/btn\((?:'[^']*'|[^,()]+), '([\w-]+)'/g)) assert(actions.has(name), `no action ${name}`);
for (const [, name] of app.matchAll(/'data-(?:do|on)': '([\w-]+)'/g)) assert(actions.has(name), `no action ${name}`);

const block = lib.slice(lib.indexOf('// view:begin'), lib.indexOf('// view:end')).replace(/^export /gm, '');
const names = [...block.matchAll(/^(?:const|function) (\w+)/gm)].map(m => m[1]);
const v = new Function(`${block};return {${names.join(',')}};`)();
assert.deepEqual(v.parseRoute(''), {page: 'home', rest: []});
assert.deepEqual(v.parseRoute(v.routeTo('nodes', 'a/b:c d')), {page: 'nodes', rest: ['a/b:c d']});
assert.equal(v.parseRoute('#nodes/%E0%A4%A').rest[0], '');
// A backup coordinator: no node connected here, others known through chat.
const people = {node_id: 'a', people: [{node_id: 'a'}, {node_id: 'b'}]};
assert(v.standsBy([], people) && v.standsBy([{connected: false}], people));
assert(!v.standsBy([{connected: true}], people), 'the main, or a backup that stands in');
assert(!v.standsBy([], {node_id: 'a', people: [{node_id: 'a'}]}) && !v.standsBy([], null) && !v.standsBy([], {...people, problem: 'x'}));
// Two coordinators: what each says about itself.
const met = [{connected: true}], part = (c, d = [], chat = null) => v.partOf(c, d, chat);
assert.equal(part({epoch: 2, epoch_seen: 2}, met), null, 'the main at work');
assert.equal(part({epoch: 0, epoch_seen: 0}), null, 'a new one without nodes');
assert.equal(part({epoch: 0, epoch_seen: 1}), 'replaced');
assert.equal(part({epoch: 0, epoch_seen: 0, follows: 'main'}, met), 'standing in');
assert.equal(part({epoch: 1, epoch_seen: 2, follows: 'main'}, met), 'standing in');
assert.equal(part({epoch: 3, epoch_seen: 3, follows: 'main'}, met), 'in charge');
assert.equal(part({epoch: 1, epoch_seen: 2, follows: 'main'}, [], people), 'spare');
// Figures a node does not report are null, never 0.
assert.deepEqual(v.useOf({telemetry: {}}), {cpu: null, memory: null, gpu: null, temp: null, vram: null});
assert.equal(v.useOf({telemetry: {cpu: 0.5}}).cpu, 50);
assert.equal(v.percent(null), '–');
assert.equal(v.percent(0), '0%');
// A gap breaks the line; samples outside the span are left out.
const runs = v.chartRuns([[0, 50], [900000, 10], [905000, 20], [960000, 200]], 100, 100, 1000000, 200000);
assert.deepEqual(runs.map(r => r.length), [2, 1]);
assert.equal(runs[1][0][1], 0);
assert.equal(v.linePath([]), '');
assert.match(v.linePath(runs), /^M50\.0 90\.0L/);
assert.deepEqual(v.chartRuns([[960000, 1], [970000, null], [980000, 2]], 100, 100, 1000000, 200000).map(r => r.length), [1, 1], 'a lost ping leaves a gap');
assert.equal(v.linePath([[[1, 2]]]), 'M1.0 2.0L1.0 2.0');
assert.deepEqual([[], [null, 3], [11], [50], [180], [1200]].map(v.niceTop), [10, 10, 20, 50, 200, 2000]);
// The map works for none, one, two and many nodes.
const nodes = n => Array.from({length: n}, (_, i) => ({node_id: String(i)})), hub = d => d.node_id === '0';
assert.deepEqual(v.mapSpots([], hub), []);
assert.deepEqual(v.mapSpots(nodes(1), hub).map(s => [s.x, s.y]), [[50, 50]]);
assert.deepEqual(v.mapSpots(nodes(3), hub).map(s => Math.round(s.x)), [50, 90, 10]);
const many = v.mapSpots(nodes(9), hub);
assert.equal(new Set(many.map(s => `${s.x.toFixed(2)} ${s.y.toFixed(2)}`)).size, 9);
assert(many.every(s => s.x >= 10 && s.x <= 90 && s.y >= 10 && s.y <= 90));
assert.equal(v.mapSpots(nodes(2), () => false).filter(s => s.hub && !s.device).length, 1, 'a coordinator whose own node is away still has a place');
// Every line has a small beak that points down at the ping, and none runs
// straight up through a name.
for (const n of [3, 5, 9, 13]) {
  const [middle, ...rest] = v.mapSpots(nodes(n), hub), height = v.mapHeight(n - 1);
  for (const s of rest) {
    assert(Math.abs(s.x - 50) > 1, `${n} nodes: a line runs straight up`);
    const line = v.beakLine(middle, s, height), points = line.d.slice(1).split('L').map(p => p.split(' ').map(Number));
    assert.equal(points.length, 5);
    assert(points[2][1] > (points[1][1] + points[3][1]) / 2 && line.y / 100 * height > points[2][1], 'the beak and the ping are below the line');
  }
}
// Nodes stand under their highest role; those away come last.
const role = (id, ...members) => ({id, name: id, members}), pcs = [{node_id: 'a', connected: true}, {node_id: 'b', connected: true}, {node_id: 'c', connected: false}];
assert.deepEqual(v.flockGroups(pcs, []).map(([t, of]) => [t, of.length]), [['Online', 2], ['Offline', 1]]);
assert.deepEqual(v.flockGroups(pcs, [role('top', 'a', 'c'), role('low', 'a'), role('mid', 'b')]).map(([t, of]) => [t, of.map(d => d.node_id).join()]), [['top', 'a'], ['mid', 'b'], ['Offline', 'c']]);
assert.equal(v.roleId('Game PCs!', [role('game-pcs')]), 'game-pcs-2');
assert.equal(v.roleId('Everyone', []), 'everyone-2');
assert.equal(v.roleId('ฝัน', []), 'role');
// The logo is the tray's: the beak starts level with the bars and dips.
const tray = readFileSync(new URL('../crates/tray/src/logo.rs', import.meta.url), 'utf8');
for (const [name, value] of [['R', '34.7'], ['CY', '122.5'], ['DX', '79.3'], ['HALF', '22.0']]) assert(tray.includes(`const ${name}: f32 = ${value};`), `the tray's logo changed: ${name}`);
assert(v.LOGO_MIDDLE.startsWith('M83.4 122.5H106L128 157.2'));
assert(v.LOGO.eyes.every(d => d.includes('34.7 34.7')) && html.includes('id="intro"'));
for (const n of [2, 8, 30]) assert(v.mapHeight(n) * 0.33 * 2 * Math.PI / n >= 160, `${n} circles do not touch`);
// The owner's layout.
assert.deepEqual(v.readLayout(null, ['a']), ['a']);
assert.deepEqual(v.readLayout([], ['a']), [], 'an empty page stays empty');
assert.deepEqual(v.readLayout(['b', 'b', 3, 'm:x:y'], ['a']), ['b', 'm:x:y']);
assert.deepEqual(v.moveIn(['a', 'b', 'c'], 'c', -1), ['a', 'c', 'b']);
assert.deepEqual(v.moveIn(['a', 'b'], 'a', -1), ['a', 'b']);
// Modules' pages keep to their own folder.
const ui = {pages: [{module_id: 'some.one', id: 'p', title: 'P', path: 'a/b.html'}, {module_id: 'some.one', id: 'q', path: '../x.html'}, {module_id: '../x', id: 'q', path: 'x.html'}, {module_id: 'some.one', id: 'r', path: '//x.html'}]};
assert.deepEqual(v.moduleViews(ui).pages.map(p => p.src), ['/app/some.one/a/b.html']);
assert.deepEqual(v.moduleViews(null), {pages: [], blocks: []});
// Turning a module on brings what it needs; off takes what needs it.
const list = [{id: 'py', requires: []}, {id: 'media', requires: ['py']}, {id: 'input', requires: ['py']}], on = new Set(['py', 'media']), isOn = (_, id) => on.has(id);
assert.deepEqual(v.modulePlan([{node: 'n', id: 'py', on: false}], list, isOn).map(s => [s.id, s.on]), [['py', false], ['media', false]]);
assert.deepEqual(v.modulePlan([{node: 'n', id: 'input', on: true}], list, () => false).map(s => [s.id, s.on, s.why]), [['py', true, 'input'], ['input', true, null]]);
assert.equal(v.moduleOn({telemetry: {backends: {llamacpp: {installed: true}}}}, {id: 'eef.llamacpp'}), true);
assert.equal(v.moduleOn({telemetry: {modules: ['eef.llamacpp-cuda'], backends: {llamacpp: {installed: true}}}}, {id: 'eef.llamacpp'}), false);
assert.deepEqual(v.presetWith({busy: {cpu: 5}}, 'busy', 'cpu', undefined), {notices: {}, busy: {}});
const levels = {defaults: {busy: {cpu: 80, gpu: 60}}, groups: {network: {busy: {cpu: 70}}, groups: [{id: 'a', name: 'A', members: ['n'], preset: {busy: {cpu: 30}}}, {id: 'b', name: 'B', members: ['n'], preset: {busy: {cpu: 40}}}]}};
assert.deepEqual(v.inherited(levels, 'node:n', 'busy', 'cpu'), {value: 40, from: 'group', group: 'B'});
assert.deepEqual(v.inherited(levels, 'node:other', 'busy', 'cpu'), {value: 70, from: 'network'});
assert.deepEqual(v.inherited(levels, 'a', 'busy', 'cpu'), {value: 70, from: 'network'});
assert.deepEqual(v.inherited(levels, 'network', 'busy', 'cpu'), {value: 80, from: 'default'});
assert.deepEqual(v.inherited(levels, 'node:n', 'busy', 'gpu'), {value: 60, from: 'default'});
assert.equal(v.inherited({groups: {}}, 'network', 'busy', 'cpu').value, undefined, 'an older coordinator gives no defaults');
assert.equal(v.limitOf({cpu_percent: 50}, 'cpu'), 50);
// Full memory alone is not someone at the PC, and an older coordinator gives no reason.
assert.deepEqual([['ram_in_use'], ['cpu_in_use', 'ram_in_use'], ['override_busy'], [], undefined].map(v.busyWord), ['low on memory', 'in use', 'in use', 'in use', 'in use']);
const may = {permissions: [{id: 'work', default: 'ask'}, {id: 'chat', default: 'allow'}], everyone: {chat: 'no'}, roles: [{name: 'High', members: ['n'], permissions: {work: 'no'}}, {name: 'Low', members: ['n'], permissions: {work: 'allow', chat: 'allow'}}], group_permissions: {a: {work: 'allow'}, b: {work: 'ask'}}, node_permissions: {n: {work: 'no', chat: 'allow'}}}, in_ = levels.groups.groups;
assert.deepEqual(v.mayInherit(may, in_, 'node:n', 'work'), {value: 'ask', from: 'group', name: 'B'});
assert.deepEqual(v.mayInherit(may, in_, 'node:n', 'chat'), {value: 'allow', from: 'role', name: 'Low'});
assert.deepEqual(v.mayInherit(may, [], 'node:n', 'work'), {value: 'no', from: 'role', name: 'High'});
assert.deepEqual(v.mayInherit(may, in_, 'node:x', 'chat'), {value: 'no', from: 'everyone'});
assert.deepEqual(v.mayInherit(may, in_, 'node:x', 'work'), {value: 'ask', from: 'everyone'});
assert.deepEqual(v.mayInherit(may, in_, 'network', 'chat'), {value: 'allow', from: 'default'});
assert.equal(v.mayInherit(may, in_, 'a', 'chat').value, undefined);
assert.deepEqual(v.mayDiffers(may, in_, 'n'), ['work']);
assert.deepEqual(v.mayDiffers(null, in_, 'n'), []);
const lists = {everyone: {eve: {look: 'allow'}}, groups: {b: {eve: {read: 'off'}}}, node_lists: {n: {eve: {read: 'ask', look: 'allow'}}}, nodes: [{commands: ['look', 'say']}]};
assert.deepEqual(v.commandInherit(lists, in_, 'node:n', true, 'eve', 'read'), {value: 'off', from: 'group', name: 'B'});
assert.deepEqual(v.commandInherit(lists, in_, 'node:x', true, 'eve', 'look'), {value: 'allow', from: 'everyone'});
assert.deepEqual(v.commandInherit(lists, in_, 'node:x', false, 'eve', 'look'), {value: 'off', from: 'borrowed'}, 'a yes for every node is not one for a borrowed node');
assert.deepEqual(v.commandDiffers(lists, in_, 'n', true), ['eve read']);
assert.deepEqual(v.commandDiffers(null, in_, 'n', true), []);
assert.deepEqual(v.commandsOf(lists, 'eve'), ['look', 'read', 'say']);
levels.defaults = {notices: {enabled: true, sound_volume: 100}, busy: {enabled: true, cpu: 80, fullscreen: false}};
levels.groups.nodes = {n: {notices: {enabled: true}, busy: {cpu: 1}}, other: {notices: {enabled: false, sound_volume: 5}}};
assert.deepEqual(v.differs(levels, 'n', {enabled: true, cpu_percent: 1, fullscreen: false}), [], 'the same function and its own limits are no difference');
assert.deepEqual(v.differs(levels, 'other', {enabled: true, fullscreen: true}), ['notices.enabled', 'busy.fullscreen']);
assert.deepEqual(v.differs(levels, 'new', undefined), []);
const talks = v.chatList({node_id: 'me', people: [{node_id: 'me', name: 'Me'}, {node_id: 'b', name: 'B'}], conversations: [{id: 'room:1', kind: 'room', name: 'Old', left: true}, {id: 'room:2', kind: 'room', name: 'New'}]});
assert.deepEqual(talks.map(t => t.id), ['everyone', 'room:2', 'pc:b']);
assert.equal(v.answerText({data: {message: {content: 'hi'}}}), 'hi');
assert.equal(v.answerText({live_text: 'so far'}), 'so far');
assert.equal(v.answerText(null), '');
assert.equal(v.tookText({}, 0), '–');
assert.deepEqual(v.matchItems([{label: 'Jobs'}, {label: 'My jobs'}], 'jobs').map(i => i.label), ['Jobs', 'My jobs']);
process.stdout.write(`{"passed":true,"routes":${called.length},"actions":${actions.size}}\n`);
