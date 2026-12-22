// One-use invites between a real coordinator and real eef nodes: joining
// without a coordinator restart, a used, cancelled and wrong invite refused,
// a removed eef node cut off at once and let back in only on purpose.
import assert from 'node:assert/strict';
import {readFile,writeFile,mkdtemp,mkdir} from 'node:fs/promises';
import {join,resolve} from 'node:path';
import {spawn} from 'node:child_process';
import {createServer} from 'node:net';
import {randomUUID,randomBytes} from 'node:crypto';
import {readLoopbackCoordinatorTemplate,coordinatorTemplatePorts} from './local-test-network.mjs';
const root=resolve(import.meta.dirname,'..'),bin=resolve(process.env.EEF_TEST_BINARY_DIR||join(root,'target/debug'));
await mkdir(join(root,'.validation'),{recursive:true});
const scratch=await mkdtemp(join(root,'.validation','invites-')),children=[],used=new Set();
const exe=process.platform==='win32'?'.exe':'';
const env={...process.env,APPDATA:join(scratch,'appdata'),LOCALAPPDATA:join(scratch,'localappdata'),EEF_NODE_PSK:'',EEF_DISCOVERY_DIR:join(scratch,'discovery'),
 HTTP_PROXY:'',HTTPS_PROXY:'',ALL_PROXY:'',http_proxy:'',https_proxy:'',all_proxy:'',NO_PROXY:'127.0.0.1,localhost,::1',no_proxy:'127.0.0.1,localhost,::1'};
let phase='startup',passed=false;
function launch(name,file,args,extra={},input=null){
 const child=spawn(join(bin,name+exe),['--config',file,...args],{cwd:root,env:{...env,...extra},windowsHide:true,stdio:[input===null?'ignore':'pipe','pipe','pipe']});
 if(input!==null){child.stdin.on('error',()=>{});child.stdin.end(input);}
 let out='',err='';child.stdout.on('data',b=>out=(out+b).slice(-1048576));child.stderr.on('data',b=>err=(err+b).slice(-1048576));
 child.logs=()=>({out,err});child.result=new Promise((yes,no)=>{child.once('error',no);child.once('close',code=>yes({code,out,err}));});child.result.catch(()=>{});children.push(child);return child;}
async function cli(name,file,args,success=true,input=null){
 const child=launch(name,file,['--json',...args],{},input),timer=setTimeout(()=>child.kill(),60000);
 try{const result=await child.result;assert.equal(result.code,success?0:1,name+' '+args.slice(0,2).join(' ')+' status');return success?JSON.parse(result.out):result.out+result.err;}finally{clearTimeout(timer);}}
async function until(read,label){const end=Date.now()+45000;while(Date.now()<end){try{if(await read())return;}catch{}await new Promise(r=>setTimeout(r,150));}throw Error('Timeout: '+label);}
async function port(){for(let i=0;i<32;i++){const s=createServer();await new Promise((yes,no)=>{s.once('error',no);s.listen(0,'127.0.0.1',yes);});const p=s.address().port;await new Promise(r=>s.close(r));if(!used.has(p)){used.add(p);return p;}}throw Error('No distinct fixture port');}
async function get(port,path){const r=await fetch('http://127.0.0.1:'+port+path,{signal:AbortSignal.timeout(5000)});assert(r.ok);return r.json();}
function step(next){phase=next;console.log('Invites fixture: '+phase);}
try{
 const web=await port(),gateway=await port(),ownerFile=join(scratch,'eef.yaml');
 await writeFile(ownerFile,coordinatorTemplatePorts(await readLoopbackCoordinatorTemplate(),web,gateway).replace('policy: prompt','policy: off'));
 const owner=(args,success=true)=>cli('eef',ownerFile,args,success);
 launch('eef',ownerFile,['--database',join(scratch,'jobs.db'),'--no-brain','--no-ui'],{EEF_NODE_PSK:randomBytes(24).toString('hex')});
 await until(async()=>(await get(web,'/api/diagnostics')).initialized,'coordinator');
 const runtime=(await owner(['diagnostics'])).runtime_id;
 async function node(label){
  const id=label+'-'+randomUUID(),file=join(scratch,label,'node.json'),apiPort=await port(),value=JSON.parse(await readFile(join(root,'config/node.example.json'),'utf8'));
  Object.assign(value,{node_id:id,name:label,auto_local:false,local_pairing:false,psk:'',endpoints:[],connection_enabled:true,heartbeat_seconds:0.5,
   update:{policy:'off'},dashboard:{enabled:true,ui_enabled:false,host:'127.0.0.1',port:apiPort},models:{provider:'llamacpp',llamacpp:{slots:[]}}});
  await mkdir(join(scratch,label),{recursive:true});await writeFile(file,JSON.stringify(value));launch('eefn',file,['--no-ui']);
  await until(async()=>(await get(apiPort,'/api/status')).node_id===id,'standalone node');
  return {id,file,port:apiPort,run:(args,success=true,input=null)=>cli('eefn',file,args,success,input),
   connected:()=>until(async()=>{const c=(await get(apiPort,'/api/status')).connection;return c.state==='connected'&&c.transport==='pinned_tls13';},label+' connected')};
 }
 const [friend,other]=await Promise.all([node('friend'),node('other')]);
 step('join');
 const invite=await owner(['invites','create','--label','for a friend']),code=invite.code;
 assert.equal(invite.private,true);assert.equal(invite.invites[0].state,'open');
 const decoded=JSON.parse(Buffer.from(code,'base64'));
 assert.deepEqual(decoded.addresses,['127.0.0.1:'+gateway]);assert(!('psk' in decoded)&&!('private_key' in decoded));
 assert(!JSON.stringify(await owner(['invites','show'])).includes(decoded.secret),'the secret is shown once');
 const joined=await friend.run(['connection','join'],true,code);
 assert.equal(joined.report_type,'node_joined');assert(!JSON.stringify(joined).includes(decoded.secret));
 await friend.connected();
 assert.equal((await owner(['diagnostics'])).runtime_id,runtime,'the coordinator did not restart');
 const shown=(await owner(['invites','show'])).invites[0];assert.equal(shown.state,'used');assert.equal(shown.used_by,friend.id);
 const trust=JSON.stringify(await owner(['nodes','show']));assert(trust.includes(friend.id));assert(trust.includes('credential_default'),'an invited PC starts borrowed');
 step('reuse');
 assert.match(await other.run(['connection','join',code],false),/already used/);
 assert.match(await friend.run(['connection','join',code],false),/--replace/);
 const wrong=Buffer.from(JSON.stringify({...decoded,secret:'0'.repeat(64)})).toString('base64');
 assert.match(await other.run(['connection','join',wrong],false),/did not accept/);
 assert.equal(JSON.parse(await readFile(other.file,'utf8')).endpoints.length,0,'a refused invite changes nothing');
 step('cancel');
 const second=await owner(['invites','create']);await owner(['invites','cancel','--id',second.created.invite_id]);
 assert.match(await other.run(['connection','join',second.code],false),/cancelled/);
 step('remove');
 const credential=JSON.parse(await readFile(friend.file,'utf8')).psk;
 assert(!JSON.stringify(await owner(['invites','show'])).includes(credential));
 const removed=await owner(['credentials','revoke','--node',friend.id]);assert.equal(removed.restart_required,false);
 await until(async()=>(await owner(['diagnostics'])).registered_node_count===0,'removed at once');
 await until(async()=>(await get(friend.port,'/api/status')).connection.state!=='connected','the removed PC knows');
 await owner(['invites','create','--node',friend.id],false);
 step('rejoin');
 const back=await owner(['invites','create','--node',friend.id,'--rejoin','--owned']);
 assert.match(await other.run(['connection','join',back.code],false),/another eef node/);
 const file=join(scratch,'PRIVATE-invite.json');await writeFile(file,JSON.stringify(back));
 await friend.run(['connection','join','--code-file',file,'--replace']);
 await until(async()=>(await owner(['diagnostics'])).registered_node_count===1,'back in');
 assert.notEqual(JSON.parse(await readFile(friend.file,'utf8')).psk,credential,'a new credential');
 step('restart');
 await owner(['restart']);await until(async()=>(await owner(['diagnostics'])).runtime_id!==runtime,'coordinator restart');
 await until(async()=>(await owner(['diagnostics'])).registered_node_count===1,'reconnected');
 assert.match(await other.run(['connection','join',code],false),/already used/);
 passed=true;
}catch(error){await writeFile(join(scratch,'PRIVATE-failure.json'),JSON.stringify({phase,error:String(error.stack||error),children:children.map(c=>c.logs())},null,2));console.error(String(error));}
finally{
 for(const c of children)if(c.exitCode===null&&c.signalCode===null)c.kill();
 await Promise.race([Promise.allSettled(children.map(c=>c.result)),new Promise(r=>setTimeout(r,10000))]);
 await writeFile(join(scratch,'results.json'),JSON.stringify({passed,phase},null,2));
}
if(passed)console.log('Invites validation passed.');else{console.error('Invites validation failed at '+phase+'; private evidence: '+scratch);process.exitCode=1;}
