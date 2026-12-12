// Actual public commands, two independently paired logical nodes, no model.
import assert from 'node:assert/strict';
import {readFile,writeFile,mkdtemp,mkdir} from 'node:fs/promises';
import {existsSync} from 'node:fs';
import {join,resolve} from 'node:path';
import {spawn} from 'node:child_process';
import {createServer} from 'node:http';
import {randomUUID,randomBytes} from 'node:crypto';
import {readLoopbackCoordinatorTemplate,coordinatorTemplatePorts} from './local-test-network.mjs';
const root=resolve(import.meta.dirname,'..'),bin=resolve(process.env.EEF_TEST_BINARY_DIR||join(root,'target/debug'));
// Mixed-version runs point one role at released binaries (tools/test-mixed-versions.mjs).
const binaries={eef:resolve(process.env.EEF_TEST_EEF_BINARY_DIR||bin),eefn:resolve(process.env.EEF_TEST_EEFN_BINARY_DIR||bin)};
// A 0.4 coordinator has no node trust; every node it pairs is schedulable.
const nodeTrust=process.env.EEF_TEST_COORDINATOR_WITHOUT_NODE_TRUST!=='1';
// Set by core CI and the mixed-version run; the hosted application fixture
// leaves it unset and keeps exactly one original grant.
const jobGraph=nodeTrust&&process.env.EEF_TEST_JOB_GRAPH==='1';
const yieldCheck=jobGraph&&!process.env.EEF_TEST_EEFN_BINARY_DIR;
let graphWorkload=null;
// A long-running helper part for the live job graph Stop.
const helper=join(bin,'examples','process-fixture.exe');
if(jobGraph&&!existsSync(helper))throw Error('missing freshly built '+helper);
const scratch=await mkdtemp(join(root,'.validation','stored-results-')),children=[],used=new Set(),calls=[];
const env={...process.env,APPDATA:join(scratch,'appdata'),LOCALAPPDATA:join(scratch,'localappdata'),EEF_NODE_PSK:'',EEF_DISCOVERY_DIR:join(scratch,'discovery'),
 HTTP_PROXY:'',HTTPS_PROXY:'',ALL_PROXY:'',http_proxy:'',https_proxy:'',all_proxy:'',NO_PROXY:'127.0.0.1,localhost,::1',no_proxy:'127.0.0.1,localhost,::1'};
let phase='startup',inventory,passed=false;
function launch(name,file,args,extra={}){const child=spawn(join(binaries[name],name+'.exe'),['--config',file,...args],{cwd:root,env:{...env,...extra},windowsHide:true,stdio:['ignore','pipe','pipe']});
 let out='',err='';child.stdout.on('data',b=>out=(out+b).slice(-1048576));child.stderr.on('data',b=>err=(err+b).slice(-1048576));
 child.logs=()=>({out,err});child.result=new Promise((yes,no)=>{child.once('error',no);child.once('close',code=>yes({code,out,err}));});child.result.catch(()=>{});children.push(child);return child;}
async function cli(name,file,args,success=true,plain=false){const child=launch(name,file,[...(plain?[]:['--json']),...args]),timer=setTimeout(()=>child.kill(),30000);
 try{const result=await child.result;assert.equal(result.code,success?0:1,'CLI status; private fixture evidence retained');return plain?result.out:JSON.parse(result.out);}finally{clearTimeout(timer);}}
async function until(read,label){const end=Date.now()+45000;while(Date.now()<end){try{if(await read())return;}catch{}await new Promise(r=>setTimeout(r,150));}throw Error('Timeout: '+label);}
async function listen(s){await new Promise((yes,no)=>{s.once('error',no);s.listen(0,'127.0.0.1',yes);});return s.address().port;}
async function port(){for(let i=0;i<32;i++){const s=createServer(),p=await listen(s);await new Promise(r=>s.close(r));if(!used.has(p)){used.add(p);return p;}}throw Error('No distinct fixture port');}
async function get(port,path){const r=await fetch('http://127.0.0.1:'+port+path,{signal:AbortSignal.timeout(5000)});assert(r.ok);return r.json();}
function step(next){phase=next;console.log('Stored result fixture: '+phase);}
try{
 inventory=createServer((req,res)=>{req.resume();calls.push(req.url);res.writeHead(503).end();});const inventoryPort=await listen(inventory);
 const web=await port(),gateway=await port(),ownerFile=join(scratch,'eef.yaml'),database=join(scratch,'jobs.db');
 await writeFile(ownerFile,coordinatorTemplatePorts(await readLoopbackCoordinatorTemplate(),web,gateway).replace('policy: prompt','policy: off'));
 const owner=(args,success=true,plain=false)=>cli('eef',ownerFile,args,success,plain);
 launch('eef',ownerFile,['--database',database,'--no-brain','--no-ui'],{EEF_NODE_PSK:randomBytes(24).toString('hex')});await until(async()=>(await get(web,'/api/diagnostics')).initialized,'coordinator');
 const nodes=[];
 for(const label of ['origin','executor']){
  const id=label+'-'+randomUUID(),file=join(scratch,label+'.json'),apiPort=await port(),value=JSON.parse(await readFile(join(root,'config/node.example.json'),'utf8'));
  Object.assign(value,{node_id:id,name:'Stored result '+label,auto_local:false,local_pairing:false,psk:'',endpoints:[],connection_enabled:true,heartbeat_seconds:0.5,
   input_workflow:{prepare_on_input:false,resolve_on_answer:false,network_interpreter:false},update:{policy:'off'},dashboard:{enabled:true,ui_enabled:false,host:'127.0.0.1',port:apiPort},
   models:{provider:'llamacpp',ollama:{base_url:'http://127.0.0.1:'+inventoryPort,selected:[]},llamacpp:{slots:[]}}});
  if(jobGraph&&label==='executor')Object.assign(value.permissions.process,{enabled:true,allowed_executables:[helper],max_seconds:30,max_output_bytes:65536});
  // The executor's user counts as busy while a helper runs outside eef (this source's eef nodes only).
  if(yieldCheck&&label==='executor')value.local_activity={apps:['process-fixture.exe']};
  await writeFile(file,JSON.stringify(value));const child=launch('eefn',file,['--no-ui']);await until(async()=>(await get(apiPort,'/api/status')).node_id===id,'standalone node');
  const invitation=(nodeTrust&&await owner(['nodes','trust','--node',id,'--owned']), await owner(['credentials','provision','--node',id,'--address','127.0.0.1:'+gateway])),pairing=join(scratch,label+'-PRIVATE-pairing.json');await writeFile(pairing,JSON.stringify(invitation));nodes.push({id,file,port:apiPort,child,pairing});
 }
 const [origin,executor]=nodes,a=(args,success=true,plain=false)=>cli('eefn',origin.file,args,success,plain);
 await owner(['credentials','legacy','--allow','false']);await owner(['discovery','grant','--requester',origin.id,'--target',executor.id]);
 let runtime=(await owner(['diagnostics'])).runtime_id;await owner(['restart']);await until(async()=>(await owner(['diagnostics'])).runtime_id!==runtime,'credentials applied');
 for(const n of nodes){await cli('eefn',n.file,['connection','pair','--code-file',n.pairing]);await until(async()=>{const s=await get(n.port,'/api/status');return s.connection.state==='connected'&&s.connection.transport==='pinned_tls13';},'pinned connection');}
 if(nodeTrust){
  // eef nodes show/trust on a real coordinator, with nodes of either version.
  const trust=async()=>Object.fromEntries((await owner(['nodes','show'])).nodes.map(n=>[n.node_id,n]));
  const marked=await trust();
  for(const n of nodes){
   const {trust:value,source,connected}=marked[n.id];assert.deepEqual({value,source,connected},{value:'owner_controlled',source:'recorded',connected:true});
   console.log(`Node trust: ${n.id} busy=${marked[n.id].busy} reasons=${JSON.stringify(marked[n.id].busy_reasons)}`);
  }
  const lent=await owner(['nodes','trust','--node',executor.id,'--borrowed']);assert.equal(lent.changed,true);
  const change=lent.recent_changes.at(-1);assert.deepEqual([change.node_id,change.previous,change.trust,change.reason],[executor.id,'owner_controlled','borrowed','owner_command']);
  assert.equal((await trust())[executor.id].schedulable,false);
  assert.equal((await owner(['nodes','trust','--node',executor.id,'--borrowed'])).changed,false,'An unchanged mark is not journaled again');
  assert.equal((await owner(['nodes','trust','--node',executor.id,'--owned'])).changed,true);
  assert.equal((await trust())[executor.id].trust,'owner_controlled');
  console.log('Node trust: marks are journaled with the previous value and apply without a restart');
 }
 step('one-explicit-grant');
 const plan=(await a(['requests','submit','--text','Read the selected executor system information.','--template','system_info','--node',executor.id,'--operation-id',randomUUID()])).result.plan;
 const approval=await owner(['requests','approve',plan.id,'--revision',String(plan.revision),'--digest',plan.plan_sha256,'--valid-for-ms','300000','--max-execution-ms','10000','--max-result-bytes','65536','--operation-id',randomUUID()]);
 await a(['requests','execute',plan.id,'--revision',String(approval.plan.revision),'--approval-digest',approval.plan.approval.approval_sha256,'--operation-id',randomUUID()]);
 let complete;await until(async()=>{complete=(await owner(['requests','inspect',plan.id])).plan;return ['completed','failed','interrupted'].includes(complete.status);},'original grant completion');
 assert.equal(complete.status,'completed');assert.equal(complete.execution.attempts.length,1);const attempt=complete.execution.attempts[0];
 const args=['requests','stored-result',plan.id,'--grant-id',attempt.grant.grant_id];
 const online=await a(['requests','result',plan.id,'--grant-id',attempt.grant.grant_id]);assert.deepEqual(online.result.result.report,attempt.report);
 const saved=await a(args);assert.equal(saved.success,true);assert.equal(saved.result.source,'coordinator_job_journal');assert.equal(saved.result.executor_ledger_verified,false);assert.equal(saved.result.availability,'saved_report');assert.deepEqual(saved.result.report,attempt.report);assert.equal(saved.result.binding.grant_id,attempt.grant.grant_id);
 for(const flag of ['execution_requested','automatically_retried','reconciled']){assert.equal(saved[flag],false);assert.equal(saved.result[flag],false);}
 assert.equal(saved.result.receipt,undefined);assert.equal((await cli('eefn',executor.file,args,false)).error_code,'stored_result_unavailable');
 assert.equal((await a(['requests','stored-result',plan.id,'--grant-id',randomUUID()],false)).error_code,'stored_result_unavailable');
 runtime=(await owner(['diagnostics'])).runtime_id;
 const body={schema_version:1,expected_runtime_id:runtime,command:{id:plan.id,grant_id:attempt.grant.grant_id}};
 let response=await fetch('http://127.0.0.1:'+web+'/api/commands/requests/stored-result',{method:'POST',headers:{'content-type':'application/json',origin:'https://untrusted.example'},body:JSON.stringify(body)});assert.equal(response.status,403);
 response=await fetch('http://127.0.0.1:'+web+'/api/commands/requests/stored-result',{method:'POST',headers:{'content-type':'application/json'},body:JSON.stringify({...body,expected_runtime_id:randomUUID()})});assert.equal(response.status,400);
 if(jobGraph){
  // A job graph on two eef nodes: split, then left and right at once, then merge.
  step('job-graph');
  const part=(id,node,deps=[])=>({part_id:id,node_id:node,capability:'system.info',action:'run',depends_on:deps,max_execution_ms:10000});
  const specFile=join(scratch,'graph.json');
  await writeFile(specFile,JSON.stringify({parts:[part('split',executor.id),part('left',executor.id,['split']),part('right',origin.id,['split']),part('merge',executor.id,['left','right'])]}));
  const graphShow=async()=>(await owner(['graphs','show','--graph','fixture-graph'])).graphs[0];
  assert.equal((await owner(['graphs','propose','--graph','fixture-graph','--spec','@'+specFile])).graphs[0].status,'proposed');
  assert.equal((await graphShow()).parts.every(p=>p.placement.available),true,'Every part can be placed');
  assert.equal((await owner(['graphs','approve','--graph','fixture-graph'])).changed,true);
  let graph;await until(async()=>{graph=await graphShow();return graph.status!=='running';},'job graph completion');
  if(graph.status!=='succeeded')throw Error('Job graph ended '+JSON.stringify(graph));
  assert.deepEqual(graph.parts.map(p=>[p.part_id,p.status,p.attempts]),[['split','succeeded',1],['left','succeeded',1],['right','succeeded',1],['merge','succeeded',1]]);
  assert.notEqual((await owner(['graphs','approve','--graph','fixture-graph'],false)).success,true,'A running or finished graph is not approved again');
  graphWorkload=(await get(origin.port,'/api/status')).last_workload;
  assert.equal(graphWorkload.capability,'system.info','The right part ran on the origin eef node');
  console.log('Job graph: four parts on two eef nodes ran once each under their own grants');
  // A live Stop: one part runs a helper for up to 30 s; Stop must end it early.
  step('job-graph-stop');
  const work=join(scratch,'stop-helper');await mkdir(work);
  const stopSpec=join(scratch,'stop-graph.json');
  await writeFile(stopSpec,JSON.stringify({parts:[{part_id:'long',node_id:executor.id,capability:'process.exec',action:'run',
   params:{program:helper,args:['loop',work],timeout_seconds:28},max_execution_ms:30000}]}));
  const stopShow=async()=>(await owner(['graphs','show','--graph','stop-graph'])).graphs[0];
  await owner(['graphs','propose','--graph','stop-graph','--spec','@'+stopSpec]);
  await owner(['graphs','approve','--graph','stop-graph']);
  await until(async()=>(await stopShow()).parts[0].status==='running'&&existsSync(join(work,'pids.json')),'long part running on its eef node');
  const stopAt=Date.now(),stopped=await owner(['graphs','stop','--graph','stop-graph']);
  assert.equal(stopped.changed,true);assert.equal(stopped.stop_deliveries.length,1);assert.equal(stopped.stop_deliveries[0].part_id,'long');
  let ended;await until(async()=>{ended=await stopShow();return ended.status!=='running';},'stopped graph');
  const elapsed=Date.now()-stopAt;
  assert.equal(ended.status,'stopped',JSON.stringify(ended));assert.equal(ended.parts[0].attempts,1);
  // Cut short by the Stop: stopped, not failed, with either eef node version.
  if(stopped.stop_deliveries[0].stop_confirmed)assert.equal(ended.parts[0].status,'stopped',JSON.stringify(ended));
  console.log(`Job graph stop: confirmed=${stopped.stop_deliveries[0].stop_confirmed} part=${ended.parts[0].status} graph ended ${elapsed} ms after Stop`);
  if(!process.env.EEF_TEST_EEFN_BINARY_DIR){
   // This source's eef nodes confirm the stop and end the helper well before its 30 s.
   assert.equal(stopped.stop_deliveries[0].stop_confirmed,true);
   assert(elapsed<20000,'Stop ended the running part early');
  }
  assert.notEqual((await owner(['graphs','stop','--graph','stop-graph'],false)).success,true,'A stopped graph cannot be stopped again');
  // Continuous parts: one leased window after another, then the part after it.
  step('job-graph-continuous');
  const watch=(session)=>({part_id:'watch',node_id:executor.id,capability:'system.info',action:'run',repeat_safe:true,max_execution_ms:2000,
   continuous:{session_ms:session,interval_ms:300}});
  const after={part_id:'after',node_id:executor.id,capability:'system.info',action:'run',depends_on:['watch'],max_execution_ms:2000};
  const runGraph=async(id,parts)=>{const f=join(scratch,id+'.json');await writeFile(f,JSON.stringify({parts}));
   await owner(['graphs','propose','--graph',id,'--spec','@'+f]);await owner(['graphs','approve','--graph',id]);
   return async()=>(await owner(['graphs','show','--graph',id])).graphs[0];};
  const watchShow=await runGraph('watch-graph',[watch(5000),after]);
  let watched;await until(async()=>{watched=await watchShow();return watched.status!=='running';},'continuous graph');
  assert.equal(watched.status,'succeeded',JSON.stringify(watched));
  const windows=watched.parts.find(p=>p.part_id==='watch').windows;assert(windows>=2,'Several lease windows ran: '+windows);
  console.log(`Job graph continuous: ${windows} lease windows in a 5 s session, then the next part`);
  const longShow=await runGraph('watch-stop',[watch(600000),after]);
  await until(async()=>(await longShow()).parts.find(p=>p.part_id==='watch').windows>=2,'continuous windows running');
  const continuousStopAt=Date.now();await owner(['graphs','stop','--graph','watch-stop']);
  let long;await until(async()=>{long=await longShow();return long.status!=='running';},'stopped continuous graph');
  const continuousElapsed=Date.now()-continuousStopAt;
  assert.equal(long.status,'stopped');assert(['stopped','interrupted'].includes(long.parts[0].status));assert.equal(long.parts[1].status,'stopped');
  assert(continuousElapsed<10000,'Stop ended the continuous session at once: '+continuousElapsed+' ms');
  console.log(`Job graph continuous stop: ended ${continuousElapsed} ms after Stop, after ${long.parts[0].windows} windows`);
 }
 if(yieldCheck){
  // The person at the executor's PC gets busy: a part moves to its approved
  // alternate, a part without one is held, and it goes on once they are not.
  step('job-graph-yield');
  const busyDir=join(scratch,'busy');await mkdir(busyDir);
  const busy=spawn(helper,['loop',busyDir],{windowsHide:true,stdio:'ignore'});
  busy.result=new Promise(done=>busy.on('close',code=>done({code})));busy.logs=()=>({});children.push(busy);
  const executorBusy=async()=>(await owner(['nodes','show'])).nodes.find(n=>n.node_id===executor.id).busy;
  await until(async()=>await executorBusy()===true,'executor busy');
  const yieldGraph=async(id,part)=>{const f=join(scratch,id+'.json');await writeFile(f,JSON.stringify({parts:[part]}));
   await owner(['graphs','propose','--graph',id,'--spec','@'+f]);await owner(['graphs','approve','--graph',id]);
   return async()=>(await owner(['graphs','show','--graph',id])).graphs[0];};
  const small=(id,extra={})=>({part_id:id,node_id:executor.id,capability:'system.info',action:'run',max_execution_ms:2000,...extra});
  const movedShow=await yieldGraph('yield-move',small('moved',{alternates:[origin.id]}));
  let moved;await until(async()=>{moved=await movedShow();return moved.status!=='running';},'moved part');
  assert.equal(moved.status,'succeeded',JSON.stringify(moved));
  assert.deepEqual([moved.parts[0].placed_on,moved.parts[0].moves],[origin.id,1]);
  graphWorkload=(await get(origin.port,'/api/status')).last_workload;
  const heldShow=await yieldGraph('yield-hold',small('held'));
  let held;await until(async()=>{held=await heldShow();return held.parts[0].paused_ms!==null;},'held part');
  assert.equal(held.status,'running');assert.equal(held.parts[0].attempts,0,'nothing was sent to the busy PC');
  assert(held.parts[0].pause_reason.includes('owner_listed_app'),held.parts[0].pause_reason);
  busy.kill();await busy.result;
  await until(async()=>await executorBusy()===false,'executor free');
  await until(async()=>{held=await heldShow();return held.status!=='running';},'resumed part');
  assert.equal(held.status,'succeeded',JSON.stringify(held));
  assert.deepEqual([held.parts[0].placed_on,held.parts[0].paused_ms,held.parts[0].attempts],[executor.id,null,1]);
  console.log('Job graph yield: a part moved off a busy PC, another waited for it and then ran there');
 }
 step('offline-executor');executor.child.kill();await executor.child.result;await until(async()=>(await owner(['diagnostics'])).connected_node_count===1,'executor disconnected');
 const old=await a(['requests','result',plan.id,'--grant-id',attempt.grant.grant_id],false);assert.equal(old.error_code,'result_unavailable','Existing executor inspection must not fall back');
 const offline=await a(args);assert.deepEqual(offline.result,saved.result);assert.deepEqual((await owner(args)).report,attempt.report);
 for(const plain of [await a(args,true,true),await owner(args,true,true)]){assert(plain.startsWith('Saved result for job '));assert(plain.includes('executor ledger not checked'));assert(plain.includes('No execution, retry or reconciliation requested'));}
 const independent=await cli('eefn',executor.file,['grants','result','--id',attempt.grant.grant_id]);assert.deepEqual(independent.result.report,attempt.report);
 step('coordinator-restart');runtime=(await owner(['diagnostics'])).runtime_id;await owner(['restart']);await until(async()=>(await owner(['diagnostics'])).runtime_id!==runtime,'new runtime');await until(async()=>(await owner(['diagnostics'])).registered_node_count===1,'origin reconnected');
 const restarted=await a(args);assert.deepEqual(restarted.result.report,attempt.report);assert.equal(restarted.result.source,'coordinator_job_journal');assert.equal(restarted.result.executor_ledger_verified,false);
 assert.deepEqual((await owner(['requests','inspect',plan.id])).plan,complete,'Reads/restart must not add attempts, change revision or reconcile');assert.equal(calls.length,0);
 if(jobGraph)assert.equal((await owner(['graphs','show','--graph','fixture-graph'])).graphs[0].status,'succeeded','A finished graph survives a restart');
 assert.deepEqual((await get(origin.port,'/api/status')).last_workload,graphWorkload,'Reads and the restart ran nothing on the origin eef node');
 await writeFile(join(scratch,'PRIVATE-results.json'),JSON.stringify({complete,saved,offline,restarted,independent},null,2));passed=true;
}catch(error){await writeFile(join(scratch,'PRIVATE-failure.json'),JSON.stringify({phase,error:String(error),children:children.map(c=>({pid:c.pid,...c.logs()}))},null,2));}
finally{
 for(const c of children)if(c.exitCode===null&&c.signalCode===null)c.kill();await Promise.race([Promise.allSettled(children.map(c=>c.result)),new Promise(r=>setTimeout(r,10000))]);
 if(inventory){inventory.closeAllConnections();await new Promise(r=>inventory.close(r));}
 passed=passed&&children.every(c=>c.exitCode!==null||c.signalCode!==null);await writeFile(join(scratch,'results.json'),JSON.stringify({passed,phase,models_started:false,physical_two_pc:false,fixture_inventory_requests:calls.length},null,2));
}
if(passed)console.log('Stored result command validation passed.');else{console.error('Stored result command validation failed at '+phase+'; private fixture evidence retained.');process.exitCode=1;}
