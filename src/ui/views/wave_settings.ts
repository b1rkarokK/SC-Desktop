import { api, errorMessage, type WaveModel, type WaveSettings, type WaveSettingsStatus } from '../api';
import { confirmDialog } from '../confirm';
import { h, toast } from '../dom';
import { T } from '../i18n';
import { prefs, updatePrefs } from '../prefs';

const MODELS: { id: WaveModel; title: string; badge?: string; description: string }[] = [
  { id: 'clap_fp32', title: 'CLAP · Исходная', description: 'Без сжатия точности весов. Больше всего места; вариант для сравнения с компактными моделями.' },
  { id: 'clap_fp16', title: 'CLAP · Баланс', description: 'Та же модель с более компактными весами. Промежуточный вариант по размеру; скорость зависит от компьютера.' },
  { id: 'clap_int8', title: 'CLAP · Компактная', badge: 'По умолчанию', description: 'Анализирует звучание, экономит место за счёт сжатия части весов. Рекомендуем начать с неё.' },
  { id: 'basic', title: 'Базовая', badge: 'Без загрузки', description: 'Прежний лёгкий подбор по лайкам, истории, тегам и простым признакам звука. Подходит для слабого компьютера.' },
];
const size = (bytes: number): string => T('{0} МБ', (bytes / 1_000_000).toFixed(1));
function section(title: string, ...children: HTMLElement[]): HTMLElement { return h('section', { class: 'set-section' }, h('h2', { text: T(title) }), ...children); }
function row(title: string, hint: string, control: HTMLElement): HTMLElement { return h('div', { class: 'set-row' }, h('div', { class: 'set-label' }, h('div', { text: T(title) }), h('div', { class: 'muted small', text: T(hint) })), control); }

export class WaveSettingsPanel {
  readonly el = h('div', { class: 'wave-settings' });
  private status: WaveSettingsStatus | null = null;
  private busy = false;
  private refreshing = false;
  private timer: number | null = null;

  async refresh(): Promise<void> {
    if (this.refreshing) return;
    this.refreshing = true;
    try { this.status = await api.waveSettingsGet(); this.render(); }
    catch (e) { if (this.el.isConnected) toast(errorMessage(e), 'error'); }
    finally {
      this.refreshing = false;
      if (this.timer !== null) window.clearTimeout(this.timer);
      this.timer = (this.busy || this.status?.progress) && this.el.isConnected
        ? window.setTimeout(() => void this.refresh(), 1000) : null;
    }
  }

  private async act(action: () => Promise<void>, message?: string): Promise<void> {
    if (this.busy || this.status?.progress) return;
    this.busy = true;
    this.render();
    // Poll while invoke waits for a download; switching tabs does not stop it.
    this.timer = window.setTimeout(() => void this.refresh(), 100);
    try { await action(); if (message) toast(T(message)); }
    catch (e) { toast(errorMessage(e), 'error'); }
    finally { this.busy = false; await this.refresh(); }
  }

  private save(patch: Partial<WaveSettings>): void {
    if (!this.status) return;
    const settings = { ...this.status.settings, ...patch };
    void this.act(() => api.waveSettingsSet(settings));
  }

  private select(title: string, value: string, values: [string, string][], change: (v: string) => void): HTMLSelectElement {
    const select = h('select', { class: 'input', 'aria-label': T(title) }, ...values.map(([value, text]) => h('option', { value, text: T(text) })));
    select.value = value;
    select.disabled = this.busy || !!this.status?.progress;
    select.addEventListener('change', () => change(select.value));
    return select;
  }

  private toggle(title: string, on: boolean, change: (v: boolean) => void): HTMLButtonElement {
    const b = h('button', { type: 'button', class: `toggle${on ? ' is-on' : ''}`, role: 'switch', 'aria-label': T(title), 'aria-checked': String(on) }, h('span', { class: 'toggle-knob' }));
    b.disabled = this.busy || !!this.status?.progress;
    b.addEventListener('click', () => change(!on)); return b;
  }

  private render(): void {
    const status = this.status;
    if (!status) return;
    const s = status.settings;
    const disabled = this.busy || !!status.progress;
    const list = h('div', { class: 'wave-model-list', role: 'radiogroup', 'aria-label': T('Модель подбора музыки') });
    for (const model of MODELS) {
      const file = status.models.find((m) => m.id === model.id);
      const selected = model.id === s.model;
      const pick = h('button', { type: 'button', role: 'radio', 'aria-checked': String(selected), class: `wave-model-choice${selected ? ' is-selected' : ''}` },
        h('span', { class: 'wave-model-radio', 'aria-hidden': 'true' }),
        h('span', { class: 'wave-model-copy' },
          h('span', { class: 'wave-model-heading' }, h('strong', { text: T(model.title) }), model.badge ? h('span', { class: 'wave-model-badge', text: T(model.badge) }) : null),
          h('span', { class: 'muted small', text: T(model.description) }),
          h('span', { class: 'wave-model-file small', text: `${model.id === 'basic' ? T('Встроена') : size(file?.bytes ?? 0)} · ${selected ? (file?.installed ? T('Выбрана') : T('Нужно скачать')) : file?.installed ? T('На компьютере') : T('Скачается при выборе')}` }),
        ));
      pick.disabled = disabled || selected && !!file?.installed && !status.error;
      pick.addEventListener('click', () => void this.act(() => api.waveModelSelect(model.id)));
      const entry = h('div', { class: 'wave-model-entry' }, pick);
      if (file?.installed && !selected && model.id !== 'basic') {
        const remove = h('button', { type: 'button', class: 'btn btn-quiet wave-model-remove', text: T('Удалить'), 'aria-label': T('Удалить веса {0}', T(model.title)) });
        remove.disabled = disabled;
        remove.addEventListener('click', () => void this.act(() => api.waveModelDelete(model.id)));
        entry.append(remove);
      }
      list.append(entry);
    }
    // Radio group keyboard navigation also works while the selected card is disabled.
    list.addEventListener('keydown', (e) => {
      if (!['ArrowDown', 'ArrowUp', 'ArrowLeft', 'ArrowRight'].includes(e.key) || disabled) return;
      e.preventDefault();
      const next = (MODELS.findIndex((m) => m.id === s.model) + (['ArrowDown', 'ArrowRight'].includes(e.key) ? 1 : MODELS.length - 1)) % MODELS.length;
      void this.act(() => api.waveModelSelect(MODELS[next]!.id));
    });
    const progress = h('div', { class: 'wave-model-progress', role: 'status', 'aria-live': 'polite' });
    if (status.progress) {
      const p = status.progress;
      const percent = p.total ? Math.min(100, Math.floor(p.received / p.total * 100)) : 0;
      const cancel = h('button', { type: 'button', class: 'btn btn-quiet', text: T(p.cancelling ? 'Отмена…' : 'Отменить') });
      cancel.disabled = p.cancelling;
      cancel.addEventListener('click', () => void api.waveModelCancel().then(() => this.refresh()).catch((e) => toast(errorMessage(e), 'error')));
      progress.append(h('div', { class: 'wave-model-progress-line' }, h('span', { text: T('Загрузка модели: {0}% · {1} / {2}', percent, size(p.received), size(p.total)) }), cancel), h('progress', { max: 100, value: percent, 'aria-label': T('Загрузка модели') }));
    } else if (this.busy) { progress.textContent = T('Сохранение и проверка…'); }
    else if (status.error) { progress.append(h('p', { class: 'wave-model-error', text: status.error })); }
    const fallback = status.effective_model !== s.model
      ? h('p', { class: 'muted small', text: T('Сейчас работает базовый подбор. Нажмите на выбранную CLAP, чтобы скачать или проверить её файлы.') }) : h('p', { class: 'muted small', text: T('Изменения подбора применяются к следующей порции треков. Текущая песня продолжит играть.') });
    const storage = this.select('Хранение моделей', s.keep_models ? 'all' : 'selected', [['all', 'Все скачанные модели'], ['selected', 'Только выбранная модель']], (v) => this.save({ keep_models: v === 'all' }));
    const strength = this.select('Влияние звучания', String(s.sound_weight), [['0', 'Выключено'], ['25', 'Небольшое'], ['50', 'Обычное'], ['100', 'Сильное']], (v) => this.save({ sound_weight: Number(v) }));
    const discovery = this.select('Разнообразие', String(s.discovery), [['0', 'Больше знакомых исполнителей'], ['50', 'Баланс'], ['100', 'Больше новых исполнителей']], (v) => this.save({ discovery: Number(v) }));
    const artist = this.select('Треки одного исполнителя', String(s.max_per_artist), [['1', 'Не больше одного'], ['2', 'Не больше двух'], ['3', 'Не больше трёх']], (v) => this.save({ max_per_artist: Number(v) }));
    const recent = this.select('Не повторять недавнее', String(s.recent_tracks), [['100', 'Последние 100 треков'], ['300', 'Последние 300 треков'], ['1000', 'Последние 1000 треков']], (v) => this.save({ recent_tracks: Number(v) }));
    const budget = this.select('Фоновый анализ', String(s.clips_per_hour), [['6', 'Экономно · до 6 треков в час'], ['12', 'Обычно · до 12 треков в час'], ['24', 'Быстрее · до 24 треков в час']], (v) => this.save({ clips_per_hour: Number(v) }));
    const language = this.select('Язык песен', prefs().waveLang ?? 'all', [['all', 'Любой язык'], ['ru', 'Только на русском'], ['foreign', 'Только иностранное']], (v) => { updatePrefs((p) => { p.waveLang = v as 'all' | 'ru' | 'foreign'; }); });
    const clear = h('button', { type: 'button', class: 'btn btn-quiet', text: T('Очистить память Волны') });
    clear.disabled = disabled;
    clear.addEventListener('click', async () => {
      if (await confirmDialog(T('Очистить память Волны?'), T('Удалятся результаты анализа звучания всех моделей и сбросится текущая сессия подбора. Лайки, история прослушиваний, запреты и скачанные модели сохранятся. Программа постепенно проанализирует музыку заново.'), T('Очистить'))) {
        void this.act(() => api.waveMemoryClear(), 'Память Волны очищена');
      }
    });
    this.el.replaceChildren(
      section('Источники музыки',row('Дополнительные каталоги','Подмешивать подходящие треки Audius и Internet Archive к SoundCloud.',this.toggle('Дополнительные каталоги',prefs().waveExternal!==false,v=>updatePrefs(p=>p.waveExternal=v)))),
      section('Модель подбора', list, progress, fallback, h('p', { class: 'muted small', text: T('Три варианта CLAP используют одну модель с разной точностью весов. Больший файл сам по себе не гарантирует лучшие рекомендации.') })),
      section('Как подбирать музыку', row('Разнообразие', 'Насколько часто предлагать незнакомых исполнителей.', discovery), row('Влияние звучания', 'Насколько сходство звучания влияет на подбор. Работает для треков, которые CLAP уже проанализировала.', strength), row('Треки одного исполнителя', 'Ограничение внутри одной порции рекомендаций.', artist), row('Не повторять недавнее', 'Волна пропустит треки из последних прослушиваний.', recent), row('Язык песен', 'Определяется приблизительно, по названию и имени исполнителя.', language), row('Без слушанного', 'Предлагать только треки, которые вы ещё не включали.', this.toggle('Без слушанного', prefs().waveNoHeard === true, (v) => { updatePrefs((p) => { p.waveNoHeard = v; }); this.render(); }))),
      section('Анализ звучания', row('Анализировать в фоне', 'Небольшие фрагменты загружаются по одному. Анализ приостанавливается во время игры или использования микрофона.', this.toggle('Анализировать в фоне', s.background, (background) => this.save({ background }))), row('Фоновый анализ', 'Больше треков — быстрее накопится память звучания, но выше расход трафика и нагрузка.', budget)),
      section('Модели и память', row('Хранение моделей', 'При хранении только выбранной старая удаляется после успешной установки новой. Память подбора сохраняется.', storage), h('p', { class: 'muted small', text: T('Общая среда CLAP: {0}. Скачивается один раз и используется всеми вариантами.', size(status.runtime_bytes)) }), row('Память звучания', T('{0} записей · {1}. Хранится отдельно от файлов моделей.', status.memory_tracks, size(status.memory_bytes)), clear)),
      section('Исключения из обучения', h('p', {class:'muted small',text:T('Лайки и история этих треков не будут формировать вкус. Треки остаются доступны; запреты исполнителей и «Не нравится» действуют отдельно.')}),
        ...Object.entries(prefs().waveTrainingExcluded ?? {}).map(([id,entry]) => {
          const restore = h('button',{type:'button',class:'btn btn-quiet',text:T('Вернуть в обучение Волны')});
          restore.addEventListener('click',()=>{updatePrefs(p=>{delete p.waveTrainingExcluded?.[id];});this.render();});
          return row(entry.title,T('{0} треков. Список обновляется при открытии плейлиста.',entry.trackIds.length),restore);
        }),
        h('p',{class:'muted small',text:T('Исключить список можно на странице плейлиста или через его меню.')})),
    );
  }
}
