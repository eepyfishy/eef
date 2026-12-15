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
  assert(!/https?:\/\//.test(body), `${name} must not reach another host`);
}
assert(!/<script(?![^>]*\bsrc=)[^>]*>/i.test(html), 'no inline scripts');
assert(!/\son[a-z]+=/i.test(html), 'no inline event handlers');
assert(!/\sstyle=/i.test(html), 'no inline style attributes');
assert(!/innerHTML|outerHTML|insertAdjacentHTML|eval\(|new Function/.test(js), 'text is set as text, never as markup');
// Only public API routes.
const routes = JSON.parse(readFileSync(new URL('../docs/api/v1/routes.json', import.meta.url), 'utf8')).routes;
for (const [, path] of js.matchAll(/get\('([^']+)'\)/g)) {
  assert(routes.some(r => r.method === 'GET' && r.path === path), `${path} is not a documented route`);
}
// View functions.
const block = js.slice(js.indexOf('// view:begin'), js.indexOf('// view:end'));
assert(block.length > 200, 'view markers are missing');
const {nodeCards, roleText, coordinatorCard} = new Function(`${block};return {nodeCards, roleText, coordinatorCard};`)();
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
assert.equal(roleText(status), 'This PC runs the coordinator (eef-pc) · eef 0.5.0 · 1 eef node connected');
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
assert.equal(Object.fromEntries(none.rows.map(([k, v]) => [k, v]))['Standby coordinator'], 'none');
console.log(`Default dashboard module passed: ${total} bytes, CSP-safe, public routes only, view functions`);
