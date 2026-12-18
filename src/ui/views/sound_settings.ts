import {h} from '../dom';
import {T} from '../i18n';
import {prefs,updatePrefs} from '../prefs';
import {newFeature} from '../new_feature';
export class SoundSettingsPanel {
  readonly el:HTMLElement;
  constructor(){
    const quality=h('select',{class:'input select','aria-label':T('Качество воспроизведения')},h('option',{value:'stream',text:T('Обычный поток · быстрый старт')}),h('option',{value:'high',text:T('Высокое · MP3 320 / AAC 256')}),h('option',{value:'lossless',text:T('Lossless · FLAC, если доступно')}),h('option',{value:'best',text:T('Лучший доступный оригинал')}));
    quality.value=prefs().audioQuality??'stream';quality.addEventListener('change',()=>updatePrefs(p=>p.audioQuality=quality.value as 'stream'|'high'|'lossless'|'best'));newFeature(quality,'quality-modes-v2');
    const start=h('select',{class:'input select','aria-label':T('Запуск треков')},h('option',{value:'instant',text:T('Сразу · поиск качества в фоне')}),h('option',{value:'wait',text:T('Лучшее сначала · ожидать до 20 секунд')}));
    start.value=prefs().qualityStart??'instant';start.addEventListener('change',()=>updatePrefs(p=>{p.qualityStart=start.value as 'instant'|'wait';if(start.value==='wait'&&(!p.audioQuality||p.audioQuality==='stream')){p.audioQuality='best';quality.value='best';}}));newFeature(start,'quality-start-v2');
    const auto=h('input',{type:'checkbox',checked:prefs().qualityAutoUpgrade===true,'aria-label':T('Автоматически включать лучшее найденное качество')});
    auto.addEventListener('change',()=>updatePrefs(p=>p.qualityAutoUpgrade=auto.checked));
    const autoLabel=h('label',{class:'yandex-remember'},auto,h('span',{text:T('Автоматически включать лучшее найденное качество')}));newFeature(autoLabel,'quality-auto-upgrade-v1');
    const searchOther=h('input',{type:'checkbox',checked:prefs().qualitySearchEnabled!==false,'aria-label':T('Искать качество в других источниках')});
    searchOther.addEventListener('change',()=>updatePrefs(p=>p.qualitySearchEnabled=searchOther.checked));
    const searchOtherLabel=h('label',{class:'yandex-remember'},searchOther,h('span',{text:T('Искать качество в других источниках')}));
    this.el=h('section',{class:'set-section'},h('h2',{text:T('Качество и воспроизведение')}),
      h('div',{class:'set-row'},h('div',{},h('div',{text:T('Предпочтительное качество')}),h('p',{class:'muted small',text:T('Доступные варианты SC, YX, Audius и Internet Archive появляются в меню HQ. FLAC — формат Lossless: сжатие без потерь. Совпадение записей из разных источников проверяется по аудио.')})),quality),
      h('div',{class:'set-row'},h('div',{},h('div',{text:T('Запуск треков')}),h('p',{class:'muted small',text:T('В режиме «Сразу» запускаем обычный поток и готовим другие варианты в фоне. Мгновенное переключение доступно после подготовки файла.')})),start),
      h('div',{class:'set-row'},h('div',{},searchOtherLabel,h('p',{class:'muted small',text:T('Отключите, чтобы искать и сверять варианты только в исходном источнике. Это также полностью остановит фоновый поиск HQ.')}))),
      h('div',{class:'set-row'},h('div',{},autoLabel,h('p',{class:'muted small',text:T('После сверки записи переключаемся на более качественный подготовленный вариант, сохраняя позицию и паузу. Ручной выбор качества действует до следующего включения автопереключения.')}))),
      h('p',{class:'muted small',text:T('Эквалайзер, пространственные эффекты и звуковые пресеты находятся в эквалайзере плеера.')}));
  }
}
export class LyricsRecognitionPanel {
  readonly el:HTMLElement;
  constructor(){
    const hearing=h('select',{class:'input select','aria-label':T('Распознавание текста по музыке')},h('option',{value:'small',text:T('Точнее · Whisper Small, 181 МиБ')}),h('option',{value:'base',text:T('Быстрее · Whisper Base, 57 МиБ')}));
    hearing.value=prefs().lyricsHearModel??'small';hearing.addEventListener('change',()=>updatePrefs(p=>p.lyricsHearModel=hearing.value as 'base'|'small'));newFeature(hearing,'lyrics-hearing-v3');
    const timing=h('input',{type:'checkbox',checked:prefs().lyricsWordAlign!==false,'aria-label':T('Автосинхронизация слов')});timing.addEventListener('change',()=>updatePrefs(p=>p.lyricsWordAlign=timing.checked));const label=h('label',{class:'yandex-remember'},timing,h('span',{text:T('Автосинхронизация слов')}));newFeature(label,'lyrics-word-timing-v1');
    this.el=h('section',{class:'set-section'},h('h2',{text:T('Распознавание и тайминги')}),h('div',{class:'set-row'},h('div',{},h('div',{text:T('Распознавание текста по музыке')}),h('p',{class:'muted small',text:T('Модель работает на компьютере и скачивается при первом использовании. Small точнее, но требует больше памяти и времени. Распознавание пения может ошибаться.')})),hearing),h('div',{class:'set-row'},h('div',{},label,h('p',{class:'muted small',text:T('Привязываем найденный текст к словам вокала. Автоматические тайминги приблизительные; неподтверждённые строки сохраняются целиком.')}))));
  }
}
