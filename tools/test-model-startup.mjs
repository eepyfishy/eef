// Isolated process acceptance: fake llama-server, no weights or real inference.
import {readLoopbackCoordinatorTemplate} from './local-test-network.mjs';
import assert from 'node:assert/strict';
import {mkdtemp,mkdir,readFile,writeFile} from 'node:fs/promises';
import {resolve,join} from 'node:path';
import {spawn} from 'node:child_process';
import {createServer} from 'node:net';
import {randomBytes} from 'node:crypto';
import {reviewedFixture} from './reviewed-fixture.mjs';
const root=resolve(import.meta.dirname,'..');
const scratch=await mkdtemp(join(root,'.validation/model-startup-'));
const bin=resolve(process.env.EEF_TEST_BINARY_DIR||join(root,'target/debug'));
const children=[],modelPids=new Set();
let inspectFailure=async()=>({});
const env={...process.env,EEF_MODEL_STARTUP_FIXTURE:'1',EEF_NODE_PSK:'',APPDATA:join(scratch,'appdata'),EEF_DISCOVERY_DIR:join(scratch,'discovery'),PATH:join(root,'.tooling/llvm-mingw-20260616-ucrt-x86_64/bin')+';'+process.env.PATH};
function launch(name,args,extra={}) {
 const child=spawn(join(bin,name+'.exe'),args,{cwd:root,windowsHide:true,env:{...env,...extra},stdio:['ignore','pipe','pipe']});
 let out='',err='';child.stdout.on('data',b=>out=(out+b).slice(-1048576));child.stderr.on('data',b=>err=(err+b).slice(-1048576));
 child.result=new Promise((resolve,reject)=>{child.on('error',reject);child.on('close',code=>resolve({code,out,err}));});children.push(child);return child;
}
async function port(){const s=createServer();await new Promise(r=>s.listen(0,'127.0.0.1',r));const p=s.address().port;await new Promise(r=>s.close(r));return p;}
async function until(fn,label){const deadline=Date.now()+45000;while(Date.now()<deadline){try{if(await fn())return;}catch{}await new Promise(r=>setTimeout(r,150));}throw Error('Timeout: '+label);}
async function json(url,body,method){const r=await fetch(url,{method:method||(body?'POST':'GET'),headers:{'Content-Type':'application/json'},body:body?JSON.stringify(body):undefined,signal:AbortSignal.timeout(10000)});const v=await r.json();assert(r.ok,JSON.stringify(v));return v;}
const alive=pid=>{try{process.kill(pid,0);return true;}catch(e){if(e.code==='ESRCH')return false;throw e;}};
try {
 const [apiPort,eefPort,gateway,modelPort,siblingPort]=await Promise.all([port(),port(),port(),port(),port()]);
 const node=`http://127.0.0.1:${apiPort}`,eef=`http://127.0.0.1:${eefPort}`;
 inspectFailure=async()=>({
  node_status:await json(node+'/api/status').catch(error=>({unavailable:String(error)})),
  diagnostics:await json(node+'/api/diagnostics').catch(error=>({unavailable:String(error)})),
  inventory:await json(eef+'/api/commands/models').catch(error=>({unavailable:String(error)})),
 });
 const secret=randomBytes(24).toString('hex'),id='startup-fixture-node';
 const config=JSON.parse(await readFile(join(root,'config/node.example.json'),'utf8'));
 const modelFile=join(scratch,'fixture.gguf'),readyFile=join(scratch,'ready'),pidFile=join(scratch,'model.pid');
 const siblingFile=join(scratch,'sibling.gguf'),siblingPidFile=join(scratch,'sibling.pid');
 const tree=join(scratch,'loading-owned-tree');if(process.platform==='win32')await mkdir(tree);
 await writeFile(modelFile,JSON.stringify({ready_file:readyFile,pid_file:pidFile,
  ...(process.platform==='win32'?{process_tree_fixture_dir:tree}:{})}));
 await writeFile(siblingFile,JSON.stringify({ready_file:readyFile,pid_file:siblingPidFile}));
 Object.assign(config,{node_id:id,name:'Startup fixture',psk:secret,auto_local:false,local_pairing:false,endpoints:[`127.0.0.1:${gateway}`],heartbeat_seconds:0.5,dashboard:{enabled:true,host:'127.0.0.1',port:apiPort},update:{policy:'off'},models:{provider:'llamacpp',ollama:{selected:[],base_url:'http://127.0.0.1:1'},llamacpp:{binary:join(bin,'examples/model_startup_fixture.exe'),slots:[{model_id:'gated-model',model_path:modelFile,port:modelPort}]}}});
 config.models.llamacpp.slots.push({model_id:'sibling-model',model_path:siblingFile,port:siblingPort});
 config.models.llamacpp.slots[0].selection={roles:['request_interpreter']};
 const nodeConfig=join(scratch,'node.json'),eefConfig=join(scratch,'eef.yaml');
 await writeFile(nodeConfig,JSON.stringify(config));
 const yaml=(await readLoopbackCoordinatorTemplate()).replace('port: 51334',`port: ${eefPort}`).replace('port: 51335',`port: ${gateway}`).replace('policy: prompt','policy: off');
 await writeFile(eefConfig,yaml);
 launch('eef',['--config',eefConfig,'--database',join(scratch,'eef.db'),'--no-brain','--no-ui'],{EEF_NODE_PSK:secret});
 launch('eefn',['--config',nodeConfig,'--no-ui']);
 const inventory=()=>json(eef+'/api/commands/models?node_id='+id);
 await until(async()=>(await json(node+'/api/diagnostics')).connection_state==='connected','register before health gate opens');
 await until(async()=>(await inventory()).nodes[0]?.models[0]?.lifecycle==='loading','publish loading metadata');
 const before=await json(node+'/api/diagnostics');
 const oldPid=Number(await readFile(pidFile,'utf8'));modelPids.add(oldPid);assert(alive(oldPid));
 const oldSiblingPid=Number(await readFile(siblingPidFile,'utf8'));modelPids.add(oldSiblingPid);assert(alive(oldSiblingPid));
 const loading=(await inventory()).nodes[0].models[0];assert.equal(loading.availability,'unavailable');
 const ping=()=>json(eef+`/api/node/${id}/invoke`,{capability:'system.ping',action:'run',params:{},timeout:5});
 assert.equal((await ping()).success,true);
 const denied=await fetch(eef+`/api/node/${id}/invoke`,{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({capability:'llm.infer',action:'run',params:{backend:'llamacpp',model:'gated-model',prompt:'must not run'},timeout:5})});
 assert.equal(denied.status,400);assert.equal((await denied.json()).error_code,'execution_grant_required');
 const command=async(args)=>{const child=launch('eefn',['--config',nodeConfig,...args,'--json']);const timer=setTimeout(()=>child.kill(),65000);try{const r=await child.result;assert.equal(r.code,0,r.out+r.err);return JSON.parse(r.out);}finally{clearTimeout(timer);}};
 assert.equal((await command(['jobs','list'])).success,true);
 let observer,treeExitProof;
 if(process.platform==='win32'){
  await until(async()=>!!JSON.parse(await readFile(join(tree,'pids.json'),'utf8')).child.pid,'nested loading model processes');
  observer=launch('examples/process-fixture',['observe',tree]);
  await until(async()=>!!await readFile(join(tree,'observer-ready')),'hold native identities before loading restart');
 }
 const restarted=await command(['restart','--wait-seconds','60']);assert.equal(restarted.completed,true);assert.notEqual(restarted.runtime_id,before.runtime_id);
 if(observer){const observed=await observer.result;assert.equal(observed.code,0,'loading-restart native observer failed');treeExitProof=JSON.parse(observed.out);
  assert.equal(treeExitProof.both_exited,true);assert.equal(treeExitProof.held_creation_verified_handles,true);}
 await until(()=>!alive(oldPid),'cancelled startup child exits');
 await until(()=>!alive(oldSiblingPid),'cancelled startup sibling exits');
 let newPid;
 await until(async()=>{newPid=Number(await readFile(pidFile,'utf8'));return newPid!==oldPid&&alive(newPid);},'replacement startup child');modelPids.add(newPid);
 await until(async()=>(await inventory()).nodes[0]?.models[0]?.lifecycle==='loading'&&(await json(node+'/api/diagnostics')).connection_state==='connected','replacement registers while loading');
 let siblingPid=Number(await readFile(siblingPidFile,'utf8'));modelPids.add(siblingPid);assert(alive(siblingPid));
 const active=await json(node+'/api/diagnostics');
 await writeFile(readyFile,'allow fixture health only');
 await until(async()=>(await inventory()).nodes[0]?.models[0]?.lifecycle==='ready','readiness refresh without reconnect');
 const ready=await json(node+'/api/diagnostics');assert.equal(ready.runtime_id,active.runtime_id);
 assert.equal(ready.successful_connections,active.successful_connections);
 assert.equal((await inventory()).nodes[0].models[0].availability,'available');
 assert((await json(node+'/api/status')).capabilities.includes('llm.infer'));
 assert.equal((await ping()).success,true);
 // First verify shared bounded response normalization through the real node
 // command path (the model backend is still only a synthetic fixture).
 const coordinator=async args=>{const c=launch('eef',['--config',eefConfig,'--json',...args]),timer=setTimeout(()=>c.kill(),30000);try{const r=await c.result;assert.equal(r.code,0,r.out+r.err);return JSON.parse(r.out);}finally{clearTimeout(timer);}};
 const privateFile=join(scratch,'PRIVATE-pair.json');
 await coordinator(['nodes','trust','--node',id,'--owned']);await writeFile(privateFile,JSON.stringify(await coordinator(['credentials','provision','--node',id,'--address',`127.0.0.1:${gateway}`])));
 await coordinator(['credentials','legacy','--allow','false']);
 const coordinatorRuntime=(await json(eef+'/api/diagnostics')).runtime_id;await coordinator(['restart']);
 await until(async()=>(await json(eef+'/api/diagnostics')).runtime_id!==coordinatorRuntime,'apply TLS');
 await command(['connection','pair','--code-file',privateFile]);
 await until(async()=>(await json(node+'/api/status')).execution_grants.available&&(await inventory()).nodes[0]?.models[0]?.lifecycle==='ready','pinned model provider');
 newPid=Number(await readFile(pidFile,'utf8'));modelPids.add(newPid);assert(alive(newPid));
 siblingPid=Number(await readFile(siblingPidFile,'utf8'));modelPids.add(siblingPid);assert(alive(siblingPid));
 const executionReady=await json(node+'/api/diagnostics');
 const reviewed=reviewedFixture(eef,node,id);
 const infer=async prompt=>{
  const plan=await reviewed.save({template:'generate_text',params:{model_id:'gated-model',prompt},constraints:{backend:'llamacpp',node_id:id}});
  await reviewed.start(await reviewed.approve(plan));return reviewed.result(plan.id);
 };
 const completeReply=await infer('fixture-complete');assert.equal(completeReply.success,true);
 assert.equal(completeReply.data.content,'fixture only; no real inference');
 assert.equal(completeReply.data.finish_reason,'stop');assert.equal(completeReply.data.completion_complete,true);
 const partialReply=await infer('fixture-length');assert.equal(partialReply.success,true);
 assert.equal(partialReply.data.completion_complete,false);assert.equal(partialReply.data.finish_reason,'length');
 assert.equal((await infer('fixture-missing')).success,false);
 const preview=await command(['requests','preview','--text','fixture-preview']);
 assert.equal(preview.execution_authorized,false);assert.equal(preview.dispatched,false);
 assert.equal(preview.result.model.backend,'llamacpp');assert.equal(preview.result.model.model_id,'gated-model');
 assert.equal(preview.result.interpretation.original_text,'fixture-preview');
 // Actual owned-child exit after readiness must withdraw the whole group and
 // stop its sibling without reconnecting, retrying inference or restarting.
 process.kill(newPid);
 await until(async()=>{const models=(await inventory()).nodes[0]?.models;return models?.length===2&&models.every(m=>m.lifecycle==='error'&&m.availability==='unavailable');},'process exit withdraws group registration');
 await until(()=>!alive(siblingPid),'failed group stops surviving sibling');
 await until(async()=>{const s=await json(node+'/api/status');return s.models.every(m=>m.model_metadata.lifecycle==='error')&&!s.capabilities.includes('llm.infer');},'local error status');
 const failed=await json(node+'/api/diagnostics');
 assert.equal(failed.runtime_id,executionReady.runtime_id);assert.equal(failed.successful_connections,executionReady.successful_connections);
 assert.deepEqual(failed.startup_issues,[]); // A runtime exit is not a startup failure.
 assert.equal((await ping()).success,true);
 const afterExit=await fetch(eef+`/api/node/${id}/invoke`,{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({capability:'llm.infer',action:'run',params:{backend:'llamacpp',model:'gated-model',prompt:'must not run'},timeout:5})});
 assert.equal(afterExit.status,400);assert.equal((await afterExit.json()).error_code,'execution_grant_required');
 assert.equal((await command(['jobs','list'])).success,true);
 assert.equal(Number(await readFile(pidFile,'utf8')),newPid);assert(!alive(newPid));
 const recovery=await command(['restart','--wait-seconds','60']);assert.equal(recovery.completed,true);
 await until(async()=>(await inventory()).nodes[0]?.models.every(m=>m.lifecycle==='ready'),'explicit restart recovers model group');
 newPid=Number(await readFile(pidFile,'utf8'));modelPids.add(newPid);assert(alive(newPid));
 const recoveredSibling=Number(await readFile(siblingPidFile,'utf8'));modelPids.add(recoveredSibling);assert(alive(recoveredSibling));
 // A node without a coordinator must expose the same local readiness state.
 const offlineReady=join(scratch,'offline-ready');
 await writeFile(modelFile,JSON.stringify({ready_file:offlineReady,pid_file:pidFile}));
 const saved=(await json(node+'/api/config')).config;saved.connection_enabled=false;
 await json(node+'/api/config',{config:saved},'PUT');await command(['restart','--wait-seconds','60']);
 await until(()=>!alive(newPid),'ready child stopped by runtime restart');
 await until(()=>!alive(recoveredSibling),'ready sibling stopped by runtime restart');
 let offlinePid;
 await until(async()=>{offlinePid=Number(await readFile(pidFile,'utf8'));return offlinePid!==newPid&&alive(offlinePid);},'offline loading child');modelPids.add(offlinePid);
 await until(async()=>{const s=await json(node+'/api/status');return s.connection.state==='paused'&&s.models[0]?.model_metadata.lifecycle==='loading';},'offline loading status');
 const offlineSibling=Number(await readFile(siblingPidFile,'utf8'));modelPids.add(offlineSibling);
 assert(!(await json(node+'/api/status')).capabilities.includes('llm.infer'));
 await writeFile(offlineReady,'fixture health');
 await until(async()=>{const s=await json(node+'/api/status');return s.connection.state==='paused'&&s.models[0]?.model_metadata.lifecycle==='ready'&&s.capabilities.includes('llm.infer');},'offline readiness status');
 process.kill(offlinePid);
 await until(async()=>{const s=await json(node+'/api/status');return s.connection.state==='paused'&&s.models.every(m=>m.model_metadata.lifecycle==='error')&&!s.capabilities.includes('llm.infer');},'offline process failure status');
 await until(()=>!alive(offlineSibling),'offline failed group stops sibling');
 await writeFile(join(scratch,'results.json'),JSON.stringify({passed:true,registration_while_loading:true,commands_while_loading:true,ordinary_inference_refused:true,reviewed_model_grants:true,pinned_tls:true,restart_cancels_owned_child:true,
  windows_loading_restart_descendant_exit:process.platform==='win32'?treeExitProof:null,
  readiness_without_reconnect:true,offline_readiness:true,process_exit_withdraws_group:true,failed_group_stops_siblings:true,commands_after_process_exit:true,explicit_restart_recovers:true,offline_process_failure:true,real_inference:false,physical_two_pc:false},null,2));
 console.log('Nonblocking model startup checks passed: '+scratch);
} catch(error) {
 await writeFile(join(scratch,'PRIVATE-failure.json'),JSON.stringify({message:String(error),...await inspectFailure()},null,2));
 throw error;
} finally {
 for(const child of children)if(child.exitCode===null)child.kill();
 // Abrupt test teardown bypasses graceful application cleanup on Windows;
 // stop recorded fixture children before waiting for inherited handles to close.
 for(const pid of modelPids)if(alive(pid))process.kill(pid);
 await Promise.allSettled(children.map(c=>c.result));
}
