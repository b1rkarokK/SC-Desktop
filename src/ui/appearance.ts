import {invoke} from '@tauri-apps/api/core';
import {h,toast} from './dom';
import {T} from './i18n';
import {flushUiPrefs} from './prefs';
import {errorMessage} from './api';
import {newFeature} from './new_feature';

export type AppearanceMode='classic'|'canvas';
let active:AppearanceMode='classic';
/** Separate CSS assets: the inactive mode is not fetched or parsed. */
export async function loadAppearance(mode:unknown):Promise<void>{
  active=mode==='canvas'?'canvas':'classic';
  if(active==='canvas')await import('./appearance/canvas.css');
  else await import('./appearance/classic.css');
  document.documentElement.dataset.appearance=active;
}

export function appearanceControl():HTMLElement{
  const choice=h('select',{class:'input select','aria-label':T('Оформление приложения')},
    h('option',{value:'classic',text:T('Текущий')}),h('option',{value:'canvas',text:T('Единое полотно · бета')}));
  choice.value=active;
  newFeature(choice,'appearance-modes-v1');
  const apply=h('button',{class:'btn',type:'button',disabled:true,text:T('Применить и перезапустить')});
  choice.addEventListener('change',()=>apply.disabled=choice.value===active);
  apply.addEventListener('click',async()=>{
    apply.disabled=true;choice.disabled=true;
    try{await flushUiPrefs();const changed=await invoke<boolean>('appearance_change',{mode:choice.value});if(!changed){choice.disabled=false;apply.disabled=choice.value===active;}}
    catch(error){toast(errorMessage(error),'error');choice.disabled=false;apply.disabled=choice.value===active;}
  });
  return h('div',{class:'appearance-control'},choice,apply,h('p',{class:'muted small',text:T('Режим меняется после перезапуска. Тема, цвета, очередь и позиция трека сохраняются.')}));
}
