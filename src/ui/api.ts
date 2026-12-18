// Typed bridge to the Rust commands (src-tauri/src/commands.rs).
import { convertFileSrc, invoke } from '@tauri-apps/api/core';
import { T, tr } from './i18n';

export interface Track {
  alternatives?: Track[];
  origin?: { reference: { provider: 'audius' | 'archive' | 'yandex'; id: string }; capabilities: { stream: boolean; download_original: boolean; local_favorite: boolean }; license_url?: string | null };
  quality?: { codec: string; lossless: boolean; bitrate_kbps: number | null; sample_rate: number; bit_depth: number | null } | null;
  id: number;
  title: string;
  artist: string;
  user_id: number;
  duration_ms: number;
  artwork_url: string | null;
  permalink_url: string | null;
  genre: string | null;
}

export interface User {
  id: number;
  username: string;
  avatar_url: string | null;
  followers_count: number | null;
  track_count: number | null;
  city: string | null;
  permalink_url: string | null;
}

export interface Playlist {
  id: number;
  title: string;
  user_id: number;
  artist: string;
  artwork_url: string | null;
  track_count: number;
  is_album: boolean;
  year: string | null;
  permalink_url: string | null;
  own: boolean;
}

export interface PickedFile {
  path: string;
  name: string;
  size: number;
  /** file name without extension */
  title: string;
}

export interface UploadForm {
  path: string;
  title: string;
  genre: string | null;
  tags: string | null;
  private: boolean;
  artwork: string | null;
}

export interface MyTrack {
  track: Track;
  private: boolean;
  plays: number;
  created_at: string | null;
}

export interface HistoryItem {
  track: Track;
  played_at: number;
}

export type RepeatMode = 'off' | 'all' | 'one';
export type QueueSource = 'list' | 'likes' | 'wave';
export type NetMode = 'direct' | 'proxy';
export interface ZapretSyncReport {
  installations: number;
  files_updated: number;
  domains_added: number;
  domains_already_present: number;
  backups: string[];
}
export type Mood = 'normal' | 'fresh' | 'familiar';
export type Vibe = 'any' | 'calm' | 'energetic' | 'sad' | 'happy' | 'aggressive' | 'romantic' | 'party' | 'focus' | 'night';

export type WaveModel = 'basic' | 'clap_int8' | 'clap_fp16' | 'clap_fp32';
export interface WaveSettings {
  model: WaveModel;
  keep_models: boolean;
  background: boolean;
  clips_per_hour: number;
  sound_weight: number;
  discovery: number;
  max_per_artist: number;
  recent_tracks: number;
}
export interface WaveSettingsStatus {
  settings: WaveSettings;
  models: { id: WaveModel; bytes: number; installed: boolean }[];
  effective_model: WaveModel;
  runtime_bytes: number;
  progress: { model: WaveModel; received: number; total: number; cancelling: boolean } | null;
  error: string | null;
  memory_tracks: number;
  memory_bytes: number;
}

export interface PlayerSnapshot {
  can_undo_queue?: boolean;
  track: Track | null;
  playing: boolean;
  loading: boolean;
  position_ms: number;
  volume: number;
  shuffle: boolean;
  repeat: RepeatMode;
  source: QueueSource;
  queue_len: number;
  queue_pos: number;
  /** Smart Shuffle: recommendations mixed into the list */
  smart: boolean;
  /** the current track is such a recommendation */
  recommended: boolean;
  /** playback rate (slowed / sped up) */
  speed?: number;
  /** plays in SoundCloud's widget: no equalizer, no effects */
  widget?: boolean;
}

export interface AuthStatus {
  has_credentials: boolean;
  username: string | null;
  user_id: number | null;
  avatar_url: string | null;
}

export interface EqConfig {
  enabled: boolean;
  preamp: number;
  gains: number[];
  preset: string;
  preset_strength?:number;
  mode?: 'graphic' | 'parametric';
  parametric?: ParametricBand[];
}

export interface ParametricBand { enabled: boolean; hz: number; gain: number; q: number }

export interface EqComparison {
  phase: 'off'|'preparing'|'ready'|'error'; original: boolean; track_id: number|null; error: string|null;
  matched: { original_lufs: number; equalized_lufs: number; original_gain: number; equalized_gain: number; start_ms: number; seconds: number }|null;
}

export interface FxConfig {
  /** playback rate: < 1 slowed, > 1 sped up */
  speed: number;
  /** 0 … 1 */
  reverb: number;
  normalize: boolean;
  /** seconds, 0 = off */
  crossfade: number;
}

export interface QueueView {
  can_undo: boolean;
  /** place of the current track in the play order */
  current: number | null;
  items: { at: number; track: Track; recommended: boolean }[];
  upcoming: number;
  source: QueueSource;
}

export interface Stats {
  plays: number;
  ms: number;
  tracks: number;
  artists: number;
  top_tracks: { track: Track; plays: number }[];
  top_artists: { user_id: number; name: string; plays: number; ms: number; artwork_url: string | null }[];
  /** minutes of music per hour of the day */
  hours: number[];
  /** the plays of a single day, newest first */
  timeline: { track: Track; at: number }[];
  genres: [string, number][];
  streak: number;
}

export interface DeviceInfo {
  dev: string;
  name: string;
  kind: string;
  online: boolean;
  /** what that device played when it last told: { track: {id, title, artist, dur, art}, pos, playing, vol } */
  remote: { track: { id: number; title: string; artist: string } | null; pos: number; playing: boolean; vol: number } | null;
}

export interface DevicesView {
  linked: boolean;
  name: string;
  peers: DeviceInfo[];
}

export interface SleepState {
  remaining_s: number | null;
  end_of_track: boolean;
}

export interface DiscordConfig {
  enabled: boolean;
  app_id: string;
  progress: boolean;
  button: boolean;
  hide_on_pause: boolean;
  room_join: boolean;
  join_default_set?: boolean;
}

export interface AppConfig {
  appearance_mode?: 'classic' | 'canvas';
  net_mode: NetMode;
  proxy: string | null;
  chrome_version: number;
  volume: number;
  eq: EqConfig;
  fx?: FxConfig;
  discord: DiscordConfig;
  start_minimized: boolean;
  yandex_remember?: boolean | null;
  ui: Record<string, unknown>;
}

export interface Word {
  start_ms: number;
  end_ms: number;
  text: string;
}

export interface LyricLine {
  start_ms: number | null;
  end_ms: number | null;
  text: string;
  words: Word[];
}

export interface Lyrics {
  auto_timed?: boolean;
  track_id: number;
  found: boolean;
  source: string | null;
  synced: boolean;
  word_level: boolean;
  lines: LyricLine[];
  url: string | null;
  cached: boolean;
  /** the original song's text over a changed version (slowed …) */
  original?: boolean;
  /** timings made for a recording this many ms longer / shorter than this track */
  length_off_ms?: number | null;
  scaled_by?: number | null;
}

export interface SearchPage {
  tracks: Track[];
  next_offset: number | null;
}

export interface SearchAll {
  users: User[];
  tracks: Track[];
  playlists: Playlist[];
}

export interface TrackPage {
  track: Track;
  tags: string[];
  year: string | null;
  plays: number | null;
  likes: number | null;
  related: Track[];
}

export interface ArtistSection {
  tracks: Track[];
  playlists: Playlist[];
}

export interface PlaylistPage {
  playlist: Playlist;
  tracks: Track[];
}

export interface LibraryCounts {
  tracks: number;
  playlists: number;
  albums: number;
  artists: number;
}

export interface DislikedArtist {
  user_id: number;
  name: string;
}

export interface WaveInfo {
  mood: Mood;
  vibe: Vibe;
  no_liked: boolean;
  reason: string | null;
  /** "по плейлисту «…»" when the wave is built around something */
  context: string | null;
  disliked_tracks: number;
  disliked_artists: DislikedArtist[];
}

export interface NetCheck {
  ok: boolean;
  status: number | null;
  ms: number;
  message: string;
}

export interface SystemPrefs {
  autostart: boolean;
  start_minimized: boolean;
  fast_protected: boolean;
  notify_new: boolean;
  notify_rooms: boolean;
  share_listening: boolean;
  stats_anon: boolean;
}

export interface AppErrorPayload {
  track_id?: number;
  kind: string;
  message: string;
}

export function isAppError(e: unknown): e is AppErrorPayload {
  return typeof e === 'object' && e !== null && 'kind' in e && 'message' in e;
}

export function errorMessage(e: unknown): string {
  // messages come from the core in Russian; a message always starts with a capital letter
  const text = isAppError(e) ? tr(e.message) : e instanceof Error ? tr(e.message) : tr(String(e));
  return text.charAt(0).toLocaleUpperCase() + text.slice(1);
}

export interface AudioDevices {
  devices: string[];
  picked: string | null;
  current: string | null;
  system: string | null;
}

export interface PendingLike {
  track: Track;
  liked: boolean;
}

export interface HomeCard {
  kind: 'mix' | 'playlist';
  id: number;
  urn: string | null;
  title: string;
  subtitle: string;
  artwork_url: string | null;
  track_count: number;
}

export interface HomeSection {
  title: string;
  cards: HomeCard[];
}

export interface MixPage {
  title: string;
  description: string;
  artwork_url: string | null;
  permalink_url: string | null;
  tracks: Track[];
}

export interface FeedItem {
  track: Track;
  reposted_by: string[];
  at: string;
}

export interface FeedPage {
  items: FeedItem[];
  next: string | null;
}

export interface ChartPage {
  title: string;
  note: string;
  tracks: Track[];
  missing: number;
}

export interface PendingFollow {
  user: User;
  follow: boolean;
}

/** A person in the app's own friend list (not a SoundCloud follower). */
export interface FriendRow {
  id: number;
  name: string;
  avatar_url: string | null;
  since: number;
  /** a friend who asks again with a new key (reinstalled the app) */
  rekey: boolean;
}

/** A friend who is listening to something right now. */
export interface Listening {
  id: number;
  track_id: number;
  title: string;
  artist: string;
  artwork_url: string | null;
}

export interface FriendInvite {
  id: string;
  from: number;
  from_name: string;
  kind: 'room' | 'playlist';
  link: string;
  title: string;
  password: string;
  at: number;
}

export interface FriendsView {
  friends: FriendRow[];
  incoming: FriendRow[];
  outgoing: FriendRow[];
  invites: FriendInvite[];
}

export interface Download {
  track: Track;
  path: string;
  at: number;
}

export interface DownloadJob {
  id: number;
  track: Track;
  directory: string;
  status: 'queued' | 'downloading' | 'paused' | 'failed' | 'removing';
  progress: { completed: number; total: number; bytes: number };
  error: string | null;
}

export const api = {
  eqComparisonGet: () => invoke<EqComparison>('eq_comparison_get'),
  eqComparisonPrepare: () => invoke<EqComparison>('eq_comparison_prepare'),
  eqComparisonSelect: (original: boolean) => invoke<EqComparison>('eq_comparison_select',{original}),
  eqComparisonStop: () => invoke<EqComparison>('eq_comparison_stop'),
  authStatus: () => invoke<AuthStatus>('auth_status'),
  authVerify: () => invoke<AuthStatus>('auth_verify'),
  authSave: (clientId: string, oauthToken: string) => invoke<AuthStatus>('auth_save', { clientId, oauthToken }),
  authLogin: () => invoke<void>('auth_login'),
  authClear: () => invoke<void>('auth_clear'),

  likesSync: () => invoke<number>('likes_sync'),
  likesCount: () => invoke<number>('likes_count'),
  trackDates: (ids:number[]) => invoke<{id:number;published_at:string|null;liked_at:string|null}[]>('track_dates',{ids}),
  likesPage: (offset: number, limit: number) => invoke<Track[]>('likes_page', { offset, limit }),
  likesIds: () => invoke<number[]>('likes_ids'),
  autopauseGet: () => invoke<{ call: boolean; game: boolean }>('autopause_get'),
  autopauseSet: (value: { call: boolean; game: boolean }) => invoke<void>('autopause_set', { value }),
  downloadMany: (tracks: Track[]) => invoke<number>('download_many', { tracks }),
  downloadManyCancel: () => invoke<void>('download_many_cancel'),
  backupExport: () => invoke<string | null>('backup_export'),
  backupImport: () => invoke<{ likes: number; plays: number; tracks: number } | null>('backup_import'),
  overlayApply: () => invoke<number | null>('overlay_apply'),
  reportSave: () => invoke<string>('report_save'),
  logTail: (lines: number) => invoke<string>('log_tail', { lines }),
  lyricsTranslate: (trackId: number, lines: string[], to: string) => invoke<string[]>('lyrics_translate', { trackId, lines, to }),
  likesDuplicates: () => invoke<Track[][]>('likes_duplicates'),
  lyricsSearchGlobal: (query: string) => invoke<Track[]>('lyrics_search_global', { query }),
  likesSearchLyrics: (query: string) => invoke<{ track: Track; line: string }[]>('likes_search_lyrics', { query }),
  lyricsIndexStatus: () => invoke<{ done: number; total: number; running: boolean }>('lyrics_index_status'),
  lyricsIndexRun: (start: boolean) => invoke<void>('lyrics_index_run', { start }),
  likeSet: (track: Track, liked: boolean) => invoke<void>('like_set', { track, liked }),
  playlistDelete: (playlistId: number) => invoke<void>('playlist_delete', { playlistId }),
  likesMany: (tracks: Track[]) => invoke<number>('likes_many', { tracks }),
  likesManyStop: () => invoke<void>('likes_many_stop'),
  likesPending: () => invoke<PendingLike[]>('likes_pending'),
  likesPendingFlush: () => invoke<number>('likes_pending_flush'),
  captchaWaiting: () => invoke<boolean>('captcha_waiting'),
  downloads: () => invoke<Download[]>('downloads_list'),
  download: (track: Track) => invoke<number>('download_track', { track }),
  downloadsQueue: () => invoke<DownloadJob[]>('downloads_queue'),
  downloadQueueAction: (trackId: number | null, operation: 'pause' | 'resume' | 'remove') =>
    invoke<void>('download_queue_action', { trackId, operation }),
  downloadRemove: (trackId: number) => invoke<void>('download_remove', { trackId }),
  homeSections: (force: boolean) => invoke<HomeSection[]>('home_sections', { force }),
  categoryTracks: (key: string, queries: string[]) => invoke<Track[]>('category_tracks', { key, queries }),
  categoryCovers: (tiles: { key: string; mix: string | null; queries: string[] | null; pick: string | null; chart: string | null }[],force=false) =>
    invoke<Record<string, string[]>>('category_covers', { tiles,force }),
  chartHistoryStatus: () => invoke<Record<string,{days:number;required:number;updated_at:number|null}>>('chart_history_status'),
  chartPage: (kind: string) => invoke<ChartPage>('chart_page', { kind }),
  chartYears: () => invoke<number[]>('chart_years'),
  picks: (kind: string) => invoke<Track[]>('picks', { kind }),
  mixPage: (urn: string) => invoke<MixPage>('mix_page', { urn }),
  feedPage: (next: string | null) => invoke<FeedPage>('feed_page', { next }),
  downloadsDir: () => invoke<string>('downloads_dir'),
  downloadsPickDir: () => invoke<string>('downloads_pick_dir'),
  followsPending: () => invoke<PendingFollow[]>('follows_pending'),
  downloadsOpen: (path?: string) => invoke<void>('downloads_open', { path: path ?? null }),
  libraryPlaylists: (force: boolean) => invoke<Playlist[]>('library_playlists', { force }),
  playlistAddTrack: (playlistId: number, trackId: number) => invoke<void>('playlist_add_track', { playlistId, trackId }),
  playlistRemoveTrack: (playlistId: number, trackId: number) => invoke<void>('playlist_remove_track', { playlistId, trackId }),
  playlistCreate: (title: string, trackId: number | null) => invoke<void>('playlist_create', { title, trackId }),
  uploadPick: (image: boolean) => invoke<PickedFile | null>('upload_pick', { image }),
  uploadTrack: (form: UploadForm) => invoke<Track>('upload_track', { form }),
  uploadDelete: (trackId: number) => invoke<void>('upload_delete', { trackId }),
  myTracks: () => invoke<MyTrack[]>('my_tracks'),
  libraryArtists: (force: boolean) => invoke<User[]>('library_artists', { force }),
  /** Followings straight from SoundCloud (somebody you just followed on the site shows up), the saved list if it is unreachable. */
  libraryArtistsFresh: () => invoke<User[]>('library_artists', { force: true }).catch(() => invoke<User[]>('library_artists', { force: false })),
  libraryCounts: () => invoke<LibraryCounts>('library_counts'),
  followSet: (user: User, follow: boolean) => invoke<void>('follow_set', { user, follow }),
  history: (offset: number, limit: number) => invoke<HistoryItem[]>('history_page', { offset, limit }),
  historyClear: () => invoke<void>('history_clear'),
  historyPlaylists: (limit: number) => invoke<{ playlist: Playlist; played_at: number }[]>('history_playlists', { limit }),
  historyPlaylistAdd: (playlist: Playlist) => invoke<void>('history_playlist_add', { playlist }),

  searchTracks: (query: string, offset: number, providerName = 'all') => invoke<SearchPage>('search_tracks', { query, offset, providerName }),
  searchAll: (query: string, providerName = 'all') => invoke<SearchAll>('search_all', { query, providerName }),
  searchUsers: (query: string) => invoke<User[]>('search_users', { query }),
  searchPlaylists: (query: string) => invoke<Playlist[]>('search_playlists', { query }),

  trackPage: (id: number) => invoke<TrackPage>('track_page', { id }),
  artistGet: (id: number) => invoke<User>('artist_get', { id }),
  artistSection: (id: number, section: string) => invoke<ArtistSection>('artist_section', { id, section }),
  playlistPage: (id: number) => invoke<PlaylistPage>('playlist_page', { id }),

  playLikes: (index: number) => invoke<void>('player_play_likes', { index }),
  playTracks: (tracks: Track[], index: number) => invoke<void>('player_play_tracks', { tracks, index }),
  enqueue: (track: Track, next: boolean) => invoke<void>('player_enqueue', { track, next }),
  toggle: () => invoke<void>('player_toggle'),
  retry: () => invoke<void>('player_retry'),
  next: () => invoke<void>('player_next'),
  prev: () => invoke<void>('player_prev'),
  seek: (positionMs: number) => invoke<void>('player_seek', { positionMs: Math.max(0, Math.round(positionMs)) }),
  setVolume: (volume: number, persist: boolean) => invoke<void>('player_set_volume', { volume, persist }),
  setShuffle: (enabled: boolean) => invoke<void>('player_set_shuffle', { enabled }),
  setSmartShuffle: (enabled: boolean) => invoke<void>('player_set_smart_shuffle', { enabled }),
  setRepeat: (mode: RepeatMode) => invoke<void>('player_set_repeat', { mode }),
  snapshot: () => invoke<PlayerSnapshot>('player_snapshot'),
  position: () => invoke<number>('player_position'),
  upcoming: (limit: number) => invoke<Track[]>('player_upcoming', { limit }),

  waveStart: () => invoke<number>('wave_start'),
  waveSettingsGet: () => invoke<WaveSettingsStatus>('wave_settings_get'),
  waveSettingsSet: (settings: WaveSettings) => invoke<void>('wave_settings_set', { settings }),
  waveModelSelect: (model: WaveModel) => invoke<void>('wave_model_select', { model }),
  waveModelCancel: () => invoke<void>('wave_model_cancel'),
  waveModelDelete: (model: WaveModel) => invoke<void>('wave_model_delete', { model }),
  waveMemoryClear: () => invoke<void>('wave_memory_clear'),
  waveStartFrom: (trackId: number | null, artistId: number | null) =>
    invoke<number>('wave_start_from', { trackId, artistId }),
  waveStartPlaylist: (playlistId: number) => invoke<number>('wave_start_playlist', { playlistId }),
  waveSetMood: (mood: Mood) => invoke<void>('wave_set_mood', { mood }),
  waveSetVibe: (vibe: Vibe) => invoke<void>('wave_set_vibe', { vibe }),
  waveInfo: (trackId: number | null) => invoke<WaveInfo>('wave_info', { trackId }),
  waveSetNoLiked: (enabled: boolean) => invoke<void>('wave_set_no_liked', { enabled }),
  dislikeSet: (trackId: number, disliked: boolean) => invoke<void>('dislike_set', { trackId, disliked }),
  dislikedIds: () => invoke<number[]>('disliked_ids'),
  dislikedTracks: () => invoke<Track[]>('disliked_tracks'),
  waveDislikeArtist: (userId: number, name: string) => invoke<void>('wave_dislike_artist', { userId, name }),
  waveUndislikeArtist: (userId: number) => invoke<void>('wave_undislike_artist', { userId }),
  waveClearDislikes: () => invoke<void>('wave_clear_dislikes'),

  lyrics: (track: Track, force: boolean) => invoke<Lyrics>('lyrics_get', { track, force }),
  /** no lyrics under the name: the app listens to the track and searches by the words (hear.rs) */
  localList: () => invoke<LocalTrack[]>('local_list'),
  localAdd: () => invoke<{ added: number; refused: string[] }>('local_add'),
  likesMove: (from: number, to: number) => invoke<void>('likes_move', { from, to }),
  storageInfo: () => invoke<{ database: number; covers: number; browser: number; model: number; local: number }>('storage_info'),
  storageClearCache: () => invoke<void>('storage_clear_cache'),
  storageDeleteModel: () => invoke<void>('storage_delete_model'),
  localLike: (id: number, liked: boolean) => invoke<void>('local_like', { id, liked }),
  localKeep: (id: number) => invoke<void>('local_keep', { id }),
  localOpen: () => invoke<void>('local_open'),
  localClear: () => invoke<void>('local_clear'),
  localRemove: (id: number) => invoke<void>('local_remove', { id }),
  vpnGet: () => invoke<VpnState>('vpn_get'),
  vpnSetUrl: (url: string, client: string) => invoke<VpnState>('vpn_set_url', { url, client }),
  vpnSelect: (index: number | null) => invoke<VpnState>('vpn_select', { index }),
  previewStart: (track: Track) => invoke<void>('preview_start', { track }),
  previewStop: () => invoke<void>('preview_stop'),
  lyricsHear: (track: Track, force: boolean) => invoke<{ wait: boolean; lyrics: Lyrics | null }>('lyrics_hear', { track, force }),
  lyricsTiming: (trackId:number) => invoke<{wait:boolean;lyrics:Lyrics|null}>('lyrics_timing',{trackId}),
  openExternal: (url: string) => invoke<void>('open_external', { url }),

  configGet: () => invoke<AppConfig>('config_get'),
  configSetNetwork: (netMode: NetMode, proxy: string | null, chromeVersion: number) =>
    invoke<AppConfig>('config_set_network', { netMode, proxy, chromeVersion }),
  netCheck: (netMode: NetMode, proxy: string | null) => invoke<NetCheck>('net_check', { netMode, proxy }),
  zapretSync: () => invoke<ZapretSyncReport>('zapret_sync'),
  configSetUi: (ui: Record<string, unknown>) => invoke<void>('config_set_ui', { ui }),
  miniOpen: () => invoke<void>('mini_open'),
  hotkeysApply: (hotkeys: unknown) => invoke<void>('hotkeys_apply', { hotkeys }),
  fxSet: (fx: FxConfig, persist: boolean) => invoke<void>('fx_set', { fx, persist }),
  speedPreset: (action: string) => invoke<void>('speed_preset', { action }),
  lyricsAlign: (trackId: number) => invoke<{ offset_ms: number | null; confidence: number } | null>('lyrics_align', { trackId }),
  themeBgGet: (id: string) => invoke<string | null>('theme_bg_get', { id }),
  themeBgSet: (id: string, data: string) => invoke<void>('theme_bg_set', { id, data }),
  themeBgDelete: (id: string) => invoke<void>('theme_bg_delete', { id }),
  friendsList: () => invoke<FriendsView>('friends_list'),
  friendsListening: () => invoke<Listening[]>('friends_listening'),
  statsSet: (on: boolean) => invoke<void>('stats_set', { on }),
  friendsShareSet: (on: boolean) => invoke<void>('friends_share_set', { on }),
  friendIds: () => invoke<number[]>('friend_ids'),
  friendRequest: (user: User) => invoke<void>('friend_request', { user }),
  friendAccept: (id: number) => invoke<void>('friend_accept', { id }),
  friendDecline: (id: number) => invoke<void>('friend_decline', { id }),
  friendCancel: (id: number) => invoke<void>('friend_cancel', { id }),
  friendRemove: (id: number) => invoke<void>('friend_remove', { id }),
  friendInvite: (id: number, kind: 'room' | 'playlist', link: string, title: string) => invoke<void>('friend_invite', { id, kind, link, title }),
  friendInviteDismiss: (id: string) => invoke<void>('friend_invite_dismiss', { id }),
  sleepSet: (minutes: number | null, endOfTrack: boolean) => invoke<SleepState>('sleep_set', { minutes, endOfTrack }),
  sleepGet: () => invoke<SleepState>('sleep_get'),
  importPreview: (input: string) => invoke<[string, number]>('import_preview', { input }),
  importRun: (input: string, title: string, isPrivate: boolean) =>
    invoke<{ title: string; found: number; total: number; playlists: number; missing: string[] }>('import_run', { input, title, private: isPrivate }),
  devicesPairStart: () => invoke<string>('devices_pair_start'),
  devicesPairAnswer: (allow: boolean) => invoke<void>('devices_pair_answer', { allow }),
  devicesAccountAnswer: (allow: boolean) => invoke<void>('devices_account_answer', { allow }),
  devicesVpnAnswer: (allow: boolean) => invoke<void>('devices_vpn_answer', { allow }),
  devicesPairCancel: () => invoke<void>('devices_pair_cancel'),
  devicesView: () => invoke<DevicesView>('devices_view'),
  devicesUnlink: () => invoke<void>('devices_unlink'),
  devicesCommand: (to: string, op: string, value?: unknown) => invoke<void>('devices_command', { to, op, value }),
  devicesTransfer: (to: string, pull: boolean) => invoke<void>('devices_transfer', { to, pull }),
  statsGet: (period: 'day' | 'week' | 'month' | 'year' | 'all', daysAgo?: number) => invoke<Stats>('stats_get', { period, daysAgo }),
  queueGet: (limit: number) => invoke<QueueView>('queue_get', { limit }),
  queueMove: (from: number, to: number) => invoke<void>('queue_move', { from, to }),
  queueRemove: (at: number) => invoke<void>('queue_remove', { at }),
  queueClear: () => invoke<void>('queue_clear'),
  queueUndo: () => invoke<void>('queue_undo'),
  queuePlay: (at: number) => invoke<void>('queue_play', { at }),
  playlistSetTracks: (playlistId: number, trackIds: number[]) => invoke<void>('playlist_set_tracks', { playlistId, trackIds }),
  eqSet: (eq: EqConfig, persist: boolean) => invoke<void>('eq_set', { eq, persist }),
  eqPresetApply: (id:string,mode:'graphic'|'parametric',strength:number,persist=true) => invoke<EqConfig>('eq_preset_apply',{id,mode,strength,persist}),
  releaseHistory: (force=false) => invoke<{releases:{version:string;title:string;published_at:string;notes:string;prerelease:boolean}[];current_version:string;updated_at:number;stale:boolean}>('release_history',{force}),
  soundPresetSet: (depth: number, space: number) => invoke<void>('sound_preset_set', { depth, space }),
  audioDevices: () => invoke<AudioDevices>('audio_devices'),
  audioDeviceSet: (name: string | null) => invoke<void>('audio_device_set', { name }),
  eqDeviceGet: () => invoke<{ device: string | null; per_device: boolean; known: boolean }>('eq_device_get'),
  eqPerDeviceSet: (on: boolean) => invoke<void>('eq_per_device_set', { on }),
  discordSet: (discord: DiscordConfig) => invoke<void>('discord_set', { discord }),
  systemGet: () => invoke<SystemPrefs>('system_get'),
  newsSet: (enabled: boolean) => invoke<void>('news_set', { enabled }),
  roomsNotifySet: (enabled: boolean) => invoke<void>('rooms_notify_set', { enabled }),
  systemSet: (autostart: boolean, startMinimized: boolean, fastProtected: boolean) =>
    invoke<void>('system_set', { autostart, startMinimized, fastProtected }),
};

export type CoverSize = 't67x67' | 't300x300' | 't500x500';

/** Artwork goes through the Rust `cover://` cache (SHA-256 keys, LRU 12 MB). */
export function coverUrl(artwork: string | null | undefined, size: CoverSize): string | null {
  if (!artwork) return null;
  let sized=artwork;
  try {if(new URL(artwork).hostname.endsWith('.sndcdn.com')) sized=artwork.replace(/-(large|small|badge|tiny|mini|crop|original|t\d+x\d+)\.(jpg|png|jpeg)$/, `-${size}.$2`);} catch {return null;}
  return convertFileSrc(sized, 'cover');
}

export function fmtTime(ms: number): string {
  const total = Math.max(0, Math.floor(ms / 1000));
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = String(total % 60).padStart(2, '0');
  return h > 0 ? `${h}:${String(m).padStart(2, '0')}:${s}` : `${m}:${s}`;
}

const nf = new Intl.NumberFormat('ru-RU');

export function fmtCount(n: number | null | undefined): string {
  if (n === null || n === undefined) return '';
  if (n >= 1_000_000) return T('{0} млн', (n / 1_000_000).toFixed(1).replace('.', ','));
  if (n >= 10_000) return T('{0} тыс.', (n / 1000).toFixed(1).replace('.', ','));
  return nf.format(n);
}

/** 1 трек, 2 трека, 5 треков (or the English pair) */
export { plural } from './i18n';

/** «Свой сервер»: the servers of the pasted subscription and the one SoundCloud goes through */
export interface VpnState {
  has_url: boolean;
  servers: { name: string; link: string; ok: boolean }[];
  selected: number | null;
  running: boolean;
}

/** «Мои файлы»: the user's own audio file kept in the app (not on SoundCloud) */
export interface LocalTrack {
  track: Track;
  kind: string;
  bytes: number;
  origin: string;
}

/** Tracks of «Мои файлы» have ids of their own range: they are not on SoundCloud. */
export const isLocal = (id: number): boolean => id >= 2 ** 52;
