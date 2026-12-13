import { api,errorMessage,type AppErrorPayload } from './api';
import { h } from './dom';
import { iconButton,I } from './icons';
import { router } from './router';
import { store } from './store';
import { T } from './i18n';
class PlaybackErrorPanel {
  readonly el=h('div',{class:'playback-error',role:'alert',hidden:true});
  private trackId:number|null=null;
  private shownAt=0;
  constructor(){store.on('player',()=>{const s=store.snapshot;if(Date.now()-this.shownAt>12_000&&s?.playing&&!s.loading)this.el.hidden=true;});}
  show(error:AppErrorPayload):void {
    this.shownAt=Date.now();
    this.trackId=error.track_id ?? store.currentId();
    const retry=h('button',{type:'button',class:'btn',text:T('Повторить')});
    retry.addEventListener('click',async()=>{this.el.hidden=true;try{await api.retry();}catch(e){this.show({kind:'network',message:errorMessage(e)});}});
    const skip=h('button',{type:'button',class:'btn btn-quiet',text:T('Следующий трек')});skip.addEventListener('click',()=>{this.el.hidden=true;void api.next();});
    retry.hidden=skip.hidden=this.trackId===null;
    const search=h('button',{type:'button',class:'btn',text:T('Поиск')});search.hidden=this.trackId!==null;
    search.addEventListener('click',()=>{this.el.hidden=true;router.go({name:'search'});});
    const close=iconButton(I.close,T('Скрыть ошибку'));close.addEventListener('click',()=>this.el.hidden=true);
    const kind=error.kind;const settings=h('button',{type:'button',class:'btn btn-quiet',text:kind==='not_authorized'||kind==='auth_expired'?T('Войти'):T('Настройки сети')});
    settings.hidden=!['network','http','forbidden','not_authorized','auth_expired'].includes(kind);
    settings.addEventListener('click',()=>router.go({name:'settings',category:['not_authorized','auth_expired'].includes(kind)?'account':'net'}));
    this.el.replaceChildren(h('div',{class:'playback-error-message',text:errorMessage(error)}),h('div',{class:'row-actions'},retry,skip,search,settings,close));
    this.el.hidden=false;
  }
}
export const playbackErrors=new PlaybackErrorPanel();
