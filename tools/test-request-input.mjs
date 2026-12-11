// Public-command input workflow acceptance; isolated data, fake inference,
import {readLoopbackCoordinatorTemplate} from './local-test-network.mjs';
import {verifySavedInputCommands} from './saved-input-command-checks.mjs';
import {verifyMicrophoneCommands} from './microphone-command-checks.mjs';
import {verifyCameraSourceCommands} from './camera-source-command-checks.mjs';
import {verifyCameraSetupCommands} from './camera-setup-command-checks.mjs';
import {verifyCameraAuthoringCommands} from './camera-authoring-command-checks.mjs';
import {verifyRemoteCameraCommands} from './remote-camera-command-checks.mjs';
import {verifyCameraLifecycleCommands} from './camera-lifecycle-command-checks.mjs';
import {verifyVisionLifecycleCommands} from './vision-lifecycle-command-checks.mjs';
import {verifyOwnedVisionCommands} from './vision-owned-model-command-checks.mjs';
// Explicit owner TLS pairing. Input stays review-only; a separate camera fixture
// explicitly approves bounded work. No UI controller or raw workload RPC.
import assert from 'node:assert/strict';
import {mkdtemp,readFile,writeFile,access} from 'node:fs/promises';
import {resolve,join} from 'node:path';
import {spawn} from 'node:child_process';
import {createServer} from 'node:http';
import {randomUUID,randomBytes} from 'node:crypto';
const root=resolve(import.meta.dirname,'..'),scratch=await mkdtemp(join(root,'.validation/request-input-'));
const bin=resolve(process.env.EEF_TEST_BINARY_DIR||join(root,'target/debug'));
assert(process.env.EEF_TEST_PYTHON&&resolve(process.env.EEF_TEST_PYTHON)===process.env.EEF_TEST_PYTHON,
 'Set EEF_TEST_PYTHON to the pinned Python executable before running this fixture');
await access(process.env.EEF_TEST_PYTHON);
await access(join(bin,'examples/model_startup_fixture.exe'));
const configPath=join(scratch,'node.json'),eefConfig=join(scratch,'eef.yaml'),marker=configPath+'.api.json';
const children=[],calls=[],proxyCalls=[],gates=new Set();let node='',mode='valid',proxyMode='drop',inferenceObserver=null;
const env={...process.env,EEF_NODE_PSK:'',APPDATA:join(scratch,'appdata'),EEF_DISCOVERY_DIR:join(scratch,'discovery'),EEF_MODEL_STARTUP_FIXTURE:'1',
 PATH:join(root,'.tooling/llvm-mingw-20260616-ucrt-x86_64/bin')+';'+process.env.PATH};
function launch(name,args,extra={}) {
 const child=spawn(join(bin,name+'.exe'),args,{cwd:root,windowsHide:true,env:{...env,...extra},stdio:['ignore','pipe','pipe']});
 let out='',err='';child.stdout.on('data',b=>out=(out+b).slice(-1048576));child.stderr.on('data',b=>err=(err+b).slice(-1048576));
 child.logs=()=>({role:child.diagnosticRole,out,err,exit_code:child.exitCode});
 child.result=new Promise((r,j)=>{child.on('error',j);child.on('close',code=>r({code,out,err}));});children.push(child);return child;
}
async function cli(name,path,args,success=true,jsonOutput=true) {
 const child=launch(name,['--config',path,...(jsonOutput?['--json']:[]),...args]),timer=setTimeout(()=>child.kill(),60000);
 try {const r=await child.result;
  if(r.code!==(success?0:1))await writeFile(join(scratch,'unexpected-cli.json'),JSON.stringify({command:args,expected_exit:success?0:1,...r,
   fixture_mode:mode,inference_calls:calls.length,runtime_logs:children.filter(c=>c.diagnosticRole).map(c=>c.logs())},null,2));
  assert.equal(r.code,success?0:1,r.out+r.err);return jsonOutput?JSON.parse(r.out):r.out;}finally{clearTimeout(timer);}
}
const nodeCli=(args,success=true)=>cli('eefn',configPath,args,success);
async function json(url,body,method) {
 const r=await fetch(url,{method:method||(body?'POST':'GET'),headers:{'Content-Type':'application/json'},body:body?JSON.stringify(body):undefined,signal:AbortSignal.timeout(45000)});
 const v=await r.json();assert(r.ok,JSON.stringify(v));return v;
}
async function until(fn,label) {const end=Date.now()+45000;while(Date.now()<end){try{if(await fn())return;}catch{}await new Promise(r=>setTimeout(r,100));}throw Error('Timeout: '+label);}
async function listen(server) {await new Promise(r=>server.listen(0,'127.0.0.1',r));return server.address().port;}
async function port() {const s=createServer();const p=await listen(s);await new Promise(r=>s.close(r));return p;}
const proposal=()=>({schema_version:1,intent:'information',goal:'Inspect node status',context_hints:[],constraints:[],suggested_capabilities:['system.info'],complexity:'simple',workload:'one_shot',needs_clarification:false,clarification:null});
const method=()=>({schema_version:1,method:{schema_version:1,template:'system_info',params:{},constraints:{}},clarification:null});
const fake=createServer(async(req,res)=>{
 res.setHeader('Content-Type','application/json');
 if(req.url==='/api/tags')return res.end(JSON.stringify({models:[{name:'fixture'}]}));
 if(req.url==='/api/show')return res.end(JSON.stringify({capabilities:['completion']}));
 if(req.url!=='/api/chat'){res.writeHead(404);return res.end('{}');}
 let bytes='';for await(const b of req){bytes+=b;assert(bytes.length<=65536);}
 const body=JSON.parse(bytes);calls.push(body);
 const preparing=body.messages[0].content.startsWith('Propose one method');
 if(inferenceObserver)await inferenceObserver(preparing);
 if(!preparing){
  assert.deepEqual(Object.keys(body.format),['anyOf']);assert.equal(body.format.anyOf.length,2);
  for(const branch of body.format.anyOf){
   assert.equal(branch.type,'object');assert.equal(branch.additionalProperties,false);
   assert.equal(branch.required.length,10);assert.deepEqual(branch.properties.schema_version.enum,[1]);
   assert(!Object.keys(branch.properties).includes('permissions'));
  }
  assert.deepEqual(body.format.anyOf[0].properties.needs_clarification.enum,[false]);
  assert.equal(body.format.anyOf[0].properties.clarification.type,'null');
  assert(!body.format.anyOf[0].properties.intent.enum.includes('unknown'));
  assert(!body.format.anyOf[0].properties.workload.enum.includes('unknown'));
  assert.deepEqual(body.format.anyOf[1].properties.needs_clarification.enum,[true]);
  assert.equal(body.format.anyOf[1].properties.clarification.type,'string');
  if(mode==='reject-schema'){res.writeHead(400);return res.end(JSON.stringify({error:'fixture refuses structured output'}));}
 }else {
  assert.deepEqual(Object.keys(body.format),['anyOf']);assert.equal(body.format.anyOf.length,2);
  for(const branch of body.format.anyOf){
   assert.equal(branch.additionalProperties,false);assert.deepEqual(branch.required,['schema_version','method','clarification']);
   assert.deepEqual(Object.keys(branch.properties).sort(),['clarification','method','schema_version']);
  }
  assert.equal(body.format.anyOf[0].properties.method.properties.template.enum.includes('system_info'),true);
  assert.equal(body.format.anyOf[0].properties.clarification.type,'null');
  assert.equal(body.format.anyOf[1].properties.method.type,'null');
  assert.equal(body.format.anyOf[1].properties.clarification.type,'string');
 }
 if(preparing&&mode==='gate-method'){res.write(' ');gates.add(res);res.on('close',()=>gates.delete(res));return;}
 if(!preparing&&mode==='gate-resolution'){res.write(' ');gates.add(res);res.on('close',()=>gates.delete(res));return;}
 const value=preparing?method():proposal();
 if(preparing&&mode==='question')Object.assign(value,{method:null,clarification:'Which concrete node should be inspected?'});
 if(preparing&&mode==='invalid-method')value.method.constraints.node_id='invented';
 if(!preparing&&mode==='clarify')Object.assign(value,{needs_clarification:true,clarification:'Which room do you mean?'});
 if(!preparing&&mode==='continuous')value.workload='continuous';
 if(!preparing&&mode==='resolve-question')Object.assign(value,{needs_clarification:true,clarification:'Which room did you mean after your answer?'});
 if(!preparing&&mode==='invalid-resolution')value.permissions=['everything'];
 if((preparing&&mode==='reasoning-method')||(!preparing&&mode==='reasoning-resolution'))
  return res.end(JSON.stringify({message:{content:'',thinking:'PRIVATE_REASONING_TRACE'},done:true,done_reason:'length'}));
 res.end(JSON.stringify({message:{content:JSON.stringify(value)},done:true,done_reason:'stop'}));
});
const proxy=createServer(async(req,res)=>{
 proxyCalls.push({url:req.url,mode:proxyMode});
 if((proxyMode.startsWith('camera-')||proxyMode.startsWith('vision-'))&&req.url==='/api/diagnostics'){
  const response=await fetch(node+req.url);res.writeHead(response.status,{'Content-Type':'application/json'});return res.end(await response.text());
 }
 if(proxyMode==='camera-old'){res.writeHead(404);return res.end('{}');}
 if(proxyMode==='vision-old'){res.writeHead(404);return res.end('{}');}
 if(proxyMode==='camera-setup-old'){res.writeHead(404);return res.end('{}');}
 if(proxyMode==='old'){res.writeHead(404);return res.end('{}');}
 try {
  let body='';for await(const b of req)body+=b;
  const response=await fetch(node+req.url,{method:'POST',headers:{'Content-Type':'application/json'},body});const value=await response.json();
  if(proxyMode.startsWith('camera-setup-')) {
   if(JSON.parse(body).command.operation==='show') {res.setHeader('Content-Type','application/json');return res.end(JSON.stringify(value));}
   if(proxyMode==='camera-setup-forge') {value.request_sha256='f'.repeat(64);res.setHeader('Content-Type','application/json');return res.end(JSON.stringify(value));}
  }
  if(proxyMode==='camera-forge'){value.source_kind='microphone_energy';res.setHeader('Content-Type','application/json');return res.end(JSON.stringify(value));}
  if(proxyMode==='vision-forge'){value.source_kind='camera_motion';res.setHeader('Content-Type','application/json');return res.end(JSON.stringify(value));}
  if(proxyMode==='microphone-forge'){value.command.input.title='Forged microphone title';res.setHeader('Content-Type','application/json');return res.end(JSON.stringify(value));}
  if(proxyMode==='camera-authoring-forge'){value.command.input.title='Forged camera title';res.setHeader('Content-Type','application/json');return res.end(JSON.stringify(value));}
  if(proxyMode==='corrupt'){value.result.request_context.origin_node='forged';res.setHeader('Content-Type','application/json');return res.end(JSON.stringify(value));}
  if(proxyMode==='lineage'){value.opening.result.draft.proposals[0].proposal.goal='Different schema-valid source goal';res.setHeader('Content-Type','application/json');return res.end(JSON.stringify(value));}
  if(proxyMode==='answer-lineage'){value.source.result.draft.proposals[0].proposal.goal='Different source question goal';res.setHeader('Content-Type','application/json');return res.end(JSON.stringify(value));}
  if(proxyMode==='hide-uncertainty'){value.outcome_unknown=false;res.setHeader('Content-Type','application/json');return res.end(JSON.stringify(value));}
  res.destroy();
 }catch{res.destroy();}
});
let evidence={};
try {
 const [modelPort,proxyPort,webPort,gatewayPort,apiPort]=await Promise.all([listen(fake),listen(proxy),port(),port(),port()]);
 const eef=`http://127.0.0.1:${webPort}`,id='input-fixture-node',secret=randomBytes(24).toString('hex');
 const config=JSON.parse(await readFile(join(root,'config/node.example.json'),'utf8'));
 Object.assign(config,{node_id:id,name:'Input fixture',auto_local:false,local_pairing:false,psk:secret,endpoints:[`127.0.0.1:${gatewayPort}`],heartbeat_seconds:1,
  update:{policy:'off'},dashboard:{enabled:true,ui_enabled:false,host:'127.0.0.1',port:apiPort},metadata:{area:['Home','Office'],
   resources:[{id:'mic',capability:'audio.capture',parameters:{device:'PRIVATE_MIC_DEVICE'}},
    {id:'camera',capability:'camera.capture',parameters:{device:'rtsp://owner:PRIVATE_CAMERA_PASSWORD@camera.invalid:554/live'}}]},
  models:{provider:'ollama',ollama:{base_url:`http://127.0.0.1:${modelPort}`,selected:[{model_id:'fixture',modality:'text',selection:{roles:['request_interpreter']}}]},llamacpp:{slots:[]}}});
 assert.equal(config.input_workflow.prepare_on_input,true);await writeFile(configPath,JSON.stringify(config));
 const before=await readFile(configPath,'utf8'),absentId=randomUUID();
 const absent=await nodeCli(['requests','input','--text','Not running','--operation-id',absentId],false);
 assert.equal(absent.error_code,'node_not_running');assert.equal(absent.request_id,absentId);assert.equal(await readFile(configPath,'utf8'),before);assert.equal(calls.length,0);
 const absentMicrophoneId=randomUUID(),absentMicrophone=await nodeCli(['requests','submit-microphone','--operation-id',absentMicrophoneId],false);
 assert.equal(absentMicrophone.error_code,'microphone_authoring_not_sent');assert.equal(absentMicrophone.outcome_unknown,false);
 assert.equal(absentMicrophone.command.operation_id,absentMicrophoneId);assert.equal(await readFile(configPath,'utf8'),before);assert.equal(calls.length,0);
 const absentResponse=randomUUID(),absentJob=randomUUID().replaceAll('-','');
 const stoppedResponse=await nodeCli(['requests','respond',absentJob,'--revision','1','--text','Keep this answer','--operation-id',absentResponse],false);
 assert.equal(stoppedResponse.error_code,'node_not_running');assert.equal(stoppedResponse.command.operation_id,absentResponse);assert.equal(await readFile(configPath,'utf8'),before);assert.equal(calls.length,0);
 const offline=await nodeCli(['requests','workflow','show']);assert.equal(offline.saved_policy.prepare_on_input,true);assert.equal(offline.applied_policy,null);
 const yaml=(await readLoopbackCoordinatorTemplate()).replace('port: 51334',`port: ${webPort}`).replace('port: 51335',`port: ${gatewayPort}`).replace('policy: prompt','policy: off');
 await writeFile(eefConfig,yaml);
 launch('eef',['--config',eefConfig,'--database',join(scratch,'eef.db'),'--no-brain','--no-ui'],{EEF_NODE_PSK:secret}).diagnosticRole='coordinator';
 launch('eefn',['--config',configPath,'--no-ui']).diagnosticRole='node';
 const ready=async()=>{node='http://'+JSON.parse(await readFile(marker,'utf8')).address;return(await json(node+'/api/status')).connection.state==='connected'&&(await json(eef+'/api/diagnostics')).registered_node_count===1;};
 await until(ready,'initial registration');
 const invitation=(await cli('eef',eefConfig,['nodes','trust','--node',id,'--owned']), await cli('eef',eefConfig,['credentials','provision','--node',id,'--address',`127.0.0.1:${gatewayPort}`]));
 const privateFile=join(scratch,'PRIVATE-pair.json');await writeFile(privateFile,JSON.stringify(invitation));
 await cli('eef',eefConfig,['credentials','legacy','--allow','false']);
 const runtime=(await json(eef+'/api/diagnostics')).runtime_id;await cli('eef',eefConfig,['restart']);
 await until(async()=>(await json(eef+'/api/diagnostics')).runtime_id!==runtime,'eef private TLS runtime');
 await nodeCli(['connection','pair','--code-file',privateFile]);
 await until(async()=>await ready()&&(await json(node+'/api/status')).execution_grants.available,'pinned node runtime');
 for(const base of [node,eef])assert.equal((await fetch(base+'/')).status,404);
 const savedInput=await verifySavedInputCommands({nodeCli,nodeText:(args,success)=>cli('eefn',configPath,args,success,false),configPath,nodeId:id,nodeUrl:node,calls,setMode:value=>{mode=value;}});
 const microphone=await verifyMicrophoneCommands({nodeCli,nodeText:args=>cli('eefn',configPath,args,false,false),
  nodeId:id,nodeUrl:node,json,configPath,marker,proxyPort,setProxyMode:value=>{proxyMode=value;},proxyCalls,inferenceCalls:calls});
 const cameraAuthoring=await verifyCameraAuthoringCommands({nodeCli,nodeText:args=>cli('eefn',configPath,args,false,false),
  nodeId:id,nodeUrl:node,json,configPath,marker,proxyPort,setProxyMode:value=>{proxyMode=value;},proxyCalls,inferenceCalls:calls});
 const cameraSources=await verifyCameraSourceCommands({nodeCli,nodeText:(args,success)=>cli('eefn',configPath,args,success,false),
  coordinatorCli:args=>cli('eef',eefConfig,args),
  nodeId:id,nodeUrl:node,configPath,marker,proxyPort,setProxyMode:value=>{proxyMode=value;},proxyCalls,inferenceCalls:calls});
 const inputUrl=node+'/api/commands/requests/input';
 const body=(text,receipt=randomUUID())=>({schema_version:1,expected_node_id:id,request_id:receipt,text});
 const input=(text,receipt=randomUUID(),success=true,budget)=>nodeCli(['requests','input','--text',text,'--operation-id',receipt,
  ...(budget===undefined?[]:['--inference-timeout-seconds',String(budget)])],success);
 let rejectionCount=calls.length;mode='reject-schema';
 const rejectedReceipt=randomUUID(),rejectedFormat=await input('Backend refuses schema',rejectedReceipt,false);
 assert.equal(rejectedFormat.error_code,'input_interpretation_unconfirmed');assert.equal(rejectedFormat.creation_attempted,true);
 assert.equal(rejectedFormat.source_confirmed,true);assert.equal(calls.length,rejectionCount+1,'unsupported format cannot trigger unconstrained inference or a retry');
 assert.equal(rejectedFormat.outcome_unknown,true);assert.equal(rejectedFormat.preparation_command,null);
 const rejectedSource=(await nodeCli(['jobs','find','--operation-id',rejectedReceipt])).data;
 assert.equal(rejectedSource.total,1,'the raw request survives provider rejection');
 assert.equal(rejectedSource.jobs[0].interpretation_state,'claimed');assert.equal(rejectedSource.jobs[0].proposal_count,0);
 assert.equal((await input('Backend refuses schema',rejectedReceipt)).status,'historical_snapshot');assert.equal(calls.length,rejectionCount+1);
 mode='valid';
 const plan=async job=>{
  const report=await nodeCli(['requests','plan',job]);
  // Each inspection has a new transport receipt, not a persisted job mutation.
  const {operation_id:inspectionReceipt,...retained}=report.result;
  assert.match(inspectionReceipt,/^[0-9a-f-]{36}$/);return {...report,result:retained};
 };
 let count=calls.length;const text='  Inspect status\n',receipt=randomUUID();
 const inferenceStages=[];
 inferenceObserver=async preparing=>{
  const found=(await nodeCli(['jobs','find','--operation-id',receipt])).data;
  assert.equal(found.total,1,'durable identity must exist before any model stage');
  const retained=(await nodeCli(['jobs','get',found.jobs[0].id])).data;
  assert.equal(retained.interpretation_state,preparing?'promoted':'claimed');
  assert.equal(retained.revision,preparing?3:2);assert.equal(retained.task_count,0);
  assert.equal(retained.input_interpretation.input.original_text,text);
  assert.equal(retained.request_context.request_id,receipt);inferenceStages.push(preparing?'method':'interpretation');
 };
 const prepared=await input(text,receipt);inferenceObserver=null;
 assert.deepEqual(inferenceStages,['interpretation','method']);
 assert.equal(prepared.report_type,'node_input_workflow');assert.equal(prepared.status,'awaiting_approval');assert.equal(prepared.success,true);
 assert.equal(prepared.result.status,'awaiting_approval');assert.equal(prepared.result.revision,4);assert.equal(calls.length,count+2);
 assert.equal(prepared.raw_save.result.revision,1);assert.equal(prepared.interpretation.checkpoint.revision,3);
 assert.equal(prepared.raw_save.result.id,prepared.result.id);assert.equal(prepared.interpretation.checkpoint.id,prepared.result.id);
 assert.deepEqual(prepared.raw_save.result.request_context,prepared.result.request_context);
 assert.equal(prepared.result.draft.original_text,text);assert.deepEqual(prepared.result.request_context,prepared.opening.result.request_context);
 assert.equal(prepared.result.request_context.request_id,receipt);assert.equal(prepared.result.request_context.origin_node,id);
 assert.deepEqual(prepared.result.request_context.origin_area,['Home','Office']);assert.equal(prepared.preparation.command.operation_id,prepared.preparation_command.operation_id);
 assert.equal(prepared.preparation.checkpoint_saved,true);assert.equal(prepared.execution_authorized,false);assert.equal(prepared.dispatched,false);
 assert(prepared.result.tasks.every(t=>t.status==='pending'));assert.equal((await json(node+'/api/status')).last_workload,null);
 const saved=(await plan(prepared.result.id)).result;
 const reused=await input(text,receipt);assert.equal(reused.status,'historical_snapshot');assert.equal(calls.length,count+2);assert.equal(reused.preparation,null);
 assert.deepEqual((await plan(prepared.result.id)).result,saved);
 const conflict=await input('Changed text',receipt,false);assert.equal(conflict.error_code,'input_receipt_conflict');assert.equal(conflict.creation_attempted,false);
 assert.equal(calls.length,count+2);assert.deepEqual((await plan(prepared.result.id)).result,saved);
 const forged=body('Must reject');forged.request_context={origin_node:'forged'};
 assert.equal((await fetch(inputUrl,{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify(forged)})).status,422);
 assert.equal((await fetch(inputUrl,{method:'POST',headers:{'Content-Type':'application/json',Origin:'https://untrusted.example'},body:JSON.stringify(body('Reject origin'))})).status,403);
 assert.equal((await json(inputUrl,{...body('Reject target'),expected_node_id:'other'})).error_code,'invalid_input_request');assert.equal(calls.length,count+2);
 mode='clarify';count=calls.length;const clarification=await input('Inspect that room');assert.equal(clarification.status,'clarification_required');assert.equal(calls.length,count+1);assert.equal(clarification.preparation_command,null);
 mode='continuous';count=calls.length;const continuous=await input('Watch status continuously');assert.equal(continuous.status,'review_only');assert.equal(calls.length,count+1);assert.equal(continuous.preparation,null);
 mode='question';count=calls.length;const question=await json(node+'/api/chat',{message:'Inspect the concrete node I mean',request_id:randomUUID()});
 assert.equal(question.status,'clarification_required');assert.equal(calls.length,count+2);assert.equal(question.result.revision,4);
 assert(question.reply.includes('Which concrete node should be inspected?'));assert.equal(question.result.input,null);
 // Answers are explicit typed inputs with source revision/digest evidence. The
 // selected policy resolves/prepares them, never approves or starts a workload.
 const respond=(job,revision,text,operation=randomUUID(),success=true,budget)=>nodeCli(['requests','respond',job,'--revision',String(revision),'--text',text,'--operation-id',operation,
  ...(budget===undefined?[]:['--inference-timeout-seconds',String(budget)])],success);
 const newQuestion=async text=>{mode='clarify';return(await input(text)).result;};
 mode='reasoning-method';count=calls.length;const reasoningInputId=randomUUID();
 const reasoningInput=await input('Method reasoning is not an answer',reasoningInputId,false);
 assert.equal(reasoningInput.preparation.error_code,'interpretation_incomplete');assert.equal(reasoningInput.preparation.completion_reason,'reasoning_only_output_limit');
 assert.equal(reasoningInput.result.revision,3);assert.equal(calls.length,count+2);assert(!JSON.stringify(reasoningInput).includes('PRIVATE_REASONING_TRACE'));
 assert.equal((await input('Method reasoning is not an answer',reasoningInputId)).status,'historical_snapshot');assert.equal(calls.length,count+2);
 const reasoningSource=await newQuestion('Clarification reasoning is not an answer');mode='reasoning-resolution';count=calls.length;
 const reasoningAnswerId=randomUUID(),reasoningAnswer=await respond(reasoningSource.id,reasoningSource.revision,'This node',reasoningAnswerId,false);
 assert.equal(reasoningAnswer.resolution.error_code,'interpretation_incomplete');assert.equal(reasoningAnswer.resolution.completion_reason,'reasoning_only_output_limit');
 assert.equal(reasoningAnswer.answer_confirmed,true);assert.equal(reasoningAnswer.result.revision,4);assert.equal(calls.length,count+1);
 assert(!JSON.stringify(reasoningAnswer).includes('PRIVATE_REASONING_TRACE'));
 assert.equal((await respond(reasoningSource.id,reasoningSource.revision,'This node',reasoningAnswerId)).status,'historical_snapshot');assert.equal(calls.length,count+1);
 mode='gate-resolution';count=calls.length;const timedOpeningId=randomUUID();let timingStarted=Date.now();
 const timedOpening=await input('Explicit timing for initial interpretation',timedOpeningId,false,1);
 assert.equal(timedOpening.error_code,'input_interpretation_unconfirmed');assert.equal(timedOpening.source_confirmed,true);assert.equal(timedOpening.interpretation.error_code,'inference_unconfirmed');assert.equal(timedOpening.outcome_unknown,true);assert.equal(calls.length,count+1);assert(Date.now()-timingStarted<8000);
 const timedFound=(await nodeCli(['jobs','find','--operation-id',timedOpeningId])).data;assert.equal(timedFound.total,1);assert.equal(timedFound.jobs[0].interpretation_state,'claimed');assert.equal(timedFound.jobs[0].task_count,0);await until(()=>gates.size===0,'opening timeout drops provider wait');
 assert.equal((await input('Explicit timing for initial interpretation',timedOpeningId,true,120)).status,'historical_snapshot');assert.equal(calls.length,count+1);
 // A local reply cannot hide the nested unknown inference outcome. The CLI
 // retains its receipt and conservative uncertainty without replaying the call.
 const uncertaintyMarker=await readFile(marker,'utf8'),uncertaintyValue=JSON.parse(uncertaintyMarker),uncertaintyReceipt=randomUUID();
 uncertaintyValue.address=`127.0.0.1:${proxyPort}`;proxyMode='hide-uncertainty';await writeFile(marker,JSON.stringify(uncertaintyValue));
 count=calls.length;
 try {
  const hidden=await input('Do not hide unknown inference',uncertaintyReceipt,false,1);
  assert.equal(hidden.error_code,'local_input_reply_unconfirmed');assert.equal(hidden.outcome_unknown,true);
  assert.equal(hidden.request_id,uncertaintyReceipt);assert.equal(hidden.automatically_retried,false);assert.equal(calls.length,count+1);
 }finally{await writeFile(marker,uncertaintyMarker);}
 await until(()=>gates.size===0,'corrupted uncertainty drops provider wait');
 assert.equal((await input('Do not hide unknown inference',uncertaintyReceipt)).status,'historical_snapshot');assert.equal(calls.length,count+1);
 mode='gate-method';count=calls.length;const timedMethodId=randomUUID();
 const timedMethod=await input('Explicit timing for input preparation',timedMethodId,false,1);
 assert.equal(timedMethod.preparation.error_code,'preparation_timeout');assert.equal(calls.length,count+2);assert.equal(timedMethod.result.revision,3);
 await until(()=>gates.size===0,'input method timeout drops provider wait');
 assert.equal((await input('Explicit timing for input preparation',timedMethodId,true,120)).status,'historical_snapshot');assert.equal(calls.length,count+2);
 const standaloneMethod=await nodeCli(['requests','prepare',timedMethod.result.id,'--revision',String(timedMethod.result.revision),'--operation-id',randomUUID(),'--inference-timeout-seconds','1'],false);
 assert.equal(standaloneMethod.error_code,'preparation_timeout');assert.equal(calls.length,count+3);await until(()=>gates.size===0,'standalone method timeout');
 const timedResolveSource=await newQuestion('Explicit answer-resolution timing');mode='gate-resolution';count=calls.length;
 const timedResolveId=randomUUID(),timedResolve=await respond(timedResolveSource.id,timedResolveSource.revision,'This node',timedResolveId,false,1);
 assert.equal(timedResolve.resolution.error_code,'interpretation_timeout');assert.equal(timedResolve.answer_confirmed,true);assert.equal(calls.length,count+1);
 assert.equal(timedResolve.result.revision,4);await until(()=>gates.size===0,'answer resolution timeout');
 assert.equal((await respond(timedResolveSource.id,timedResolveSource.revision,'This node',timedResolveId,true,120)).status,'historical_snapshot');assert.equal(calls.length,count+1);
 const standaloneResolve=await nodeCli(['requests','resolve',timedResolveSource.id,'--revision',String(timedResolve.result.revision),'--operation-id',randomUUID(),'--inference-timeout-seconds','1'],false);
 assert.equal(standaloneResolve.error_code,'interpretation_timeout');assert.equal(calls.length,count+2);await until(()=>gates.size===0,'standalone resolution timeout');
 const timedAnswerMethodSource=await newQuestion('Explicit answer-method timing');mode='gate-method';count=calls.length;
 const timedAnswerMethod=await respond(timedAnswerMethodSource.id,timedAnswerMethodSource.revision,'This node',randomUUID(),false,1);
 assert.equal(timedAnswerMethod.preparation.error_code,'preparation_timeout');assert.equal(timedAnswerMethod.answer_confirmed,true);assert.equal(calls.length,count+2);
 assert.equal(timedAnswerMethod.result.revision,5);await until(()=>gates.size===0,'answer method timeout');
 const original=await newQuestion('  Inspect a node after my answer\n');mode='valid';count=calls.length;
 const responseId=randomUUID(),answerText='  This bedroom node\n',response=await respond(original.id,original.revision,answerText,responseId);
 assert.equal(response.report_type,'node_answer_workflow');assert.equal(response.status,'awaiting_approval');assert.equal(response.result.revision,6);assert.equal(calls.length,count+2);
 assert.equal(response.answer_confirmed,true);assert.equal(response.answer.result.draft.answers[0].source.revision,3);
 assert.equal(response.answer.result.draft.answers[0].text,answerText);assert.equal(response.result.draft.original_text,original.draft.original_text);
 assert.deepEqual(response.result.request_context,original.request_context);assert.equal(response.result.request_context.request_id,original.request_context.request_id);
 assert.equal(response.resolution_command.expected_revision,4);assert.equal(response.preparation_command.expected_revision,5);
 assert.notEqual(response.resolution_command.operation_id,response.preparation_command.operation_id);assert.notEqual(response.resolution_command.operation_id,responseId);
 assert.equal(response.result.tasks[0].status,'pending');assert.equal(response.execution_authorized,false);assert.equal(response.dispatched,false);
 const responseSnapshot=(await plan(original.id)).result;
 assert.equal((await respond(original.id,original.revision,answerText,responseId)).status,'historical_snapshot');assert.equal(calls.length,count+2);
 assert.equal((await respond(original.id,original.revision+1,answerText,responseId,false)).error_code,'answer_receipt_conflict');
 assert.equal((await respond(original.id,original.revision,'Changed answer',responseId,false)).error_code,'answer_receipt_conflict');
 assert.equal((await respond(original.id,original.revision,answerText,randomUUID(),false)).error_code,'answer_source_revision_changed');
 assert.equal(calls.length,count+2);assert.deepEqual((await plan(original.id)).result,responseSnapshot);
 const chatSource=await newQuestion('Answer through chat adapter');mode='valid';count=calls.length;
 const chatAnswer=await json(node+'/api/chat',{message:'This node',request_id:randomUUID(),response_to:{id:chatSource.id,expected_revision:chatSource.revision}});
 assert.equal(chatAnswer.status,'awaiting_approval');assert(chatAnswer.reply.includes('Prepared request'));assert.equal(calls.length,count+2);
 const respondUrl=node+'/api/commands/requests/respond',guarded={schema_version:1,expected_node_id:id,command:{id:original.id,expected_revision:original.revision,text:answerText,operation_id:responseId}};
 assert.equal((await fetch(respondUrl,{method:'POST',headers:{'Content-Type':'application/json',Origin:'https://untrusted.example'},body:JSON.stringify(guarded)})).status,403);
 assert.equal((await fetch(respondUrl,{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({...guarded,request_context:{origin_node:'forged'}})})).status,422);
 assert.equal((await json(respondUrl,{...guarded,expected_node_id:'other'})).error_code,'invalid_response_request');
 assert.equal((await fetch(node+'/api/chat',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({message:'Forged answer',response_to:{id:original.id,expected_revision:original.revision,origin_node:'forged'}})})).status,422);
 const stillQuestion=await newQuestion('Still ambiguous after answering');mode='resolve-question';count=calls.length;
 const unresolved=await respond(stillQuestion.id,stillQuestion.revision,'Unknown room');assert.equal(unresolved.status,'clarification_required');assert.equal(unresolved.result.revision,5);assert.equal(unresolved.preparation,null);assert.equal(calls.length,count+1);
 const methodQuestionSource=await newQuestion('Needs concrete input after resolution');mode='question';count=calls.length;
 const methodQuestion=await json(node+'/api/chat',{message:'This node I think',request_id:randomUUID(),response_to:{id:methodQuestionSource.id,expected_revision:methodQuestionSource.revision}});
 assert.equal(methodQuestion.status,'clarification_required');assert.equal(methodQuestion.result.revision,6);assert(methodQuestion.reply.includes('Which concrete node should be inspected?'));assert.equal(calls.length,count+2);
 mode='valid';const secondRound=await respond(methodQuestionSource.id,methodQuestion.result.revision,'This node explicitly');assert.equal(secondRound.status,'awaiting_approval');assert.equal(secondRound.result.revision,9);
 assert.equal(secondRound.result.draft.answers.length,2);assert.equal(secondRound.result.draft.answers[1].source.revision,6);assert.equal(calls.length,count+4);
 const badResolve=await newQuestion('Invalid resolution check');mode='invalid-resolution';count=calls.length;const badResolveId=randomUUID();
 const rejectedResolve=await respond(badResolve.id,badResolve.revision,'This node',badResolveId,false);
 assert.equal(rejectedResolve.error_code,'answer_resolution_not_confirmed');assert.equal(rejectedResolve.answer_confirmed,true);assert.equal(rejectedResolve.result.revision,4);assert.equal(rejectedResolve.preparation_command,null);assert.equal(calls.length,count+1);
 mode='valid';assert.equal((await respond(badResolve.id,badResolve.revision,'This node',badResolveId)).status,'historical_snapshot');assert.equal(calls.length,count+1);
 const badPrepare=await newQuestion('Invalid method after answer');mode='invalid-method';count=calls.length;const badPrepareId=randomUUID();
 const rejectedPrepare=await respond(badPrepare.id,badPrepare.revision,'This node',badPrepareId,false);
 assert.equal(rejectedPrepare.error_code,'answer_preparation_not_confirmed');assert.equal(rejectedPrepare.answer_confirmed,true);assert.equal(rejectedPrepare.result.revision,5);assert.equal(calls.length,count+2);
 mode='valid';assert.equal((await respond(badPrepare.id,badPrepare.revision,'This node',badPrepareId)).status,'historical_snapshot');assert.equal(calls.length,count+2);
 // Saving one optional policy field preserves the other and changes no live
 // behavior until a verified restart. Disabled resolution records an answer only.
 const answerPolicy=await nodeCli(['requests','workflow','set','--resolve-on-answer','false']);assert.equal(answerPolicy.applied_policy.resolve_on_answer,true);assert.equal(answerPolicy.saved_policy.prepare_on_input,true);
 const appliedSource=await newQuestion('Applied answer policy before restart');mode='valid';count=calls.length;
 assert.equal((await respond(appliedSource.id,appliedSource.revision,'This node')).status,'awaiting_approval');assert.equal(calls.length,count+2);
 await nodeCli(['restart','--wait-seconds','20']);await until(ready,'disabled answer policy applied');
 const disabledSource=await newQuestion('Record only answer');mode='valid';count=calls.length;const disabledId=randomUUID();
 const recordOnly=await respond(disabledSource.id,disabledSource.revision,'Keep exact answer',disabledId);assert.equal(recordOnly.status,'answer_recorded');assert.equal(recordOnly.result.revision,4);assert.equal(recordOnly.resolution_command,null);assert.equal(calls.length,count);
 await nodeCli(['requests','workflow','set','--resolve-on-answer','true','--prepare-on-input','false']);await nodeCli(['restart','--wait-seconds','20']);await until(ready,'resolve only policy applied');
 assert.equal((await respond(disabledSource.id,disabledSource.revision,'Keep exact answer',disabledId)).status,'historical_snapshot');assert.equal(calls.length,count);
 const resolveOnly=await newQuestion('Resolve without preparation');mode='valid';count=calls.length;
 const only=await respond(resolveOnly.id,resolveOnly.revision,'This node');assert.equal(only.status,'review_only');assert.equal(only.result.revision,5);assert.equal(only.preparation_command,null);assert.equal(calls.length,count+1);
 await nodeCli(['requests','workflow','set','--resolve-on-answer','true','--prepare-on-input','true']);await nodeCli(['restart','--wait-seconds','20']);await until(ready,'restore both input policies');
 // A concurrent explicit source edit while resolution runs invalidates its
 // checkpoint. Neither old candidate nor a retry overwrites the newer answer.
 const raceSource=await newQuestion('Race answer resolution');mode='gate-resolution';count=calls.length;const raceId=randomUUID();
 const racing=respond(raceSource.id,raceSource.revision,'First answer',raceId,false);await until(()=>gates.size===1,'gated resolution');
 assert.equal((await input('Must not queue input during answer',randomUUID(),false)).error_code,'input_workflow_busy');
 assert.equal((await respond(raceSource.id,raceSource.revision,'Must not queue another answer',randomUUID(),false)).error_code,'input_workflow_busy');assert.equal(calls.length,count+1);
 const concurrent=await nodeCli(['requests','answer',raceSource.id,'--revision',String(raceSource.revision+1),'--text','Concurrent explicit answer']);assert.equal(concurrent.result.revision,5);
 for(const gate of gates)gate.end(JSON.stringify({message:{content:JSON.stringify(proposal())},done:true,done_reason:'stop'}));
 const raceReport=await racing;assert.equal(raceReport.success,false);assert.equal(raceReport.answer_confirmed,true);assert.equal(raceReport.preparation,null);
 const afterRace=(await plan(raceSource.id)).result;assert.equal(afterRace.revision,5);assert.equal(afterRace.status,'review');assert.equal(afterRace.draft.answers.length,2);assert.equal(afterRace.input,null);
 mode='valid';assert.equal((await respond(raceSource.id,raceSource.revision,'First answer',raceId)).status,'historical_snapshot');assert.equal(calls.length,count+1);
 // A known coordinator rejection during checkpoint saving stays distinct from
 // a lost reply. Its diagnostic is not proof of no commit or permission to retry.
 const checkpointRaceSource=await newQuestion('Reject stale method checkpoint');mode='gate-method';count=calls.length;
 const checkpointRaceId=randomUUID(),checkpointPending=respond(checkpointRaceSource.id,checkpointRaceSource.revision,'This node',checkpointRaceId,false);
 await until(()=>gates.size===1,'gated checkpoint preparation');
 const changedProposalFile=join(scratch,'checkpoint-race-proposal.json');
 await writeFile(changedProposalFile,JSON.stringify({schema_version:1,original_text:checkpointRaceSource.draft.original_text,proposal:proposal()}));
 const changedProposal=await nodeCli(['requests','revise-proposal',checkpointRaceSource.id,'--revision',String(checkpointRaceSource.revision+2),'--file',changedProposalFile]);
 assert.equal(changedProposal.result.revision,6);
 for(const gate of gates)gate.end(JSON.stringify({message:{content:JSON.stringify(method())},done:true,done_reason:'stop'}));
 const checkpointRejected=await checkpointPending;
 assert.equal(checkpointRejected.error_code,'answer_preparation_not_confirmed');assert.equal(checkpointRejected.answer_confirmed,true);
 assert.equal(checkpointRejected.preparation.error_code,'preparation_rejected');
 assert.equal(checkpointRejected.preparation.coordinator_rejection,'Preparation source revision changed');
 assert.equal(checkpointRejected.preparation.saving_attempted,true);assert.equal(checkpointRejected.preparation.coordinator_acknowledged,false);
 assert.equal(checkpointRejected.preparation.outcome_unknown,true);assert.equal(checkpointRejected.outcome_unknown,true);
 assert.equal(checkpointRejected.execution_authorized,false);assert.equal(checkpointRejected.dispatched,false);assert.equal(checkpointRejected.automatically_retried,false);
 const afterCheckpointRace=(await plan(checkpointRaceSource.id)).result;
 assert.equal(afterCheckpointRace.revision,6);assert.equal(afterCheckpointRace.status,'review');assert.equal(afterCheckpointRace.input,null);
 mode='valid';assert.equal((await respond(checkpointRaceSource.id,checkpointRaceSource.revision,'This node',checkpointRaceId)).status,'historical_snapshot');
 assert.equal(calls.length,count+2);assert.deepEqual((await plan(checkpointRaceSource.id)).result,afterCheckpointRace);
 // Lost/corrupt replies preserve the entire response command. Reusing it only
 // reads durable history, including after interpreter withdrawal/restart below.
 let lostAnswerId,lostAnswerSource,lostAnswerRevision;for(const transport of ['drop','answer-lineage','old']) {
  const q=await newQuestion('Answer transport '+transport);mode='valid';proxyMode=transport;const responseReceipt=randomUUID();count=calls.length;
  const originalMarker=await readFile(marker,'utf8'),value=JSON.parse(originalMarker);value.address=`127.0.0.1:${proxyPort}`;await writeFile(marker,JSON.stringify(value));
  try {
   const lost=await respond(q.id,q.revision,'This node',responseReceipt,false);assert.equal(lost.command.operation_id,responseReceipt);assert.equal(lost.command.id,q.id);
   assert.equal(lost.error_code,transport==='old'?'unsupported_command':'local_answer_reply_unconfirmed');assert.equal(lost.outcome_unknown,transport!=='old');assert.equal(calls.length,count+(transport==='old'?0:2));
  }finally{await writeFile(marker,originalMarker);}
  if(transport!=='old'){assert.equal((await respond(q.id,q.revision,'This node',responseReceipt)).status,'historical_snapshot');assert.equal(calls.length,count+2);lostAnswerId=responseReceipt;lostAnswerSource=q.id;lostAnswerRevision=q.revision;}
 }
 const restartAnswerSource=await newQuestion('Restart during answer preparation');mode='gate-method';count=calls.length;const restartAnswerId=randomUUID(),restartPending=respond(restartAnswerSource.id,restartAnswerSource.revision,'This node',restartAnswerId,false);
 await until(()=>gates.size===1,'gated answer preparation');await nodeCli(['restart','--wait-seconds','20']);await until(ready,'answer workflow runtime replaced');
 const restartedAnswer=await restartPending;assert.equal(restartedAnswer.success,false);assert.equal(restartedAnswer.answer_confirmed,true);
 const restartObservation={error_code:restartedAnswer.error_code,status:restartedAnswer.status,answer_confirmed:restartedAnswer.answer_confirmed,
  resolution_code:restartedAnswer.resolution?.error_code,preparation_code:restartedAnswer.preparation?.error_code};
 assert.equal(restartedAnswer.outcome_unknown,true,'Restart must retain uncertainty: '+JSON.stringify(restartObservation));
 assert.equal(restartedAnswer.error_code,'runtime_changed','Retired answer workflow: '+JSON.stringify(restartObservation));
 for(const gate of gates)gate.destroy();mode='valid';
 const restartSnapshot=await respond(restartAnswerSource.id,restartAnswerSource.revision,'This node',restartAnswerId);assert.equal(restartSnapshot.status,'historical_snapshot');assert.equal(restartSnapshot.result.revision,5);assert.equal(calls.length,count+2);
 mode='invalid-method';count=calls.length;const invalidId=randomUUID(),invalid=await input('Reject invented authority',invalidId,false);
 assert.equal(invalid.error_code,'input_preparation_not_confirmed');assert.equal(invalid.source_confirmed,true);assert.equal(calls.length,count+2);assert(invalid.preparation_command.operation_id);
 const partial=(await plan(invalid.result.id)).result;assert.equal(partial.revision,3);assert.equal(partial.status,'review');assert.equal(partial.input,null);
 mode='valid';const partialRead=await input('Reject invented authority',invalidId);assert.equal(partialRead.status,'historical_snapshot');assert.equal(calls.length,count+2);
 assert.deepEqual((await plan(invalid.result.id)).result,partial);
 // Saved policy is not live policy until explicit verified restart.
 const policy=await nodeCli(['requests','workflow','set','--prepare-on-input','false']);assert.equal(policy.restart_required,true);assert.equal(policy.applied_policy.prepare_on_input,true);
 count=calls.length;assert.equal((await nodeCli(['--ask','Uses applied policy before restart'])).status,'awaiting_approval');assert.equal(calls.length,count+2);
 await nodeCli(['restart','--wait-seconds','20']);await until(ready,'apply review-only policy');
 const disabled=await nodeCli(['requests','workflow','show']);assert.equal(disabled.restart_required,false);assert.equal(disabled.applied_policy.prepare_on_input,false);
 count=calls.length;assert.equal((await input('Review only now')).status,'review_only');assert.equal(calls.length,count+1);
 await nodeCli(['requests','workflow','set','--prepare-on-input','true']);await nodeCli(['restart','--wait-seconds','20']);await until(ready,'restore preparation policy');
 // Capacity rejection is immediate. Runtime change cannot proceed to saving a
 // method or enqueue an implicit continuation after the open has committed.
 mode='gate-method';count=calls.length;const gatedId=randomUUID(),pending=input('Gated preparation',gatedId,false);
 await until(()=>gates.size===1,'gated method');
 const busy=await input('Do not queue this input',randomUUID(),false);assert.equal(busy.error_code,'input_workflow_busy');assert.equal(busy.creation_attempted,false);assert.equal(calls.length,count+2);
 const restart=await nodeCli(['restart','--wait-seconds','20']);assert.equal(restart.success,true);await until(ready,'runtime changed during method inference');
 const interrupted=await pending;
 const interruptedDiagnostic=JSON.stringify({error_code:interrupted.error_code,status:interrupted.status,source_confirmed:interrupted.source_confirmed,outcome_unknown:interrupted.outcome_unknown,creation_attempted:interrupted.creation_attempted,preparation_requested:!!interrupted.preparation_command,preparation_error_code:interrupted.preparation?.error_code});
 assert.equal(interrupted.success,false,interruptedDiagnostic);assert.equal(interrupted.source_confirmed,true,interruptedDiagnostic);assert.equal(interrupted.outcome_unknown,true,interruptedDiagnostic);
 assert(['runtime_changed','local_input_reply_unconfirmed'].includes(interrupted.error_code));
 for(const gate of gates)gate.destroy();mode='valid';
 const afterRestart=await input('Gated preparation',gatedId);assert.equal(afterRestart.status,'historical_snapshot');assert.equal(afterRestart.result.revision,3);assert.equal(calls.length,count+2);
 // Losing or corrupting a local HTTP reply does not request replay. Repeating
 // its explicit receipt after restart/role withdrawal only reads the history.
 let lostReceipt,lostText;for(const transport of ['drop','corrupt','lineage','old']) {
  proxyMode=transport;const originalMarker=await readFile(marker,'utf8'),value=JSON.parse(originalMarker);value.address=`127.0.0.1:${proxyPort}`;await writeFile(marker,JSON.stringify(value));
  const op=randomUUID();count=calls.length;
  try {
   const lost=await input('Transport '+transport,op,false);
   assert.equal(lost.request_id,op);assert.equal(lost.error_code,transport==='old'?'unsupported_command':'local_input_reply_unconfirmed');
   assert.equal(lost.outcome_unknown,transport!=='old');assert.equal(lost.automatically_retried,false);assert.equal(calls.length,count+(transport==='old'?0:2));
  }finally{await writeFile(marker,originalMarker);}
  if(transport!=='old') {
   lostReceipt=op;lostText='Transport '+transport;const found=(await nodeCli(['jobs','find','--operation-id',op])).data;assert.equal(found.total,1);assert.equal(found.jobs[0].status,'awaiting_approval');
   assert.equal((await input('Transport '+transport,op)).status,'historical_snapshot');assert.equal(calls.length,count+2);
  }
 }
 await nodeCli(['models','clear-interpreter']);await nodeCli(['restart','--wait-seconds','20']);await until(ready,'withdraw interpreter');
 await microphone.verifyRetained();
 await cameraAuthoring.verifyRetained();
 await savedInput.verifyRetained();
 count=calls.length;assert.equal((await input(text,receipt)).status,'historical_snapshot');assert.equal((await input(lostText,lostReceipt)).status,'historical_snapshot');
 const missingReceipt=randomUUID(),missing=await input('New input without role',missingReceipt,false);assert.equal(missing.error_code,'interpreter_unavailable');assert(missing.setup_hint.includes('request_interpreter'));assert.equal(calls.length,count);
 assert.equal(missing.source_confirmed,true);assert.equal(missing.outcome_unknown,false);assert.equal(missing.result.revision,1);
 assert.equal(missing.result.input.original_text,'New input without role');assert.equal(missing.interpretation.claim_attempted,false);
 const retainedMissing=await input('New input without role',missingReceipt);assert.equal(retainedMissing.status,'historical_snapshot');assert.equal(retainedMissing.result.proposal_count,0);
 assert.equal(retainedMissing.result.task_count,0);assert.equal(calls.length,count);
 console.log('Normal input raw-first validation passed');
 assert.equal((await respond(original.id,original.revision,answerText,responseId)).status,'historical_snapshot');assert.equal((await respond(lostAnswerSource,lostAnswerRevision,'This node',lostAnswerId)).status,'historical_snapshot');assert.equal(calls.length,count);
 assert.deepEqual((await plan(prepared.result.id)).result,saved);assert.equal((await json(node+'/api/status')).last_workload,null);
 const jobs=(await nodeCli(['jobs','list'])).data.jobs;assert(jobs.length>0);
 for(const job of jobs) {
  const retained=(await nodeCli(['jobs','get',job.id])).data;
  assert.equal(retained.review_only,true,'journal view confirms no execution record');
  assert.equal(retained.grant_attempts,undefined,'no execution record means no issued attempts');
  assert.equal(retained.completed_tasks,0);
 }
 // Receipts are scoped to an authenticated origin. A separately paired peer
 // may save its own input under the same UUID, but cannot inspect the original.
 const peerId='input-peer-node',peerPath=join(scratch,'peer.json'),peerPort=await port();
 const peerConfig={...config,node_id:peerId,name:'Input peer',dashboard:{...config.dashboard,port:peerPort},
  metadata:{...config.metadata,area:['Peer room']},
  models:{...config.models,ollama:{...config.models.ollama,selected:[]}}};
 await writeFile(peerPath,JSON.stringify(peerConfig));
 const peerInvitation=(await cli('eef',eefConfig,['nodes','trust','--node',peerId,'--owned']), await cli('eef',eefConfig,['credentials','provision','--node',peerId,'--address',`127.0.0.1:${gatewayPort}`]));
 const peerPrivate=join(scratch,'PRIVATE-peer.json');await writeFile(peerPrivate,JSON.stringify(peerInvitation));
 const previousEef=(await json(eef+'/api/diagnostics')).runtime_id;await cli('eef',eefConfig,['restart']);
 await until(async()=>(await json(eef+'/api/diagnostics')).runtime_id!==previousEef,'apply peer credential');
 launch('eefn',['--config',peerPath,'--no-ui']);
 await until(async()=>(await json(`http://127.0.0.1:${peerPort}/api/status`)).node_id===peerId,'peer local owner API');
 await cli('eefn',peerPath,['connection','pair','--code-file',peerPrivate]);
 await until(async()=>(await json(eef+'/api/diagnostics')).registered_node_count===2,'two separately authenticated logical nodes');
 await savedInput.verifyRetained(true);
 // The durable plan survives coordinator restart; its inspection reply carries
 // the current runtime identity, which must change and match diagnostics.
 const sourceAfterRestart=(await plan(prepared.result.id)).result;
 const {runtime_id:previousPlanRuntime,...savedPlan}=saved;
 const {runtime_id:currentPlanRuntime,...restoredPlan}=sourceAfterRestart;
 assert.notEqual(currentPlanRuntime,previousPlanRuntime);
 assert.equal(currentPlanRuntime,(await json(eef+'/api/diagnostics')).runtime_id);
 assert.deepEqual(restoredPlan,savedPlan);
 count=calls.length;
 const foreign=await cli('eefn',peerPath,['requests','input','--text',text,'--operation-id',receipt],false);
 assert.equal(foreign.error_code,'interpreter_unavailable');assert.equal(foreign.source_confirmed,true);assert.equal(foreign.outcome_unknown,false);
 assert.equal(foreign.inspection,null);assert.equal(foreign.opening,null);assert.equal(foreign.interpretation.claim_attempted,false);
 assert.equal(foreign.interpretation.model_inference_requested,false);assert.equal(foreign.raw_save.result.reused,false);
 assert.notEqual(foreign.result.id,prepared.result.id);assert.equal(foreign.result.input.original_text,text);
 assert.equal(foreign.result.request_context.request_id,receipt);assert.equal(foreign.result.request_context.origin_node,peerId);
 assert.deepEqual(foreign.result.request_context.origin_area,['Peer room']);
 const peerFound=(await cli('eefn',peerPath,['jobs','find','--operation-id',receipt])).data;
 assert.equal(peerFound.total,1);assert.equal(peerFound.jobs[0].id,foreign.result.id);
 const denied=await cli('eefn',peerPath,['jobs','get',prepared.result.id],false);
 assert.equal(denied.error_code,'job_rejected');assert.equal(denied.acknowledged,false);assert.equal(denied.outcome_unknown,false);
 assert.equal(denied.data,undefined);assert.equal(calls.length,count);
 const ownHistory=await cli('eefn',peerPath,['requests','input','--text',text,'--operation-id',receipt]);
 assert.equal(ownHistory.status,'historical_snapshot');assert.equal(ownHistory.result.id,foreign.result.id);
 assert.deepEqual((await plan(prepared.result.id)).result,sourceAfterRestart);assert.equal(calls.length,count);
 const foreignAnswer=await cli('eefn',peerPath,['requests','respond',original.id,'--revision',String(original.revision),'--text',answerText,'--operation-id',responseId],false);
 assert.equal(foreignAnswer.error_code,'answer_source_unconfirmed');assert.equal(foreignAnswer.source_confirmed,false);assert.equal(foreignAnswer.answer_attempted,false);assert.equal(foreignAnswer.result,null);
 assert.equal((await input(text,receipt)).status,'historical_snapshot');assert.equal(calls.length,count);
 assert.equal((await respond(original.id,original.revision,answerText,responseId)).status,'historical_snapshot');assert.equal(calls.length,count);
 const cameraSetup=await verifyCameraSetupCommands({nodeCli,nodeText:(args,success)=>cli('eefn',configPath,args,success,false),
  nodeId:id,nodeUrl:node,json,configPath,marker,proxyPort,setProxyMode:value=>{proxyMode=value;},proxyCalls,inferenceCalls:calls});
 const remoteCamera=await verifyRemoteCameraCommands({nodeCli,coordinatorCli:(args,success=true)=>cli('eef',eefConfig,args,success),
  coordinatorText:args=>cli('eef',eefConfig,args,true,false),nodeId:id,nodeUrl:node,json,configPath,inferenceCalls:calls});
 const cameraLifecycle=await verifyCameraLifecycleCommands({nodeCli,coordinatorCli:(args,success=true)=>cli('eef',eefConfig,args,success),
  nodeId:id,nodeUrl:node,coordinatorUrl:eef,json,until,root,scratch,configPath,inferenceCalls:calls});
 const visionLifecycle=await verifyVisionLifecycleCommands({nodeCli,coordinatorCli:(args,success=true)=>cli('eef',eefConfig,args,success),
  originText:args=>cli('eefn',configPath,args,true,false),coordinatorText:args=>cli('eef',eefConfig,args,true,false),
  nodeId:id,nodeUrl:node,coordinatorUrl:eef,json,until,root,scratch,configPath,inferenceCalls:calls});
 // The request origin contributes neither a local model nor camera authority.
 // Only the separately approved source node may capture and analyze these jobs.
 await nodeCli(['models','remove','--backend','ollama','--model','fixture-vision']);
 await nodeCli(['permissions','deny','camera']);await nodeCli(['listening','disable']);
 await nodeCli(['restart','--wait-seconds','20']);
 await until(async()=>{const status=await json(node+'/api/status');return status.connection.state==='connected'&&status.models.length===0;},
  'model-free input origin without camera permission');
 const remoteVisionLifecycle=await verifyVisionLifecycleCommands({
  nodeCli:(args,success=true)=>cli('eefn',peerPath,args,success),originCli:nodeCli,originNodeId:id,
  coordinatorCli:(args,success=true)=>cli('eef',eefConfig,args,success),nodeId:peerId,nodeUrl:`http://127.0.0.1:${peerPort}`,
  originText:args=>cli('eefn',configPath,args,true,false),coordinatorText:args=>cli('eef',eefConfig,args,true,false),
  coordinatorUrl:eef,json,until,root,scratch,configPath:peerPath,inferenceCalls:calls,
  fixturePython:JSON.parse(await readFile(configPath,'utf8')).python,configureSource:true,tracePrefix:'vision-remote-command'});
 const ownedVision=await verifyOwnedVisionCommands({sourceCli:(args,success=true)=>cli('eefn',peerPath,args,success),
  originCli:nodeCli,owner:(args,success=true)=>cli('eef',eefConfig,args,success),sourcePath:peerPath,sourceId:peerId,
  sourceUrl:`http://127.0.0.1:${peerPort}`,originId:id,coordinatorUrl:eef,json,until,root,scratch,bin});
 for(const original of jobs){
  const job=await json(eef+'/api/jobs/'+original.id);assert.equal(job.id,original.id);assert.equal(job.request_context.origin_node,id);
  assert.equal(job.review_only,true,'Camera grants cannot authorize existing input jobs');assert.equal(job.completed_tasks,0);
 }
 evidence={...microphone.evidence,...cameraAuthoring.evidence,...cameraSources,...cameraSetup,...remoteCamera,...cameraLifecycle,...visionLifecycle,...remoteVisionLifecycle,...ownedVision,passed:true,physical_two_pc:false,real_inference:false,pinned_tls:true,api_only:true,fresh_input_prepares_without_execution:true,
  clarification_consistent_generation_schema:true,method_generation_schema_guidance:true,explicit_timing_propagates_to_all_model_stages:true,
  changing_wait_on_retained_receipts_never_replays_inference:true,short_timing_preserves_partial_answer_and_source:true,
  normal_input_saved_before_any_inference:true,missing_model_retains_raw_input:true,failed_initial_inference_retains_raw_input:true,
  equal_receipts_on_distinct_authenticated_origins_are_isolated:true,
  reasoning_completion_failure_retains_source_and_answer:true,completion_diagnostics_do_not_echo_reasoning_or_replay:true,
  checkpoint_rejection_diagnosed_without_replay:true,
  immutable_input_context:true,read_only_receipt_reuse:true,partial_preparation_no_implicit_retry:true,current_question_returned:true,
  clarification_and_continuous_not_auto_prepared:true,saved_applied_policy_separate:true,runtime_change_cancels_workflow:true,
  concurrent_input_not_queued:true,lost_and_corrupt_replies_retained:true,full_preparation_source_lineage_checked:true,older_node_no_fallback:true,role_withdrawn_history_readable:true,
  separately_authenticated_origins_isolated:true,coordinator_restart_receipt_read_only:true,
  answer_source_revision_and_digest_retained:true,answer_triggered_resolution_and_preparation:true,
  response_to_chat_adapter:true,two_round_question_history_preserved:true,partial_response_no_implicit_continuation:true,
  answer_policy_saved_applied_separate:true,source_edit_during_resolution_rejected:true,answer_receipts_private_across_origins:true,
  lost_answer_reply_and_substituted_source_rejected:true,answer_workflow_never_approves_or_executes:true};
 await writeFile(join(scratch,'results.json'),JSON.stringify(evidence,null,2));console.log('Input workflow validation passed: '+scratch);
}finally {
 for(const gate of gates)gate.destroy();for(const child of children)if(child.exitCode===null)child.kill();await Promise.allSettled(children.map(c=>c.result));
 for(const server of [fake,proxy]){server.closeAllConnections();await new Promise(r=>server.close(r));}
}
