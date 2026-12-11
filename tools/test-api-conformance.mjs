// Live conformance for docs/api/v1: a real coordinator (no eef nodes, no
// model) answers every probed read with JSON matching its published schema,
// refusals match the error schema, and the generated Python client works
// against it. The Rust client is tested by its own unit tests.
import assert from 'node:assert/strict';
import {readFile, writeFile, mkdtemp} from 'node:fs/promises';
import {join, resolve} from 'node:path';
import {spawn, spawnSync} from 'node:child_process';
import {createServer} from 'node:net';
import {randomBytes} from 'node:crypto';
import {readLoopbackCoordinatorTemplate, coordinatorTemplatePorts} from './local-test-network.mjs';
import {validate} from './json-schema-lite.mjs';

const root = resolve(import.meta.dirname, '..'), bin = resolve(process.env.EEF_TEST_BINARY_DIR || join(root, 'target/debug'));
const dir = resolve(root, 'docs/api/v1'), spec = JSON.parse(await readFile(join(dir, 'routes.json'), 'utf8'));
const schema = async file => JSON.parse(await readFile(join(dir, file), 'utf8'));
const scratch = await mkdtemp(join(root, '.validation', 'api-conformance-'));
const port = () => new Promise((yes, no) => { const s = createServer(); s.once('error', no); s.listen(0, '127.0.0.1', () => { const p = s.address().port; s.close(() => yes(p)); }); });
const web = await port(), gateway = await port(), config = join(scratch, 'eef.yaml');
await writeFile(config, coordinatorTemplatePorts(await readLoopbackCoordinatorTemplate(), web, gateway).replace('policy: prompt', 'policy: off'));
const env = {...process.env, APPDATA: join(scratch, 'appdata'), LOCALAPPDATA: join(scratch, 'localappdata'), EEF_DISCOVERY_DIR: join(scratch, 'discovery'),
  EEF_NODE_PSK: randomBytes(24).toString('hex'), HTTP_PROXY: '', HTTPS_PROXY: '', ALL_PROXY: '', NO_PROXY: '127.0.0.1,localhost'};
const child = spawn(join(bin, 'eef.exe'), ['--config', config, '--database', join(scratch, 'jobs.db'), '--no-brain', '--no-ui'], {cwd: root, env, windowsHide: true, stdio: ['ignore', 'pipe', 'pipe']});
let logs = '';
child.stdout.on('data', b => logs = (logs + b).slice(-65536)); child.stderr.on('data', b => logs = (logs + b).slice(-65536));
const base = 'http://127.0.0.1:' + web;
const call = async (method, path) => { const r = await fetch(base + path, {method, signal: AbortSignal.timeout(10000)}); const text = await r.text(); let body; try { body = JSON.parse(text); } catch { body = text; } return {status: r.status, body}; };
let passed = false;
try {
  for (let end = Date.now() + 45000; ;) {
    try { if ((await call('GET', '/api/diagnostics')).body.initialized) break; } catch {}
    if (Date.now() > end) throw Error('coordinator did not start');
    await new Promise(r => setTimeout(r, 200));
  }
  const probed = spec.routes.filter(r => r.probe);
  assert(probed.length >= 15, 'enough reads are probed');
  const mismatches = [];
  for (const route of probed) {
    const query = route.query && Object.entries(route.query).some(([, q]) => q.required) ? '?' + Object.entries(route.query).filter(([, q]) => q.required).map(([k]) => k + '=llm.infer').join('&') : '';
    const {status, body} = await call(route.method, route.path + query);
    if (status !== 200) { mismatches.push(`${route.method} ${route.path}: HTTP ${status} ${JSON.stringify(body).slice(0, 300)}`); continue; }
    for (const problem of validate(await schema(route.response), body)) mismatches.push(`${route.method} ${route.path} (${route.response}) ${problem}`);
  }
  assert.deepEqual(mismatches, [], 'every probed read answers 200 and matches its schema');
  // A refusal matches the published error shape.
  // A malformed query is refused by the HTTP framework before any handler, as plain text.
  const refused = await call('GET', '/api/commands/models/route?capability=llm.infer&unknown=1');
  assert.equal(refused.status, 400, JSON.stringify(refused));
  assert.equal(typeof refused.body, 'string', 'framework rejections are plain text, not error.json');
  const missingJob = await call('GET', '/api/jobs/00000000-0000-4000-8000-000000000000');
  assert(missingJob.status >= 400, JSON.stringify(missingJob));
  assert.deepEqual(validate(await schema(spec.error), missingJob.body), [], 'job refusal matches the error schema');
  // The generated Python client, against the same coordinator.
  const python = process.env.EEF_TEST_PYTHON || 'python';
  const script = `import sys, json\nsys.path.insert(0, sys.argv[1])\nfrom eef_api import EefClient, EefApiError\nc = EefClient(sys.argv[2])\n` +
    `d = c.diagnostics()\nassert d["report_type"] == "coordinator_diagnostics", d\nn = c.nodes_status()\nassert n["report_type"] == "coordinator_node_trust", n\n` +
    `r = c.model_route_preview(query={"capability": "llm.infer"})\nassert isinstance(r, dict)\n` +
    `try:\n    c.model_route_preview(query={"capability": "llm.infer", "unknown": "1"})\n    raise SystemExit("malformed query was not refused")\nexcept EefApiError as e:\n    assert e.status == 400 and isinstance(e.body, str), (e.status, e.body)\n` +
    `try:\n    c.jobs_get("00000000-0000-4000-8000-000000000000")\n    raise SystemExit("missing job was not refused")\nexcept EefApiError as e:\n    assert e.status >= 400 and "error" in e.body, e.body\nprint("python client ok")\n`;
  const ran = spawnSync(python, ['-I', '-B', '-c', script, join(root, 'clients/python'), base], {encoding: 'utf8', timeout: 60000});
  assert.equal(ran.status, 0, ran.stdout + ran.stderr);
  console.log(`Local API conformance passed: ${probed.length} reads match their schemas; refusals and the Python client checked`);
  passed = true;
} finally {
  child.kill();
  await new Promise(r => child.once('close', r));
  if (!passed) console.error(logs.slice(-4000));
}
