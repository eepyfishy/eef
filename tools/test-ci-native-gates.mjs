// Closed expressions and canonical runner outcomes only, not a general GitHub
// expression/YAML interpreter. No processes, installers, models or network work.
import assert from 'node:assert/strict';
import {readFile} from 'node:fs/promises';
const workflow=(await readFile(new URL('../.github/workflows/verify.yml',import.meta.url),'utf8')).replace(/\r\n/g,'\n');
function step(name){const result=workflow.split(/^      - name: /m).find(block=>block.startsWith(name+'\n'));assert(result,'Missing guarded step');return result;}
const tests=step('Workspace and all-target regression tests'),build=step('Build Windows command services and isolated helpers'),native=step('Native Windows synthetic regressions (no installer or model download)');
const firewall=step('Windows firewall command mocks (no policy changes)');
const packageChecks=step('Windows bundle runtime probe checks (no packaging)');
assert.match(packageChecks,/^        shell: powershell$/m);
assert.match(packageChecks,/& \.\/tools\/test-bundle-build-paths\.ps1/);
assert.match(packageChecks,/& \.\/tools\/test-bundle-staging\.ps1/);
assert.match(packageChecks,/& \.\/tools\/test-installer-package-checks\.ps1/);
assert.match(packageChecks,/python -I -B python\/test_bundled_paths\.py\n          if \(\$LASTEXITCODE -ne 0\) \{ exit \$LASTEXITCODE \}/);
const rollback=step('Native EXE setup rollback (synthetic; no release acceptance)');
assert.match(rollback,/^        shell: powershell$/m);
assert.match(rollback,/\$ErrorActionPreference = 'Stop'\n          & \.\/tools\/test-installer-rollback\.ps1 -BinaryDir target\/debug -SyntheticCi/);
const rollbackScript=(await readFile(new URL('test-installer-rollback.ps1',import.meta.url),'utf8')).replace(/\r\n/g,'\n');
assert.match(rollbackScript,/if \(\$SyntheticCi -and \(\$env:GITHUB_ACTIONS -cne 'true' -or \$env:RUNNER_OS -cne 'Windows'\)\)/);
assert.match(rollbackScript,/if \(-not \$SyntheticCi\) \{\n            & \(Join-Path \$PSScriptRoot 'scan-windows\.ps1'\)/);
assert.match(rollbackScript,/defender_scanned=\(-not \[bool\]\$SyntheticCi\)/);
const evaluator=step('Interpreter evaluation guards and grading (no model execution)');
assert(!/^        if:/m.test(evaluator),'Interpreter guards apply to every matrix job');
assert.match(evaluator,/node tools\/test-interpreter-quality-options\.mjs\n          if \(\$LASTEXITCODE -ne 0\) \{ exit \$LASTEXITCODE \}/);
assert.match(evaluator,/node tools\/test-interpreter-quality-rubric\.mjs\n          exit \$LASTEXITCODE/);
assert.match(firewall,/^        shell: powershell$/m);
assert.match(firewall,/& \.\/tools\/test-windows-firewall\.ps1/);
assert.match(tests,/^        id: workspace_tests$/m);assert.match(build,/^        id: native_build$/m);
assert.match(tests,/cargo test --workspace --all-targets @features --locked --offline --quiet -j2\n          exit \$LASTEXITCODE/);
assert.match(tests,/if \('\$\{\{ matrix.os \}\}' -eq 'windows-2025' -and '\$\{\{ matrix.mode \}\}' -eq 'headless'\) \{\n            \$env:EEF_TEST_PYTHON = \(Get-Command python.exe -ErrorAction Stop\).Source\n            \$features \+= @\('--features', 'eefn\/native-test-fixtures,eef\/native-test-fixtures'\)\n          \}/);
assert.match(workflow,/uses: actions\/setup-python@[0-9a-f]+\n        if: matrix.os == 'windows-2025' && matrix.mode == 'headless'\n        with:\n          python-version: '3\.11\.9'/);
const cargo=await readFile(new URL('../crates/eefn/Cargo.toml',import.meta.url),'utf8');
assert.match(cargo,/^default = \["dashboard"\]$/m,'Synthetic native fixtures must remain opt-in');
const coordinatorCargo=await readFile(new URL('../crates/eef/Cargo.toml',import.meta.url),'utf8');
assert.match(coordinatorCargo,/^default = \["dashboard"\]$/m);
assert.match(coordinatorCargo,/^native-test-fixtures = \["eefn\/native-test-fixtures"\]$/m,'Coordinator native acceptance must retain node native coverage');
const workloads=await readFile(new URL('../crates/eef/src/api.rs',import.meta.url),'utf8');
assert.match(workloads,/#\[cfg\(all\(test, windows, feature = "native-test-fixtures"\)\)\]\r?\nmod workload_full_native_acceptance/);
assert.match(workloads,/include!\("workload_full_native_tests.rs"\);/);
const python=(await readFile(new URL('../crates/eefn/src/python.rs',import.meta.url),'utf8')).replace(/\r\n/g,'\n');
assert.match(python,/#\[cfg\(all\(test, windows, feature = "native-test-fixtures"\)\)\]\n    stream_test_prelude: Option<String>/);
assert.match(python,/#\[cfg\(all\(test, windows, feature = "native-test-fixtures"\)\)\]\n    pub\(crate\) fn with_stream_test_prelude/);
const stream=(await readFile(new URL('../crates/eefn/src/python_stream.rs',import.meta.url),'utf8')).replace(/\r\n/g,'\n');
assert.match(stream,/#\[cfg\(not\(all\(test, windows, feature = "native-test-fixtures"\)\)\)\]\n        let host = HOST;/,'Every shipping build must select the unchanged host');
assert.match(build,/cargo build --workspace --bins --examples --no-default-features --locked --offline --quiet -j2\n          exit \$LASTEXITCODE/);
assert.match(native,/'test-package-use\.mjs'/,'Real versioned service/package ownership must remain a required native gate');
assert(!/^\s*continue-on-error\s*:/m.test(workflow),'No failure gate may be converted to success');
function condition(block,expected){
 const value=/^        if: \$\{\{ (.*) \}\}$/m.exec(block)?.[1];assert.equal(value,expected,'Review changed condition semantics explicitly');
 // Equality operands are only canonical strings in the table below. The exact
 // expression above is checked before evaluating its shared Boolean operators.
 return new Function('matrix','steps','cancelled',`"use strict";return Boolean(${value});`);
}
const canBuild=condition(build,"!cancelled() && matrix.os == 'windows-2025' && matrix.mode == 'headless' && (steps.workspace_tests.outcome == 'success' || steps.workspace_tests.outcome == 'failure')");
const canRun=condition(native,"!cancelled() && matrix.os == 'windows-2025' && matrix.mode == 'headless' && steps.native_build.outcome == 'success'");
const canRollback=condition(rollback,"!cancelled() && matrix.os == 'windows-2025' && matrix.mode == 'headless' && steps.native_build.outcome == 'success'");
const canMock=condition(firewall,"!cancelled() && matrix.os == 'windows-2025' && matrix.mode == 'headless'");
let checked=0;
for(const os of ['windows-2025','ubuntu-24.04'])for(const mode of ['headless','dashboard'])for(const cancelled of [false,true])for(const rust of ['success','failure','skipped','cancelled','','unknown'])for(const fresh of ['success','failure','skipped','cancelled','','unknown']){
 const matrix={os,mode},steps={workspace_tests:{outcome:rust},native_build:{outcome:fresh}},eligible=!cancelled&&os==='windows-2025'&&mode==='headless';
 assert.equal(canBuild(matrix,steps,()=>cancelled),eligible&&['success','failure'].includes(rust));
 assert.equal(canRun(matrix,steps,()=>cancelled),eligible&&fresh==='success');checked++;
 assert.equal(canRollback(matrix,steps,()=>cancelled),eligible&&fresh==='success','EXE rollback uses fresh helpers and remains separate from full-package/Defender acceptance');
 assert.equal(canMock(matrix,steps,()=>cancelled),eligible,'Pure firewall mocks require Windows but no application build or policy access');
 const reachable={...steps,native_build:{outcome:canBuild(matrix,steps,()=>cancelled)?fresh:'skipped'}};
 if(!canBuild(matrix,steps,()=>cancelled)){
  assert.equal(canRun(matrix,reachable,()=>cancelled),false,'Skipped prerequisites must not reach native execution');
  assert.equal(canRollback(matrix,reachable,()=>cancelled),false,'Skipped prerequisites must not reach installer rollback execution');
 }
}
const scripts=[...native.matchAll(/'(test-[\w-]+\.mjs)'/g)].map(match=>match[1]);assert.equal(scripts.length,43);assert.equal(new Set(scripts).size,43);
assert(scripts.includes('test-stored-results.mjs'));
assert(scripts.includes('test-setup-startup.mjs'));
assert(scripts.includes('test-interpreter-quality-ollama.mjs'));
assert(scripts.includes('test-model-lifecycle-policy.mjs'));
assert(scripts.includes('test-camera-check.mjs'));
assert(scripts.includes('test-setup-model-check.mjs'));
assert(scripts.includes('test-coordinator-initialization.mjs'));assert(scripts.includes('test-bundled-components.mjs'));assert(scripts.includes('test-python-bridge.mjs'));
assert(scripts.includes('test-python-stream.mjs'));
assert(scripts.includes('test-microphone-energy.mjs'));assert(scripts.includes('test-input-control.mjs'));assert(scripts.includes('test-microphone-stream.mjs'));
assert(scripts.includes('test-listening-commands.mjs'));
assert.match(native,/EEF_TEST_NODE_OUTPUT_PREFIX_CLOSE = '1'/);
assert.match(native,/foreach \(\$script in \$scripts\)[\s\S]*?if \(\$LASTEXITCODE -ne 0\) \{ exit \$LASTEXITCODE \}/);
console.log(`CI native gate checks passed: ${checked} combinations; all failure and native acceptance gates retained`);
