import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { type Track,errorMessage } from './api';
import { h,toast } from './dom';
import { store } from './store';
import { T } from './i18n';
import { newFeature } from './new_feature';
import { acceptsQualityStatus } from './quality_status';
export interface QualityStatus {
  track_id:number;version?:number;status:'queued'|'searching'|'ready'|'none'|'error'|'unavailable';selected:string;checked:number;
  variants:{kind:string;quality:Track['quality'];provider:string}[];
}
function describe(q:Track['quality']):string {
  if(!q)return T('Качество не определено');
  return q.lossless?`${q.codec} · ${q.sample_rate/1000} ${T('кГц')}${q.bit_depth?` / ${q.bit_depth} ${T('бит')}`:''}`:`${q.codec}${q.bitrate_kbps?` · ${q.bitrate_kbps} ${T('кбит/с')}`:''}`;
}
export class QualityPicker {
  get isOpen():boolean{return !this.panel.hidden;}
  readonly el=h('div',{class:'quality-picker'});
  private button=h('button',{type:'button',class:'quality-toggle','aria-label':T('Качество трека'),'aria-expanded':'false',text:'HQ'});
  private panel=h('div',{class:'quality-pop panel',hidden:true,role:'dialog','aria-label':T('Качество трека')});
  private state:QualityStatus|null=null;
  private id=0;
  private epoch=0;
  private qualityKey='';
  private currentQualityKey(){const q=store.snapshot?.track?.quality;return q?`${q.codec}|${q.lossless}|${q.sample_rate}|${q.bit_depth??0}|${q.bitrate_kbps??0}`:'';}
  constructor(private onToggle?:(open:boolean)=>void){
    this.el.append(this.button,this.panel);newFeature(this.button,'track-quality-v2');
    this.button.addEventListener('click',()=>this.setOpen(!this.isOpen));
    document.addEventListener('pointerdown',e=>{if(!this.el.contains(e.target as Node))this.close();});
    document.addEventListener('keydown',e=>{if(e.key==='Escape')this.close();});
    document.addEventListener('sc:close-popovers',()=>this.close());
    store.on('player',()=>{
      const id=store.currentId()??0;
      if(id!==this.id){++this.epoch;this.id=id;this.state=null;this.close();void this.refresh();this.render();}
      else if(this.currentQualityKey()!==this.qualityKey)this.render();
    });
    void listen<QualityStatus>('player:quality',e=>{this.accept(e.payload);});
    this.id=store.currentId()??0;void this.refresh();this.render();
  }
  setOpen(open:boolean){if(open===this.isOpen)return;this.panel.hidden=!open;this.button.setAttribute('aria-expanded',String(open));this.onToggle?.(open);if(open)void this.refresh();}
  private close(){this.setOpen(false);}
  private accept(s:QualityStatus){if(acceptsQualityStatus(this.state,s,this.id)){this.state=s;this.render();}}
  private async refresh(){
    const id=this.id,epoch=this.epoch;
    try {const s=await invoke<QualityStatus>('quality_get');if(s&&id===this.id&&epoch===this.epoch)this.accept(s);}catch{}
  }
  private render(){
    const s=this.state;const busy=s?.status==='searching'||s?.status==='queued';
    const playing=store.snapshot?.track?.quality;
    this.qualityKey=this.currentQualityKey();
    this.button.disabled=!this.id;
    this.button.textContent=busy?'HQ…':playing?.lossless?playing.codec:playing?.bitrate_kbps&&playing.bitrate_kbps>=320?'320+':'HQ';
    this.button.classList.toggle('is-searching',busy);this.button.title=T('Качество трека');
    const messages:Record<QualityStatus['status'],string>={queued:T('Поиск качества в очереди'),searching:T('Ищем и сверяем запись…'),ready:T('Варианты подготовлены. Переключение сохраняет позицию песни.'),none:T('Другие подтверждённые варианты этой записи пока не найдены.'),error:T('Поиск прерван или отложен. Можно повторить; исходный поток остаётся доступен.'),unavailable:T('Для этого трека переключение пока недоступно.')};
    this.panel.replaceChildren(h('strong',{text:T('Качество трека')}),h('p',{class:'muted small',text:s?messages[s.status]:T('Загружается исходный трек…')}));
    if(s&&(s.status==='error'||s.status==='none')){
      const target=this.id;
      const retry=h('button',{type:'button',class:'btn',text:T('Повторить поиск качества')});
      newFeature(retry,'quality-search-retry-v1');
      retry.addEventListener('click',async()=>{
        if(target!==this.id)return;
        retry.disabled=true;
        try{await invoke('quality_retry',{trackId:target});await this.refresh();}
        catch(e){toast(errorMessage(e),'error');}
        finally{retry.disabled=false;}
      });
      this.panel.append(retry);
    }
    for(const v of s?.variants??[]){
      const target=this.id;
      const b=h('button',{type:'button',class:`quality-option${s?.selected===v.kind?' is-on':''}`,'aria-pressed':String(s?.selected===v.kind)},
        h('span',{text:v.kind==='source'?(v.quality?.lossless?'Lossless · '+T('исходный трек'):T('Исходный поток')):v.quality?.lossless?'Lossless':(v.quality?.bitrate_kbps??0)>=(v.quality?.codec==='AAC'?256:320)?T('Высокое качество'):T('Обычный поток')}),h('span',{class:'muted small',text:`${describe(v.quality)} · ${v.provider==='yandex'?'YX':v.provider==='soundcloud'?'SC':v.provider}`}));
      b.addEventListener('click',async()=>{if(target!==this.id)return;b.disabled=true;try{await invoke('quality_select',{trackId:target,kind:v.kind});await this.refresh();}catch(e){toast(errorMessage(e),'error');}finally{b.disabled=false;}});
      this.panel.append(b);
    }
    this.panel.append(h('p',{class:'muted small',text:T('Подмена доступна только после проверки трёх участков записи. Позиция песни сохраняется.')}));
  }
}
