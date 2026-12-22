// Packs a built eef-connect program as the eef.connect module archive
// (docs/CONNECT.md) and prints its index entry. Usage:
//   node tools/build-connect-module.mjs <program> <archive.zip>
import {readFile,writeFile} from 'node:fs/promises';
import {basename,extname,join,resolve} from 'node:path';
import {createHash} from 'node:crypto';
import {deflateRawSync,crc32} from 'node:zlib';
const [program,archive]=process.argv.slice(2);
if(!program||!archive)throw Error('usage: build-connect-module.mjs <program> <archive.zip>');
const root=resolve(import.meta.dirname,'..');
const version=text=>text.match(/^version\s*=\s*"([^"]+)"/m)[1];
const command='bin/eef-connect'+extname(program);
const manifest={schema_version:1,id:'eef.connect',version:version(await readFile(join(root,'crates/eef-connect/Cargo.toml'),'utf8')),kind:'runtime',
 description:'Connects PCs on different home networks without router settings',min_engine:version(await readFile(join(root,'Cargo.toml'),'utf8')),requires:[],
 service:{command,args:['run','--data','{data}','--settings','{settings}'],restart:'always',endpoint:true}};
const files=[['module.json',Buffer.from(JSON.stringify(manifest,null,2)),0o100644],[command,await readFile(program),0o100755],
 ['LICENSE',await readFile(join(root,'LICENSE')),0o100644]];
// A plain zip with a fixed date, so the same program gives the same archive.
const parts=[],directory=[];let offset=0;
for(const [name,data,mode] of files){
 const label=Buffer.from(name),packed=deflateRawSync(data,{level:9}),common=Buffer.alloc(26);
 common.writeUInt16LE(20,0);common.writeUInt16LE(8,4);common.writeUInt16LE(0x21,8);common.writeUInt32LE(crc32(data),10);
 common.writeUInt32LE(packed.length,14);common.writeUInt32LE(data.length,18);common.writeUInt16LE(label.length,22);
 const local=Buffer.concat([Buffer.from([0x50,0x4b,3,4]),common,label,packed]);
 const tail=Buffer.alloc(14);tail.writeUInt32LE((mode<<16)>>>0,6);tail.writeUInt32LE(offset,10);
 directory.push(Buffer.concat([Buffer.from([0x50,0x4b,1,2,20,3]),common,tail,label]));
 parts.push(local);offset+=local.length;
}
const central=Buffer.concat(directory),end=Buffer.alloc(22);
end.writeUInt32LE(0x06054b50,0);end.writeUInt16LE(files.length,8);end.writeUInt16LE(files.length,10);
end.writeUInt32LE(central.length,12);end.writeUInt32LE(offset,16);
const bytes=Buffer.concat([...parts,central,end]);
await writeFile(archive,bytes);
console.log(JSON.stringify({id:manifest.id,version:manifest.version,kind:manifest.kind,description:manifest.description,min_engine:manifest.min_engine,
 requires:[],file:basename(archive),sha256:createHash('sha256').update(bytes).digest('hex'),size:bytes.length}));
