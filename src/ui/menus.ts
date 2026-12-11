// Context menus for tracks, playlists, artists and lyrics.
import { api, errorMessage, isLocal, type Track, type User } from './api';
import { clock } from './clock';
import { confirmDialog } from './confirm';
import { loadSeries, type Series } from './playlist_series';
import { openMenu, type MenuItem } from './context_menu';
import { addToPlaylistMenu, addToSharedMenu } from './playlist_picker';
import { toast } from './dom';
import { I } from './icons';
import { openArtist, openPlaylist, openTrack, openTrackArtist } from './router';
import { store } from './store';
import { T } from './i18n';
import { shareDialog } from './share_dialog';
import { addToRoom, room } from './views/rooms';
import { trainingExcluded, setTrainingExcluded } from './wave_training';
import { chooseCollectionFolder, isPinned, togglePin } from './collections';

async function copy(text: string, done: string): Promise<void> {
  try {
    await navigator.clipboard.writeText(text);
    toast(done);
  } catch (e) {
    toast(errorMessage(e), 'error');
  }
}

function fail(e: unknown): void {
  toast(errorMessage(e), 'error');
}

/** `play`: how "Слушать" starts this track in its list context. */
export function trackMenu(e: MouseEvent, t: Track, play?: () => void): void {
  if(t.origin || (t.id>=2**48&&t.id<2**49)) return catalogMenu(e,t,play);
  // «Мои файлы»: not on SoundCloud, so only what makes sense for a file
  if (isLocal(t.id)) return localMenu(e, t, play);
  const liked = store.liked.has(t.id);
  const disliked = store.disliked.has(t.id);
  const isCurrent = store.currentId() === t.id;
  const items: MenuItem[] = [
    { label: T('Слушать'), icon: I.play, action: play ?? (() => void api.playTracks([t], 0).catch(fail)) },
    { label: T('Играть следующим'), icon: I.queueNext, action: () => void api.enqueue(t, true).then(() => !room.active() && toast(T('Будет следующим')), fail) },
    { label: T('В конец очереди'), icon: I.queueEnd, action: () => void api.enqueue(t, false).then(() => !room.active() && toast(T('Добавлен в очередь')), fail) },
    { label: T('Добавить в плейлист'), icon: I.playlistAdd, action: () => void addToPlaylistMenu(e, t) },
    { label: T('В общий плейлист'), icon: I.users, action: () => void addToSharedMenu(e, t) },
    'separator',
    { label: liked ? T('Убрать из лайков') : T('Лайкнуть'), icon: I.heart, on: liked, action: () => void store.setLiked(t, !liked) },
    { label: disliked ? T('Снова рекомендовать') : T('Не рекомендовать'), icon: I.dislike, on: disliked, action: () => void store.setDisliked(t, !disliked) },
    {
      label: T('Скачать'),
      icon: I.download,
      action: () => {
        void api.download(t).then(n => toast(T(n ? 'Добавлено в скачивания. Управление — Профиль → Скачанные.' : 'Трек уже скачан или находится в очереди.')), fail);
      },
    },
    { label: T('Волна по треку'), icon: I.wave, action: () => void api.waveStartFrom(t.id, null).then((n) => toast(T('Волна: {0} треков', n)), fail) },
    'separator',
    { label: T('Перейти к треку'), icon: I.track, action: () => openTrack(t.id) },
    { label: T('Перейти к автору'), icon: I.user, action: () => void openTrackArtist(t), disabled: !t.user_id },
    'separator',
  ];
  if (t.permalink_url) {
    const url = t.permalink_url;
    items.push({ label: T('Поделиться…'), icon: I.link, action: () => shareDialog(t) });
    items.push({ label: T('Скопировать ссылку'), icon: I.link, action: () => void copy(url, T('Ссылка скопирована')) });
    if (isCurrent) {
      items.push({
        label: T('Ссылка с текущей секундой'),
        icon: I.timecode,
        action: () => {
          const s = Math.floor(clock.now() / 1000);
          void copy(`${url}#t=${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`, T('Ссылка с таймкодом скопирована'));
        },
      });
    }
    items.push({ label: T('Открыть на SoundCloud'), icon: I.external, action: () => void api.openExternal(url) });
  }
  openMenu(e, items);
}

function catalogMenu(e:MouseEvent,t:Track,play?:()=>void):void {
  const liked=store.liked.has(t.id),disliked=store.disliked.has(t.id);
  const items:MenuItem[]=[
    {label:T('Слушать'),icon:I.play,action:play??(()=>void api.playTracks([t],0).catch(fail))},
    {label:T('Играть следующим'),icon:I.queueNext,action:()=>void api.enqueue(t,true).catch(fail)},
    {label:T('В конец очереди'),icon:I.queueEnd,action:()=>void api.enqueue(t,false).catch(fail)},
    'separator',
    {label:liked?T('Убрать из лайков'):T('Лайкнуть'),icon:I.heart,on:liked,action:()=>void store.setLiked(t,!liked)},
    {label:disliked?T('Снова рекомендовать'):T('Не рекомендовать'),icon:I.dislike,on:disliked,action:()=>void store.setDisliked(t,!disliked)},
    {label:T('Скачать оригинал'),icon:I.download,disabled:!t.origin?.capabilities.download_original,action:()=>void api.download(t).then(()=>toast(T('Добавлено в скачивания. Управление — Профиль → Скачанные.')),fail)},
    {label:T('Волна по треку'),icon:I.wave,action:()=>void api.waveStartFrom(t.id,null).catch(fail)},
    {label:T('Перейти к треку'),icon:I.track,action:()=>openTrack(t.id)},
    {label:T('Перейти к автору'),icon:I.user,action:()=>void openTrackArtist(t)},
  ];
  if(t.permalink_url){const url=t.permalink_url;items.push('separator',{label:T('Скопировать ссылку'),icon:I.link,action:()=>void copy(url,T('Ссылка скопирована'))},{label:T('Открыть источник'),icon:I.external,action:()=>void api.openExternal(url)});}
  openMenu(e,items);
}

function localMenu(e: MouseEvent, t: Track, play?: () => void): void {
  const fail = (err: unknown) => toast(errorMessage(err), 'error');
  openMenu(e, [
    { label: T('Слушать'), icon: I.play, action: play ?? (() => void api.playTracks([t], 0).catch(fail)) },
    { label: T('Играть следующим'), icon: I.queueNext, action: () => void api.enqueue(t, true).catch(fail) },
    { label: T('В конец очереди'), icon: I.queueEnd, action: () => void api.enqueue(t, false).catch(fail) },
    { label: T('В комнату'), icon: I.users, action: () => void addToRoom(t), disabled: !room.active() },
    'separator',
    {
      label: T('Сохранить в «Мои файлы»'),
      icon: I.download,
      action: () => void api.localKeep(t.id).then(() => toast(T('Сохранено в «Мои файлы»')), fail),
    },
    { label: T('Этого трека нет на SoundCloud'), icon: I.track, action: () => {}, disabled: true },
  ]);
}

export function playlistMenu(e: MouseEvent, p: Series): void {
  const play = async (shuffle: boolean) => {
    try {
      const page = await loadSeries(p);
      if (!page.tracks.length) return;
      await api.setShuffle(shuffle);
      await api.playTracks(page.tracks, shuffle ? Math.floor(Math.random() * page.tracks.length) : 0);
      void api.historyPlaylistAdd(p);
    } catch (err) {
      fail(err);
    }
  };
  const items: MenuItem[] = [
    { label: T('Слушать'), icon: I.play, action: () => void play(false) },
    { label: T('Перемешать'), icon: I.shuffle, action: () => void play(true) },
    {
      label: p.is_album ? T('Волна по альбому') : T('Волна по плейлисту'),
      icon: I.wave,
      action: () => void api.waveStartPlaylist(p.id).then((n) => toast(T('Волна: {0} треков', n)), fail),
    },
    { label: p.is_album ? T('Открыть альбом') : T('Открыть плейлист'), icon: I.playlist, action: () => openPlaylist(p.id, p) },
    { label: T(isPinned(p.id) ? 'Открепить' : 'Закрепить'), icon: isPinned(p.id) ? I.unpin : I.pin, action: () => togglePin(p.id) },
    { label: T('В папку…'), icon: I.folder, action: () => chooseCollectionFolder(p.id) },
    { label: T(trainingExcluded(p.id) ? 'Вернуть в обучение Волны' : 'Не учитывать в обучении Волны'), icon: I.wave,
      action: () => {
        const excluded = trainingExcluded(p.id);
        if (excluded) setTrainingExcluded(p.id,p.title,[],false);
        else void loadSeries(p).then(page => {setTrainingExcluded(p.id,p.title,page.tracks,true);toast(T('Плейлист исключён из обучения Волны'));},fail);
      } },
    { label: T('Перейти к автору'), icon: I.user, action: () => openArtist(p.user_id), disabled: !p.user_id },
    'separator',
  ];
  if (p.permalink_url) {
    const url = p.permalink_url;
    items.push({ label: T('Скопировать ссылку'), icon: I.link, action: () => void copy(url, T('Ссылка скопирована')) });
    items.push({ label: T('Открыть на SoundCloud'), icon: I.external, action: () => void api.openExternal(url) });
  }
  if (p.own && !p.is_album) {
    items.push('separator');
    items.push({ label: T('Удалить плейлист'), icon: I.trash, action: () => void deletePlaylist(p) });
  }
  openMenu(e, items);
}

/** Asks, deletes an own playlist on SoundCloud and tells the library to drop it. */
export async function deletePlaylist(p: Series): Promise<boolean> {
  const ok = await confirmDialog(T('Удалить плейлист «{0}»?', p.title), p.parts ? T('Это {0} плейлистов подряд, пропадут все и из SoundCloud. Песни в лайках останутся.', p.parts.length) : T('Он пропадёт и из SoundCloud. Песни в лайках останутся.'), T('Удалить'));
  if (!ok) return false;
  try {
    for (const x of p.parts ?? [p]) await api.playlistDelete(x.id);
    window.dispatchEvent(new Event('sc:playlists'));
    toast(T('Плейлист удалён'));
    return true;
  } catch (err) {
    fail(err);
    return false;
  }
}

export function artistMenu(e: MouseEvent, u: User): void {
  const following = store.following.has(u.id);
  const items: MenuItem[] = [
    { label: T('Открыть'), icon: I.user, action: () => openArtist(u.id) },
    { label: T('Волна по артисту'), icon: I.wave, action: () => void api.waveStartFrom(null, u.id).then((n) => toast(T('Волна: {0} треков', n)), fail) },
    { label: following ? T('Отписаться') : T('Подписаться'), icon: following ? I.following : I.plus, on: following, action: () => void store.setFollow(u, !following) },
    { label: T('Добавить в друзья'), icon: I.users, action: () => void api.friendRequest(u).then(() => toast(T('Запрос отправлен: {0}', u.username)), fail) },
    {
      label: T('Не ставить в волну'),
      icon: I.banArtist,
      action: () => void api.waveDislikeArtist(u.id, u.username).then(() => toast(T('{0} исключён из волны', u.username)), fail),
    },
    'separator',
  ];
  if (u.permalink_url) {
    const url = u.permalink_url;
    items.push({ label: T('Скопировать ссылку'), icon: I.link, action: () => void copy(url, T('Ссылка скопирована')) });
    items.push({ label: T('Открыть на SoundCloud'), icon: I.external, action: () => void api.openExternal(url) });
  }
  openMenu(e, items);
}

export function lyricsMenu(e: MouseEvent, text: string | null, url: string | null, reload: () => void): void {
  const selection = window.getSelection()?.toString() ?? '';
  const items: MenuItem[] = [];
  if (selection) items.push({ label: T('Скопировать выделенное'), icon: I.link, action: () => void copy(selection, T('Скопировано')) });
  if (text) items.push({ label: T('Скопировать весь текст'), icon: I.lyrics, action: () => void copy(text, T('Текст скопирован')) });
  items.push({ label: T('Искать текст заново'), icon: I.refresh, action: reload });
  if (url) items.push({ label: T('Открыть на Genius'), icon: I.external, action: () => void api.openExternal(url) });
  openMenu(e, items);
}
