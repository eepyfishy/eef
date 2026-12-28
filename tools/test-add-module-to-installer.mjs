// Checks tools/add-module-to-installer.mjs with a made-up installer.
import {mkdtemp, readFile, rm, writeFile} from 'node:fs/promises';
import {execFileSync, spawnSync} from 'node:child_process';
import {createHash} from 'node:crypto';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {crc32} from 'node:zlib';
import assert from 'node:assert/strict';

const tool = join(import.meta.dirname, 'add-module-to-installer.mjs');
const sha256 = data => createHash('sha256').update(data).digest('hex');
function zip(files) {
  const parts = [], directory = [];
  let offset = 0;
  for (const [name, text] of files) {
    const label = Buffer.from(name), data = Buffer.from(text), common = Buffer.alloc(26);
    common.writeUInt16LE(20, 0); common.writeUInt32LE(crc32(data), 10); common.writeUInt32LE(data.length, 14); common.writeUInt32LE(data.length, 18); common.writeUInt16LE(label.length, 22);
    const tail = Buffer.alloc(14);
    tail.writeUInt32LE(offset, 10);
    directory.push(Buffer.concat([Buffer.from([0x50, 0x4b, 1, 2, 20, 0]), common, tail, label]));
    parts.push(Buffer.concat([Buffer.from([0x50, 0x4b, 3, 4]), common, label, data]));
    offset += parts.at(-1).length;
  }
  const central = Buffer.concat(directory), end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0); end.writeUInt16LE(files.length, 8); end.writeUInt16LE(files.length, 10);
  end.writeUInt32LE(central.length, 12); end.writeUInt32LE(offset, 16);
  return Buffer.concat([...parts, central, end]);
}
// Read back with another reader than the tool's own.
const read = `import io, json, struct, sys, zipfile
b = open(sys.argv[1], 'rb').read()
assert b[-8:] == b'EEFINST1'
n = struct.unpack('<Q', b[-16:-8])[0]
z = zipfile.ZipFile(io.BytesIO(b[-16 - n:-16]))
assert z.testzip() is None
print(json.dumps({'start': b[:-16 - n].hex(), 'files': [[i.filename.replace(chr(92), '/'), z.read(i).hex()] for i in z.infolist()]}))`;

const folder = await mkdtemp(join(tmpdir(), 'eef-installer-'));
try {
  const file = name => join(folder, name);
  const stub = Buffer.from('MZ the setup program'), program = 'the program';
  const build = async (name, bundle, after = '') => {
    const inventory = [{path: 'eefn.exe', bytes: program.length, sha256: sha256(program)}, {path: 'module-pins.json', bytes: 1, sha256: '0'}];
    // As Windows PowerShell writes them: backslashes, and a mark in front.
    const payload = zip([['bundle.json', `\uFEFF${JSON.stringify({name: bundle, version: '1.0.0'})}`], ['eefn.exe', program], ['shipped-modules\\eef.connect-module.zip', 'connect'],
      ['module-pins.json', JSON.stringify({schema_version: 1, modules: {'eef.connect': {version: '1.0.0', sha256: sha256('connect')}}})], ['files.sha256.json', JSON.stringify(inventory)]]);
    const length = Buffer.alloc(8);
    length.writeBigUInt64LE(BigInt(payload.length));
    await writeFile(file(name), Buffer.concat([stub, payload, length, Buffer.from(`EEFINST1${after}`)]));
  };
  const module = async (name, manifest) => { const data = zip([['module.json', JSON.stringify(manifest)], ['bin/helper.exe', 'x']]); await writeFile(file(name), data); return data; };
  const run = (...names) => spawnSync(process.execPath, [tool, ...names.map(file)], {encoding: 'utf8'});
  await build('eefn.exe', 'eefn');
  const added = await module('memory.zip', {id: 'someone.memory', version: '1.2.0'});
  const made = run('eefn.exe', 'memory.zip', 'new.exe');
  assert.equal(made.status, 0, made.stderr);
  const said = JSON.parse(made.stdout);
  assert.deepEqual([said.module, said.version, said.sha256], ['someone.memory', '1.2.0', sha256(await readFile(file('new.exe')))]);

  const python = process.platform === 'win32' ? 'python' : 'python3';
  const found = JSON.parse(execFileSync(python, ['-I', '-c', read, file('new.exe')], {encoding: 'utf8'}));
  assert.equal(found.start, stub.toString('hex'), 'the setup program is the same');
  const files = new Map(found.files.map(([name, data]) => [name, Buffer.from(data, 'hex')]));
  assert.equal(files.size, found.files.length, 'nothing is in it twice');
  assert.equal(files.get('eefn.exe').toString(), program);
  assert(files.get('shipped-modules/someone.memory-module.zip').equals(added));
  assert.deepEqual(JSON.parse(files.get('module-pins.json')).modules, {'eef.connect': {version: '1.0.0', sha256: sha256('connect')}, 'someone.memory': {version: '1.2.0', sha256: sha256(added)}});
  const inventory = JSON.parse(files.get('files.sha256.json'));
  assert.deepEqual(inventory.map(entry => entry.path).sort(), ['eefn.exe', 'module-pins.json', 'shipped-modules/someone.memory-module.zip']);
  for (const entry of inventory) assert.deepEqual([entry.bytes, entry.sha256], [files.get(entry.path).length, sha256(files.get(entry.path))], entry.path);

  const offer = spawnSync(process.execPath, [tool, ...['eefn.exe', 'memory.zip', 'offer.exe'].map(file), '--offer'], {encoding: 'utf8'});
  assert.equal(offer.status, 0, offer.stderr);
  const offered = new Map(JSON.parse(execFileSync(python, ['-I', '-c', read, file('offer.exe')], {encoding: 'utf8'})).files);
  assert.equal(JSON.parse(Buffer.from(offered.get('module-pins.json'), 'hex')).modules['someone.memory'].offer, true);

  const refuses = (what, ...names) => { const tried = run(...names); assert.notEqual(tried.status, 0, what); assert.match(tried.stderr, what); };
  refuses(/EEXIST/, 'eefn.exe', 'memory.zip', 'new.exe');
  await build('eef.exe', 'eef');
  refuses(/only the eef node installer/, 'eef.exe', 'memory.zip', 'other.exe');
  await build('signed.exe', 'eefn', 'certificate');
  refuses(/not an unsigned/, 'signed.exe', 'memory.zip', 'other.exe');
  await module('own.zip', {id: 'eef.connect', version: '9.0.0'});
  refuses(/come with its build/, 'eefn.exe', 'own.zip', 'other.exe');
  await module('path.zip', {id: '../x', version: '1.0.0'});
  refuses(/no usable id/, 'eefn.exe', 'path.zip', 'other.exe');
  console.log('One installer with a module passed');
} finally {
  await rm(folder, {recursive: true, force: true});
}
