import { api, coverUrl, errorMessage, type DownloadJob } from './api';
import { h, toast } from './dom';
import { icon, iconButton, I } from './icons';
import { T } from './i18n';

type Card = { el: HTMLElement; note: HTMLElement; progress: HTMLProgressElement; control: HTMLButtonElement; remove: HTMLButtonElement };

/** Reuse rows on progress events so keyboard focus survives a segment completing. */
export class DownloadQueuePanel {
  readonly el = h('section', { class: 'download-queue', 'aria-label': T('Очередь скачивания') });
  private title = h('h3');
  private rows = h('div');
  private pause = h('button', { type: 'button', class: 'btn', text: T('Пауза всех') });
  private resume = h('button', { type: 'button', class: 'btn', text: T('Продолжить все') });
  private cards = new Map<number, Card>();
  private jobs: DownloadJob[] = [];
  private revision = 0;
  private busy = new Set<number | null>();

  constructor() {
    this.el.hidden = true;
    this.el.append(
      h('div', { class: 'profile-folder' }, this.title, this.pause, this.resume),
      h('p', { class: 'muted small', text: T('Загрузки сохраняются после закрытия программы. После перезапуска нажмите «Продолжить».') }),
      this.rows,
    );
    this.pause.addEventListener('click', () => void this.act(null, 'pause'));
    this.resume.addEventListener('click', () => void this.act(null, 'resume'));
  }

  async load(): Promise<void> {
    const revision = this.revision;
    const jobs = await api.downloadsQueue();
    if (revision === this.revision) this.update(jobs);
  }

  update(jobs: DownloadJob[]): void {
    this.revision++;
    this.jobs = jobs;
    this.el.hidden = jobs.length === 0;
    this.title.textContent = T('Загрузки: {0}', jobs.length);
    this.pause.disabled = this.busy.has(null) || !jobs.some(j => j.status === 'queued' || j.status === 'downloading');
    this.resume.disabled = this.busy.has(null) || !jobs.some(j => j.status === 'paused' || j.status === 'failed');
    const ids = new Set(jobs.map(j => j.id));
    for (const [id, card] of this.cards) if (!ids.has(id)) { card.el.remove(); this.cards.delete(id); }
    jobs.forEach((job, index) => {
      let card = this.cards.get(job.id);
      if (!card) {
        const url = coverUrl(job.track.artwork_url, 't67x67');
        const cover = url ? h('img', { class: 'row-cover', alt: '', src: url })
          : h('span', { class: 'row-cover download-job-placeholder' }, icon(I.track));
        const note = h('div', { class: 'muted small download-job-note', role: 'status' });
        const progress = h('progress', { max: 100, value: 0, 'aria-label': T('Ход скачивания') });
        const control = iconButton(I.pause, T('Пауза'));
        const remove = iconButton(I.close, T('Убрать загрузку и временные данные'));
        control.addEventListener('click', () => {
          const current = this.jobs.find(j => j.id === job.id);
          if (current) void this.act(job.id, current.status === 'queued' || current.status === 'downloading' ? 'pause' : 'resume');
        });
        remove.addEventListener('click', () => void this.act(job.id, 'remove'));
        const el = h('div', { class: 'profile-row download-job', 'data-download-id': String(job.id) }, cover,
          h('div', { class: 'row-main' }, h('div', { class: 'row-title', text: job.track.title, dir: 'auto' }),
            h('div', { class: 'row-artist', text: job.track.artist, dir: 'auto' }), note, progress),
          h('div', { class: 'profile-actions' }, control, remove));
        card = { el, note, progress, control, remove };
        this.cards.set(job.id, card);
      }
      card.el.title = job.directory;
      const percent = job.progress.total > 0 ? Math.min(100, Math.floor(job.progress.completed * 100 / job.progress.total)) : 0;
      const size = T('{0} МБ', (job.progress.bytes / 1048576).toFixed(1));
      const label = job.status === 'queued' ? T('В очереди скачивания')
        : job.status === 'paused' ? T('На паузе')
        : job.status === 'failed' ? T('Не удалось скачать')
        : job.status === 'removing' ? T('Удаление…')
        : job.progress.total === 0 ? T('Подготовка…')
        : percent === 100 ? T('Сохранение…') : T('Скачивание: {0}%', percent);
      card.note.textContent = [label, job.progress.bytes ? size : '', job.error ?? ''].filter(Boolean).join(' · ');
      card.progress.value = percent;
      card.progress.hidden = job.progress.total === 0;
      const paused = job.status === 'paused' || job.status === 'failed';
      card.control.replaceChildren(...iconButton(paused ? (job.status === 'failed' ? I.refresh : I.play) : I.pause, '').childNodes);
      const action = T(job.status === 'failed' ? 'Повторить загрузку' : paused ? 'Продолжить загрузку' : 'Приостановить загрузку');
      card.control.title = action;
      card.control.setAttribute('aria-label', action);
      card.control.disabled = job.status === 'removing' || this.busy.has(job.id) || this.busy.has(null);
      card.remove.disabled = job.status === 'removing' || this.busy.has(job.id) || this.busy.has(null);
      if (this.rows.children[index] !== card.el) this.rows.insertBefore(card.el, this.rows.children[index] ?? null);
    });
  }

  private async act(id: number | null, operation: 'pause' | 'resume' | 'remove'): Promise<void> {
    if (this.busy.has(id)) return;
    this.busy.add(id);
    this.update(this.jobs);
    try { await api.downloadQueueAction(id, operation); await this.load(); }
    catch (e) { toast(errorMessage(e), 'error'); }
    finally { this.busy.delete(id); this.update(this.jobs); }
  }
}
