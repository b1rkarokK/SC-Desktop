import { api,errorMessage } from '../api';
import { h } from '../dom';
import { T } from '../i18n';
export class ReleaseHistoryPanel {
  readonly el=h('section',{class:'set-section'},h('h2',{text:T('История обновлений')}));
  private body=h('div');private note=h('p',{class:'muted small',role:'status'});
  private refresh=h('button',{type:'button',class:'btn btn-quiet',text:T('Обновить историю')});
  private busy=false;private loaded=false;
  constructor(){this.refresh.addEventListener('click',()=>void this.load(true));this.el.append(this.note,this.refresh,this.body);}
  async load(force=false):Promise<void> {
    if(this.busy||this.loaded&&!force)return;this.busy=true;this.refresh.disabled=true;this.note.textContent=T('Загрузка истории…');
    try {const history=await api.releaseHistory(force);this.loaded=true;
      this.note.textContent=T('Установлена версия {0}. История опубликованных обновлений.',history.current_version)+(history.stale?' '+T('Показана сохранённая история: GitHub недоступен.'):'');
      this.body.replaceChildren(...history.releases.map((release,index)=>{
        const date=new Date(release.published_at);const summary=h('summary',{},h('strong',{text:release.title||release.version}),
          h('span',{class:'muted small',text:Number.isFinite(date.getTime())?date.toLocaleDateString():release.published_at}),
          release.version===history.current_version?h('span',{class:'quality-badge',text:T('Установлена')}):null,
          release.prerelease?h('span',{class:'quality-badge',text:T('Тестовая')}):null);
        const body=h('div',{class:'release-notes',text:release.notes.trim()||T('Описание изменений не опубликовано.')});
        return h('details',{class:'release-entry',open:index===0},summary,body);
      }));
      if(!history.releases.length)this.body.append(h('p',{class:'muted',text:T('Пока нет опубликованных обновлений.')}));
    }catch(e){this.note.textContent=errorMessage(e);}finally{this.busy=false;this.refresh.disabled=false;}
  }
}
