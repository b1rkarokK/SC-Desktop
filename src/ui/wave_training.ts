import type { Track } from './api';
import { prefs, updatePrefs } from './prefs';

export function trainingExcluded(id: number): boolean { return !!prefs().waveTrainingExcluded?.[String(id)]; }

export function setTrainingExcluded(id: number, title: string, tracks: Track[], excluded: boolean): void {
  updatePrefs(p => {
    const entries = { ...p.waveTrainingExcluded };
    if (excluded) entries[String(id)] = {title, trackIds: [...new Set(tracks.map(t => t.id))].slice(0, 20_000)};
    else delete entries[String(id)];
    p.waveTrainingExcluded = entries;
  });
}
