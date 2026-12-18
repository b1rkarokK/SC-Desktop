// «Настройки» (mockup 8): account, theme, Discord, lyrics, network + FAQ, system.
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { api, coverUrl, errorMessage, type AppConfig, type DiscordConfig, type NetMode } from '../api';
import { confirmDialog } from '../confirm';
import { h, toast } from '../dom';
import { icon, I } from '../icons';
import { applyRadius, customThemes, onPrefs, prefs, updatePrefs, type Theme } from '../prefs';
import { deleteTheme, editTheme, importTheme } from '../theme_editor';
import { store } from '../store';
import { lyricsData } from '../lyrics_data';
import { updates } from '../update_dialog';
import { btn, viewHead, type View } from './common';
import { mb } from './profile';
import { currentLang, setLang, T, type Lang } from '../i18n';
import qrcode from 'qrcode-generator';
import { WaveSettingsPanel } from './wave_settings';
import {newFeature,newFeatureGroup} from '../new_feature';
import { SoundSettingsPanel,LyricsRecognitionPanel } from './sound_settings';
import { YandexPanel } from './yandex_settings';
import { ReleaseHistoryPanel } from './release_history';
import { HOTKEY_ACTIONS, hotkeys, recorder, resetCombos, setInGames, setMiniClickSecs } from '../hotkeys';
import {appearanceControl} from '../appearance';

function toggle(on: boolean, onChange: (v: boolean) => void): HTMLButtonElement {
  const b = h('button', { type: 'button', class: 'toggle', role: 'switch' }, h('span', { class: 'toggle-knob' }));
  const render = (v: boolean) => {
    b.classList.toggle('is-on', v);
    b.setAttribute('aria-checked', String(v));
  };
  render(on);
  b.addEventListener('click', () => {
    const v = b.getAttribute('aria-checked') !== 'true';
    render(v);
    onChange(v);
  });
  return b;
}

function row(label: string, control: HTMLElement, hint?: string): HTMLElement {
  // a switch is named by the row it sits in
  if (control.classList.contains('toggle') && !control.getAttribute('aria-label')) control.setAttribute('aria-label', label);
  return h('div', { class: 'set-row' }, h('div', { class: 'set-label' }, h('div', { text: label }), hint ? h('div', { class: 'muted small', text: hint }) : null), control);
}

/** A settings section: title + rows, no box — sections are separated by space. */
function group(title: string, ...children: (HTMLElement | null)[]): HTMLElement {
  return h('section', { class: 'set-section' }, h('h2', { text: title }), ...children);
}

/** Collapsible help: one line «? title», details on click. */
function faq(title: string, items: [string, string][]): HTMLElement {
  return h(
    'details',
    { class: 'faq' },
    h('summary', { class: 'faq-title' }, icon(I.help), h('span', { text: title })),
    ...items.map(([k, v]) => h('p', {}, h('b', { text: `${k}: ` }), v)),
  );
}

export class SettingsView implements View {
  openCategory: (id:string)=>void=()=>{};
  el: HTMLElement;
  private cfg: AppConfig | null = null;
  private account = h('div');
  private discordBox = h('div');
  private phoneBox = h('div');
  /** the QR code is on screen (the computer waits for a phone) */
  private pairing: string | null = null;
  private pairingTimer:number|undefined;
  private pairingExpired=false;
  /** the «Скачать для телефона» block is open */
  private showApk = false;
  private lyricsBox = h('div');
  private netBox = h('div');
  private vpnBox = h('div');
  private storageBox = h('div');
  private systemBox = h('div');
  private closeMode = h('select', { class: 'input', 'aria-label': T('Действие при закрытии окна') },
    h('option', { value: 'ask', text: T('Спрашивать') }),
    h('option', { value: 'tray', text: T('Свернуть в трей') }),
    h('option', { value: 'quit', text: T('Выйти из SC Desk') }),
  );
  private themeBox = h('div');
  private langBox = h('div');
  private hotkeysBox = h('div');
  private soundBehaviorBox=h('div');
  private streamingBox=h('div');
  private privacyBox=h('div');
  private wavePanel = new WaveSettingsPanel();
  private yandexPanel = new YandexPanel();
  private releasePanel=new ReleaseHistoryPanel();

  constructor() {
    // categories: a list on the left, one category's settings on the right (the last one is remembered)
    const cats: [string, string, HTMLElement[]][] = [
      ['account', T('Аккаунт'), [this.account,this.privacyBox]],
      ['look', T('Внешний вид'), [this.themeBox, this.langBox]],
      ['keys', T('Клавиши'), [this.hotkeysBox]],
      ['wave', T('Моя волна'), [this.wavePanel.el]],
      ['sound', T('Звук'), [new SoundSettingsPanel().el,this.soundBehaviorBox]],
      ['lyrics', T('Тексты'), [this.lyricsBox]],
      ['net', T('Сеть'), [this.netBox]],
      ['apps', T('Интеграции'), [this.yandexPanel.el, this.phoneBox, this.discordBox,this.streamingBox]],
      ['system', T('Система и память'), [this.systemBox, this.storageBox]],
      ['updates',T('История обновлений'),[this.releasePanel.el]],
    ];
    let saved = '';
    try {
      saved = localStorage.getItem('scdesk.settings.cat') ?? '';
    } catch {
      /* no storage: start from the first */
    }
    const nav = h('nav', { class: 'set-nav', role: 'tablist', 'aria-orientation': 'vertical' });
    const panes = h('div', { class: 'view-scroll pad set-panes' });
    const buttons = new Map<string, HTMLElement>();
    const pages = new Map<string, HTMLElement>();
    const open = (id: string): void => {
      for (const [k, b] of buttons) {
        b.classList.toggle('is-on', k === id);
        b.setAttribute('aria-selected', String(k === id));
        pages.get(k)!.hidden = k !== id;
      }
      panes.scrollTop = 0;
      if (id === 'wave') void this.wavePanel.refresh();
      if (id === 'updates') void this.releasePanel.load();
      if (id === 'apps') void this.yandexPanel.refresh();
      try {
        localStorage.setItem('scdesk.settings.cat', id);
      } catch {
        /* not kept */
      }
    };
    for (const [id, label, boxes] of cats) {
      const b = h('button', { type: 'button', class: 'set-cat', role: 'tab', text: label });
      b.addEventListener('click', () => open(id));
      buttons.set(id, b);
      nav.append(b);
      const page = h('div', { class: 'settings', role: 'tabpanel' }, ...boxes);
      pages.set(id, page);newFeatureGroup(b,page,'settings-'+id);
      panes.append(page);
    }
    this.openCategory=open;
    open(buttons.has(saved) ? saved : 'account');
    this.el = h('section', { class: 'view' }, viewHead(T('Настройки')), h('div', { class: 'set-layout' }, nav, panes));
    store.on('auth', () => this.renderAccount());
    void listen('devices:changed', () => void this.renderPhone());
    void listen('devices:pair-finished', () => {
      this.pairing = null;
      window.clearTimeout(this.pairingTimer);this.pairingExpired=false;
      void this.renderPhone();
    });
    void listen<{ name: string }>('devices:vpn-request', async (ev) => {
      const ok = await confirmDialog(T('Дать телефону «{0}» серверы подписки?', ev.payload.name), T('Телефон получит список серверов вашей VPN-подписки, чтобы выходить в сеть через них. Подписка при этом не считает ещё одно устройство. Давайте только своему телефону.'), T('Дать'));
      await api.devicesVpnAnswer(ok).catch((e) => toast(errorMessage(e), 'error'));
    });
    this.closeMode.value = prefs().closeAction ?? 'ask';
    this.closeMode.addEventListener('change', () => {
      const value = this.closeMode.value;
      if (value === 'ask' || value === 'tray' || value === 'quit') updatePrefs((p) => { p.closeAction = value; });
    });
    onPrefs((p) => {
      this.closeMode.value = p.closeAction ?? 'ask';
      this.renderTheme();
    });
  }

  show(): void {
    void this.yandexPanel.refresh();
    void this.wavePanel.refresh();
    void listen('lyrics:index', () => void this.refreshIndex());
    this.renderAccount();
    this.renderTheme();
    this.renderLyrics();
    this.renderHotkeys();
    void this.renderPhone();
    void this.load();
  }

  private async load(): Promise<void> {
    try {
      this.cfg = await api.configGet();
      this.renderDiscord();
      void this.renderStorage();
      this.renderNet();
      this.autoPause = await api.autopauseGet();
      const sys = await api.systemGet();
      this.renderSystem(sys.autostart, sys.start_minimized, sys.fast_protected, sys.notify_new, sys.notify_rooms, sys.share_listening, sys.stats_anon);
    } catch (e) {
      toast(errorMessage(e), 'error');
    }
  }

  // ---------------------------------------------------------- account

  private renderHotkeys(): void {
    const games = toggle(hotkeys().inGames, (v) => setInGames(v));
    // how long the mini player takes clicks over a game after its key
    const secs = h('select', { class: 'input', 'aria-label': T('Сколько пилюля нажимаема в игре') });
    for (const [v, label] of [[5, T('5 секунд')], [10, T('10 секунд')], [20, T('20 секунд')], [30, T('30 секунд')], [60, T('1 минуту')], [0, T('до повторного нажатия клавиши')]] as [number, string][]) {
      const o = h('option', { value: String(v), text: label });
      if (v === (hotkeys().miniClickSecs ?? 20)) o.selected = true;
      secs.append(o);
    }
    secs.addEventListener('change', () => setMiniClickSecs(Number(secs.value)));
    const reset = btn(T('Сбросить'), null);
    reset.addEventListener('click', () => {
      resetCombos();
      this.renderHotkeys();
    });
    this.hotkeysBox.replaceChildren(
      group(
        T('Горячие клавиши'),
        row(T('Работают в играх'), games, T('Клавиши ловятся везде, даже поверх полноэкранной игры. Выключено - только когда окно SC Desk активно.')),
        ...HOTKEY_ACTIONS.map((a) => row(a.label, recorder(a.id))),
        row(T('Сколько пилюля нажимаема в игре'), secs, T('После клавиши «Мини-плеер: нажимать в игре». Нажатие во время этого времени возвращает всё сразу.')),
        row(T('Быстрый поиск'), h('span', { class: 'keycaps' }, h('kbd', { text: 'Ctrl' }), h('kbd', { text: 'K' })), T('Работает, когда окно открыто.')),
        row(T('Вернуть клавиши по умолчанию'), reset),
      ),
    );
  }

  private renderAccount(): void {
    const a = store.auth;
    const avatar = h('img', { class: 'set-avatar', alt: '' });
    const src = coverUrl(a.avatar_url, 't67x67');
    if (src) avatar.src = src;
    const loginBtn = btn(T('Войти через SoundCloud'), I.login, true);
    loginBtn.addEventListener('click', () => api.authLogin().catch((e) => toast(errorMessage(e), 'error')));
    const logout = btn(T('Выйти'), null);
    logout.addEventListener('click', async () => {
      try {
        await api.authClear();
        store.setAuth(await api.authStatus());
        toast(T('Вы вышли из аккаунта'));
      } catch (e) {
        toast(errorMessage(e), 'error');
      }
    });
    const cid = h('input', { class: 'input', type: 'password', placeholder: T('client_id (необязательно)'), autocomplete: 'off' });
    const tok = h('input', { class: 'input', type: 'password', placeholder: 'oauth_token', autocomplete: 'off' });
    const save = btn(T('Сохранить и проверить'), null);
    save.addEventListener('click', async () => {
      try {
        const st = await api.authSave(cid.value, tok.value);
        cid.value = tok.value = '';
        store.setAuth(st);
        await store.reloadSets();
        toast(T('Вход выполнен: {0}', st.username ?? ''));
      } catch (e) {
        toast(errorMessage(e), 'error');
      }
    });
    const manual = h(
      'details',
      // not signed in: the manual way is open at once (some accounts cannot sign in through the window)
      { class: 'details', ...(a.has_credentials ? {} : { open: 'open' }) },
      h('summary', { text: T('Ввести токен вручную') }),
      h('p', { class: 'muted small', text: T('Если вход через окно не получается. Самый простой способ: откройте soundcloud.com в браузере и войдите, затем F12 → Application (Приложение) → Cookies → https://soundcloud.com → строка oauth_token → скопируйте её значение и вставьте сюда. client_id можно не вводить: программа найдёт его сама.') }),
      cid,
      tok,
      save,
    );
    // the playback account: another account's token that only gets the audio (the subscription lives there)
    const streamBox = h('div', { class: 'set-stream' });
    const renderStream = (name: string | null, error = '') => {
      const field = h('input', { class: 'input', type: 'password', placeholder: 'oauth_token', autocomplete: 'off' });
      const saveStream = btn(T('Сохранить и проверить'), null);
      saveStream.addEventListener('click', async () => {
        try {
          const n = await invoke<string>('stream_token_save', { token: field.value });
          field.value = '';
          renderStream(n);
          toast(T('Подключён: {0}', n));
        } catch (e) {
          toast(errorMessage(e), 'error');
        }
      });
      const off = btn(T('Убрать'), null);
      off.addEventListener('click', async () => {
        await invoke('stream_token_clear').catch((e) => toast(errorMessage(e), 'error'));
        renderStream(null);
      });
      streamBox.replaceChildren(
        ...(name || error ? [h('div', { class: 'muted small', text: name ? T('Подключён: {0}', name) : error })] : []),
        field,
        h('div', { class: 'row-actions' }, saveStream, ...(name ? [off] : [])),
      );
    };
    renderStream(null);
    if (a.has_credentials) {
      void invoke<string | null>('stream_token_state').then(
        (n) => renderStream(n),
        (e) => renderStream(null, errorMessage(e)),
      );
    }
    const streamDetails = h(
      'details',
      { class: 'details' },
      h('summary', { text: T('Второй аккаунт (подписка)') }),
      h('p', { class: 'muted small', text: T('oauth_token второго аккаунта. Основной остаётся как есть.') }),
      streamBox,
    );
    this.account.replaceChildren(
      group(
        T('Аккаунт SoundCloud'),
        a.has_credentials
          ? h('div', { class: 'set-user' }, avatar, h('div', {}, h('div', { class: 'strong', text: a.username ?? T('Аккаунт') }), h('div', { class: 'muted small', text: T('Вход выполнен') })))
          : h('p', { class: 'muted small', text: T('Откроется окно soundcloud.com — войдите как обычно. Ключи сохранятся в системном хранилище.') }),
        h('div', { class: 'row-actions' }, a.has_credentials ? logout : loginBtn),
        manual,
        ...(a.has_credentials ? [streamDetails] : []),
      ),
    );
  }

  // ------------------------------------------------------------ theme

  private renderTheme(): void {
    const p = prefs();
    const cards = h('div', { class: 'theme-cards' });
    const themes: [Theme, string][] = [['oled', 'OLED'], ['dark', T('Тёмная')], ['light', T('Светлая')]];
    for (const [t, label] of themes) {
      const card = h(
        'button',
        { type: 'button', class: `theme-card theme-${t}${p.theme === t ? ' is-active' : ''}` },
        h('span', { class: 'tc-preview' }, h('span', { class: 'tc-nav' }), h('span', { class: 'tc-l1' }), h('span', { class: 'tc-l2' }), h('span', { class: 'tc-play' })),
        h('span', { class: 'tc-label', text: label }),
      );
      card.addEventListener('click', () => updatePrefs((x) => (x.theme = t)));
      cards.append(card);
    }
    // the user's own themes: a card each, drawn in their colours
    for (const c of customThemes()) {
      const active = p.theme === `custom:${c.id}`;
      const card = h(
        'button',
        { type: 'button', class: `theme-card${active ? ' is-active' : ''}` },
        h(
          'span',
          { class: 'tc-preview', style: `background:${c.bg}` },
          h('span', { class: 'tc-nav', style: `background:${c.panel}` }),
          h('span', { class: 'tc-l1', style: `background:${c.text}` }),
          h('span', { class: 'tc-l2', style: `background:color-mix(in srgb,${c.text} 34%,${c.bg})` }),
          h('span', { class: 'tc-play', style: `background:${c.accent}` }),
        ),
        h('span', { class: 'tc-label', dir: 'auto', text: c.name }),
      );
      card.addEventListener('click', () => updatePrefs((x) => (x.theme = `custom:${c.id}`)));
      cards.append(card);
    }
    const actions = h('div', { class: 'row-actions' });
    const add = btn(T('Своя тема'), I.plus);
    add.addEventListener('click', () => editTheme());
    const paste = btn(T('Вставить код темы'), I.link);
    paste.addEventListener('click', () => void importTheme());
    actions.append(add, paste);
    const current = customThemes().find((c) => p.theme === `custom:${c.id}`);
    if (current && !p.themeSystem) {
      const edit = btn(T('Изменить'), I.edit);
      edit.addEventListener('click', () => editTheme(current));
      const del = btn(T('Удалить'), I.trash);
      del.addEventListener('click', async () => {
        if (await confirmDialog(T('Удалить тему «{0}»?', current.name), T('Тема пропадёт из списка.'), T('Удалить'))) deleteTheme(current.id);
      });
      actions.append(edit, del);
    }
    // language: both names in their own language, so either reader finds it
    const langs = h('div', { class: 'seg', role: 'radiogroup', 'aria-label': 'Язык / Language' });
    for (const [l, label] of [['ru', 'Русский'], ['en', 'English']] as [Lang, string][]) {
      const b = h('button', { type: 'button', class: `seg-tab${currentLang() === l ? ' is-active' : ''}`, role: 'radio', 'aria-checked': String(currentLang() === l), text: label });
      b.addEventListener('click', async () => {
        if (currentLang() === l) return;
        setLang(l);
        updatePrefs((x) => (x.lang = l));
        // saved at once (not debounced): the window reloads in the new language
        await api.configSetUi(prefs() as unknown as Record<string, unknown>).catch(() => {});
        location.reload();
      });
      langs.append(b);
    }
    this.themeBox.replaceChildren(
      group(T('Оформление приложения'),appearanceControl()),
      group(T('Тема'), cards, actions, row(T('Как в системе'), toggle(p.themeSystem, (v) => updatePrefs((x) => (x.themeSystem = v))), T('светлая днём, тёмная/OLED ночью')), row(T('Плотность списков'), (() => {
    const sel = h('select', { class: 'input' }) as HTMLSelectElement;
    for (const [v, label] of [['compact', T('Компактно')], ['normal', T('Обычно')], ['large', T('Крупно')]] as const) {
      const o = h('option', { value: v, text: label }) as HTMLOptionElement;
      o.selected = (p.density ?? 'normal') === v;
      sel.append(o);
    }
    sel.addEventListener('change', () => {
      updatePrefs((x) => (x.density = sel.value as 'compact' | 'normal' | 'large'));
      location.reload();
    });
    return sel;
  })(), T('Высота строк с треками: мельче или с крупными обложками')), row(T('Скругление углов'), (() => {
    const sel = h('select', { class: 'input' }) as HTMLSelectElement;
    for (const [v, label] of [['sharp', T('Острые')], ['normal', T('Обычные')], ['soft', T('Мягкие')], ['round', T('Круглые')]] as const) {
      const o = h('option', { value: v, text: label }) as HTMLOptionElement;
      o.selected = (p.radius ?? 'normal') === v;
      sel.append(o);
    }
    sel.addEventListener('change', () => {
      const v = sel.value as 'sharp' | 'normal' | 'soft' | 'round';
      updatePrefs((x) => (x.radius = v));
      applyRadius(v);
    });
    return sel;
  })(), T('Насколько круглые углы у кнопок, карточек и окон программы')), row(T('Акцент из обложки'), toggle(!!p.accentFromCover, (v) => updatePrefs((x) => (x.accentFromCover = v))), T('Цвет кнопок и подсветки подстраивается под обложку играющего трека'))),
    );
    this.langBox.replaceChildren(group('Язык / Language', row(T('Язык интерфейса'), langs, T('Тексты песен не переводятся'))));
  }

  // ------------------------------------------------------------ phone

  /** «Телефон»: the QR code to link the SC Desk app of a phone, and the devices that are linked (devices.rs). */
  private async renderPhone(): Promise<void> {
    let view;
    try {
      view = await api.devicesView();
    } catch {
      return; // the link is still starting
    }
    const signed = (await api.authStatus().catch(() => null))?.has_credentials ?? false;
    const rows: HTMLElement[] = [];
    if (this.pairing) {
      const qr = qrcode(0, 'M');
      qr.addData(this.pairing);
      qr.make();
      const code = h('div', { class: 'phone-qr' });
      code.innerHTML = qr.createSvgTag({ cellSize: 4, margin: 3, scalable: true });
      const cancel = btn(T('Отмена'), null);
      cancel.addEventListener('click', () => {
        this.pairing = null;
        window.clearTimeout(this.pairingTimer);this.pairingExpired=false;
        void api.devicesPairCancel().catch(() => {});
        void this.renderPhone();
      });
      rows.push(code, h('p', { class: 'muted small', text: signed ? T('Откройте SC Desk на телефоне и наведите камеру на этот код. Он действует 5 минут.') : T('Откройте SC Desk на телефоне, где уже есть вход в SoundCloud, и наведите камеру на этот код. Аккаунт перейдёт на компьютер, когда вы подтвердите здесь. Код действует 5 минут.') }), h('div', { class: 'row-actions' }, cancel));
    } else {
      if(this.pairingExpired)rows.push(h('p',{class:'muted small',text:T('Срок QR-кода истёк. Создайте новый код для подключения телефона.')}));
      const add = btn(signed ? T('Подключить телефон') : T('Войти по QR с телефона'), I.login, true);
      add.addEventListener('click', async () => {
        add.disabled=true;
        try {
          this.pairing = await api.devicesPairStart();
          this.pairingExpired=false;window.clearTimeout(this.pairingTimer);
          const current=this.pairing;
          this.pairingTimer=window.setTimeout(()=>{if(this.pairing===current){this.pairing=null;this.pairingExpired=true;void this.renderPhone();}},300_000);
          void this.renderPhone();
        } catch (e) {
          add.disabled=false;
          toast(errorMessage(e), 'error');
        }
      });
      const get = btn(T('Скачать для телефона'), I.download ?? null);
      get.addEventListener('click', () => {
        this.showApk = !this.showApk;
        void this.renderPhone();
      });
      rows.push(h('div', { class: 'row-actions' }, add, get));
      if (this.showApk) {
        // the page of the newest release with the file of the Android app: by a link, or by the camera of the phone
        const link = 'https://github.com/b1rkarokK/SC-Desktop/releases/latest';
        const qr = qrcode(0, 'M');
        qr.addData(link);
        qr.make();
        const code = h('div', { class: 'phone-qr' });
        code.innerHTML = qr.createSvgTag({ cellSize: 4, margin: 3, scalable: true });
        const copy = btn(T('Скопировать ссылку'), null);
        copy.addEventListener('click', async () => {
          await navigator.clipboard.writeText(link).catch(() => undefined);
          toast(T('Ссылка скопирована'));
        });
        const open = btn(T('Открыть в браузере'), null);
        open.addEventListener('click', () => void api.openExternal(link).catch((e) => toast(errorMessage(e), 'error')));
        rows.push(
          code,
          h('p', { class: 'muted small', text: T('Наведите камеру телефона на код или отправьте себе ссылку. На странице скачайте файл с названием SC-Desk-…-android.apk.') }),
          h('p', { class: 'muted small', text: T('Если Android пишет, что Play Защита заблокировала установку: нажмите «Подробнее», потом «Всё равно установить». Приложение не из магазина, поэтому Google просит подтверждения.') }),
          h('div', { class: 'row-actions' }, copy, open),
        );
      }
    }
    for (const d of view.peers) {
      const playing = d.remote?.track ? `${d.remote.playing ? '▶ ' : ''}${d.remote.track.artist} · ${d.remote.track.title}` : d.online ? T('в сети') : T('не в сети');
      const here = btn(T('Играть здесь'), null);
      here.disabled = !d.online;
      here.addEventListener('click', () => void api.devicesTransfer(d.dev, true).catch((e) => toast(errorMessage(e), 'error')));
      const there = btn(T('Играть там'), null);
      there.disabled = !d.online;
      there.addEventListener('click', () => void api.devicesTransfer(d.dev, false).catch((e) => toast(errorMessage(e), 'error')));
      rows.push(row(d.name || T('Телефон'), h('div', { class: 'row-actions' }, here, there), playing));
    }
    if (view.linked) {
      const off = btn(T('Отключить все устройства'), null);
      off.addEventListener('click', async () => {
        if (await confirmDialog(T('Отключить все устройства?'), T('Телефон перестанет играть вместе с компьютером. Подключить его можно снова по QR-коду.'), T('Отключить'))) {
          await api.devicesUnlink().catch((e) => toast(errorMessage(e), 'error'));
          void this.renderPhone();
        }
      });
      rows.push(h('div', { class: 'row-actions' }, off));
    }
    this.phoneBox.replaceChildren(group(T('Телефон'), h('p', { class: 'muted small', text: signed ? T('Приложение SC Desk на телефоне: вход по QR-коду без пароля, музыку можно переключать с одного устройства на другое.') : T('Если в приложении SC Desk на телефоне уже есть вход в SoundCloud, на компьютере можно не вводить пароль: войдите по QR-коду с телефона.') }), ...rows));
  }

  // ---------------------------------------------------------- discord

  private renderDiscord(): void {
    const d: DiscordConfig = { ...this.cfg!.discord };
    const save = () => api.discordSet(d).catch((e) => toast(errorMessage(e), 'error'));
    this.discordBox.replaceChildren(
      group(
        T('Статус в Discord'),
        row(T('Показывать, что я слушаю'), toggle(d.enabled, (v) => ((d.enabled = v), void save()))),
        row(T('Полоса прогресса'), toggle(d.progress, (v) => ((d.progress = v), void save())), T('тип «Слушает» с таймером трека')),
        row(T('Кнопка «Слушать на SoundCloud»'), toggle(d.button, (v) => ((d.button = v), void save()))),
        row(T('Кнопка «Присоединиться» для открытой комнаты'), toggle(d.room_join, (v) => ((d.room_join = v), void save())), T('В статусе появится кнопка для комнат без пароля. Друг, нажав её, попадёт на страницу, которая откроет комнату в SC Desk или предложит скачать программу. Код комнаты будет виден всем, кто смотрит ваш профиль.')),
        row(T('На паузе — скрывать статус'), toggle(d.hide_on_pause, (v) => ((d.hide_on_pause = v), void save())), T('иначе «на паузе» без таймера')),
        h('p', { class: 'muted small', text: T('Нужен только запущенный Discord на этом компьютере.') }),
      ),
    );
  }

  // ----------------------------------------------------------- lyrics

  private renderLyrics(): void {
    const p = prefs();
    this.lyricsBox.replaceChildren(
      group(
        T('Тексты песен'),
        row(T('Синхронный текст (караоке)'), toggle(p.syncedLyrics, (v) => updatePrefs((x) => (x.syncedLyrics = v))), T('ищет по очереди: LRCLIB → NetEase → Musixmatch')),
        row(T('Подстраивать текст по звуку'), toggle(p.lyricsAuto !== false, (v) => updatePrefs((x) => (x.lyricsAuto = v))), T('Если слова появляются раньше или позже голоса, программа сама сдвигает текст по записи. Свой сдвиг (кнопки +/− под текстом) запоминается для каждого трека.')),
        row(T('Узнавать песню по словам'), toggle(p.lyricsHear !== false, (v) => updatePrefs((x) => (x.lyricsHear = v))), T('Если по названию текста нигде нет, программа послушает 15 секунд песни и найдёт её по услышанным словам. Только для таких треков и один раз на трек, около секунды работы. В первый раз скачает модель распознавания (57 МБ).')),
        row(T('Подсветка по словам'), toggle(p.wordHighlight, (v) => updatePrefs((x) => (x.wordHighlight = v))), T('где нет слов — плавно по строке')),
        h('p', { class: 'muted small', text: T('Если синхронного текста нигде нет — показывается обычный текст с Genius. Ничего вводить не нужно, тексты сохраняются в кэш.') }),
        h('div', { class: 'row-actions' }, (() => {
          const b = btn(T('Искать текст заново'), I.refresh);
          b.addEventListener('click', () => lyricsData.reload());
          return b;
        })()),
        this.indexRow,
      ),
    );
    this.lyricsBox.append(new LyricsRecognitionPanel().el);
    void this.refreshIndex();
  }

  /** Search by a line of a song (Ctrl+K → «По тексту»): looks the lyrics of all likes up in the background. */
  private indexRow = h('div');

  private async refreshIndex(): Promise<void> {
    try {
      const st = await api.lyricsIndexStatus();
      const btnRun = btn(st.running ? T('Остановить') : st.done >= st.total ? T('Обновить') : T('Проиндексировать'), st.running ? null : I.refresh);
      btnRun.addEventListener('click', async () => {
        await api.lyricsIndexRun(!st.running);
        void this.refreshIndex();
      });
      this.indexRow.replaceChildren(
        row(
          T('Поиск по тексту песен'),
          btnRun,
          st.total ? T('Тексты просмотрены у {0} из {1} лайков. Ищется в Ctrl+K на вкладке «По тексту».', st.done, st.total) : T('Сначала синхронизируйте лайки.'),
        ),
      );
    } catch (e) {
      toast(errorMessage(e), 'error');
    }
  }

  // ---------------------------------------------------------- network

  private renderNet(): void {
    const cfg = this.cfg!;
    let mode: NetMode = cfg.net_mode;
    const proxy = h('input', { class: 'input', placeholder: 'socks5h://127.0.0.1:10808', value: cfg.proxy ?? '', spellcheck: 'false' });
    const result = h('span', { class: 'muted small' });
    const radios = h('div', { class: 'radio-list', role: 'radiogroup' });
    const opts: [NetMode, string, string][] = [
      ['direct', T('Прямое подключение'), T('Через системную сеть: если включён «запрет» или VPN — работает через них')],
      ['proxy', T('Прокси'), T('SOCKS5 / HTTP — адрес ниже')],
    ];
    for (const [m, label, hint] of opts) {
      const input = h('input', { type: 'radio', name: 'net-mode', value: m });
      input.checked = m === mode;
      input.addEventListener('change', async () => {
        mode = m;
        proxy.disabled = mode !== 'proxy';
        // the choice is kept at once; "Применить" is for the proxy address. A proxy without an address is not switched on.
        if (mode === 'direct' || proxy.value.trim()) {
          try {
            this.cfg = await api.configSetNetwork(mode, proxy.value || null, cfg.chrome_version);
          } catch (e) {
            toast(errorMessage(e), 'error');
          }
        } else {
          proxy.focus();
        }
      });
      radios.append(h('label', { class: 'radio' }, input, h('div', {}, h('div', { text: label }), h('div', { class: 'muted small', text: hint }))));
    }
    proxy.disabled = mode !== 'proxy';
    const check = btn(T('Проверить'), null);
    check.addEventListener('click', async () => {
      result.textContent = T('Проверяем…');
      try {
        const r = await api.netCheck(mode, proxy.value || null);
        result.replaceChildren(r.ok ? icon(I.check) : '', T('{0} · {1} мс', r.message, r.ms));
        result.className = r.ok ? 'small ok' : 'small err';
      } catch (e) {
        result.textContent = errorMessage(e);
        result.className = 'small err';
      }
    });
    const apply = btn(T('Применить'), null, true);
    apply.addEventListener('click', async () => {
      try {
        this.cfg = await api.configSetNetwork(mode, proxy.value || null, cfg.chrome_version);
        toast(T('Сетевые настройки применены'));
      } catch (e) {
        toast(errorMessage(e), 'error');
      }
    });
    // what works right now: each way to SoundCloud with its ping
    const health = h('div', { class: 'net-health muted small' });
    const healthBtn = btn(T('Состояние сети'), null);
    healthBtn.addEventListener('click', async () => {
      healthBtn.disabled = true;
      health.replaceChildren(h('div', { text: T('Проверяем…') }));
      const lines: string[] = [];
      const probe = async (label: string, mode: NetMode, addr: string | null) => {
        try {
          const r = await api.netCheck(mode, addr);
          lines.push(`${r.ok ? '✓' : '✗'} ${label}: ${r.message}, ${r.ms} ${T('мс')}`);
        } catch (e) {
          lines.push(`✗ ${label}: ${errorMessage(e)}`);
        }
        health.replaceChildren(...lines.map((t) => h('div', { text: t })));
      };
      await probe(T('Напрямую'), 'direct', null);
      const proxyAddr = (this.cfg?.proxy ?? '').trim();
      if (proxyAddr) await probe(T('Через прокси из настроек'), 'proxy', proxyAddr);
      const bypass = prefs().scBypass ?? 'auto';
      lines.push(`· ${T('Обход блокировки')}: ${bypass === 'auto' ? T('Авто') : bypass === 'on' ? T('Всегда') : T('Выключен')}`);
      try {
        const v = await api.vpnGet();
        lines.push(`· ${T('Свой сервер')}: ${v.selected !== null ? (v.running ? T('выбран, работает') : T('выбран, не запущен')) : T('не используется')}`);
      } catch {
        /* no own server info */
      }
      health.replaceChildren(...lines.map((t) => h('div', { text: t })));
      healthBtn.disabled = false;
    });
    const zapretBtn = btn(T('Добавить домены в Zapret'), null);
    zapretBtn.addEventListener('click', async () => {
      zapretBtn.disabled = true;
      try {
        const report = await api.zapretSync();
        const message = report.domains_added
          ? `${T('Добавлено доменов')}: ${report.domains_added}. ${T('Перезапустите стратегию Zapret, чтобы применить список.')}`
          : T('Домены SoundCloud уже есть в списке Zapret.');
        toast(message);
      } catch (e) {
        toast(errorMessage(e), 'error');
      } finally {
        zapretBtn.disabled = false;
      }
    });
    // everything about the network back to how it is by default: direct, bypass on «Авто», no own server
    const resetNet = btn(T('Сбросить сеть'), null);
    resetNet.addEventListener('click', async () => {
      try {
        updatePrefs((p) => (p.scBypass = 'auto'));
        await api.vpnSelect(null).catch(() => undefined);
        this.cfg = await api.configSetNetwork('direct', null, cfg.chrome_version);
        toast(T('Сеть сброшена: прямое подключение'));
        this.renderNet();
      } catch (e) {
        toast(errorMessage(e), 'error');
      }
    });
    void this.renderVpn();
    this.netBox.replaceChildren(
      group(
        T('Сеть'),
        radios,
        h('div', { class: 'row-actions proxy-row' }, proxy, check, apply, resetNet),
        result,
        h('div', { class: 'row-actions' }, healthBtn),
        health,
        h('div', { class: 'row-actions' }, zapretBtn),
        h('div', { class: 'muted small', text: T('Найдёт запущенный Zapret по пути winws или предложит выбрать его папку. Добавляются домены SoundCloud в lists/list-general-user.txt; IP-адреса CDN не закрепляются, так как они часто меняются и могут быть общими для других сайтов.') }),
        (() => {
          // the provider blocks SoundCloud by its name: cut the greeting (net/bypass.rs), no server in between
          const sel = h('select', { class: 'input' }) as HTMLSelectElement;
          for (const [v, label] of [
            ['auto', T('Авто')],
            ['on', T('Всегда')],
            ['off', T('Выключен')],
          ] as const) {
            const o = h('option', { value: v, text: label }) as HTMLOptionElement;
            o.selected = (prefs().scBypass ?? 'auto') === v;
            sel.append(o);
          }
          sel.addEventListener('change', () => updatePrefs((p) => (p.scBypass = sel.value as 'auto' | 'on' | 'off')));
          return row(
            T('Обход блокировки SoundCloud'),
            sel,
            T('«Авто» сначала пробует прямое подключение, затем встроенный обход. Если встроенный маршрут тоже не проходит, SC Desk на 90 секунд повторяет запрос через обычную сеть Windows — его сможет обработать уже запущенный системный фильтр, например Zapret. Если Zapret включён постоянно, выберите «Выключен», чтобы оставить обработку системному фильтру. SC Desk не устанавливает и не запускает сторонние фильтры. Обход не меняет внешний IP и не снимает региональные ограничения или блокировку IP: для них нужен доступный прокси/VPN.'),
          );
        })(),
        this.vpnBox,
        faq(T('Как пользоваться прокси?'), [
          [T('Зачем'), T('весь трафик приложения пойдёт через указанный адрес — например, через ваш VPN-клиент, если он не включён системно.')],
          [T('Где взять адрес'), T('в настройках VPN-клиента найдите «локальный SOCKS-порт» (v2rayN — 10808, NekoBox — 2080, Clash — 7890).')],
          [T('Что вписать'), T('socks5h://127.0.0.1:ПОРТ (h — DNS тоже идёт через прокси). С паролем: socks5://логин:пароль@адрес:порт')],
          [T('Проверка'), T('нажмите «Проверить». Ошибка 403 — SoundCloud не пускает этот адрес, нужен другой сервер.')],
        ]),
      ),
    );
  }

  /** Хранилище: what the app keeps on this computer, and the buttons that free it. */
  private async renderStorage(): Promise<void> {
    const s = await api.storageInfo().catch(() => null);
    if (!s) return;
    const line = (label: string, bytes: number, hint: string) => row(label, h('span', { class: 'muted', text: mb(bytes) }), hint);
    const clear = btn(T('Очистить кэш'), I.close);
    clear.addEventListener('click', async () => {
      await api.storageClearCache().catch((e) => toast(errorMessage(e), 'error'));
      toast(T('Обложки удалены. Кэш встроенного браузера очистится при следующем запуске программы.'));
      void this.renderStorage();
    });
    const model = btn(T('Удалить модель распознавания'), I.close);
    model.disabled = s.model === 0;
    model.addEventListener('click', async () => {
      await api.storageDeleteModel().catch((e) => toast(errorMessage(e), 'error'));
      void this.renderStorage();
    });
    this.storageBox.replaceChildren(
      group(
        T('Хранилище'),
        line(T('Библиотека'), s.database, T('треки, тексты песен, история: то, что программа уже знает, чтобы не спрашивать SoundCloud снова')),
        line(T('Обложки'), s.covers, T('не больше 12 МБ, старые удаляются сами')),
        line(T('Кэш встроенного браузера'), s.browser, T('окно входа и проверки SoundCloud; держится около 25 МБ, лишнее удаляется само')),
        line(T('Модель распознавания песен'), s.model, T('скачивается, только когда песню надо узнать по словам; удалите, если не нужна')),
        line(T('Мои файлы'), s.local, T('ваши треки, сжатые и зашифрованные')),
        h('div', { class: 'row-actions' }, clear, model),
      ),
    );
  }

  /** «Свой сервер»: a VPN subscription pasted here, a server picked from the list, no VPN app needed. */
  private async renderVpn(): Promise<void> {
    this.vpnBox.classList.add('vpn-settings');
    const v = await api.vpnGet().catch(() => null);
    if (!v) return;
    const url = h('input', { class: 'input', type: 'password', placeholder: T('Ссылка на подписку или сервер (vless://, https://…)'), spellcheck: 'false' }) as HTMLInputElement;
    const status = h('span', { class: 'muted small' });
    const load = btn(v.has_url ? T('Обновить') : T('Загрузить'), null);
    // which VPN app to introduce itself as: some panels give the servers only to the apps they allow
    const as = h('select', { class: 'input', title: T('Представляться подписке как') }) as HTMLSelectElement;
    for (const [val, label] of [
      ['auto', T('Как: авто')],
      ['happ', 'Happ'],
      ['v2rayn', 'v2rayN'],
      ['hiddify', 'Hiddify'],
      ['nekobox', 'NekoBox'],
      ['streisand', 'Streisand'],
      ['clash', 'Koala / Clash'],
    ] as const) {
      as.append(h('option', { value: val, text: label }));
    }
    const sel = h('select', { class: 'input' }) as HTMLSelectElement;
    const fill = (s: typeof v) => {
      sel.replaceChildren(h('option', { value: '', text: T('Не использовать') }));
      s.servers.forEach((srv, i) => {
        const o = h('option', { value: String(i), text: srv.ok ? srv.name : `${srv.name} ${T('(не поддерживается)')}` }) as HTMLOptionElement;
        o.disabled = !srv.ok;
        o.selected = s.selected === i;
        sel.append(o);
      });
      sel.disabled = !s.servers.length;
      status.textContent = s.running ? T('Подключено: SoundCloud идёт через выбранный сервер') : s.servers.length ? T('Серверов: {0}', s.servers.length) : '';
    };
    fill(v);
    load.addEventListener('click', async () => {
      status.textContent = T('Загружаю…');
      try {
        fill(await api.vpnSetUrl(url.value.trim()||'saved:', as.value));
        url.value = '';
      } catch (e) {
        status.textContent = errorMessage(e);
      }
    });
    sel.addEventListener('change', async () => {
      status.textContent = sel.value ? T('Подключаю… (в первый раз скачивается движок, около 30 МБ)') : '';
      try {
        fill(await api.vpnSelect(sel.value === '' ? null : Number(sel.value)));
      } catch (e) {
        status.textContent = errorMessage(e);
      }
    });
    // a service that gives the servers only to registered apps: take the copy Koala keeps on this computer
    const koala = btn(T('Из Koala / Clash'), null);
    koala.addEventListener('click', async () => {
      status.textContent = T('Загружаю…');
      try {
        fill(await api.vpnSetUrl('koala:', 'koala'));
      } catch (e) {
        status.textContent = errorMessage(e);
      }
    });
    const happ=btn(T('Из Happ (буфер обмена)'),null);
    newFeature(happ,'happ-import-v1');
    happ.title=T('В Happ нажмите правой кнопкой на TCP/Reality-сервер → «Копировать JSON», затем нажмите эту кнопку. Сервер сохранится в SC Desk; Happ после этого можно закрыть.');
    happ.addEventListener('click',async()=>{happ.disabled=true;status.textContent=T('Импортируем скопированный сервер…');
      try{const link=await navigator.clipboard.readText();if(!link.trim())throw new Error(T('В буфере обмена нет ссылки. Скопируйте сервер в Happ.'));fill(await api.vpnSetUrl(link,'happ'));}
      catch(e){status.textContent=errorMessage(e);}finally{happ.disabled=false;}
    });
    this.vpnBox.replaceChildren(
      row(T('Свой сервер (без VPN-программы)'), sel, T('Вставьте подписку из Happ, v2rayN и т.п. и выберите сервер: через него пойдёт только SoundCloud, а VPN-программу можно закрыть. Работает при «Прямом подключении». Ссылка хранится в защищённом хранилище Windows.')),
      h('div', { class: 'row-actions proxy-row' }, url, as, load, koala,happ),
      status,
    );
  }

  // ----------------------------------------------------------- system

  private autoPause = { call: false, game: false };

  private saveAutoPause(patch: Partial<{ call: boolean; game: boolean }>): void {
    this.autoPause = { ...this.autoPause, ...patch };
    void api.autopauseSet(this.autoPause).catch((e) => toast(errorMessage(e), 'error'));
  }

  private renderSystem(autostart: boolean, minimized: boolean, fastProtected: boolean, notifyNew: boolean, notifyRooms: boolean, shareListening: boolean, statsAnon: boolean): void {
    let a = autostart;
    let m = minimized;
    let f = fastProtected;
    // on failure show the real state again (the switch must not lie)
    const save = () =>
      api.systemSet(a, m, f).catch(async (e) => {
        toast(errorMessage(e), 'error');
        const s = await api.systemGet();
        this.renderSystem(s.autostart, s.start_minimized, s.fast_protected, s.notify_new, s.notify_rooms, s.share_listening, s.stats_anon);
      });
    const version = h('span', { class: 'muted small' });
    void invoke<string>('app_version').then((v) => (version.textContent = T('Версия {0}', v)));
    const check = btn(T('Проверить обновления'), I.refresh);
    check.addEventListener('click', async () => {
      check.disabled = true;
      try {
        const r = await updates.check();
        if (r === 'none') toast(T('У вас последняя версия'));
      } catch (e) {
        toast(errorMessage(e), 'error');
      } finally {
        check.disabled = false;
      }
    });
    const backupBtn = btn(T('Сохранить'), I.download);
    backupBtn.addEventListener('click', async () => {
      try {
        const path = await api.backupExport();
        if (path) toast(T('Копия сохранена: {0}', path.split(/[\/]/).pop() ?? path));
      } catch (e) {
        toast(errorMessage(e), 'error');
      }
    });
    const restoreBtn = btn(T('Восстановить'), I.upload);
    restoreBtn.addEventListener('click', async () => {
      try {
        const r = await api.backupImport();
        if (r) {
          toast(T('Восстановлено: {0} лайков, {1} прослушиваний. Настройки подхватятся после перезапуска.', r.likes, r.plays));
          await store.reloadSets();
        }
      } catch (e) {
        toast(errorMessage(e), 'error');
      }
    });
    const copyLog = btn(T('Скопировать лог'), I.link);
    copyLog.addEventListener('click', async () => {
      try {
        await navigator.clipboard.writeText(await api.logTail(300));
        toast(T('Журнал скопирован'));
      } catch (e) {
        toast(errorMessage(e), 'error');
      }
    });
    const report = btn(T('Отчёт об ошибке'), I.download);
    report.addEventListener('click', async () => {
      try {
        await api.reportSave();
        toast(T('Отчёт сохранён на рабочем столе'));
      } catch (e) {
        toast(errorMessage(e), 'error');
      }
    });
    // «Для стрима»: a page for OBS with the song and the line of the lyrics; the address is only for this computer
    const ov = prefs().overlay ?? { on: false, port: 8765 };
    const ovUrl = h('input', { class: 'input', readonly: 'readonly', value: `http://127.0.0.1:${ov.port}/overlay` });
    const ovPort = h('input', { class: 'input', type: 'number', min: '1024', max: '65535', value: String(ov.port) }) as HTMLInputElement;
    const ovApply = async (patch: Partial<typeof ov>) => {
      const next = { ...(prefs().overlay ?? ov), ...patch };
      updatePrefs((x) => (x.overlay = next));
      ovUrl.value = `http://127.0.0.1:${next.port}/overlay`;
      // the settings reach the core a moment later (they are saved with a pause)
      await new Promise((r) => window.setTimeout(r, 700));
      try {
        await api.overlayApply();
      } catch (e) {
        toast(errorMessage(e), 'error');
      }
    };
    ovPort.addEventListener('change', () => void ovApply({ port: Math.min(65535, Math.max(1024, Number(ovPort.value) || 8765)) }));
    const ovCopy = btn(T('Скопировать'), I.link);
    ovCopy.addEventListener('click', async () => {
      await navigator.clipboard.writeText(ovUrl.value).catch(() => undefined);
      toast(T('Адрес скопирован'));
    });
    this.systemBox.replaceChildren(
      group(
        T('Система'),
        row(T('Запускать вместе с системой'), toggle(a, (v) => ((a = v), void save()))),
        row(T('При запуске сворачивать в трей'), toggle(m, (v) => ((m = v), void save()))),
        row(T('Действие при закрытии окна'), this.closeMode),
        row(
          T('Мгновенный старт защищённых треков'),
          toggle(f, (v) => ((f = v), void save())),
          T('Держит плеер SoundCloud готовым, примерно +60 МБ памяти. Без этого первый такой трек стартует 5-10 секунд.'),
        ),
        row(
          T('Уведомлять о новых треках подписок'),
          toggle(notifyNew, (v) => void api.newsSet(v).catch((e) => toast(errorMessage(e), 'error'))),
          T('Уведомление Windows, когда артист из подписок выложил трек. Проверка раз в час.'),
        ),
        row(
          T('Уведомлять об открытых комнатах друзей'),
          toggle(notifyRooms, (v) => void api.roomsNotifySet(v).catch((e) => toast(errorMessage(e), 'error'))),
          T('Уведомление Windows, когда кто-то из подписок открыл комнату. Проверка раз в полторы минуты.'),
        ),
        row(
          T('Показывать друзьям, что я слушаю'),
          toggle(shareListening, (v) => void api.friendsShareSet(v).catch((e) => toast(errorMessage(e), 'error'))),
          T('Видят только ваши друзья, больше никто. Выключено: друзья не увидят, что у вас играет.'),
        ),
        row(T('Пауза во время звонка'), toggle(this.autoPause.call, (v) => this.saveAutoPause({ call: v })), T('Музыка встаёт на паузу, когда другая программа включила микрофон (Discord, Zoom), и продолжается после звонка.')),
        row(T('Пауза в полноэкранной игре'), toggle(this.autoPause.game, (v) => this.saveAutoPause({ game: v })), T('Музыка встаёт на паузу, когда игра открылась на весь экран, и продолжается, когда вы вышли из неё. Выключено: музыка играет и в игре.')),
        row(T('Резервная копия'), h('div', { class: 'row-actions' }, backupBtn, restoreBtn), T('Лайки, история, дизлайки, настройки одним файлом. Вход в SoundCloud не входит в файл.')),
        row(T('Тише ночью'), (() => {
          const nq = prefs().nightQuiet ?? { on: false, from: 23, to: 7, percent: 30 };
          const save = (patch: Partial<typeof nq>) => updatePrefs((x) => (x.nightQuiet = { ...(x.nightQuiet ?? nq), ...patch }));
          const hours = (cur: number, key: 'from' | 'to') => {
            const sel = h('select', { class: 'input' }) as HTMLSelectElement;
            for (let i = 0; i < 24; i++) {
              const o = h('option', { value: String(i), text: `${String(i).padStart(2, '0')}:00` }) as HTMLOptionElement;
              o.selected = i === cur;
              sel.append(o);
            }
            sel.addEventListener('change', () => save({ [key]: Number(sel.value) }));
            return sel;
          };
          const pct = h('select', { class: 'input' }) as HTMLSelectElement;
          for (const v of [15, 20, 30, 40, 50, 60]) {
            const o = h('option', { value: String(v), text: `−${v}%` }) as HTMLOptionElement;
            o.selected = v === nq.percent;
            pct.append(o);
          }
          pct.addEventListener('change', () => save({ percent: Number(pct.value) }));
          const tg = toggle(nq.on, (v) => save({ on: v }));
          tg.setAttribute('aria-label', T('Тише ночью'));
          return h('div', { class: 'row-actions' }, tg, hours(nq.from, 'from'), h('span', { class: 'muted small', text: '→' }), hours(nq.to, 'to'), pct);
        })(), T('В заданные часы громкость плавно становится тише на выбранную долю, утром возвращается. Ползунок громкости при этом не двигается.')),
        row(T('Если что-то сломалось'), copyLog, T('Копирует конец журнала программы, его можно отправить вместе с описанием ошибки.')),
        row(T('Для стрима (OBS)'), toggle(ov.on, (v) => void ovApply({ on: v })), T('Страница для OBS: играющий трек и текущая строка текста. Доступна только на этом компьютере. В OBS: Источники → + → Браузер → вставьте адрес, ширина 900, высота 200.')),
        row(T('Адрес страницы'), h('div', { class: 'row-actions' }, ovUrl, ovCopy), T('Вид задаётся в адресе: ?size=40 (размер) &color=ffffff (цвет) &cover=0 (без обложки) &next=0 (без следующей строки) &lyrics=0 (без текста) &hide=pause (прятать на паузе).')),
        row(T('Порт страницы'), ovPort),
        row(T('Отчёт об ошибке'), report, T('Файл на рабочем столе: версия, система, настройки сети и конец журнала. Токены, ключи, ссылки подписок и имя пользователя Windows из него вырезаются, его можно отправлять.')),
        // the anonymous count of users: a quiet line at the bottom (what it sends is told in the README and the notes of the version)
        h(
          'div',
          { class: 'row-actions' },
          h('span', { class: 'muted small', text: T('Анонимная статистика (случайный номер, версия, система; раз в сутки)') }),
          h('div', { class: 'spacer' }),
          toggle(statsAnon, (v) => void api.statsSet(v).catch((e) => toast(errorMessage(e), 'error'))),
        ),
        h('div', { class: 'row-actions' }, version, h('div', { class: 'spacer' }), check),
      ),
    );
    const relocate=(box:HTMLElement,title:string,labels:string[])=>{const rows=[...this.systemBox.querySelectorAll<HTMLElement>('.set-row')].filter(el=>labels.includes(el.querySelector('.set-label>div')?.textContent??''));box.replaceChildren(group(title,...rows));};
    relocate(this.soundBehaviorBox,T('Поведение воспроизведения'),[T('Мгновенный старт защищённых треков'),T('Пауза во время звонка'),T('Пауза в полноэкранной игре'),T('Тише ночью')]);
    relocate(this.streamingBox,T('Для стрима (OBS)'),[T('Для стрима (OBS)'),T('Адрес страницы'),T('Порт страницы')]);
    relocate(this.privacyBox,T('Видимость для друзей'),[T('Показывать друзьям, что я слушаю')]);
  }
}
