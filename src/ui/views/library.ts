// «Лайки»: Треки / Плейлисты / Альбомы / Артисты.
import { holdReorder } from '../hold_reorder';
import { api, errorMessage, fmtCount, type Playlist, type Track, type User } from '../api';
import { artistGrid, playlistGrid } from '../cards';
import { groupSeries } from '../playlist_series';
import { h, toast } from '../dom';
import { I } from '../icons';
import type { LibTab } from '../router';
import { SegTabs } from '../seg_tabs';
import { store } from '../store';
import { rowHeight, trackRowRenderer } from '../track_row';
import { ArraySource, PagedSource, VirtualList } from '../virtual_list';
import { btn, emptyState, signInPrompt, viewHead, type View } from './common';
import { importDialog } from '../import_dialog';
import { duplicatesDialog } from '../duplicates_dialog';
import { T } from '../i18n';
import { collectionFolders, folderOf, isPinned } from '../collections';
import { prefs } from '../prefs';
import {TrackFilters} from '../track_filters';
import {invoke} from '@tauri-apps/api/core';
import {listen} from '@tauri-apps/api/event';
interface ScanStatus{total:number;checked:number;phase:number}

export class LibraryView implements View {
  el: HTMLElement;
  private tabs: SegTabs<LibTab>;
  private body = h('div', { class: 'view-body' });
  private syncBtn: HTMLButtonElement;
  private importBtn = btn(T('Импорт'), I.download);
  private dupesBtn = btn(T('Дубли'), I.copy);
  private list: VirtualList<Track>;
  private trackTotal = 0;
  private qualityScan=h('div',{class:'muted small library-quality-progress',hidden:true,role:'status'});
  private filters=new TrackFilters(()=>void this.applyFilters());
  private filterLoad:Promise<Track[]>|null=null;
  private filteredTracks:Track[]=[];
  private filterSeq=0;
  private playlists: Playlist[] | null = null;
  private artists: User[] | null = null;
  private loadedTracks = false;
  private collectionFolder = '@all';

  constructor() {
    this.syncBtn = btn(T('Синхронизировать'), I.refresh);
    this.syncBtn.addEventListener('click', () => void this.sync());
    this.dupesBtn.title = T('Найти песни, лайкнутые несколько раз (разные загрузки одной песни)');
    this.dupesBtn.addEventListener('click', () => void duplicatesDialog());
    this.importBtn.title = T('Импорт плейлиста из Яндекс Музыки или Spotify');
    this.importBtn.addEventListener('click', () => importDialog(() => void this.loadPlaylists(true)));
    this.tabs = new SegTabs<LibTab>(
      [
        { key: 'tracks', label: T('Треки') },
        { key: 'playlists', label: T('Плейлисты') },
        { key: 'albums', label: T('Альбомы') },
        { key: 'artists', label: T('Артисты') },
      ],
      'tracks',
      () => this.renderTab(),
    );
    this.list = new VirtualList<Track>(new ArraySource(), trackRowRenderer(), rowHeight());
    this.list.onRowActivate((i) => (this.filters.active?api.playTracks(this.filteredTracks,i):api.playLikes(i)).catch((e) => toast(errorMessage(e),'error')));
    this.el = h('section', { class: 'view' }, viewHead(T('Лайки'), h('div', { class: 'row-actions' }, this.dupesBtn, this.importBtn, this.syncBtn)), h('div', { class: 'tabs-row' }, this.tabs.el),this.filters.el, this.body);
    this.filters.el.before(this.qualityScan);
    void listen<ScanStatus>('quality:scan-progress',e=>this.renderQualityScan(e.payload));
    const refresh = () => this.list.refresh();
    store.on('player', refresh);
    store.on('quality',()=>{if(this.filters.active)void this.applyFilters();else refresh();});
    // the playing like follows the skips: when it leaves the screen, the list moves to it
    let shownId: number | null = null;
    store.on('player', () => {
      const s = store.snapshot;
      const id = s?.track?.id ?? null;
      if (id === shownId) return;
      shownId = id;
      if (s && s.source === 'likes' && !s.shuffle && this.tabs.value === 'tracks') this.list.reveal(this.filters.active?this.filteredTracks.findIndex(t=>t.id===id):s.queue_pos);
    });
    // a like or an unlike shows in the list at once, no «Синхронизировать» needed
    let likesTimer = 0;
    store.on('likes', () => {
      refresh();
      window.clearTimeout(likesTimer);
      likesTimer = window.setTimeout(() => void this.reloadTracks(true), 400);
    });
    // hold a track and drag it: the likes in an order of your own (kept in the app; SoundCloud sorts by date)
    holdReorder(this.list.el, {
      scroller: this.list.el,
      enabled:()=>!this.filters.active,
      onMove: (from, to) =>
        void api
          .likesMove(from, to)
          .then(() => this.reloadTracks(true))
          .catch((e) => toast(errorMessage(e), 'error')),
    });
    store.on('dislikes', refresh);
    window.addEventListener('sc:playlists', () => void this.loadPlaylists(false));
    window.addEventListener('sc:collections', () => {if(this.tabs.value==='playlists'||this.tabs.value==='albums')this.renderTab();});
  }

  show(tab?: LibTab): void {
    void invoke<ScanStatus>('quality_library_status').then(s=>this.renderQualityScan(s)).catch(()=>{});
    if (tab) this.tabs.select(tab);
    void this.refreshCounts();
    if (!this.loadedTracks) void this.reloadTracks();
    if (this.playlists === null) void this.loadPlaylists(false);
    if (this.artists === null) void this.loadArtists(false);
    this.renderTab();
  }
  private renderQualityScan(s:ScanStatus){
    this.qualityScan.hidden=!s.total||s.checked>=s.total;
    const phase=s.phase===1?T('Синхронизируем лайки'):s.phase===2?T('Проверяем доступные форматы'):s.phase===3?T('Пауза, чтобы не мешать работе'):s.phase===4?T('Недоступные источники проверим позже'):T('Фоновая проверка качества');
    this.qualityScan.textContent=`${phase} · ${s.checked} / ${s.total}`;
  }

  private renderTab(): void {
    const tab = this.tabs.value;
    this.syncBtn.hidden = false;this.filters.el.hidden=tab!=='tracks';
    // import makes playlists: shown where the playlists are
    this.importBtn.hidden = tab !== 'playlists';
    this.dupesBtn.hidden = tab !== 'tracks';
    if (tab === 'tracks') {
      this.body.replaceChildren(this.filters.active?(this.filteredTracks.length?this.list.el:emptyState(T('Нет треков с такими фильтрами.'))):(this.trackTotal || !this.loadedTracks ? this.list.el : this.emptyTracks()));
      this.list.refresh();
      return;
    }
    const scroller = h('div', { class: 'view-scroll' });
    if (tab === 'artists') {
      if (this.artists === null) scroller.append(emptyState(T('Загрузка…')));
      else if (!this.artists.length) scroller.append(emptyState(T('Вы пока ни на кого не подписаны.')));
      else scroller.append(artistGrid(this.artists));
    } else {
      const items = (this.playlists ?? []).filter((p) => (tab === 'albums' ? p.is_album : !p.is_album));
      if (this.playlists === null) scroller.append(emptyState(T('Загрузка…')));
      else if (!items.length) scroller.append(emptyState(tab === 'albums' ? T('Нет лайкнутых альбомов.') : T('Нет лайкнутых плейлистов.')));
      else {
        const folders = collectionFolders();
        if(this.collectionFolder.startsWith('folder:')&&!folders.includes(this.collectionFolder.slice(7)))this.collectionFolder='@all';
        const select = h('select',{class:'input','aria-label':T('Папка')},h('option',{value:'@all',text:T('Все папки')}),h('option',{value:'@none',text:T('Без папки')}),...folders.map(name=>h('option',{value:'folder:'+name,text:name})));
        select.value=this.collectionFolder;
        select.addEventListener('change',()=>{this.collectionFolder=select.value;this.renderTab();});
        scroller.append(h('div',{class:'row-actions pad'},select,h('span',{class:'muted small',text:T('Меню плейлиста: закрепить или переместить в папку.')})));
        const visible = groupSeries(items).filter(p=>this.collectionFolder==='@all'||(this.collectionFolder==='@none'?!folderOf(p.id):folderOf(p.id)===this.collectionFolder.slice(7)));
        const pins = prefs().collectionPins ?? [];
        const pinned = visible.filter(p=>isPinned(p.id)).sort((a,b)=>pins.indexOf(a.id)-pins.indexOf(b.id));
        const rest = visible.filter(p=>!isPinned(p.id));
        if(pinned.length)scroller.append(h('h3',{class:'pad',text:T('Закреплённые')}),playlistGrid(pinned));
        if(rest.length)scroller.append(playlistGrid(rest));
        if(!visible.length)scroller.append(emptyState(T('В этой папке пока пусто.')));
      }
    }
    this.body.replaceChildren(scroller);
  }

  private emptyTracks(): HTMLElement {
    return store.auth.has_credentials
      ? emptyState(T('Кэш пуст. Нажмите «Синхронизировать», чтобы загрузить лайки.'))
      : signInPrompt(T('Войдите в SoundCloud, чтобы увидеть свои лайки.'));
  }

  private async refreshCounts(): Promise<void> {
    try {
      const c = await api.libraryCounts();
      this.tabs.setCount('tracks', fmtCount(c.tracks));
      this.tabs.setCount('playlists', c.playlists ? fmtCount(c.playlists) : '');
      this.tabs.setCount('albums', c.albums ? fmtCount(c.albums) : '');
      this.tabs.setCount('artists', c.artists ? fmtCount(c.artists) : '');
    } catch {
      /* counts are cosmetic */
    }
  }

  private async reloadTracks(keepScroll = false): Promise<void> {
    try {
      this.trackTotal = await api.likesCount();
      this.loadedTracks = true;
      this.filterLoad=null;this.filters.invalidateDates();
      if(this.filters.active){await this.applyFilters();if(this.tabs.value==='tracks')this.renderTab();return;}
      const source = new PagedSource<Track>(this.trackTotal, (o, l) => api.likesPage(o, l));
      if (keepScroll) this.list.replaceSource(source);
      else this.list.setSource(source);
      if (this.tabs.value === 'tracks') this.renderTab();
    } catch (e) {
      toast(errorMessage(e), 'error');
    }
  }

  private async applyFilters():Promise<void>{
    const seq=++this.filterSeq;
    if(!this.filters.active){this.filteredTracks=[];this.list.setSource(new PagedSource<Track>(this.trackTotal,(o,l)=>api.likesPage(o,l)));this.filters.setCount(this.trackTotal,this.trackTotal);if(this.tabs.value==='tracks')this.body.replaceChildren(this.trackTotal?this.list.el:this.emptyTracks());return;}
    try{
      const all=await(this.filterLoad??=this.loadFilterTracks());await this.filters.loadDates(all);
      if(seq!==this.filterSeq)return;this.filteredTracks=this.filters.apply(all);this.list.setSource(new ArraySource(this.filteredTracks));this.filters.setCount(this.filteredTracks.length,all.length);
      if(this.tabs.value==='tracks')this.body.replaceChildren(this.filteredTracks.length?this.list.el:emptyState(T('Нет треков с такими фильтрами.')));
    }catch(e){if(seq===this.filterSeq){this.filterLoad=null;toast(errorMessage(e),'error');}}
  }
  private async loadFilterTracks():Promise<Track[]>{const out:Track[]=[];for(let offset=0;offset<this.trackTotal;offset+=500){out.push(...await api.likesPage(offset,500));}return out;}

  private async loadPlaylists(force: boolean): Promise<void> {
    if (!store.auth.has_credentials) return;
    try {
      this.playlists = await api.libraryPlaylists(force);
      void this.refreshCounts();
      if (this.tabs.value === 'playlists' || this.tabs.value === 'albums') this.renderTab();
    } catch (e) {
      this.playlists = this.playlists ?? [];
      toast(errorMessage(e), 'error');
    }
  }

  private async loadArtists(force: boolean): Promise<void> {
    if (!store.auth.has_credentials) return;
    try {
      this.artists = await api.libraryArtists(force);
      store.setFollowing(this.artists);
      void this.refreshCounts();
      if (this.tabs.value === 'artists') this.renderTab();
    } catch (e) {
      this.artists = this.artists ?? [];
      toast(errorMessage(e), 'error');
    }
  }

  async sync(): Promise<void> {
    this.syncBtn.disabled = true;
    try {
      const n = await api.likesSync();
      toast(T('Загружено лайков: {0}', n));
      await Promise.all([store.reloadSets(), this.reloadTracks(), this.loadPlaylists(true), this.loadArtists(true)]);
    } catch (e) {
      toast(errorMessage(e), 'error');
    } finally {
      this.syncBtn.disabled = false;
    }
  }

  /** Likes changed on SoundCloud (background sync) — re-read the cache. */
  reloadFromCache(): void {
    void this.reloadTracks();
    void this.refreshCounts();
  }

  setProgress(n: number): void {
    this.tabs.setCount('tracks', T('загрузка… {0}', n));
  }
}
