// Makes one installer that brings the eef node and a module, such as eve, from
// a finished eefn-installer.exe. eefn installs what is in shipped-modules on
// its first start, turned on (docs/MODULES.md); the module still asks the
// person for everything its manifest lists. Prints what it made. Usage:
//   node tools/add-module-to-installer.mjs <eefn-installer.exe> <module.zip> <new.exe> [--offer]
// With --offer it is only offered: installed when someone presses Get there.
import {readFile, writeFile} from 'node:fs/promises';
import {createHash} from 'node:crypto';
import {crc32, deflateRawSync, inflateRawSync} from 'node:zlib';
import {resolve} from 'node:path';

const MAGIC = Buffer.from('EEFINST1');
const sha256 = data => createHash('sha256').update(data).digest('hex');
const plain = name => name.replaceAll('\\', '/');

// The entries of a zip without ZIP64, each still packed as it was.
function entries(zip) {
  let end = zip.length - 22;
  while (end >= 0 && zip.readUInt32LE(end) !== 0x06054b50) end -= 1;
  if (end < 0) throw Error('not a zip archive');
  const count = zip.readUInt16LE(end + 10), found = [];
  let at = zip.readUInt32LE(end + 16);
  if (count === 0xffff || at === 0xffffffff) throw Error('ZIP64 archives are not supported');
  for (let i = 0; i < count; i += 1) {
    if (zip.readUInt32LE(at) !== 0x02014b50) throw Error('the zip directory is damaged');
    const [name, extra, note] = [28, 30, 32].map(o => zip.readUInt16LE(at + o)), local = zip.readUInt32LE(at + 42);
    const start = local + 30 + zip.readUInt16LE(local + 26) + zip.readUInt16LE(local + 28);
    found.push({name: zip.toString('utf8', at + 46, at + 46 + name), flags: zip.readUInt16LE(at + 8), method: zip.readUInt16LE(at + 10),
      time: zip.readUInt32LE(at + 12), crc: zip.readUInt32LE(at + 16), size: zip.readUInt32LE(at + 24), attributes: zip.readUInt32LE(at + 38),
      packed: zip.subarray(start, start + zip.readUInt32LE(at + 20))});
    at += 46 + name + extra + note;
  }
  return found;
}
function content(entry) {
  if (![0, 8].includes(entry.method)) throw Error(`${entry.name} is packed in an unknown way`);
  const data = entry.method === 8 ? inflateRawSync(entry.packed) : entry.packed;
  if (data.length !== entry.size || crc32(data) !== entry.crc) throw Error(`${entry.name} is damaged`);
  return data;
}
const packed = (name, data) => ({name, flags: 0x800, method: 8, time: 0x210000, crc: crc32(data), size: data.length, attributes: 0, packed: deflateRawSync(data, {level: 9})});
function pack(list) {
  const parts = [], directory = [];
  let offset = 0;
  for (const entry of list) {
    const label = Buffer.from(entry.name), common = Buffer.alloc(26);
    // The sizes are in front, so nothing follows the data any more.
    common.writeUInt16LE(20, 0); common.writeUInt16LE(entry.flags & ~8, 2); common.writeUInt16LE(entry.method, 4); common.writeUInt32LE(entry.time, 6);
    common.writeUInt32LE(entry.crc, 10); common.writeUInt32LE(entry.packed.length, 14); common.writeUInt32LE(entry.size, 18); common.writeUInt16LE(label.length, 22);
    const tail = Buffer.alloc(14);
    tail.writeUInt32LE(entry.attributes, 6); tail.writeUInt32LE(offset, 10);
    directory.push(Buffer.from([0x50, 0x4b, 1, 2, 20, 0]), common, tail, label);
    parts.push(Buffer.from([0x50, 0x4b, 3, 4]), common, label, entry.packed);
    offset += 30 + label.length + entry.packed.length;
  }
  const central = Buffer.concat(directory), end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0); end.writeUInt16LE(list.length, 8); end.writeUInt16LE(list.length, 10);
  end.writeUInt32LE(central.length, 12); end.writeUInt32LE(offset, 16);
  return Buffer.concat([...parts, central, end]);
}

const [from, archive, to, how] = process.argv.slice(2);
if (!from || !archive || !to || ![undefined, '--offer'].includes(how)) throw Error('usage: add-module-to-installer.mjs <eefn-installer.exe> <module.zip> <new.exe> [--offer]');
if (resolve(from) === resolve(to)) throw Error('write the new installer to another file');
const installer = await readFile(from), module = await readFile(archive);
// Signing puts a certificate behind the payload; changing it would break that.
if (!installer.subarray(-8).equals(MAGIC)) throw Error('this is not an unsigned eef installer');
const size = Number(installer.readBigUInt64LE(installer.length - 16)), start = installer.length - 16 - size;
if (!(start > 0)) throw Error('the installer is damaged');
const list = entries(installer.subarray(start, installer.length - 16));
const find = name => {
  const entry = list.find(entry => plain(entry.name) === name);
  if (!entry) throw Error(`the installer has no ${name}`);
  return entry;
};
const json = entry => JSON.parse(content(entry).toString('utf8').replace(/^\uFEFF/, ''));
const bundle = json(find('bundle.json'));
if (bundle.name !== 'eefn') throw Error('only the eef node installer can bring a module');
const inside = entries(module).find(entry => entry.name === 'module.json');
if (!inside) throw Error('the archive is not a module');
const {id, version} = json(inside);
if (!/^[a-z0-9]+([.-][a-z0-9]+)+$/.test(id) || typeof version !== 'string') throw Error('the module has no usable id or version');
if (id.startsWith('eef.')) throw Error('eef\'s own modules come with its build');

const change = new Map(), put = (name, data) => change.set(name, data);
const pins = json(find('module-pins.json')), shipped = `shipped-modules/${id}-module.zip`;
pins.modules[id] = {version, sha256: sha256(module), ...(how ? {offer: true} : {})};
put('module-pins.json', Buffer.from(JSON.stringify(pins, null, 2)));
put(shipped, module);
const inventory = json(find('files.sha256.json')).filter(file => !change.has(file.path));
for (const [path, data] of change) inventory.push({path, bytes: data.length, sha256: sha256(data)});
put('files.sha256.json', Buffer.from(JSON.stringify(inventory, null, 2)));
const payload = pack([...list.filter(entry => !change.has(plain(entry.name))), ...[...change].map(([name, data]) => packed(name, data))]);
const length = Buffer.alloc(8);
length.writeBigUInt64LE(BigInt(payload.length));
const made = Buffer.concat([installer.subarray(0, start), payload, length, MAGIC]);
await writeFile(to, made, {flag: 'wx'});
console.log(JSON.stringify({eefn: bundle.version, module: id, version, bytes: made.length, sha256: sha256(made)}));
