// Synthetic checks for tools/extract-installer-payload.mjs: stored and deflated
// entries, Windows separators, damaged data and entries that leave the folder.
import assert from 'node:assert/strict';
import {mkdtemp, readFile, rm} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {deflateRawSync, crc32} from 'node:zlib';
import {extract, entries} from './extract-installer-payload.mjs';

function installer(files, {damage = false} = {}) {
  const locals = [], centrals = [];
  let offset = 0;
  for (const {name, data, deflate} of files) {
    const body = deflate ? deflateRawSync(data) : data;
    const nameBytes = Buffer.from(name, 'utf8');
    const crc = crc32(data) ^ (damage ? 1 : 0);
    const local = Buffer.alloc(30);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt16LE(deflate ? 8 : 0, 8);
    local.writeUInt32LE(crc >>> 0, 14);
    local.writeUInt32LE(body.length, 18);
    local.writeUInt32LE(data.length, 22);
    local.writeUInt16LE(nameBytes.length, 26);
    const central = Buffer.alloc(46);
    central.writeUInt32LE(0x02014b50, 0);
    central.writeUInt16LE(deflate ? 8 : 0, 10);
    central.writeUInt32LE(crc >>> 0, 16);
    central.writeUInt32LE(body.length, 20);
    central.writeUInt32LE(data.length, 24);
    central.writeUInt16LE(nameBytes.length, 28);
    central.writeUInt32LE(offset, 42);
    locals.push(local, nameBytes, body);
    centrals.push(central, nameBytes);
    offset += 30 + nameBytes.length + body.length;
  }
  const directory = Buffer.concat(centrals);
  const end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0);
  end.writeUInt16LE(files.length, 8);
  end.writeUInt16LE(files.length, 10);
  end.writeUInt32LE(directory.length, 12);
  end.writeUInt32LE(offset, 16);
  const zip = Buffer.concat([...locals, directory, end]);
  const footer = Buffer.alloc(16);
  footer.writeBigUInt64LE(BigInt(zip.length), 0);
  footer.write('EEFINST1', 8, 'latin1');
  return Buffer.concat([Buffer.from('MZ stub bytes'), zip, footer]);
}

const scratch = await mkdtemp(join(tmpdir(), 'eef-extract-'));
try {
  const text = Buffer.from('eef '.repeat(500));
  const good = installer([
    {name: 'eef.exe', data: Buffer.from('binary')},
    {name: 'config\\default_identity.yaml', data: text, deflate: true},
  ]);
  assert.deepEqual(entries(good).map(e => e.name), ['eef.exe', 'config\\default_identity.yaml']);
  assert.equal(extract(good, join(scratch, 'good')), 2);
  assert.deepEqual(await readFile(join(scratch, 'good', 'config', 'default_identity.yaml')), text);
  assert.equal((await readFile(join(scratch, 'good', 'eef.exe'), 'utf8')), 'binary');
  assert.throws(() => extract(good, join(scratch, 'good')), /refusing to overwrite/);
  for (const name of ['..\\outside.txt', '../outside.txt', '/abs.txt', 'C:\\drive.txt']) {
    assert.throws(() => extract(installer([{name, data: text}]), join(scratch, 'escape')), /leaves the folder/, name);
  }
  assert.throws(() => extract(installer([{name: 'a.txt', data: text, deflate: true}], {damage: true}), join(scratch, 'bad')), /damaged/);
  assert.throws(() => entries(Buffer.from('no footer here at all')), /footer is missing/);
  console.log('Installer payload extraction passed: stored, deflated, Windows separators, damage and escapes refused');
} finally {
  await rm(scratch, {recursive: true, force: true});
}
