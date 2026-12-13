import {invoke} from '@tauri-apps/api/core';
import type {Track} from './api';
import {store,type QualityOffer} from './store';
const queued=new Set<number>(),attempted=new Map<number,number>();let timer=0,running=false;
export function requestQualityOffer(track:Track){
  for(const t of [track,...(track.alternatives??[])])if(t.origin?.reference.provider==='yandex'&&!t.quality?.lossless&&!store.qualityOffers.has(t.id)&&!attempted.has(t.id)){queued.add(t.id);}
  if(queued.size&&!timer&&!running)timer=window.setTimeout(()=>void flush(),200);
}
async function flush(){
  timer=0;if(running||!queued.size)return;
  if(document.visibilityState==='hidden'){timer=window.setTimeout(()=>void flush(),8000);return;}
  running=true;const ids=[...queued].slice(0,4);ids.forEach(id=>{queued.delete(id);attempted.set(id,(attempted.get(id)??0)+1);});
  try{const offers=await invoke<QualityOffer[]>('yandex_quality_offers',{ids});store.setQualityOffers(offers);for(const id of ids)if(!offers.some(o=>o.track_id===id)&&(attempted.get(id)??0)<3)queued.add(id);}catch{for(const id of ids)if((attempted.get(id)??0)<3)queued.add(id);}
  finally{running=false;if(queued.size)timer=window.setTimeout(()=>void flush(),8000);}
}
export function restoreQualityOffers(){void invoke<QualityOffer[]>('quality_offers_saved').then(entries=>store.setQualityOffers(entries)).catch(()=>{});}
