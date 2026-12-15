// Event log and stream on a real coordinator: two paired eef nodes, one
// reviewed request, then GET /api/events (JSON and SSE), resume, a refused old
// cursor, topic filters, eef events --follow and survival across a restart.
// The executor runs with no optional modules (eef.python disabled in its
// modules.json): it must still pair, report and answer system.info.
import assert from 'node:assert/strict';
import {readFile,writeFile,mkdtemp,mkdir} from 'node:fs/promises';
import {join,resolve} from 'node:path';
import {spawn} from 'node:child_process';
import {createServer} from 'node:http';
import {randomUUID,randomBytes} from 'node:crypto';
import {readLoopbackCoordinatorTemplate,coordinatorTemplatePorts} from './local-test-network.mjs';
const root=resolve(import.meta.dirname,'..'),bin=resolve(process.env.EEF_TEST_BINARY_DIR||join(root,'target/debug'));
const scratch=await mkdtemp(join(root,'.validation','event-stream-')),children=[],used=new Set(),calls=[];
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
function step(next){phase=next;console.log('Event stream fixture: '+phase);}
try{
 inventory=createServer((req,res)=>{req.resume();calls.push(req.url);res.writeHead(503).end();});const inventoryPort=await listen(inventory);
 const web=await port(),gateway=await port(),ownerFile=join(scratch,'eef.yaml'),database=join(scratch,'jobs.db');
 await writeFile(ownerFile,coordinatorTemplatePorts(await readLoopbackCoordinatorTemplate(),web,gateway).replace('policy: prompt','policy: off'));
 const owner=(args,success=true,plain=false)=>cli('eef',ownerFile,args,success,plain);
 launch('eef',ownerFile,['--database',database,'--no-brain','--no-ui'],{EEF_NODE_PSK:randomBytes(24).toString('hex')});await until(async()=>(await get(web,'/api/diagnostics')).initialized,'coordinator');
 const nodes=[];
 for(const label of ['origin','executor']){
  // Each eef node gets its own folder, since modules.json sits beside its config.
  await mkdir(join(scratch,label));
  if(label==='executor')await writeFile(join(scratch,label,'modules.json'),JSON.stringify({schema_version:1,modules:{'eef.python':{version:'0.4.1',kind:'runtime',enabled:false}}}));
  const id=label+'-'+randomUUID(),file=join(scratch,label,label+'.json'),apiPort=await port(),value=JSON.parse(await readFile(join(root,'config/node.example.json'),'utf8'));
  Object.assign(value,{node_id:id,name:'Stored result '+label,auto_local:false,local_pairing:false,psk:'',endpoints:[],connection_enabled:true,heartbeat_seconds:0.5,
   input_workflow:{prepare_on_input:false,resolve_on_answer:false,network_interpreter:false},update:{policy:'off'},dashboard:{enabled:true,ui_enabled:false,host:'127.0.0.1',port:apiPort},
   models:{provider:'llamacpp',ollama:{base_url:'http://127.0.0.1:'+inventoryPort,selected:[]},llamacpp:{slots:[]}}});
  await writeFile(file,JSON.stringify(value));const child=launch('eefn',file,['--no-ui']);await until(async()=>(await get(apiPort,'/api/status')).node_id===id,'standalone node');
  const invitation=(await owner(['nodes','trust','--node',id,'--owned']), await owner(['credentials','provision','--node',id,'--address','127.0.0.1:'+gateway])),pairing=join(scratch,label+'-PRIVATE-pairing.json');await writeFile(pairing,JSON.stringify(invitation));nodes.push({id,file,port:apiPort,child,pairing});
 }
 let noModules;await until(async()=>(noModules=(await get(nodes[1].port,'/api/status')).python_startup)?.complete,'python startup recorded on the eef node without modules');
 assert.equal(noModules.interpreter.state,'not_requested','no Python on the eef node without modules');
 assert.equal(noModules.builtin_plugins.requested,0,'no media or input plugins without modules');
 const [origin,executor]=nodes,a=(args,success=true,plain=false)=>cli('eefn',origin.file,args,success,plain);
 await owner(['credentials','legacy','--allow','false']);await owner(['discovery','grant','--requester',origin.id,'--target',executor.id]);
 let runtime=(await owner(['diagnostics'])).runtime_id;await owner(['restart']);await until(async()=>(await owner(['diagnostics'])).runtime_id!==runtime,'credentials applied');
 for(const n of nodes){await cli('eefn',n.file,['connection','pair','--code-file',n.pairing]);await until(async()=>{const s=await get(n.port,'/api/status');return s.connection.state==='connected'&&s.connection.transport==='pinned_tls13';},'pinned connection');}
 step('reviewed-request');
 const plan=(await a(['requests','submit','--text','Read the selected executor system information.','--template','system_info','--node',executor.id,'--operation-id',randomUUID()])).result.plan;
 const approval=await owner(['requests','approve',plan.id,'--revision',String(plan.revision),'--digest',plan.plan_sha256,'--valid-for-ms','300000','--max-execution-ms','10000','--max-result-bytes','65536','--operation-id',randomUUID()]);
 await a(['requests','execute',plan.id,'--revision',String(approval.plan.revision),'--approval-digest',approval.plan.approval.approval_sha256,'--operation-id',randomUUID()]);
 let complete;await until(async()=>{complete=(await owner(['requests','inspect',plan.id])).plan;return ['completed','failed','interrupted'].includes(complete.status);},'original grant completion');
 assert.equal(complete.status,'completed');
 step('event-log');
 const events=async(query,status=200)=>{const r=await fetch('http://127.0.0.1:'+web+'/api/events'+query,{signal:AbortSignal.timeout(5000)});assert.equal(r.status,status,query);return r.json();};
 const all=await events('?after_seq=0&limit=500'),seqs=all.events.map(e=>e.seq);
 assert(seqs.length>0&&seqs.every((s,i)=>i===0||s>seqs[i-1]),'sequence numbers increase');assert.equal(all.latest_seq,seqs.at(-1));
 const mine=all.events.filter(e=>e.data.job_id===plan.id);
 assert(mine.some(e=>e.topic==='job.updated'&&e.data.status==='completed'),'completed job change logged');
 assert(mine.some(e=>e.topic==='approval.recorded'&&e.data.approval_sha256===approval.plan.approval.approval_sha256),'approval logged');
 assert(all.events.some(e=>e.topic==='node.connected'&&e.data.node_id===executor.id),'node connection logged');
 assert(!all.events.some(e=>e.topic==='node.updated'),'heartbeats are not logged');
 assert(!JSON.stringify(all).includes('Read the selected executor system information'),'request text never enters the event log');
 const mid=seqs[Math.floor(seqs.length/2)],resumed=await events('?after_seq='+mid+'&limit=500');
 assert.deepEqual(resumed.events.filter(e=>e.seq<=all.latest_seq),all.events.filter(e=>e.seq>mid),'resume returns exactly the later events');
 const approvals=await events('?after_seq=0&topics=approval.*');assert(approvals.events.length>0&&approvals.events.every(e=>e.topic.startsWith('approval.')));
 const old=await events('?after_seq='+(all.latest_seq+1000),410);assert.equal(old.error_code,'event_cursor_too_old');assert.equal(old.resync_required,true);
 assert.equal((await events('?after_seq=0&topics=Bad*',400)).error_code,'invalid_event_query');
 const jobs=await owner(['events','--after-seq','0','--topics','job.*','--limit','500']);assert(jobs.events.length>0&&jobs.events.every(e=>e.topic.startsWith('job.')));
 step('event-stream');
 const controller=new AbortController(),stream=await fetch('http://127.0.0.1:'+web+'/api/events?after_seq='+all.latest_seq,{headers:{accept:'text/event-stream'},signal:controller.signal});
 assert.equal(stream.status,200);assert.match(stream.headers.get('content-type'),/text\/event-stream/);
 const follow=launch('eef',ownerFile,['events','--follow','--after-seq',String(all.latest_seq),'--topics','job.*']);let followed;
 const second=(await a(['requests','submit','--text','Read the selected executor system information again.','--template','system_info','--node',executor.id,'--operation-id',randomUUID()])).result.plan;
 const reader=stream.body.getReader(),decoder=new TextDecoder();let text='',live;
 const deadline=Date.now()+20000;
 let pending=null;
 while(!live&&Date.now()<deadline){pending??=reader.read();const tick=await Promise.race([pending,new Promise(r=>setTimeout(()=>r(null),1000))]);if(!tick)continue;pending=null;if(tick.done)break;text+=decoder.decode(tick.value,{stream:true});
  for(const block of text.split('\n\n').slice(0,-1)){const id=block.match(/^id: ?(\d+)/m),data=block.match(/^data: ?(.*)$/m);if(id&&data){const e=JSON.parse(data[1]);assert.equal(e.seq,Number(id[1]));assert(e.seq>all.latest_seq);if(e.data.job_id===second.id)live??=e;}}}
 pending?.catch(()=>{});controller.abort();assert(live,'new job change arrives on the stream');assert.equal(live.topic,'job.updated');
 await until(async()=>{const lines=follow.logs().out.trim().split('\n').filter(Boolean).map(l=>JSON.parse(l));followed=lines.find(e=>e.data.job_id===second.id);return followed;},'eef events --follow prints the new change');
 assert.equal(followed.seq,live.seq);follow.kill();
 step('restart');
 const before=(await events('')).latest_seq;runtime=(await owner(['diagnostics'])).runtime_id;await owner(['restart']);await until(async()=>(await owner(['diagnostics'])).runtime_id!==runtime,'restart');
 const after=await events('?after_seq='+mid+'&limit=500');assert.deepEqual(after.events.filter(e=>e.seq<=all.latest_seq),all.events.filter(e=>e.seq>mid),'the log survives a restart');
 assert(after.latest_seq>=before);
 await writeFile(join(scratch,'PRIVATE-results.json'),JSON.stringify({latest_seq:after.latest_seq,events:all.events.length},null,2));passed=true;
}catch(error){await writeFile(join(scratch,'PRIVATE-failure.json'),JSON.stringify({phase,error:String(error),children:children.map(c=>({pid:c.pid,...c.logs()}))},null,2));console.error(String(error));}
finally{
 for(const c of children)if(c.exitCode===null&&c.signalCode===null)c.kill();await Promise.race([Promise.allSettled(children.map(c=>c.result)),new Promise(r=>setTimeout(r,10000))]);
 if(inventory){inventory.closeAllConnections();await new Promise(r=>inventory.close(r));}
 passed=passed&&children.every(c=>c.exitCode!==null||c.signalCode!==null);await writeFile(join(scratch,'results.json'),JSON.stringify({passed,phase,models_started:false},null,2));
}
if(passed)console.log('Event stream validation passed.');else{console.error('Event stream validation failed at '+phase+'; private fixture evidence retained.');process.exitCode=1;}
