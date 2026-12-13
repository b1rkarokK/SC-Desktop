// Alternate public entry into the existing relay, including WebSocket upgrades.
// Channel storage and encryption remain shared with the original endpoint.
export default {
  async fetch(request,env) {
    const path=new URL(request.url).pathname;
    const channel=/^\/ch\/[A-Za-z0-9_-]{16,64}$/.test(path);
    const directory=path==='/dir'||/^\/dir\/[a-f0-9]{16,64}$/.test(path);
    const statistics=path==='/stat'||path==='/stat/summary';
    if(!channel&&!directory&&!statistics&&path!=='/'&&path!=='/health')return new Response('not found',{status:404});
    if(!env.RELAY)return new Response('relay unavailable',{status:503});
    return env.RELAY.fetch(request);
  },
};
