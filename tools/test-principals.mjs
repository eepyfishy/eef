// Principals on a real coordinator with two paired eef nodes: owner creation,
// enrollment only from the bound eef node with a one-time code, a signed
// request that still needs approval, a copied key refused on another eef node,
// revocation, and survival across a restart. Replay, expiry and tampering are
// covered by the Rust tests on the same verification path.
import assert from 'node:assert/strict';
import {readFile,writeFile,mkdtemp,mkdir,copyFile} from 'node:fs/promises';
import {join,resolve} from 'node:path';
import {spawn} from 'node:child_process';
import {createServer} from 'node:http';
import {randomUUID,randomBytes} from 'node:crypto';
import {readLoopbackCoordinatorTemplate,coordinatorTemplatePorts} from './local-test-network.mjs';
const root=resolve(import.meta.dirname,'..'),bin=resolve(process.env.EEF_TEST_BINARY_DIR||join(root,'target/debug'));
const scratch=await mkdtemp(join(root,'.validation','principals-')),children=[],used=new Set(),calls=[];
const env={...process.env,APPDATA:join(scratch,'appdata'),LOCALAPPDATA:join(scratch,'localappdata'),EEF_NODE_PSK:'',EEF_DISCOVERY_DIR:join(scratch,'discovery'),
 HTTP_PROXY:'',HTTPS_PROXY:'',ALL_PROXY:'',http_proxy:'',https_proxy:'',all_proxy:'',NO_PROXY:'127.0.0.1,localhost,::1',no_proxy:'127.0.0.1,localhost,::1'};
let phase='startup',inventory,passed=false;
function launch(name,file,args,extra={}){const child=spawn(join(bin,name+'.exe'),['--config',file,...args],{cwd:root,env:{...env,...extra},windowsHide:true,stdio:['ignore','pipe','pipe']});
 let out='',err='';child.stdout.on('data',b=>out=(out+b).slice(-1048576));child.stderr.on('data',b=>err=(err+b).slice(-1048576));
 child.logs=()=>({out,err});child.result=new Promise((yes,no)=>{child.once('error',no);child.once('close',code=>yes({code,out,err}));});child.result.catch(()=>{});children.push(child);return child;}
async function cli(name,file,args,success=true,plain=false){const child=launch(name,file,[...(plain?[]:['--json']),...args]),timer=setTimeout(()=>child.kill(),30000);
 try{const result=await child.result;assert.equal(result.code,success?0:1,'CLI status; private fixture evidence retained');return plain?result.out:JSON.parse(result.out);}finally{clearTimeout(timer);}}
async function until(read,label){const end=Date.now()+45000;while(Date.now()<end){try{if(await read())return;}catch{}await new Promise(r=>setTimeout(r,150));}throw Error('Timeout: '+label);}
async function listen(s){await new Promise((yes,no)=>{s.once('error',no);s.listen(0,'127.0.0.1',yes);});return s.address().port;}
async function port(){for(let i=0;i<32;i++){const s=createServer(),p=await listen(s);await new Promise(r=>s.close(r));if(!used.has(p)){used.add(p);return p;}}throw Error('No distinct fixture port');}
async function get(port,path){const r=await fetch('http://127.0.0.1:'+port+path,{signal:AbortSignal.timeout(5000)});assert(r.ok);return r.json();}
function step(next){phase=next;console.log('Principals fixture: '+phase);}
try{
 inventory=createServer((req,res)=>{req.resume();calls.push(req.url);res.writeHead(503).end();});const inventoryPort=await listen(inventory);
 const web=await port(),gateway=await port(),ownerFile=join(scratch,'eef.yaml'),database=join(scratch,'jobs.db');
 await writeFile(ownerFile,coordinatorTemplatePorts(await readLoopbackCoordinatorTemplate(),web,gateway).replace('policy: prompt','policy: off'));
 const owner=(args,success=true,plain=false)=>cli('eef',ownerFile,args,success,plain);
 launch('eef',ownerFile,['--database',database,'--no-brain','--no-ui'],{EEF_NODE_PSK:randomBytes(24).toString('hex')});await until(async()=>(await get(web,'/api/diagnostics')).initialized,'coordinator');
 const nodes=[];
 for(const label of ['origin','executor']){
  const id=label+'-'+randomUUID(),file=join(scratch,label,'node.json'),apiPort=await port(),value=JSON.parse(await readFile(join(root,'config/node.example.json'),'utf8'));
  Object.assign(value,{node_id:id,name:'Stored result '+label,auto_local:false,local_pairing:false,psk:'',endpoints:[],connection_enabled:true,heartbeat_seconds:0.5,
   input_workflow:{prepare_on_input:false,resolve_on_answer:false,network_interpreter:false},update:{policy:'off'},dashboard:{enabled:true,ui_enabled:false,host:'127.0.0.1',port:apiPort},
   models:{provider:'llamacpp',ollama:{base_url:'http://127.0.0.1:'+inventoryPort,selected:[]},llamacpp:{slots:[]}}});
  await mkdir(join(scratch,label),{recursive:true});await writeFile(file,JSON.stringify(value));const child=launch('eefn',file,['--no-ui']);await until(async()=>(await get(apiPort,'/api/status')).node_id===id,'standalone node');
  const invitation=(await owner(['nodes','trust','--node',id,'--owned']), await owner(['credentials','provision','--node',id,'--address','127.0.0.1:'+gateway])),pairing=join(scratch,label+'-PRIVATE-pairing.json');await writeFile(pairing,JSON.stringify(invitation));nodes.push({id,file,port:apiPort,child,pairing});
 }
 const [origin,executor]=nodes,a=(args,success=true,plain=false)=>cli('eefn',origin.file,args,success,plain);
 await owner(['credentials','legacy','--allow','false']);await owner(['discovery','grant','--requester',origin.id,'--target',executor.id]);
 let runtime=(await owner(['diagnostics'])).runtime_id;await owner(['restart']);await until(async()=>(await owner(['diagnostics'])).runtime_id!==runtime,'credentials applied');
 for(const n of nodes){await cli('eefn',n.file,['connection','pair','--code-file',n.pairing]);await until(async()=>{const s=await get(n.port,'/api/status');return s.connection.state==='connected'&&s.connection.transport==='pinned_tls13';},'pinned connection');}
 step('create');
 const b=(args,success=true,plain=false)=>cli('eefn',executor.file,args,success,plain);
 const created=await owner(['principals','create','--node',origin.id,'--name','eve automation']);
 const principal=created.created.principal_id,code=created.enrollment_code;
 assert.equal(created.created.state,'pending');assert.equal(created.execution_authorized,false);assert.match(code,/^[0-9a-f]{64}$/);
 assert(!JSON.stringify(await owner(['principals','show'])).includes(code),'the enrollment code is shown once');
 step('enroll');
 await b(['principals','enroll','--principal-id',principal,'--code',code],false);
 await a(['principals','enroll','--principal-id',principal,'--code','0'.repeat(64)],false);
 assert.equal((await owner(['principals','show'])).principals[0].state,'pending','refused enrollments change nothing');
 const kept=await readFile(join(scratch,'origin','principal-keys.json'),'utf8').then(JSON.parse,()=>({}));assert.equal(kept[principal],undefined,'a refused enrollment keeps no key');
 assert.equal((await readFile(join(scratch,'executor','principal-keys.json'),'utf8').then(JSON.parse,()=>({})))[principal],undefined,'the wrong eef node keeps no key');
 const enrolled=await a(['principals','enroll','--principal-id',principal,'--code',code]);assert.equal(enrolled.coordinator.principal.state,'active');
 await a(['principals','enroll','--principal-id',principal,'--code',code],false);
 assert.deepEqual((await a(['principals','show'])).principal_ids,[principal]);
 const shown=await owner(['principals','show']);assert.equal(shown.principals[0].state,'active');assert.equal(shown.principals[0].node_id,origin.id);
 const keyFile=await readFile(join(scratch,'origin','principal-keys.json'),'utf8');
 assert(!JSON.stringify(shown).includes(JSON.parse(keyFile)[principal]),'the private key never leaves the eef node');
 step('signed-request');
 const input=JSON.stringify({schema_version:1,original_text:'Read the selected executor system information.',title:'Principal request',input:{schema_version:1,template:'system_info',params:{},constraints:{node_id:executor.id}}});
 const operation=randomUUID(),saved=await a(['principals','request','--principal-id',principal,'--kind','requests.concrete','--payload',input,'--operation-id',operation]);
 const plan=saved.plan;assert(plan&&plan.id,'a signed request saves a reviewed plan: '+JSON.stringify(saved).slice(0,400));
 assert(!plan.approval,'a principal request is never approved by itself');
 const inspected=(await owner(['requests','inspect',plan.id])).plan;assert(!['running','completed'].includes(inspected.status),'nothing ran without approval');
 const log=(await owner(['principals','show'])).recent_requests;
 assert.deepEqual(log.map(r=>[r.principal_id,r.node_id,r.kind,r.operation_id]),[[principal,origin.id,'requests.concrete',operation]]);
 assert.equal(saved.auto_grant.granted,false,'auto-granting starts off');
 step('standing-grants');
 const sg=(args,success=true)=>owner(['standing-grants',...args],success);
 const initial=await sg(['show']);assert.equal(initial.auto_grant.enabled,false);assert.deepEqual(initial.auto_grant.safe,['status_read','text_inference']);
 const ask=async()=>a(['principals','request','--principal-id',principal,'--kind','requests.concrete','--payload',input,'--operation-id',randomUUID()]);
 const run=async(granted,success=true)=>{const op=randomUUID();return a(['principals','request','--principal-id',principal,'--kind','requests.execute','--operation-id',op,'--payload',
  JSON.stringify({id:granted.plan.id,expected_revision:granted.auto_grant.revision,operation_id:op,approval_sha256:granted.auto_grant.approval_sha256})],success);};
 // Widening the safe list needs explicit confirmation; nothing a principal sends reaches these commands.
 await sg(['safe-list','--classes','status_read,files'],false);
 // A standing grant for this principal, class and eef node approves its plan even with auto-granting off.
 const added=await sg(['add','--principal',principal,'--class','status_read','--node',executor.id,'--hours','1']);
 const grantId=added.standing_grants.at(-1).grant_id;assert.equal(added.standing_grants.at(-1).active,true);
 const byGrant=await ask();assert.equal(byGrant.auto_grant.granted,true,JSON.stringify(byGrant.auto_grant));assert.equal(byGrant.auto_grant.auto_grant.basis.kind,'standing_grant');
 assert.equal((await owner(['requests','inspect',byGrant.plan.id])).plan.status,'approved');
 const grantRevoked=await sg(['revoke','--id',grantId]);
 assert.deepEqual(grantRevoked.withdrawn_plans,[byGrant.plan.id],'revoking withdraws the approval of a plan that had not started');
 assert.equal((await owner(['requests','inspect',byGrant.plan.id])).plan.status,'cancelled','the plan itself is cancelled, so no older coordinator can run it');
 await run(byGrant,false);
 assert.notEqual((await owner(['requests','inspect',byGrant.plan.id])).plan.status,'completed','revoking stops a granted run that had not started');
 assert.equal((await ask()).auto_grant.granted,false,'a revoked standing grant grants nothing');
 // The safe list, once the owner turns auto-granting on.
 await sg(['auto','--enable']);
 const bySafe=await ask();assert.equal(bySafe.auto_grant.granted,true,JSON.stringify(bySafe.auto_grant));assert.equal(bySafe.auto_grant.auto_grant.basis.kind,'safe_list');
 await run(bySafe);
 let done;await until(async()=>{done=(await owner(['requests','inspect',bySafe.plan.id])).plan;return ['completed','failed','interrupted'].includes(done.status);},'auto-granted run');
 assert.equal(done.status,'completed','an auto-granted safe request runs end to end');
 // Borrowed eef nodes always ask.
 await owner(['nodes','trust','--node',executor.id,'--borrowed']);
 assert.match((await ask()).auto_grant.reason,/borrowed/);
 await owner(['nodes','trust','--node',executor.id,'--owned']);
 // Turning auto-granting off stops a granted run that had not started.
 const pending=await ask();assert.equal(pending.auto_grant.granted,true);
 const off=await sg(['auto','--disable']);assert(off.withdrawn_plans.includes(pending.plan.id));await run(pending,false);
 assert.equal((await ask()).auto_grant.granted,false);
 // Narrowing the safe list needs no confirmation and is honoured.
 await sg(['auto','--enable']);await sg(['safe-list','--classes','text_inference']);
 assert.match((await ask()).auto_grant.reason,/safe list/);
 await sg(['safe-list','--classes','status_read,text_inference']);await sg(['auto','--disable']);
 const shownGrants=await sg(['show']);assert(shownGrants.recent_auto_grants.length>=3);assert.equal(shownGrants.auto_grant.enabled,false);
 // Roles: No refuses even a signed request, Allow is the owner's yes, and
 // taking the role away stops what had not started.
 step('roles');
 const role=args=>owner(['roles',...args]),status=async id=>(await owner(['requests','inspect',id])).plan.status;
 await role(['set','everyone','work','no']);
 await a(['principals','request','--principal-id',principal,'--kind','requests.concrete','--payload',input,'--operation-id',randomUUID()],false);
 await role(['create','trusted','--name','Trusted']);await role(['set','trusted','work','allow']);
 const given=await role(['give','trusted','--node',origin.id]);
 assert.deepEqual(given.nodes.find(n=>n.node_id===origin.id).may.work,{choice:'allow',role:'Trusted'});
 assert.equal(given.nodes.find(n=>n.node_id===executor.id).may.work.choice,'no');
 const byRole=await ask();assert.equal(byRole.auto_grant.granted,true,JSON.stringify(byRole.auto_grant));assert.equal(byRole.auto_grant.auto_grant.basis.kind,'role');
 await run(byRole);await until(async()=>['completed','failed','interrupted'].includes(await status(byRole.plan.id)),'role-approved run');
 assert.equal(await status(byRole.plan.id),'completed','a role approves work that then runs');
 await owner(['nodes','trust','--node',executor.id,'--borrowed']);assert.match((await ask()).auto_grant.reason,/borrowed/);
 await owner(['nodes','trust','--node',executor.id,'--owned']);
 const known=new Set((await sg(['show'])).recent_auto_grants.map(g=>g.plan_id));
 await a(['requests','submit','--text','Read the selected executor system information.','--template','system_info','--node',executor.id,'--operation-id',randomUUID()]);
 const plain=(await sg(['show'])).recent_auto_grants.find(g=>!known.has(g.plan_id));
 assert(plain,'a request without a signature gets the yes of its PC\'s role');assert.equal(plain.principal_id,'');assert.equal(await status(plain.plan_id),'approved');
 // A PC the role trusts starts its own work by itself: it reads the approval, then executes.
 const shown=await a(['requests','plan',plain.plan_id]);assert.equal(shown.result.approval_sha256,undefined,'only when asked for');
 const mine=(await a(['requests','submit','--text','Read it again.','--template','system_info','--node',executor.id,'--operation-id',randomUUID()])).result.plan.id;
 const ready=(await a(['requests','plan',mine,'--approval'])).result;assert.match(ready.approval_sha256,/^[0-9a-f]{64}$/);
 await a(['requests','execute',mine,'--revision',String(ready.revision),'--approval-digest',ready.approval_sha256]);
 await until(async()=>['completed','failed','interrupted'].includes(await status(mine)),'work started by the PC that asked');
 assert.equal(await status(mine),'completed','a trusted PC needs nobody at the coordinator');
 const waiting=await ask();assert.equal(waiting.auto_grant.granted,true);
 const taken=await role(['take','trusted','--node',origin.id]);
 assert.deepEqual([...taken.withdrawn_plans].sort(),[plain.plan_id,waiting.plan.id].sort(),'losing the role cancels what had not started');
 await role(['delete','trusted']);
 const group=args=>owner(['groups',...args]);
 await group(['create','games','--name','Games']);await role(['set','group:games','work','allow']);await group(['add','games',origin.id]);
 const byGroup=await ask();assert.equal(byGroup.auto_grant.granted,true,JSON.stringify(byGroup.auto_grant));
 const alone=await role(['set','node:'+origin.id,'work','no']);assert.deepEqual(alone.withdrawn_plans,[byGroup.plan.id],'one node alone wins over its group');
 await a(['principals','request','--principal-id',principal,'--kind','requests.concrete','--payload',input,'--operation-id',randomUUID()],false);
 await role(['sync',origin.id]);const again=await ask();assert.equal(again.auto_grant.granted,true,'after a sync the group decides again');
 assert.deepEqual((await group(['remove','games',origin.id])).withdrawn_plans,[again.plan.id],'leaving the group takes its yes along');
 await group(['add','games',origin.id]);await group(['delete','games']);await group(['create','games','--name','Games']);
 const fresh=await group(['add','games',origin.id]);assert.deepEqual(fresh.withdrawn_plans,[]);
 assert.deepEqual((await role(['list'])).group_permissions,{},'a new group with an old id has no permissions');
 await group(['delete','games']);await role(['set','everyone','work','unset']);
 assert.equal((await ask()).auto_grant.granted,false,'without roles the owner is asked as before');
 const signedBefore=(await owner(['principals','show'])).recent_requests.length;
 step('wrong-node');
 await copyFile(join(scratch,'origin','principal-keys.json'),join(scratch,'executor','principal-keys.json'));
 await b(['principals','request','--principal-id',principal,'--kind','requests.concrete','--payload',input,'--operation-id',randomUUID()],false);
 assert.equal((await owner(['principals','show'])).recent_requests.length,signedBefore,'a copied key does not work on another eef node');
 step('revoke');
 const revoked=await owner(['principals','revoke','--id',principal]);assert.equal(revoked.revoked.state,'revoked');
 await a(['principals','request','--principal-id',principal,'--kind','requests.concrete','--payload',input,'--operation-id',randomUUID()],false);
 assert.equal((await owner(['principals','show'])).recent_requests.length,signedBefore,'a revoked principal is refused');
 step('restart');
 const runtime2=(await owner(['diagnostics'])).runtime_id;await owner(['restart']);await until(async()=>(await owner(['diagnostics'])).runtime_id!==runtime2,'restart');
 const after=await owner(['principals','show']);assert.equal(after.principals[0].state,'revoked');assert.equal(after.recent_requests.length,signedBefore);
 assert.equal((await owner(['standing-grants','show'])).auto_grant.enabled,false,'settings survive a restart');
 await until(async()=>(await get(origin.port,'/api/status')).connection.state==='connected','origin reconnects');
 await a(['principals','request','--principal-id',principal,'--kind','requests.concrete','--payload',input,'--operation-id',randomUUID()],false);
 await writeFile(join(scratch,'PRIVATE-results.json'),JSON.stringify({principal,requests:after.recent_requests.length},null,2));passed=true;
}catch(error){await writeFile(join(scratch,'PRIVATE-failure.json'),JSON.stringify({phase,error:String(error),children:children.map(c=>({pid:c.pid,...c.logs()}))},null,2));console.error(String(error));}
finally{
 for(const c of children)if(c.exitCode===null&&c.signalCode===null)c.kill();await Promise.race([Promise.allSettled(children.map(c=>c.result)),new Promise(r=>setTimeout(r,10000))]);
 if(inventory){inventory.closeAllConnections();await new Promise(r=>inventory.close(r));}
 passed=passed&&children.every(c=>c.exitCode!==null||c.signalCode!==null);await writeFile(join(scratch,'results.json'),JSON.stringify({passed,phase,models_started:false},null,2));
}
if(passed)console.log('Principals validation passed: owner-created, enrolled once from its own eef node, signed request still needs approval, copied key and revocation refused, roles allow, ask and refuse.');else{console.error('Principals validation failed at '+phase+'; private fixture evidence retained.');process.exitCode=1;}
