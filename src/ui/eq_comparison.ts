import { api, errorMessage, type EqComparison } from './api';
import { h, toast } from './dom';
import { T } from './i18n';

export class EqComparisonPanel {
  readonly el = h('section',{class:'eq-comparison','aria-label':T('Сравнение звучания')});
  private prepare = h('button',{type:'button',class:'btn btn-quiet',text:T('Сравнить при равной громкости')});
  private a = h('button',{type:'button',class:'chip-btn',text:T('A · Без эквалайзера')});
  private b = h('button',{type:'button',class:'chip-btn',text:T('B · С эквалайзером')});
  private stopButton = h('button',{type:'button',class:'btn btn-quiet',text:T('Завершить сравнение')});
  private note = h('p',{class:'muted small',role:'status'});
  private state: EqComparison = {phase:'off',original:false,track_id:null,matched:null,error:null};
  private revision = 0;
  private available = false;
  private waiting = false;
  constructor() {
    this.el.append(h('div',{class:'eq-comparison-actions'},this.prepare,this.a,this.b,this.stopButton),this.note);
    this.prepare.addEventListener('click',()=>void this.run(()=>api.eqComparisonPrepare(),true));
    this.a.addEventListener('click',()=>void this.run(()=>api.eqComparisonSelect(true)));
    this.b.addEventListener('click',()=>void this.run(()=>api.eqComparisonSelect(false)));
    this.stopButton.addEventListener('click',()=>void this.stop());this.render();
  }
  update(state: EqComparison): void { this.revision++;this.state=state;this.waiting=state.phase==='preparing';this.render(); }
  availability(on: boolean): void { this.available=on;this.render(); }
  async load(): Promise<void> {
    const revision=this.revision;
    try { const state=await api.eqComparisonGet();if(revision===this.revision)this.update(state); } catch { /* an older bridge has no comparison */ }
  }
  async stop(): Promise<void> { this.waiting=false;await this.run(()=>api.eqComparisonStop()); }
  private async run(request:()=>Promise<EqComparison>,preparing=false): Promise<void> {
    const revision=++this.revision;
    if(preparing){this.waiting=true;this.render();}
    try {const state=await request();if(revision===this.revision)this.update(state);}
    catch(e){if(revision===this.revision)toast(errorMessage(e),'error');}
    finally{if(revision===this.revision){this.waiting=false;this.render();}}
  }
  private render(): void {
    const ready=this.state.phase==='ready';const busy=this.waiting||this.state.phase==='preparing';
    this.prepare.hidden=ready||busy;this.prepare.disabled=!this.available;
    this.a.hidden=this.b.hidden=!ready;this.stopButton.hidden=!ready&&!busy;
    this.a.setAttribute('aria-pressed',String(ready&&this.state.original));
    this.b.setAttribute('aria-pressed',String(ready&&!this.state.original));
    this.a.classList.toggle('is-active',ready&&this.state.original);this.b.classList.toggle('is-active',ready&&!this.state.original);
    this.stopButton.textContent=T(busy?'Отменить':'Завершить сравнение');
    this.note.textContent=busy?T('Измеряем громкость отрывка…'):this.state.error?T(this.state.error):
      T('Громкость подбирается по отрывку трека. На время сравнения она может стать ниже; при завершении вернётся обычный уровень.');
  }
}
