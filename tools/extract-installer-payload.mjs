// Extract the payload ZIP of a released eef or eefn installer into a folder,
// without running the installer. Used by CI to get exact release binaries for
// mixed-version tests. The installer's SHA-256 must match before anything is
// written; entries that would leave the folder are refused.
//
// Usage: node tools/extract-installer-payload.mjs INSTALLER OUT_DIR SHA256
import {createHash} from 'node:crypto';
import {readFileSync, mkdirSync, writeFileSync, existsSync} from 'node:fs';
import {dirname, join, resolve, sep} from 'node:path';
import {inflateRawSync, crc32} from 'node:zlib';
import {fileURLToPath} from 'node:url';

const MAGIC = 'EEFINST1'; // shared/installer_payload.rs (wire magic, not a display name)

/// The payload ZIP's entries: name, method, sizes, CRC and the data itself.
export function entries(installer) {
  if (installer.length < 20 || installer.subarray(installer.length - 8).toString('latin1') !== MAGIC) {
    throw new Error('installer payload footer is missing');
  }
  const length = Number(installer.readBigUInt64LE(installer.length - 16));
  const end = installer.length - 16, start = end - length;
  if (length < 22 || start < 0) throw new Error('invalid payload length');
  const zip = installer.subarray(start, end);
  let eocd = -1;
  for (let at = zip.length - 22; at >= Math.max(0, zip.length - 65557); at--) {
    if (zip.readUInt32LE(at) === 0x06054b50) { eocd = at; break; }
  }
  if (eocd < 0) throw new Error('payload ZIP end record is missing');
  const count = zip.readUInt16LE(eocd + 10), offset = zip.readUInt32LE(eocd + 16);
  if (count === 0xffff || offset === 0xffffffff) throw new Error('ZIP64 payloads are not supported');
  const result = [];
  for (let at = offset, index = 0; index < count; index++) {
    if (zip.readUInt32LE(at) !== 0x02014b50) throw new Error(`bad central directory entry ${index}`);
    const method = zip.readUInt16LE(at + 10), crc = zip.readUInt32LE(at + 16);
    const compressed = zip.readUInt32LE(at + 20), size = zip.readUInt32LE(at + 24);
    const nameLength = zip.readUInt16LE(at + 28), extra = zip.readUInt16LE(at + 30), comment = zip.readUInt16LE(at + 32);
    const local = zip.readUInt32LE(at + 42);
    const name = zip.subarray(at + 46, at + 46 + nameLength).toString('utf8');
    if (zip.readUInt32LE(local) !== 0x04034b50) throw new Error(`bad local header for ${name}`);
    const dataAt = local + 30 + zip.readUInt16LE(local + 26) + zip.readUInt16LE(local + 28);
    result.push({name, method, crc, size, data: zip.subarray(dataAt, dataAt + compressed)});
    at += 46 + nameLength + extra + comment;
  }
  return result;
}

/// Write every file entry under `out`. Returns the number of files written.
export function extract(installer, out) {
  const root = resolve(out);
  let files = 0;
  for (const entry of entries(installer)) {
    // The installer writes Windows separators; treat both as folder breaks.
    const name = entry.name.replaceAll('\\', '/');
    const target = resolve(root, name);
    if (!target.startsWith(root + sep) || name.startsWith('/') || name.includes(':')) {
      throw new Error(`payload entry leaves the folder: ${entry.name}`);
    }
    if (name.endsWith('/')) { mkdirSync(target, {recursive: true}); continue; }
    let data;
    if (entry.method === 0) data = entry.data;
    else if (entry.method === 8) data = inflateRawSync(entry.data);
    else throw new Error(`unsupported compression ${entry.method} for ${entry.name}`);
    if (data.length !== entry.size || crc32(data) !== entry.crc) throw new Error(`payload entry is damaged: ${entry.name}`);
    if (existsSync(target)) throw new Error(`refusing to overwrite ${target}`);
    mkdirSync(dirname(target), {recursive: true});
    writeFileSync(target, data);
    files++;
  }
  return files;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const [installerPath, out, expected] = process.argv.slice(2);
  if (!installerPath || !out || !/^[0-9a-f]{64}$/.test(expected ?? '')) {
    console.error('usage: node tools/extract-installer-payload.mjs INSTALLER OUT_DIR SHA256');
    process.exit(2);
  }
  const installer = readFileSync(installerPath);
  const actual = createHash('sha256').update(installer).digest('hex');
  if (actual !== expected) {
    console.error(`${installerPath}: SHA-256 ${actual} does not match the pinned ${expected}; nothing extracted`);
    process.exit(1);
  }
  const files = extract(installer, out);
  console.log(`Extracted ${files} files from ${join(installerPath)} (SHA-256 verified) into ${out}`);
}
