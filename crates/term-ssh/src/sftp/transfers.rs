//! Uploads and downloads.
//!
//! Nothing that exists is overwritten on the way: a download takes another name, and an upload
//! only replaces files after the caller has seen which ones there are.

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::io::{self, ErrorKind, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Local};
use russh_sftp::client::SftpSession;
use russh_sftp::client::fs::File as RemoteFile;
use russh_sftp::protocol::OpenFlags;
use tokio::fs::File as LocalFile;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use uuid::Uuid;

use super::journal::Journal;
use super::{
    CUT_OFF, SftpClient, TransferDirection, TransferStatus, TransferTask, describe,
    join_remote_path, remote_parent_dir,
};

/// 1 MiB saturates the pipeline of concurrent reads and writes.
const BUFFER: usize = 1024 * 1024;

/// What became of a transfer of several files.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TransferSummary {
    pub done: usize,
    pub failed: usize,
    /// It was cancelled before every file had its turn.
    pub stopped: bool,
}

#[derive(Clone, Debug)]
pub(super) struct PlannedFile {
    pub(super) local: PathBuf,
    pub(super) remote: String,
    /// There is something in its place already.
    pub(super) exists: bool,
    /// Its place in the record of the upload.
    pub(super) number: usize,
    /// An upload that was started then has put the beginning of it there.
    pub(super) begun_at: Option<DateTime<Local>>,
}

/// A file that the record of an upload knows of.
#[derive(Clone, Debug)]
pub(super) struct Recorded {
    journal: Arc<Journal>,
    number: usize,
}

impl Recorded {
    /// Nothing more is to be done for it.
    pub(super) fn settle(&self) {
        self.journal.settle(self.number);
    }
}

/// What an upload comes to. It is worked out before anything is sent.
#[derive(Clone, Debug, Default)]
pub struct UploadPlan {
    pub(super) remote_dir: String,
    pub(super) files: Vec<PlannedFile>,
    pub(super) journal: Option<Arc<Journal>>,
}

impl UploadPlan {
    pub fn remote_dir(&self) -> &str {
        &self.remote_dir
    }

    pub fn len(&self) -> usize {
        self.files.len()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// The files that are there already, as seen from the folder that everything goes to.
    pub fn existing(&self) -> impl Iterator<Item = &str> {
        self.files.iter().filter(|f| f.exists).map(|f| {
            let inside = f.remote.strip_prefix(&self.remote_dir);
            inside.unwrap_or(&f.remote).trim_start_matches('/')
        })
    }

    pub fn without_existing(mut self) -> Self {
        let (existing, others) = self.files.into_iter().partition(|f| f.exists);
        self.files = others;
        if let Some(journal) = &self.journal {
            let existing: Vec<PlannedFile> = existing;
            existing.iter().for_each(|f| journal.settle(f.number));
        }
        self
    }

    /// Whether it goes on with an upload that was cut off.
    pub fn is_the_rest(&self) -> bool {
        self.journal.is_some()
    }
}

/// How an upload treats what is at the destination.
#[derive(Clone, Copy, PartialEq)]
enum Start {
    /// There must not be anything.
    New,
    Replace,
    /// It is the beginning of this very file.
    Resume,
}

/// Where a download goes.
#[derive(Clone, Copy)]
enum Place<'a> {
    /// Into this folder, under a name that is not taken.
    Folder(&'a Path),
    /// Into this file, which holds the beginning of it.
    Unfinished(&'a Path),
}

impl SftpClient {
    /// Takes over the list of another connection, on which nothing is transferred from then on. What
    /// is left of an upload that is recorded is not among it, since that can be taken up as a whole.
    /// Returns whether anything was cut off.
    pub fn continue_from(&self, before: &Self) -> bool {
        before.is_over.send_replace(true);
        let mut earlier = std::mem::take(&mut *before.transfers.write());
        let mut is_any_cut_off = false;
        earlier.retain_mut(|task| {
            if !task.status.is_finished() {
                task.status = TransferStatus::Failed(CUT_OFF.into());
                task.speed_bps = 0.0;
            }
            let TransferStatus::Failed(reason) = &task.status else {
                task.recorded = None;
                return true;
            };
            is_any_cut_off |= reason == CUT_OFF;
            task.recorded.take().is_none()
        });
        self.transfers.write().splice(..0, earlier);
        is_any_cut_off
    }

    /// Whether another connection has taken over, so that nobody waits for anything from this one.
    pub fn is_over(&self) -> bool {
        *self.is_over.borrow()
    }

    /// Stops in the middle when another connection takes over. A server that has gone away without a
    /// word would keep everything waiting for a minute, and the record of an upload with it.
    async fn unless_over<T>(&self, work: impl Future<Output = Result<T>>) -> Result<T> {
        let mut is_over = self.is_over.subscribe();
        tokio::select! {
            biased;
            _ = is_over.wait_for(|is_over| *is_over) => bail!(CUT_OFF),
            done = work => done,
        }
    }

    /// Works out what an upload of these files and folders into `remote_dir` would do.
    pub async fn plan_upload(&self, local: Vec<PathBuf>, remote_dir: &str) -> Result<UploadPlan> {
        let mut plan = list_uploads(local, remote_dir).await?;
        self.mark_existing(&mut plan).await;
        Ok(plan)
    }

    async fn mark_existing(&self, plan: &mut UploadPlan) {
        // Every folder with the files that go right into it, from the outside in.
        let mut levels: BTreeMap<usize, BTreeMap<String, Vec<usize>>> = BTreeMap::new();
        for (at, file) in plan.files.iter().enumerate() {
            let mut inner = Some(at);
            let mut folder = remote_parent_dir(&file.remote).unwrap_or_else(|| ".".into());
            loop {
                let level = levels.entry(folder.matches('/').count()).or_default();
                level
                    .entry(folder.clone())
                    .or_default()
                    .extend(inner.take());
                if folder.len() <= plan.remote_dir.len() {
                    break;
                }
                let Some(parent) = remote_parent_dir(&folder) else {
                    break;
                };
                folder = parent;
            }
        }
        // Nothing can be in a folder that does not exist, so those inside are not asked for.
        let mut missing: HashSet<String> = HashSet::new();
        let limit = Arc::new(Semaphore::new(16));
        for folders in levels.into_values() {
            let mut checks = JoinSet::new();
            for (folder, files) in folders {
                if remote_parent_dir(&folder).is_some_and(|parent| missing.contains(&parent)) {
                    missing.insert(folder);
                    continue;
                }
                let files: Vec<_> = files
                    .into_iter()
                    .map(|at| (at, plan.files[at].remote.clone()))
                    .collect();
                let (session, limit) = (Arc::clone(&self.session), Arc::clone(&limit));
                checks.spawn(async move {
                    let _turn = limit.acquire_owned().await;
                    let found = find_in_folder(&session, &folder, files).await;
                    (folder, found)
                });
            }
            while let Some(check) = checks.join_next().await {
                match check {
                    Ok((_, Some(found))) => {
                        for at in found {
                            plan.files[at].exists = true;
                        }
                    }
                    Ok((folder, None)) => {
                        missing.insert(folder);
                    }
                    Err(_) => {}
                }
            }
        }
    }

    /// Sends the files of `plan`. Those that exist already are replaced with `replace`, and left
    /// out without it.
    pub async fn upload(&self, plan: UploadPlan, replace: bool) -> TransferSummary {
        let stops = self.stops.load(Ordering::Relaxed);
        let mut summary = TransferSummary::default();
        let mut folders = HashSet::new();
        let mut files = plan.files.into_iter();
        while let Some(file) = files.next() {
            let recorded = plan.journal.as_ref().map(|journal| Recorded {
                journal: Arc::clone(journal),
                number: file.number,
            });
            if file.exists && !replace {
                recorded.inspect(Recorded::settle);
                continue;
            }
            if self.stops.load(Ordering::Relaxed) != stops {
                summary.stopped = true;
                if let Some(journal) = &plan.journal {
                    journal.give_up();
                }
                break;
            }
            let sent = self.unless_over(async {
                if let Some(folder) = remote_parent_dir(&file.remote) {
                    self.ensure_remote_dir(&folder, &mut folders).await;
                }
                let start = match file.begun_at {
                    Some(at) if !is_newer(&file.local, at).await => Start::Resume,
                    Some(_) => Start::Replace,
                    None if file.exists => Start::Replace,
                    None => Start::New,
                };
                self.upload_file(&file.local, &file.remote, start, recorded)
                    .await
            });
            match sent.await {
                Ok(()) => summary.done += 1,
                Err(_) => summary.failed += 1,
            }
            if self.is_over() {
                summary.failed += files.len();
                break;
            }
        }
        summary
    }

    /// Uploads files and folders in place of those that are there. For callers that have asked.
    pub async fn upload_replacing(
        &self,
        local: Vec<PathBuf>,
        remote_dir: &str,
    ) -> Result<TransferSummary> {
        let plan = self.plan_upload(local, remote_dir).await?;
        Ok(self.upload(plan, true).await)
    }

    async fn upload_file(
        &self,
        local_path: &Path,
        remote_path: &str,
        start: Start,
        recorded: Option<Recorded>,
    ) -> Result<()> {
        let total_bytes = tokio::fs::metadata(local_path)
            .await
            .with_context(|| format!("failed to stat local file {}", local_path.display()))?
            .len();
        let offset = if start == Start::Resume {
            let there = self.session.metadata(remote_path.to_string()).await.ok();
            there
                .and_then(|m| m.size)
                .filter(|size| *size < total_bytes)
                .unwrap_or(0)
        } else {
            0
        };
        let (id, cancel) = self.begin(TransferTask {
            id: Uuid::new_v4(),
            direction: TransferDirection::Upload,
            file_name: local_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "file".into()),
            local_path: local_path.to_path_buf(),
            remote_path: remote_path.to_string(),
            bytes_done: offset,
            total_bytes,
            speed_bps: 0.0,
            status: TransferStatus::InProgress,
            started_at: Local::now(),
            owns_target: start == Start::Resume,
            replaces: start == Start::Replace,
            recorded,
        });
        let result = self
            .stream_upload(id, local_path, remote_path, start, offset, &cancel)
            .await;
        self.end(id, &cancel, &result);
        result
    }

    async fn stream_upload(
        &self,
        id: Uuid,
        local_path: &Path,
        remote_path: &str,
        start: Start,
        offset: u64,
        cancel: &AtomicBool,
    ) -> Result<()> {
        let mut local_file = LocalFile::open(local_path).await?;
        let mut remote_file = if start == Start::New {
            self.create_new(remote_path).await?
        } else if offset > 0 {
            local_file.seek(SeekFrom::Start(offset)).await?;
            let flags = OpenFlags::WRITE | OpenFlags::CREATE;
            let mut file = self
                .session
                .open_with_flags(remote_path.to_string(), flags)
                .await?;
            file.seek(SeekFrom::Start(offset)).await?;
            file
        } else {
            self.session.create(remote_path.to_string()).await?
        };
        self.update_task(id, |t| {
            t.owns_target = true;
            if let Some(recorded) = &t.recorded {
                recorded.journal.begun(recorded.number);
            }
        });

        let mut progress = Progress::new(offset);
        let mut buffer = vec![0u8; BUFFER];
        loop {
            if cancel.load(Ordering::Relaxed) {
                let _ = remote_file.close().await;
                bail!("transfer cancelled");
            }
            let n = local_file.read(&mut buffer).await?;
            if n == 0 {
                break;
            }
            // Packets are in flight in parallel, but the server writes them one after the other.
            remote_file.write_all(&buffer[..n]).await?;
            progress.advance(n, |done, speed| self.report(id, done, speed));
        }
        remote_file.flush().await?;
        remote_file.close().await?;
        self.report(id, progress.done, progress.speed);
        Ok(())
    }

    /// Fails if there is anything called `path`, even if it has appeared just now.
    async fn create_new(&self, path: &str) -> Result<RemoteFile> {
        let flags = OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE;
        if let Ok(file) = self.session.open_with_flags(path.to_string(), flags).await {
            return Ok(file);
        }
        if self
            .session
            .symlink_metadata(path.to_string())
            .await
            .is_ok()
        {
            bail!("服务器上已有同名文件");
        }
        // Not every server knows how to do this. For one that does, it is refused for good now.
        Ok(self.session.create(path.to_string()).await?)
    }

    /// Creates a folder and those around it. `known` are folders that need not be asked for again.
    pub(super) async fn ensure_remote_dir(&self, dir: &str, known: &mut HashSet<String>) {
        if known.contains(dir) {
            return;
        }
        let mut current = String::from(if dir.starts_with('/') { "/" } else { "" });
        for name in dir.split('/').filter(|s| !s.is_empty()) {
            current = join_remote_path(&current, name);
            if known.insert(current.clone())
                && !self
                    .session
                    .try_exists(current.clone())
                    .await
                    .unwrap_or(false)
            {
                let _ = self.session.create_dir(current.clone()).await;
            }
        }
    }

    /// Fetches a file into `dir`. If the name is taken it gets another one, which is returned.
    pub async fn download_file(&self, remote_path: &str, dir: &Path) -> Result<PathBuf> {
        self.unless_over(self.download_to(remote_path, Place::Folder(dir)))
            .await
    }

    /// Fetches a folder with all that is in it into a new one in `dir`, which is returned.
    pub async fn download_dir(
        &self,
        remote_path: &str,
        dir: &Path,
    ) -> Result<(PathBuf, TransferSummary)> {
        self.unless_over(self.fetch_dir(remote_path, dir)).await
    }

    async fn fetch_dir(&self, remote_path: &str, dir: &Path) -> Result<(PathBuf, TransferSummary)> {
        let stops = self.stops.load(Ordering::Relaxed);
        let mut summary = TransferSummary::default();
        // First of all, so that no empty folder stays behind if it cannot be read.
        let entries = self.list_dir(remote_path).await?;
        let root = create_free_dir(dir, &last_name(remote_path)).await?;
        let mut open = VecDeque::from([(entries, root.clone())]);
        while let Some((entries, local)) = open.pop_front() {
            for entry in entries {
                if self.stops.load(Ordering::Relaxed) != stops {
                    summary.stopped = true;
                    return Ok((root, summary));
                }
                if matches!(entry.name.as_str(), "." | "..") {
                    continue;
                }
                let done = if !is_plain_name(&entry.name) {
                    false
                } else if entry.is_dir {
                    let inner = local.join(&entry.name);
                    match self.list_dir(&entry.full_path).await {
                        Ok(entries) if tokio::fs::create_dir_all(&inner).await.is_ok() => {
                            open.push_back((entries, inner));
                            continue;
                        }
                        _ => false,
                    }
                } else {
                    self.download_file(&entry.full_path, &local).await.is_ok()
                };
                summary.done += usize::from(done);
                summary.failed += usize::from(!done);
            }
        }
        Ok((root, summary))
    }

    async fn download_to(&self, remote_path: &str, place: Place<'_>) -> Result<PathBuf> {
        let name = last_name(remote_path);
        let local_path = match place {
            Place::Folder(dir) => dir.join(&name),
            Place::Unfinished(path) => path.to_path_buf(),
        };
        let total_bytes = self
            .session
            .metadata(remote_path.to_string())
            .await
            .ok()
            .and_then(|m| m.size)
            .unwrap_or(0);
        let (id, cancel) = self.begin(TransferTask {
            id: Uuid::new_v4(),
            direction: TransferDirection::Download,
            file_name: name,
            local_path,
            remote_path: remote_path.to_string(),
            bytes_done: 0,
            total_bytes,
            speed_bps: 0.0,
            status: TransferStatus::InProgress,
            started_at: Local::now(),
            owns_target: matches!(place, Place::Unfinished(_)),
            replaces: false,
            recorded: None,
        });
        let result = self
            .stream_download(id, remote_path, place, total_bytes, &cancel)
            .await;
        self.end(id, &cancel, &result);
        result
    }

    async fn stream_download(
        &self,
        id: Uuid,
        remote_path: &str,
        place: Place<'_>,
        total_bytes: u64,
        cancel: &AtomicBool,
    ) -> Result<PathBuf> {
        let mut remote_file = self.session.open(remote_path.to_string()).await?;
        let (mut local_file, local_path, offset) = match place {
            Place::Folder(dir) => {
                let (file, path) = create_free_file(dir, &last_name(remote_path)).await?;
                (file, path, 0)
            }
            Place::Unfinished(path) => {
                let mut file = tokio::fs::OpenOptions::new().write(true).open(path).await?;
                let len = file.metadata().await?.len();
                let offset = if len < total_bytes { len } else { 0 };
                file.set_len(offset).await?;
                file.seek(SeekFrom::Start(offset)).await?;
                remote_file.seek(SeekFrom::Start(offset)).await?;
                (file, path.to_path_buf(), offset)
            }
        };
        self.update_task(id, |t| {
            t.owns_target = true;
            t.bytes_done = offset;
            t.local_path = local_path.clone();
            if let Some(name) = local_path.file_name() {
                t.file_name = name.to_string_lossy().into_owned();
            }
        });

        let mut progress = Progress::new(offset);
        let mut buffer = vec![0u8; BUFFER];
        loop {
            if cancel.load(Ordering::Relaxed) {
                let _ = remote_file.close().await;
                // What is here so far has to be complete for a retry to go on behind it.
                let _ = local_file.flush().await;
                bail!("transfer cancelled");
            }
            let n = remote_file.read(&mut buffer).await?;
            if n == 0 {
                break;
            }
            local_file.write_all(&buffer[..n]).await?;
            progress.advance(n, |done, speed| self.report(id, done, speed));
        }
        local_file.flush().await?;
        remote_file.close().await?;
        self.report(id, progress.done, progress.speed);
        Ok(local_path)
    }

    pub fn cancel_transfer(&self, id: Uuid) {
        if let Some(flag) = self.cancel_flags.read().get(&id) {
            flag.store(true, Ordering::Relaxed);
        }
    }

    /// Stops what is being transferred, including the files that have not had their turn yet.
    pub fn cancel_all_transfers(&self) {
        self.stops.fetch_add(1, Ordering::Relaxed);
        for flag in self.cancel_flags.read().values() {
            flag.store(true, Ordering::Relaxed);
        }
    }

    pub fn remove_transfer(&self, id: Uuid) {
        self.cancel_transfer(id);
        self.transfers.write().retain(|t| {
            if let Some(recorded) = t.recorded.as_ref().filter(|_| t.id == id) {
                recorded.settle();
            }
            t.id != id
        });
    }

    /// Tries a transfer again. It goes on where it had got to, but only in a file of its own.
    pub async fn retry_transfer(&self, id: Uuid) -> Result<()> {
        self.unless_over(self.try_again(id)).await
    }

    async fn try_again(&self, id: Uuid) -> Result<()> {
        let task = self
            .transfers
            .read()
            .iter()
            .find(|t| t.id == id)
            .cloned()
            .context("transfer task not found")?;
        self.transfers.write().retain(|t| t.id != id);
        match task.direction {
            TransferDirection::Upload => {
                let changed_since = is_newer(&task.local_path, task.started_at).await;
                let start = match (task.owns_target, task.replaces) {
                    (true, _) if !changed_since => Start::Resume,
                    (true, _) | (false, true) => Start::Replace,
                    (false, false) => Start::New,
                };
                let (local, remote) = (&task.local_path, &task.remote_path);
                self.upload_file(local, remote, start, task.recorded.clone())
                    .await
            }
            TransferDirection::Download => {
                let folder = task.local_path.parent().unwrap_or(Path::new("."));
                let place = if task.owns_target && task.local_path.is_file() {
                    Place::Unfinished(&task.local_path)
                } else {
                    Place::Folder(folder)
                };
                self.download_to(&task.remote_path, place).await.map(drop)
            }
        }
    }

    fn begin(&self, task: TransferTask) -> (Uuid, Arc<AtomicBool>) {
        let id = task.id;
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel_flags.write().insert(id, Arc::clone(&cancel));
        self.transfers.write().push(task);
        (id, cancel)
    }

    fn end<T>(&self, id: Uuid, cancel: &AtomicBool, result: &Result<T>) {
        self.cancel_flags.write().remove(&id);
        self.update_task(id, |t| {
            // One that has failed can be tried again.
            if (result.is_ok() || cancel.load(Ordering::Relaxed))
                && let Some(recorded) = &t.recorded
            {
                recorded.settle();
            }
            t.speed_bps = 0.0;
            t.status = match result {
                Ok(_) => {
                    t.bytes_done = t.total_bytes;
                    TransferStatus::Completed
                }
                Err(_) if cancel.load(Ordering::Relaxed) => TransferStatus::Cancelled,
                Err(e) => TransferStatus::Failed(describe(e)),
            };
        });
    }

    fn report(&self, id: Uuid, done: u64, speed: f64) {
        self.update_task(id, |t| {
            t.bytes_done = done;
            t.speed_bps = speed;
        });
    }

    fn update_task(&self, id: Uuid, change: impl FnOnce(&mut TransferTask)) {
        if let Some(task) = self.transfers.write().iter_mut().find(|t| t.id == id) {
            change(task);
        }
    }
}

struct Progress {
    done: u64,
    /// Bytes per second, smoothed.
    speed: f64,
    reported: u64,
    reported_at: Instant,
}

impl Progress {
    fn new(done: u64) -> Self {
        Self {
            done,
            speed: 0.0,
            reported: done,
            reported_at: Instant::now(),
        }
    }

    fn advance(&mut self, bytes: usize, report: impl FnOnce(u64, f64)) {
        self.done += bytes as u64;
        let elapsed = self.reported_at.elapsed();
        if elapsed < Duration::from_millis(80) {
            return;
        }
        let now = (self.done - self.reported) as f64 / elapsed.as_secs_f64().max(0.001);
        self.speed = if self.speed == 0.0 {
            now
        } else {
            self.speed * 0.65 + now * 0.35
        };
        report(self.done, self.speed);
        self.reported = self.done;
        self.reported_at = Instant::now();
    }
}

/// Whether a file has been changed since then.
async fn is_newer(path: &Path, than: DateTime<Local>) -> bool {
    let changed_at = tokio::fs::metadata(path).await.and_then(|m| m.modified());
    changed_at.is_ok_and(|time| time > than.into())
}

async fn list_uploads(local: Vec<PathBuf>, remote_dir: &str) -> Result<UploadPlan> {
    let mut plan = UploadPlan {
        remote_dir: remote_dir.to_string(),
        ..UploadPlan::default()
    };
    tokio::task::spawn_blocking(move || {
        for path in &local {
            collect_files(path, &plan.remote_dir, &mut plan.files)?;
        }
        plan.files.sort_by(|a, b| a.remote.cmp(&b.remote));
        Ok(plan)
    })
    .await?
}

fn collect_files(local: &Path, remote_dir: &str, files: &mut Vec<PlannedFile>) -> Result<()> {
    let name = local
        .file_name()
        .and_then(|s| s.to_str())
        .context("invalid local file name")?;
    let remote = join_remote_path(remote_dir, name);
    if local.is_dir() {
        for entry in std::fs::read_dir(local)? {
            collect_files(&entry?.path(), &remote, files)?;
        }
    } else if local.is_file() {
        files.push(PlannedFile {
            local: local.to_path_buf(),
            remote,
            exists: false,
            number: 0,
            begun_at: None,
        });
    }
    Ok(())
}

/// Which of `files` there are in `folder`. `None` if there is no such folder.
async fn find_in_folder(
    session: &SftpSession,
    folder: &str,
    files: Vec<(usize, String)>,
) -> Option<Vec<usize>> {
    // A few files are asked for one by one, since the folder may be a large one.
    if files.len() > 3
        && let Ok(entries) = session.read_dir(folder.to_string()).await
    {
        let there: HashSet<String> = entries.map(|e| e.file_name()).collect();
        return Some(
            files
                .into_iter()
                .filter(|(_, path)| there.contains(&last_name(path)))
                .map(|(at, _)| at)
                .collect(),
        );
    }
    session.metadata(folder.to_string()).await.ok()?;
    let mut found = Vec::new();
    for (at, path) in files {
        if session.symlink_metadata(path).await.is_ok() {
            found.push(at);
        }
    }
    Some(found)
}

fn last_name(remote_path: &str) -> String {
    remote_path
        .rsplit('/')
        .find(|name| is_plain_name(name))
        .unwrap_or("download")
        .to_string()
}

/// Whether a name that a server came up with stays inside the folder it is put in.
fn is_plain_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..")
        && !name.contains(['/', '\0'])
        && !(cfg!(windows) && name.contains(['\\', ':']))
}

/// `app.log`, `app (1).log`, `app (2).log` and so on.
fn numbered(name: &str, number: usize, is_dir: bool) -> String {
    if number == 0 {
        return name.to_string();
    }
    // `.tar.gz` belongs together, and `.bashrc` is no ending.
    let dot = if is_dir {
        None
    } else {
        name.rfind(".tar.")
            .or_else(|| name.rfind('.'))
            .filter(|at| *at > 0)
    };
    let (stem, ending) = name.split_at(dot.unwrap_or(name.len()));
    format!("{stem} ({number}){ending}")
}

const NAMES_TO_TRY: usize = 10_000;

async fn create_free_file(dir: &Path, name: &str) -> io::Result<(LocalFile, PathBuf)> {
    for number in 0..NAMES_TO_TRY {
        let path = dir.join(numbered(name, number, false));
        let mut options = tokio::fs::OpenOptions::new();
        match options.write(true).create_new(true).open(&path).await {
            Ok(file) => return Ok((file, path)),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(ErrorKind::AlreadyExists.into())
}

async fn create_free_dir(dir: &Path, name: &str) -> io::Result<PathBuf> {
    for number in 0..NAMES_TO_TRY {
        let path = dir.join(numbered(name, number, true));
        match tokio::fs::create_dir(&path).await {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(ErrorKind::AlreadyExists.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_that_are_taken_get_a_number() {
        for (name, is_dir, second) in [
            ("app.log", false, "app (1).log"),
            ("site.tar.gz", false, "site (1).tar.gz"),
            (".bashrc", false, ".bashrc (1)"),
            ("README", false, "README (1)"),
            ("release-1.2", true, "release-1.2 (1)"),
        ] {
            assert_eq!(numbered(name, 0, is_dir), name);
            assert_eq!(numbered(name, 1, is_dir), second);
        }
    }

    #[test]
    fn a_server_cannot_choose_a_place_outside_the_folder() {
        for name in ["..", ".", "", "../x", "/etc/passwd", "a/b", "a\0b"] {
            assert!(!is_plain_name(name), "{name:?}");
        }
        for name in ["a", "..a", ".zshrc", "中文 名.txt"] {
            assert!(is_plain_name(name), "{name:?}");
        }
        assert_eq!(last_name("/var/log/app.log"), "app.log");
        assert_eq!(last_name("/var/log/"), "log");
        assert_eq!(last_name("/var/.."), "var");
        assert_eq!(last_name("/"), "download");
    }
}

/// Against the SFTP server that comes with macOS.
#[cfg(all(test, target_os = "macos"))]
mod server_tests {
    use std::fs;
    use std::process::Stdio;

    use super::super::UnfinishedUpload;
    use super::*;

    struct Fixture {
        sftp: Arc<SftpClient>,
        /// Holds `here` and `there`, which play the Mac and the server.
        dir: PathBuf,
        server: tokio::process::Child,
    }

    /// Passes everything on, at some 40 MB a second.
    async fn slowly(mut from: impl AsyncReadExt + Unpin, mut to: impl AsyncWriteExt + Unpin) {
        let mut buffer = vec![0u8; 48 * 1024];
        while let Ok(n @ 1..) = from.read(&mut buffer).await {
            if to.write_all(&buffer[..n]).await.is_err() || to.flush().await.is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }

    impl Fixture {
        async fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("tact-transfer-{}", Uuid::new_v4()));
            let dir = {
                fs::create_dir_all(dir.join("here")).unwrap();
                fs::create_dir_all(dir.join("there")).unwrap();
                fs::canonicalize(dir).unwrap()
            };
            let (sftp, server) = Self::connect().await;
            Self { sftp, dir, server }
        }

        async fn connect() -> (Arc<SftpClient>, tokio::process::Child) {
            let mut server = tokio::process::Command::new("/usr/libexec/sftp-server")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            let (stream, wire) = tokio::io::duplex(48 * 1024);
            let (from_client, to_client) = tokio::io::split(wire);
            tokio::spawn(slowly(from_client, server.stdin.take().unwrap()));
            tokio::spawn(slowly(server.stdout.take().unwrap(), to_client));
            let session = SftpSession::new(stream).await.unwrap();
            (Arc::new(SftpClient::new(session)), server)
        }

        /// Everything that belonged to the old connection is gone then.
        async fn reconnect(&mut self) {
            (self.sftp, self.server) = Self::connect().await;
        }

        /// Plans an upload of `here/site` that is recorded in `records`.
        async fn recorded_plan(&self) -> UploadPlan {
            let local = vec![self.here("site")];
            let plan = self.sftp.plan_upload(local, &self.there("")).await;
            let mut plan = plan.unwrap();
            plan.keep_record(&self.records(), "host").unwrap();
            plan
        }

        fn records(&self) -> PathBuf {
            self.dir.join("records")
        }

        fn has_records(&self) -> bool {
            fs::read_dir(self.records()).unwrap().next().is_some()
        }

        /// The only upload that was cut off.
        fn unfinished(&self) -> UnfinishedUpload {
            let (mut found, is_any_busy) = UnfinishedUpload::list(&self.records());
            assert!(!is_any_busy && found.len() == 1, "{found:?}");
            found.remove(0)
        }

        /// Uploads the plan until this file is on its way, and lets the server die then.
        async fn cut_off_at(&mut self, plan: UploadPlan, name: &str) -> TransferSummary {
            let sftp = Arc::clone(&self.sftp);
            let running = tokio::spawn(async move { sftp.upload(plan, true).await });
            let is_on_its_way = |t: &TransferTask| t.file_name == name && t.bytes_done > 0;
            while !self.sftp.transfers_snapshot().iter().any(is_on_its_way) {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            assert!(self.has_records());
            let (found, is_any_busy) = UnfinishedUpload::list(&self.records());
            assert!(found.is_empty() && is_any_busy, "{found:?}");
            self.server.kill().await.unwrap();
            let summary = running.await.unwrap();
            for task in self.sftp.transfers_snapshot() {
                let is_told = task.status == TransferStatus::Failed(CUT_OFF.into());
                assert!(
                    is_told || task.status == TransferStatus::Completed,
                    "{task:?}"
                );
            }
            let error = self.sftp.list_dir(&self.there("")).await.unwrap_err();
            assert_eq!(describe(&error), CUT_OFF);
            summary
        }

        fn write(&self, path: &str, text: &str) {
            let path = self.dir.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        fn read(&self, path: &str) -> String {
            fs::read_to_string(self.dir.join(path)).unwrap_or_else(|e| format!("{path}: {e}"))
        }

        fn here(&self, path: &str) -> PathBuf {
            self.dir.join("here").join(path)
        }

        fn there(&self, path: &str) -> String {
            let path = self.dir.join("there").join(path);
            path.to_string_lossy().trim_end_matches('/').to_string()
        }

        fn only_task(&self) -> TransferTask {
            let tasks = self.sftp.transfers_snapshot();
            assert_eq!(tasks.len(), 1, "{tasks:?}");
            tasks[0].clone()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn summary(done: usize, failed: usize) -> TransferSummary {
        TransferSummary {
            done,
            failed,
            stopped: false,
        }
    }

    #[tokio::test]
    async fn downloads_leave_files_of_the_same_name_alone() {
        let f = Fixture::new().await;
        f.write("there/a/app.log", "from a");
        f.write("there/b/app.log", "from b");
        f.write("here/app.log", "mine");
        for (server, name) in [("a", "app (1).log"), ("b", "app (2).log")] {
            let path = f.there(&format!("{server}/app.log"));
            let saved = f.sftp.download_file(&path, &f.here("")).await.unwrap();
            assert_eq!(saved, f.here(name));
        }
        assert_eq!(f.read("here/app.log"), "mine");
        assert_eq!(f.read("here/app (1).log"), "from a");
        assert_eq!(f.read("here/app (2).log"), "from b");
        let names: Vec<_> = f
            .sftp
            .transfers_snapshot()
            .into_iter()
            .map(|t| t.file_name)
            .collect();
        assert_eq!(names, ["app (1).log", "app (2).log"]);

        // Nothing is left behind by one that does not get going.
        assert!(
            f.sftp
                .download_file(&f.there("none"), &f.here(""))
                .await
                .is_err()
        );
        assert!(!f.here("none").exists());
    }

    #[tokio::test]
    async fn a_folder_is_not_mixed_into_one_that_exists() {
        let f = Fixture::new().await;
        f.write("there/conf/a.conf", "new a");
        f.write("there/conf/sub/b.conf", "new b");
        f.write("here/conf/a.conf", "my a");
        fs::create_dir_all(f.dir.join("there/conf/secret")).unwrap();
        let secret = f.dir.join("there/conf/secret");
        fs::set_permissions(&secret, std::os::unix::fs::PermissionsExt::from_mode(0o000)).unwrap();

        let (root, result) = f
            .sftp
            .download_dir(&f.there("conf"), &f.here(""))
            .await
            .unwrap();
        fs::set_permissions(&secret, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
        assert_eq!(root, f.here("conf (1)"));
        // What cannot be read does not keep the rest from coming.
        assert_eq!(result, summary(2, 1));
        assert_eq!(f.read("here/conf/a.conf"), "my a");
        assert_eq!(f.read("here/conf (1)/a.conf"), "new a");
        assert_eq!(f.read("here/conf (1)/sub/b.conf"), "new b");

        assert!(
            f.sftp
                .download_dir(&f.there("none"), &f.here(""))
                .await
                .is_err()
        );
        assert!(!f.here("none").exists());
    }

    #[tokio::test]
    async fn an_upload_knows_what_it_would_replace() {
        let f = Fixture::new().await;
        for name in [
            "a",
            "b",
            "c",
            "d",
            "sub/e",
            "sub/deep/f",
            "new/g",
            "new/deep/h",
        ] {
            f.write(&format!("here/site/{name}"), "new");
        }
        for name in ["a", "d", "other", "sub/e", "sub/deep/f"] {
            f.write(&format!("there/site/{name}"), "old");
        }
        f.write("here/single", "new");

        let local = vec![f.here("site"), f.here("single")];
        let plan = f
            .sftp
            .plan_upload(local.clone(), &f.there(""))
            .await
            .unwrap();
        assert_eq!(plan.len(), 9);
        let mut existing: Vec<_> = plan.existing().collect();
        existing.sort();
        assert_eq!(
            existing,
            ["site/a", "site/d", "site/sub/deep/f", "site/sub/e"]
        );

        // Leaving them out.
        let rest = plan.clone().without_existing();
        assert_eq!(f.sftp.upload(rest, false).await, summary(5, 0));
        assert_eq!(f.read("there/site/a"), "old");
        assert_eq!(f.read("there/site/b"), "new");
        assert_eq!(f.read("there/site/new/deep/h"), "new");
        assert_eq!(f.read("there/single"), "new");

        // Replacing them. By now all of them are there.
        let plan = f.sftp.plan_upload(local, &f.there("")).await.unwrap();
        assert_eq!(plan.existing().count(), 9);
        assert_eq!(f.sftp.upload(plan, true).await, summary(9, 0));
        assert_eq!(f.read("there/site/sub/deep/f"), "new");
        assert_eq!(f.read("there/site/other"), "old");
    }

    #[tokio::test]
    async fn a_file_that_turns_up_later_is_not_replaced_either() {
        let f = Fixture::new().await;
        f.write("here/x", "new");
        let plan = f
            .sftp
            .plan_upload(vec![f.here("x")], &f.there(""))
            .await
            .unwrap();
        assert_eq!(plan.existing().count(), 0);
        f.write("there/x", "somebody else's");
        assert_eq!(f.sftp.upload(plan, true).await, summary(0, 1));
        assert_eq!(f.read("there/x"), "somebody else's");

        // Nor does trying again change that.
        let task = f.only_task();
        assert_eq!(
            task.status,
            TransferStatus::Failed("服务器上已有同名文件".into())
        );
        assert!(f.sftp.retry_transfer(task.id).await.is_err());
        assert_eq!(f.read("there/x"), "somebody else's");
    }

    #[tokio::test]
    async fn a_retry_does_not_go_on_behind_an_old_file() {
        use std::os::unix::fs::PermissionsExt;
        let f = Fixture::new().await;
        f.write("here/app.conf", "a new version that is longer");
        f.write("there/app.conf", "old version");
        let target = f.dir.join("there/app.conf");
        fs::set_permissions(&target, fs::Permissions::from_mode(0o444)).unwrap();
        let plan = f
            .sftp
            .plan_upload(vec![f.here("app.conf")], &f.there(""))
            .await
            .unwrap();
        assert_eq!(f.sftp.upload(plan, true).await, summary(0, 1));

        fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();
        f.sftp.retry_transfer(f.only_task().id).await.unwrap();
        assert_eq!(f.read("there/app.conf"), "a new version that is longer");

        // The same for a download, next to a file of the user's.
        f.sftp.clear_finished_transfers();
        f.write("there/data", "remote data, all of it");
        f.write("here/data", "mine");
        let source = f.dir.join("there/data");
        fs::set_permissions(&source, fs::Permissions::from_mode(0o000)).unwrap();
        assert!(
            f.sftp
                .download_file(&f.there("data"), &f.here(""))
                .await
                .is_err()
        );
        fs::set_permissions(&source, fs::Permissions::from_mode(0o644)).unwrap();
        f.sftp.retry_transfer(f.only_task().id).await.unwrap();
        assert_eq!(f.read("here/data"), "mine");
        assert_eq!(f.read("here/data (1)"), "remote data, all of it");
    }

    /// Starts a transfer of a large file and stops it on the way.
    async fn interrupted(
        f: &Fixture,
        transfer: impl Future<Output = ()> + Send + 'static,
    ) -> TransferTask {
        let running = tokio::spawn(transfer);
        loop {
            let tasks = f.sftp.transfers_snapshot();
            if let Some(task) = tasks.iter().find(|t| t.bytes_done > 0) {
                f.sftp.cancel_transfer(task.id);
                break;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        running.await.unwrap();
        let task = f.only_task();
        assert_eq!(task.status, TransferStatus::Cancelled);
        task
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_retry_completes_a_file_that_was_begun() {
        let f = Fixture::new().await;
        let large: String = (0..2_000_000).map(|n| format!("{n}\n")).collect();
        f.write("here/large", &large);
        let (sftp, local, remote) = (Arc::clone(&f.sftp), f.here("large"), f.there(""));
        let task = interrupted(&f, async move {
            let plan = sftp.plan_upload(vec![local], &remote).await.unwrap();
            sftp.upload(plan, false).await;
        })
        .await;
        let begun = fs::metadata(f.dir.join("there/large")).unwrap().len();
        assert!(begun > 0 && begun < large.len() as u64, "{begun}");
        f.sftp.retry_transfer(task.id).await.unwrap();
        assert!(f.read("there/large") == large);

        f.sftp.clear_finished_transfers();
        f.write("here/large", "mine");
        let (sftp, local, remote) = (Arc::clone(&f.sftp), f.here(""), f.there("large"));
        let task = interrupted(&f, async move {
            let _ = sftp.download_file(&remote, &local).await;
        })
        .await;
        f.sftp.retry_transfer(task.id).await.unwrap();
        assert!(f.read("here/large (1)") == large);
        assert_eq!(f.read("here/large"), "mine");
        assert!(!f.here("large (2)").exists());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cancelling_everything_stops_a_whole_folder() {
        let f = Fixture::new().await;
        for n in 0..400 {
            f.write(&format!("here/many/{n}"), "x");
        }
        let plan = f
            .sftp
            .plan_upload(vec![f.here("many")], &f.there(""))
            .await
            .unwrap();
        let sftp = Arc::clone(&f.sftp);
        let running = tokio::spawn(async move { sftp.upload(plan, false).await });
        while f.sftp.transfers_snapshot().len() < 5 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        f.sftp.cancel_all_transfers();
        let result = running.await.unwrap();
        assert!(result.stopped && result.done < 390, "{result:?}");
        // The next one is not affected.
        f.write("here/one", "x");
        let plan = f
            .sftp
            .plan_upload(vec![f.here("one")], &f.there(""))
            .await
            .unwrap();
        assert_eq!(f.sftp.upload(plan, false).await, summary(1, 0));
    }

    fn many_lines() -> String {
        (0..2_000_000).map(|n| format!("{n}\n")).collect()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_upload_that_was_cut_off_is_taken_up_again() {
        let mut f = Fixture::new().await;
        let large = many_lines();
        f.write("here/site/1", "first");
        f.write("here/site/2", &large);
        f.write("here/site/3", "third");
        f.write("here/site/4", "new");
        f.write("there/site/4", "an old one that is longer");
        let plan = f.recorded_plan().await;
        assert_eq!(f.cut_off_at(plan, "2").await, summary(1, 3));

        // It can still be tried again where it has failed.
        assert!(UnfinishedUpload::list(&f.records()).0.is_empty());
        f.reconnect().await;
        let upload = f.unfinished();
        assert_eq!((upload.total(), upload.left().len()), (4, 3));
        assert_eq!(upload.total_bytes(), large.len() as u64 + 13);
        assert_eq!(
            (upload.host_id(), upload.remote_dir()),
            ("host", &*f.there(""))
        );

        // What is there already is not sent again.
        let begun = f.read("there/site/2");
        assert!(!begun.is_empty() && large.starts_with(&begun));
        f.write("there/site/2", &begun.replacen('0', "X", 1));
        let plan = upload.take_up().unwrap();
        assert_eq!(plan.existing().collect::<Vec<_>>(), ["site/4"]);
        assert_eq!(f.sftp.upload(plan, true).await, summary(3, 0));
        assert!(f.read("there/site/2") == large.replacen('0', "X", 1));
        for (name, text) in [("1", "first"), ("3", "third"), ("4", "new")] {
            assert_eq!(f.read(&format!("there/site/{name}")), text);
        }
        assert!(!f.has_records());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn another_connection_takes_over_from_one_that_does_not_answer() {
        let f = Fixture::new().await;
        let large = many_lines();
        f.write("here/site/1", "first");
        f.write("here/site/2", &large);
        f.write("here/site/3", "third");
        f.write("there/log", &large);
        let plan = f.recorded_plan().await;
        let sftp = Arc::clone(&f.sftp);
        let upload = tokio::spawn(async move { sftp.upload(plan, true).await });
        let begins = async |name: &str| {
            let is_on_its_way = |t: &TransferTask| t.file_name == name && t.bytes_done > 0;
            while !f.sftp.transfers_snapshot().iter().any(is_on_its_way) {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        };
        begins("2").await;
        let (sftp, remote, local) = (Arc::clone(&f.sftp), f.there("log"), f.here(""));
        let download = tokio::spawn(async move { sftp.download_file(&remote, &local).await });
        begins("log").await;
        let server = f.server.id().unwrap().to_string();
        let mut stop = std::process::Command::new("/bin/kill");
        assert!(stop.args(["-STOP", &server]).status().unwrap().success());

        let (next, _server) = Fixture::connect().await;
        assert!(next.continue_from(&f.sftp));
        // Nothing waits for an answer any more.
        let patience = Duration::from_secs(5);
        let (sent, fetched) =
            tokio::time::timeout(patience, async { tokio::join!(upload, download) })
                .await
                .unwrap();
        assert_eq!(sent.unwrap(), summary(1, 2));
        assert_eq!(fetched.unwrap().unwrap_err().to_string(), CUT_OFF);
        assert!(f.sftp.is_over() && f.sftp.transfers_snapshot().is_empty());

        // What the record has is taken up from there, and the rest from the list.
        let tasks = next.transfers_snapshot();
        let shown: Vec<_> = tasks.iter().map(|t| (&*t.file_name, &t.status)).collect();
        let failed = TransferStatus::Failed(CUT_OFF.into());
        assert_eq!(shown, [("1", &TransferStatus::Completed), ("log", &failed)]);
        next.retry_transfer(tasks[1].id).await.unwrap();
        assert!(f.read("here/log") == large);
        let upload = f.unfinished();
        assert_eq!(upload.left().len(), 2);
        let plan = upload.take_up().unwrap();
        assert!(upload.is_taken_up_by(&plan) && !upload.is_taken_up_by(&UploadPlan::default()));
        assert_eq!(next.upload(plan, true).await, summary(2, 0));
        assert!(f.read("there/site/2") == large);
        assert_eq!(f.read("there/site/3"), "third");
        assert!(!f.has_records());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn what_is_left_out_later_is_off_the_record_as_well() {
        let f = Fixture::new().await;
        f.write("here/site/1", "first");
        f.write("here/site/2", "second");
        f.write("there/site/1", "an old one");
        // The program went down before anything was sent.
        drop(f.recorded_plan().await);

        let plan = f.unfinished().take_up().unwrap();
        assert!(plan.is_the_rest());
        let plan = plan.without_existing();
        assert_eq!(f.sftp.upload(plan, true).await, summary(1, 0));
        assert_eq!(f.read("there/site/1"), "an old one");
        assert_eq!(f.read("there/site/2"), "second");
        assert!(!f.has_records());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_file_that_was_changed_since_is_sent_from_the_beginning() {
        let mut f = Fixture::new().await;
        f.write("here/site/a", &many_lines());
        let plan = f.recorded_plan().await;
        f.cut_off_at(plan, "a").await;
        // The program went down in the middle of a line.
        let record = fs::read_dir(f.records()).unwrap().next().unwrap().unwrap();
        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(record.path())
            .unwrap();
        std::io::Write::write_all(&mut file, b"{\"settl").unwrap();
        f.write("here/site/a", &many_lines().replace('0', "Z"));
        f.write("here/site/b", "was not there");
        f.reconnect().await;

        // It is cut off once more.
        let plan = f.unfinished().take_up().unwrap();
        f.cut_off_at(plan, "a").await;
        f.reconnect().await;
        let plan = f.unfinished().take_up().unwrap();
        assert_eq!(f.sftp.upload(plan, true).await, summary(1, 0));
        assert!(f.read("there/site/a") == many_lines().replace('0', "Z"));
        assert!(!f.has_records() && !f.dir.join("there/site/b").exists());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn nobody_is_reminded_of_an_upload_that_is_not_wanted() {
        let mut f = Fixture::new().await;
        for n in 0..200 {
            f.write(&format!("here/site/{n}"), "x");
        }
        // Stopped altogether.
        let plan = f.recorded_plan().await;
        let sftp = Arc::clone(&f.sftp);
        let running = tokio::spawn(async move { sftp.upload(plan, true).await });
        while f.sftp.transfers_snapshot().len() < 5 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        f.sftp.cancel_all_transfers();
        assert!(running.await.unwrap().stopped);
        assert!(!f.has_records());

        // Failed, and taken off the list by the user.
        fs::remove_dir_all(f.dir.join("here/site")).unwrap();
        fs::remove_dir_all(f.dir.join("there/site")).unwrap();
        f.sftp.clear_finished_transfers();
        f.write("here/site/a", "x");
        f.write("here/site/b", "x");
        let plan = f.recorded_plan().await;
        f.write("there/site/a", "somebody else's");
        f.write("there/site/b", "somebody else's");
        assert_eq!(f.sftp.upload(plan, true).await, summary(0, 2));
        assert!(f.has_records());
        f.sftp.remove_transfer(f.sftp.transfers_snapshot()[0].id);
        assert!(f.has_records());
        f.sftp.clear_finished_transfers();
        assert!(!f.has_records());

        // Of files that are no longer there, or forgotten by hand.
        fs::remove_dir_all(f.dir.join("there/site")).unwrap();
        drop(f.recorded_plan().await);
        fs::remove_file(f.here("site/a")).unwrap();
        assert_eq!(f.unfinished().left().len(), 1);
        fs::remove_file(f.here("site/b")).unwrap();
        assert!(UnfinishedUpload::list(&f.records()).0.is_empty());
        assert!(!f.has_records());
        f.write("here/site/a", "x");
        drop(f.recorded_plan().await);
        f.unfinished().discard();
        assert!(!f.has_records());
        f.reconnect().await;
    }
}
