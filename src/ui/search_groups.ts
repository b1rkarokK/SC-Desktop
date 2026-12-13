import {invoke} from '@tauri-apps/api/core';
import type {Track} from './api';
import {store} from './store';
const known=new Set<string>();
const linked=new Map<number,Track[]>(),pending=new Set<number>(),checked=new Map<number,number>();let timer=0;
export function sourceAlternatives(t:Track):Track[]{return [...new Map([...(t.alternatives??[]),...(linked.get(t.id)??[])].filter(x=>x.id!==t.id).map(x=>[x.id,x])).values()];}
export function updateSourceGroups(groups:Track[][]){
  for(const group of groups)for(const t of group){if(linked.size>=5000)linked.delete(linked.keys().next().value!);linked.set(t.id,group);}
  if(groups.length)store.emit('quality');
}
export function requestSourceGroup(t:Track){
  if(Date.now()-(checked.get(t.id)??0)<60_000)return;checked.set(t.id,Date.now());pending.add(t.id);
  if(!timer)timer=window.setTimeout(()=>void loadSourceGroups(),100);
}
async function loadSourceGroups(){
  timer=0;const ids=[...pending].slice(0,64);ids.forEach(id=>pending.delete(id));
  try{updateSourceGroups(await invoke<Track[][]>('recording_sources_get',{ids}));}catch{ids.forEach(id=>checked.delete(id));}
  if(pending.size&&!timer)timer=window.setTimeout(()=>void loadSourceGroups(),100);
}
const clean=(s:string)=>s.normalize('NFKC').toLocaleLowerCase('ru').replace(/ё/g,'е').replace(/[^\p{L}\p{N}]+/gu,' ').trim();
function identity(t:Track){
  const split=t.title.split(/\s+[—–-]\s+/);const credited=split.length>1?split[0]!:t.artist;const title=split.length>1?split.slice(1).join(' '):t.title;
  const markers=(title.toLocaleLowerCase('ru').match(/(?:speed\s*up|sped\s*up|slowed|reverb|remix|rmx|ремикс|cover|кавер|bass\s*boost(?:ed)?|bassboost|hardstyle|hardtekk|live|instrumental|extended|nightcore|edit|mashup|flip)/g)??[]).map(clean).sort();
  return {title:clean(title),artist:clean(credited),markers:markers.join('|')};
}
/** Metadata grouping is a presentation hint. Audio verification still gates switching. */
export function groupSearchTracks(items:Track[]):Track[]{
  const groups:{key:ReturnType<typeof identity>;tracks:Track[]}[]=[];
  for(const t of items){const key=identity(t);const found=groups.find(g=>((g.key.title===key.title&&g.key.artist===key.artist)||(g.key.title===key.artist&&g.key.artist===key.title))&&g.key.markers===key.markers&&Math.abs(g.tracks[0]!.duration_ms-t.duration_ms)<=6000);
    if(found){if(!found.tracks.some(x=>x.id===t.id))found.tracks.push(t);}else groups.push({key,tracks:[t]});}
  return groups.map(g=>{const primary=g.tracks.find(t=>!t.origin)??g.tracks[0]!;return g.tracks.length>1?{...primary,alternatives:g.tracks.filter(t=>t.id!==primary.id)}:primary;});
}
export function rememberSourceGroups(items:Track[]){
  const groups=items.filter(t=>t.alternatives?.length).map(t=>[t.id,...t.alternatives!.map(a=>a.id)].slice(0,8)).filter(ids=>{const key=[...ids].sort().join(',');if(known.has(key))return false;known.add(key);return true;});
  if(groups.length)void invoke('recording_sources_link',{groups:groups.slice(0,128)}).catch(()=>{for(const ids of groups)known.delete([...ids].sort().join(','));});
}
export function providerLabels(t:Track):string[]{return [...new Set([t,...sourceAlternatives(t)].map(item=>item.origin?.reference.provider==='yandex'?'YX':item.origin?.reference.provider==='audius'?'Audius':item.origin?.reference.provider==='archive'?'Archive':item.id>=2**52?'Файл':'SC'))].sort((a,b)=>['SC','YX','Audius','Archive','Файл'].indexOf(a)-['SC','YX','Audius','Archive','Файл'].indexOf(b));}
