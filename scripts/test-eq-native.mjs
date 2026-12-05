// Separate test-identity EXE, fresh profile, synthetic cached audio, application volume ZERO.
import fs from 'node:fs/promises';
import path from 'node:path';
import assert from 'node:assert/strict';
import {DatabaseSync} from 'node:sqlite';
import {spawn} from 'node:child_process';
const root=path.resolve(import.meta.dirname,'..'),folder=path.join(root,'.tools/native-eq');
const nonce=Date.now().toString(36),profile='eq-qa-'+nonce,data=path.join(folder,'data'),roaming=path.join(data,'roaming.'+profile);
await fs.mkdir(roaming,{recursive:true});await fs.writeFile(path.join(data,'.moved'),'');
const fx={normalize:false,reverb:0,speed:1,crossfade:0};
const eq={enabled:true,preamp:0,gains:Array(10).fill(0),preset:'custom',mode:'parametric',parametric:[{enabled:true,hz:1500,gain:6,q:2}]};
await fs.writeFile(path.join(roaming,'config.json'),JSON.stringify({volume:0,stats_anon:false,autostart_initialized:true,eq_per_device:false,eq,fx}));
const track={id:42,title:'Muted synthetic EQ QA',artist:'Test',user_id:1,duration_ms:60000,artwork_url:null,permalink_url:null,genre:null};
const wav=Buffer.alloc(44+48000*60*4);wav.write('RIFF',0);wav.writeUInt32LE(wav.length-8,4);wav.write('WAVEfmt ',8);
wav.writeUInt32LE(16,16);wav.writeUInt16LE(3,20);wav.writeUInt16LE(1,22);wav.writeUInt32LE(48000,24);wav.writeUInt32LE(192000,28);wav.writeUInt16LE(4,32);wav.writeUInt16LE(32,34);wav.write('data',36);wav.writeUInt32LE(wav.length-44,40);
for(let i=0;i<48000*60;i++)wav.writeFloatLE(0.1*Math.sin(2*Math.PI*1500*i/48000),44+i*4);
const audio=path.join(folder,'synthetic-'+nonce+'.wav');await fs.writeFile(audio,wav);
const db=new DatabaseSync(path.join(roaming,'cache.sqlite3'));db.exec('CREATE TABLE kv(key TEXT PRIMARY KEY,json TEXT NOT NULL,fetched_at INTEGER NOT NULL)');
db.prepare('INSERT INTO kv VALUES(?,?,?)').run('downloads',JSON.stringify([{track,path:audio,at:Math.floor(Date.now()/1000)}]),Math.floor(Date.now()/1000));db.close();
const sleep=ms=>new Promise(r=>setTimeout(r,ms));
async function start(){
 const port=20000+Math.floor(Math.random()*20000),env={...process.env,SCDESK_PROFILE:profile,WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS:'--remote-debugging-port='+port};delete env.SCDESK_APPDATA;
 const child=spawn(path.join(folder,'sc-desk.exe'),[],{env,windowsHide:true,stdio:'ignore'});let exited=false;child.once('exit',()=>exited=true);
 let tab;for(let i=0;i<160;i++){try{tab=(await(await fetch('http://127.0.0.1:'+port+'/json')).json()).find(t=>t.type==='page'&&/tauri\.localhost/.test(t.url));if(tab)break}catch{}await sleep(250)}
 if(!tab){child.kill();throw Error('WebView not ready')}
 const ws=new WebSocket(tab.webSocketDebuggerUrl);await new Promise((r,j)=>{ws.onopen=r;ws.onerror=j});let seq=0;const pending=new Map();
 ws.onmessage=e=>{const m=JSON.parse(e.data);if(m.id){pending.get(m.id)?.(m);pending.delete(m.id)}};
 const evaluate=async expression=>{const id=++seq;let timer;const result=await Promise.race([new Promise(r=>{pending.set(id,r);ws.send(JSON.stringify({id,method:'Runtime.evaluate',params:{expression,awaitPromise:true,returnByValue:true}}))}),new Promise((_,reject)=>{timer=setTimeout(()=>reject(Error('IPC timeout')),15000)})]).finally(()=>{clearTimeout(timer);pending.delete(id)});if(result.error||result.result?.exceptionDetails)throw Error(JSON.stringify(result));return result.result.result.value};
 const invoke=(command,args={})=>evaluate(`window.__TAURI_INTERNALS__.invoke(${JSON.stringify(command)},${JSON.stringify(args)})`);
 let ready=false;
 for(let i=0;i<120;i++){
   try{if(await evaluate("typeof window.__TAURI_INTERNALS__?.invoke === 'function'")){ready=true;break}}catch{}
   await sleep(100);
 }
 if(!ready){ws.close();child.kill();throw Error('Tauri bridge not ready')}
 let closed=false;return{invoke,async close(){if(closed)return;closed=true;try{await evaluate("void window.__TAURI_INTERNALS__.invoke('main_window_close',{quit:true});'sent'")}catch{}ws.close();for(let i=0;i<150&&!exited;i++)await sleep(100);if(!exited){child.kill();throw Error('Test copy did not quit')}}};
}
async function until(fn){for(let i=0;i<200;i++){const value=await fn();if(value)return value;await sleep(100)}throw Error('State transition timeout')}
let app,phase='start';
try{
 app=await start();assert.equal(await app.invoke('app_version'),'1.5.4');
 phase='muted playback';assert.equal((await app.invoke('player_snapshot')).volume,0);
 await app.invoke('player_play_tracks',{tracks:[track],index:0});
 await until(async()=>{const s=await app.invoke('player_snapshot');return s.track?.id===42&&s.playing&&!s.loading&&!s.widget});
 await app.invoke('eq_set',{eq,persist:true});await sleep(100);
 const prepare=async()=>{await app.invoke('eq_comparison_prepare');return until(async()=>{const s=await app.invoke('eq_comparison_get');if(s.phase==='error')throw Error(s.error);return s.phase==='ready'?s:null})};
 phase='matched comparison';let state=await prepare();
 assert(Math.abs(state.matched.original_gain-1)<0.01);assert(Math.abs(state.matched.equalized_gain-0.501187)<0.01);
 const a=state.matched.original_lufs+20*Math.log10(state.matched.original_gain),b=state.matched.equalized_lufs+20*Math.log10(state.matched.equalized_gain);assert(Math.abs(a-b)<0.05);
 assert.equal((await app.invoke('eq_comparison_select',{original:true})).original,true);
 assert.equal((await app.invoke('eq_comparison_select',{original:false})).original,false);
 phase='normal level restored';assert.equal((await app.invoke('eq_comparison_stop')).phase,'off');
 let config=await app.invoke('config_get');assert.equal(config.fx.normalize,false);assert.deepEqual(config.eq,eq);assert.equal(config.volume,0);
 phase='seek invalidates comparison';await prepare();await app.invoke('player_seek',{positionMs:10000});assert.equal((await app.invoke('eq_comparison_get')).phase,'off');
 phase='effect change invalidates comparison';await prepare();await app.invoke('fx_set',{fx:{...fx,reverb:0.1},persist:true});assert.equal((await app.invoke('eq_comparison_get')).phase,'off');
 await app.invoke('fx_set',{fx,persist:true});
 phase='rapid preparation and cancellation';for(let i=0;i<5;i++){await app.invoke('eq_comparison_prepare');await app.invoke('eq_comparison_stop')}
 await sleep(500);assert.equal((await app.invoke('eq_comparison_get')).phase,'off');
 phase='track ending restores normal gain';await app.invoke('player_seek',{positionMs:59000});await prepare();
 await until(async()=>(await app.invoke('eq_comparison_get')).phase==='off');
 config=await app.invoke('config_get');assert.deepEqual(config.eq,eq);assert.equal(config.fx.normalize,false);assert.equal(config.volume,0);
 phase='quit';await app.close();app=null;
 console.log('Native EQ passed: cached offline audio at zero volume, real LUFS matching, A/B, stop, seek/FX reset, rapid cancellation and unchanged saved settings.');
}catch(error){console.error('Failure during',phase,error);throw error}finally{if(app)try{await app.close()}catch(error){console.error('Cleanup:',error.message)}}
