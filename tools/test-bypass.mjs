// "Bypass everything" between a real coordinator and a real paired eef node:
// what is refused by default runs once the switch is on, only this PC turns
// it on, Stop still stops work, and off means off at once.
import assert from 'node:assert/strict';
import {readFile,writeFile,mkdtemp,mkdir} from 'node:fs/promises';
import {existsSync} from 'node:fs';
import {join,resolve} from 'node:path';
import {spawn} from 'node:child_process';
import {createServer} from 'node:net';
import {randomUUID,randomBytes} from 'node:crypto';
import {readLoopbackCoordinatorTemplate,coordinatorTemplatePorts} from './local-test-network.mjs';
const root=resolve(import.meta.dirname,'..'),bin=resolve(process.env.EEF_TEST_BINARY_DIR||join(root,'target/debug'));
await mkdir(join(root,'.validation'),{recursive:true});
const scratch=await mkdtemp(join(root,'.validation','bypass-')),children=[],used=new Set();
const exe=process.platform==='win32'?'.exe':'';
const env={...process.env,APPDATA:join(scratch,'appdata'),LOCALAPPDATA:join(scratch,'localappdata'),EEF_NODE_PSK:'',EEF_DISCOVERY_DIR:join(scratch,'discovery'),
 HTTP_PROXY:'',HTTPS_PROXY:'',ALL_PROXY:'',http_proxy:'',https_proxy:'',all_proxy:'',NO_PROXY:'127.0.0.1,localhost,::1',no_proxy:'127.0.0.1,localhost,::1'};
let phase='startup',passed=false;
function launch(name,file,args,extra={}){
 const child=spawn(join(bin,name+exe),['--config',file,...args],{cwd:root,env:{...env,...extra},windowsHide:true,stdio:['ignore','pipe','pipe']});
 let out='',err='';child.stdout.on('data',b=>out=(out+b).slice(-1048576));child.stderr.on('data',b=>err=(err+b).slice(-1048576));
 child.logs=()=>({out,err});child.result=new Promise((yes,no)=>{child.once('error',no);child.once('close',code=>yes({code,out,err}));});child.result.catch(()=>{});children.push(child);return child;}
async function cli(name,file,args,success=true){
 const child=launch(name,file,['--json',...args]),timer=setTimeout(()=>child.kill(),60000);
 try{const result=await child.result;assert.equal(result.code,success?0:1,name+' '+args.slice(0,2).join(' ')+' status: '+result.err.slice(-600));return success?JSON.parse(result.out):result.out+result.err;}finally{clearTimeout(timer);}}
async function until(read,label,ms=45000){const end=Date.now()+ms;while(Date.now()<end){try{if(await read())return;}catch{}await new Promise(r=>setTimeout(r,150));}throw Error('Timeout: '+label);}
async function port(){for(let i=0;i<32;i++){const s=createServer();await new Promise((yes,no)=>{s.once('error',no);s.listen(0,'127.0.0.1',yes);});const p=s.address().port;await new Promise(r=>s.close(r));if(!used.has(p)){used.add(p);return p;}}throw Error('No distinct fixture port');}
async function call(port,path,init={}){const r=await fetch('http://127.0.0.1:'+port+path,{signal:AbortSignal.timeout(5000),...init});return {status:r.status,body:await r.json().catch(()=>null)};}
async function get(port,path){const r=await call(port,path);assert.equal(r.status,200);return r.body;}
function step(next){phase=next;console.log('Bypass fixture: '+phase);}
try{
 const web=await port(),gateway=await port(),ownerFile=join(scratch,'eef.yaml');
 await writeFile(ownerFile,coordinatorTemplatePorts(await readLoopbackCoordinatorTemplate(),web,gateway).replace('policy: prompt','policy: off'));
 const owner=(args,success=true)=>cli('eef',ownerFile,args,success);
 launch('eef',ownerFile,['--database',join(scratch,'jobs.db'),'--no-brain','--no-ui'],{EEF_NODE_PSK:randomBytes(24).toString('hex')});
 await until(async()=>(await get(web,'/api/diagnostics')).initialized,'coordinator');
 const id='bypass-'+randomUUID(),file=join(scratch,'pc','node.json'),api=await port(),value=JSON.parse(await readFile(join(root,'config/node.example.json'),'utf8'));
 Object.assign(value,{node_id:id,name:'bypass',auto_local:false,local_pairing:false,psk:'',endpoints:[],connection_enabled:true,heartbeat_seconds:0.5,
  update:{policy:'off'},dashboard:{enabled:true,ui_enabled:false,host:'127.0.0.1',port:api},models:{provider:'llamacpp',llamacpp:{slots:[]}}});
 value.management={...value.management,allow_remote:false,disruptive_actions:'disabled'};
 await mkdir(join(scratch,'pc'),{recursive:true});
 await writeFile(join(scratch,'pc','hello.py'),"CAPABILITY = 'fixture.hello'\nACTIONS = ['say']\ndef handle(action, params):\n    return {'said': 'hello'}\n");
 value.python_plugins=['hello.py'];await writeFile(file,JSON.stringify(value));launch('eefn',file,['--no-ui']);
 await until(async()=>(await get(api,'/api/status')).node_id===id,'eef node');
 const here=(args,success=true)=>cli('eefn',file,args,success);
 const invite=await owner(['invites','create','--node',id,'--owned']);await here(['connection','join',invite.code]);
 await until(async()=>(await get(api,'/api/status')).connection.state==='connected','connected');
 const offered=async()=>{const nodes=await owner(['status']);return JSON.stringify(nodes).includes('process.exec');};
 const switchPath='/api/v1/settings/bypass',put=(enabled,headers={})=>call(api,switchPath,{method:'PUT',headers:{'content-type':'application/json',...headers},body:JSON.stringify({enabled})});
 const graph=async name=>(await owner(['graphs','show','--graph',name])).graphs[0];
 const propose=async(name,part)=>{const spec=join(scratch,name+'.json');await writeFile(spec,JSON.stringify({parts:[{part_id:'one',node_id:id,yield_to_user:false,...part}]}));
  await owner(['graphs','propose','--graph',name,'--spec','@'+spec]);await owner(['graphs','approve','--graph',name]);};
 const settled=async name=>{let g;await until(async()=>{g=await graph(name);return !['running','approved','queued','pending'].includes(g.status);},name+' settles');return g;};
 const marker=join(scratch,'written.txt'),write=(content)=>({capability:'filesystem',action:'write',params:{path:marker,content},max_execution_ms:10000});
 // node itself: a program at a known absolute path on every system.
 const wait={capability:'process.exec',action:'run',params:{program:process.execPath,args:['-e',`require('fs').writeFileSync(${JSON.stringify(join(scratch,'started'))},String(process.pid));setTimeout(()=>{},25000)`],timeout_seconds:28},max_execution_ms:30000};
 let last=null;const ran=async(name,part)=>{try{await propose(name,part);}catch(error){last=String(error);return false;}last=await settled(name);return last.status==='succeeded';};

 step('off by default');
 const off=await get(api,switchPath);
 assert.deepEqual([off.enabled,off.since_ms,off.restart_needed],[false,null,false]);assert(off.skips.length>0&&off.keeps.length>0);
 assert.equal(await offered(),false);assert.equal(await ran('refused',write('no')),false);assert(!existsSync(marker));
 await owner(['node','notification-settings','--node',id,'set','--sound-volume','50'],false);

 step('only this PC');
 assert.equal((await put(true,{origin:'http://evil.example'})).status,403);
 assert.equal((await put(true,{'x-eef-granted-request':'1'})).status,403);
 assert.equal((await call(web,switchPath)).status,404,'the coordinator has no such switch');
 assert.equal((await get(api,switchPath)).enabled,false);

 step('a principal limited to bypassed PCs');
 const says=async on=>(await owner(['status'])).world.devices.find(d=>d.node_id===id)?.telemetry?.bypass===on;
 await until(()=>says(false),'the coordinator hears that it is off');
 const enroll=async(...more)=>{const made=await owner(['principals','create','--node',id,'--name','assistant',...more]),principal=made.created.principal_id;
  await here(['principals','enroll','--principal-id',principal,'--code',made.enrollment_code]);return {principal,limited:made.created.needs_bypass};};
 const limited=await enroll('--needs-bypass'),ordinary=await enroll();assert.deepEqual([limited.limited,ordinary.limited],[true,false]);
 const info=JSON.stringify({schema_version:1,original_text:'Read the system information.',title:'Limited request',input:{schema_version:1,template:'system_info',params:{},constraints:{node_id:id}}});
 const signed=(who,kind,payload,success=true,operation=randomUUID())=>here(['principals','request','--principal-id',who.principal,'--kind',kind,'--payload',payload,'--operation-id',operation],success);
 await owner(['standing-grants','add','--principal',limited.principal,'--class','status_read','--node',id,'--hours','1']);
 assert.match(await signed(limited,'requests.concrete',info,false),/bypass is on/,'refused although a standing grant covers it');
 assert.match(await signed(limited,'requests.capabilities','{}',false),/may only send/);
 assert((await signed(ordinary,'requests.concrete',info)).plan.id,'other principals are not limited');

 step('on');
 const before=await readFile(file,'utf8');
 const on=await here(['bypass','on']);assert.equal(on.enabled,true);assert(on.since_ms>0);assert.equal(on.restart_needed,false,'nothing waits for a restart');
 assert.equal(await readFile(file,'utf8'),before,'the settings underneath are untouched');
 await until(offered,'the coordinator hears what this PC offers');
 assert.equal(await ran('allowed',write('yes')),true,JSON.stringify(last));assert.equal(await readFile(marker,'utf8'),'yes');
 await owner(['modules','apply','--node',id,'--enable','eef.chat','--yes']);
 const log=JSON.stringify(await here(['remote','show']));assert(log.includes('"how":"here"'));assert(log.includes('"how":"bypass"'));

 step('modules change while eefn runs');
 const live=async()=>get(api,'/api/status'),same=(await live()).runtime_id,hello=async()=>JSON.stringify((await owner(['status'])).world.devices.find(d=>d.node_id===id)).includes('fixture.hello');
 await until(async()=>(await live()).capabilities.includes('fixture.hello')&&await hello(),'the plugin is offered');
 await here(['modules','enable','eef.python']);await here(['modules','disable','eef.python']);
 await until(async()=>!(await live()).capabilities.includes('fixture.hello')&&!(await hello()),'the plugin is gone without a restart');
 await here(['modules','enable','eef.python']);
 await until(hello,'the plugin is back without a restart');
 assert.equal(await ran('hello',{capability:'fixture.hello',action:'say',params:{},max_execution_ms:10000}),true,JSON.stringify(last));
 assert.equal((await live()).runtime_id,same,'eefn never restarted');assert.equal((await live()).connection.state,'connected');

 step('Stop still stops');
 await propose('long',wait);await until(()=>existsSync(join(scratch,'started')),'the program runs');
 const pid=Number(await readFile(join(scratch,'started'),'utf8')),at=Date.now();
 await owner(['graphs','stop','--graph','long']);
 await until(()=>{try{process.kill(pid,0);return false;}catch{return true;}},'the program ended',12000);
 assert(Date.now()-at<12000);assert.notEqual((await settled('long')).status,'succeeded');

 step('the limited principal while it is on');
 await until(()=>says(true),'the coordinator hears that it is on');
 const start=(asked,success)=>{const operation=randomUUID();return signed(limited,'requests.execute',JSON.stringify({id:asked.plan.id,expected_revision:asked.auto_grant.revision,operation_id:operation,approval_sha256:asked.auto_grant.approval_sha256}),success,operation);};
 const first=await signed(limited,'requests.concrete',info);assert.equal(first.auto_grant.granted,true,JSON.stringify(first.auto_grant));await start(first,true);
 await until(async()=>(await owner(['requests','inspect',first.plan.id])).plan.status==='completed','the request ran');
 const waiting=await signed(limited,'requests.concrete',info);assert.equal(waiting.auto_grant.granted,true);

 step('off again');
 assert.equal((await put(false)).body.enabled,false);
 await until(()=>says(false),'the coordinator hears that it is off again');
 assert.match(await start(waiting,false),/bypass is on/,'an approved request does not start once it is off');
 assert.notEqual((await owner(['requests','inspect',waiting.plan.id])).plan.status,'completed');
 await until(async()=>!(await offered()),'the coordinator hears it is off');
 assert.equal(await ran('refused-again',write('late')),false);assert.equal(await readFile(marker,'utf8'),'yes');
 assert(!existsSync(join(scratch,'pc','bypass.json')));
 passed=true;
}catch(error){await writeFile(join(scratch,'PRIVATE-failure.json'),JSON.stringify({phase,error:String(error.stack||error),children:children.map(c=>c.logs())},null,2));console.error(String(error));}
finally{
 for(const c of children)if(c.exitCode===null&&c.signalCode===null)c.kill();
 await Promise.race([Promise.allSettled(children.map(c=>c.result)),new Promise(r=>setTimeout(r,10000))]);
 await writeFile(join(scratch,'results.json'),JSON.stringify({passed,phase},null,2));
}
if(passed)console.log('Bypass validation passed.');else{console.error('Bypass validation failed at '+phase+'; private evidence: '+scratch);process.exitCode=1;}
