#!/usr/bin/env node
// Writes eef's test feed (docs/DEV-MODE.md): eef.json and eefn.json for one
// published test or nightly build, signed with the test key. Only PCs in dev
// mode read this feed, and only with a test key built into their eef.
//
//   node tools/test-feed.mjs --installers DIR --tag TAG --out DIR
//
// The private test key comes from the EEF_TEST_KEY environment variable: the
// whole file `eef release-key new --test` made. Without it nothing is written.
// The signed message must match crates/eefn/src/release_signing.rs.
import { createHash, createPrivateKey, sign } from 'node:crypto';
import { mkdirSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

const REPO = 'https://github.com/eepyfishy/eef/releases/download/';
const PROGRAMS = { eef: 'eef-installer.exe', eefn: 'eefn-installer.exe' };

export function message(feed) {
  for (const name of ['version', 'url', 'sha256']) {
    const value = feed[name];
    if (typeof value !== 'string' || !value || /[\u0000-\u001f\u007f]/.test(value)) {
      throw new Error(`the feed has no usable ${name}`);
    }
  }
  if (!Number.isSafeInteger(feed.size_bytes) || feed.size_bytes <= 0) {
    throw new Error('the feed has no usable size_bytes');
  }
  return Buffer.from(
    `eef test 1\n${feed.version}\n${feed.url}\n${feed.sha256.toLowerCase()}\n${feed.size_bytes}\n`,
  );
}

export function signFeed(feed, keyText) {
  const key = JSON.parse(keyText);
  if (key.schema_version !== 1 || !String(key.key_id).startsWith('eef-test-')) {
    throw new Error('EEF_TEST_KEY is not a test key (eef release-key new --test)');
  }
  const privateKey = createPrivateKey({
    key: Buffer.from(key.private_key, 'base64'),
    format: 'der',
    type: 'pkcs8',
  });
  const value = sign(null, message(feed), privateKey).toString('base64');
  return { ...feed, signature: { key_id: key.key_id, value } };
}

function args(argv) {
  const out = {};
  for (let i = 0; i < argv.length; i += 2) {
    if (!argv[i].startsWith('--') || argv[i + 1] === undefined) throw new Error(`bad argument ${argv[i]}`);
    out[argv[i].slice(2)] = argv[i + 1];
  }
  for (const name of ['installers', 'tag', 'out']) {
    if (!out[name]) throw new Error(`--${name} is needed`);
  }
  if (!/^v\d+\.\d+\.\d+-[0-9A-Za-z.]+$/.test(out.tag)) throw new Error('the tag must be v<version>');
  return out;
}

function main() {
  const { installers, tag, out } = args(process.argv.slice(2));
  const keyText = process.env.EEF_TEST_KEY;
  if (!keyText) throw new Error('EEF_TEST_KEY is not set, so no test feed is written');
  const version = tag.slice(1);
  const listed = JSON.parse(readFileSync(join(installers, 'installers.json'), 'utf8'));
  mkdirSync(out, { recursive: true });
  for (const [program, file] of Object.entries(PROGRAMS)) {
    const bytes = readFileSync(join(installers, file));
    const sha256 = createHash('sha256').update(bytes).digest('hex');
    const known = JSON.stringify(listed).toLowerCase();
    if (!known.includes(sha256)) throw new Error(`${file} does not match installers.json`);
    const feed = signFeed(
      { version, url: `${REPO}${tag}/${file}`, sha256, size_bytes: statSync(join(installers, file)).size },
      keyText,
    );
    writeFileSync(join(out, `${program}.json`), `${JSON.stringify(feed, null, 2)}\n`);
    console.log(JSON.stringify({ program, version, sha256 }));
  }
}

if (import.meta.url === `file://${process.argv[1]}`) {
  try {
    main();
  } catch (error) {
    console.error(error.message);
    process.exit(1);
  }
}
