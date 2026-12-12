// Mixed-version compatibility: the released eef 0.4.0 binaries against this
// source, in both directions. Each direction pairs two eef nodes, runs a
// reviewed request with one explicit grant and reads its stored result, using
// tools/test-stored-results.mjs.
//
//   1. this coordinator with released 0.4.0 eef nodes
//   2. a released 0.4.0 coordinator with this source's eef nodes
//   3. a released 0.4.0 coordinator on a journal written by this source
//      (tools/test-journal-downgrade.mjs)
//
// Usage: node tools/test-mixed-versions.mjs RELEASE_DIR
// RELEASE_DIR holds the v0.4.0 eef-installer.exe and eefn-installer.exe from
// the GitHub release. Their SHA-256 must match the values pinned here (the
// same values recorded when v0.4.0 was published). Nothing is installed.
import {mkdtemp} from 'node:fs/promises';
import {readFileSync, existsSync} from 'node:fs';
import {createHash} from 'node:crypto';
import {join, resolve} from 'node:path';
import {spawnSync} from 'node:child_process';
import {extract} from './extract-installer-payload.mjs';

const RELEASE = 'v0.4.0';
const PINNED = {
  'eef-installer.exe': '8ef03e55cd15ea68f23e85c69e83b9ec6599f8188bc5c16726988abc62e64a5b',
  'eefn-installer.exe': '024b8791f81a7a189bd93804bbe6330576675538708aad3f1fc436de194363d0',
};

const root = resolve(import.meta.dirname, '..');
const releaseDir = process.argv[2];
if (!releaseDir) {
  console.error('usage: node tools/test-mixed-versions.mjs RELEASE_DIR');
  process.exit(2);
}
const current = resolve(process.env.EEF_TEST_BINARY_DIR || join(root, 'target/debug'));
for (const name of ['eef.exe', 'eefn.exe']) {
  if (!existsSync(join(current, name))) throw new Error(`missing freshly built ${name} in ${current}`);
}

const scratch = await mkdtemp(join(root, '.validation', 'mixed-versions-'));
const released = {};
for (const [installer, sha256] of Object.entries(PINNED)) {
  const bytes = readFileSync(join(releaseDir, installer));
  const actual = createHash('sha256').update(bytes).digest('hex');
  if (actual !== sha256) throw new Error(`${installer}: SHA-256 ${actual} is not the published ${RELEASE} installer`);
  const out = join(scratch, installer.replace('-installer.exe', '-' + RELEASE));
  console.log(`Mixed versions: ${installer} ${RELEASE} verified; extracted ${extract(bytes, out)} files`);
  released[installer.startsWith('eefn') ? 'eefn' : 'eef'] = out;
}

const runs = [
  {label: `this coordinator with ${RELEASE} eef nodes`, env: {EEF_TEST_EEF_BINARY_DIR: current, EEF_TEST_EEFN_BINARY_DIR: released.eefn}},
  {
    label: `${RELEASE} coordinator with this source's eef nodes`,
    env: {EEF_TEST_EEF_BINARY_DIR: released.eef, EEF_TEST_EEFN_BINARY_DIR: current, EEF_TEST_COORDINATOR_WITHOUT_NODE_TRUST: '1'},
  },
];
for (const run of runs) {
  console.log(`Mixed versions: ${run.label}`);
  const result = spawnSync(process.execPath, [join(root, 'tools/test-stored-results.mjs')], {
    cwd: root,
    env: {...process.env, ...run.env},
    stdio: 'inherit',
    timeout: 15 * 60 * 1000,
  });
  if (result.status !== 0) {
    console.error(`Mixed versions FAILED: ${run.label} (exit ${result.status ?? result.signal})`);
    process.exit(1);
  }
}
console.log(`Mixed versions: ${RELEASE} coordinator on a journal written by this source`);
const downgrade = spawnSync(process.execPath, [join(root, 'tools/test-journal-downgrade.mjs'), released.eef], {
  cwd: root,
  env: {...process.env, EEF_TEST_BINARY_DIR: current},
  stdio: 'inherit',
  timeout: 10 * 60 * 1000,
});
if (downgrade.status !== 0) {
  console.error(`Mixed versions FAILED: journal downgrade (exit ${downgrade.status ?? downgrade.signal})`);
  process.exit(1);
}
console.log(`Mixed versions passed: pairing, a reviewed request, a job graph and stored results, both directions against ${RELEASE}, and a journal downgrade`);
