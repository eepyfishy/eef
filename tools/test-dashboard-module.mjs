// The default dashboard module (modules/eef.dashboard): manifest, size budget,
// nothing that breaks its Content-Security-Policy, and its view functions.
import assert from 'node:assert/strict';
import {readFileSync, readdirSync, statSync} from 'node:fs';
import {join} from 'node:path';
const dir = new URL('../modules/eef.dashboard/', import.meta.url);
const files = readdirSync(dir);
const manifest = JSON.parse(readFileSync(new URL('module.json', dir), 'utf8'));
assert.equal(manifest.schema_version, 1);
assert.equal(manifest.id, 'eef.dashboard');
assert.equal(manifest.kind, 'ui.dashboard');
assert.match(manifest.version, /^\d+\.\d+\.\d+$/);
assert(!('capabilities' in manifest), 'a dashboard advertises no capabilities');
for (const name of ['index.html', 'app.js', 'app.css']) assert(files.includes(name), name);
const total = files.reduce((sum, name) => sum + statSync(join(dir.pathname.replace(/^\/(\w:)/, '$1'), name)).size, 0);
assert(total <= 276 * 1024, `dashboard is ${total} bytes, over its 276 KiB budget`);
const text = name => readFileSync(new URL(name, dir), 'utf8');
const html = text('index.html'), js = text('app.js'), css = text('app.css');
// The CSP allows only its own files and this coordinator.
for (const [name, body] of [['index.html', html], ['app.js', js], ['app.css', css]]) {
  // The SVG namespace is a name, not an address; nothing else may look like one.
  assert(!/https?:\/\//.test(body.replaceAll("'http://www.w3.org/2000/svg'", '')), `${name} must not reach another host`);
}
// The browser tab's icon ships with the module.
assert.match(html, /<link rel="icon" type="image\/svg\+xml" href="icon\.svg">/);
assert(files.includes('icon.svg'), 'icon.svg');
assert(!/<script|<image|\son[a-z]+=|href=/i.test(text('icon.svg')), 'the icon is drawing only');
assert(!/<script(?![^>]*\bsrc=)[^>]*>/i.test(html), 'no inline scripts');
assert(!/\son[a-z]+=/i.test(html), 'no inline event handlers');
assert(!/\sstyle=/i.test(html), 'no inline style attributes');
assert(!/innerHTML|outerHTML|insertAdjacentHTML|eval\(|new Function/.test(js), 'text is set as text, never as markup');
// Only public API routes.
const routes = JSON.parse(readFileSync(new URL('../docs/api/v1/routes.json', import.meta.url), 'utf8')).routes;
for (const [, path] of js.matchAll(/get\('([^']+)'\)/g)) {
  assert(routes.some(r => r.method === 'GET' && r.path === path.split('?')[0]), `${path} is not a documented route`);
}
// View functions.
const block = js.slice(js.indexOf('// view:begin'), js.indexOf('// view:end'));
assert(block.length > 200, 'view markers are missing');
const {coordinatorRows, remember, linePath, mapLayout, historySeries, usageRows, modelsByNode, trimHistory, mergeSeries, parseRoute, routeHash, eventLine, graphChanges, linkWords, rememberLinks, modulesOn, modulePlan, moduleSeen, moduleList, nearestSample, chartRange, legendStep, gpuText, cudaText, backendRows, backendText, readLook, PRESETS, moduleViews, placedOn, sentence, busySpans, timelineBlocks, ratingText, pcSections, chatList, deliveryText, fileText, gist, leftText, codeKind, presetWith, usualValue, matchItems, readLink, linkTo} = new Function(
  `${block};return {coordinatorRows, remember, linePath, mapLayout, historySeries, usageRows, modelsByNode, trimHistory, mergeSeries, parseRoute, routeHash, eventLine, graphChanges, linkWords, rememberLinks, modulesOn, modulePlan, moduleSeen, moduleList, nearestSample, chartRange, legendStep, gpuText, cudaText, backendRows, backendText, readLook, PRESETS, moduleViews, placedOn, sentence, busySpans, timelineBlocks, ratingText, pcSections, chatList, deliveryText, fileText, gist, leftText, codeKind, presetWith, usualValue, matchItems, readLink, linkTo};`)();
// Files, invites and the codes a PC can join with.
assert.deepEqual(fileText({bytes: 5e6, state: 'offered'}, 'Desk'), ['5.0 MB', 'Save']);
assert.deepEqual(fileText({bytes: 5e6, state: 'saving', received: 1e6}, 'Desk'), ['1.0 MB of 5.0 MB', 'Cancel']);
assert.deepEqual(fileText({bytes: 900, state: 'waiting'}, 'Desk'), ['1 KB, waits until Desk is online', 'Cancel']);
assert.deepEqual(fileText({bytes: 900, state: 'failed', error: 'the disk is full'}, 'Desk'), ['The disk is full.', 'Try again']);
assert.equal(fileText({bytes: 900, state: 'gone'}, 'Desk')[1], null);
assert.equal(fileText({bytes: 900, state: 'sent'}, 'Desk')[1], null);
assert.equal(gist({text: '', file: {name: 'a.zip'}}), 'a.zip');
assert.equal(gist({text: 'x', deleted: true}), 'message deleted');
assert.deepEqual([60, 1440, 10080].map(m => leftText(m * 60000)), ['60 min left', '24 h left', '7 days left']);
const asCode = value => btoa(JSON.stringify(value));
assert.equal(codeKind(asCode({schema_version: 3, invite_id: 'i'}).replace(/(.{8})/g, '$1\n')).kind, 'invite');
assert.equal(codeKind(asCode({address: 'a:1', psk: 'x'.repeat(16)})).kind, 'shared');
assert.equal(codeKind(asCode({address: 'a:1', psk: 'short'})).kind, null);
assert.equal(codeKind('hello').kind, null);
const now = 1_000_000;
const status = {version: '0.5.0', coordinator: {id: 'eef-pc', connected_nodes: 1}, world: {devices: [
  {node_id: 'b', name: 'Laptop', connected: true, last_seen_ms: now - 2000,
    telemetry: {cpu: 0.37, ram_total_bytes: 8 * 1024 ** 3, ram_used_bytes: 6 * 1024 ** 3, disk_free_gb: 32}},
  {node_id: 'a', name: 'Desktop', connected: false},
]}};
const trust = {nodes: [{node_id: 'b', trust: 'owner_controlled', busy: true, busy_reasons: ['fullscreen_app'],
  link: {grade: 'degraded', samples: 30, lost: 3, loss_percent: 10, rtt_ms: 12.5, rtt_p95_ms: 40, jitter_ms: 3.2},
  displays: [{bounds: {x: 0, y: 0, width: 2560, height: 1440}, work_area: {x: 0, y: 0, width: 2560, height: 1392},
    scale_percent: 125, refresh_hz: 165, primary: true}]}]};
// The coordinator card: which PC, state, reachability and any standby.
const coordStatus = {name: 'eef', version: '0.5.0', coordinator: {id: 'eef-pc', priority: 100, state: 'active', connected_nodes: 2, pc: 'Gigabyte'},
  world: {uptime: 7200, devices: [{node_id: 'c', name: 'IdeaPad', connected: true, network: {coordinator: {coordinator_id: 'eef-b', state: 'standby'}}}]}};
const upRows = Object.fromEntries(coordinatorRows(coordStatus, {last_ok_ms: now - 3000, failures: 0, since_ms: null}, now));
assert.equal(upRows.PC, 'Gigabyte');
assert.equal(upRows.state, 'active');
assert.equal(upRows['last answer'], '3s ago');
assert.equal(upRows['running for'], '2h');
assert.equal(upRows['standby coordinator'], 'IdeaPad (connected)');
assert(!('unreachable' in upRows) && !('warning' in upRows));
const downRows = Object.fromEntries(coordinatorRows(coordStatus, {last_ok_ms: now - 30000, failures: 3, since_ms: now - 15000}, now));
assert.equal(downRows.unreachable, '3 tries since 15s ago');
assert.equal(downRows['last answer'], '30s ago');
const fenced = Object.fromEntries(coordinatorRows({coordinator: {id: 'eef-gigabyte', state: 'active', epoch: 0, epoch_seen: 1}}, {last_ok_ms: now - 1000, failures: 0, since_ms: null}, now));
assert.equal(fenced.warning, 'taken over by another coordinator');
assert.equal(Object.fromEntries(coordinatorRows({}, {last_ok_ms: null, failures: 1, since_ms: now}, now))['standby coordinator'], 'none');
// History, charts, notices and the map layout.
const history = remember({}, status, now);
assert.deepEqual(history, {b: {cpu: [[now, 37]], ram: [[now, 75]]}}, 'offline PCs add no samples');
remember(history, status, now + 2000);
assert.equal(history.b.cpu.length, 2);
assert.equal(linePath(history.b.cpu, 100, 50, now + 2000, 4000), 'M50.0 31.5 L100.0 31.5');
assert.equal(linePath([], 100, 50, now, 1000), '');
assert.equal(linePath([[0, 0], [1000, 0], [30000, 0]], 100, 10, 30000, 30000), 'M0.0 10.0 L3.3 10.0 M100.0 10.0', 'a gap breaks the line');
// Cached history: trimmed by age, merged under the coordinator's.
const cached = trimHistory({b: {cpu: [[now - 700000, 1], [now - 1000, 2], 'x'], ram: []}, gone: {cpu: [[now - 900000, 1]]}}, now);
assert.deepEqual(cached, {b: {cpu: [[now - 1000, 2]], ram: []}});
assert.deepEqual(mergeSeries([[10000, 5]], [[8000, 1], [20000, 2]]), [[10000, 5], [20000, 2]]);
assert.deepEqual(mergeSeries([], [[1, 1]]), [[1, 1]]);
// Routes.
assert.deepEqual(parseRoute('#jobs/job/a%2Fb'), {page: 'jobs', panel: {kind: 'job', id: 'a/b'}});
assert.deepEqual(parseRoute('#nope'), {page: 'home', panel: null});
assert.deepEqual(parseRoute(''), {page: 'home', panel: null});
assert.deepEqual(parseRoute('#nodes/node/x'), {page: 'pcs', panel: {kind: 'node', id: 'x'}}, 'links from before still work');
assert.deepEqual(parseRoute('#x/lights/main/node/a'), {page: 'x/lights/main', panel: {kind: 'node', id: 'a'}}, "a module's page");
assert.deepEqual(parseRoute('#network'), {page: 'network', panel: null});
// Settings in a link: only the harmless ones, and the invite comes back whole.
assert.equal(parseRoute('#settings?name=a/b').page, 'settings');
assert.equal(readLink('#settings'), null);
assert.equal(readLink('#pc?name=x'), null);
globalThis.location ??= {protocol: 'http:'};
assert.deepEqual(readLink(linkTo('ab+/cd==', {name: 'Game PC / 2', start: 'on'}).replace(/^[^#]*/, '')), {set: {name: 'Game PC / 2', start: 'on'}, invite: 'ab+/cd', refused: []});
assert.deepEqual(readLink('#settings?camera=on&filesystem.write=on&bypass=on&__proto__=x&updates=never&voice=on'), {set: {voice: 'on'}, invite: null, refused: ['camera', 'filesystem.write', 'bypass', '__proto__', 'updates']});
// The activity feed and links.
assert.deepEqual(eventLine({topic: 'node.local_activity', timestamp_ms: 5, data: {node_id: 'n', busy: true, reasons: ['gpu_in_use']}}, {n: 'Gigabyte'}), [5, 'Gigabyte is busy (gpu in use)']);
assert.deepEqual(eventLine({topic: 'node.disconnected', timestamp_ms: 6, data: {node_id: 'n'}}, {n: 'Gigabyte'}), [6, 'Gigabyte left']);
assert.deepEqual(eventLine({topic: 'node.leaving', timestamp_ms: 6, data: {node_id: 'n', why: 'update', in_s: 0}}, {n: 'Gigabyte'}), [6, 'Gigabyte is updating']);
assert.deepEqual(eventLine({topic: 'node.leaving', timestamp_ms: 6, data: {node_id: 'n', why: 'computer', in_s: 60}}, {n: 'Gigabyte'}), [6, 'Gigabyte restarts in 60 s']);
// Charts: nearest reading, zoom window, legend cycle; NVIDIA text.
assert.deepEqual(nearestSample([[0, 1], [10000, 2], [20000, 3]], 12000), [10000, 2]);
assert.equal(nearestSample([[0, 1]], 60000), null, 'too far away');
assert.deepEqual(chartRange({from: 5, to: 9}, 100, 50), [5, 9]);
assert.deepEqual(chartRange({from: null, to: null}, 100, 50), [50, 100]);
let lv = {focus: null, only: false};
lv = legendStep(lv, 'cpu'); assert.deepEqual(lv, {focus: 'cpu', only: false});
lv = legendStep(lv, 'cpu'); assert.deepEqual(lv, {focus: 'cpu', only: true});
lv = legendStep(lv, 'cpu'); assert.deepEqual(lv, {focus: null, only: false});
assert.deepEqual(legendStep({focus: 'cpu', only: true}, 'ram'), {focus: 'ram', only: false});
const nv = {schema_version: 1, cuda_driver: '13.3', cuda_toolkit: '13.3', driver_version: '610.47',
  gpus: [{name: 'NVIDIA GeForce RTX 4050 Laptop GPU', util_percent: 8, vram_used_mb: 1638, vram_total_mb: 6141, temp_c: 73, power_w: 15.7, compute_capability: '8.9'}]};
assert.equal(gpuText(nv), 'NVIDIA GeForce RTX 4050 Laptop GPU (compute 8.9) · driver 610.47');
assert.equal(cudaText(nv), 'driver supports CUDA 13.3 · toolkit 13.3 installed');
const be = {schema_version: 1, active: 'llamacpp', llamacpp: {installed: true, version: 'b4567', models: 2}, ollama: {installed: true, running: false}};
assert.equal(backendText(be), 'llama.cpp: b4567 · 2 GGUF models · in use · Ollama: installed, not running');
assert.deepEqual(backendRows(be).map(r => r[2]), [true, false]);
assert.equal(backendText({schema_version: 1, llamacpp: {installed: false, models: 0}, ollama: {installed: true, running: true, version: '0.9.0', models: 1}}),
  'llama.cpp: not installed · Ollama: running 0.9.0 · 1 model');
assert.equal(backendText(null), null);
// The Gigabyte on test.4: llama.cpp installed with no GGUF, so Ollama is used.
const fell = {schema_version: 1, active: 'ollama', llamacpp: {installed: true, version: 'b0', models: 0}, ollama: {installed: true, running: true, models: 3}};
assert.equal(backendText(fell),
  'llama.cpp: b0 · 0 GGUF models · not in use: no GGUF model · Ollama: running · 3 models · in use instead of llama.cpp: no GGUF model is set up for llama.cpp');
assert.deepEqual(backendRows(fell).map(r => r[2]), [false, true]);
assert.equal(gpuText({gpus: []}), null);
const gh = remember({}, {world: {devices: [{node_id: 'g', connected: true, telemetry: {cpu: 0.1, gpus: nv}}]}}, 5);
assert.deepEqual(gh.g.gpu, [[5, 8]]);
assert.deepEqual(gh.g.temp, [[5, 73]]);
// Modules: what runs where, and a plan from a queue.
const shipped = (id, requires = [], capabilities = [], permissions = []) => ({id, requires, capabilities, permissions});
const catalogue = [shipped('eef.python'), shipped('eef.media', ['eef.python'], ['tts.speak']), shipped('eef.llamacpp'), shipped('eef.connect'),
  shipped('eef.input', ['eef.python'], ['input.control'], ['media.input_control'])];
assert.deepEqual(catalogue.filter(m => moduleSeen(m, {})).map(m => m.id), ['eef.media', 'eef.llamacpp', 'eef.input'], 'the others do not show in a report');
const on = modulesOn([{node_id: 'a', capabilities: ['tts.speak']}, {node_id: 'b', capabilities: ['system.info']}], catalogue);
assert.deepEqual(on, {'eef.python': ['a'], 'eef.media': ['a'], 'eef.llamacpp': [], 'eef.connect': [], 'eef.input': []});
const listed = {node_id: 'c', telemetry: {modules: ['eef.connect', 'eef.llamacpp-cuda', 'someone.weather'], backends: {llamacpp: {installed: true}}}};
assert(catalogue.every(m => moduleSeen(m, listed)), 'a PC that lists its modules leaves nothing unknown');
assert.deepEqual(moduleList([listed], catalogue).slice(5).map(m => m.id), ['eef.llamacpp-cuda', 'someone.weather'], 'modules eef does not ship are listed too');
const there = modulesOn([listed], moduleList([listed], catalogue));
assert.deepEqual([there['eef.connect'], there['someone.weather'], there['eef.llamacpp'], there['eef.input']], [['c'], ['c'], [], []], 'the build in use is the one shown');
const plan = modulePlan([{id: 'eef.input', node: 'b', action: 'enable'}], on, catalogue);
assert.deepEqual(plan.steps.map(s => `${s.action} ${s.id}`), ['enable eef.python', 'enable eef.input']);
assert.equal(plan.steps[0].why, 'needed by eef.input');
assert.deepEqual(plan.permissions, ['media.input_control']);
const off = modulePlan([{id: 'eef.python', node: 'a', action: 'disable'}], on, catalogue);
assert.deepEqual(off.steps.map(s => `${s.action} ${s.id}`), ['disable eef.media', 'disable eef.python'], 'dependents go first');
assert.deepEqual(modulePlan([{id: 'eef.media', node: 'a', action: 'enable'}], on, catalogue).steps, [], 'already running');
assert.deepEqual(modulePlan([{id: 'x.y', node: 'a', action: 'enable'}], on, catalogue).notes, ['x.y is not a known module']);
assert.deepEqual(modulesOn([{node_id: 'g', telemetry: {backends: {llamacpp: {installed: true}}}}], catalogue)['eef.llamacpp'], ['g'], 'llama.cpp shows where it is installed');
assert.equal(eventLine({topic: 'node.state_reconciled', timestamp_ms: 7, data: {}}, {}), null);
assert.equal(eventLine({topic: 'runtime.started', data: {}}, {}), null, 'no time, no line');
assert.deepEqual(graphChanges([{graph_id: 'a', status: 'running'}], [{graph_id: 'a', status: 'succeeded', updated_ms: 9}, {graph_id: 'b', status: 'proposed', updated_ms: 8}], 1),
  [[9, 'job a: running → succeeded'], [8, 'job b proposed']]);
assert.equal(linkWords({grade: 'degraded'}, true), 'ok');
assert.equal(linkWords(null, true), 'not measured');
assert.equal(linkWords({grade: 'good'}, false), 'offline');
const links = rememberLinks({}, {nodes: [{node_id: 'x', link: {rtt_ms: 12, last_rtt_ms: 14}}, {node_id: 'y', link: null}]}, 100);
assert.deepEqual(links, {x: {cpu: [], ram: [], rtt: [[100, 14]]}});
assert.equal(routeHash('network', {kind: 'node', id: 'a b'}), '#network/node/a%20b');
assert.equal(routeHash('models', null), '#models');
const graphs = [
  {graph_id: 'two-pc', status: 'running', parts: [
    {part_id: 'a', node_id: 'b', placed_on: 'b', status: 'succeeded', depends_on: []},
    {part_id: 'c', node_id: 'b', placed_on: 'a', status: 'running', depends_on: ['a']},
    {part_id: 'd', node_id: 'b', status: 'waiting', depends_on: ['a', 'c']}]},
  {graph_id: 'notice-5', status: 'succeeded', created_ms: 5, parts: [{part_id: 'notice', node_id: 'b', params: {title: 'Hi'}}]},
];
const map = mapLayout([{node_id: 'h', name: 'Hub'}, {node_id: 'x', name: 'X'}], 'Hub', 200, 100);
assert.equal(map.hub.device.node_id, 'h');
assert.deepEqual([Math.round(map.hub.x), ...map.spots.map(s => [s.device.node_id, Math.round(s.x), Math.round(s.y)])], [70, ['x', 130, 50]]);
const three = mapLayout([{node_id: 'h', name: 'Hub'}, {node_id: 'x'}, {node_id: 'y'}], 'Hub', 200, 100);
assert.deepEqual(three.spots.map(s => [Math.round(s.x), Math.round(s.y)]), [[160, 50], [40, 50]]);
// Coordinator history, busy limits and models.
assert.deepEqual(historySeries([[1, 10, 20, null], [2, 11, null, 5], 'x'], 1), [[1, 10], [2, 11]]);
assert.deepEqual(historySeries([[1, 10, 20, null]], 3), []);
assert.deepEqual(historySeries(undefined, 1), []);
const usage = usageRows({cpu_percent: 85.4, ram_percent: null, gpu_percent: 3, vram_mb: 512,
  limits: {cpu_percent: 80, ram_percent: 90, gpu_percent: 0, vram_mb: 4096}});
assert.deepEqual(usage.map(r => r[1]), ['85%', '–', '3%', '512 MiB']);
assert.equal(usage[0][2] >= usage[0][3], true, 'cpu is over its limit');
assert.equal(usage[2][3], null, 'a limit of 0 is off');
assert.deepEqual(usageRows(undefined), []);
const models = modelsByNode({world: {devices: [{node_id: 'g', name: 'Gigabyte'}]},
  models: [{node_id: 'g', model_id: 'gemma4:latest', backend: 'ollama', status: 'unloaded',
    model_metadata: {input_modalities: ['text', 'image'], capabilities: ['llm.infer']}}]});
assert.deepEqual(models, [{node_id: 'g', name: 'Gigabyte', models: [{id: 'gemma4:latest', backend: 'ollama', status: 'unloaded',
  inputs: ['text', 'image'], capabilities: ['llm.infer']}]}]);
// The look: official presets, the person's own changes, and nothing broken.
assert.deepEqual(readLook(null), {preset: 'minimal', theme: 'plain', blocks: PRESETS.minimal.blocks, hidden: [], mine: []});
const own = readLook({preset: 'timeline', theme: 'berry', blocks: ['line', 'gone', 'm/lights/now', 'line'], hidden: ['jobs', 'home', 7]});
assert.equal(own.preset, 'timeline');
assert.equal(own.theme, 'berry');
assert.deepEqual(own.blocks, ['line', 'm/lights/now'], 'unknown and repeated blocks are dropped');
assert.deepEqual(readLook({preset: 'x', theme: 'y', blocks: 'z', hidden: 1}), readLook({}), 'a broken look is the default');
// Pages and blocks of modules: only files inside the module's own folder.
const page = (module_id, id, path) => ({module_id, module_description: 'Lights', id, title: 'Lights', path});
const views = moduleViews({pages: [page('lights', 'main', 'page/index.html'), page('lights', 'up', '../eef.dashboard/index.html'),
  page('lights', 'far', 'https:/' + '/example.com/a.html'), page('../bad', 'a', 'a.html')], blocks: [{...page('lights', 'now', 'now.html'), title: 'Now'}]});
assert.deepEqual(views.pages.map(v => [v.key, v.src]), [['x/lights/main', '/app/lights/page/index.html']]);
assert.deepEqual(views.blocks.map(v => [v.key, v.title, v.module]), [['m/lights/now', 'Now', 'lights']]);
assert.deepEqual(moduleViews(null), {pages: [], blocks: []});
// Home's sentence.
assert.deepEqual(sentence({}, {}, []), ['No node has joined yet', 'Add one from the Nodes page.']);
assert.deepEqual(sentence(status, trust, graphs), ['1 job is running on 1 node', 'Laptop is in use. Desktop is offline.']);
assert.equal(sentence(status, {nodes: trust.nodes.map(n => ({...n, busy_reasons: ['ram_in_use']}))}, graphs)[1], 'Laptop is low on memory. Desktop is offline.');
assert.equal(sentence(status, {}, [])[1], 'Every node online is free. Desktop is offline.');
// The timeline: when PCs were in use, and each part in its PC's row.
const activity = (ms, busy) => ({topic: 'node.local_activity', timestamp_ms: ms, data: {node_id: 'b', busy}});
assert.deepEqual(busySpans([activity(1, true), activity(2, true), activity(5, false), activity(9, true)], trust), {b: [[1, 5], [9, null]]});
assert.deepEqual(busySpans([activity(1, true)], {nodes: [{node_id: 'b', busy: false}]}), {b: []}, 'an open stretch needs the PC to be busy still');
assert.equal(placedOn({node_id: 'a', placed_on: 'b'}), 'b');
const timed = timelineBlocks([{graph_id: 'g', status: 'running', approved_ms: 100, parts: [
  {part_id: 'a', node_id: 'x', status: 'succeeded', attempts: 2, timeline: {attempts: [{node_id: 'x', started_ms: 110, finished_ms: 150, outcome: 'interrupted'}, {node_id: 'y', started_ms: 160, finished_ms: 200, outcome: 'succeeded'}]}},
  {part_id: 'b', node_id: 'y', status: 'running', attempts: 0, depends_on: ['a']},
  {part_id: 'c', node_id: 'y', status: 'waiting', depends_on: ['b']}]}], 300, 100);
assert.deepEqual(timed.x.map(b => [b.from, b.to, b.state, b.moved]), [[110, 150, 'stop', true]], 'a moved part leaves its first try behind');
assert.deepEqual(timed.y.map(b => [b.part, b.from, b.to, b.state, b.lane]), [['b', 100, 300, 'run', 0], ['a', 160, 200, 'done', 1], ['c', 440, 530, 'wait', 0]]);
assert.deepEqual(timelineBlocks(null, 1), {});
// Groups the owner made, and eef's own ratings.
const pcs = [{node_id: 'a'}, {node_id: 'b'}];
assert.deepEqual(pcSections('mine', pcs, [{id: 'g', name: 'Games', members: ['b', 'gone']}], []).map(x => [x.name, x.list.map(d => d.node_id)]), [['Games', ['b']], ['No group', ['a']]]);
assert.deepEqual(pcSections('strength', pcs, [], [{node_id: 'a', tier: 'high'}]).map(x => [x.name, x.list.length]), [['Strong', 1], ['Not rated yet', 1]]);
assert.equal(pcSections('all', pcs)[0].list.length, 2);
assert.deepEqual(ratingText({tier: 'high', score: 71.6, reasons: {gpu: ['vram_mb:6144', 'cuda:13.3'], memory: ['no_memory_reported'], compute: ['threads:16']}, missing: ['memory']}),
  ['Strong, rated 72 of 100', '6 GB graphics memory, 16 threads, memory not measured']);
assert.equal(ratingText(null)[0], 'not rated yet');
// Chat: everyone, the rooms, then one conversation per PC, the latest first.
const listedChat = chatList({node_id: 'me', people: [{node_id: 'me', name: 'Here'}, {node_id: 'b', name: 'Laptop', online: true, chat: 'ready'}, {node_id: 'c', name: 'Phone', online: false, chat: 'off'}, {node_id: 'd', name: 'Attic', online: true, chat: 'off'}],
  conversations: [{id: 'pc:z', kind: 'pc', name: 'Old', last: {at_ms: 9}}, {id: 'room:1', kind: 'room', name: 'Film'}, {id: 'everyone', kind: 'everyone'}]});
assert.deepEqual(listedChat.map(c => c.name), ['Everyone', 'Film', 'Old', 'Attic', 'Laptop'], 'this PC and an offline one without chat are left out');
assert.deepEqual(chatList(null).map(c => c.id), ['everyone']);
const who = id => ({b: 'Laptop', c: 'Phone'})[id];
assert.equal(deliveryText({conversation: 'pc:b', state: 'delivered', seen_by: ['b']}, who), 'Seen');
assert.equal(deliveryText({conversation: 'room:1', state: 'waiting', seen_by: ['b'], waiting_for: ['c']}, who), 'Seen by Laptop, waiting for Phone');
assert.equal(deliveryText({conversation: 'everyone', state: 'delivered', skipped: ['c']}, who), 'Delivered, not sent to Phone');
assert.equal(deliveryText({state: 'failed'}, who), 'Not delivered: nobody can get it any more');
// Settings of a group or PC, and what it gets when it sets nothing.
assert.deepEqual(presetWith({notices: {volume: 50}}, 'busy', 'cpu_percent', 70), {notices: {volume: 50}, busy: {cpu_percent: 70}});
assert.deepEqual(presetWith({notices: {volume: 50}}, 'notices', 'volume', undefined), {notices: {}, busy: {}});
const layered = {network: {notices: {volume: 80}}, groups: [{id: 'g', members: ['b'], preset: {notices: {volume: 20}}}]};
assert.equal(usualValue(layered, 'network', 'notices', 'volume'), undefined);
assert.equal(usualValue(layered, 'g', 'notices', 'volume'), 80);
assert.equal(usualValue(layered, 'node:b', 'notices', 'volume'), 20);
assert.equal(usualValue(layered, 'node:a', 'notices', 'volume'), 80);
assert.deepEqual(matchItems([{label: 'My gigabyte'}, {label: 'Gigabyte'}, {label: 'Phone'}], 'gi').map(m => m.label), ['Gigabyte', 'My gigabyte']);

console.log(`Default dashboard module passed: ${total} bytes, CSP-safe, public routes only, view functions`);
