//! How far an upload has got, on disk, so that it can be taken up again after the connection or
//! the whole program has gone.
//!
//! An upload has a file of its own for as long as something is left of it. The first line says
//! what it comes to, and there is another one for every file that is begun or settled. Whoever
//! works on an upload holds a lock on that file, so one that nobody has locked was cut off.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use chrono::{DateTime, Local, TimeDelta};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::transfers::{PlannedFile, UploadPlan};

/// For how long an upload that was cut off is remembered.
const KEPT_FOR: TimeDelta = TimeDelta::days(14);

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Head {
    host_id: String,
    remote_dir: String,
    started_at: DateTime<Local>,
    files: Vec<JournalFile>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct JournalFile {
    local: PathBuf,
    remote: String,
    size: u64,
    /// There was something in its place, and the user agreed to replace it.
    replaces: bool,
}

/// What has become of a file, by its number in the head.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Step {
    /// What is at the destination now is the beginning of it.
    Begun(usize),
    /// It has arrived, or nobody wants it any more.
    Settled(usize),
}

/// The record of an upload that is going on.
#[derive(Debug)]
pub struct Journal {
    path: PathBuf,
    state: Mutex<State>,
}

#[derive(Debug)]
struct State {
    file: File,
    left: HashSet<usize>,
}

impl Journal {
    fn begin(dir: &Path, head: &Head) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let path = dir.join(format!("{}.jsonl", Uuid::new_v4()));
        let mut file = OpenOptions::new()
            .create_new(true)
            .append(true)
            .open(&path)?;
        file.lock()?;
        let mut line = serde_json::to_vec(head)?;
        line.push(b'\n');
        file.write_all(&line)?;
        let left = (0..head.files.len()).collect();
        Ok(Self {
            path,
            state: Mutex::new(State { file, left }),
        })
    }

    pub(super) fn begun(&self, file: usize) {
        self.state.lock().note(Step::Begun(file));
    }

    /// With the last file the whole record goes.
    pub(super) fn settle(&self, file: usize) {
        let mut state = self.state.lock();
        if state.left.remove(&file) {
            match state.left.is_empty() {
                true => drop(fs::remove_file(&self.path)),
                false => state.note(Step::Settled(file)),
            }
        }
    }

    /// Nobody wants the rest of it.
    pub(super) fn give_up(&self) {
        self.state.lock().left.clear();
        let _ = fs::remove_file(&self.path);
    }
}

impl State {
    /// An upload does not fail because this does.
    fn note(&mut self, step: Step) {
        if let Ok(mut line) = serde_json::to_vec(&step) {
            line.push(b'\n');
            let _ = self.file.write_all(&line);
        }
    }
}

impl UploadPlan {
    /// Keeps a record of the upload in `dir`, from which it can be taken up again. One that has
    /// been taken up goes on with the record it has.
    pub fn keep_record(&mut self, dir: &Path, host_id: &str) -> io::Result<()> {
        if self.journal.is_some() {
            return Ok(());
        }
        for (number, file) in self.files.iter_mut().enumerate() {
            file.number = number;
        }
        let head = Head {
            host_id: host_id.to_string(),
            remote_dir: self.remote_dir.clone(),
            started_at: Local::now(),
            files: self
                .files
                .iter()
                .map(|file| JournalFile {
                    local: file.local.clone(),
                    remote: file.remote.clone(),
                    size: fs::metadata(&file.local).map_or(0, |m| m.len()),
                    replaces: file.exists,
                })
                .collect(),
        };
        self.journal = Some(Arc::new(Journal::begin(dir, &head)?));
        Ok(())
    }
}

/// An upload that was cut off.
#[derive(Clone, Debug)]
pub struct UnfinishedUpload {
    path: PathBuf,
    head: Head,
    begun: HashSet<usize>,
    /// By their numbers.
    left: Vec<usize>,
}

impl UnfinishedUpload {
    /// Those recorded in `dir`, the latest first, and whether there are others being worked on.
    pub fn list(dir: &Path) -> (Vec<Self>, bool) {
        let mut found = Vec::new();
        let mut is_any_busy = false;
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|e| e != "jsonl") {
                continue;
            }
            let Ok(file) = File::open(&path) else {
                continue;
            };
            if file.try_lock_shared().is_err() {
                is_any_busy = true;
                continue;
            }
            match Self::read(path.clone(), &file) {
                Some(upload) => found.push(upload),
                // It is of no use to anybody.
                None => drop(fs::remove_file(&path)),
            }
        }
        found.sort_by_key(|upload| std::cmp::Reverse(upload.head.started_at));
        (found, is_any_busy)
    }

    fn read(path: PathBuf, file: &File) -> Option<Self> {
        let mut lines = BufReader::new(file).lines().map_while(Result::ok);
        let head: Head = serde_json::from_str(&lines.next()?).ok()?;
        if Local::now() - head.started_at > KEPT_FOR {
            return None;
        }
        let (mut begun, mut settled) = (HashSet::new(), HashSet::new());
        // The last line may have been cut off as well.
        for step in lines.filter_map(|line| serde_json::from_str(&line).ok()) {
            match step {
                Step::Begun(number) => begun.insert(number),
                Step::Settled(number) => settled.insert(number),
            };
        }
        let left: Vec<usize> = (0..head.files.len())
            .filter(|number| !settled.contains(number) && head.files[*number].local.is_file())
            .collect();
        (!left.is_empty()).then_some(Self {
            path,
            head,
            begun,
            left,
        })
    }

    pub fn host_id(&self) -> &str {
        &self.head.host_id
    }

    pub fn remote_dir(&self) -> &str {
        &self.head.remote_dir
    }

    pub fn started_at(&self) -> DateTime<Local> {
        self.head.started_at
    }

    /// How many files there were in the first place.
    pub fn total(&self) -> usize {
        self.head.files.len()
    }

    /// The files that are still to be sent.
    pub fn left(&self) -> impl ExactSizeIterator<Item = &Path> {
        let files = &self.head.files;
        self.left
            .iter()
            .map(|number| files[*number].local.as_path())
    }

    pub fn total_bytes(&self) -> u64 {
        self.head.files.iter().map(|file| file.size).sum()
    }

    /// What is left of the upload, as a plan that goes on with the same record.
    pub fn take_up(&self) -> io::Result<UploadPlan> {
        let mut file = OpenOptions::new().append(true).open(&self.path)?;
        // Somebody may just be reading it.
        let mut tries = 20;
        while file.try_lock().is_err() {
            tries -= 1;
            if tries == 0 {
                return Err(io::ErrorKind::ResourceBusy.into());
            }
            thread::sleep(Duration::from_millis(25));
        }
        // A line that was cut off must not run into the next one.
        file.write_all(b"\n")?;
        let journal = Journal {
            path: self.path.clone(),
            state: Mutex::new(State {
                file,
                left: self.left.iter().copied().collect(),
            }),
        };
        let files = self.left.iter().map(|&number| {
            let file = &self.head.files[number];
            let begun = self.begun.contains(&number);
            PlannedFile {
                local: file.local.clone(),
                remote: file.remote.clone(),
                exists: file.replaces && !begun,
                number,
                begun_at: begun.then_some(self.head.started_at),
            }
        });
        Ok(UploadPlan {
            remote_dir: self.head.remote_dir.clone(),
            files: files.collect(),
            journal: Some(Arc::new(journal)),
        })
    }

    /// Whether this is the upload that `plan` goes on with.
    pub fn is_taken_up_by(&self, plan: &UploadPlan) -> bool {
        let journal = plan.journal.as_ref();
        journal.is_some_and(|journal| journal.path == self.path)
    }

    /// Forgets it. What has arrived stays.
    pub fn discard(&self) {
        let _ = fs::remove_file(&self.path);
    }
}
