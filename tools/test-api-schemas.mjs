// Static checks for the published local API (docs/api/v1): every route the
// coordinator registers is listed and nothing else, every schema exists and
// uses only the supported keywords, and the generated clients are current.
// No processes or network. The live check is tools/test-api-conformance.mjs.
import assert from 'node:assert/strict';
import {readFileSync, readdirSync} from 'node:fs';
import {resolve} from 'node:path';
import {coordinatorRoutes, routesFromSource} from './api-routes.mjs';
import {validate} from './json-schema-lite.mjs';
import {generate, rustLayoutFree} from './generate-api-clients.mjs';

const root = resolve(import.meta.dirname, '..');
const dir = resolve(root, 'docs/api/v1');
const spec = JSON.parse(readFileSync(resolve(dir, 'routes.json'), 'utf8'));
assert.equal(spec.schema_version, 1);

// The parser itself, on a small router.
assert.deepEqual(routesFromSource(`pub fn router_with_ui() { app.route("/api/a", get(a).post(b))
  .route(\n "/api/c/{id}",\n post(c).layer(axum::extract::DefaultBodyLimit::max(4096)),\n)
  .route("/x", get(x)).route("/api/d", delete(d)).with_state(s) }`),
  [{method: 'GET', path: '/api/a', handler: 'a'}, {method: 'POST', path: '/api/a', handler: 'b'},
   {method: 'POST', path: '/api/c/{id}', handler: 'c'}, {method: 'DELETE', path: '/api/d', handler: 'd'}]);

const key = r => `${r.method} ${r.path}`;
const served = coordinatorRoutes(root);
const listed = spec.routes;
const missing = served.filter(r => !listed.some(l => key(l) === key(r))).map(key);
const extra = listed.filter(l => !served.some(r => key(r) === key(l))).map(key);
assert.deepEqual(missing, [], 'routes the coordinator serves but docs/api/v1/routes.json does not list');
assert.deepEqual(extra, [], 'routes docs/api/v1/routes.json lists but the coordinator does not serve');
assert.deepEqual(Object.keys(spec.permissions).filter(p => !listed.some(r => r.needs === p) && p !== 'notices'), [], 'every permission is used');
assert.equal(new Set(listed.map(key)).size, listed.length, 'each route is listed once');
assert.equal(new Set(listed.map(r => r.operation)).size, listed.length, 'operation names are unique');
for (const route of listed) {
  const handler = served.find(r => key(r) === key(route)).handler;
  assert.equal(route.operation, handler, `${key(route)}: operation is its handler name`);
  assert.deepEqual(route.path_params ?? [], [...route.path.matchAll(/\{(\w+)\}/g)].map(m => m[1]), `${key(route)}: path parameters`);
  assert(['published', 'shape_only'].includes(route.contract), key(route));
  assert.equal(route.contract === 'published', route.response !== 'schemas/object.json', `${key(route)}: published routes have their own schema`);
  assert(route.about?.length >= 5 && route.about.length <= 120, `${key(route)}: say in "about" what it does`);
  assert(route.needs in spec.permissions, `${key(route)}: "needs" names one of the permissions in routes.json`);
  if (route.probe) assert.equal(route.method, 'GET', `${key(route)}: only reads are probed`);
}

// Every schema file is referenced, parses and uses supported keywords only.
const referenced = new Set([spec.error, ...listed.flatMap(r => [r.request, r.response]).filter(Boolean)]);
const files = readdirSync(resolve(dir, 'schemas')).map(f => 'schemas/' + f);
assert.deepEqual([...referenced].filter(f => !files.includes(f)), [], 'referenced schemas exist');
assert.deepEqual(files.filter(f => !referenced.has(f)), [], 'every schema is referenced');
for (const file of files) {
  const schema = JSON.parse(readFileSync(resolve(dir, file), 'utf8'));
  assert.equal(schema.$schema, 'https://json-schema.org/draft/2020-12/schema', file);
  const walk = (sub, path) => [...validate(sub, Symbol.for('none')).filter(p => p.includes('not supported')).map(p => path + p),
    ...Object.entries(sub.properties ?? {}).flatMap(([k, v]) => walk(v, path + '.' + k)), ...(sub.items ? walk(sub.items, path + '[]') : [])];
  assert.deepEqual(walk(schema, file), [], 'unsupported schema keywords');
}

// The validator, on known values.
const node = JSON.parse(readFileSync(resolve(dir, 'schemas/node-trust.json'), 'utf8'));
const good = {report_type: 'coordinator_node_trust', runtime_id: 'r', enforced: true, nodes_truncated: false, recent_changes: [], execution_authorized: false,
  nodes: [{node_id: 'pc', trust: 'borrowed', source: 'recorded', connected: true, schedulable: false, busy: true, busy_reasons: ['gpu_in_use']}]};
assert.deepEqual(validate(node, good), []);
assert.match(validate(node, {...good, execution_authorized: true}).join(), /execution_authorized/);
assert.match(validate(node, {...good, nodes: [{...good.nodes[0], trust: 'friend'}]}).join(), /friend/);
assert.match(validate(node, {...good, nodes: [{node_id: 'pc'}]}).join(), /missing trust/);
const screen = {bounds: {x: 0, y: 0, width: 2560, height: 1440}, work_area: {x: 0, y: 0, width: 2560, height: 1392}, scale_percent: 125, refresh_hz: 165, primary: true};
assert.deepEqual(validate(node, {...good, nodes: [{...good.nodes[0], displays: [screen, {...screen, primary: false, refresh_hz: null}]}]}), []);
assert.deepEqual(validate(node, {...good, nodes: [{...good.nodes[0], displays: null}]}), []);
assert.match(validate(node, {...good, nodes: [{...good.nodes[0], displays: [{...screen, scale_percent: 5}]}]}).join(), /scale_percent/);

// Generated clients match routes.json.
for (const [file, text] of Object.entries(generate())) {
  const current = readFileSync(resolve(root, file), 'utf8').replace(/\r\n/g, '\n');
  assert(file.endsWith('.rs') ? rustLayoutFree(current) === rustLayoutFree(text) : current === text,
    `${file} is out of date; run node tools/generate-api-clients.mjs`);
}
console.log(`Local API schemas passed: ${listed.length} routes match the router (${listed.filter(r => r.contract === 'published').length} with field-level schemas); clients current`);
