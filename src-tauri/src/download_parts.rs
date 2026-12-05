//! Crash-safe checkpoints contain only hashes and counts, never signed media URLs.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{fs::{self, File, OpenOptions}, io::{self, Read, Seek, SeekFrom, Write}, path::{Path, PathBuf}};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Progress {
    pub completed: usize,
    pub total: usize,
    pub bytes: u64,
}

#[derive(Serialize, Deserialize)]
struct Checkpoint {
    signature: String,
    progress: Progress,
    checksum: String,
}

/// Journal the destination before the final rename, so a crash before the database
/// commit can be recovered without downloading or creating a second copy.
#[derive(Serialize, Deserialize)]
struct Published<T> { item: T, path: PathBuf, bytes: u64, checksum: String }

pub fn journal_completed<T: Serialize>(dir: &Path, id: u64, path: &Path, bytes: &[u8], item: &T) -> io::Result<()> {
    write_json(&dir.join(".scdesk-parts").join(format!("{id}.saved.json")),
        &Published { item, path: path.to_path_buf(), bytes: bytes.len() as u64, checksum: hex::encode(Sha256::digest(bytes)) })
}

pub fn recover_completed<T: serde::de::DeserializeOwned>(dir: &Path, id: u64) -> io::Result<Option<T>> {
    let metadata = dir.join(".scdesk-parts").join(format!("{id}.saved.json"));
    let bytes = match fs::read(metadata) { Ok(v) => v, Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None), Err(e) => return Err(e) };
    let record: Published<T> = match serde_json::from_slice(&bytes) { Ok(v) => v, Err(_) => return Ok(None) };
    if record.path.parent() != Some(dir) { return Ok(None); }
    let mut file = match File::open(&record.path) { Ok(v) => v, Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None), Err(e) => return Err(e) };
    if file.metadata()?.len() != record.bytes { return Ok(None); }
    let mut hash = Sha256::new();
    io::copy(&mut file, &mut HashWriter(&mut hash))?;
    Ok((hex::encode(hash.finalize()) == record.checksum).then_some(record.item))
}

fn write_json<T: Serialize>(metadata: &Path, value: &T) -> io::Result<()> {
    let data = serde_json::to_vec(value)?;
    let temporary = metadata.with_extension("json.tmp");
    let mut file = File::create(&temporary)?;
    file.write_all(&data)?;
    file.sync_all()?;
    drop(file);
    fs::rename(temporary, metadata)
}

pub fn forget_completed(dir: &Path, id: u64) -> io::Result<()> {
    let path = dir.join(".scdesk-parts").join(format!("{id}.saved.json"));
    match fs::remove_file(path) { Ok(()) => Ok(()), Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()), Err(e) => Err(e) }
}

pub struct Parts {
    file: File,
    metadata: PathBuf,
    signature: String,
    hash: Sha256,
    pub progress: Progress,
}

pub fn paths(dir: &Path, id: u64) -> (PathBuf, PathBuf) {
    let dir = dir.join(".scdesk-parts");
    (dir.join(format!("{id}.part")), dir.join(format!("{id}.json")))
}

impl Parts {
    pub fn open(dir: &Path, id: u64, signature: String, total: usize) -> io::Result<Self> {
        let (path, metadata) = paths(dir, id);
        fs::create_dir_all(path.parent().unwrap())?;
        let mut file = OpenOptions::new().create(true).truncate(false).read(true).write(true).open(path)?;
        let saved = fs::read(&metadata).ok().and_then(|b| serde_json::from_slice::<Checkpoint>(&b).ok());
        let mut progress = Progress { total, ..Progress::default() };
        let mut hash = Sha256::new();
        if let Some(c) = saved.filter(|c| c.signature == signature && c.progress.total == total
            && c.progress.completed <= total && c.progress.bytes <= file.metadata().map(|m| m.len()).unwrap_or(0)) {
            // Ignore an uncommitted tail; also reject a damaged committed prefix.
            let mut prefix = (&mut file).take(c.progress.bytes);
            io::copy(&mut prefix, &mut HashWriter(&mut hash))?;
            if hex::encode(hash.clone().finalize()) == c.checksum {
                progress = c.progress;
            } else {
                hash = Sha256::new();
            }
        }
        file.set_len(progress.bytes)?;
        file.seek(SeekFrom::Start(progress.bytes))?;
        let this = Self { file, metadata, signature, hash, progress };
        this.checkpoint()?;
        Ok(this)
    }

    pub fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        if self.progress.completed >= self.progress.total || bytes.is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "empty or unexpected media segment"));
        }
        self.file.write_all(bytes)?;
        self.file.sync_data()?;
        self.hash.update(bytes);
        self.progress.bytes += bytes.len() as u64;
        self.progress.completed += 1;
        self.checkpoint()
    }

    fn checkpoint(&self) -> io::Result<()> {
        write_json(&self.metadata, &Checkpoint { signature: self.signature.clone(), progress: self.progress.clone(),
            checksum: hex::encode(self.hash.clone().finalize()) })
    }

    pub fn read_complete(mut self) -> io::Result<Vec<u8>> {
        if self.progress.completed != self.progress.total || self.progress.total == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "incomplete media"));
        }
        self.file.seek(SeekFrom::Start(0))?;
        let mut data = Vec::new();
        self.file.read_to_end(&mut data)?;
        Ok(data)
    }
}

struct HashWriter<'a>(&'a mut Sha256);
impl Write for HashWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> { self.0.update(bytes); Ok(bytes.len()) }
    fn flush(&mut self) -> io::Result<()> { Ok(()) }
}

pub fn discard(dir: &Path, id: u64) -> io::Result<()> {
    let (part, meta) = paths(dir, id);
    for path in [part, meta.with_extension("json.tmp"), meta.with_file_name(format!("{id}.finished.tmp")),
        meta.with_file_name(format!("{id}.saved.json")), meta.with_file_name(format!("{id}.saved.json.tmp")), meta] {
        match fs::remove_file(path) {
            Ok(()) => (), Err(e) if e.kind() == io::ErrorKind::NotFound => (), Err(e) => return Err(e),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn dir() -> PathBuf {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let p = std::env::temp_dir().join(format!("scdesk-parts-test-{}-{nonce}-{}", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        fs::create_dir(&p).unwrap(); p
    }
    fn cleanup(dir: PathBuf) {
        let resolved = dir.canonicalize().unwrap();
        assert_eq!(resolved.parent().unwrap(), std::env::temp_dir().canonicalize().unwrap());
        assert!(resolved.file_name().unwrap().to_string_lossy().starts_with("scdesk-parts-test-"));
        fs::remove_dir_all(resolved).unwrap();
    }
    #[test]
    fn crash_tail_is_rolled_back_and_completed_segments_are_reused() {
        let dir = dir();
        let mut p = Parts::open(&dir, 1, "a".into(), 2).unwrap();
        p.append(b"first").unwrap(); drop(p);
        OpenOptions::new().append(true).open(paths(&dir, 1).0).unwrap().write_all(b"broken tail").unwrap();
        let mut p = Parts::open(&dir, 1, "a".into(), 2).unwrap();
        assert_eq!(p.progress.completed, 1); assert_eq!(p.progress.bytes, 5);
        p.append(b"second").unwrap(); assert_eq!(p.read_complete().unwrap(), b"firstsecond");
        discard(&dir, 1).unwrap(); cleanup(dir);
    }
    #[test]
    fn changed_source_and_corrupt_prefix_never_get_mixed_with_new_audio() {
        let dir = dir();
        let mut p = Parts::open(&dir, 1, "a".into(), 2).unwrap(); p.append(b"first").unwrap(); drop(p);
        fs::write(paths(&dir, 1).0, b"wrong").unwrap();
        assert_eq!(Parts::open(&dir, 1, "a".into(), 2).unwrap().progress.completed, 0);
        let mut p = Parts::open(&dir, 1, "a".into(), 2).unwrap(); p.append(b"new").unwrap(); drop(p);
        assert_eq!(Parts::open(&dir, 1, "b".into(), 2).unwrap().progress.bytes, 0);
        cleanup(dir);
    }
    #[test]
    fn missing_bytes_restart_safely_and_incomplete_files_cannot_finish() {
        let dir = dir();
        let mut p = Parts::open(&dir, 1, "a".into(), 2).unwrap();
        assert!(p.append(b"").is_err());
        p.append(b"first").unwrap(); drop(p);
        fs::write(paths(&dir, 1).0, b"f").unwrap();
        let p = Parts::open(&dir, 1, "a".into(), 2).unwrap();
        assert_eq!(p.progress.completed, 0); assert!(p.read_complete().is_err());
        cleanup(dir);
    }
    #[test]
    fn final_rename_before_database_commit_is_recoverable_and_checked() {
        let dir = dir();
        let target = dir.join("song.mp3");
        fs::create_dir_all(dir.join(".scdesk-parts")).unwrap();
        journal_completed(&dir, 1, &target, b"audio", &42u64).unwrap();
        assert!(recover_completed::<u64>(&dir, 1).unwrap().is_none());
        fs::write(&target, b"audio").unwrap();
        assert_eq!(recover_completed::<u64>(&dir, 1).unwrap(), Some(42));
        fs::write(&target, b"other").unwrap();
        assert!(recover_completed::<u64>(&dir, 1).unwrap().is_none());
        discard(&dir, 1).unwrap();
        assert!(target.is_file(), "removing a queue job must never delete a completed file");
        cleanup(dir);
    }
}
