// Losing the coordinator (docs/V0.5-COORDINATOR-FAILOVER-CHECK.md): a real
// coordinator and one paired eef node, no model. The coordinator is killed
// (as in a crash or power loss) while a job graph part runs a helper process,
// then started again on the same database. Checks today's behaviour:
// - the eef node notices within seconds and its local API keeps answering;
// - the running helper ends by its grant's limit at the latest (whether it
//   ends earlier, when the session drops, is recorded);
// - after the restart the eef node reconnects on its own, the graph is
//   interrupted, and its part is never run again;
// - a continuous part issues no more windows after the loss.
// Windows only (the helper is a Windows example), like the other job graph
// fixtures.
import assert from 'node:assert/strict';
import {readFile,writeFile,mkdtemp,mkdir,stat} from 'node:fs/promises';
import {existsSync} from 'node:fs';
import {join,resolve} from 'node:path';
import {spawn} from 'node:child_process';
import {createServer} from 'node:http';
import {randomUUID,randomBytes} from 'node:crypto';
import {readLoopbackCoordinatorTemplate,coordinatorTemplatePorts} from './local-test-network.mjs';
const root=resolve(import.meta.dirname,'..'),bin=resolve(process.env.EEF_TEST_BINARY_DIR||join(root,'target/debug'));
const helper=join(bin,'examples','process-fixture.exe');
if(!existsSync(helper))throw Error('missing freshly built '+helper);
const scratch=await mkdtemp(join(root,'.validation','coordinator-loss-')),children=[],used=new Set();
const env={...process.env,APPDATA:join(scratch,'appdata'),LOCALAPPDATA:join(scratch,'localappdata'),EEF_NODE_PSK:'',EEF_DISCOVERY_DIR:join(scratch,'discovery'),
 HTTP_PROXY:'',HTTPS_PROXY:'',ALL_PROXY:'',http_proxy:'',https_proxy:'',all_proxy:'',NO_PROXY:'127.0.0.1,localhost,::1',no_proxy:'127.0.0.1,localhost,::1'};
let phase='startup',inventory,passed=false;const observed={};
function launch(file,args,extra={},exe){const child=spawn(exe,file?['--config',file,...args]:args,{cwd:root,env:{...env,...extra},windowsHide:true,stdio:['ignore','pipe','pipe']});
 let out='',err='';child.stdout.on('data',b=>out=(out+b).slice(-1048576));child.stderr.on('data',b=>err=(err+b).slice(-1048576));
 child.logs=()=>({out,err});child.result=new Promise((yes,no)=>{child.once('error',no);child.once('close',code=>yes({code,out,err}));});child.result.catch(()=>{});children.push(child);return child;}
const run=(name,file,args,extra)=>launch(file,args,extra,join(bin,name+'.exe'));
async function cli(name,file,args,success=true){const child=run(name,file,['--json',...args]),timer=setTimeout(()=>child.kill(),30000);
 try{const result=await child.result;assert.equal(result.code,success?0:1,'CLI status; private fixture evidence retained');return JSON.parse(result.out);}finally{clearTimeout(timer);}}
async function until(read,label,ms=45000){const end=Date.now()+ms;while(Date.now()<end){try{if(await read())return;}catch{}await new Promise(r=>setTimeout(r,150));}throw Error('Timeout: '+label);}
async function listen(s){await new Promise((yes,no)=>{s.once('error',no);s.listen(0,'127.0.0.1',yes);});return s.address().port;}
async function port(){for(let i=0;i<32;i++){const s=createServer(),p=await listen(s);await new Promise(r=>s.close(r));if(!used.has(p)){used.add(p);return p;}}throw Error('No distinct fixture port');}
async function get(port,path){const r=await fetch('http://127.0.0.1:'+port+path,{signal:AbortSignal.timeout(5000)});assert(r.ok);return r.json();}
function step(next){phase=next;console.log('Coordinator loss fixture: '+phase);}
const sleep=ms=>new Promise(r=>setTimeout(r,ms));
try{
 inventory=createServer((req,res)=>{req.resume();res.writeHead(503).end();});const inventoryPort=await listen(inventory);
 const web=await port(),gateway=await port(),ownerFile=join(scratch,'eef.yaml'),database=join(scratch,'jobs.db'),psk=randomBytes(24).toString('hex');
 await writeFile(ownerFile,coordinatorTemplatePorts(await readLoopbackCoordinatorTemplate(),web,gateway).replace('policy: prompt','policy: off'));
 const owner=(args,success=true)=>cli('eef',ownerFile,args,success);
 const startCoordinator=async()=>{const c=run('eef',ownerFile,['--database',database,'--no-brain','--no-ui'],{EEF_NODE_PSK:psk});
  await until(async()=>(await get(web,'/api/diagnostics')).initialized,'coordinator');return c;};
 let coordinator=await startCoordinator();
 const id='executor-'+randomUUID(),file=join(scratch,'executor.json'),apiPort=await port(),value=JSON.parse(await readFile(join(root,'config/node.example.json'),'utf8'));
 Object.assign(value,{node_id:id,name:'Coordinator loss executor',auto_local:false,local_pairing:false,psk:'',endpoints:[],connection_enabled:true,heartbeat_seconds:0.5,
  input_workflow:{prepare_on_input:false,resolve_on_answer:false,network_interpreter:false},update:{policy:'off'},dashboard:{enabled:true,ui_enabled:false,host:'127.0.0.1',port:apiPort},
  models:{provider:'llamacpp',ollama:{base_url:'http://127.0.0.1:'+inventoryPort,selected:[]},llamacpp:{slots:[]}}});
 Object.assign(value.permissions.process,{enabled:true,allowed_executables:[helper],max_seconds:30,max_output_bytes:65536});
 await writeFile(file,JSON.stringify(value));run('eefn',file,['--no-ui']);await until(async()=>(await get(apiPort,'/api/status')).node_id===id,'standalone node');
 await owner(['nodes','trust','--node',id,'--owned']);
 const pairing=join(scratch,'PRIVATE-pairing.json');await writeFile(pairing,JSON.stringify(await owner(['credentials','provision','--node',id,'--address','127.0.0.1:'+gateway])));
 await owner(['credentials','legacy','--allow','false']);
 let runtime=(await owner(['diagnostics'])).runtime_id;await owner(['restart']);await until(async()=>(await owner(['diagnostics'])).runtime_id!==runtime,'credentials applied');
 const connected=async()=>{const s=await get(apiPort,'/api/status');return s.connection.state==='connected'&&s.connection.transport==='pinned_tls13';};
 await cli('eefn',file,['connection','pair','--code-file',pairing]);await until(connected,'pinned connection');
 const graph=async id=>(await owner(['graphs','show','--graph',id])).graphs[0];
 const propose=async(id,parts)=>{const f=join(scratch,id+'.json');await writeFile(f,JSON.stringify({parts}));
  await owner(['graphs','propose','--graph',id,'--spec','@'+f]);await owner(['graphs','approve','--graph',id]);};
 // A hard kill, like a crash or power loss (TerminateProcess on Windows).
 const killCoordinator=async()=>{
  coordinator.kill();
  await until(async()=>{try{await get(web,'/api/diagnostics');return false;}catch{return true;}},'coordinator gone',15000);
 };

 step('loss-mid-part');
 const work=join(scratch,'long-helper');await mkdir(work);
 await propose('long-graph',[{part_id:'long',node_id:id,capability:'process.exec',action:'run',
  params:{program:helper,args:['loop',work],timeout_seconds:28},max_execution_ms:30000,yield_to_user:false}]);
 await until(async()=>(await graph('long-graph')).parts[0].status==='running'&&existsSync(join(work,'pids.json')),'long part running');
 const started=(await stat(join(work,'pids.json'))).mtimeMs;
 // Hold the helper's two processes to see when they end, without touching them.
 const observer=launch(null,['observe',work],{},helper);
 await until(async()=>existsSync(join(work,'observer-ready')),'observer holds the helper');
 const lostAt=Date.now();await killCoordinator();
 await until(async()=>!(await connected()),'eef node notices the loss',15000);
 observed.noticed_ms=Date.now()-lostAt;
 const local=await get(apiPort,'/api/status');assert.equal(local.node_id,id,'the eef node local API keeps answering');
 observed.node_state_while_lost=local.connection.state;
 const ended=await Promise.race([observer.result,sleep(40000).then(()=>null)]);
 assert(ended,'the helper ended within its 30 s grant limit');
 const report=JSON.parse(ended.out.trim().split('\n').filter(Boolean).at(-1));
 assert.equal(report.both_exited,true);
 observed.helper_ended_after_loss_ms=Date.now()-lostAt;
 observed.helper_ended_by_limit=observed.helper_ended_after_loss_ms>20000;

 step('restart');
 const restartAt=Date.now();coordinator=await startCoordinator();
 await until(connected,'eef node reconnects by itself',30000);
 observed.reconnected_after_restart_ms=Date.now()-restartAt;
 let after;await until(async()=>{after=await graph('long-graph');return after.status!=='running';},'graph settles after restart');
 assert.equal(after.status,'interrupted',JSON.stringify(after));
 await sleep(5000);
 after=await graph('long-graph');
 assert.equal(after.parts[0].attempts,1,'the part was not run again');
 assert.notEqual(after.parts[0].status,'running');
 assert.equal((await stat(join(work,'pids.json'))).mtimeMs,started,'the helper was not started again');

 step('loss-mid-continuous');
 await propose('watch-graph',[{part_id:'watch',node_id:id,capability:'system.info',action:'run',repeat_safe:true,max_execution_ms:2000,
  continuous:{session_ms:600000,interval_ms:300},yield_to_user:false}]);
 await until(async()=>(await graph('watch-graph')).parts[0].windows>=2,'continuous windows running');
 await killCoordinator();
 const lastWorkload=async()=>JSON.stringify((await get(apiPort,'/api/status')).last_workload??null);
 await sleep(3000);const settled=await lastWorkload();await sleep(5000);
 assert.equal(await lastWorkload(),settled,'no new window runs without the coordinator');
 coordinator=await startCoordinator();await until(connected,'eef node reconnects again',30000);
 let watch;await until(async()=>{watch=await graph('watch-graph');return watch.status!=='running';},'continuous graph settles');
 assert.equal(watch.status,'interrupted',JSON.stringify(watch));
 const windows=watch.parts[0].windows;await sleep(3000);
 assert.equal((await graph('watch-graph')).parts[0].windows,windows,'no window after the restart');
 observed.continuous_windows_before_loss=windows;

 console.log('Coordinator loss: '+JSON.stringify(observed));
 await writeFile(join(scratch,'PRIVATE-results.json'),JSON.stringify(observed,null,2));passed=true;
}catch(error){await writeFile(join(scratch,'PRIVATE-failure.json'),JSON.stringify({phase,observed,error:String(error),children:children.map(c=>({pid:c.pid,...c.logs()}))},null,2));console.error(String(error));}
finally{
 for(const c of children)if(c.exitCode===null&&c.signalCode===null)c.kill();await Promise.race([Promise.allSettled(children.map(c=>c.result)),new Promise(r=>setTimeout(r,10000))]);
 if(inventory){inventory.closeAllConnections();await new Promise(r=>inventory.close(r));}
 await writeFile(join(scratch,'results.json'),JSON.stringify({passed,phase,observed,models_started:false},null,2));
}
if(passed)console.log('Coordinator loss validation passed.');else{console.error('Coordinator loss validation failed at '+phase+'; private fixture evidence retained.');process.exitCode=1;}
