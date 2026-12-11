// Report the size of the Windows applications and installers, and fail when a
// size grows past tools/footprint-budget.json. Read-only: nothing is extracted
// or installed. The installed size is the sum of the uncompressed files in an
// installer's payload ZIP (the folder setup writes before any data).
//
// Usage: node tools/report-footprint.mjs [--apps DIR] [--installers DIR]
//          [--budget FILE] [--out FILE]
import {readFileSync, writeFileSync, appendFileSync, existsSync, statSync, openSync, readSync, closeSync} from 'node:fs';
import {join, resolve} from 'node:path';
import {fileURLToPath} from 'node:url';

const APPS = ['eef.exe', 'eefn.exe', 'eef-tray.exe'];
const INSTALLERS = ['eef-installer.exe', 'eefn-installer.exe'];
const MAGIC = 'EEFINST1'; // shared/installer_payload.rs (wire magic, not a display name)

export function readAt(path, offset, length) {
  const fd = openSync(path, 'r');
  try {
    const buffer = Buffer.alloc(length);
    const read = readSync(fd, buffer, 0, length, offset);
    if (read !== length) throw new Error(`${path}: short read`);
    return buffer;
  } finally {
    closeSync(fd);
  }
}

/// The payload ZIP's file count and uncompressed size, from its central directory.
export function payloadSize(path) {
  const size = statSync(path).size;
  if (size < 20) throw new Error(`${path}: installer payload footer is missing`);
  const footer = readAt(path, size - 16, 16);
  if (footer.subarray(8).toString('latin1') !== MAGIC) throw new Error(`${path}: installer payload footer is missing`);
  const length = Number(footer.readBigUInt64LE(0));
  const end = size - 16;
  const start = end - length;
  if (start < 0) throw new Error(`${path}: invalid payload length`);
  const tailLength = Math.min(length, 65557);
  const tail = readAt(path, end - tailLength, tailLength);
  let eocd = -1;
  for (let at = tail.length - 22; at >= 0; at--) {
    if (tail.readUInt32LE(at) === 0x06054b50) { eocd = at; break; }
  }
  if (eocd < 0) throw new Error(`${path}: payload ZIP end record is missing`);
  const entries = tail.readUInt16LE(eocd + 10);
  const directorySize = tail.readUInt32LE(eocd + 12);
  const directoryOffset = tail.readUInt32LE(eocd + 16);
  if (entries === 0xffff || directorySize === 0xffffffff || directoryOffset === 0xffffffff) {
    throw new Error(`${path}: ZIP64 payloads are not supported by this report`);
  }
  const directory = readAt(path, start + directoryOffset, directorySize);
  let at = 0, files = 0, bytes = 0;
  for (let index = 0; index < entries; index++) {
    if (directory.readUInt32LE(at) !== 0x02014b50) throw new Error(`${path}: bad central directory entry ${index}`);
    const uncompressed = directory.readUInt32LE(at + 24);
    const nameLength = directory.readUInt16LE(at + 28);
    const extraLength = directory.readUInt16LE(at + 30);
    const commentLength = directory.readUInt16LE(at + 32);
    const name = directory.subarray(at + 46, at + 46 + nameLength).toString('utf8');
    if (!name.endsWith('/')) { files++; bytes += uncompressed; }
    at += 46 + nameLength + extraLength + commentLength;
  }
  return {files, bytes};
}

export function measure({apps, installers}) {
  const report = {applications: {}, installers: {}};
  if (apps) {
    for (const name of APPS) {
      const path = join(apps, name);
      if (existsSync(path)) report.applications[name] = {size_bytes: statSync(path).size};
    }
  }
  if (installers) {
    for (const name of INSTALLERS) {
      const path = join(installers, name);
      if (!existsSync(path)) continue;
      const payload = payloadSize(path);
      report.installers[name] = {size_bytes: statSync(path).size, installed_bytes: payload.bytes, installed_files: payload.files};
    }
  }
  return report;
}

/// Every "group.name.field" limit the report exceeds.
export function overBudget(report, budget) {
  const over = [];
  for (const [group, limits] of Object.entries(budget)) {
    if (group.startsWith('_')) continue;
    for (const [name, fields] of Object.entries(limits)) {
      for (const [field, limit] of Object.entries(fields)) {
        const value = report[group]?.[name]?.[field];
        if (value !== undefined && value > limit) over.push(`${group}.${name}.${field} is ${value} bytes, over the budget of ${limit}`);
      }
    }
  }
  return over;
}

function mib(bytes) { return `${(bytes / 1048576).toFixed(1)} MiB`; }

export function markdown(report) {
  const lines = ['| File | Size | Installed |', '| --- | ---: | ---: |'];
  for (const [name, row] of Object.entries(report.applications)) lines.push(`| ${name} | ${mib(row.size_bytes)} | |`);
  for (const [name, row] of Object.entries(report.installers)) lines.push(`| ${name} | ${mib(row.size_bytes)} | ${mib(row.installed_bytes)} (${row.installed_files} files) |`);
  return lines.join('\n');
}

function main(argv) {
  const options = {};
  for (let index = 0; index < argv.length; index += 2) {
    const key = argv[index], value = argv[index + 1];
    if (!['--apps', '--installers', '--budget', '--out'].includes(key) || value === undefined) {
      throw new Error('Usage: node tools/report-footprint.mjs [--apps DIR] [--installers DIR] [--budget FILE] [--out FILE]');
    }
    options[key.slice(2)] = resolve(value);
  }
  const report = measure(options);
  const text = JSON.stringify(report, null, 2);
  console.log(text);
  if (options.out) writeFileSync(options.out, text + '\n');
  if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY, `### Footprint\n\n${markdown(report)}\n`);
  if (options.budget) {
    const over = overBudget(report, JSON.parse(readFileSync(options.budget, 'utf8')));
    if (over.length) {
      for (const line of over) console.error(line);
      console.error('Raise tools/footprint-budget.json only on purpose, and record why in docs/FOOTPRINT.md.');
      process.exit(1);
    }
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) main(process.argv.slice(2));
