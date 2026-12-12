import { prefs,updatePrefs } from './prefs';
/** Use a new stable ID when a feature first appears, never on every release. */
export function newFeature(el:HTMLElement,id:string):void {
  if(prefs().seenFeatures?.includes(id))return;
  el.dataset.newFeature=id;el.classList.add('new-feature');
  let timer=0;
  const seen=()=>{
    window.clearTimeout(timer);
    if(!prefs().seenFeatures?.includes(id))updatePrefs(p=>p.seenFeatures=[...(p.seenFeatures??[]),id]);
    document.querySelectorAll<HTMLElement>('[data-new-feature]').forEach(node=>{if(node.dataset.newFeature===id){node.classList.remove('new-feature');delete node.dataset.newFeature;}});
    el.classList.remove('new-feature');
    document.dispatchEvent(new Event('sc:features-seen'));
  };
  el.addEventListener('pointerenter',()=>{timer=window.setTimeout(seen,1000);});
  el.addEventListener('pointerleave',()=>window.clearTimeout(timer));
  el.addEventListener('click',seen,{once:true});
}

/** Aggregate unseen feature markers without consuming their individual hints. */
export function newFeatureGroup(tab:HTMLElement,root:HTMLElement,group:string):void{
  const ids=()=>[...(root.matches('[data-new-feature]')?[root]:[]),...root.querySelectorAll<HTMLElement>('[data-new-feature]')].map(n=>n.dataset.newFeature!).filter(Boolean);
  const refresh=()=>{const seen=prefs().seenFeatures??[];tab.classList.toggle('new-feature',ids().some(id=>!seen.includes(id)&&!seen.includes('group:'+group+':'+id)));};
  const mark=()=>{const keys=ids().map(id=>'group:'+group+':'+id);if(keys.length)updatePrefs(p=>p.seenFeatures=[...new Set([...(p.seenFeatures??[]),...keys])]);refresh();};
  let timer=0;tab.addEventListener('click',mark);tab.addEventListener('pointerenter',()=>{timer=window.setTimeout(mark,1000);});tab.addEventListener('pointerleave',()=>window.clearTimeout(timer));
  new MutationObserver(refresh).observe(root,{childList:true,subtree:true,attributes:true,attributeFilter:['data-new-feature']});document.addEventListener('sc:features-seen',refresh);refresh();
}
