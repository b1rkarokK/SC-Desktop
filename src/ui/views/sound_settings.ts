import { api,errorMessage } from '../api';
import { h,toast } from '../dom';
import { T } from '../i18n';
import { prefs,updatePrefs } from '../prefs';
export class SoundSettingsPanel {
  readonly el:HTMLElement;
  constructor(){
    const quality=h('select',{class:'input','aria-label':T('Качество воспроизведения')},
      h('option',{value:'stream',text:T('Быстрый старт · обычный поток')}),h('option',{value:'best',text:T('Лучший доступный оригинал')}));
    quality.value=prefs().audioQuality??'stream';quality.addEventListener('change',()=>updatePrefs(p=>p.audioQuality=quality.value as 'stream'|'best'));
    const depth=h('input',{type:'range',min:0,max:100,value:60,'aria-label':T('Глубина звука')});
    const space=h('input',{type:'range',min:0,max:20,value:4,'aria-label':T('Пространство')});
    const depthText=h('span',{text:'60%'}),spaceText=h('span',{text:'4%'});
    depth.addEventListener('input',()=>depthText.textContent=depth.value+'%');space.addEventListener('input',()=>spaceText.textContent=space.value+'%');
    const apply=h('button',{type:'button',class:'btn',text:T('Применить глубину и пространство')});
    apply.addEventListener('click',async()=>{apply.disabled=true;try{await api.soundPresetSet(Number(depth.value),Number(space.value));toast(T('Пресет применён'));}catch(e){toast(errorMessage(e),'error');}finally{apply.disabled=false;}});
    this.el=h('section',{class:'set-section'},h('h2',{text:T('Звук')}),
      h('div',{class:'set-row'},h('div',{},h('div',{text:T('Качество воспроизведения')}),h('p',{class:'muted small',text:T('Оригинал используется, когда автор открыл его скачивание. Метка качества появляется после проверки файла. Большие оригиналы могут запускаться дольше.')})),quality),
      h('h2',{text:T('Глубина и пространство')}),h('p',{class:'muted small',text:T('Мягкий бас, меньше мутности и немного пространства. Применение заменяет текущую кривую эквалайзера; скорость и нормализация сохраняются.')}),
      h('div',{class:'set-row'},h('span',{text:T('Глубина звука')}),depth,depthText),
      h('div',{class:'set-row'},h('span',{text:T('Пространство')}),space,spaceText),apply,
      h('p',{class:'muted small',text:T('Эти эффекты работают во встроенном плеере. Звук защищённых треков через виджет обрабатывается отдельно.')}));
  }
}
