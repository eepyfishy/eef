// The keyboard and mouse plugin with Windows' input call replaced: nothing is
// pressed, moved or typed on this PC.
import assert from 'node:assert/strict';
import {resolve} from 'node:path';
import {spawnSync} from 'node:child_process';
const root=resolve(import.meta.dirname,'..'),python=process.env.EEF_TEST_PYTHON;
assert(python,'Supply an existing trusted interpreter; no download is attempted');
const run=spawnSync(python,['-I','-B','-X','utf8','python/tests/test_input_control.py'],{cwd:root,windowsHide:true,encoding:'utf8',timeout:30000});
assert.equal(run.status,0,run.stderr);assert.match(run.stderr,/Ran 8 tests/);
console.log('Input control validation passed.');
