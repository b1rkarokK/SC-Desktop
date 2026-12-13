import assert from 'node:assert/strict';
import {randomBytes} from 'node:crypto';
const first='https://sc-desk-sync.sc-desk-sync.workers.dev';
const second=process.env.SECOND_RELAY||'https://sc-desk-entry.pages.dev';
const health=await fetch(`${second}/health`,{signal:AbortSignal.timeout(12000)});
assert.equal(health.status,200);assert.equal(await health.text(),'sc-desk-sync ok');
const channel=`pr-${randomBytes(12).toString('hex')}`;
const sockets=[];
try{
  async function connect(base){return new Promise((resolve,reject)=>{
    const socket=new WebSocket(`${base.replace('https:','wss:')}/ch/${channel}?since=0`);sockets.push(socket);
    const timer=setTimeout(()=>reject(Error('Relay handshake timed out')),12000);
    socket.addEventListener('error',()=>{clearTimeout(timer);reject(Error('Relay connection failed'))},{once:true});
    socket.addEventListener('message',function hello(event){const value=JSON.parse(event.data);if(value.t==='hello'){clearTimeout(timer);socket.removeEventListener('message',hello);resolve(socket);}});
  });}
  const [a,b]=await Promise.all([connect(first),connect(second)]);
  function expect(socket,blob){return new Promise((resolve,reject)=>{
    const timer=setTimeout(()=>reject(Error('Cross-entry delivery timed out')),5000);
    socket.addEventListener('message',function receive(event){const value=JSON.parse(event.data);if(value.t==='msg'&&value.blob===blob){clearTimeout(timer);socket.removeEventListener('message',receive);resolve();}});
  });}
  const fromA=expect(b,'synthetic-entry-a');a.send(JSON.stringify({t:'send',blob:'synthetic-entry-a',keep:false}));await fromA;
  const fromB=expect(a,'synthetic-entry-b');b.send(JSON.stringify({t:'send',blob:'synthetic-entry-b',keep:false}));await fromB;
  console.log('Live alternate entry: HTTPS 200; WebSocket delivery confirmed in both directions.');
}finally{for(const socket of sockets)socket.close();}
