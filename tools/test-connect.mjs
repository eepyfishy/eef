// "Connect from anywhere" with the real programs (docs/CONNECT.md): a
// coordinator with an eef node beside it, a joining eef node that can reach
// none of the invite's addresses, and the eef.connect module that comes with
// eefn, on from the start on both PCs.
// Uses a private lookup network, nothing on the internet.
//   EEF_TEST_CONNECT_DIR  built eef-connect programs (default: its target/debug)
// To run the two PCs in network namespaces behind simulated routers:
//   EEF_TEST_HOST_PREFIX, EEF_TEST_GUEST_PREFIX, EEF_TEST_LOOKUP_PREFIX
//   commands put before each program, and EEF_TEST_LOOKUP_ADDRESS.
import assert from 'node:assert/strict';
import {copyFile,readFile,writeFile,mkdtemp,mkdir} from 'node:fs/promises';
import {join,resolve} from 'node:path';
import {spawn} from 'node:child_process';
import {createServer} from 'node:net';
import {randomUUID,randomBytes} from 'node:crypto';
import {readLoopbackCoordinatorTemplate,coordinatorTemplatePorts} from './local-test-network.mjs';
const root=resolve(import.meta.dirname,'..'),bin=resolve(process.env.EEF_TEST_BINARY_DIR||join(root,'target/debug'));
await mkdir(join(root,'.validation'),{recursive:true});
const scratch=await mkdtemp(join(root,'.validation','connect-')),children=[],used=new Set();
const exe=process.platform==='win32'?'.exe':'';
const env={...process.env,APPDATA:join(scratch,'appdata'),LOCALAPPDATA:join(scratch,'localappdata'),EEF_NODE_PSK:'',EEF_DISCOVERY_DIR:join(scratch,'discovery'),
 HTTP_PROXY:'',HTTPS_PROXY:'',ALL_PROXY:'',http_proxy:'',https_proxy:'',all_proxy:'',NO_PROXY:'127.0.0.1,localhost,::1',no_proxy:'127.0.0.1,localhost,::1'};
let phase='startup',passed=false;
const connectDir=resolve(process.env.EEF_TEST_CONNECT_DIR||join(root,'crates/eef-connect/target/debug'));
const prefix=name=>(process.env['EEF_TEST_'+name+'_PREFIX']||'').split(' ').filter(Boolean);
// Each PC has its own user folders, so the programs on it find each other only.
const pc=name=>({prefix:prefix(name),env:{...env,APPDATA:join(scratch,name,'appdata'),LOCALAPPDATA:join(scratch,name,'localappdata'),EEF_DISCOVERY_DIR:join(scratch,name,'discovery')}});
const HOST=pc('HOST'),GUEST=pc('GUEST');
function spawnOn(place,file,args,extra={},input=null){
 const [command,...rest]=[...place.prefix,file,...args];
 const child=spawn(command,rest,{cwd:root,env:{...place.env,...extra},windowsHide:true,stdio:[input===null?'ignore':'pipe','pipe','pipe']});
 if(input!==null&&input!=='hold'){child.stdin.on('error',()=>{});child.stdin.end(input);}
 let out='',err='';child.stdout.on('data',b=>out=(out+b).slice(-1048576));child.stderr.on('data',b=>err=(err+b).slice(-1048576));
 child.logs=()=>({out,err});child.result=new Promise((yes,no)=>{child.once('error',no);child.once('close',code=>yes({code,out,err}));});child.result.catch(()=>{});children.push(child);return child;}
const launch=(place,name,file,args,extra={},input=null)=>spawnOn(place,join(name==='eefn'?join(scratch,'app'):bin,name+exe),['--config',file,...args],extra,input);
async function cli(place,name,file,args,success=true,input=null){
 const child=launch(place,name,file,args,{},input),timer=setTimeout(()=>child.kill(),200000);
 try{const result=await child.result;assert.equal(result.code,success?0:1,name+' '+args.slice(0,2).join(' ')+' status '+result.err.slice(-300));return success?(result.out.trim().startsWith('{')?JSON.parse(result.out):result.out):result.out+result.err;}finally{clearTimeout(timer);}}
async function until(read,label){const end=Date.now()+45000;while(Date.now()<end){try{if(await read())return;}catch{}await new Promise(r=>setTimeout(r,150));}throw Error('Timeout: '+label);}
async function port(){for(let i=0;i<32;i++){const s=createServer();await new Promise((yes,no)=>{s.once('error',no);s.listen(0,'127.0.0.1',yes);});const p=s.address().port;await new Promise(r=>s.close(r));if(!used.has(p)){used.add(p);return p;}}throw Error('No distinct fixture port');}
function step(next){phase=next;console.log('Connect fixture: '+phase);}
try{
 const archive=join(scratch,'eef.connect-module.zip');
 const packed=spawnOn({prefix:[],env},process.execPath,[join(root,'tools/build-connect-module.mjs'),join(connectDir,'eef-connect'+exe),archive]);
 assert.equal((await packed.result).code,0,packed.logs().err);const {version,sha256}=JSON.parse(packed.logs().out);
 // eefn as its installer leaves it: with the module beside it, and pinned.
 const app=join(scratch,'app');await mkdir(join(app,'shipped-modules'),{recursive:true});
 await copyFile(join(bin,'eefn'+exe),join(app,'eefn'+exe));await copyFile(archive,join(app,'shipped-modules','eef.connect-module.zip'));
 await writeFile(join(app,'module-pins.json'),JSON.stringify({schema_version:1,modules:{'eef.connect':{version,sha256}}}));
 const lookup=spawnOn({prefix:prefix('LOOKUP'),env},join(connectDir,'examples','lookup-network'+exe),[process.env.EEF_TEST_LOOKUP_ADDRESS||'127.0.0.1'],{},'hold');
 await until(()=>lookup.logs().out.includes('\n'),'lookup network');
 const settings=join(scratch,'connect-settings.json');await writeFile(settings,JSON.stringify({bootstrap:JSON.parse(lookup.logs().out)}));
 const web=await port(),gateway=await port(),ownerFile=join(scratch,'eef.yaml');
 await writeFile(ownerFile,coordinatorTemplatePorts(await readLoopbackCoordinatorTemplate(),web,gateway).replace('policy: prompt','policy: off'));
 const owner=(args,success=true)=>cli(HOST,'eef',ownerFile,args,success);
 async function node(place,label,module){
  const id=label+'-'+randomUUID(),file=join(scratch,label,'node.json'),apiPort=await port(),value=JSON.parse(await readFile(join(root,'config/node.example.json'),'utf8'));
  Object.assign(value,{node_id:id,name:label,auto_local:false,local_pairing:false,psk:'',endpoints:[],connection_enabled:true,heartbeat_seconds:0.5,
   update:{policy:'off'},dashboard:{enabled:true,ui_enabled:false,host:'127.0.0.1',port:apiPort},models:{provider:'llamacpp',llamacpp:{slots:[]}}});
  await mkdir(join(scratch,label),{recursive:true});await writeFile(file,JSON.stringify(value));
  const run=(args,success=true,input=null)=>cli(place,'eefn',file,args,success,input);
  const listed=(await run(['modules','list'])).modules.find(m=>m.id==='eef.connect');assert(listed.enabled&&!listed.needs_full_access,'the helper is on from the start');
  if(module)await run(['modules','service-settings','eef.connect',settings]);else await run(['modules','disable','eef.connect']);
  const self={id,file,run,start:()=>self.process=launch(place,'eefn',file,['--no-ui']),
   log:()=>readFile(join(scratch,label,'module-data','eef.connect','service.log'),'utf8')};
  self.start();
  await until(()=>/listening/.test(self.process.logs().out+self.process.logs().err),label+' started');
  return self;
 }
 const connected=async count=>(await owner(['diagnostics'])).registered_node_count===count;
 const helper=async(target)=>JSON.parse((await spawnHelper(target)));
 async function spawnHelper(target){
  const folder=join(scratch,target,'module-data','eef.connect');
  const child=spawnOn(target==='home'?HOST:GUEST,join(connectDir,'eef-connect'+exe),['list','--data',folder]);const result=await child.result;assert.equal(result.code,0);return result.out;}
 const [home,friend,plain]=await Promise.all([node(HOST,'home',true),node(GUEST,'friend',true),node(GUEST,'plain',false)]);
 const startOwner=()=>launch(HOST,'eef',ownerFile,['--database',join(scratch,'jobs.db'),'--no-brain','--no-ui'],{EEF_NODE_PSK:randomBytes(24).toString('hex')});
 let coordinator=startOwner();
 await until(async()=>(await owner(['diagnostics'])).initialized,'coordinator');
 // Nobody uses the helper yet, so it opens no port and says nothing.
 for(const place of [home,friend]){await until(()=>place.log().then(()=>true),'the helper started');assert.equal((await place.log()).trim(),'','the helper sleeps');}
 // Nothing answers at this address, as when both PCs are behind home routers.
 // With 127.0.0.1 alone the invite would be for this PC, without the helper.
 const create=(...more)=>owner(['invites','create','--address','127.0.0.2:1',...more]);
 step('cancel');
 const unused=await create();assert.equal(unused.connect_from_anywhere,true);
 await until(async()=>(await helper('home')).some(p=>p.name===unused.created.invite_id),'the helper expects the invited PC');
 await owner(['invites','cancel','--id',unused.created.invite_id]);
 await until(async()=>(await helper('home')).length===0,'a cancelled invite leaves the helper');
 step('join');
 const invite=await create(),decoded=JSON.parse(Buffer.from(invite.code,'base64'));
 assert.match(decoded.connect.id,/^[0-9a-f]{64}$/);
 let began=Date.now();
 const joined=await friend.run(['connection','join'],true,invite.code);
 console.log('Joined after '+((Date.now()-began)/1000).toFixed(1)+' s');
 assert.equal(joined.through_connect_helper,true);
 assert.deepEqual(JSON.parse(await readFile(friend.file,'utf8')).endpoints.map(e=>e.address),['127.0.0.2:1'],'the helper port is not saved');
 await until(()=>connected(1),'connected through the helper');
 console.log('Connected after '+((Date.now()-began)/1000).toFixed(1)+' s');
 for(const place of ['home','friend'])await until(async()=>{const [p,...rest]=await helper(place);return !rest.length&&p.name===decoded.invite_id&&p.id&&p.expires_ms===null;},place+' keeps the pairing');
 step('restarts');
 const runtime=(await owner(['diagnostics'])).runtime_id;
 await owner(['restart']);await until(async()=>(await owner(['diagnostics'])).runtime_id!==runtime,'coordinator restart');
 await until(()=>connected(1),'back after the coordinator restarted');
 friend.process.kill();await friend.process.result;await until(()=>connected(0),'the joined PC stopped');
 friend.start();await until(()=>connected(1),'back after the joined PC restarted');
 step('without the module');
 const second=await create();
 assert.match(await plain.run(['connection','join',second.code],false),/eef\.connect/);
 step('remove');
 await owner(['credentials','revoke','--node',friend.id]);
 await until(()=>connected(0),'removed at once');
 await until(async()=>(await helper('home')).every(p=>p.name===second.created.invite_id),'the helper drops the removed PC');
 step('rejoin');
 const back=await create('--node',friend.id,'--rejoin','--owned');
 began=Date.now();
 assert.equal((await friend.run(['connection','join','--replace'],true,back.code)).through_connect_helper,true);
 await until(()=>connected(1),'back in');
 console.log('Rejoined after '+((Date.now()-began)/1000).toFixed(1)+' s');
 assert.equal((await helper('friend')).length,1,'the old pairing is gone');
 step('several');
 // One invite, two more PCs: each ends with a pairing of its own.
 const shared=await create('--uses','3'),sharedId=shared.created.invite_id;
 const more=await Promise.all([node(GUEST,'third',true),node(GUEST,'fourth',true)]);
 for(const pc of more){began=Date.now();assert.equal((await pc.run(['connection','join'],true,shared.code)).through_connect_helper,true);console.log('One of several joined after '+((Date.now()-began)/1000).toFixed(1)+' s');}
 await until(()=>connected(3),'both are in');
 await until(async()=>{const places=await helper('home'),own=n=>places.find(p=>p.name===sharedId+'-'+n);return [1,2].every(n=>own(n)?.id&&own(n).expires_ms===null)&&places.some(p=>p.name===sharedId&&!p.id);},'two pairings of their own, and room for the next');
 for(const place of ['third','fourth'])await until(async()=>{const [p,...rest]=await helper(place);return !rest.length&&p.name===sharedId&&p.expires_ms===null;},place+' keeps the pairing');
 // The same invite once more, on a PC that is in already: refused, and its
 // pairing still works afterwards.
 assert.match(await more[1].run(['connection','join','--replace'],false,shared.code),/already used|already knows an eef node/);
 assert.deepEqual((await helper('fourth')).map(p=>[p.name,p.expires_ms]),[[sharedId,null]],'a refused try leaves the pairing alone');
 more[1].process.kill();await more[1].process.result;await until(()=>connected(2),'the refused one stopped');
 more[1].start();await until(()=>connected(3),'the refused one is back with its old pairing');
 more[0].process.kill();await more[0].process.result;await until(()=>connected(2),'one of them stopped');
 more[0].start();await until(()=>connected(3),'back with its own secret');
 await owner(['credentials','revoke','--node',more[0].id]);
 assert.equal((await owner(['invites','show'])).invites.find(i=>i.invite_id===sharedId).state,'cancelled','a removed PC cannot come back with the same code');
 await until(()=>connected(2),'only that one is removed');
 await owner(['credentials','revoke','--node',more[1].id]);await until(()=>connected(1),'both are gone');
 await until(async()=>!(await helper('home')).some(p=>p.name.startsWith(sharedId)),'the helper drops them');
 for(const pc of more){pc.process.kill();await pc.process.result;}
 step('eef is off');
 // Another program may get eef's old port. No joined PC may reach it.
 await owner(['invites','cancel','--id',second.created.invite_id]);
 coordinator.kill();await coordinator.result;
 const other=spawnOn(HOST,process.execPath,['-e',"const s=require('net').createServer(c=>{console.log('hit');c.destroy()});s.listen(0,'127.0.0.1',()=>console.log('port '+s.address().port))"]);
 await until(()=>/port \d+/.test(other.logs().out),'other program');
 const setTarget=spawnOn(HOST,join(connectDir,'eef-connect'+exe),['target','--data',join(scratch,'home','module-data','eef.connect'),'127.0.0.1:'+other.logs().out.match(/port (\d+)/)[1]]);
 assert.equal((await setTarget.result).code,0);
 await new Promise(r=>setTimeout(r,15000));
 assert(!other.logs().out.includes('hit'),'a joined PC reached another program on the coordinator PC');
 other.kill();
 coordinator=startOwner();await until(()=>connected(1),'back once eef runs again');
 step('removed while the helper is off');
 await home.run(['modules','disable','eef.connect']);await until(()=>connected(0),'no way in without the helper');
 await owner(['credentials','revoke','--node',friend.id]);
 coordinator.kill();await coordinator.result;coordinator=startOwner();
 await until(async()=>(await owner(['diagnostics'])).initialized,'coordinator again');
 await home.run(['modules','enable','eef.connect']);
 await until(async()=>(await helper('home')).length===0,'the helper drops a PC removed meanwhile');
 for(const place of [home,friend]){const log=await place.log().catch(()=>'');for(const code of [decoded.secret,JSON.parse(Buffer.from(back.code,'base64')).secret])assert(!log.includes(code));}
 passed=true;
}catch(error){
 // What the helpers and programs said, without addresses, keys or folders.
 const clean=text=>text.replace(/\x1b\[[0-9;]*m/g,'').replaceAll(scratch,'<test>').replace(/(\d{1,3}\.){3}\d{1,3}(:\d+)?/g,'<ip>').replace(/\[?[0-9a-f]*:[0-9a-f:]*:[0-9a-f]*\]?(:\d+)?/gi,m=>!/\d/.test(m)||/^\d\d:\d\d:\d\d$/.test(m)?m:'<ip6>').replace(/[0-9a-zA-Z+/=]{33,}/g,'<key>');
 for(const label of ['home','friend','third','fourth'])for(const file of ['module-data/eef.connect/service.log','module-services.json'])console.error('--- '+label+' '+file+'\n'+clean(await readFile(join(scratch,label,file),'utf8').catch(e=>String(e.code))).replace(/^(.*)\n(?:\1\n)+/gm,(all,line)=>line+' x'+(all.split('\n').length-1)+'\n').slice(-4000));
 for(const child of children){const lines=clean(child.logs().err).split('\n').filter(line=>/WARN|ERROR/.test(line)).slice(-12);if(lines.length)console.error('--- a program\n'+lines.join('\n').slice(-3000));}
 await writeFile(join(scratch,'PRIVATE-failure.json'),JSON.stringify({phase,error:String(error.stack||error),children:children.map(c=>c.logs())},null,2));console.error(String(error));}
finally{
 for(const c of children)if(c.exitCode===null&&c.signalCode===null)c.kill();
 await Promise.race([Promise.allSettled(children.map(c=>c.result)),new Promise(r=>setTimeout(r,10000))]);
 await writeFile(join(scratch,'results.json'),JSON.stringify({passed,phase},null,2));
}
if(passed)console.log('Connect validation passed.');else{console.error('Connect validation failed at '+phase+'; private evidence: '+scratch);process.exitCode=1;}
