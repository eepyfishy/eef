// Node card telemetry formatting: present, partial and absent (older eef node) fields.
import assert from 'node:assert/strict';
import {readFile} from 'node:fs/promises';
const source=await readFile(new URL('../dashboard/app.js',import.meta.url),'utf8');
const block=source.slice(source.indexOf('// telemetry:begin'),source.indexOf('// telemetry:end'));
assert(block.length>100,'telemetry block markers are missing');
const {telemetryRows}=new Function(block+';return {telemetryRows};')();
const now=100*3600000,rows=(node,running)=>Object.fromEntries(telemetryRows(node,running,now));
const full=rows({connected:true,connected_since_ms:now-(26*60+5)*60000,telemetry:{received_ms:now-2000,cpu:0.256,ram_total_bytes:16*1073741824,ram_used_bytes:6*1073741824,
 disk_free_gb:120,gpu_model:'GPU X',gpu_vram_mb:8192}},2);
assert.deepEqual(full,{'CPU':'26%','RAM':'6.0 GB / 16.0 GB','GPU':'GPU X · 8.0 GB VRAM','Disk free':'120 GB','Network':'not reported','Connected for':'1d 2h','Running jobs':'2'});
// An older eef node: no memory sample, ratio only, no GPU, no disk.
const older=rows({connected:true,connected_since_ms:now-90000,telemetry:{received_ms:now,ram_used_ratio:0.5,ram_total_bytes:1073741824}});
assert.equal(older['RAM'],'512.0 MB / 1.0 GB');assert.equal(older['CPU'],'not reported');assert.equal(older['GPU'],'not reported');
assert.equal(older['Disk free'],'not reported');assert.equal(older['Connected for'],'1m');assert.equal(older['Running jobs'],'0');
// No heartbeat yet.
const fresh=rows({connected:true});
for(const key of ['CPU','RAM','GPU','Disk free','Network','Connected for'])assert.equal(fresh[key],'not reported',key);
// Out-of-range values are not shown as measurements; a stale sample is flagged.
const odd=rows({connected:true,connected_since_ms:now-60000,telemetry:{received_ms:now-120000,cpu:3,ram_used_ratio:0.25,disk_free_gb:0}});
assert.equal(odd['CPU'],'not reported');assert.equal(odd['RAM'],'25% used');assert.equal(odd['Disk free'],'0 GB');assert.equal(odd['Last sample'],'2m ago');
assert.equal(rows({connected:false})['Running jobs'],'not reported');
assert.equal(rows({connected:true,connected_since_ms:now+5000})['Connected for'],'not reported','a clock ahead is not a duration');
// The card text is escaped by the caller; a hostile model name stays a plain value.
assert.equal(rows({connected:true,telemetry:{gpu_model:'<b>x</b>'}})['GPU'],'<b>x</b>');
assert(/esc\(k\)}<\/dt><dd>\$\{esc\(v\)\}/.test(source),'telemetry values are escaped');
console.log('Dashboard telemetry formatting passed: full, older eef node, absent, out-of-range and stale samples');
