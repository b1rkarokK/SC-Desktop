// Mini player (C2), its own small window (?mini=1): a capsule with the cover,
// the karaoke line and ▶; on hover it grows downward with the seek bar and
// every control of the big player; ≡ opens the queue below.
// The window follows the page's height (mini_resize), so the transparent
// rest of the screen never catches clicks.
import { listen } from '@tauri-apps/api/event';
import { invoke } from '@tauri-apps/api/core';
import { api, coverUrl, errorMessage, fmtTime, type Lyrics, type PlayerSnapshot, type RepeatMode, type Track } from './api';
import { clock } from './clock';
import { h, toast } from './dom';
import { T } from './i18n';
import { I, icon, iconButton, setIcon } from './icons';
import { lyricsData } from './lyrics_data';
import { loadPrefs, prefs, updatePrefs } from './prefs';
import { QueuePopover } from './queue_popover';
import { Slider } from './slider';
import { store } from './store';
import { loadAppearance } from './appearance';
import { QualityPicker } from './quality_picker';
import { initCoverAccent } from './cover_accent';

const POLL_MS = 250;
const COLLAPSE_AFTER_MS = 700;
/** The next lyric line shows this much before it is sung (never over the end of the current one). */
const LINE_LEAD_MS = 800;

export async function bootMini(): Promise<void> {
  document.documentElement.classList.add('mini');
  document.body.classList.add('mini');
  const cfg = await api.configGet();
  loadPrefs(cfg.ui);
  await loadAppearance(cfg.appearance_mode);
  initCoverAccent();
  new MiniPlayer(document.body);
}

class MiniPlayer {
  private box = h('div', { class: 'mini-box' });
  private cover = h('img', { class: 'mini-cover', alt: '', 'data-tauri-drag-region': true });
  private line = h('div', { class: 'mini-line', dir: 'auto', 'data-tauri-drag-region': true });
  private sub = h('div', { class: 'mini-sub', dir: 'auto', 'data-tauri-drag-region': true });
  private playBtn = iconButton(I.play, T('Воспроизвести'), 'mini-play');
  private panel = h('div', { class: 'mini-panel' });
  private time = h('span', { class: 'mini-time', text: '0:00' });
  private duration = h('span', { class: 'mini-time', text: '0:00' });
  private seek: Slider;
  private volume: Slider;
  private shuffleBtn = iconButton(I.shuffle, T('Перемешать'));
  private repeatBtn = iconButton(I.repeat, T('Повтор'));
  private queueBtn = iconButton(I.queue, T('Очередь'));
  private likeBtn = iconButton(I.heart, T('Лайкнуть'));
  /** the heart of the capsule itself: shows (and flips) whether the song is liked */
  private heart = iconButton(I.heart, T('Лайкнуть'), 'mini-heart');
  /** pinned: on top of every window (also over a game); unpinned: an ordinary window */
  private pinBtn = iconButton(I.pin, T('Закрепить поверх всех окон'));
  private pinned = true;
  private opacityBtn = iconButton(I.opacity, T('Прозрачность'));
  private opacityRow = h('div', { class: 'mini-opacity', hidden: true });
  private opacityValue = h('span', { class: 'mini-time' });
  private opacity: Slider;
  private textRow = h('div', { class: 'mini-opacity', hidden: true });
  private textValue = h('span', { class: 'mini-time' });
  private textOpacity: Slider;
  private queue = new QueuePopover();
  private quality = new QualityPicker(open=>{if(open)this.queue.setOpen(false);this.fit();});
  private expanded = false;
  private collapseTimer = 0;
  private poll = 0;
  private karaoke = 0;
  private ticker: Worker | null = null;
  private fitFrame = 0;
  private lastHeight = 0;
  private lyrics: Lyrics | null = null;
  private lastLine = '';

  constructor(host: HTMLElement) {
    const prev = iconButton(I.prev, T('Предыдущий'));
    const next = iconButton(I.next, T('Следующий'));
    const restore = iconButton(I.exitFullscreen, T('Открыть большое окно'));
    const close = iconButton(I.close, T('Закрыть мини-плеер'));
    const dislike = h('button',{type:'button',class:'btn btn-quiet'},icon(I.dislike),T('Не нравится'));
    dislike.addEventListener('click',()=>{const t=store.snapshot?.track;if(t)void store.setDisliked(t,true).catch(e=>toast(errorMessage(e),'error'));});
    const wave = h('button',{type:'button',class:'btn btn-quiet'},icon(I.wave),T('Моя волна'));
    wave.addEventListener('click',async()=>{wave.disabled=true;try{await api.waveStart();}catch(e){toast(errorMessage(e),'error');}finally{wave.disabled=false;}});
    prev.addEventListener('click', () => void api.prev());
    next.addEventListener('click', () => void api.next());
    this.playBtn.addEventListener('click', () => void api.toggle());
    restore.addEventListener('click', () => void invoke('mini_close', { restore: true }));
    close.addEventListener('click', () => void invoke('mini_close', { restore: false }));
    this.shuffleBtn.addEventListener('click', () => {
      const s = store.snapshot;
      if (!s?.shuffle) void api.setShuffle(true);
      else if (!s.smart && s.source !== 'wave') void api.setSmartShuffle(true);
      else void api.setShuffle(false);
    });
    this.repeatBtn.addEventListener('click', () => {
      const m: RepeatMode = store.snapshot?.repeat ?? 'off';
      void api.setRepeat(m === 'off' ? 'all' : m === 'all' ? 'one' : 'off');
    });
    this.queueBtn.addEventListener('click', () => this.queue.toggle());
    this.heart.addEventListener('click', () => this.likeBtn.click());
    this.pinBtn.addEventListener('click', () => {
      this.pinned = !this.pinned;
      void invoke('mini_set_pinned', { on: this.pinned });
      this.renderPin();
    });
    void invoke<boolean>('mini_is_pinned').then((p) => {
      this.pinned = p;
      this.renderPin();
    });
    this.likeBtn.addEventListener('click', () => {
      const t = store.snapshot?.track;
      if (t) void store.setLiked(t, !store.liked.has(t.id)).then(() => this.render());
    });
    // opacity at rest: 10 % … 100 %, remembered; hovering shows it solid
    this.opacity = new Slider(
      T('Прозрачность'),
      (v) => this.setOpacity(v, false),
      (v) => this.setOpacity(v, true),
    );
    this.opacityRow.append(h('span', { class: 'mini-time', text: T('Прозрачность') }), this.opacity.el, this.opacityValue);
    // the lyric line has its own: the capsule can be nearly clear while the words stay readable
    this.textOpacity = new Slider(
      T('Прозрачность текста'),
      (v) => this.setTextOpacity(v, false),
      (v) => this.setTextOpacity(v, true),
    );
    this.textRow.append(h('span', { class: 'mini-time', text: T('Текст') }), this.textOpacity.el, this.textValue);
    this.opacityBtn.addEventListener('click', () => {
      this.opacityRow.hidden = !this.opacityRow.hidden;
      this.textRow.hidden = this.opacityRow.hidden;
      this.opacityBtn.classList.toggle('is-on', !this.opacityRow.hidden);
      this.fit();
    });
    this.queue.init((open) => {
      if(open)this.quality.setOpen(false);
      this.queueBtn.classList.toggle('is-on', open);
      this.fit();
    });

    this.seek = new Slider(
      T('Позиция'),
      (v) => (this.time.textContent = fmtTime(v * (store.snapshot?.track?.duration_ms ?? 0))),
      (v) => {
        const d = store.snapshot?.track?.duration_ms ?? 0;
        if (d > 0) {
          clock.reset(v * d);
          void api.seek(v * d).catch((e) => toast(errorMessage(e), 'error'));
        }
      },
    );
    this.volume = new Slider(
      T('Громкость'),
      (v) => void api.setVolume(v, false),
      (v) => void api.setVolume(v, true),
    );

    const top = h(
      'div',
      { class: 'mini-top', 'data-tauri-drag-region': true },
      this.cover,
      h('div', { class: 'mini-text', 'data-tauri-drag-region': true }, this.line, this.sub),
      h('div', { class: 'mini-corner' }, restore, close),
      this.heart,
      this.playBtn,
    );
    this.panel.append(
      h('div', { class: 'mini-seek' }, this.time, this.seek.el, this.duration),
      h(
        'div',
        { class: 'mini-controls' },
        this.shuffleBtn,
        prev,
        this.playBtn.cloneNode(true) as HTMLElement,
        next,
        this.repeatBtn,
        this.queueBtn,
        this.likeBtn,
        this.pinBtn,
        this.opacityBtn,
        h('div', { class: 'mini-vol' }, icon(I.vol), this.volume.el),
      ),
      this.opacityRow,
      this.textRow,
      h('div',{class:'mini-tools'},dislike,wave),
      this.quality.el,
    );
    // the panel's own ▶ (the clone above only keeps the layout): wire it too
    const panelPlay = this.panel.querySelector('.mini-play') as HTMLButtonElement;
    panelPlay.addEventListener('click', () => void api.toggle());
    this.box.append(top, this.panel);
    this.queue.el.classList.add('mini-queue');
    host.append(this.box, this.queue.el);

    // double click on the capsule: back to the big window
    top.addEventListener('dblclick', (e) => {
      if (!(e.target as HTMLElement).closest('button')) void invoke('mini_close', { restore: true });
    });
    // grow on hover, shrink a moment after the pointer leaves
    document.body.addEventListener('mouseenter', () => this.setExpanded(true));
    document.body.addEventListener('mouseleave', () => {
      window.clearTimeout(this.collapseTimer);
      this.collapseTimer = window.setTimeout(() => {
        if (!this.queue.isOpen && !this.quality.isOpen && !document.querySelector('.slider.is-dragging')) this.setExpanded(false);
      }, COLLAPSE_AFTER_MS);
    });
    document.body.addEventListener('mouseenter', () => window.clearTimeout(this.collapseTimer));
    // a lyric line wrapping to two lines makes the capsule taller: the window follows
    const grow = new ResizeObserver(() => this.fit());
    grow.observe(this.box);
    // the queue fills in after it opens: the window grows with it
    grow.observe(this.queue.el);

    void listen<PlayerSnapshot>('player:state', (e) => {
      store.setSnapshot(e.payload);
      this.render();
    });
    void listen<Track>('player:track', (e) => {
      clock.reset(0);
      lyricsData.setTrack(e.payload);
    });
    void listen<number>('player:seek', (e) => clock.reset(e.payload));
    void listen<{ id: number; ms: number }>('player:lyrics-shift', (e) => lyricsData.setShift(e.payload.id, e.payload.ms));
    lyricsData.on((s) => {
      this.lyrics = s.kind === 'ready' && s.lyrics.found && s.lyrics.synced ? s.lyrics : null;
      this.lastLine = '';
      this.renderLine();
    });
    lyricsData.setWanted(true);
    void store.reloadSets().then(() => this.render());
    // a like made in the big window
    void listen<{ id: number; liked: boolean }>('like:set', (e) => {
      if (e.payload.liked) store.liked.add(e.payload.id);
      else store.liked.delete(e.payload.id);
      this.render();
    });
    this.setOpacity(prefs().miniOpacity ?? 1, false);
    this.setTextOpacity(prefs().miniTextOpacity ?? 1, false);
    void api.snapshot().then((s) => {
      store.setSnapshot(s);
      lyricsData.setTrack(s.track);
      this.render();
    });
    this.setExpanded(false);
  }

  private renderPin(): void {
    setIcon(this.pinBtn, this.pinned ? I.pin : I.unpin);
    this.pinBtn.classList.toggle('is-on', this.pinned);
    this.pinBtn.title = this.pinned ? T('Закреплено поверх всех окон. Нажмите, чтобы открепить') : T('Не закреплено. Нажмите, чтобы закрепить поверх всех окон');
  }

  /** 0 … 1 slider → 10 % … 100 % */
  private setOpacity(v: number, persist: boolean): void {
    const o = Math.round((0.1 + Math.min(1, Math.max(0, (v - 0.1) / 0.9)) * 0.9) * 100) / 100;
    document.documentElement.style.setProperty('--mini-opacity', String(o));
    this.opacityValue.textContent = `${Math.round(o * 100)}%`;
    if (!this.opacity.isDragging) this.opacity.set(o);
    if (persist) updatePrefs((p) => (p.miniOpacity = o));
  }

  /** 0 … 1 slider → 10 % … 100 %: the lyric line (while there is one; the title fades with the capsule) */
  private setTextOpacity(v: number, persist: boolean): void {
    const o = Math.round((0.1 + Math.min(1, Math.max(0, (v - 0.1) / 0.9)) * 0.9) * 100) / 100;
    document.documentElement.style.setProperty('--mini-text-opacity', String(o));
    this.textValue.textContent = `${Math.round(o * 100)}%`;
    if (!this.textOpacity.isDragging) this.textOpacity.set(o);
    if (persist) updatePrefs((p) => (p.miniTextOpacity = o));
  }

  private setExpanded(on: boolean): void {
    if (this.expanded === on && this.box.classList.contains(on ? 'is-open' : 'is-closed')) return;
    this.expanded = on;
    this.box.classList.toggle('is-open', on);
    this.box.classList.toggle('is-closed', !on);
    if (!on) this.queue.setOpen(false);
    this.fit();
  }

  /** The window as tall as what is shown, so empty space never catches clicks. */
  private fit(): void {
    if(this.fitFrame)return;
    this.fitFrame=requestAnimationFrame(() => {
      this.fitFrame=0;
      const hgt = Math.ceil(this.box.getBoundingClientRect().height + (this.queue.isOpen ? this.queue.el.getBoundingClientRect().height + 6 : 0)) + 8;
      if(hgt===this.lastHeight)return;
      this.lastHeight=hgt;
      void invoke('mini_resize', { height: hgt });
    });
  }

  private render(): void {
    const s = store.snapshot;
    const t = s?.track ?? null;
    const src = coverUrl(t?.artwork_url, 't67x67');
    if (src) {
      if (this.cover.getAttribute('src') !== src) this.cover.src = src;
    } else this.cover.removeAttribute('src');
    this.sub.textContent = t ? `${t.title} · ${t.artist}` : '';
    const playing = !!s && (s.playing || s.loading);
    this.box.querySelectorAll<HTMLButtonElement>('.mini-play').forEach((b) => {
      setIcon(b, playing ? I.pause : I.play, 16);
      b.title = playing ? T('Пауза') : T('Воспроизвести');
    });
    this.shuffleBtn.classList.toggle('is-on', !!s?.shuffle);
    setIcon(this.shuffleBtn, s?.smart ? I.smartShuffle : I.shuffle);
    setIcon(this.repeatBtn, s?.repeat === 'one' ? I.repeatOne : I.repeat);
    this.repeatBtn.classList.toggle('is-on', !!s && s.repeat !== 'off');
    const liked = !!t && store.liked.has(t.id);
    this.likeBtn.classList.toggle('is-on', liked);
    this.likeBtn.title = liked ? T('Убрать из лайков') : T('Лайкнуть');
    this.heart.classList.toggle('is-liked', liked);
    this.heart.title = this.likeBtn.title;
    this.heart.hidden = !t;
    this.duration.textContent = fmtTime(t?.duration_ms ?? 0);
    if (!this.volume.isDragging) this.volume.set(s?.volume ?? 0.8);
    clock.setRate(s?.speed ?? 1);
    clock.set(s?.position_ms ?? 0, !!s?.playing && !s.loading);
    this.renderLine();
    this.updateTimers();
  }

  /** The karaoke line, or the title when the song has no synced lyrics. */
  private renderLine(): void {
    const t = store.snapshot?.track;
    if (!t) {
      this.line.textContent = T('Ничего не играет');
      return;
    }
    const lines = this.lyrics?.lines;
    this.box.classList.toggle('has-lyrics', !!lines?.length);
    if (!lines?.length) {
      if (this.lastLine !== `title:${t.id}`) {
        this.lastLine = `title:${t.id}`;
        this.line.replaceChildren(h('span', { class: 'mini-title', text: t.title }));
      }
      return;
    }
    // the same clock as the big window's lyrics: with the user's shift
    const now = clock.now() + prefs().fs.offset;
    let i = -1;
    for (let k = 0; k < lines.length; k++) if ((lines[k]!.start_ms ?? Infinity) <= now) i = k;
    // the next line a little ahead of its time, so one can see what is coming; the singing is still lit by the real time
    const next = lines[i + 1];
    if (next && next.start_ms !== null && next.text.trim()) {
      const cur = i >= 0 ? lines[i]! : null;
      const curEnd = cur ? (cur.words.length ? cur.words[cur.words.length - 1]!.end_ms : (cur.end_ms ?? cur.start_ms ?? 0)) : 0;
      if (now >= Math.max(curEnd, next.start_ms - LINE_LEAD_MS)) i += 1;
    }
    const line = i >= 0 ? lines[i]! : null;
    if (!line || !line.text.trim()) {
      if (this.lastLine !== '♪') {
        this.lastLine = '♪';
        this.line.replaceChildren(h('span', { class: 'mini-title', text: t.title }));
      }
      return;
    }
    if (line.words.length) {
      const key = `${i}:${line.words.findIndex((w) => w.end_ms > now)}`;
      if (key === this.lastLine) return;
      this.lastLine = key;
      this.line.replaceChildren(
        ...line.words.map((w) =>
          h('span', { class: w.end_ms <= now ? 'w is-sung' : w.start_ms <= now ? 'w is-now' : 'w', text: w.text }),
        ),
      );
    } else if (this.lastLine !== String(i)) {
      this.lastLine = String(i);
      this.line.replaceChildren(h('span', { class: 'w is-now', text: line.text }));
    }
  }

  private updateTimers(): void {
    const playing = !!store.snapshot?.playing;
    if (playing && !this.poll) {
      this.poll = window.setInterval(() => {
        void api.position().then((ms) => {
          clock.set(ms, true);
          const d = store.snapshot?.track?.duration_ms ?? 0;
          if (!this.seek.isDragging) {
            this.seek.set(d ? ms / d : 0);
            this.time.textContent = fmtTime(ms);
          }
        });
      }, POLL_MS);
      // karaoke a little smoother than the position polling
      // a worker's timer is not throttled when the small window is covered by a full-screen app
      try {
        const url = URL.createObjectURL(new Blob(['setInterval(() => postMessage(0), 100)'], { type: 'text/javascript' }));
        this.ticker = new Worker(url);
        this.ticker.onmessage = () => this.renderLine();
        // blocked or failed: the plain timer instead
        this.ticker.onerror = () => {
          this.ticker?.terminate();
          this.ticker = null;
        };
        URL.revokeObjectURL(url);
      } catch {
        /* the plain timer below covers it */
      }
      // always there as well: if the worker never starts, the lyrics still run (the redraw is skipped when nothing changed)
      this.karaoke = window.setInterval(() => this.renderLine(), 250);
    } else if (!playing && this.poll) {
      window.clearInterval(this.poll);
      window.clearInterval(this.karaoke);
      this.ticker?.terminate();
      this.ticker = null;
      this.poll = this.karaoke = 0;
    }
  }
}
