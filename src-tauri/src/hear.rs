//! Hearing a song: when no source has lyrics for a track under its name (a re-upload with another title,
//! "track 3", a name in transliteration), a local speech model listens to 20 seconds of it and the words it
//! hears are looked up in the lyrics search (the same as «Поиск по тексту»).
//!
//! Kept light on purpose:
//! * runs only after name-based lyrics lookup; temporary failures remain retryable;
//! * one at a time, 2 CPU threads, on AVX2-capable CPUs;
//! * Whisper Base Q5 (57 MiB) or Small Q5 (181 MiB) downloads on first use and unloads after the job:
//!   between jobs it takes no memory at all.

use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

use crate::{
    api::lyrics::{self, Lyrics, LyricsState, Query},
    error::{AppError, AppResult},
    net::HttpClient,
};

const MODEL_FILE: &str = "ggml-base-q5_1.bin";
const MODEL_SHA256: &str = "422f1ae452ade6f30a004d7e5c6a43195e4433bc370bf23fac9cc591f01a8898";
/// the second one is a mirror of the first, for networks where it is blocked
const MODEL_URLS: [&str; 2] = [
    "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base-q5_1.bin",
    "https://hf-mirror.com/ggerganov/whisper.cpp/resolve/main/ggml-base-q5_1.bin",
];
const RATE: u32 = 16_000;
const CLIP_SECS: u32 = 20;
/// the model's window cut to the clip (1500 = 30 s): half the work
const AUDIO_CTX: i32 = 1024;
const THREADS: i32 = 2;

static BUSY: AtomicBool = AtomicBool::new(false);
static MODEL_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
struct HearingGuard;
impl Drop for HearingGuard {fn drop(&mut self){BUSY.store(false,Ordering::Release);}}
fn acquire()->Option<HearingGuard>{if BUSY.compare_exchange(false,true,Ordering::AcqRel,Ordering::Acquire).is_ok(){Some(HearingGuard)}else{None}}

/// The engine is built for AVX2 + FMA + F16C: on an older CPU it would crash, so it is not run there.
pub fn supported() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma") && is_x86_feature_detected!("f16c")
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        false
    }
}

/// The model file, downloaded (and checked) the first time it is needed.
async fn model(http: &HttpClient, dir: &Path,small:bool) -> AppResult<PathBuf> {
    let _one = MODEL_LOCK.lock().await;
    let file=if small {"ggml-small-q5_1.bin"}else{MODEL_FILE};
    let expected=if small {"ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb"}else{MODEL_SHA256};
    let path = dir.join(file);
    if path.exists() {
        return Ok(path);
    }
    tokio::fs::create_dir_all(dir).await?;
    let part = dir.join(format!("{file}.part"));
    let mut last = AppError::Other("model download failed".into());
    let urls=MODEL_URLS.map(|url|url.replace(MODEL_FILE,file));
    for url in urls {
        tracing::info!(url, "hear: downloading the speech model");
        match http.download_file(&url, &part).await {
            Ok(sha) if sha == expected => {
                tokio::fs::rename(&part, &path).await?;
                return Ok(path);
            }
            Ok(sha) => last = AppError::Other(format!("model checksum mismatch: {sha}")),
            Err(e) => last = e,
        }
        let _ = tokio::fs::remove_file(&part).await;
    }
    Err(last)
}

/// `Arc<Vec<u8>>` read in place by the decoder (no copy of the whole track).
/// `CLIP_SECS` of the track from `start_s`, mono 16 kHz.
fn clip(audio: Arc<Vec<u8>>, start_s: u32) -> Option<Vec<f32>> {
    use rodio::Source;
    let mut dec = crate::audio_decode::open(audio).ok()?;
    let (channels, rate) = (dec.channels().max(1) as usize, dec.sample_rate().max(1));
    let skip = if dec.try_seek(std::time::Duration::from_secs(u64::from(start_s))).is_ok(){0}else{start_s as usize * rate as usize * channels};
    let take = CLIP_SECS as usize * rate as usize * channels;
    let mut mono = Vec::with_capacity(CLIP_SECS as usize * rate as usize);
    let (mut sum, mut n) = (0f32, 0);
    for s in dec.skip(skip).take(take) {
        sum += s;
        n += 1;
        if n == channels {
            mono.push(sum / channels as f32);
            (sum, n) = (0.0, 0);
        }
    }
    if mono.len() < rate as usize * 5 {
        return None;
    }
    // linear resampling to 16 kHz: enough for a voice
    let step = rate as f64 / RATE as f64;
    let len = (mono.len() as f64 / step) as usize;
    Some(
        (0..len)
            .map(|i| {
                let x = i as f64 * step;
                let (j, f) = (x as usize, (x.fract()) as f32);
                let a = mono[j];
                let b = *mono.get(j + 1).unwrap_or(&a);
                a + (b - a) * f
            })
            .collect(),
    )
}

/// What the model hears in the clip. Blocking: the model is loaded, used and dropped here.
fn transcribe(model: &Path, pcm: &[f32], lang: &str) -> Option<String> {
    use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};
    static QUIET: std::sync::Once = std::sync::Once::new();
    QUIET.call_once(whisper_rs::install_logging_hooks);
    let ctx = WhisperContext::new_with_params(model.to_str()?, WhisperContextParameters::default()).ok()?;
    let mut st = ctx.create_state().ok()?;
    let mut p = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    p.set_n_threads(THREADS);
    p.set_language(Some(lang));
    p.set_audio_ctx(AUDIO_CTX);
    // no second passes at other temperatures: a clip it cannot make out is just skipped
    p.set_temperature_inc(0.0);
    p.set_no_context(true);
    p.set_single_segment(false);
    p.set_no_timestamps(true);
    p.set_suppress_blank(true);
    p.set_print_progress(false);
    p.set_print_realtime(false);
    p.set_print_special(false);
    st.full(p, pcm).ok()?;
    let text: String = (0..st.full_n_segments()).filter_map(|i| st.get_segment(i)?.to_str_lossy().ok().map(|s| s.into_owned())).collect();
    Some(text)
}

/// Words of a text, lower case, letters only ("[Music]" and the like dropped).
fn words(text: &str) -> Vec<String> {
    let mut clean = String::with_capacity(text.len());
    let mut depth = 0;
    for c in text.chars() {
        match c {
            '[' | '(' => depth += 1,
            ']' | ')' => depth = (depth - 1).max(0),
            _ if depth == 0 => clean.push(c),
            _ => {}
        }
    }
    clean
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter(|w| !w.is_empty())
        .map(|w| w.to_lowercase().replace('ё', "е"))
        .collect()
}

/// Up to five short phrases to search by. The search wants every word of a phrase, and the model mishears
/// some: a phrase of 3-5 words is the most likely to come out whole. The model's own pieces (between commas)
/// of that size first, then longer pieces cut in fours.
fn phrases(text: &str) -> Vec<String> {
    let all = words(text);
    // the model loops on a beat with no voice ("n-n-n-n", "x 2 x 2"): few different words is noise, not a song
    let distinct: std::collections::HashSet<&String> = all.iter().collect();
    if all.len() < 5 || distinct.len() * 2 < all.len() {
        return vec![];
    }
    let pieces: Vec<Vec<String>> = text.split(['.', ',', '!', '?', ';', '…']).map(words).collect();
    let short = pieces.iter().filter(|p| (3..=5).contains(&p.len())).cloned();
    let cut = pieces.iter().filter(|p| p.len() > 5).flat_map(|p| p.chunks(4).filter(|c| c.len() >= 3).map(|c| c.to_vec()).collect::<Vec<_>>());
    let mut out: Vec<String> = Vec::new();
    for p in short.chain(cut) {
        // a phrase of the same word over and over finds anything
        if p.iter().collect::<std::collections::HashSet<_>>().len() < p.len() {
            continue;
        }
        let s = p.join(" ");
        if !out.contains(&s) {
            out.push(s);
        }
    }
    out.truncate(5);
    out
}

/// How much of what was heard is in the lyrics (0 … 1): the check that a found song is this one.
fn overlap(heard: &str, l: &Lyrics) -> (f32, usize) {
    let text: String = l.lines.iter().map(|x| x.text.as_str()).collect::<Vec<_>>().join(" ");
    let have: std::collections::HashSet<String> = words(&text).into_iter().collect();
    // different words of five letters or more: "the", "you", "with" are in every song and prove nothing
    let heard: std::collections::HashSet<String> = words(heard).into_iter().filter(|w| w.chars().count() >= 5).collect();
    if heard.is_empty() {
        return (0.0, 0);
    }
    let hit = heard.iter().filter(|w| have.contains(*w)).count();
    (hit as f32 / heard.len() as f32, hit)
}

/// Lyrics of the song heard in `audio`, if the words lead to one. `None`: nothing clear enough.
pub enum Heard {Found(Lyrics),NotFound,Deferred}
pub async fn find(
    http: &HttpClient,
    state: &LyricsState,
    models: &Path,
    audio: Arc<Vec<u8>>,
    duration_ms: u64,
    cyrillic: bool,
    small: bool,
) -> AppResult<Heard> {
    if !supported() {
        return Ok(Heard::Deferred);
    }
    let Some(_release)=acquire() else{return Ok(Heard::Deferred);};
    let model = model(http, models,small).await?;
    let secs = (duration_ms / 1000) as u32;
    // a verse or a chorus rather than the intro; a second try further in if the first clip has no words
    for start in [(secs * 3 / 10).max(10), secs * 55 / 100, secs * 75 / 100] {
        if start + CLIP_SECS > secs {
            continue;
        }
        let (audio, model) = (audio.clone(), model.clone());
        let heard = tokio::task::spawn_blocking(move || {
            let mut pcm=clip(audio,start)?;
            let peak=pcm.iter().fold(0.0f32,|a,x|a.max(x.abs()));
            if peak<0.005{return None;}
            let gain=(0.8/peak).min(4.0);for sample in &mut pcm {*sample*=gain;}
            let auto=transcribe(&model,&pcm,"auto").unwrap_or_default();
            // Cyrillic uploader names are not proof that the song is Russian.
            if cyrillic && phrases(&auto).is_empty(){transcribe(&model,&pcm,"ru")}else{Some(auto)}
        })
            .await
            .map_err(|e| AppError::Other(e.to_string()))?
            .unwrap_or_default();
        tracing::info!(start,words=words(&heard).len(),small,"hear: transcription completed");
        if let Some(l) = by_words(http, state, &heard, duration_ms).await? {
            return Ok(Heard::Found(l));
        }
    }
    Ok(Heard::NotFound)
}

/// Local word timestamps for a playing recording. Existing lyrics remain the source of text.
pub async fn timed_words(http:&HttpClient,models:&Path,audio:Arc<Vec<u8>>,duration_ms:u64,small:bool,player:Arc<crate::player::Player>,track_id:u64)->AppResult<Option<Vec<crate::lyrics_word_align::HeardWord>>> {
    if !supported()||duration_ms>600_000{return Ok(None);}
    let Some(guard)=acquire() else{return Ok(None);};
    let model=model(http,models,small).await?;
    tokio::task::spawn_blocking(move||{
        use whisper_rs::{FullParams,SamplingStrategy,WhisperContext,WhisperContextParameters};
        use crate::lyrics_word_align::HeardWord;
        let _guard=guard;
        let _model_budget=crate::background_work::acquire()?;
        let _priority=crate::background_work::LowPriority::new();
        let ctx=WhisperContext::new_with_params(model.to_str()?,WhisperContextParameters::default()).ok()?;
        let mut st=ctx.create_state().ok()?;let mut out:Vec<HeardWord>=Vec::new();
        for start in (0..duration_ms/1000).step_by(18){
            if player.current().map(|t|t.id)!=Some(track_id)||crate::autopause::busy(){return None;}
            if start>0{std::thread::sleep(std::time::Duration::from_secs(2));}
            let _compute=crate::background_work::wait()?;
            if player.current().map(|t|t.id)!=Some(track_id){return None;}
            let Some(pcm)=clip(audio.clone(),start as u32) else{continue;};
            if pcm.iter().map(|s|s*s).sum::<f32>()/(pcm.len().max(1) as f32)<0.00001 {continue;}
            let mut p=FullParams::new(SamplingStrategy::Greedy{best_of:1});
            p.set_n_threads(1);p.set_language(Some("auto"));p.set_audio_ctx(AUDIO_CTX);p.set_no_context(true);
            p.set_temperature_inc(0.0);p.set_token_timestamps(true);p.set_split_on_word(true);
            p.set_print_progress(false);p.set_print_realtime(false);p.set_print_special(false);p.set_suppress_blank(true);
            if st.full(p,&pcm).is_err(){continue;}
            for segment in (0..st.full_n_segments()).filter_map(|i|st.get_segment(i)){
                if segment.no_speech_probability()>0.65{continue;}
                let mut bytes=Vec::new();let(mut from,mut to,mut probability,mut count)=(0u64,0u64,0.0f32,0u32);
                let flush=|bytes:&mut Vec<u8>,from:u64,to:u64,probability:f32,count:u32,out:&mut Vec<HeardWord>|{
                    let text=String::from_utf8_lossy(bytes).trim().to_owned();bytes.clear();
                    if text.chars().any(char::is_alphanumeric)&&to>from&&from<start*1000+18_000&&out.last().map_or(true,|w|from>=w.end_ms.saturating_sub(100)){
                        out.push(HeardWord{text,start_ms:from,end_ms:to.min(duration_ms),confidence:probability/count.max(1) as f32});
                    }
                };
                for token in (0..segment.n_tokens()).filter_map(|i|segment.get_token(i)){
                    if token.token_id()>=ctx.token_eot(){continue;}
                    let Ok(raw)=token.to_bytes() else{continue;};let d=token.token_data();
                    if raw.first().is_some_and(u8::is_ascii_whitespace)&&!bytes.is_empty(){flush(&mut bytes,from,to,probability,count,&mut out);probability=0.0;count=0;}
                    if bytes.is_empty(){from=start*1000+(d.t0.max(0) as u64)*10;to=from;}
                    bytes.extend_from_slice(raw);to=to.max(start*1000+(d.t1.max(0) as u64)*10);probability+=token.token_probability();count+=1;
                }
                flush(&mut bytes,from,to,probability,count,&mut out);
            }
            tracing::debug!(track=track_id,seconds=start,words=out.len(),"word timing progress");
        }
        Some(out)
    }).await.map_err(|e|AppError::Other(e.to_string()))
}

/// The lyrics search with phrases of `heard`; a song counts only if its lyrics hold enough of the heard words.
/// An error (the search is down): the track is not marked as heard, it is tried again another time.
async fn by_words(http: &HttpClient, state: &LyricsState, heard: &str, duration_ms: u64) -> AppResult<Option<Lyrics>> {
    let mut tried = std::collections::HashSet::new();
    let mut any_search_ok=false;let mut attempted=false;
    for phrase in phrases(heard) {
        // Musixmatch searches inside the texts; while it gives no token, Genius does the same
        // Musixmatch searches inside the texts; when it fails or finds nothing, Genius does the same
        attempted=true;
        let mut songs = match lyrics::search_by_lyrics(http, state, &phrase).await {
            Ok(s) => {any_search_ok=true;s},
            Err(e) => {
                tracing::info!(error = %e, "hear: Musixmatch search failed");
                Vec::new()
            }
        };
        // NetEase searches inside the texts too and does not stop giving answers
        if songs.is_empty() {
            if let Ok(found)=lyrics::netease_by_lyrics(http, &phrase).await {any_search_ok=true;songs=found;}
        }
        if songs.is_empty() {
            if let Ok(found)=genius_by_lyrics(http, &phrase).await {any_search_ok=true;songs=found;}
        }
        tracing::debug!(words=words(&phrase).len(), found = songs.len(), "hear: searched");
        // a known length that is far off is another song (or another version: those are found by name already)
        let fits = songs.into_iter().filter(|(_, _, len)| *len == 0 || len.abs_diff(duration_ms) <= 5_000).take(3);
        for (artist, title, _) in fits {
            if !tried.insert(format!("{artist}\u{1}{title}")) {
                continue;
            }
            let q = Query { kind: lyrics::version_kind(&title), artist, title, duration_ms, version_of: None };
            let Ok(Some(l)) = lyrics::find(http, state, &q).await else { continue };
            let (share, hits) = overlap(heard, &l);
            tracing::info!(artist = %q.artist, title = %q.title, share, hits, "hear: candidate");
            // only different words of five letters or more count, so a third of them is already telling
            if (share >= 0.3 && hits >= 5) || hits >= 10 {
                // heard in a remix, a sped-up or another edit: the words are right, the original's timings are
                // not; they stay only when the lengths agree (within 3 %), else the text goes without them
                return Ok(Some(l.with_tempo(duration_ms, lyrics::VersionKind::Same)));
            }
        }
    }
    if attempted&&!any_search_ok {return Err(AppError::Network("Источники поиска текста временно недоступны; повторите позже".into()));}
    Ok(None)
}

/// Songs whose lyrics hold these words, by Genius's own search (no length known).
async fn genius_by_lyrics(http: &HttpClient, words: &str) -> AppResult<Vec<(String, String, u64)>> {
    let url = crate::api::genius::search_url("", words)?;
    let res: serde_json::Value = http.get_json_with(url.as_str(), &[("referer", "https://genius.com/")]).await?;
    Ok(res["response"]["sections"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|s| s["hits"].as_array().into_iter().flatten())
        .filter(|h| h["type"] == "song" || h["type"] == "lyric")
        .filter_map(|h| Some((h["result"]["primary_artist"]["name"].as_str()?.to_owned(), h["result"]["title"].as_str()?.to_owned(), 0)))
        .take(6)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::{phrases, words};
    #[test]fn a_busy_request_does_not_release_the_running_job(){let first=super::acquire().unwrap();assert!(super::acquire().is_none());assert!(super::BUSY.load(std::sync::atomic::Ordering::Acquire));drop(first);assert!(!super::BUSY.load(std::sync::atomic::Ordering::Acquire));}

    #[test]
    fn phrases_are_the_longest_heard_pieces() {
        let p = phrases(" Равалную изстал с обменомин. Этот цивюду нахал на плевал на всех. Запомни, есть два типа и людей. [Music]");
        assert_eq!(p, ["равалную изстал с обменомин", "есть два типа и людей", "этот цивюду нахал на", "плевал на всех"]);
        assert!(phrases("[Music]").is_empty());
        assert!(phrases("N-n-n-n-n-n-n-n-n-n-n-n").is_empty());
        assert!(phrases("1/2 x 2 x 2 x 2 x 2 x 2 x 2 x 2").is_empty());
    }

    /// Real model and network, every `*.pcm` (f32 16 kHz mono) of a folder with one Musixmatch token:
    /// `HEAR_MODEL=…bin HEAR_DIR=… cargo test hear_live -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn hear_live() {
        let _ = tracing_subscriber::fmt().with_env_filter("sc_desk::hear=debug").with_test_writer().try_init();
        let model = std::path::PathBuf::from(std::env::var("HEAR_MODEL").unwrap());
        let http = crate::net::HttpClient::new(&crate::config::AppConfig::default()).unwrap();
        let state = crate::api::lyrics::LyricsState::default();
        for f in std::fs::read_dir(std::env::var("HEAR_DIR").unwrap()).unwrap().flatten() {
            let bytes = std::fs::read(f.path()).unwrap();
            let pcm: Vec<f32> = bytes.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
            let t = std::time::Instant::now();
            let heard = super::transcribe(&model, &pcm, "ru").unwrap();
            println!("=== {:?} heard in {:?}: {heard}", f.file_name(), t.elapsed());
            let l = super::by_words(&http, &state, &heard, 0).await.unwrap_or_else(|e| { println!("search failed: {e}"); None });
            println!("found: {:?}", l.map(|l| (l.source, l.lines.into_iter().find(|x| !x.text.trim().is_empty()).map(|x| x.text))));
        }
    }

    #[test]
    fn words_drop_the_marks() {
        assert_eq!(words("Ёлки (музыка) [Music] палки!"), vec!["елки", "палки"]);
    }
}
