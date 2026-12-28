// Runs several test files of this folder, some at the same time, and prints
// what each said once it is done: node tools/run-together.mjs NAME NAME ...
import {spawn} from 'node:child_process';
import {join} from 'node:path';

const waiting = process.argv.slice(2), failed = [];
if (!waiting.length) throw Error('Name at least one test');
async function worker() {
  for (let name; (name = waiting.shift());) {
    const from = Date.now();
    const child = spawn(process.execPath, [join(import.meta.dirname, name + '.mjs')], {windowsHide: true, stdio: ['ignore', 'pipe', 'pipe']});
    let said = '';
    for (const stream of [child.stdout, child.stderr]) stream.on('data', data => said += data);
    const code = await new Promise(done => { child.on('error', error => { said += error; done(-1); }); child.on('close', done); });
    console.log(`--- ${name}: ${code === 0 ? 'passed' : `FAILED (${code})`} after ${Math.round((Date.now() - from) / 1000)} s\n${said}`);
    if (code !== 0) failed.push(name);
  }
}
await Promise.all([1, 2, 3].map(worker));
if (failed.length) {
  console.error('Failed: ' + failed.join(', '));
  process.exit(1);
}
