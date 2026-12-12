import type { Track } from './api';
import { T } from './i18n';
export function showQuality(el:HTMLElement,track:Track|null|undefined):void {
  const q=track?.quality;
  el.hidden=!q || (!q.lossless && (q.bitrate_kbps ?? 0)<(q.codec==='AAC'?256:320));
  el.textContent=q ? (q.lossless?q.codec:`${q.bitrate_kbps} ${T('кбит/с')}`):'';
  el.title=q ? T('Последний проверенный файл: {0}, {1} Гц.',q.codec,q.sample_rate)+(q.bit_depth?` ${q.bit_depth} ${T('бит')}.`:''):'';
}
