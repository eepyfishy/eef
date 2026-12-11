// Two logical nodes on one PC; real pinned TLS and durable journal, no model.
import {readLoopbackCoordinatorTemplate} from './local-test-network.mjs';
import assert from 'node:assert/strict';
import {mkdtemp, readFile, writeFile} from 'node:fs/promises';
import {resolve, join} from 'node:path';
import {spawn} from 'node:child_process';
import {createServer} from 'node:net';
import {createServer as createHTTPServer} from 'node:http';
import {randomBytes, randomUUID} from 'node:crypto';
const root=resolve(import.meta.dirname,'..');
const scratch=await mkdtemp(join(root,'.validation/request-drafts-'));
const bin=resolve(process.env.EEF_TEST_BINARY_DIR||join(root,'target/debug'));
const children=[],eefConfig=join(scratch,'eef.yaml');
const env={...process.env,EEF_NODE_PSK:'',APPDATA:join(scratch,'appdata'),EEF_DISCOVERY_DIR:join(scratch,'discovery'),
  PATH:join(root,'.tooling/llvm-mingw-20260616-ucrt-x86_64/bin')+';'+process.env.PATH};
function launch(name,args,extra={}) {
  const child=spawn(join(bin,name+'.exe'),args,{cwd:root,windowsHide:true,env:{...env,...extra},stdio:['ignore','pipe','pipe']});
  let out='',err='';child.stdout.on('data',b=>out=(out+b).slice(-1048576));child.stderr.on('data',b=>err=(err+b).slice(-1048576));
  child.result=new Promise((resolve,reject)=>{child.on('error',reject);child.on('close',code=>resolve({code,out,err}));});
  children.push(child);return child;
}
async function cli(name,config,args,success=true) {
  const child=launch(name,['--config',config,'--json',...args]),timer=setTimeout(()=>child.kill(),30000);
  try {const r=await child.result;assert.equal(r.code,success?0:1,r.out+r.err);return JSON.parse(r.out);} finally {clearTimeout(timer);}
}
const coordinator=args=>cli('eef',eefConfig,args);
async function until(fn,label) {const deadline=Date.now()+45000;while(Date.now()<deadline){try{if(await fn())return;}catch{}await new Promise(r=>setTimeout(r,150));}throw Error('Timeout: '+label);}
async function port() {const s=createServer();await new Promise(r=>s.listen(0,'127.0.0.1',r));const p=s.address().port;await new Promise(r=>s.close(r));return p;}
async function response(url,body,origin) {
  const r=await fetch(url,{method:body?'POST':'GET',headers:{'Content-Type':'application/json',...(origin?{Origin:origin}:{})},
    body:body?JSON.stringify(body):undefined,signal:AbortSignal.timeout(15000)});
  const text=await r.text();let value;try{value=JSON.parse(text);}catch{value=text;}return {status:r.status,value};
}
async function json(url,body) {const r=await response(url,body);assert(r.status>=200&&r.status<300,JSON.stringify(r));return r.value;}
const proposal={schema_version:1,intent:'information',goal:'Inspect node status',context_hints:[],constraints:[],
  suggested_capabilities:['system.info'],complexity:'simple',workload:'one_shot',needs_clarification:true,clarification:'Which node?'};
const original='  Inspect that node\n';
const coordinatorSecret=randomBytes(24).toString('hex');
let eefProcess,gateRequests=0;
const gatedResponses=new Set();
const gateServer=createHTTPServer((req,res)=>{gateRequests++;gatedResponses.add(res);res.on('close',()=>gatedResponses.delete(res));});
try {
  await new Promise(r=>gateServer.listen(0,'127.0.0.1',r));
  const [web,gateway]=await Promise.all([port(),port()]),base=`http://127.0.0.1:${web}`;
  const yaml=(await readLoopbackCoordinatorTemplate()).replace('port: 51334',`port: ${web}`).replace('port: 51335',`port: ${gateway}`).replace('policy: prompt','policy: off');
  await writeFile(eefConfig,yaml);
  eefProcess=launch('eef',['--config',eefConfig,'--database',join(scratch,'eef.db'),'--no-brain','--no-ui'],{EEF_NODE_PSK:coordinatorSecret});
  await until(async()=>(await json(base+'/api/diagnostics')).initialized,'coordinator startup');
  const nodes=[];
  for(const name of ['a','b']) {
    const config=join(scratch,name+'.json'),apiPort=await port(),id='draft-fixture-'+name;
    await writeFile(config,JSON.stringify({node_id:id,name:'Draft fixture '+name,psk:'',endpoints:[],auto_local:false,local_pairing:false,
      dashboard:{enabled:true,ui_enabled:false,host:'127.0.0.1',port:apiPort},metadata:{area:['Home',name==='a'?'Bedroom':'Living room']},
      heartbeat_seconds:1,request_limits:{work:1,control:1},permissions:{remote_updates:false,filesystem:{read:true,write:true,roots:[scratch]},
        http:{enabled:true,allowed_hosts:['127.0.0.1'],allow_private_networks:true}},
      models:{provider:'llamacpp',llamacpp:{slots:[]}},update:{policy:'off'}}));
    launch('eefn',['--config',config,'--no-ui']);const api=`http://127.0.0.1:${apiPort}`;
    await until(async()=>(await json(api+'/api/status')).node_id===id,'node startup');
    const invitation=(await coordinator(['nodes','trust','--node',id,'--owned']), await coordinator(['credentials','provision','--node',id,'--address',`127.0.0.1:${gateway}`]));
    const privateFile=join(scratch,name+'-PRIVATE.json');await writeFile(privateFile,JSON.stringify(invitation));
    nodes.push({id,config,api,privateFile});
  }
  await coordinator(['credentials','legacy','--allow','false']);
  let runtime=(await coordinator(['diagnostics'])).runtime_id;await coordinator(['restart']);
  await until(async()=>(await coordinator(['diagnostics'])).runtime_id!==runtime,'apply credentials');
  for(const n of nodes) {
    await cli('eefn',n.config,['connection','pair','--code-file',n.privateFile]);
    await until(async()=>(await json(n.api+'/api/status')).connection?.state==='connected','pinned node connected');
    assert.equal((await json(n.api+'/api/status')).connection.transport,'pinned_tls13');
    assert.equal((await json(n.api+'/api/status')).execution_grants.available,true);
    assert.equal((await json(n.api+'/api/status')).execution_grants.timing_mode,'issuer_lease_challenge_v1');
    assert.equal((await fetch(n.api+'/')).status,404);
  }
  await until(async()=>(await coordinator(['diagnostics'])).registered_node_count===2,'registered pair');
  const owner=nodes[0],other=nodes[1],node=args=>cli('eefn',owner.config,args),bad=args=>cli('eefn',owner.config,args,false);
  const receiptFile=owner.config+'.grant-receipts.sqlite3',receiptBefore=await readFile(receiptFile);
  const receiptRequest={schema_version:1,expected_node_id:owner.id,grant_id:randomUUID()};
  await bad(['grants','receipt','--id',receiptRequest.grant_id]);
  const receiptEndpoint=owner.api+'/api/commands/grants/receipt';
  assert.equal((await response(receiptEndpoint,receiptRequest)).status,400);
  assert.equal((await response(receiptEndpoint,{...receiptRequest,expected_node_id:other.id})).status,400);
  assert.equal((await response(receiptEndpoint,{...receiptRequest,replay:true})).status,422);
  assert.equal((await response(receiptEndpoint,receiptRequest,'https://untrusted.example')).status,403);
  assert.deepEqual(await readFile(receiptFile),receiptBefore,'receipt inspection must not create or rewrite execution');
  const file=join(scratch,'proposal.json');await writeFile(file,JSON.stringify({schema_version:1,original_text:original,proposal}));
  const opened=await node(['requests','open-proposal','--file',file]);
  assert.equal(opened.report_type,'request_draft');assert.equal(opened.coordinator_acknowledged,true);
  const saved=opened.result,id=saved.id,context=saved.request_context;
  assert.equal(saved.status,'review');assert.equal(saved.revision,1);assert.equal(saved.execution_authorized,false);assert.equal(saved.dispatched,false);
  assert.deepEqual(context,{request_id:opened.request_id,origin_node:owner.id,origin_area:['Home','Bedroom']});
  assert.equal(saved.draft.original_text,original);assert.deepEqual(saved.draft.proposals[0].proposal,proposal);
  assert.equal(saved.review_state,'clarification_required');
  assert.equal((await cli('eefn',other.config,['requests','draft',id],false)).success,false);
  assert.deepEqual((await cli('eefn',other.config,['jobs','list'])).data.jobs,[]);
  const answered=(await node(['requests','answer',id,'--revision','1','--text','The bedroom node'])).result;
  assert.equal(answered.revision,2);assert.equal(answered.review_state,'answer_recorded');assert.deepEqual(answered.request_context,context);
  assert.equal(answered.draft.answers[0].question,'Which node?');
  const endpoint=owner.api+'/api/commands/requests/drafts',operation=randomUUID();
  const request={schema_version:1,expected_node_id:owner.id,request_id:operation,
    command:{operation:'answer',id,expected_revision:2,text:'Confirmed: bedroom'}};
  const second=await json(endpoint,request);assert.equal(second.success,true);assert.equal(second.result.revision,3);
  const repeated=await json(endpoint,request);assert.equal(repeated.result.reused,true);assert.equal(repeated.result.revision,3);
  const changed=await json(endpoint,{...request,command:{...request.command,text:'Different'}});assert.equal(changed.success,false);
  const stale=await json(endpoint,{...request,request_id:randomUUID()});assert.equal(stale.success,false);
  assert.equal((await response(endpoint,{...request,permissions:true})).status,422);
  assert.equal((await response(endpoint,request,'https://untrusted.example')).status,403);
  await bad(['requests','answer',id,'--revision','2','--text','stale']);
  const revision={...proposal,needs_clarification:false,clarification:null};
  await writeFile(file,JSON.stringify({schema_version:1,original_text:'Replaced original',proposal:revision}));
  await bad(['requests','revise-proposal',id,'--revision','3','--file',file]);
  await writeFile(file,JSON.stringify({schema_version:1,original_text:original,proposal:{...revision,suggested_capabilities:['invented.capability']}}));
  await bad(['requests','revise-proposal',id,'--revision','3','--file',file]);
  await writeFile(file,JSON.stringify({schema_version:1,original_text:original,proposal:revision}));
  const revised=(await node(['requests','revise-proposal',id,'--revision','3','--file',file])).result;
  assert.equal(revised.revision,4);assert.equal(revised.review_state,'review_required');assert.equal(revised.execution_authorized,false);
  assert.equal(revised.draft.proposals.length,2);assert.equal(revised.draft.answers.length,2);assert.deepEqual(revised.request_context,context);
  await bad(['requests','answer',id,'--revision','4','--text','No longer a question']);
  const noModel=await bad(['requests','open','--text','Check status']);assert.equal(noModel.coordinator_acknowledged,false);
  const jobs=(await node(['jobs','list'])).data;assert.equal(jobs.total,1);assert.equal(jobs.jobs[0].status,'review');
  assert.equal(jobs.jobs[0].review_only,true);assert(!('draft' in jobs.jobs[0]));assert(!('request_review' in jobs.jobs[0]));
  assert.equal((await node(['jobs','find','--operation-id',opened.request_id])).data.jobs[0].id,id);
  const detail=(await node(['jobs','get',id])).data;assert.deepEqual(detail.tasks,[]);
  await bad(['jobs','pause',id]);await bad(['jobs','resume',id]);
  const before=(await node(['requests','draft',id])).result;
  runtime=(await coordinator(['diagnostics'])).runtime_id;await coordinator(['restart']);
  await until(async()=>{const d=await coordinator(['diagnostics']);return d.runtime_id!==runtime&&d.registered_node_count===2;},'journal reopen and reconnect');
  const after=(await node(['requests','draft',id])).result;
  assert.equal(after.revision,4);assert.equal(after.status,'review');assert.deepEqual(after.draft,before.draft);assert.deepEqual(after.request_context,context);
  const planFile=join(scratch,'concrete-plan.json');
  const planInput={schema_version:1,template:'system_info',params:{},constraints:{node_id:owner.id}};
  await writeFile(planFile,JSON.stringify(planInput));
  const nodePlanningEndpoint=owner.api+'/api/commands/requests/planning',nodePlanningReceipt=randomUUID();
  const nodePlanningRequest={schema_version:1,expected_node_id:owner.id,request_id:nodePlanningReceipt,
    command:{operation:'compile',id,expected_revision:4,operation_id:nodePlanningReceipt,input:planInput}};
  const originBefore=(await node(['requests','plan',id])).result;
  assert.equal(originBefore.status,'review');assert.equal(originBefore.input,null);assert.deepEqual(originBefore.tasks,[]);
  await cli('eefn',other.config,['requests','plan',id],false);
  assert.equal((await response(nodePlanningEndpoint,nodePlanningRequest,'https://untrusted.example')).status,403);
  assert.equal((await response(nodePlanningEndpoint,{...nodePlanningRequest,approved:true})).status,422);
  assert.equal((await response(nodePlanningEndpoint,{...nodePlanningRequest,expected_node_id:other.id})).status,400);
  assert.equal((await response(nodePlanningEndpoint,{...nodePlanningRequest,request_id:randomUUID()})).status,400);
  assert.equal((await response(nodePlanningEndpoint,{...nodePlanningRequest,command:{operation:'approve',id}})).status,422);
  const undisclosed=await json(nodePlanningEndpoint,{...nodePlanningRequest,command:{...nodePlanningRequest.command,input:{...planInput,constraints:{node_id:other.id}}}});
  assert.equal(undisclosed.success,false);assert.equal(undisclosed.outcome_unknown,true);
  assert.equal((await node(['requests','draft',id])).result.revision,4);
  const planningEndpoint=base+'/api/commands/requests/planning';
  runtime=(await coordinator(['diagnostics'])).runtime_id;
  const planningRequest={schema_version:1,expected_runtime_id:runtime,command:{operation:'compile',id,expected_revision:4,operation_id:randomUUID(),input:planInput}};
  assert.equal((await response(planningEndpoint,planningRequest,'https://untrusted.example')).status,403);
  assert.equal((await response(planningEndpoint,{...planningRequest,approved:true})).status,422);
  assert.equal((await response(planningEndpoint,{...planningRequest,expected_runtime_id:'stale'})).status,400);
  assert.equal((await response(planningEndpoint,{...planningRequest,command:{...planningRequest.command,input:{...planInput,params:{ignored_permission:true}}}})).status,400);
  assert.equal((await response(planningEndpoint,{...planningRequest,command:{...planningRequest.command,input:{...planInput,constraints:{node_id:'missing-node'}}}})).status,400);
  assert.equal((await node(['requests','draft',id])).result.revision,4);
  const originCompiled=await node(['requests','compile',id,'--revision','4','--template','system_info','--node',owner.id,'--operation-id',nodePlanningReceipt]);
  assert.equal(originCompiled.coordinator_acknowledged,true);assert.equal(originCompiled.outcome_unknown,false);
  assert.equal(originCompiled.result.status,'awaiting_approval');assert.equal(originCompiled.result.plan_sha256.length,64);
  assert.equal(originCompiled.execution_authorized,false);assert.equal(originCompiled.dispatched,false);
  const compiled=await coordinator(['requests','inspect',id]);
  assert.equal(compiled.execution_authorized,false);assert.equal(compiled.dispatched,false);assert.equal(compiled.reused,false);
  assert.equal(compiled.plan.status,'awaiting_approval');assert.equal(compiled.plan.revision,5);
  assert.deepEqual(compiled.plan.request_review,after.draft);assert.deepEqual(compiled.plan.goal.request_context,context);
  assert.equal(compiled.plan.tasks.length,1);
  const task=compiled.plan.tasks[0];assert.equal(task.capability,'system.info');assert.equal(task.status,'pending');
  assert.equal(task.constraints.node_id,owner.id);assert.deepEqual(task.assignments,[]);assert.equal(task.attempts,0);assert.equal(task.retry_count,0);
  assert.equal(compiled.plan.planning.bindings[0].node_id,owner.id);assert.match(compiled.plan.planning.plan_sha256,/^[a-f0-9]{64}$/);
  const ownDraft=(await node(['requests','draft',id])).result;assert.equal(ownDraft.status,'awaiting_approval');assert(!('planning' in ownDraft));
  await cli('eefn',other.config,['requests','draft',id],false);
  const inspection=await coordinator(['requests','inspect',id]);assert.deepEqual(inspection.plan,compiled.plan);
  const retry={...planningRequest,command:{...planningRequest.command,operation_id:compiled.plan.planning.operation_id}};
  const reused=await json(planningEndpoint,retry);assert.equal(reused.reused,true);assert.deepEqual(reused.plan,compiled.plan);
  const originReused=await json(nodePlanningEndpoint,nodePlanningRequest);
  assert.equal(originReused.result.reused,true);assert.equal(originReused.result.plan_sha256,compiled.plan.planning.plan_sha256);
  await cli('eefn',other.config,['requests','compile',id,'--revision','4','--file',planFile],false);
  const originInspection=(await node(['requests','plan',id])).result;
  assert.equal(originInspection.reused,false);assert.deepEqual(originInspection.bindings,compiled.plan.planning.bindings);
  assert.deepEqual(originInspection.input,planInput);assert.deepEqual(originInspection.draft,compiled.plan.request_review);
  assert.equal((await response(planningEndpoint,planningRequest)).status,400);
  assert.equal((await response(planningEndpoint,{...retry,command:{...retry.command,input:{...planInput,constraints:{node_id:other.id}}}})).status,400);
  await cli('eef',eefConfig,['requests','compile',id,'--revision','4','--file',planFile],false);
  await bad(['jobs','pause',id]);await bad(['jobs','resume',id]);
  const bounded=(await node(['jobs','get',id])).data;assert.equal(bounded.planning_state,'compiled_no_grant');assert(!('planning' in bounded));
  runtime=(await coordinator(['diagnostics'])).runtime_id;await coordinator(['restart']);
  await until(async()=>{const d=await coordinator(['diagnostics']);return d.runtime_id!==runtime&&d.registered_node_count===2;},'compiled plan reopen without execution');
  const reopened=await coordinator(['requests','inspect',id]);assert.deepEqual(reopened.plan,compiled.plan);
  assert.equal((await node(['requests','draft',id])).result.status,'awaiting_approval');
  runtime=(await coordinator(['diagnostics'])).runtime_id;
  const approvalOperation=randomUUID(),approvalDigest=compiled.plan.planning.plan_sha256;
  const approvalRequest={schema_version:1,expected_runtime_id:runtime,command:{operation:'approve',id,expected_revision:5,
    operation_id:approvalOperation,plan_sha256:approvalDigest,valid_for_ms:60000,limits:{max_execution_ms:1000,max_result_bytes:16384}}};
  assert.equal((await response(planningEndpoint,approvalRequest,'https://untrusted.example')).status,403);
  assert.equal((await response(planningEndpoint,{...approvalRequest,expected_runtime_id:'stale'})).status,400);
  assert.equal((await response(planningEndpoint,{...approvalRequest,command:{...approvalRequest.command,execute:true}})).status,422);
  assert.equal((await response(planningEndpoint,{...approvalRequest,command:{...approvalRequest.command,expected_revision:4}})).status,400);
  assert.equal((await response(planningEndpoint,{...approvalRequest,command:{...approvalRequest.command,plan_sha256:'f'.repeat(64)}})).status,400);
  assert.equal((await response(planningEndpoint,{...approvalRequest,command:{...approvalRequest.command,limits:{max_execution_ms:1000,max_result_bytes:65537}}})).status,400);
  assert.equal((await coordinator(['requests','inspect',id])).plan.revision,5);
  const approved=await coordinator(['requests','approve',id,'--revision','5','--digest',approvalDigest,
    '--valid-for-ms','60000','--max-execution-ms','1000','--max-result-bytes','16384','--operation-id',approvalOperation]);
  assert.equal(approved.plan.status,'approved');assert.equal(approved.plan.revision,6);
  assert.equal(approved.dispatched,false);assert.equal(approved.execution_authorized,false);assert.equal(approved.automatically_retried,false);
  assert.equal(approved.plan.approval.source_revision,5);assert.equal(approved.plan.approval.plan_sha256,approvalDigest);
  assert.equal(approved.plan.approval.operation_id,approvalOperation);assert.match(approved.plan.approval.issuer_id,/^[a-f0-9]{64}$/);
  assert.equal(approved.plan.approval.expires_at_ms-approved.plan.approval.approved_at_ms,60000);
  assert.deepEqual(approved.plan.tasks,compiled.plan.tasks);assert.deepEqual(approved.plan.planning,compiled.plan.planning);
  assert.deepEqual(approved.plan.request_review,compiled.plan.request_review);assert.deepEqual(approved.plan.goal,compiled.plan.goal);
  const approvalReused=await json(planningEndpoint,approvalRequest);assert.equal(approvalReused.reused,true);assert.deepEqual(approvalReused.plan,approved.plan);
  assert.equal((await response(planningEndpoint,{...approvalRequest,command:{...approvalRequest.command,operation_id:randomUUID()}})).status,400);
  assert.equal((await response(planningEndpoint,{...approvalRequest,command:{...approvalRequest.command,limits:{max_execution_ms:1000,max_result_bytes:16385}}})).status,400);
  assert.equal((await node(['requests','draft',id])).result.status,'approved');
  const approvedView=(await node(['jobs','get',id])).data;assert.equal(approvedView.planning_state,'approved_no_grant');
  assert.equal(approvedView.approval_active,true);assert(!('approval' in approvedView));assert(!('planning' in approvedView));
  await bad(['jobs','pause',id]);await bad(['jobs','resume',id]);
  assert.equal((await response(other.api+'/api/commands/requests/planning',approvalRequest)).status,422);
  runtime=(await coordinator(['diagnostics'])).runtime_id;await coordinator(['restart']);
  await until(async()=>{const d=await coordinator(['diagnostics']);return d.runtime_id!==runtime&&d.registered_node_count===2;},'approved plan reopen without issuance');
  assert.deepEqual((await coordinator(['requests','inspect',id])).plan,approved.plan);
  assert.deepEqual(await readFile(receiptFile),receiptBefore,'owner approval must not issue/consume a node grant');
  for(const n of nodes)assert.deepEqual((await json(n.api+'/api/status')).models,[]);
  await node(['jobs','stop',id]);const stopped=(await node(['requests','draft',id])).result;assert.equal(stopped.status,'cancelled');
  const cancelled=await coordinator(['requests','inspect',id]);assert.equal(cancelled.plan.tasks[0].status,'cancelled');
  assert.equal(cancelled.plan.planning.plan_sha256,compiled.plan.planning.plan_sha256);
  assert.equal(cancelled.plan.tasks[0].attempts,0);assert.deepEqual(cancelled.plan.tasks[0].assignments,[]);
  assert.deepEqual(cancelled.plan.approval,approved.plan.approval);assert.equal((await node(['jobs','get',id])).data.approval_active,false);
  const cancelledRetry=await json(planningEndpoint,{...approvalRequest,expected_runtime_id:(await coordinator(['diagnostics'])).runtime_id});
  assert.equal(cancelledRetry.reused,true);assert.deepEqual(cancelledRetry.plan,cancelled.plan);
  await bad(['requests','revise-proposal',id,'--revision',String(stopped.revision),'--file',file]);
  await node(['jobs','remove',id]);assert.equal((await node(['jobs','list'])).data.total,0);
  // Explicitly approved node-origin execution uses a durable grant, not legacy RPC.
  async function prepared(template,capability,params,maxExecution=5000,target=owner) {
    await writeFile(file,JSON.stringify({schema_version:1,original_text:'Execute fixture '+template,
      proposal:{...revision,suggested_capabilities:[capability]}}));
    const draft=(await node(['requests','open-proposal','--file',file])).result;
    await writeFile(planFile,JSON.stringify({schema_version:1,template,params,constraints:{node_id:target.id}}));
    const p=(await coordinator(['requests','compile',draft.id,'--revision','1','--file',planFile])).plan;
    const a=(await coordinator(['requests','approve',draft.id,'--revision','2','--digest',p.planning.plan_sha256,
      '--valid-for-ms','60000','--max-execution-ms',String(maxExecution),'--max-result-bytes','16384'])).plan;
    return {plan:a,command:{id:a.plan_id,expected_revision:3,operation_id:randomUUID(),approval_sha256:a.approval.approval_sha256}};
  }
  const effectFile=join(scratch,'granted-write.txt');
  const writeJob=await prepared('write_file','filesystem',{path:effectFile,content:'one authorized write'},5000,other);
  const executeUrl=owner.api+'/api/commands/requests/execute';
  const executeRequest={schema_version:1,expected_node_id:owner.id,command:writeJob.command};
  assert.equal((await response(executeUrl,executeRequest,'https://untrusted.example')).status,403);
  assert.equal((await response(executeUrl,{...executeRequest,command:{...writeJob.command,retry:true}})).status,422);
  assert.equal((await response(other.api+'/api/commands/requests/execute',{...executeRequest,expected_node_id:other.id})).value.success,false);
  const executing=await node(['requests','execute',writeJob.command.id,'--revision','3','--approval-digest',writeJob.command.approval_sha256,'--operation-id',writeJob.command.operation_id]);
  assert.equal(executing.success,true);assert.equal(executing.coordinator_acknowledged,true);assert.equal(executing.result.reused,false);
  await until(async()=>(await node(['jobs','get',writeJob.command.id])).data.status==='completed','durable granted write completion');
  assert.equal(await readFile(effectFile,'utf8'),'one authorized write');
  const completed=(await coordinator(['requests','inspect',writeJob.command.id])).plan;
  assert.equal(completed.execution.attempts.length,1);const attempt=completed.execution.attempts[0];
  assert.equal(attempt.state,'completed');assert.equal(attempt.acknowledgement.state,'accepted');assert.equal(attempt.report.state,'completed');
  assert.equal(attempt.report.success,true);assert.equal(attempt.grant.executor_node,other.id);assert.equal(attempt.grant.attempt,1);
  assert.deepEqual(attempt.grant.request_context,writeJob.plan.goal.request_context);assert.equal(attempt.grant.plan_sha256,writeJob.plan.planning.plan_sha256);
  assert.equal((await cli('eefn',other.config,['grants','receipt','--id',attempt.grant.grant_id])).receipt.state,'completed');
  assert.equal((await cli('eefn',other.config,['jobs','get',writeJob.command.id],false)).success,false,'executor must not become request owner');
  const query={id:writeJob.command.id,grant_id:attempt.grant.grant_id};
  const queryBody={schema_version:1,expected_node_id:owner.id,request_id:randomUUID(),command:query};
  const queryUrl=owner.api+'/api/commands/requests/receipt';
  const executorReceiptBefore=await readFile(other.config+'.grant-receipts.sqlite3');
  const inspected=(await node(['requests','receipt',query.id,'--grant-id',query.grant_id])).result;
  assert.equal(inspected.report_type,'coordinator_request_receipt');assert.equal(inspected.receipt.node_id,other.id);
  assert.equal(inspected.receipt.state,'completed');assert.equal(inspected.coordinator_attempt_state,'completed');
  assert.deepEqual(inspected.request_context,writeJob.plan.goal.request_context);
  assert.equal(inspected.execution_requested,false);assert.equal(inspected.automatically_retried,false);assert.equal(inspected.reconciled,false);
  assert(!('success' in inspected.receipt));assert(!('output' in inspected.receipt));assert(!('params' in inspected.receipt));
  assert.equal((await response(queryUrl,queryBody,'https://untrusted.example')).status,403);
  assert.equal((await response(queryUrl,{...queryBody,command:{...query,retry:true}})).status,422);
  assert.equal((await cli('eefn',other.config,['requests','receipt',query.id,'--grant-id',query.grant_id],false)).success,false);
  await bad(['requests','receipt',query.id,'--grant-id',randomUUID()]);
  assert.deepEqual((await coordinator(['requests','receipt',query.id,'--grant-id',query.grant_id])).receipt,inspected.receipt);
  assert.deepEqual(await readFile(other.config+'.grant-receipts.sqlite3'),executorReceiptBefore,'inspection cannot rewrite node receipts');
  assert.deepEqual((await coordinator(['requests','inspect',query.id])).plan,completed,'inspection cannot reconcile or rewrite the job');
  await writeFile(effectFile,'external owner marker');
  const duplicate=await json(executeUrl,executeRequest);assert.equal(duplicate.result.reused,true);
  const ownerDuplicate=await coordinator(['requests','execute',writeJob.command.id,'--revision','3','--approval-digest',writeJob.command.approval_sha256,'--operation-id',writeJob.command.operation_id]);
  assert.equal(ownerDuplicate.reused,true);assert.equal(await readFile(effectFile,'utf8'),'external owner marker');
  await bad(['requests','execute',writeJob.command.id,'--revision','3','--approval-digest',writeJob.command.approval_sha256]);
  await bad(['jobs','resume',writeJob.command.id]);
  assert.deepEqual((await coordinator(['requests','inspect',writeJob.command.id])).plan,completed,'duplicate execution cannot rewrite receipts');
  // Lose the coordinator while the real node has an accepted, still-pending HTTP operation.
  const uncertain=await prepared('http_request','http.request',{url:`http://127.0.0.1:${gateServer.address().port}/uncertain`,method:'GET',timeout_seconds:20},15000);
  const start=await node(['requests','execute',uncertain.command.id,'--revision','3','--approval-digest',uncertain.command.approval_sha256,'--operation-id',uncertain.command.operation_id]);
  assert.equal(start.success,true);
  await until(async()=>gateRequests===1&&(await node(['jobs','get',uncertain.command.id])).data.grant_attempts?.[0]?.state==='accepted','node HTTP effect and persisted eef acceptance');
  const accepted=(await coordinator(['requests','inspect',uncertain.command.id])).plan;
  const uncertainGrant=accepted.execution.attempts[0].grant.grant_id;
  const pendingInspection=(await node(['requests','receipt',uncertain.command.id,'--grant-id',uncertainGrant])).result;
  assert.equal(pendingInspection.receipt.state,'accepted');assert.equal(pendingInspection.coordinator_attempt_state,'accepted');
  assert.equal(gateRequests,1,'inspection during saturated workload must not execute anything');
  assert.deepEqual((await coordinator(['requests','inspect',uncertain.command.id])).plan,accepted);
  eefProcess.kill();await eefProcess.result;
  eefProcess=launch('eef',['--config',eefConfig,'--database',join(scratch,'eef.db'),'--no-brain','--no-ui'],{EEF_NODE_PSK:coordinatorSecret});
  await until(async()=>{const d=await coordinator(['diagnostics']);return d.initialized&&d.registered_node_count===2;},'reopen uncertain issuance without replay');
  const interrupted=(await coordinator(['requests','inspect',uncertain.command.id])).plan;
  assert.equal(interrupted.status,'interrupted');assert.equal(interrupted.execution.attempts[0].state,'unknown');
  assert.deepEqual(interrupted.execution.attempts[0].grant,accepted.execution.attempts[0].grant);assert.equal(interrupted.tasks[0].status,'interrupted');
  assert.equal((await node(['jobs','get',uncertain.command.id])).data.can_resume,false);
  const uncertaintyReuse=await json(executeUrl,{schema_version:1,expected_node_id:owner.id,command:uncertain.command});
  assert.equal(uncertaintyReuse.result.reused,true);assert.equal(uncertaintyReuse.result.status,'interrupted');assert.equal(gateRequests,1);
  await bad(['jobs','resume',uncertain.command.id]);await bad(['jobs','stop',uncertain.command.id]);
  await bad(['requests','execute',uncertain.command.id,'--revision','3','--approval-digest',uncertain.command.approval_sha256]);
  assert.equal((await node(['grants','receipt','--id',interrupted.execution.attempts[0].grant.grant_id])).receipt.state,'unknown');
  const recoveredInspection=(await node(['requests','receipt',uncertain.command.id,'--grant-id',uncertainGrant])).result;
  assert.equal(recoveredInspection.coordinator_attempt_state,'unknown');assert.equal(recoveredInspection.receipt.state,'unknown');
  assert.equal(recoveredInspection.reconciled,false);assert.equal(recoveredInspection.execution_requested,false);
  const droppedResult=(await node(['requests','result',uncertain.command.id,'--grant-id',uncertainGrant])).result.result;
  assert.equal(droppedResult.report.state,'unknown');assert.equal(droppedResult.report.data,null);assert.equal(droppedResult.report.success,false);
  assert.equal(droppedResult.report.error_code,'grant_runtime_dropped_effects_unknown');
  await bad(['requests','recover-result',uncertain.command.id,'--revision',String(interrupted.revision),'--grant-id',uncertainGrant,'--operation-id',randomUUID()]);
  assert.deepEqual((await coordinator(['requests','inspect',uncertain.command.id])).plan,interrupted,'evidence must not resolve uncertainty or authorize a new attempt');
  const abandonCommand={id:uncertain.command.id,expected_revision:interrupted.revision,grant_id:uncertainGrant,
    operation_id:randomUUID(),acknowledge_effects_may_continue:true};
  const abandonBody={schema_version:1,expected_node_id:owner.id,command:abandonCommand};
  const abandonUrl=owner.api+'/api/commands/requests/abandon';
  assert.equal((await response(abandonUrl,abandonBody,'https://untrusted.example')).status,403);
  assert.equal((await response(abandonUrl,{...abandonBody,command:{...abandonCommand,retry:true}})).status,422);
  assert.equal((await response(abandonUrl,{...abandonBody,command:{...abandonCommand,acknowledge_effects_may_continue:false}})).status,400);
  assert.equal((await json(other.api+'/api/commands/requests/abandon',{...abandonBody,expected_node_id:other.id})).success,false);
  assert.equal((await json(abandonUrl,{...abandonBody,command:{...abandonCommand,expected_revision:interrupted.revision-1}})).success,false);
  const abandonArgs=['requests','abandon',uncertain.command.id,'--revision',String(interrupted.revision),'--grant-id',uncertainGrant,
    '--acknowledge-effects-may-continue','--operation-id',abandonCommand.operation_id];
  const abandonedResult=(await node(abandonArgs)).result;
  assert.equal(abandonedResult.status,'abandoned');assert.equal(abandonedResult.tracking_abandoned,true);
  assert.equal(abandonedResult.remote_stop_confirmed,false);assert.equal(abandonedResult.remote_effects_unknown,true);
  assert.equal(abandonedResult.execution_requested,false);assert.equal(abandonedResult.automatically_retried,false);
  assert.equal(abandonedResult.abandonment.actor,'origin_node');assert.deepEqual(abandonedResult.abandonment.command,abandonCommand);
  const abandoned=(await coordinator(['requests','inspect',uncertain.command.id])).plan;
  assert.equal(abandoned.status,'abandoned');assert.equal(abandoned.revision,interrupted.revision+1);
  assert.deepEqual(abandoned.execution.attempts,interrupted.execution.attempts);assert.deepEqual(abandoned.tasks,interrupted.tasks);
  assert.deepEqual(abandoned.goal,interrupted.goal);assert.equal(gateRequests,1);
  assert.equal((await node(abandonArgs)).result.reused,true);
  assert.deepEqual((await coordinator(['requests','inspect',uncertain.command.id])).plan,abandoned,'receipt reuse cannot rewrite or revive tracking');
  const abandonedView=(await node(['jobs','get',uncertain.command.id])).data;
  assert.equal(abandonedView.can_resume,false);assert.equal(abandonedView.can_abandon_tracking,false);
  assert.equal(abandonedView.tracking_abandoned,true);assert.equal(abandonedView.remote_effects_unknown,true);
  await bad(['jobs','resume',uncertain.command.id]);await bad(['jobs','stop',uncertain.command.id]);
  const abandonedExecutionReuse=await json(executeUrl,{schema_version:1,expected_node_id:owner.id,command:uncertain.command});
  assert.equal(abandonedExecutionReuse.result.reused,true);assert.equal(abandonedExecutionReuse.result.status,'abandoned');
  assert.equal((await node(['requests','receipt',uncertain.command.id,'--grant-id',uncertainGrant])).result.coordinator_attempt_state,'unknown');
  await cli('eef',eefConfig,abandonArgs,false);
  await bad([...abandonArgs.slice(0,-2),'--operation-id',randomUUID()]);
  runtime=(await coordinator(['diagnostics'])).runtime_id;await coordinator(['restart']);
  await until(async()=>{const d=await coordinator(['diagnostics']);return d.runtime_id!==runtime&&d.registered_node_count===2;},'abandoned tracking reopen');
  assert.deepEqual((await coordinator(['requests','inspect',uncertain.command.id])).plan,abandoned);
  assert.equal((await node(abandonArgs)).result.reused,true);assert.equal(gateRequests,1);
  // Removal is a separate explicit owner action, not automatic cleanup or journal erasure.
  await node(['jobs','remove',uncertain.command.id]);
  assert.equal((await node(['grants','receipt','--id',uncertainGrant])).receipt.state,'unknown','consumed uncertain node receipt must survive coordinator history removal');
  await bad(abandonArgs);
  // The coordinator owner can separately abandon known uncertainty after a bounded node deadline.
  const ownerUnknown=await prepared('http_request','http.request',{url:`http://127.0.0.1:${gateServer.address().port}/owner-uncertain`,method:'GET',timeout_seconds:20},1500);
  await node(['requests','execute',ownerUnknown.command.id,'--revision','3','--approval-digest',ownerUnknown.command.approval_sha256,'--operation-id',ownerUnknown.command.operation_id]);
  await until(async()=>gateRequests===2&&(await node(['jobs','get',ownerUnknown.command.id])).data.status==='interrupted','bounded node deadline with uncertain effects');
  const ownerInterrupted=(await coordinator(['requests','inspect',ownerUnknown.command.id])).plan;
  assert.equal(ownerInterrupted.execution.attempts[0].report.state,'unknown');
  const ownerDecisionOperation=randomUUID();
  const ownerDecisionArgs=['requests','abandon',ownerInterrupted.plan_id,'--revision',String(ownerInterrupted.revision),
    '--grant-id',ownerInterrupted.execution.attempts[0].grant.grant_id,'--acknowledge-effects-may-continue','--operation-id',ownerDecisionOperation];
  const ownerDecision=await coordinator(ownerDecisionArgs);
  assert.equal(ownerDecision.abandonment.actor,'coordinator_owner');assert.equal(ownerDecision.remote_effects_unknown,true);
  assert.equal(ownerDecision.remote_stop_confirmed,false);assert.equal(ownerDecision.execution_requested,false);
  assert.equal((await coordinator(ownerDecisionArgs)).reused,true);
  assert.equal((await node(['jobs','get',ownerInterrupted.plan_id])).data.status,'abandoned');
  await bad(ownerDecisionArgs);
  assert.equal((await node(['requests','receipt',ownerInterrupted.plan_id,'--grant-id',ownerInterrupted.execution.attempts[0].grant.grant_id])).result.receipt.state,'unknown');
  assert.deepEqual((await coordinator(['requests','inspect',ownerInterrupted.plan_id])).plan.execution.attempts,ownerInterrupted.execution.attempts);
  for(const res of gatedResponses)res.end('late data is not completion authority');
  assert.equal(gateRequests,2);assert.equal(await readFile(effectFile,'utf8'),'external owner marker');
  assert.deepEqual((await coordinator(['requests','inspect',writeJob.command.id])).plan,completed,'completed grants must survive eef restart unchanged');
  await writeFile(join(scratch,'results.json'),JSON.stringify({passed:true,two_logical_nodes:true,pinned_tls13:true,api_only:true,
    model_free:true,origin_owned:true,immutable_original:true,clarification_answers:true,proposal_history:true,
    receipt_deduplication:true,revision_checks:true,restart_persistence:true,no_automatic_replay:true,
    physical_two_pc:false,explicit_concrete_planning:true,compiled_without_dispatch:true,immutable_plan_digest:true,
    bounded_owner_approval:true,approved_without_grant_or_dispatch:true,approval_restart_and_cancellation:true,
    execution_grants:true,durable_issuance_and_ack:true,origin_execution:true,separate_origin_and_executor:true,uncertain_restart_no_replay:true,
    authenticated_remote_receipt_inspection:true,reserved_receipt_controls:true,receipt_inspection_without_job_changes_or_replay:true,
    explicit_tracking_abandonment:true,abandonment_without_remote_stop_or_retry:true,abandonment_reopen_and_receipt_reuse:true,
    owner_and_origin_abandonment:true,deadline_unknown_not_success:true},null,2));
  console.log('Durable request validation passed: '+scratch);
} finally {
  for(const res of gatedResponses)res.destroy();gateServer.closeAllConnections();await new Promise(r=>gateServer.close(r));
  for(const child of children)if(child.exitCode===null)child.kill();
  await Promise.allSettled(children.map(c=>c.result));
}
