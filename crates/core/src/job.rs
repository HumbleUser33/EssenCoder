//! Job queue model, persisted as `data/jobs.json` next to the executable.
//!
//! A job freezes the source, output and every encoder/filter setting taken
//! from the current setup at add-time, so later UI changes never mutate it.
//! Following StaxRip's lesson, the file carries a `schema_version`: jobs
//! created by another app version may encode with different semantics, so
//! they are refused rather than silently reinterpreted.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::encode::EncodeSettings;

/// Current schema version of `jobs.json`.
pub(crate) const JOB_SCHEMA_VERSION: u32 = 1;

/// One queued encode: frozen settings + progress state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Job {
    pub id: u64,
    pub source: PathBuf,
    pub output: PathBuf,
    pub settings: EncodeSettings,
    pub state: JobState,
}

impl Default for Job {
    fn default() -> Self {
        Self {
            id: 0,
            source: PathBuf::new(),
            output: PathBuf::new(),
            settings: EncodeSettings::default(),
            state: JobState::Queued,
        }
    }
}

impl Job {
    /// True when the job will never run again (kept until the user clears).
    pub fn is_finished(&self) -> bool {
        matches!(
            self.state,
            JobState::Done { .. } | JobState::Failed(_) | JobState::Cancelled
        )
    }
}

/// Lifecycle of a job.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum JobState {
    #[default]
    Queued,
    Running,
    Done {
        size_bytes: u64,
        secs: u64,
        /// The output is usable but something degraded the job (currently:
        /// the MKV mux failed, so the finished video-only file was kept
        /// next to the output). The row still shows "done", with the note.
        /// `serde(default)`: job files written before the field load fine.
        #[serde(default)]
        warning: Option<String>,
    },
    Failed(String),
    Cancelled,
}

#[derive(Debug, Serialize, Deserialize)]
struct JobFile {
    schema_version: u32,
    jobs: Vec<Job>,
}

/// Load the job list. A missing file is an empty queue; a schema version
/// mismatch is an error (jobs from another version may not run safely).
pub fn load_jobs(path: &Path) -> Result<Vec<Job>> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(_) => return Ok(Vec::new()),
    };
    let file: JobFile =
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
    if file.schema_version != JOB_SCHEMA_VERSION {
        bail!(
            "jobs.json schema version {} is not supported (this build expects {JOB_SCHEMA_VERSION})",
            file.schema_version
        );
    }
    let mut jobs = file.jobs;
    // An interrupted run must be retryable, never stuck in Running.
    for job in &mut jobs {
        if job.state == JobState::Running {
            job.state = JobState::Queued;
        }
    }
    Ok(jobs)
}

pub fn save_jobs(path: &Path, jobs: &[Job]) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    let file = JobFile {
        schema_version: JOB_SCHEMA_VERSION,
        jobs: jobs.to_vec(),
    };
    let json = serde_json::to_string_pretty(&file)?;
    std::fs::write(path, json).with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}

/// First job waiting to run (in queue order).
pub fn next_queued(jobs: &[Job]) -> Option<&Job> {
    jobs.iter().find(|job| job.state == JobState::Queued)
}

/// Drop every finished job, returning how many were removed.
pub fn clear_finished(jobs: &mut Vec<Job>) -> usize {
    let before = jobs.len();
    jobs.retain(|job| !job.is_finished());
    before - jobs.len()
}

/// Seconds from "now" (hours/minutes/seconds after local midnight) until
/// the next occurrence of `hh:mm` - for the queue's scheduled start -
/// and whether that occurrence is on the **following day**. An exact
/// match waits a full day: a plan is made ahead of time, never
/// re-triggered on itself. The caller turns the answer into a monotonic
/// deadline from the instant it asks; a DST shift during the wait then
/// moves the wall-clock arrival by an hour, the accepted price of not
/// shipping a calendar library.
pub fn seconds_until(hh: u32, mm: u32, now_hh: u32, now_mm: u32, now_ss: u32) -> (u64, bool) {
    let target = u64::from(hh) * 3600 + u64::from(mm) * 60;
    let now = u64::from(now_hh) * 3600 + u64::from(now_mm) * 60 + u64::from(now_ss);
    if target > now {
        (target - now, false)
    } else {
        (86_400 - now + target, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One directory per test: tests run in parallel.
    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir()
            .join(format!("essencoder-test-jobs-{name}"))
            .join("jobs.json")
    }

    #[test]
    fn missing_file_is_an_empty_queue() {
        let jobs = load_jobs(&PathBuf::from("nonexistent-dir/jobs.json")).unwrap();
        assert!(jobs.is_empty());
    }

    #[test]
    fn scheduled_start_time_resolves_to_the_next_occurrence() {
        // Later today: 22:00:00 -> 23:30 is 1 h 30 min, today.
        assert_eq!(seconds_until(23, 30, 22, 0, 0), (5400, false));
        // Past: 23:00:00 -> 06:00 is 7 h, tomorrow.
        assert_eq!(seconds_until(6, 0, 23, 0, 0), (25200, true));
        // Exact match waits a full day, tomorrow.
        assert_eq!(seconds_until(12, 0, 12, 0, 0), (86400, true));
        // Seconds count: 00:04:30 -> 00:05 is 30 s, today.
        assert_eq!(seconds_until(0, 5, 0, 4, 30), (30, false));
        // Last second of the day -> midnight is 1 s, tomorrow.
        assert_eq!(seconds_until(0, 0, 23, 59, 59), (1, true));
    }

    #[test]
    fn roundtrip() {
        let path = temp_path("roundtrip.json");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
        let mut job = Job {
            id: 7,
            source: PathBuf::from(r"C:\v\a.mkv"),
            output: PathBuf::from(r"C:\v\a.av1.webm"),
            ..Default::default()
        };
        job.settings.speed = crate::encode::Speed::Slower;
        save_jobs(&path, &[job.clone()]).unwrap();
        let back = load_jobs(&path).unwrap();
        assert_eq!(back, vec![job]);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn running_jobs_come_back_queued() {
        let path = temp_path("running.json");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
        let job = Job {
            id: 1,
            state: JobState::Running,
            ..Default::default()
        };
        save_jobs(&path, &[job]).unwrap();
        let back = load_jobs(&path).unwrap();
        assert_eq!(back[0].state, JobState::Queued);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn foreign_schema_version_is_refused() {
        let path = temp_path("oldversion.json");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, r#"{ "schema_version": 99, "jobs": [] }"#).unwrap();
        assert!(load_jobs(&path).is_err());
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_done_state_written_without_the_warning_field_loads() {
        // Job files saved before the mux safety net: the Done variant had
        // no `warning` key - serde default must load them as None.
        let path = temp_path("nowarning.json");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            r#"{ "schema_version": 1, "jobs": [ { "id": 1, "source": "a.mkv",
                "output": "b.mkv", "settings": {},
                "state": { "state": "done", "size_bytes": 1, "secs": 2 } } ] }"#,
        )
        .unwrap();
        let jobs = load_jobs(&path).unwrap();
        assert_eq!(
            jobs[0].state,
            JobState::Done {
                size_bytes: 1,
                secs: 2,
                warning: None
            }
        );
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn queue_helpers() {
        let mut jobs = vec![
            Job {
                id: 1,
                state: JobState::Done {
                    size_bytes: 10,
                    secs: 5,
                    warning: None,
                },
                ..Default::default()
            },
            Job {
                id: 2,
                state: JobState::Queued,
                ..Default::default()
            },
            Job {
                id: 3,
                state: JobState::Failed("boom".into()),
                ..Default::default()
            },
        ];
        assert_eq!(next_queued(&jobs).unwrap().id, 2);
        assert_eq!(clear_finished(&mut jobs), 2);
        assert_eq!(jobs.len(), 1);
        assert!(next_queued(&jobs).is_some());
    }
}
