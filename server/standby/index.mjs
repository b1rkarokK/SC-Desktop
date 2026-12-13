import http from 'node:http';
import {randomUUID} from 'node:crypto';
import {pathToFileURL} from 'node:url';
import WebSocket,{WebSocketServer} from 'ws';

const MAX=400*1024,MAX_HISTORY=2*1024*1024;
/** Fixed destinations only. Payloads are opaque application ciphertext. */
export function createStandby({upstreams=['https://sc-desk-sync.sc-desk-sync.workers.dev','https://sc-desk-entry.pages.dev']}={}){
  const hubs=new Map(),peers=new Set(),pending=new Set(),liveUpstreams=new Set(),epoch=`standby-${randomUUID()}`;
  const sockets=new WebSocketServer({noServer:true,maxPayload:MAX,perMessageDeflate:false});
  async function upstream(path){
    for(const base of upstreams){
      try{return await new Promise((resolve,reject)=>{
        const ws=new WebSocket(`${base.replace(/^http/,'ws')}${path}`,{maxPayload:MAX,perMessageDeflate:false,handshakeTimeout:3000});pending.add(ws);
        ws.staged=[];let stagedBytes=0;ws.stage=(data,binary)=>{stagedBytes+=data.length;if(stagedBytes>MAX_HISTORY){ws.terminate();return;}ws.staged.push([data,binary]);};ws.on('message',ws.stage);
        const timer=setTimeout(()=>{ws.terminate();reject(Error('timeout'));},3500);
        ws.once('error',()=>{clearTimeout(timer);pending.delete(ws);reject(Error('upstream unavailable'));});
        ws.once('open',()=>{clearTimeout(timer);pending.delete(ws);liveUpstreams.add(ws);ws.once('close',()=>liveUpstreams.delete(ws));resolve(ws);});
      });}catch{}
    }
    return null;
  }
  const server=http.createServer(async(req,res)=>{
    const url=new URL(req.url,'http://localhost');
    if(url.pathname==='/'||url.pathname==='/health'){res.writeHead(200,{'content-type':'text/plain','cache-control':'no-store'});res.end('sc-desk-sync ok');return;}
    if(!/^\/dir(?:\/[a-f0-9]{16,64})?$/.test(url.pathname)&&!/^\/stat(?:\/summary)?$/.test(url.pathname)){res.writeHead(404);res.end();return;}
    const chunks=[];let size=0;
    for await(const chunk of req){size+=chunk.length;if(size>MAX){res.writeHead(413);res.end();return;}chunks.push(chunk);}
    for(const base of upstreams){try{
      const response=await fetch(`${base}${url.pathname}${url.search}`,{method:req.method,body:['GET','HEAD'].includes(req.method)?undefined:Buffer.concat(chunks),headers:{'content-type':req.headers['content-type']||'application/json'},signal:AbortSignal.timeout(4000)});
      res.writeHead(response.status,{'content-type':response.headers.get('content-type')||'application/json','cache-control':'no-store'});res.end(Buffer.from(await response.arrayBuffer()));return;
    }catch{}}
    res.writeHead(503);res.end('upstream unavailable');
  });
  server.headersTimeout=10000;server.requestTimeout=15000;
  function local(ws,id,since){
    let hub=hubs.get(id);
    if(!hub){if(hubs.size>=64){ws.close(1013,'busy');return;}hub={peers:new Set(),log:[],head:0,bytes:0,receipts:new Map(),seen:Date.now()};hubs.set(id,hub);}
    if(hub.peers.size>=32){ws.close(1013,'busy');return;}
    hub.peers.add(ws);hub.seen=Date.now();
    const backlog=hub.log.filter(m=>m.seq>since).slice(0,500);
    ws.send(JSON.stringify({t:'hello',head:hub.head,more:backlog.length===500,peers:hub.peers.size,epoch}));
    for(const message of backlog)ws.send(JSON.stringify(message));
    ws.on('message',(data,binary)=>{
      if(binary||data.length>MAX)return;
      let m;try{m=JSON.parse(data.toString());}catch{return;}
      if(m.t==='ping'){ws.send('{"t":"pong"}');return;}
      if(m.t!=='send'||typeof m.blob!=='string')return;
      const ts=Date.now(),id=typeof m.id==='string'?m.id.slice(0,40):undefined;
      const dedupe=id&&(m.dedupe===true||/^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/i.test(id));
      for(const [key,r]of hub.receipts)if(ts-r.ts>120000)hub.receipts.delete(key);
      const old=dedupe?hub.receipts.get(id):undefined;
      if(old){ws.send(JSON.stringify({t:'msg',seq:old.seq,ts,blob:m.blob,keep:!!m.keep,id}));return;}
      const message={t:'msg',seq:m.keep?++hub.head:0,ts,blob:m.blob,keep:!!m.keep,id};
      if(dedupe){hub.receipts.set(id,{ts,seq:message.seq});while(hub.receipts.size>1024)hub.receipts.delete(hub.receipts.keys().next().value);}
      if(m.keep){hub.log.push(message);hub.bytes+=m.blob.length;while(hub.log.length>2000||hub.bytes>MAX_HISTORY){hub.bytes-=hub.log.shift().blob.length;}}
      for(const peer of hub.peers)if(peer.readyState===WebSocket.OPEN&&peer.bufferedAmount<MAX_HISTORY)peer.send(JSON.stringify(message));
      hub.seen=ts;
    });
    ws.on('close',()=>{hub.peers.delete(ws);hub.seen=Date.now();});
  }
  server.on('upgrade',async(req,socket,head)=>{
    const url=new URL(req.url,'http://localhost'),match=/^\/ch\/([A-Za-z0-9_-]{16,64})$/.exec(url.pathname);
    if(!match||peers.size+pending.size>=128){socket.destroy();return;}
    socket.on('error',()=>{});
    const id=match[1],existing=hubs.get(id);
    const remote=existing?.peers.size?null:await upstream(`${url.pathname}${url.search}`);
    if(socket.destroyed){remote?.terminate();return;}
    if(!remote&&!/^(pr-|dl-)/.test(id)){socket.end('HTTP/1.1 503 Service Unavailable\r\nConnection: close\r\n\r\n');return;}
    sockets.handleUpgrade(req,socket,head,ws=>{
      peers.add(ws);ws.on('error',()=>{});ws.on('close',()=>peers.delete(ws));
      if(!remote){local(ws,id,Math.max(0,Number(url.searchParams.get('since'))||0));return;}
      const forward=(target,data,binary)=>{if(target.readyState===WebSocket.OPEN&&target.bufferedAmount<MAX_HISTORY)target.send(data,{binary});else target.close(1013,'backpressure');};
      ws.on('message',(data,binary)=>forward(remote,data,binary));
      remote.off('message',remote.stage);
      remote.on('message',(data,binary)=>forward(ws,data,binary));
      for(const [data,binary]of remote.staged)forward(ws,data,binary);remote.staged=[];
      ws.on('close',()=>remote.close());remote.on('close',()=>ws.close(1012,'reconnect'));remote.on('error',()=>ws.close(1012,'reconnect'));
    });
  });
  const reap=setInterval(()=>{for(const [id,hub]of hubs)if(!hub.peers.size&&Date.now()-hub.seen>300000)hubs.delete(id);},30000);reap.unref();
  return {server,close:async()=>{clearInterval(reap);for(const ws of peers)ws.terminate();for(const ws of pending)ws.terminate();for(const ws of liveUpstreams)ws.terminate();await new Promise(resolve=>server.close(resolve));}};
}
if(process.argv[1]&&import.meta.url===pathToFileURL(process.argv[1]).href){
  const app=createStandby();app.server.listen(Number(process.env.PORT)||8080,'0.0.0.0',()=>console.log('SC Desk standby listening'));
  for(const signal of ['SIGINT','SIGTERM'])process.on(signal,()=>void app.close().then(()=>process.exit(0)));
}
