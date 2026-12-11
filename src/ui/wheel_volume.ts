// The wheel over the volume: 1 % a notch, so that the level can be set exactly. The level is kept here and updated
// at once (reading it from the player's snapshot made fast turns stand on one value), a touchpad's small steps add up,
// and the setting is saved a moment after the last turn, not at every notch.
import { store } from './store';

const NOTCH = 100; // deltaY of one notch of a mouse wheel
const IDLE_MS = 600;
const SAVE_MS = 400;

let level: number | null = null;
let stamp = 0;
let rest = 0;
let saver: number | undefined;
let lastSnapshot: number | undefined;

/** A direct slider/mute/key change invalidates a delayed wheel save. */
export function volumeChanged(v: number): void {
  if (!Number.isFinite(v)) return;
  level = Math.min(1,Math.max(0,v));
  lastSnapshot = level;
  if(store.snapshot) store.snapshot.volume=level;
  rest=0;
  window.clearTimeout(saver);
}

/** `apply(v, persist)` sets the volume (the UI and the player); returns true when the event was used. */
export function wheelVolume(e: WheelEvent, apply: (v: number, persist: boolean) => void): void {
  e.preventDefault();
  const now = performance.now();
  // a pause: start again from what the volume really is (a slider, the keys or the phone may have changed it)
  const snapshot=store.snapshot?.volume;
  if (level === null || now - stamp > IDLE_MS || snapshot!==lastSnapshot) {
    level = snapshot ?? level ?? 0.8;
    rest = 0;
  }
  lastSnapshot=snapshot;
  if (!Number.isFinite(e.deltaY)) return;
  stamp = now;
  // Mouse lines/pages are different units from pixel deltas; a large Windows
  // wheel event must never turn one gesture into a jump across the whole range.
  const delta=e.deltaMode===WheelEvent.DOM_DELTA_LINE ? -e.deltaY : e.deltaMode===WheelEvent.DOM_DELTA_PAGE ? -Math.sign(e.deltaY) : -e.deltaY/NOTCH;
  rest += Math.min(5,Math.max(-5,delta));
  const steps = Math.trunc(rest+Math.sign(rest)*1e-8);
  if (steps === 0) return;
  rest -= steps;
  if(Math.abs(rest)<1e-8) rest=0;
  level = Math.min(1, Math.max(0, Math.round((level + steps / 100) * 100) / 100));
  if (store.snapshot) store.snapshot.volume = level;
  lastSnapshot=store.snapshot?.volume;
  const v = level;
  apply(v, false);
  window.clearTimeout(saver);
  saver = window.setTimeout(() => apply(v, true), SAVE_MS);
}
