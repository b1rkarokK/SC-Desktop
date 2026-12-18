// «Поиск» по всему SoundCloud: Всё / Треки / Артисты / Плейлисты.
import { api, errorMessage, type Track } from '../api';
import { artistGrid, playlistGrid, userChips } from '../cards';
import { h, toast } from '../dom';
import { iconButton, icon, I } from '../icons';
import { SegTabs } from '../seg_tabs';
import { store } from '../store';
import { rowHeight, trackRowRenderer } from '../track_row';
import { ArraySource, VirtualList } from '../virtual_list';
import { emptyState, sectionTitle, staticTrackList, type View } from './common';
import { T } from '../i18n';
import { prefs, updatePrefs } from '../prefs';
import {groupSearchTracks,rememberSourceGroups} from '../search_groups';
import {TrackFilters} from '../track_filters';

type Tab = 'all' | 'tracks' | 'users' | 'playlists';

export class SearchView implements View {
  el: HTMLElement;
  private input: HTMLInputElement;
  private tabs: SegTabs<Tab>;
  private body = h('div', { class: 'view-body' });
  private query = '';
  private history: string[] = [];
  private historyEl = h('div', { id: 'search-history', class: 'search-history', role: 'group', 'aria-label': T('История поиска') });
  private historyRows = h('div', { class: 'search-history-rows' });
  private historyOpen = false;
  private timer = 0;
  private started = false;
  private scroll = 0;
  private provider = h('select', { class: 'input select search-provider', 'aria-label': T('Источник музыки') },
    h('option', { value: 'all', text: T('Все источники') }),
    h('option', { value: 'soundcloud', text: 'SoundCloud' }), h('option', { value: 'audius', text: 'Audius' }), h('option', { value: 'archive', text: 'Internet Archive' }), h('option', { value: 'yandex', text: 'Яндекс Музыка' }));
  private seq = 0;
  private rawTracks:Track[]=[];
  private allResults:Awaited<ReturnType<typeof api.searchAll>>|null=null;
  private filters=new TrackFilters(()=>void this.applyFilters(),false);
  private moreButton=h('button',{class:'btn search-load-more',type:'button',hidden:true,text:T('Загрузить ещё результаты')});
  private filterSeq=0;
  // tracks tab (virtualized, paged)
  private source = new ArraySource<Track>();
  private list: VirtualList<Track>;
  private nextOffset: number | null = null;
  private busy = 0;

  constructor() {
    const saved = prefs().search;
    this.provider.value = ['all','soundcloud','audius','archive','yandex'].includes(saved?.provider ?? '') ? saved!.provider! : 'all';
    this.provider.addEventListener('change', () => void this.run(true));
    const seen = new Set<string>();
    this.history = (Array.isArray(saved?.history) ? saved.history : []).filter((q): q is string => typeof q === 'string')
      .map((q) => q.trim().slice(0, 500)).filter((q) => {
        const key = q.toLowerCase();
        if (!q || seen.has(key)) return false;
        seen.add(key); return true;
      }).slice(0, 20);
    const tab: Tab = saved && ['all', 'tracks', 'users', 'playlists'].includes(saved.tab) ? saved.tab : 'all';
    this.input = h('input', { type: 'search', maxlength: 500, autocomplete: 'off', class: 'input search-input', placeholder: T('Треки, артисты, плейлисты…'), 'aria-label': T('Поиск'), 'aria-controls': 'search-history', 'aria-expanded': 'false' });
    this.input.value = typeof saved?.query === 'string' ? saved.query.slice(0, 500) : '';
    const clear = iconButton(I.close, T('Очистить'));
    clear.addEventListener('click', () => {
      this.input.value = '';
      this.input.focus();
      void this.run();
    });
    this.input.addEventListener('input', () => {
      window.clearTimeout(this.timer);
      this.timer = window.setTimeout(() => void this.run(), 450);
    });
    this.input.addEventListener('keydown', (e) => {
      if (e.key === 'Enter') {
        this.closeHistory();
        void this.run(true, true);
      } else if (e.key === 'Escape') {
        this.closeHistory();
        e.preventDefault();
        e.stopPropagation();
      } else if (e.key === 'ArrowDown') {
        this.openHistory();
        this.historyEl.querySelector<HTMLButtonElement>('.search-history-query')?.focus();
        e.preventDefault();
      }
    });
    this.input.addEventListener('focus', () => this.openHistory());
    this.input.addEventListener('click', () => this.openHistory());
    this.tabs = new SegTabs<Tab>(
      [
        { key: 'all', label: T('Всё') },
        { key: 'tracks', label: T('Треки') },
        { key: 'users', label: T('Артисты') },
        { key: 'playlists', label: T('Плейлисты') },
      ],
      tab,
      () => void this.run(true),
    );
    this.list = new VirtualList<Track>(this.source, trackRowRenderer(), rowHeight());
    this.list.onRowActivate((i) => {const query=this.query;void api.playTracks(this.source.items, i).then(()=>this.rememberQuery(query)).catch((e) => toast(errorMessage(e), 'error'));});
    const refresh = () => this.list.refresh();
    store.on('player', refresh);
    store.on('quality',()=>{if(this.filters.active)void this.applyFilters(true);else this.list.refresh();});
    this.moreButton.addEventListener('click',()=>void this.more(this.seq));
    store.on('likes', ()=>{refresh();this.filters.invalidateDates();if(this.filters.active)window.setTimeout(()=>void this.applyFilters(),400);});
    store.on('dislikes', refresh);

    const box = h('div', { class: 'search-box' }, icon(I.search), this.input, clear);
    const searchArea = h('div', { class: 'search-area' }, h('header', { class: 'view-head' }, box), this.historyEl);
    // Hide after the click is delivered: collapsing this in-flow list on
    // pointerdown moves the tabs away before pointerup and cancels their click.
    document.addEventListener('click', (event) => {
      if (!event.composedPath().includes(searchArea)) this.closeHistory();
    });
    searchArea.addEventListener('focusout', (event) => {
      const next = event.relatedTarget as Node | null;
      if (!searchArea.contains(next) && !this.el.contains(next)) this.closeHistory();
    });
    searchArea.addEventListener('keydown', (event) => {
      if (event.key === 'Escape') { this.closeHistory(); this.input.focus({ preventScroll: true }); this.closeHistory(); }
    });
    this.el = h(
      'section',
      { class: 'view' },
      searchArea,
      h('div', { class: 'tabs-row' }, this.tabs.el, h('div', { class: 'spacer' }), this.provider),
      this.filters.el,this.body,this.moreButton,
    );
    this.el.addEventListener('wheel',()=>this.closeHistory(),{capture:true,passive:true});
    this.body.addEventListener('scroll',()=>this.closeHistory(),true);
    this.filters.el.addEventListener('pointerenter',()=>this.closeHistory());
    this.body.addEventListener('pointerenter',()=>this.closeHistory());
    this.historyEl.append(h('div',{class:'search-history-clip'},this.historyRows));
    this.body.append(emptyState(T('Введите название песни или исполнителя.')));
    this.renderHistory();
  }

  show(): void {
    this.input.focus({ preventScroll: true });
    this.closeHistory();
    // Existing results/tab stay mounted in this view across navigation. Only
    // a newly opened window needs to fetch the remembered query again.
    if (!this.started && this.input.value.trim()) void this.run(true, false);
    const scroller = this.body.querySelector<HTMLElement>('.vlist, .view-scroll');
    if (scroller) scroller.scrollTop = this.scroll;
    this.list.refresh();
  }

  hide(): void {
    this.closeHistory();
    this.scroll = this.body.querySelector<HTMLElement>('.vlist, .view-scroll')?.scrollTop ?? 0;
  }

  private save(): void {
    updatePrefs((p) => { p.search = { query: this.query, tab: this.tabs.value, history: [...this.history], provider: this.provider.value }; });
  }

  private openHistory(): void {
    this.historyOpen = this.history.length > 0;
    this.syncHistoryVisibility();
    this.input.setAttribute('aria-expanded', String(this.historyOpen));
  }

  private closeHistory(): void {
    this.historyOpen = false;
    this.syncHistoryVisibility();
    this.input.setAttribute('aria-expanded', 'false');
  }

  private renderHistory(): void {
    if (!this.history.length) this.closeHistory();
    this.syncHistoryVisibility();
    const rows = this.history.map((query) => {
      const use = h('button', { type: 'button', class: 'search-history-query', text: query, title: query, 'aria-label': T('Искать «{0}»', query) });
      use.addEventListener('click', () => {
        this.input.value = query; this.input.focus({ preventScroll: true }); this.closeHistory(); void this.run(true, true);
      });
      const remove = iconButton(I.close, T('Удалить запрос «{0}»', query));
      remove.addEventListener('click', () => {
        const index = this.history.indexOf(query);
        this.history = this.history.filter((q) => q !== query);
        this.save(); this.renderHistory();
        this.openHistory();
        const buttons = this.historyEl.querySelectorAll<HTMLButtonElement>('.search-history-query');
        (buttons[Math.min(index, buttons.length - 1)] ?? this.input).focus({ preventScroll: true });
      });
      return h('div', { class: 'search-history-item' }, use, remove);
    });
    this.historyRows.replaceChildren(...rows);
  }

  private syncHistoryVisibility():void {
    this.historyEl.classList.toggle('is-open',this.historyOpen);
    this.historyEl.inert=!this.historyOpen;
    this.historyEl.setAttribute('aria-hidden',String(!this.historyOpen));
  }

  private rememberQuery(query:string):void {
    const q=query.trim();if(!q)return;
    this.history=[q,...this.history.filter(old=>old.toLowerCase()!==q.toLowerCase())].slice(0,20);
    this.save();this.renderHistory();
  }

  private async run(force = false, remember = false): Promise<void> {
    window.clearTimeout(this.timer);
    const q = this.input.value.trim();
    if (q === this.query && !force) return;
    this.query = q;
    this.started = true;
    this.scroll = 0;
    this.nextOffset = null;
    if (remember) this.rememberQuery(q);
    this.save();
    this.renderHistory();
    const seq = ++this.seq;this.filterSeq++;this.rawTracks=[];this.allResults=null;this.moreButton.hidden=true;
    this.filters.el.hidden=this.tabs.value==='users'||this.tabs.value==='playlists';
    if (!q) {
      this.body.replaceChildren(emptyState(T('Введите название песни или исполнителя.')));
      return;
    }
    this.body.replaceChildren(emptyState(T('Поиск…')));
    try {
      const tab = this.tabs.value;
      if ((this.provider.value === 'audius' || this.provider.value === 'archive' || this.provider.value === 'yandex') && (tab === 'users' || tab === 'playlists')) {
        this.body.replaceChildren(emptyState(T('В этом источнике доступен поиск треков. Выберите вкладку «Треки».')));
        return;
      }
      if (tab === 'all') {
        const r = await api.searchAll(q, this.provider.value);
        if (seq !== this.seq) return;
        this.allResults=r;await this.applyFilters();
      } else if (tab === 'tracks') {
        const page = await api.searchTracks(q, 0, this.provider.value);
        if (seq !== this.seq) return;
        this.nextOffset = page.next_offset;
        this.rawTracks=page.tracks;await this.applyFilters();
      } else if (tab === 'users') {
        const users = await api.searchUsers(q);
        if (seq !== this.seq) return;
        this.body.replaceChildren(h('div', { class: 'view-scroll' }, users.length ? artistGrid(users) : emptyState(T('Ничего не найдено.'))));
      } else {
        const pls = await api.searchPlaylists(q);
        if (seq !== this.seq) return;
        this.body.replaceChildren(h('div', { class: 'view-scroll' }, pls.length ? playlistGrid(pls) : emptyState(T('Ничего не найдено.'))));
      }
    } catch (e) {
      if (seq === this.seq) this.body.replaceChildren(emptyState(errorMessage(e)));
    }
  }

  private async applyFilters(keepScroll=false):Promise<void>{
    const request=++this.filterSeq;const seq=this.seq;const tab=this.tabs.value;
    if(tab!=='all'&&tab!=='tracks')return;
    const items=tab==='all'?this.allResults?.tracks??[]:this.rawTracks;
    try{if(this.filters.active)await this.filters.loadDates(items);}catch(e){if(request===this.filterSeq)toast(errorMessage(e),'error');return;}
    if(request!==this.filterSeq||seq!==this.seq)return;
    const tracks=groupSearchTracks(this.filters.apply(items));rememberSourceGroups(tracks);this.filters.setCount(tracks.length,items.length,true);
    if(tab==='all'){
      const r=this.allResults;if(!r)return;const s=h('div',{class:'view-scroll pad'});
      if(r.users.length)s.append(sectionTitle(T('Артисты')),userChips(r.users.slice(0,3)));
      if(tracks.length){const query=this.query;const all=h('button',{class:'btn btn-quiet',type:'button',text:T('Показать все')});all.addEventListener('click',()=>this.tabs.select('tracks',true));s.append(sectionTitle(T('Треки'),all),staticTrackList(tracks.slice(0,8),()=>this.rememberQuery(query)));}
      if(r.playlists.length)s.append(sectionTitle(T('Плейлисты')),playlistGrid(r.playlists.slice(0,4)));
      if(!tracks.length&&!r.users.length&&!r.playlists.length)s.append(emptyState(T('Ничего не найдено с такими фильтрами.')));
      this.body.replaceChildren(s);this.moreButton.hidden=true;
    }else{
      this.source=new ArraySource<Track>(tracks,()=>this.filters.active?Promise.resolve(false):this.more(seq));if(keepScroll)this.list.replaceSource(this.source);else this.list.setSource(this.source);
      this.body.replaceChildren(tracks.length?this.list.el:emptyState(T('Ничего не найдено с такими фильтрами.')));this.moreButton.hidden=this.nextOffset===null;
    }
  }

  private async more(seq: number): Promise<boolean> {
    if (this.busy === seq || this.nextOffset === null || seq !== this.seq) return false;
    this.busy = seq;this.moreButton.disabled=true;
    try {
      const page = await api.searchTracks(this.query, this.nextOffset, this.provider.value);
      if (seq !== this.seq) return false;
      this.nextOffset = page.next_offset;
      this.rawTracks.push(...page.tracks);
      await this.applyFilters(true);
      return page.tracks.length > 0;
    } catch (e) {
      if (seq !== this.seq) return false;
      toast(errorMessage(e), 'error');
      this.nextOffset = null;
      return false;
    } finally {
      if (this.busy === seq) {this.busy = 0;this.moreButton.disabled=false;}
    }
  }
}
