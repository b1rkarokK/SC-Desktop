// Run against a separately built test-identity EXE in .tools/native-downloads.
// Fresh profile/keyring namespace: never opens the installed app or its account.
import fs from 'node:fs/promises';
import path from 'node:path';
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { DatabaseSync } from 'node:sqlite';
import { spawn } from 'node:child_process';
const root=path.resolve(import.meta.dirname,'..');
const folder=path.join(root,'.tools/native-downloads');
const exe=path.join(folder,'sc-desk.exe');
const nonce=Date.now().toString(36);
const profile='downloads-qa-'+nonce;
const data=path.join(folder,'data');
const roaming=path.join(data,'roaming.'+profile);
const music=path.join(folder,'music-'+nonce);
await fs.mkdir(roaming,{recursive:true});await fs.mkdir(path.join(music,'.scdesk-parts'),{recursive:true});
await fs.writeFile(path.join(data,'.moved'),'');
await fs.writeFile(path.join(roaming,'config.json'),JSON.stringify({volume:0,stats_anon:false,autostart_initialized:true,ui:{telemetry:false}}));
const track=id=>({id,title:'Queue QA '+id,artist:'Test',user_id:1,duration_ms:1000,artwork_url:null,permalink_url:null,genre:null});
const jobs=[1,2,3,5].map(id=>({id,track:track(id),directory:music,status:id===1?'downloading':id===2?'queued':'paused',progress:{completed:id<=2?1:0,total:id<=2?2:0,bytes:id<=2?6:0},error:null}));
for(const id of [1,2]) {
 const bytes=Buffer.from('keepme');
 await fs.writeFile(path.join(music,'.scdesk-parts',id+'.part'),bytes);
 await fs.writeFile(path.join(music,'.scdesk-parts',id+'.json'),JSON.stringify({signature:'fixture',progress:jobs.find(j=>j.id===id).progress,checksum:createHash('sha256').update(bytes).digest('hex')}));
}
await fs.writeFile(path.join(music,'unrelated.mp3'),'user file');
const db=new DatabaseSync(path.join(roaming,'cache.sqlite3'));
db.exec('CREATE TABLE kv (key TEXT PRIMARY KEY,json TEXT NOT NULL,fetched_at INTEGER NOT NULL)');
db.prepare('INSERT INTO kv VALUES (?,?,?)').run('downloads:queue:v1',JSON.stringify(jobs),Math.floor(Date.now()/1000));
db.close();
const sleep=ms=>new Promise(r=>setTimeout(r,ms));let nextPort=18000+Math.floor(Math.random()*20000);
async function start(){
 const port=nextPort++;const env={...process.env,SCDESK_PROFILE:profile,WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS:'--remote-debugging-port='+port};delete env.SCDESK_APPDATA;
 const child=spawn(exe,[],{env,windowsHide:true,stdio:'ignore'});let exited=false;child.once('exit',()=>exited=true);
 let tab;
 for(let i=0;i<120;i++){try{const tabs=await(await fetch('http://127.0.0.1:'+port+'/json')).json();tab=tabs.find(t=>t.type==='page'&&/tauri\.localhost/.test(t.url));if(tab)break;}catch{}await sleep(250);}
 if(!tab){child.kill();throw Error('Native WebView not ready');}
 const ws=new WebSocket(tab.webSocketDebuggerUrl);await new Promise((r,j)=>{ws.onopen=r;ws.onerror=j;});let seq=0;const pending=new Map();
 ws.onmessage=e=>{const m=JSON.parse(e.data);if(m.id){pending.get(m.id)?.(m);pending.delete(m.id);}};
 const evalJs=async expression=>{const id=++seq;const res=await Promise.race([new Promise(r=>{pending.set(id,r);ws.send(JSON.stringify({id,method:'Runtime.evaluate',params:{expression,awaitPromise:true,returnByValue:true}}));}),sleep(10000).then(()=>{throw Error('IPC timeout')})]);if(res.result?.exceptionDetails||res.error)throw Error(JSON.stringify(res));return res.result.result.value;};
 const invoke=(cmd,args={})=>evalJs(`window.__TAURI_INTERNALS__.invoke(${JSON.stringify(cmd)},${JSON.stringify(args)})`);
 // A WebView target can appear before the Tauri bridge is ready on a cold start.
 for(let i=0;i<20;i++) {
   try { if(await evalJs("typeof window.__TAURI_INTERNALS__?.invoke === 'function'"))break; }
   catch{} await sleep(100);
 }
 let closed=false;
 return {invoke,async close(){if(closed)return;closed=true;try{await evalJs("void window.__TAURI_INTERNALS__.invoke('main_window_close',{quit:true});'sent'");}catch{}ws.close();for(let i=0;i<100&&!exited;i++)await sleep(100);if(!exited){child.kill();throw Error('Explicit quit did not finish');}}};
}
async function until(fn){for(let i=0;i<80;i++){const value=await fn();if(value)return value;await sleep(100);}throw Error('Queue transition timeout');}
let app;let phase='first start';
try {
 app=await start();phase='version';assert.equal(await app.invoke('app_version'),'1.5.4');
 phase='restored queue';
 let q=await app.invoke('downloads_queue');assert.equal(q.length,4);assert(q.every(j=>j.status==='paused'));
 assert.equal(q.find(j=>j.id===2).progress.bytes,6);
 phase='remove partial';await app.invoke('download_queue_action',{trackId:1,operation:'remove'});
 await until(async()=>!(await app.invoke('downloads_queue')).some(j=>j.id===1));
 await assert.rejects(fs.stat(path.join(music,'.scdesk-parts/1.part')),e=>e.code==='ENOENT');
 assert.equal(await fs.readFile(path.join(music,'.scdesk-parts/2.part'),'utf8'),'keepme');
 phase='retry without credentials';await app.invoke('download_queue_action',{trackId:3,operation:'resume'});
 await until(async()=>{const j=(await app.invoke('downloads_queue')).find(j=>j.id===3);return j?.status==='failed'&&j.error?.includes('Сначала войдите');});
 phase='deduplication';assert.equal(await app.invoke('download_many',{tracks:[track(4),track(4)]}),1);
 await until(async()=>(await app.invoke('downloads_queue')).find(j=>j.id===4)?.status==='failed');
 q=await app.invoke('downloads_queue');assert.equal(q.filter(j=>j.id===4).length,1);
 phase='invalid operation';await assert.rejects(app.invoke('download_queue_action',{trackId:2,operation:'invalid'}));
 phase='first quit';await app.close();app=null;
 phase='second start';app=await start();q=await app.invoke('downloads_queue');
 assert.equal(q.find(j=>j.id===2).status,'paused');assert.equal(q.find(j=>j.id===2).progress.bytes,6);
 assert.equal(q.find(j=>j.id===3).status,'failed');assert.equal(q.find(j=>j.id===4).status,'failed');
 assert.equal(await fs.readFile(path.join(music,'.scdesk-parts/2.part'),'utf8'),'keepme');
 phase='remove all';await app.invoke('download_queue_action',{trackId:null,operation:'remove'});
 await until(async()=>(await app.invoke('downloads_queue')).length===0);
 await assert.rejects(fs.stat(path.join(music,'.scdesk-parts/2.part')),e=>e.code==='ENOENT');
 assert.equal(await fs.readFile(path.join(music,'unrelated.mp3'),'utf8'),'user file');
 phase='second quit';await app.close();app=null;
 console.log('Native downloads passed: restart paused, retained partial data, safe discard, deduplication, durable failures, retry and validation. No SoundCloud credentials or audio devices used.');
}catch(e){console.error('Failure during',phase,e);throw e;}finally{if(app)try{await app.close();}catch(e){console.error('Cleanup:',e.message);}}
