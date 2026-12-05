use serde::{Deserialize, Serialize};
use crate::download_parts::Progress;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status { Queued, Downloading, Paused, Failed, Removing }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Job<T> {
    pub id: u64,
    pub track: T,
    pub directory: String,
    pub status: Status,
    pub progress: Progress,
    pub error: Option<String>,
}

/// A restart requires explicit Resume, including tracks that were waiting for a turn.
pub fn restore<T>(jobs: &mut [Job<T>]) {
    for job in jobs {
        if matches!(job.status, Status::Queued | Status::Downloading) { job.status = Status::Paused; }
    }
}

pub fn action<T>(jobs: &mut Vec<Job<T>>, id: Option<u64>, operation: &str) -> Result<(), &'static str> {
    if !matches!(operation, "pause" | "resume" | "remove") { return Err("Unknown download action"); }
    for job in jobs.iter_mut().filter(|j| id.is_none_or(|id| id == j.id)) {
        match operation {
            "pause" if matches!(job.status, Status::Queued | Status::Downloading) => job.status = Status::Paused,
            "resume" if matches!(job.status, Status::Paused | Status::Failed) => {
                job.status = Status::Queued; job.error = None;
            }
            "remove" => job.status = Status::Removing,
            _ => (),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn job(id: u64, status: Status) -> Job<u64> {
        Job { id, track: id, directory: "music".into(), status, progress: Progress::default(), error: Some("offline".into()) }
    }
    #[test]
    fn a_restart_does_not_silently_resume_a_batch_and_keeps_progress() {
        let mut jobs = vec![job(1, Status::Downloading), job(2, Status::Queued), job(3, Status::Failed)];
        jobs[0].progress.completed = 2;
        let bytes = serde_json::to_vec(&jobs).unwrap();
        let mut jobs: Vec<Job<u64>> = serde_json::from_slice(&bytes).unwrap(); restore(&mut jobs);
        assert_eq!(jobs[0].status, Status::Paused); assert_eq!(jobs[1].status, Status::Paused);
        assert_eq!(jobs[2].status, Status::Failed); assert_eq!(jobs[0].progress.completed, 2);
        action(&mut jobs, Some(1), "resume").unwrap();
        assert_eq!(jobs[0].status, Status::Queued); assert_eq!(jobs[1].status, Status::Paused);
        assert!(jobs[0].error.is_none());
        action(&mut jobs, Some(1), "remove").unwrap();
        assert_eq!(jobs[0].status, Status::Removing);
    }
}
