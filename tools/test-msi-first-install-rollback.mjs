// Explicitly opted-in standard-user isolation probe; never executes payload.
// A failed FIRST install (no prior product, so RemoveExistingProducts has
// nothing to remove) of the synthetic rollback package. Question: is Windows
// Installer's own registration rollback denied here too, as it is for the
// failed upgrade in test-msi-upgrade.mjs --rollback? Observation only.
import assert from 'node:assert/strict';
import {mkdtemp,mkdir,writeFile,readFile,stat} from 'node:fs/promises';
import {join,resolve,dirname} from 'node:path';
import {createHash,randomUUID} from 'node:crypto';
import {spawnSync} from 'node:child_process';
assert.equal(process.platform,'win32','Native MSI probe requires Windows');
assert.equal(process.env.EEF_TEST_ALLOW_MSI_INSTALL,'1','Explicit EEF_TEST_ALLOW_MSI_INSTALL=1 is required');
const root=resolve(import.meta.dirname,'..');await mkdir(join(root,'.validation'),{recursive:true});
const scratch=await mkdtemp(join(root,'.validation/msi-upgrade-')),namespace=randomUUID(),sha=b=>createHash('sha256').update(b).digest('hex');
const ps=(file,args)=>spawnSync('powershell.exe',['-NoProfile','-NonInteractive','-ExecutionPolicy','Bypass','-File',join(root,'tools',file),...args],{cwd:root,encoding:'utf8',windowsHide:true,timeout:240000});
const psCommand=command=>spawnSync('powershell.exe',['-NoProfile','-NonInteractive','-Command',command],{encoding:'utf8',windowsHide:true,timeout:60000});
async function text(path){const b=await readFile(path);return b[0]===255&&b[1]===254?b.subarray(2).toString('utf16le'):b.toString('utf8').replace(/^﻿/,'');}
const version='1.2.3-beta.1',reports=[],perMachine=process.env.EEF_PROBE_PER_MACHINE==='1';
for(const role of ['eef','eefn']){
 console.log('Authoring synthetic MSI: '+role+' '+version);
 const bundle=join(scratch,role+'-'+version);await mkdir(bundle);
 const metadata={name:role,version,architecture:'x86_64-windows',runtime:'rust',python:'synthetic',...(role==='eefn'?{models_included:false}:{})};
 const payload={'bundle.json':Buffer.from(JSON.stringify(metadata)),[role+'.exe']:Buffer.from('Synthetic MSI first-install fixture. NOT AN EXECUTABLE.\n'+role+' '+version),'python/python.exe':Buffer.from('Synthetic Python. NOT AN EXECUTABLE.\n'+version),'nested/payload.txt':Buffer.from('Synthetic nested payload '+role+' '+version)};
 if(role==='eefn')payload['tools/llama-server.exe']=Buffer.from('Synthetic runtime. NOT AN EXECUTABLE.\n'+version);
 const inventory=[];for(const [path,bytes] of Object.entries(payload)){const file=join(bundle,path);await mkdir(dirname(file),{recursive:true});await writeFile(file,bytes,{flag:'wx'});inventory.push({path,bytes:bytes.length,sha256:sha(bytes)});}
 await writeFile(join(bundle,'files.sha256.json'),JSON.stringify(inventory),{flag:'wx'});
 const output=join(scratch,role+'-'+version+'-authored'),result=ps('build-development-msi.ps1',['-BundleDir',bundle,'-Role',role,'-ExpectedVersion',version,'-ProjectNamespace',namespace,'-OutputDirectory',output,'-NodePath',process.execPath,'-DevelopmentOnly']);
 await writeFile(join(scratch,role+'-authoring.log'),(result.stdout||'')+'\n'+(result.stderr||''));assert.equal(result.status,0,'Synthetic authoring failed: '+scratch);reports.push(JSON.parse(result.stdout));
}
await writeFile(join(scratch,'rollback-probe-intent.json'),JSON.stringify({payload_kind:'synthetic-non-executable-only',namespace,sources:reports},null,2),{flag:'wx'});
const candidate=reports.find(r=>r.role==='eef'),probePath=join(dirname(candidate.package),'eef-synthetic-rollback.msi');
const made=ps('msi-upgrade-rollback-fixture.ps1',['-Action','create','-FixtureRoot',scratch,'-Source',candidate.package,'-SourceSha256',candidate.package_sha256,'-Package',probePath]);
await writeFile(join(scratch,'eef-rollback-authoring.log'),(made.stdout||'')+'\n'+(made.stderr||''),{flag:'wx'});assert.equal(made.status,0,'Rollback probe authoring failed: '+scratch);
const probe=JSON.parse(made.stdout);assert.equal(probe.synthetic_rollback_recipe_verified,true);assert.equal(probe.installation_attempted,false);
const code=probe.product_code;
function observe(){
 const r=psCommand(`$ErrorActionPreference='Stop';$c='${code}';$g=$c.Trim('{}').Replace('-','');`+
  `$p=-join(@($g.Substring(0,8),$g.Substring(8,4),$g.Substring(12,4)) | ForEach-Object {$a=$_.ToCharArray();[array]::Reverse($a);-join $a})+-join(0..7 | ForEach-Object {$s=$g.Substring(16+2*$_,2);"$($s[1])$($s[0])"});`+
  `$sid=[Security.Principal.WindowsIdentity]::GetCurrent().User.Value;$i=New-Object -ComObject WindowsInstaller.Installer;`+
  `[ordered]@{product_state=$i.ProductState($c);packed=$p;hkcu_installer_product=(Test-Path ('HKCU:\\Software\\Microsoft\\Installer\\Products\\'+$p));`+
  `hklm_userdata_product=(Test-Path ('HKLM:\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Installer\\UserData\\'+$sid+'\\Products\\'+$p));`+
  `hkcu_uninstall=(Test-Path ('HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\'+$c));hklm_uninstall=(Test-Path ('HKLM:\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\'+$c));`+
  `machine_classes_product=(Test-Path ('HKLM:\\SOFTWARE\\Classes\\Installer\\Products\\'+$p));`+
  `machine_userdata_product=(Test-Path ('HKLM:\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Installer\\UserData\\S-1-5-18\\Products\\'+$p));`+
  `administrator_token=([Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)} | ConvertTo-Json -Compress`);
 assert.equal(r.status,0,'State observation failed: '+(r.stderr||''));return JSON.parse(r.stdout);
}
const before=observe();assert.equal(before.product_state,-1,'Isolation requires no prior product');
const msiexec=join(process.env.SystemRoot,'System32','msiexec.exe'),log=join(scratch,'eef-first-install-rollback.msi.log');
console.log('Observing native MSI phase: eef-first-install-rollback');
const run=spawnSync(msiexec,['/i',probe.package,'EEF_ALLOW_DEVELOPMENT_MSI=1','EEF_ALLOW_SYNTHETIC_ROLLBACK=1','EEF_FAIL_SYNTHETIC_UPGRADE=1',...(perMachine?['ALLUSERS=1']:[]),'/qn','/norestart','REBOOT=ReallySuppress','/l*vx',log],{windowsHide:true,timeout:180000});
const after=observe(),msi=await text(log);
const target=join(process.env.LOCALAPPDATA,'eef-Development-eef-'+namespace.replaceAll('-',''));let payloadLeft=null;try{payloadLeft=(await stat(target)).isDirectory();}catch{payloadLeft=false;}
const denied=[...msi.matchAll(/Note: 1: 140[1-6] 2: (\S+) 3: 5\s*$/gm)].map(m=>m[1].replace(/S-1-5-21-[\d-]+/g,'<SID>').replace(/[0-9A-F]{32}/g,'<GUID>'));
const families={};for(const k of denied)families[k]=(families[k]||0)+1;
const report={probe:'failed first install (no prior product)',context:perMachine?'per-machine (ALLUSERS=1), elevated':'per-user, standard user',native_exit:run.status,expected_exit:1603,
 failure_action_ran:/Action ended [^\r\n]*eef_fail_upgrade_probe\. Return value 3/.test(msi),
 remove_existing_products_found_nothing:!/Determined that existing product/.test(msi),
 rollback_errors_skipped:(msi.match(/Error in rollback skipped/g)||[]).length,access_denied_registration_ops:denied.length,denied_key_families:families,
 before,after,payload_directory_left:payloadLeft,
 registration_fully_rolled_back:after.product_state===-1&&!after.hkcu_installer_product&&!after.hklm_userdata_product&&!after.hkcu_uninstall&&!after.hklm_uninstall&&!after.machine_classes_product&&!after.machine_userdata_product};
await writeFile(join(scratch,'first-install-rollback-report.json'),JSON.stringify(report,null,2),{flag:'wx'});
console.log(JSON.stringify(report,null,2));
assert.equal(run.status,1603,'Unexpected native exit; inspect '+scratch);
