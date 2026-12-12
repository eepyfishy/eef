// Journal downgrade: this source's coordinator writes a job journal with a
// proposed job graph, the released 0.4.0 coordinator then opens the same
// journal and profile, and this source opens it again. 0.4.0 must start on a
// journal with the newer tables, and the graph must still be there after it.
//
// Usage: node tools/test-journal-downgrade.mjs RELEASED_EEF_DIR
// RELEASED_EEF_DIR holds eef.exe extracted from the pinned v0.4.0 installer
// (tools/test-mixed-versions.mjs passes it). No eef node and no model.
import assert from 'node:assert/strict';
import {writeFile,mkdtemp} from 'node:fs/promises';
import {join,resolve} from 'node:path';
import {spawn} from 'node:child_process';
import {createServer} from 'node:http';
import {randomBytes} from 'node:crypto';
import {readLoopbackCoordinatorTemplate,coordinatorTemplatePorts} from './local-test-network.mjs';

const root=resolve(import.meta.dirname,'..');
const releasedDir=process.argv[2];
if(!releasedDir){console.error('usage: node tools/test-journal-downgrade.mjs RELEASED_EEF_DIR');process.exit(2);}
const current=resolve(process.env.EEF_TEST_BINARY_DIR||join(root,'target/debug'));
const released=resolve(releasedDir);
const scratch=await mkdtemp(join(root,'.validation','journal-downgrade-'));
const env={...process.env,APPDATA:join(scratch,'appdata'),LOCALAPPDATA:join(scratch,'localappdata'),EEF_NODE_PSK:randomBytes(24).toString('hex'),
 EEF_DISCOVERY_DIR:join(scratch,'discovery'),HTTP_PROXY:'',HTTPS_PROXY:'',ALL_PROXY:'',http_proxy:'',https_proxy:'',all_proxy:'',
 NO_PROXY:'127.0.0.1,localhost,::1',no_proxy:'127.0.0.1,localhost,::1'};
const children=[];let phase='startup',passed=false;

function launch(dir,file,args){
 const child=spawn(join(dir,'eef.exe'),['--config',file,...args],{cwd:root,env,windowsHide:true,stdio:['ignore','pipe','pipe']});
 let out='',err='';child.stdout.on('data',b=>out=(out+b).slice(-1048576));child.stderr.on('data',b=>err=(err+b).slice(-1048576));
 child.result=new Promise(done=>child.on('close',code=>done({code,out,err})));child.logs=()=>({out,err});children.push(child);return child;
}
async function cli(dir,file,args,success=true){
 const child=launch(dir,file,['--json',...args]),timer=setTimeout(()=>child.kill(),30000);
 try{const result=await child.result;assert.equal(result.code,success?0:1,'CLI status');return JSON.parse(result.out);}finally{clearTimeout(timer);}
}
async function until(read,label){const end=Date.now()+45000;while(Date.now()<end){try{if(await read())return;}catch{}await new Promise(r=>setTimeout(r,150));}throw Error('Timeout: '+label);}
async function port(){const s=createServer();await new Promise((yes,no)=>{s.once('error',no);s.listen(0,'127.0.0.1',yes);});const p=s.address().port;await new Promise(r=>s.close(r));return p;}
async function diagnostics(web){const r=await fetch('http://127.0.0.1:'+web+'/api/diagnostics',{signal:AbortSignal.timeout(5000)});assert(r.ok);return r.json();}
function step(next){phase=next;console.log('Journal downgrade: '+phase);}

try{
 const web=await port(),gateway=await port(),file=join(scratch,'eef.yaml'),database=join(scratch,'jobs.db');
 await writeFile(file,coordinatorTemplatePorts(await readLoopbackCoordinatorTemplate(),web,gateway).replace('policy: prompt','policy: off'));
 const run=async(dir,label,check)=>{
  step(label);
  const coordinator=launch(dir,file,['--database',database,'--no-brain','--no-ui']);
  await until(async()=>(await diagnostics(web)).initialized,label+' initialized');
  await check();
  coordinator.kill();await coordinator.result;
 };
 const node='device-11111111-1111-4111-8111-111111111111';
 const spec=JSON.stringify({parts:[{part_id:'only',node_id:node,capability:'system.info',action:'run'}]});
 await run(current,'this source writes a proposed job graph',async()=>{
  assert.equal((await cli(current,file,['graphs','propose','--graph','kept-graph','--spec',spec])).graphs[0].status,'proposed');
 });
 await run(released,'the released 0.4.0 coordinator opens the same journal',async()=>{
  // Still serving a few seconds after start: the newer tables did not stop it.
  await new Promise(r=>setTimeout(r,3000));
  assert.equal((await diagnostics(web)).initialized,true);
 });
 await run(current,'this source opens it again',async()=>{
  const graph=(await cli(current,file,['graphs','show','--graph','kept-graph'])).graphs[0];
  assert.deepEqual([graph.status,graph.parts.map(p=>p.part_id)],['proposed',['only']]);
 });
 passed=true;
}catch(error){
 await writeFile(join(scratch,'PRIVATE-failure.json'),JSON.stringify({phase,error:String(error),children:children.map(c=>({pid:c.pid,...c.logs()}))},null,2));
}finally{
 for(const c of children)if(c.exitCode===null&&c.signalCode===null)c.kill();
 await Promise.race([Promise.allSettled(children.map(c=>c.result)),new Promise(r=>setTimeout(r,10000))]);
}
if(passed)console.log('Journal downgrade passed: 0.4.0 opened a journal written by this source, and the job graph survived it.');
else{console.error('Journal downgrade failed at '+phase+'; private fixture evidence retained in '+scratch);process.exitCode=1;}
