// Karaoke renderer shared by the side panel and the fullscreen view.
// The 12 Hz loop runs only while: lyrics are synced, the view is visible and music plays.
import { api, type LyricLine, type Lyrics, type Word } from './api';
import { clock } from './clock';
import { h, isVisible, onVisibilityChange } from './dom';
import type { Highlight } from './prefs';
import { store } from './store';

interface RenderedLine {
  el: HTMLElement;
  line: LyricLine;
  /** word spans + their timings (real or estimated) */
  words: { el: HTMLElement; w: Word }[];
}

const USER_SCROLL_PAUSE_MS = 4000;
// words of fast reading last 150 to 250 ms: 12 updates a second were too coarse, a word was shown up to 80 ms late.
const TICK_MS = 33;
/** The sound leaves the speakers a little after the player counted it (the output buffer): the words are lit this much ahead. */
const LEAD_MS = 70;

export class LyricsView {
  readonly el: HTMLDivElement;
  private lines: RenderedLine[] = [];
  private lyrics: Lyrics | null = null;
  private activeLine = -1;
  private activeWord = -1;
  private frame = 0;
  private shown = true;
  private userScrollUntil = 0;
  highlight: Highlight = 'word';
  offset = 0;
  /** a translation of each line (same order), shown small under the line; null = none */
  private translations: string[] | null = null;

  constructor(className: string) {
    this.el = h('div', { class: `lyrics-view ${className}` });
    this.el.addEventListener('wheel', () => (this.userScrollUntil = performance.now() + USER_SCROLL_PAUSE_MS), { passive: true });
    this.el.addEventListener('click', (e) => {
      const lineEl = (e.target as HTMLElement).closest('[data-line]') as HTMLElement | null;
      const line = lineEl ? this.lines[Number(lineEl.dataset.line)]?.line : undefined;
      if (line?.start_ms !== null && line?.start_ms !== undefined && this.lyrics?.synced) {
        void api.seek(Math.max(0, line.start_ms - this.offset));
        clock.reset(line.start_ms - this.offset);
        this.userScrollUntil = 0;
      }
    });
    clock.on(() => this.kick());
    store.on('player', () => this.kick());
    onVisibilityChange(() => this.kick());
  }

  setShown(shown: boolean): void {
    this.shown = shown;
    this.kick();
  }

  /** A message in place of the text; `action` adds a button under it («Искать текст заново»). */
  setMessage(text: string, action?: { label: string; run: () => void }): void {
    this.lyrics = null;
    this.lines = [];
    const box = h('div', { class: 'empty', text });
    if (action) {
      const b = h('button', { type: 'button', class: 'btn btn-quiet ly-retry', text: action.label });
      b.addEventListener('click', action.run);
      box.append(h('div', {}, b));
    }
    this.el.replaceChildren(box);
    this.stop();
  }

  setLyrics(l: Lyrics): void {
    this.lyrics = l;
    this.render();
  }

  setTranslations(t: string[] | null): void {
    this.translations = t;
    this.rerender();
  }

  rerender(): void {
    if (this.lyrics) this.render();
  }

  private render(): void {
    const l = this.lyrics!;
    this.activeLine = -1;
    this.activeWord = -1;
    const frag = document.createDocumentFragment();
    this.lines = [];
    const wordMode = l.synced && this.highlight === 'word';
    l.lines.forEach((line, i) => {
      const isSection = /^\s*\[.*\]\s*$/.test(line.text) || /^\s*\(.*\)\s*$/.test(line.text) && !l.synced;
      const el = h('div', { class: `ly-line${isSection ? ' ly-section' : ''}${line.text.trim() ? '' : ' ly-gap'}`, dir: 'auto', 'data-line': i });
      const words: RenderedLine['words'] = [];
      if (wordMode && line.words.length && line.text.trim() && line.start_ms !== null) {
        for (const w of line.words) {
          const span = h('span', { class: 'w', text: w.text });
          el.append(span);
          words.push({ el: span, w });
        }
      } else {
        el.textContent = line.text || ' ';
      }
      if (!l.synced || line.start_ms===null) el.classList.add('ly-static');
      const tr = this.translations?.[i]?.trim();
      if (tr && tr.toLowerCase() !== line.text.trim().toLowerCase()) el.append(h('div', { class: 'ly-tr', dir: 'auto', text: tr }));
      frag.append(el);
      this.lines.push({ el, line, words });
    });
    this.el.replaceChildren(frag);
    this.el.scrollTop = 0;
    this.kick();
  }

  /** (Re)start or stop the animation loop depending on conditions. */
  private kick(): void {
    const run = !!this.lyrics?.synced && this.shown && isVisible() && this.highlight !== 'none';
    if (!run) {
      this.stop();
      if (this.lyrics?.synced && this.highlight !== 'none') this.tick(); // static frame (paused)
      return;
    }
    this.tick();
    if (clock.playing && !this.frame) this.loop();
    if (!clock.playing) this.stop();
  }

  /** ~12 updates/s: enough for word highlighting, far cheaper than 60 fps rAF. */
  private loop = (): void => {
    this.frame = window.setTimeout(() => {
      this.frame = 0;
      this.tick();
      if (clock.playing && this.shown && isVisible()) this.loop();
    }, TICK_MS);
  };

  private stop(): void {
    if (this.frame) window.clearTimeout(this.frame);
    this.frame = 0;
  }

  private tick(): void {
    if (!this.lyrics?.synced || !this.lines.length) return;
    const t = clock.now() + this.offset + LEAD_MS;
    const idx = findLine(this.lines, t);
    if (idx !== this.activeLine) {
      this.lines.forEach((r, i) => {
        r.el.classList.toggle('is-past', i < idx);
        r.el.classList.toggle('is-current', i === idx);
      });
      if (this.activeLine >= 0) this.lines[this.activeLine]?.words.forEach((x) => x.el.classList.remove('is-sung', 'is-now'));
      this.activeLine = idx;
      this.activeWord = -1;
      this.scrollTo(idx);
    }
    if (this.highlight !== 'word' || idx < 0) return;
    const words = this.lines[idx]!.words;
    let wi = -1;
    for (let k = 0; k < words.length; k++) if (words[k]!.w.start_ms <= t) wi = k;
    if (wi !== this.activeWord) {
      words.forEach((x, k) => {
        x.el.classList.toggle('is-sung', k < wi);
        x.el.classList.toggle('is-now', k === wi);
      });
      this.activeWord = wi;
    }
  }

  private scrollTo(idx: number): void {
    if (idx < 0 || performance.now() < this.userScrollUntil) return;
    const el = this.lines[idx]!.el;
    const target = el.offsetTop - this.el.clientHeight * 0.4 + el.offsetHeight / 2;
    this.el.scrollTo({ top: Math.max(0, target), behavior: 'smooth' });
  }
}

function findLine(lines: RenderedLine[], t: number): number {
  let ans = -1;
  let latest=-Infinity;
  // Automatic alignment can leave unconfirmed lines without timestamps.
  lines.forEach((r,i)=>{const start=r.line.start_ms;if(start!==null&&start<=t&&start>=latest){latest=start;ans=i;}});
  // skip empty "gap" lines: highlight nothing during instrumental breaks
  if (ans >= 0 && !lines[ans]!.line.text.trim()) return -1;
  return ans;
}
