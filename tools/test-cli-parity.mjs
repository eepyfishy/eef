// Every coordinator route has a command (docs/api/v1/cli-parity.json): the
// eef command line calls it (its path or its generated client function
// appears in the command-line source), a command covers the same records
// without the route, it is a listed exception, or it is a listed gap. New
// routes must take one of these; entries must match real routes.
import assert from 'node:assert/strict';
import {readFileSync, readdirSync} from 'node:fs';
import {resolve} from 'node:path';

const root = resolve(import.meta.dirname, '..');
const spec = JSON.parse(readFileSync(resolve(root, 'docs/api/v1/routes.json'), 'utf8'));
const parity = JSON.parse(readFileSync(resolve(root, 'docs/api/v1/cli-parity.json'), 'utf8'));
assert.equal(parity.schema_version, 1);
const dir = resolve(root, 'crates/eef/src');
const cli = readdirSync(dir).filter(f => f.endsWith('.rs') && !['api.rs', 'api_client.rs'].includes(f))
  .map(f => readFileSync(resolve(dir, f), 'utf8')).join('\n');
const main = readFileSync(resolve(dir, 'main.rs'), 'utf8');
const kebab = text => text.replace(/([a-z0-9])([A-Z])/g, '$1-$2').toLowerCase();
const subcommands = new Set([...main.matchAll(/^\s{4}([A-Z][A-Za-z]+)\s*[{(,]/gm)].map(m => kebab(m[1])));
const operations = new Set(spec.routes.map(r => r.operation));
const listed = {...parity.covered, ...parity.exceptions, ...parity.gaps};
for (const name of Object.keys(listed)) assert(operations.has(name), `cli-parity.json lists ${name}, which is not a route`);
assert.equal(Object.keys(listed).length,
  Object.keys(parity.covered).length + Object.keys(parity.exceptions).length + Object.keys(parity.gaps).length,
  'a route is listed once');
for (const [name, command] of Object.entries(parity.covered)) {
  assert(subcommands.has(command.split(' ')[0]), `${name}: eef has no ${command.split(' ')[0]} command`);
}
const called = route => {
  const base = route.path.replace(/\/?\{\w+\}.*$/, '');
  return [`"${base}"`, `"${base}?`, `"${base}/`, `}${base}"`, `}${base}?`, `}${base}/`].some(form => cli.includes(form))
    || cli.includes(`api_client::${route.operation}(`) || cli.includes(`.${route.operation}(`);
};
const missing = spec.routes.filter(r => !called(r) && !(r.operation in listed)).map(r => `${r.method} ${r.path} (${r.operation})`);
assert.deepEqual(missing, [], 'routes with no command: call them from the eef command line or list them in docs/api/v1/cli-parity.json');
const stale = Object.keys(parity.gaps).filter(name => called(spec.routes.find(r => r.operation === name)));
assert.deepEqual(stale, [], 'gaps the command line now covers: remove them from cli-parity.json');
console.log(`CLI parity passed: ${spec.routes.length} routes, ${Object.keys(parity.gaps).length} known gaps`);
