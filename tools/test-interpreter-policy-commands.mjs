// Normal application CLI/API policy smoke; no model, fixture hook or installer.
import assert from 'node:assert/strict';
import {mkdtemp,readFile,writeFile} from 'node:fs/promises';
import {join,resolve} from 'node:path';
import {spawn} from 'node:child_process';
import {createServer} from 'node:http';
import {randomBytes,randomUUID} from 'node:crypto';
import {readLoopbackCoordinatorTemplate,coordinatorTemplatePorts} from './local-test-network.mjs';
import {checkInterpreterPolicy,checkInterpreterPolicyUnavailable} from './interpreter-policy-checks.mjs';

assert.equal(process.platform,'win32','This application fixture requires Windows');
assert.equal(process.env.GITHUB_ACTIONS,'true','Hosted policy fixture only; no local application started');
const root=resolve(import.meta.dirname,'..'),bin=resolve(process.env.EEF_TEST_BINARY_DIR||join(root,'target/debug'));
const scratch=await mkdtemp(join(root,'.validation/interpreter-policy-commands-'));
const children=[],used=new Set(),calls=[];
const nodeFile=join(scratch,'node.json'),ownerFile=join(scratch,'eef.yaml');
const id='policy-fixture-'+randomUUID().replaceAll('-','');
const env={...process.env,APPDATA:join(scratch,'appdata'),LOCALAPPDATA:join(scratch,'localappdata'),
 EEF_NODE_PSK:'',EEF_DISCOVERY_DIR:join(scratch,'discovery'),
 HTTP_PROXY:'',HTTPS_PROXY:'',ALL_PROXY:'',http_proxy:'',https_proxy:'',all_proxy:'',
 NO_PROXY:'127.0.0.1,localhost,::1',no_proxy:'127.0.0.1,localhost,::1'};
let phase='startup',passed=false,inventory;
function launch(role,file,args,extra={}){
 const child=spawn(join(bin,role+'.exe'),['--config',file,...args],{cwd:root,env:{...env,...extra},windowsHide:true,stdio:['ignore','pipe','pipe']});
 let out='',err='';child.stdout.on('data',b=>out=(out+b).slice(-1048576));child.stderr.on('data',b=>err=(err+b).slice(-1048576));
 child.logs=()=>({out,err});child.result=new Promise((yes,no)=>{child.once('error',no);child.once('close',code=>yes({code,out,err}));});
 child.result.catch(()=>{});children.push(child);return child;
}
async function cli(role,file,args,success=true,plain=false){
 const child=launch(role,file,[...(plain?[]:['--json']),...args]),timer=setTimeout(()=>child.kill(),30000);
 try{const result=await child.result;assert.equal(result.code,success?0:1,'CLI status; private policy evidence retained');return plain?result:JSON.parse(result.out);}finally{clearTimeout(timer);}
}
const owner=(args,success=true,plain=false)=>cli('eef',ownerFile,args,success,plain);
const local=(args,success=true,plain=false)=>cli('eefn',nodeFile,args,success,plain);
async function until(read,label){const end=Date.now()+45000;while(Date.now()<end){try{if(await read())return;}catch{}await new Promise(r=>setTimeout(r,150));}throw Error('Timeout: '+label);}
async function listen(server){await new Promise((yes,no)=>{server.once('error',no);server.listen(0,'127.0.0.1',yes);});return server.address().port;}
async function port(){for(let attempt=0;attempt<32;attempt++){const server=createServer(),value=await listen(server);await new Promise(r=>server.close(r));if(!used.has(value)){used.add(value);return value;}}throw Error('No distinct fixture port');}
async function get(url){const response=await fetch(url,{signal:AbortSignal.timeout(5000)});assert(response.ok);return response.json();}
function step(next){phase=next;console.log('Model-free policy fixture: '+phase);}
try{
 inventory=createServer((request,response)=>{request.resume();calls.push(request.url);response.writeHead(503).end();});
 const inventoryPort=await listen(inventory),web=await port(),gateway=await port(),api=await port();
 const eef='http://127.0.0.1:'+web,node='http://127.0.0.1:'+api;
 await writeFile(ownerFile,coordinatorTemplatePorts(await readLoopbackCoordinatorTemplate(),web,gateway).replace('policy: prompt','policy: off'));
 const config=JSON.parse(await readFile(join(root,'config/node.example.json'),'utf8'));
 Object.assign(config,{node_id:id,name:'Model-free policy fixture',auto_local:false,local_pairing:false,psk:'',endpoints:[],connection_enabled:true,
  heartbeat_seconds:0.5,input_workflow:{prepare_on_input:false,resolve_on_answer:false,network_interpreter:false},update:{policy:'off'},
  dashboard:{enabled:true,ui_enabled:false,host:'127.0.0.1',port:api},
  models:{provider:'llamacpp',ollama:{base_url:'http://127.0.0.1:'+inventoryPort,selected:[]},llamacpp:{slots:[]}}});
 await writeFile(nodeFile,JSON.stringify(config));
 // Exercise the real shipping CLI before a local node API exists. Assistant
 // inspection is offline and binding is unavailable; neither may rewrite config.
 step('offline-assistant');
 const beforeAssistant=await readFile(nodeFile);
 const assistant=await local(['assistant','show']);
 assert.equal(assistant.schema_version,1);assert.equal(assistant.report_type,'assistant_slot');
 assert.equal(assistant.success,true);assert.equal(assistant.bound,null);
 assert.deepEqual(assistant.registered_providers,[]);assert.equal(assistant.automatic_install,false);
 assert.equal(Object.hasOwn(assistant,'installed'),false,'No unchecked installation claim');
 const assistantText=await local(['assistant','show'],true,true);
 assert(assistantText.out.replaceAll('\r\n','\n').startsWith("eef = eve's extensible framework\n"));
 const unavailable=await local(['assistant','bind','--provider','test-assistant'],false);
 assert.equal(unavailable.success,false);assert.equal(typeof unavailable.error,'string');
 assert.match(unavailable.error,/regist/i);
 assert.deepEqual(await readFile(nodeFile),beforeAssistant,'Offline assistant commands must not rewrite node configuration');
 console.log('Offline assistant command validation passed.');
 step('startup');
 launch('eef',ownerFile,['--database',join(scratch,'jobs.db'),'--no-brain','--no-ui'],{EEF_NODE_PSK:randomBytes(24).toString('hex')});
 launch('eefn',nodeFile,['--no-ui']);
 await until(async()=>(await get(eef+'/api/diagnostics')).initialized,'coordinator');
 await until(async()=>(await get(node+'/api/status')).node_id===id,'standalone node');
 // Read-only hardware/catalog evidence through the actual shipping CLI.
 step('model-capacity');
 const beforeCapacity=await readFile(nodeFile);
 const {readdir:readCapacityEntries}=await import('node:fs/promises');
 const capacityEntries=async()=>{try{return (await readCapacityEntries(join(scratch,'models'))).sort();}catch(error){if(error.code==='ENOENT')return null;throw error;}};
 const beforeCapacityFiles=await capacityEntries();
 const capacity=await local(['models','fit']);
 assert.equal(capacity.report_type,'model_download');assert.equal(capacity.success,true);
 assert.equal(capacity.retention,'not_retained');assert.equal(capacity.progress_retention,'not_applicable');
 assert.equal(capacity.operation_id,null);assert.equal(capacity.fit.schema_version,1);
 assert.equal(capacity.fit.report_type,'model_capacity');assert.equal(capacity.fit.scope,'this_node_catalog_snapshot');
 assert(Array.isArray(capacity.fit.candidates)&&capacity.fit.candidates.length<=64);
 for(const flag of ['default_model_selected','selection_changed','download_started','model_loaded','network_requested','execution_authorized','restart_requested','resources_reserved','storage_policy_checked','runtime_fit_verified'])assert.equal(capacity.fit[flag],false,flag);
 for(const candidate of capacity.fit.candidates){assert.equal(candidate.runtime_fit_verified,false);assert.equal(candidate.ollama_storage,'provider_managed_unknown');for(const field of ['system_ram','cpu_parallelism','uncached_gguf_download'])assert(['unknown','insufficient','within_sampled_capacity'].includes(candidate[field].status));}
 assert.deepEqual(await readFile(nodeFile),beforeCapacity,'Capacity inspection must not rewrite configuration');
 assert.deepEqual(await capacityEntries(),beforeCapacityFiles,'Capacity inspection must not create or change cached model entries');
 assert.equal(calls.length,0,'Capacity inspection must not query the model provider');
 console.log('Read-only model capacity command validation passed.');
 step('unprovisioned-policy');
 await checkInterpreterPolicyUnavailable({owner,nodeId:id});
 step('private-pairing');
 const invitation=(await owner(['nodes','trust','--node',id,'--owned']), await owner(['credentials','provision','--node',id,'--address','127.0.0.1:'+gateway]));
 const privateFile=join(scratch,'PRIVATE-pairing.json');await writeFile(privateFile,JSON.stringify(invitation));
 await owner(['credentials','legacy','--allow','false']);
 const runtime=(await owner(['diagnostics'])).runtime_id;await owner(['restart']);
 await until(async()=>(await owner(['diagnostics'])).runtime_id!==runtime,'private credentials applied');
 await local(['connection','pair','--code-file',privateFile]);
 await until(async()=>{const status=await get(node+'/api/status');return status.connection.state==='connected'&&status.connection.transport==='pinned_tls13'&&status.input_channel==='ready';},'pinned node with ready input');
 await until(async()=>(await owner(['diagnostics'])).registered_node_count===1,'accepted registration');
 step('owner-policy-commands');
 await checkInterpreterPolicy({owner,eef,nodeId:id,local,node});
 assert.equal(calls.length,0,'A model-free policy fixture must not query a model backend');
 passed=true;
}catch(error){
 await writeFile(join(scratch,'PRIVATE-failure.json'),JSON.stringify({phase,error:String(error),children:children.map(child=>({pid:child.pid,...child.logs()}))},null,2));
}finally{
 for(const child of children)if(child.exitCode===null&&child.signalCode===null)child.kill();
 await Promise.race([Promise.allSettled(children.map(child=>child.result)),new Promise(r=>setTimeout(r,10000))]);
 if(inventory){inventory.closeAllConnections();await new Promise(r=>inventory.close(r));}
 passed=passed&&children.every(child=>child.exitCode!==null||child.signalCode!==null);
 await writeFile(join(scratch,'results.json'),JSON.stringify({passed,phase,models_started:false,physical_two_pc:false,
  fixture_inventory_requests:calls.length,logical_nodes:1,policy_commands_verified:passed,execution_grants_issued:false}));
}
if(passed)console.log('Model-free interpreter policy command validation passed.');
else{console.error('Model-free interpreter policy command validation failed at '+phase+'; private fixture evidence retained.');process.exitCode=1;}
