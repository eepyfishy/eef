// Read the coordinator's HTTP routes from crates/eef/src/api.rs, the single
// place they are registered. Returns [{method, path, handler}] sorted by path,
// then method. Used to check docs/api/v1/routes.json and to generate clients.
import {readFileSync} from 'node:fs';
import {resolve} from 'node:path';

export function routesFromSource(source) {
  const start = source.indexOf('pub fn router_with_ui(');
  if (start < 0) throw new Error('router_with_ui not found');
  const body = source.slice(start);
  const routes = [];
  let at = 0;
  for (;;) {
    const open = body.indexOf('.route(', at);
    if (open < 0) break;
    let depth = 0, end = open + 6;
    for (; end < body.length; end++) {
      if (body[end] === '(') depth++;
      else if (body[end] === ')' && --depth === 0) break;
    }
    const inner = body.slice(open + 7, end);
    const path = inner.match(/^\s*"([^"]+)"/)?.[1];
    if (!path) throw new Error('route without a literal path near ' + inner.slice(0, 60));
    for (const m of inner.matchAll(/(?:^|[\s.,(])(get|post|put|delete|patch)\(\s*([a-z_][a-z0-9_]*)\s*\)/g)) {
      routes.push({method: m[1].toUpperCase(), path, handler: m[2]});
    }
    at = end;
    if (body.slice(end).match(/^\)\s*\n\s*\.with_state|^\)\s*$/)) break;
  }
  return routes.filter(r => r.path.startsWith('/api/'))
    .sort((a, b) => a.path.localeCompare(b.path) || a.method.localeCompare(b.method));
}

export function coordinatorRoutes(root = resolve(import.meta.dirname, '..')) {
  return routesFromSource(readFileSync(resolve(root, 'crates/eef/src/api.rs'), 'utf8'));
}

if (process.argv[1] && resolve(process.argv[1]) === resolve(import.meta.filename)) {
  for (const r of coordinatorRoutes()) console.log(r.method.padEnd(6), r.path, r.handler);
}
