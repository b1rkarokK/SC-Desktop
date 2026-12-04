import { h } from './dom';
import { prefs, updatePrefs } from './prefs';
import { T } from './i18n';

const changed = () => window.dispatchEvent(new Event('sc:collections'));
export const isPinned = (id: number): boolean => prefs().collectionPins?.includes(id) === true;
export function togglePin(id: number): void {
  updatePrefs(p => { p.collectionPins = isPinned(id) ? p.collectionPins!.filter(v => v !== id) : [id, ...(p.collectionPins ?? [])].slice(0,2000); });
  changed();
}
export const folderOf = (id: number): string => prefs().collectionFolders?.[String(id)] ?? '';
export const collectionFolders = (): string[] => [...new Set(Object.values(prefs().collectionFolders ?? {}).filter(Boolean))].sort((a,b)=>a.localeCompare(b));

/** Local organization only: the SoundCloud playlist itself is never changed. */
export function chooseCollectionFolder(id: number): void {
  const previousFocus = document.activeElement;
  const select = h('select',{class:'input','aria-label':T('Папка')},h('option',{value:'',text:T('Без папки')}),...collectionFolders().map(name=>h('option',{value:name,text:name})));
  select.value = folderOf(id);
  const input = h('input',{class:'input',placeholder:T('Или новая папка'),maxLength:80,'aria-label':T('Новая папка')});
  const cancel = h('button',{type:'button',class:'btn',text:T('Отмена')});
  const apply = h('button',{type:'button',class:'btn btn-primary',text:T('Сохранить')});
  const dialog = h('div',{class:'upd panel',role:'dialog','aria-modal':'true','aria-label':T('Папка плейлиста')},
    h('div',{class:'upd-title',text:T('Папка плейлиста')}),select,input,
    h('p',{class:'muted small',text:T('Папки и закрепления хранятся в SC Desk на этом компьютере.')}),
    h('div',{class:'upd-actions'},cancel,apply));
  const backdrop = h('div',{class:'upd-backdrop'},dialog);
  const close = () => {backdrop.remove();if(previousFocus instanceof HTMLElement && previousFocus.isConnected)previousFocus.focus();};
  const save = () => {
    const name = (input.value.trim() || select.value).slice(0,80);
    updatePrefs(p=>{const folders={...p.collectionFolders};if(name)folders[String(id)]=name;else delete folders[String(id)];p.collectionFolders=folders;});
    close();changed();
  };
  cancel.addEventListener('click',close);apply.addEventListener('click',save);
  backdrop.addEventListener('pointerdown',e=>{if(e.target===backdrop)close();});
  dialog.addEventListener('keydown',e=>{
    if(e.key==='Escape'){e.preventDefault();close();}
    if(e.key==='Enter' && e.target===input){e.preventDefault();save();}
    if(e.key==='Tab'){
      const controls=[select,input,cancel,apply];const index=controls.indexOf(document.activeElement as typeof select);
      if(e.shiftKey && index===0){e.preventDefault();apply.focus();}
      else if(!e.shiftKey && index===controls.length-1){e.preventDefault();select.focus();}
    }
  });
  document.body.append(backdrop);select.focus();
}
