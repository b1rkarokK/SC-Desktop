import {invoke} from '@tauri-apps/api/core';
import {api,errorMessage,type Track} from '../api';
import {h,toast} from '../dom';
import {T} from '../i18n';
import {newFeature} from '../new_feature';
import {store} from '../store';
export class YandexPanel {
  readonly el=h('section',{class:'set-section yandex-settings'});
  private content=h('div',{class:'yandex-settings-content'});
  private storageWarning=false;
  private generation=0;
  private refreshSequence=0;
  private timer:number|undefined;
  constructor(){this.el.append(h('h2',{text:T('Яндекс Музыка')}),this.content);newFeature(this.el,'yandex-source-v1');}
  async refresh(){
    const sequence=++this.refreshSequence;
    try{
      const s=await invoke<{connected:boolean;runtime_available:boolean;has_plus?:boolean;remembered?:boolean}>('yandex_status');
      if(sequence!==this.refreshSequence)return;
      this.content.replaceChildren(h('p',{class:'muted',text:s.connected?T('Подключено. Треки доступны в поиске, Волне и поиске лучшего качества.'):T('Войдите в Яндекс, чтобы использовать доступные вашему аккаунту треки.')}));
      if(!s.runtime_available){this.content.append(h('p',{text:T('Компонент Яндекса отсутствует. Установите полную сборку SC Desk.')}));return;}
      if(s.connected){
        if(!s.remembered){
          const save=h('button',{class:'btn',type:'button',text:T('Запомнить вход на этом ПК')});
          save.addEventListener('click',async()=>{save.disabled=true;try{await invoke('yandex_remember');this.storageWarning=false;await this.refresh();toast(T('Вход сохранён'));}catch(e){toast(errorMessage(e),'error');save.disabled=false;}});
          this.content.append(h('div',{class:'yandex-actions'},save));
        }
        if(this.storageWarning)this.content.append(h('p',{class:'muted small',text:T('Вход выполнен на время работы SC Desk. Сохранить его в системном хранилище не удалось.')}));
        const check=h('button',{class:'btn',type:'button',text:T('Проверить воспроизведение')});
        const out=h('p',{class:'muted small'});
        check.addEventListener('click',async()=>{check.disabled=true;out.textContent=T('Проверяем полную запись…');
          try{
            const current=store.snapshot?.track?.origin?.reference;
            const r=await invoke<{quality:Track['quality'];decoded_ms:number;audible:boolean}>('yandex_verify',{sourceId:current?.provider==='yandex'?current.id:'38633712'});
            const q=r.quality;out.textContent=T('Полная запись проверена')+` · ${Math.round(r.decoded_ms/1000)} ${T('сек')} · ${q?.codec??T('формат не определён')}${q?` · ${q.sample_rate/1000} ${T('кГц')}${q.bit_depth?` / ${q.bit_depth} ${T('бит')}`:''}`:''}`;
          }catch(e){out.textContent=errorMessage(e);}finally{check.disabled=false;}
        });
        const logout=h('button',{class:'btn',type:'button',text:T('Выйти из Яндекса')});
        logout.addEventListener('click',()=>void this.disconnect());
        this.content.append(h('div',{class:'yandex-actions'},check,logout),out);
      }else{
        const remember=h('input',{type:'checkbox'});remember.checked=true;
        const login=h('button',{class:'btn primary',type:'button',text:T('Войти в Яндекс')});
        login.addEventListener('click',()=>void this.begin(remember.checked));
        this.content.append(h('label',{class:'yandex-remember'},remember,h('span',{text:T('Запомнить вход на этом ПК')})),h('div',{class:'yandex-actions'},login));
      }
    }catch(e){if(sequence!==this.refreshSequence)return;this.content.replaceChildren(h('p',{text:errorMessage(e)}));const retry=h('button',{class:'btn',text:T('Повторить')});retry.addEventListener('click',()=>void this.refresh());const logout=h('button',{class:'btn',text:T('Выйти из Яндекса')});logout.addEventListener('click',()=>void this.disconnect());this.content.append(h('div',{class:'yandex-actions'},retry,logout));}
  }
  private async disconnect(){
    try{++this.generation;++this.refreshSequence;window.clearTimeout(this.timer);await invoke('yandex_logout');this.storageWarning=false;await this.refresh();}
    catch(e){toast(errorMessage(e),'error');}
  }
  private async begin(remember:boolean){
    ++this.refreshSequence;
    const generation=++this.generation;window.clearTimeout(this.timer);this.content.replaceChildren(h('p',{text:T('Подготавливаем вход…')}));
    try{
      const r=await invoke<{code:string;url:string;interval:number;expires_in:number}>('yandex_auth_begin');if(generation!==this.generation)return;
      const code=h('input',{class:'input yandex-code',readOnly:true,value:r.code,'aria-label':T('Код входа в Яндекс')});
      const open=h('button',{class:'btn primary',text:T('Открыть страницу Яндекса')});open.addEventListener('click',()=>void api.openExternal(r.url).catch(e=>toast(errorMessage(e),'error')));
      const cancel=h('button',{class:'btn',text:T('Отмена')});cancel.addEventListener('click',()=>{++this.generation;window.clearTimeout(this.timer);void invoke('yandex_auth_cancel').then(()=>this.refresh()).catch(e=>toast(errorMessage(e),'error'));});
      this.content.replaceChildren(h('p',{text:T('Откройте страницу Яндекса, введите код и подтвердите вход.')}),code,h('div',{class:'yandex-actions'},open,cancel));
      const expires=Date.now()+r.expires_in*1000;
      const poll=async()=>{
        if(generation!==this.generation)return;
        if(Date.now()>expires){this.content.append(h('p',{text:T('Код истёк. Начните вход заново.')}));return;}
        try{
          const s=await invoke<{pending:boolean;storage_warning?:boolean}>('yandex_auth_poll',{remember});if(generation!==this.generation)return;
          if(!s.pending){this.storageWarning=!!s.storage_warning;await this.refresh();toast(T('Яндекс подключён'));return;}
          this.timer=window.setTimeout(()=>void poll(),Math.max(5,r.interval||5)*1000);
        }catch(e){if(generation===this.generation){
          const message=h('p',{text:errorMessage(e)});
          const retry=h('button',{class:'btn',type:'button',text:T('Продолжить проверку входа')});
          retry.addEventListener('click',()=>{retry.remove();message.remove();void poll();});
          this.content.append(message,retry);
        }}
      };
      this.timer=window.setTimeout(()=>void poll(),Math.max(5,r.interval||5)*1000);
    }catch(e){if(generation===this.generation){await this.refresh();toast(errorMessage(e),'error');}}
  }
}
