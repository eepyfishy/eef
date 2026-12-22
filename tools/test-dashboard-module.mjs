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
assert(total <= 200 * 1024, `dashboard is ${total} bytes, over its 200 KiB budget`);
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
const {nodeCards, roleText, coordinatorCard, remember, linePath, overviewTiles, graphLanes, noticeLog, mapLayout, historySeries, usageRows, modelsByNode, trimHistory, mergeSeries, parseRoute, routeHash, searchItems, totalsText, eventLine, graphChanges, linkWords, rememberLinks, modulesOn, modulePlan, CATALOGUE, nearestSample, chartRange, legendStep, gpuText, cudaText, backendRows, backendText} = new Function(
  `${block};return {nodeCards, roleText, coordinatorCard, remember, linePath, overviewTiles, graphLanes, noticeLog, mapLayout, historySeries, usageRows, modelsByNode, trimHistory, mergeSeries, parseRoute, routeHash, searchItems, totalsText, eventLine, graphChanges, linkWords, rememberLinks, modulesOn, modulePlan, CATALOGUE, nearestSample, chartRange, legendStep, gpuText, cudaText, backendRows, backendText};`)();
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
const cards = nodeCards(status, trust, now);
assert.deepEqual(cards.map(c => c.name), ['Desktop', 'Laptop']);
const laptop = Object.fromEntries(cards[1].rows.map(([k, v]) => [k, v]));
assert.equal(laptop.CPU, '37%');
assert.equal(laptop.RAM, '6.0 GB of 8.0 GB');
assert.equal(laptop['Disk free'], '32 GB');
assert.equal(laptop.Displays, '2560×1440 at 125%, 165 Hz (main)');
assert.equal(laptop['Last heard'], '2s ago');
assert.equal(laptop.Link, '12.5 ms, ±3.2 ms, 10% lost');
assert.deepEqual(cards[1].badges.map(b => b[0]), ['connected', 'busy: fullscreen app', 'yours', 'link degraded']);
const desktop = Object.fromEntries(cards[0].rows.map(([k, v]) => [k, v]));
for (const key of ['CPU', 'RAM', 'Disk free', 'Displays', 'Last heard']) assert.equal(desktop[key], 'not reported', key);
assert.equal(desktop.Link, 'not measured yet');
assert.deepEqual(cards[0].badges.map(b => b[0]), ['offline']);
assert.equal(roleText(status), 'This PC runs the coordinator (eef-pc) · eef 0.5.0 · 1 node connected');
assert.deepEqual(nodeCards({}, {}, now), []);
// The coordinator card: which PC, state, reachability and any standby.
const coordStatus = {name: 'eef', version: '0.5.0', coordinator: {id: 'eef-pc', priority: 100, state: 'active', connected_nodes: 2, pc: 'Gigabyte'},
  world: {uptime: 7200, devices: [{node_id: 'c', name: 'IdeaPad', connected: true, network: {coordinator: {coordinator_id: 'eef-b', state: 'standby'}}}]}};
const up = coordinatorCard(coordStatus, {last_ok_ms: now - 3000, failures: 0, since_ms: null}, now);
const upRows = Object.fromEntries(up.rows.map(([k, v]) => [k, v]));
assert.deepEqual(up.badges.map(b => b[0]), ['answering', 'active']);
assert.equal(upRows.PC, 'Gigabyte');
assert.equal(upRows['Last answer'], '3s ago');
assert.equal(upRows['Running for'], '2h');
assert.equal(upRows['Standby coordinator'], 'IdeaPad (connected)');
const down = coordinatorCard(coordStatus, {last_ok_ms: now - 30000, failures: 3, since_ms: now - 15000}, now);
const downRows = Object.fromEntries(down.rows.map(([k, v]) => [k, v]));
assert.equal(down.badges[0][0], 'not answering');
assert.equal(downRows.Unreachable, '3 tries since 15s ago');
assert.equal(downRows['Last answer'], '30s ago');
const none = coordinatorCard({}, {last_ok_ms: null, failures: 1, since_ms: now}, now);
const fenced = coordinatorCard({coordinator: {id: 'eef-gigabyte', state: 'active', epoch: 0, epoch_seen: 1}}, {last_ok_ms: now - 1000, failures: 0, since_ms: null}, now);
assert.ok(fenced.badges.some(([text]) => text === 'taken over by another coordinator'));
assert.ok(fenced.rows.some(([k, v]) => k === 'Epoch' && v === '0 (eef nodes hold 1)'));
assert.equal(Object.fromEntries(none.rows.map(([k, v]) => [k, v]))['Standby coordinator'], 'none');
// History, charts, tiles, graph lanes, notices and the map layout.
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
// Routes and search.
assert.deepEqual(parseRoute('#jobs/job/a%2Fb'), {page: 'jobs', panel: {kind: 'job', id: 'a/b'}});
assert.deepEqual(parseRoute('#nope'), {page: 'overview', panel: null});
assert.deepEqual(parseRoute(''), {page: 'overview', panel: null});
assert.deepEqual(parseRoute('#network'), {page: 'network', panel: null});
// Totals, the activity feed and links.
assert.equal(totalsText({world: {devices: [
  {connected: true, telemetry: {cpu: 0.4, ram_used_bytes: 2 * 1024 ** 3, ram_total_bytes: 8 * 1024 ** 3}},
  {connected: true, telemetry: {cpu: 0.2, ram_used_bytes: 1024 ** 3, ram_total_bytes: 8 * 1024 ** 3}},
  {connected: false}]}, models: [{node_id: 'a', model_id: 'm'}, {node_id: 'a', model_id: 'm'}]},
  [{status: 'running'}, {status: 'succeeded'}]), '2/3 PCs online · 30% CPU · 3.0/16.0 GB memory · 1 job running · 1 model');
assert.deepEqual(eventLine({topic: 'node.local_activity', timestamp_ms: 5, data: {node_id: 'n', busy: true, reasons: ['gpu_in_use']}}, {n: 'Gigabyte'}), [5, 'Gigabyte is busy (gpu in use)']);
assert.deepEqual(eventLine({topic: 'node.disconnected', timestamp_ms: 6, data: {node_id: 'n'}}, {n: 'Gigabyte'}), [6, 'Gigabyte left']);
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
const on = modulesOn([{node_id: 'a', capabilities: ['tts.speak']}, {node_id: 'b', capabilities: ['system.info']}]);
assert.deepEqual(on, {'eef.python': ['a'], 'eef.media': ['a'], 'eef.llamacpp': [], 'eef.input': []});
const plan = modulePlan([{id: 'eef.input', node: 'b', action: 'enable'}], on);
assert.deepEqual(plan.steps.map(s => s.command), ['eefn modules enable eef.python', 'eefn modules enable eef.input']);
assert.equal(plan.steps[0].why, 'needed by eef.input');
assert.deepEqual(plan.permissions, ['media.input_control']);
const off = modulePlan([{id: 'eef.python', node: 'a', action: 'disable'}], on);
assert.deepEqual(off.steps.map(s => `${s.action} ${s.id}`), ['disable eef.media', 'disable eef.python'], 'dependents go first');
assert.deepEqual(modulePlan([{id: 'eef.media', node: 'a', action: 'enable'}], on).steps, [], 'already running');
assert.deepEqual(modulePlan([{id: 'x.y', node: 'a', action: 'enable'}], on).notes, ['x.y is not a known module']);
assert.equal(CATALOGUE.length, 4);
assert.deepEqual(modulesOn([{node_id: 'g', telemetry: {backends: {llamacpp: {installed: true}}}}])['eef.llamacpp'], ['g'], 'llama.cpp shows where it is installed');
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
const found = searchItems({world: {devices: [{node_id: 'n1', name: 'Gigabyte'}, {node_id: 'n2', name: 'LAPTOP'}]},
  models: [{model_id: 'gemma4:latest'}, {model_id: 'gemma4:latest'}]}, [{graph_id: 'big-job', status: 'running'}], 'g');
assert.deepEqual(found.map(i => i.label), ['gemma4:latest', 'Gigabyte', 'big-job']);
assert.deepEqual(searchItems({}, [], ' '), []);
const graphs = [
  {graph_id: 'two-pc', status: 'running', parts: [
    {part_id: 'a', node_id: 'b', placed_on: 'b', status: 'succeeded', depends_on: []},
    {part_id: 'c', node_id: 'b', placed_on: 'a', status: 'running', depends_on: ['a']},
    {part_id: 'd', node_id: 'b', status: 'waiting', depends_on: ['a', 'c']}]},
  {graph_id: 'notice-5', status: 'succeeded', created_ms: 5, parts: [{part_id: 'notice', node_id: 'b', params: {title: 'Hi'}}]},
];
assert.deepEqual(overviewTiles(status, graphs).map(t => t[1]), ['1', '37%', '6.0 GB', '1']);
const lanes = graphLanes(graphs[0], {a: 'Desktop', b: 'Laptop'});
assert.equal(lanes.columns, 3);
assert.deepEqual(lanes.lanes.map(l => [l.name, l.parts.map(p => `${p.part_id}@${p.column}`)]),
  [['Desktop', ['c@1']], ['Laptop', ['a@0', 'd@2']]]);
assert.deepEqual(noticeLog(graphs, {b: 'Laptop'}), [{id: 'notice-5', node: 'Laptop', title: 'Hi', status: 'succeeded', ms: 5}]);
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
assert.deepEqual(usage.map(r => r[1]), ['85%', '—', '3%', '512 MiB']);
assert.equal(usage[0][2] >= usage[0][3], true, 'cpu is over its limit');
assert.equal(usage[2][3], null, 'a limit of 0 is off');
assert.deepEqual(usageRows(undefined), []);
const models = modelsByNode({world: {devices: [{node_id: 'g', name: 'Gigabyte'}]},
  models: [{node_id: 'g', model_id: 'gemma4:latest', backend: 'ollama', status: 'unloaded',
    model_metadata: {input_modalities: ['text', 'image'], capabilities: ['llm.infer']}}]});
assert.deepEqual(models, [{node_id: 'g', name: 'Gigabyte', models: [{id: 'gemma4:latest', backend: 'ollama', status: 'unloaded',
  inputs: ['text', 'image'], capabilities: ['llm.infer']}]}]);
console.log(`Default dashboard module passed: ${total} bytes, CSP-safe, public routes only, view functions`);
