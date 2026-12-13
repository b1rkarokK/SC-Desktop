import assert from 'node:assert/strict';
import WebSocket from 'ws';
import {createStandby} from './index.mjs';
const active=[];
async function app(options){const a=createStandby(options);await new Promise(r=>a.server.listen(0,'127.0.0.1',r));active.push(a);return `http://127.0.0.1:${a.server.address().port}`;}
async function connect(base,channel,since=0){return new Promise((resolve,reject)=>{
  const ws=new WebSocket(`${base.replace('http:','ws:')}/ch/${channel}?since=${since}`),messages=[];
  const timeout=setTimeout(()=>reject(Error('missing relay hello')),5000);
  ws.on('error',()=>{clearTimeout(timeout);reject(Error('websocket rejected'));});
  ws.on('message',data=>{const m=JSON.parse(data.toString());messages.push(m);if(m.t==='hello'){clearTimeout(timeout);resolve({ws,messages});}});
});}
const sleep=ms=>new Promise(r=>setTimeout(r,ms));
try{
  const base=await app({upstreams:[]}),channel='pr-0123456789abcdef';
  assert.equal((await fetch(`${base}/health`)).status,200);
  const a=await connect(base,channel),b=await connect(base,channel);
  assert.ok(a.messages[0].epoch.startsWith('standby-'));
  const wire={t:'send',blob:'opaque-pairing',id:'test-id',dedupe:true,keep:true};
  a.ws.send(JSON.stringify(wire));await sleep(80);a.ws.send(JSON.stringify(wire));await sleep(80);
  assert.equal(b.messages.filter(m=>m.blob==='opaque-pairing').length,1);
  assert.equal(a.messages.filter(m=>m.id==='test-id').length,2);
  const late=await connect(base,channel);await sleep(30);assert.equal(late.messages.filter(m=>m.blob==='opaque-pairing').length,1);
  const cursor=b.messages.find(m=>m.blob==='opaque-pairing').seq;
  const back=await connect(base,channel,cursor);await sleep(30);assert.equal(back.messages.length,1);
  await assert.rejects(connect(base,'account-0123456789abcdef'));
  const gateway=await app({upstreams:[base]});
  const proxied=await connect(gateway,channel);await sleep(30);
  assert.equal(proxied.messages[0].epoch,a.messages[0].epoch,'proxy forwards the original hello/epoch');
  assert.ok(proxied.messages.some(m=>m.blob==='opaque-pairing'),'proxy preserves the retained backlog');
  console.log('Standby relay: 9 checks passed');
}finally{for(const a of active.reverse())await a.close();}
