import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { type Track,errorMessage } from './api';
import { h,toast } from './dom';
import { store } from './store';
import { T } from './i18n';
import { newFeature } from './new_feature';
export interface QualityStatus {
  track_id:number;status:'queued'|'searching'|'ready'|'none'|'error'|'unavailable';selected:string;checked:number;
  variants:{kind:string;quality:Track['quality'];provider:string}[];
}
function describe(q:Track['quality']):string {
  if(!q)return T('Качество не определено');
  return q.lossless?`${q.codec} · ${q.sample_rate/1000} ${T('кГц')}${q.bit_depth?` / ${q.bit_depth} ${T('бит')}`:''}`:`${q.codec}${q.bitrate_kbps?` · ${q.bitrate_kbps} ${T('кбит/с')}`:''}`;
}
export class QualityPicker {
  readonly el=h('div',{class:'quality-picker'});
  private button=h('button',{type:'button',class:'quality-toggle','aria-label':T('Качество трека'),'aria-expanded':'false',text:'HQ'});
  private panel=h('div',{class:'quality-pop panel',hidden:true,role:'dialog','aria-label':T('Качество трека')});
  private state:QualityStatus|null=null;
  private id=0;
  constructor(){
    this.el.append(this.button,this.panel);newFeature(this.button,'track-quality-v2');
    this.button.addEventListener('click',()=>{this.panel.hidden=!this.panel.hidden;this.button.setAttribute('aria-expanded',String(!this.panel.hidden));if(!this.panel.hidden)void this.refresh();});
    document.addEventListener('pointerdown',e=>{if(!this.el.contains(e.target as Node))this.close();});
    document.addEventListener('keydown',e=>{if(e.key==='Escape')this.close();});
    document.addEventListener('sc:close-popovers',()=>this.close());
    store.on('player',()=>{
      const id=store.currentId()??0;
      if(id!==this.id){this.id=id;this.state=null;this.close();void this.refresh();}this.render();
    });
    void listen<QualityStatus>('player:quality',e=>{if(e.payload.track_id===this.id){this.state=e.payload;this.render();}});
    this.id=store.currentId()??0;void this.refresh();this.render();
  }
  private close(){this.panel.hidden=true;this.button.setAttribute('aria-expanded','false');}
  private async refresh(){
    const id=this.id;
    try {const s=await invoke<QualityStatus>('quality_get');if(s&&id===this.id&&s.track_id===id){this.state=s;this.render();}}catch{}
  }
  private render(){
    const s=this.state;const busy=s?.status==='searching'||s?.status==='queued';
    const playing=store.snapshot?.track?.quality;
    this.button.disabled=!this.id;
    this.button.textContent=busy?'HQ…':playing?.lossless?playing.codec:playing?.bitrate_kbps&&playing.bitrate_kbps>=320?'320+':'HQ';
    this.button.classList.toggle('is-searching',busy);this.button.title=T('Качество трека');
    const messages:Record<QualityStatus['status'],string>={queued:T('Поиск качества в очереди'),searching:T('Ищем и сверяем запись…'),ready:T('Варианты подготовлены. Переключение сохраняет позицию песни.'),none:T('Другие подтверждённые варианты этой записи пока не найдены.'),error:T('Поиск не завершён: сеть или источник недоступны. Играет исходный трек.'),unavailable:T('Для этого трека переключение пока недоступно.')};
    this.panel.replaceChildren(h('strong',{text:T('Качество трека')}),h('p',{class:'muted small',text:s?messages[s.status]:T('Загружается исходный трек…')}));
    for(const v of s?.variants??[]){
      const b=h('button',{type:'button',class:`quality-option${s?.selected===v.kind?' is-on':''}`,'aria-pressed':String(s?.selected===v.kind)},
        h('span',{text:v.kind==='source'?(v.quality?.lossless?'Lossless · '+T('исходный трек'):T('Исходный поток')):v.quality?.lossless?'Lossless':(v.quality?.bitrate_kbps??0)>=(v.quality?.codec==='AAC'?256:320)?T('Высокое качество'):T('Обычный поток')}),h('span',{class:'muted small',text:`${describe(v.quality)} · ${v.provider==='yandex'?'YX':v.provider==='soundcloud'?'SC':v.provider}`}));
      b.addEventListener('click',async()=>{b.disabled=true;try{await invoke('quality_select',{trackId:this.id,kind:v.kind});await this.refresh();}catch(e){toast(errorMessage(e),'error');}finally{b.disabled=false;}});
      this.panel.append(b);
    }
    this.panel.append(h('p',{class:'muted small',text:T('Подмена доступна только после проверки трёх участков записи. Позиция песни сохраняется.')}));
  }
}
