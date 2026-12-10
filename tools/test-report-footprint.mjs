// Checks tools/report-footprint.mjs on a synthetic installer: a small stored
// ZIP behind a fake program, with the installer payload footer.
import assert from 'node:assert/strict';
import {mkdtemp, writeFile, mkdir, readFile} from 'node:fs/promises';
import {join, resolve} from 'node:path';
import {payloadSize, measure, overBudget, markdown} from './report-footprint.mjs';

const root = resolve(import.meta.dirname, '..');
await mkdir(join(root, '.validation'), {recursive: true});
const scratch = await mkdtemp(join(root, '.validation/footprint-'));

function storedZip(files) {
  const locals = [], central = [];
  let offset = 0;
  for (const [name, text] of files) {
    const data = Buffer.from(text), path = Buffer.from(name);
    const local = Buffer.alloc(30);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt32LE(data.length, 18);
    local.writeUInt32LE(data.length, 22);
    local.writeUInt16LE(path.length, 26);
    const header = Buffer.alloc(46);
    header.writeUInt32LE(0x02014b50, 0);
    header.writeUInt32LE(data.length, 20);
    header.writeUInt32LE(data.length, 24);
    header.writeUInt16LE(path.length, 28);
    header.writeUInt32LE(offset, 42);
    locals.push(local, path, data);
    central.push(header, path);
    offset += 30 + path.length + data.length;
  }
  const directory = Buffer.concat(central);
  const end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0);
  end.writeUInt16LE(files.length, 8);
  end.writeUInt16LE(files.length, 10);
  end.writeUInt32LE(directory.length, 12);
  end.writeUInt32LE(offset, 16);
  return Buffer.concat([...locals, directory, end]);
}

const zip = storedZip([['eefn.exe', 'x'.repeat(1000)], ['python/', ''], ['python/lib.py', 'y'.repeat(234)]]);
const footer = Buffer.alloc(16);
footer.writeBigUInt64LE(BigInt(zip.length), 0);
footer.write('EEFINST1', 8, 'latin1');
const installer = Buffer.concat([Buffer.from('MZ program bytes'), zip, footer]);
await writeFile(join(scratch, 'eefn-installer.exe'), installer);
await writeFile(join(scratch, 'eef-tray.exe'), Buffer.alloc(4096));

assert.deepEqual(payloadSize(join(scratch, 'eefn-installer.exe')), {files: 2, bytes: 1234});
const report = measure({apps: scratch, installers: scratch});
assert.deepEqual(report.applications, {'eef-tray.exe': {size_bytes: 4096}});
assert.deepEqual(report.installers['eefn-installer.exe'], {size_bytes: installer.length, installed_bytes: 1234, installed_files: 2});
assert.match(markdown(report), /\| eefn-installer\.exe \| .* \| .* \(2 files\) \|/);

assert.deepEqual(overBudget(report, {_note: 'x', installers: {'eefn-installer.exe': {installed_bytes: 1234}}}), []);
const over = overBudget(report, {installers: {'eefn-installer.exe': {installed_bytes: 1233}}, applications: {'eef.exe': {size_bytes: 1}}});
assert.equal(over.length, 1);
assert.match(over[0], /installers\.eefn-installer\.exe\.installed_bytes is 1234 bytes, over the budget of 1233/);

await writeFile(join(scratch, 'eef-installer.exe'), Buffer.from('MZ no payload'));
assert.throws(() => payloadSize(join(scratch, 'eef-installer.exe')), /footer is missing|short read/);

const budget = JSON.parse(await readFile(join(root, 'tools/footprint-budget.json'), 'utf8'));
for (const group of ['applications', 'installers']) assert.ok(Object.keys(budget[group]).length > 0, `${group} budget`);
console.log('Footprint report validation passed: payload sizes, budget limits, missing payload refused');
