//! Download manager for songs, albums and playlists.
//!
//! Downloads audio directly from YouTube via the internal Innertube / Orchestrator resolver,
//! downloads streams in bounded HTTP chunks (bypassing googlevideo throttling), writes metadata
//! tags and front cover artwork using `lofty`, and reports real-time progress via Tauri events.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::StreamExt;

const CHUNK_SIZE: u64 = 2 * 1024 * 1024; // 2 MiB chunks
/// Transient-failure retries per 2 MiB chunk (tunnel blip, packet loss). With the growing pause
/// this is ~50 s of patience per chunk - enough to outlive a watchdog rebuild.
const CHUNK_RETRIES: u32 = 4;
const DEFAULT_MAX_CONCURRENT_DOWNLOADS: usize = 3;
/// While the tunnel is up, this is the ceiling for parallel downloads: the smoltcp/WireGuard
/// stack chokes under full parallel chunk load (observed: session death every couple of minutes
/// with 3-5 streams), while two transfers sail through.
const TUNNEL_CONCURRENCY_CAP: usize = 2;
/// Consecutive attempts that make no byte progress before a download is failed. An attempt that
/// moves bytes (even slowly, through a dying tunnel) resets the count: the budget is patience
/// for outages, not a cap on how long a working transfer may take.
const MAX_NO_PROGRESS_ATTEMPTS: u32 = 5;
/// No byte for this long mid-chunk counts as a stall (tunnel blackholed the flow) and retries
/// the chunk instead of waiting on a socket that will never answer.
const STALL_TIMEOUT_SECS: u64 = 15;

/// Why a download attempt stopped: retryable failures (network, expired stream URL, stall) are
/// worth another try from the `.part` offset; fatal ones (disk, local filesystem) are not. The
/// wrapped string is the user-visible message, kept byte-identical to what the panel matched on
/// before (`Stream read error:`, `error sending request`...).
#[derive(Debug)]
enum DlError {
    Retryable(String),
    Fatal(String),
}

impl DlError {
    fn retryable(msg: impl Into<String>) -> Self {
        DlError::Retryable(msg.into())
    }
    fn fatal(msg: impl Into<String>) -> Self {
        DlError::Fatal(msg.into())
    }
}

/// Classify an HTTP status from the stream host. 403/404/410 on a googlevideo URL usually mean
/// the signed URL expired (or is bound to the IP that resolved it) - a re-resolve fixes it, and
/// the `.part` offset carries over. 429/5xx are the host asking for a pause. Anything else
/// (400, 401...) will not fix itself.
fn classify_http(status: reqwest::StatusCode) -> DlError {
    let msg = format!("HTTP error: {status}");
    if status == reqwest::StatusCode::FORBIDDEN
        || status == reqwest::StatusCode::NOT_FOUND
        || status == reqwest::StatusCode::GONE
        || status == reqwest::StatusCode::TOO_MANY_REQUESTS
        || status.is_server_error()
    {
        DlError::retryable(msg)
    } else {
        DlError::fatal(msg)
    }
}

/// Pause between attempts: 5s doubling to a 60s cap, plus up to 2s of jitter so a playlist of
/// stalled downloads does not resume in lockstep and re-choke the tunnel together.
fn retry_backoff(consecutive_failures: u32) -> Duration {
    let shift = consecutive_failures.saturating_sub(1).min(16);
    let base = (5u64 << shift).min(60);
    let jitter = u64::from(rand::random::<u8>() % 3);
    Duration::from_secs(base + jitter)
}

/// How one [`DownloadManager::run_download`] call ended normally.
enum RunEnd {
    Done,
    /// Global Pause all stopped the transfer; the `.part` is kept and waiting for resume.
    Paused,
}

/// How [`download_part_file`] stopped.
#[derive(Debug)]
enum PartOutcome {
    Completed,
    Paused,
    Cancelled,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum DownloadStatus {
    Queued,
    Downloading,
    Tagging,
    Completed,
    Failed,
    Cancelled,
    /// Paused by the user (global Pause all). A paused transfer keeps its `.part` and resumes
    /// from the offset it stopped at when the button is pressed again.
    Paused,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DownloadTask {
    pub id: String,
    pub video_id: String,
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub thumbnail: Option<String>,
    pub progress: f32, // 0.0 .. 100.0
    pub bytes_downloaded: u64,
    pub total_bytes: u64,
    pub status: DownloadStatus,
    pub error: Option<String>,
    pub file_path: Option<String>,
    /// Where the download was headed (playlist subfolder). Kept on the task so a retry lands in
    /// the same place; the failed card is the only source for it once the queue entry is gone.
    pub subfolder: Option<String>,
    /// 1-based number of the current attempt while the task is backing off between tries
    /// (0 before the first attempt). The panel turns it into a localized "retrying" line.
    pub attempt: u32,
    /// Attempts allowed without making any progress before the task is given up on: attempts
    /// that move bytes reset the counter, so this is a no-progress budget, not a lifetime cap.
    pub max_attempts: u32,
}

pub struct DownloadManager {
    tasks: Arc<Mutex<Vec<DownloadTask>>>,
    cancelled: Arc<Mutex<HashSet<String>>>,
    semaphore: Arc<tokio::sync::Semaphore>,
    current_concurrency: std::sync::atomic::AtomicUsize,
    pending_reductions: Arc<std::sync::atomic::AtomicUsize>,
    /// When the WireGuard tunnel is up, downloads are capped at 2 concurrent streams: the
    /// smoltcp/WireGuard stack chokes under full parallel chunk load (observed: session death
    /// every couple of minutes with 3-5 streams), while single transfers sail through.
    tunnel_cap: std::sync::atomic::AtomicBool,
    /// Global Pause all: set by [`Self::pause_downloads`], cleared by [`Self::resume_downloads`].
    /// Active transfers stop at the next byte window and wait here; queued ones wait before
    /// starting. Not persisted: a restart starts fresh (the queue itself is in memory anyway).
    paused: std::sync::atomic::AtomicBool,
    app: crate::host::App,
    db: Arc<crate::db::Db>,
    orchestrator: Arc<crate::orchestrator::Orchestrator>,
    data_dir: PathBuf,
}

impl DownloadManager {
    pub fn new(
        app: crate::host::App,
        db: Arc<crate::db::Db>,
        orchestrator: Arc<crate::orchestrator::Orchestrator>,
        data_dir: PathBuf,
    ) -> Self {
        let concurrency = db
            .get_setting("download_concurrency")
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(DEFAULT_MAX_CONCURRENT_DOWNLOADS)
            .clamp(1, 5);
        let mgr = Self {
            tasks: Arc::new(Mutex::new(Vec::new())),
            cancelled: Arc::new(Mutex::new(HashSet::new())),
            semaphore: Arc::new(tokio::sync::Semaphore::new(concurrency)),
            current_concurrency: std::sync::atomic::AtomicUsize::new(concurrency),
            pending_reductions: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            tunnel_cap: std::sync::atomic::AtomicBool::new(false),
            paused: std::sync::atomic::AtomicBool::new(false),
            app,
            db,
            orchestrator,
            data_dir,
        };
        let history = mgr.load_history();
        if let Ok(mut tasks) = mgr.tasks.lock() {
            *tasks = history;
        }
        mgr
    }

    fn load_history(&self) -> Vec<DownloadTask> {
        let Ok(tracks) = self.db.get_all_downloaded_tracks() else { return Vec::new() };
        let mut list = Vec::new();
        for t in tracks {
            if Path::new(&t.file_path).exists() {
                list.push(DownloadTask {
                    id: format!("{}_db", t.video_id),
                    video_id: t.video_id,
                    title: t.title,
                    artist: t.artist,
                    album: t.album,
                    thumbnail: t.thumbnail,
                    progress: 100.0,
                    bytes_downloaded: 0,
                    total_bytes: 0,
                    status: DownloadStatus::Completed,
                    error: None,
                    file_path: Some(t.file_path),
                    subfolder: None,
                    attempt: 0,
                    max_attempts: MAX_NO_PROGRESS_ATTEMPTS,
                });
            } else {
                let _ = self.db.delete_download(&t.video_id);
            }
        }
        list
    }

    fn save_history(&self) {
        // SQLite is the single source of truth for completed downloads.
    }

    /// Default or configured download directory.
    pub fn download_dir(&self) -> PathBuf {
        if let Some(custom) = self.db.get_setting("download_dir") {
            let p = PathBuf::from(custom.trim());
            if !p.as_os_str().is_empty() {
                return p;
            }
        }
        self.data_dir.join("Downloads")
    }

    fn covers_dir(&self) -> PathBuf {
        self.app
            .try_state()
            .map(|s| s.covers_dir())
            .unwrap_or_else(|| self.data_dir.join("covers"))
    }

    pub fn set_download_dir(&self, dir: &str) {
        let dir = dir.trim();
        self.db.set_setting("download_dir", dir);
        if !dir.is_empty() {
            let path = Path::new(dir);
            self.app.allow_dir(path);
            if let Ok(real) = path.canonicalize() {
                self.app.allow_dir(&real);
            }
        }
    }

    pub fn get_tasks(&self) -> Vec<DownloadTask> {
        let Ok(tasks) = self.tasks.lock() else { return Vec::new() };
        tasks.clone()
    }

    pub fn cancel(&self, id: &str) {
        if let Ok(mut set) = self.cancelled.lock() {
            set.insert(id.to_string());
        }
        let mut cancelled_task = None;
        if let Ok(mut tasks) = self.tasks.lock() {
            if let Some(pos) = tasks.iter().position(|t| t.id == id) {
                let mut t = tasks.remove(pos);
                t.status = DownloadStatus::Cancelled;
                cancelled_task = Some(t);
            }
        }
        if let Some(t) = cancelled_task {
            let _ = self.app.emit("download-progress", t);
        }
        self.save_history();
    }

    pub fn cancel_all(&self) {
        let to_cancel: Vec<String> = {
            let Ok(tasks) = self.tasks.lock() else { return };
            tasks
                .iter()
                .filter(|t| {
                    t.status == DownloadStatus::Queued
                        || t.status == DownloadStatus::Downloading
                        || t.status == DownloadStatus::Tagging
                        || t.status == DownloadStatus::Paused
                })
                .map(|t| t.id.clone())
                .collect()
        };
        for id in to_cancel {
            self.cancel(&id);
        }
    }

    /// Global Pause all: active transfers stop at their next check, keep their `.part` and wait
    /// until [`Self::resume_downloads`]. Queued tasks are marked paused too so the panel shows one
    /// state; nothing is lost and the retry budget is untouched.
    pub fn pause_downloads(&self) {
        use std::sync::atomic::Ordering;
        if self.paused.swap(true, Ordering::SeqCst) {
            return;
        }
        let mut updated = Vec::new();
        if let Ok(mut tasks) = self.tasks.lock() {
            for t in tasks.iter_mut() {
                if t.status == DownloadStatus::Queued || t.status == DownloadStatus::Downloading {
                    t.status = DownloadStatus::Paused;
                    t.attempt = 0;
                    t.error = None;
                    updated.push(t.clone());
                }
            }
        }
        for t in updated {
            let _ = self.app.emit("download-progress", t);
        }
    }

    /// Resume everything paused: tasks go back to Queued and their loops wake on the flag, then
    /// resume each `.part` from the offset it had reached.
    pub fn resume_downloads(&self) {
        use std::sync::atomic::Ordering;
        if !self.paused.swap(false, Ordering::SeqCst) {
            return;
        }
        let mut updated = Vec::new();
        if let Ok(mut tasks) = self.tasks.lock() {
            for t in tasks.iter_mut() {
                if t.status == DownloadStatus::Paused {
                    t.status = DownloadStatus::Queued;
                    t.attempt = 0;
                    t.error = None;
                    updated.push(t.clone());
                }
            }
        }
        for t in updated {
            let _ = self.app.emit("download-progress", t);
        }
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Block while the user has paused downloads (or until the task is cancelled). Polling is
    /// cheap here: only the handful of in-flight task loops sit in this wait.
    async fn wait_while_paused(&self, task_id: &str) {
        while self.is_paused() && !self.is_cancelled(task_id) {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    pub fn find_existing_file(
        &self,
        title: &str,
        artist: &str,
        video_id: &str,
        subfolder: Option<&str>,
    ) -> Option<PathBuf> {
        let base_name = sanitize_filename(title);
        // Collision-disambiguated files are named "Title - Artist.ext" - try both stems.
        let artist_stem = sanitize_filename(artist);
        let stems: Vec<String> = if artist_stem.is_empty() || artist_stem == base_name {
            vec![base_name]
        } else {
            vec![base_name.clone(), format!("{base_name} - {artist_stem}")]
        };
        let exts = ["m4a", "opus"];
        let mut dirs_to_check = Vec::new();

        if let Some(sub) = subfolder {
            if !sub.trim().is_empty() {
                dirs_to_check.push(self.download_dir().join(sanitize_filename(sub)));
            }
        }
        dirs_to_check.push(self.download_dir());

        // Also check any direct subdirectories of download_dir (e.g. playlist folders)
        if let Ok(entries) = std::fs::read_dir(self.download_dir()) {
            for entry in entries.flatten() {
                if let Ok(ft) = entry.file_type() {
                    if ft.is_dir() {
                        dirs_to_check.push(entry.path());
                    }
                }
            }
        }

        for dir in dirs_to_check {
            for stem in &stems {
                for ext in &exts {
                    // The naming standard is "Title.ext" - no id suffix. The comment tag carrying the
                    // video id is the strong match, but files written before the comment landed carry
                    // none: an exact-title file with an empty comment is accepted too (a different
                    // track sharing this exact title would collide only by coincidence).
                    let legacy_candidate = dir.join(format!("{stem}.{ext}"));
                    if legacy_candidate.exists() {
                        if let Ok(meta) = std::fs::metadata(&legacy_candidate) {
                            if meta.len() > 100_000 {
                                use lofty::file::TaggedFileExt;
                                use lofty::tag::Accessor;
                                if let Ok(tagged) = lofty::probe::Probe::open(&legacy_candidate)
                                    .and_then(|p| p.read())
                                {
                                    if let Some(tag) =
                                        tagged.primary_tag().or_else(|| tagged.first_tag())
                                    {
                                        match tag.comment().as_deref() {
                                            Some(c) if c == video_id => {
                                                return Some(legacy_candidate)
                                            }
                                            None | Some("") => return Some(legacy_candidate),
                                            _ => {}
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        None
    }

    /// Walk the download directory and repopulate `downloaded_tracks` from the files found on
    /// disk. Every file this app has ever written carries its video id in the comment tag (with
    /// the `[id]` filename suffix as a fallback), which makes a reinstall recoverable: the scan
    /// re-registers every file into the empty database, so nothing is downloaded twice. Titles
    /// and artists come from the files' own tags. Returns how many files were (re)registered.
    pub async fn rescan_imported_files(&self) -> usize {
        let dir = self.download_dir();
        let recovered =
            tokio::task::spawn_blocking(move || scan_download_dir(&dir)).await.unwrap_or_default();

        let mut registered = 0usize;
        for track in &recovered {
            if self.db.record_download(track).is_ok() {
                registered += 1;
            }
        }
        if registered > 0 {
            tracing::info!(registered, "recovered downloaded files from disk into the database");
            // The UI read the (empty) ids before the scan ran; let it re-fetch.
            let _ = self.app.emit("downloaded-updated", registered);
        }
        registered
    }

    pub fn is_downloaded(&self, video_id: &str) -> bool {
        if let Ok(Some(track)) = self.db.get_downloaded_track(video_id) {
            if Path::new(&track.file_path).exists() {
                return true;
            }
        }
        false
    }

    pub fn is_queued_or_downloaded(&self, video_id: &str) -> bool {
        if let Ok(tasks) = self.tasks.lock() {
            if tasks.iter().any(|t| {
                t.video_id == video_id
                    && (t.status == DownloadStatus::Queued
                        || t.status == DownloadStatus::Downloading
                        || t.status == DownloadStatus::Tagging
                        || t.status == DownloadStatus::Paused)
            }) {
                return true;
            }
        }
        self.is_downloaded(video_id)
    }

    /// The task id of this song's failed attempt, if one is showing.
    pub fn failed_task_id(&self, video_id: &str) -> Option<String> {
        self.tasks
            .lock()
            .ok()?
            .iter()
            .find(|t| t.video_id == video_id && t.status == DownloadStatus::Failed)
            .map(|t| t.id.clone())
    }

    pub fn get_downloaded_path(&self, video_id: &str) -> Option<String> {
        if let Ok(Some(track)) = self.db.get_downloaded_track(video_id) {
            if Path::new(&track.file_path).exists() {
                return Some(track.file_path);
            }
        }
        None
    }

    pub fn get_downloaded_ids(&self) -> Vec<String> {
        if let Ok(tracks) = self.db.get_all_downloaded_tracks() {
            tracks
                .into_iter()
                .filter(|t| Path::new(&t.file_path).exists())
                .map(|t| t.video_id)
                .collect()
        } else {
            Vec::new()
        }
    }

    /// Retrieve the local cover image path for a downloaded track.
    /// If not already cached in `covers_dir`, attempts to extract the embedded cover
    /// artwork from the downloaded audio file using `lofty`, caches it, and returns the path.
    pub fn get_offline_cover(&self, video_id: &str) -> Option<String> {
        let covers_dir = self.covers_dir();
        for ext in ["jpg", "jpeg", "png"] {
            let cached = covers_dir.join(format!("dl-{video_id}.{ext}"));
            if cached.is_file() {
                return Some(cached.to_string_lossy().to_string());
            }
        }

        // If not found in cache, check if we have the downloaded file on disk
        let file_path = self.get_downloaded_path(video_id)?;
        let path = Path::new(&file_path);
        if !path.is_file() {
            return None;
        }

        use lofty::file::TaggedFileExt;
        let tagged = lofty::probe::Probe::open(path).ok()?.read().ok()?;
        let tag = tagged.primary_tag().or_else(|| tagged.first_tag())?;
        let pic = tag.pictures().first()?;
        let ext = match pic.mime_type() {
            Some(lofty::picture::MimeType::Png) => "png",
            _ => "jpg",
        };
        let out = covers_dir.join(format!("dl-{video_id}.{ext}"));
        let _ = std::fs::create_dir_all(&covers_dir);
        std::fs::write(&out, pic.data()).ok()?;
        let out_str = out.to_string_lossy().to_string();

        // Update database record if present
        if let Ok(Some(mut track)) = self.db.get_downloaded_track(video_id) {
            track.thumbnail = Some(out_str.clone());
            let _ = self.db.record_download(&track);
        }

        Some(out_str)
    }

    pub fn clear_completed(&self) {
        if let Ok(mut tasks) = self.tasks.lock() {
            tasks.retain(|t| {
                t.status != DownloadStatus::Completed
                    && t.status != DownloadStatus::Failed
                    && t.status != DownloadStatus::Cancelled
            });
        }
    }

    /// Return the current concurrency limit (read from DB, default 3, max 5).
    pub fn get_concurrency(&self) -> usize {
        self.db
            .get_setting("download_concurrency")
            .and_then(|v| v.parse().ok())
            .unwrap_or(DEFAULT_MAX_CONCURRENT_DOWNLOADS)
            .clamp(1, 5)
    }

    /// Persist a new concurrency limit to the DB and update the active semaphore.
    pub fn set_concurrency(&self, n: usize) {
        use std::sync::atomic::Ordering;
        // Persist the user's choice (base), and apply the tunnel-capped value to the semaphore
        // only - the cap is transient, and the slider must survive it untouched.
        let base = n.clamp(1, 5);
        let n = self.effective_concurrency(base);
        let old = self.current_concurrency.swap(n, Ordering::SeqCst);
        self.db.set_setting("download_concurrency", &base.to_string());
        if n > old {
            let diff = n - old;
            // Offset against any pending reductions before adding fresh permits
            let to_add = self
                .pending_reductions
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |cur| {
                    if cur >= diff {
                        Some(cur - diff)
                    } else {
                        Some(0)
                    }
                })
                .map(|old_p| if diff > old_p { diff - old_p } else { 0 })
                .unwrap_or(diff);
            if to_add > 0 {
                self.semaphore.add_permits(to_add);
            }
        } else if old > n {
            let to_reduce = old - n;
            // Try to immediately reclaim available permits; track what we couldn't get as
            // pending reductions that will be consumed the next time a task acquires the semaphore.
            let actually_removed = self.semaphore.forget_permits(to_reduce);
            let still_needed = to_reduce.saturating_sub(actually_removed);
            if still_needed > 0 {
                self.pending_reductions.fetch_add(still_needed, Ordering::SeqCst);
            }
        }
    }

    /// The concurrency limit actually in force: the tunnel cap halves it while the tunnel is up.
    fn effective_concurrency(&self, base: usize) -> usize {
        use std::sync::atomic::Ordering;
        let base = base.clamp(1, 5);
        if self.tunnel_cap.load(Ordering::SeqCst) {
            base.min(TUNNEL_CONCURRENCY_CAP)
        } else {
            base
        }
    }

    /// Apply the tunnel's concurrency cap (or lift it). Re-applying the stored base keeps the
    /// slider honest: the user's choice resumes untouched when the tunnel goes away.
    pub fn apply_tunnel_cap(&self, on: bool) {
        use std::sync::atomic::Ordering;
        let base = self
            .db
            .get_setting("download_concurrency")
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(DEFAULT_MAX_CONCURRENT_DOWNLOADS)
            .clamp(1, 5);
        self.tunnel_cap.store(on, Ordering::SeqCst);
        self.set_concurrency(base);
    }

    /// Re-enqueue one failed task with everything it remembers (including its subfolder).
    pub fn retry_failed(self: &Arc<Self>, task_id: &str) -> Result<(), String> {
        let task = {
            let mut guard = self.tasks.lock().map_err(|_| "task list locked".to_string())?;
            match guard.iter().position(|t| t.id == task_id && t.status == DownloadStatus::Failed) {
                Some(idx) => guard.remove(idx),
                None => return Err("task not found or not failed".to_string()),
            }
        };
        self.queue_song(
            task.video_id,
            task.title,
            task.artist,
            task.album,
            task.thumbnail,
            false,
            task.subfolder,
        );
        Ok(())
    }

    /// Re-enqueue every failed task. Returns how many were queued again.
    pub fn retry_all_failed(self: &Arc<Self>) -> usize {
        let ids: Vec<String> = match self.tasks.lock() {
            Ok(guard) => guard
                .iter()
                .filter(|t| t.status == DownloadStatus::Failed)
                .map(|t| t.id.clone())
                .collect(),
            Err(_) => return 0,
        };
        let mut queued = 0usize;
        for id in &ids {
            if self.retry_failed(id).is_ok() {
                queued += 1;
            }
        }
        queued
    }

    /// Delete a downloaded track: file off the disk, row off the database, card off the panel.
    /// The green check becomes a plain download button again.
    pub fn delete_downloaded(&self, video_id: &str) -> Result<(), String> {
        let track = self
            .db
            .get_downloaded_track(video_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "this track is not registered as downloaded".to_string())?;
        if let Err(e) = std::fs::remove_file(&track.file_path) {
            if e.kind() != std::io::ErrorKind::NotFound {
                return Err(format!("could not delete the file: {e}"));
            }
        }
        self.db
            .delete_download(video_id)
            .map_err(|e| format!("could not update the database: {e}"))?;
        if let Ok(mut guard) = self.tasks.lock() {
            guard.retain(|t| t.video_id != video_id);
        }
        let _ = self.app.emit("downloaded-updated", 0);
        Ok(())
    }

    /// Drop a failed task from the list (the ✕ on its card). Re-enqueuable later via retry.
    pub fn dismiss_failed(&self, task_id: &str) -> Result<(), String> {
        let mut guard = self.tasks.lock().map_err(|_| "task list locked".to_string())?;
        match guard.iter().position(|t| t.id == task_id && t.status == DownloadStatus::Failed) {
            Some(idx) => {
                guard.remove(idx);
                Ok(())
            }
            None => Err("task not found or not failed".to_string()),
        }
    }

    /// Cancel all active downloads, remove every downloaded file from disk, and clear history.
    /// Returns the number of files deleted.
    pub async fn delete_all_downloads(&self) -> usize {
        // 1. Cancel in-flight tasks
        self.cancel_all();

        // 2. Collect file paths from SQLite and completed tasks
        let mut file_paths: HashSet<String> = HashSet::new();
        if let Ok(tracks) = self.db.get_all_downloaded_tracks() {
            for t in tracks {
                file_paths.insert(t.file_path);
            }
        }
        if let Ok(tasks) = self.tasks.lock() {
            for t in tasks.iter() {
                if let Some(fp) = &t.file_path {
                    file_paths.insert(fp.clone());
                }
            }
        }

        // 3. Delete each file
        let mut deleted = 0usize;
        for path in &file_paths {
            if tokio::fs::remove_file(path).await.is_ok() {
                deleted += 1;
            }
        }

        // 4. Also clean up any stray .part files in the download directory and subfolders
        let dl_dir = self.download_dir();
        let mut dirs = vec![dl_dir.clone()];
        if let Ok(entries) = std::fs::read_dir(&dl_dir) {
            for entry in entries.flatten() {
                if let Ok(ft) = entry.file_type() {
                    if ft.is_dir() {
                        dirs.push(entry.path());
                    }
                }
            }
        }
        for dir in dirs {
            if let Ok(mut entries) = tokio::fs::read_dir(&dir).await {
                while let Ok(Some(entry)) = entries.next_entry().await {
                    let p = entry.path();
                    let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                    if name.ends_with("].m4a.part") || name.ends_with("].opus.part") {
                        let _ = tokio::fs::remove_file(&p).await;
                    }
                }
            }
        }

        // 5. Clear all tasks and SQLite records
        let _ = self.db.clear_all_downloads();
        if let Ok(mut tasks) = self.tasks.lock() {
            tasks.clear();
        }

        // 6. Clean up dl-* cached covers from covers_dir
        let covers_dir = self.covers_dir();
        if let Ok(entries) = std::fs::read_dir(&covers_dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if name.starts_with("dl-") {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }

        deleted
    }

    /// Queue a single song for download.
    pub fn queue_song(
        self: &Arc<Self>,
        video_id: String,
        title: String,
        artist: String,
        album: Option<String>,
        thumbnail: Option<String>,
        is_upload: bool,
        subfolder: Option<String>,
    ) -> String {
        // 1. Check if already recorded in SQLite
        if let Ok(Some(existing)) = self.db.get_downloaded_track(&video_id) {
            if Path::new(&existing.file_path).exists() {
                let task = DownloadTask {
                    id: format!("{}_db", video_id),
                    video_id: video_id.clone(),
                    title: existing.title,
                    artist: existing.artist,
                    album: existing.album,
                    thumbnail: existing.thumbnail,
                    progress: 100.0,
                    bytes_downloaded: 0,
                    total_bytes: 0,
                    status: DownloadStatus::Completed,
                    error: None,
                    file_path: Some(existing.file_path),
                    subfolder: subfolder.clone(),
                    attempt: 0,
                    max_attempts: MAX_NO_PROGRESS_ATTEMPTS,
                };
                let _ = self.app.emit("download-progress", task.clone());
                return task.id;
            }
        }

        // 2. Check if file already exists on disk (e.g. from existing library or prior session)
        if let Some(existing_file) =
            self.find_existing_file(&title, &artist, &video_id, subfolder.as_deref())
        {
            let file_str = existing_file.to_string_lossy().to_string();
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs() as i64;
            let record = crate::db::DownloadedTrack {
                video_id: video_id.clone(),
                title: title.clone(),
                artist: artist.clone(),
                album: album.clone(),
                thumbnail: thumbnail.clone(),
                file_path: file_str.clone(),
                downloaded_at: now,
            };
            let _ = self.db.record_download(&record);

            let task = DownloadTask {
                id: format!("{}_found", video_id),
                video_id: video_id.clone(),
                title,
                artist,
                album,
                thumbnail,
                progress: 100.0,
                bytes_downloaded: 0,
                total_bytes: 0,
                status: DownloadStatus::Completed,
                error: None,
                file_path: Some(file_str),
                subfolder: subfolder.clone(),
                attempt: 0,
                max_attempts: MAX_NO_PROGRESS_ATTEMPTS,
            };
            let _ = self.app.emit("download-progress", task.clone());
            return task.id;
        }

        let id = format!("{}_{}", video_id, rand::random::<u32>());
        let task = DownloadTask {
            id: id.clone(),
            video_id: video_id.clone(),
            title: title.clone(),
            artist: artist.clone(),
            album: album.clone(),
            thumbnail: thumbnail.clone(),
            progress: 0.0,
            bytes_downloaded: 0,
            total_bytes: 0,
            status: if self.is_paused() { DownloadStatus::Paused } else { DownloadStatus::Queued },
            error: None,
            file_path: None,
            subfolder: subfolder.clone(),
            attempt: 0,
            max_attempts: MAX_NO_PROGRESS_ATTEMPTS,
        };

        if let Ok(mut tasks) = self.tasks.lock() {
            // 3. Check and insert under one lock so concurrent callers cannot both queue
            if let Some(existing) = tasks.iter().find(|t| {
                t.video_id == video_id
                    && (t.status == DownloadStatus::Queued
                        || t.status == DownloadStatus::Downloading
                        || t.status == DownloadStatus::Tagging
                        || t.status == DownloadStatus::Paused)
            }) {
                return existing.id.clone();
            }
            tasks.push(task.clone());
        }
        let _ = self.app.emit("download-progress", task);

        let mgr = Arc::clone(self);
        let task_id = id.clone();
        crate::rt::spawn(async move {
            mgr.run_download_with_retries(
                task_id, video_id, title, artist, album, thumbnail, is_upload, subfolder,
            )
            .await;
        });

        id
    }

    /// Wraps [`run_download`] with automatic retries. Through the tunnel, network failures are
    /// the norm rather than the exception - the WireGuard session dies under load and the
    /// watchdog rebuilds it shortly after - so a failure is a reason to try again, not to give
    /// up. Each retry re-resolves the stream (signed URLs expire) and resumes from the `.part`
    /// offset the failed attempt reached. The card shows Queued with its attempt count while
    /// backing off, and becomes Failed only after [`MAX_NO_PROGRESS_ATTEMPTS`] attempts in a
    /// row that moved no bytes, or immediately on a fatal error.
    async fn run_download_with_retries(
        &self,
        task_id: String,
        video_id: String,
        title: String,
        artist: String,
        album: Option<String>,
        thumbnail: Option<String>,
        is_upload: bool,
        subfolder: Option<String>,
    ) {
        let mut failures_without_progress: u32 = 0;
        loop {
            // Paused before starting (or woken from a paused transfer): wait until resumed.
            self.wait_while_paused(&task_id).await;
            if self.is_cancelled(&task_id) {
                return;
            }
            let bytes_before = self.task_bytes_downloaded(&task_id);
            match self
                .run_download(
                    task_id.clone(),
                    video_id.clone(),
                    title.clone(),
                    artist.clone(),
                    album.clone(),
                    thumbnail.clone(),
                    is_upload,
                    subfolder.clone(),
                )
                .await
            {
                Ok(RunEnd::Done) => return,
                Ok(RunEnd::Paused) => {
                    // The transfer stopped mid-way when Pause all was pressed: keep the .part,
                    // mark the card Paused, and loop back to wait for resume. No retry consumed.
                    self.update_task(&task_id, |t| {
                        t.status = DownloadStatus::Paused;
                        t.attempt = 0;
                        t.error = None;
                    });
                    continue;
                }
                Err(DlError::Fatal(m)) => {
                    self.fail_task(&task_id, m);
                    return;
                }
                Err(DlError::Retryable(m)) => {
                    if self.is_cancelled(&task_id) {
                        return;
                    }
                    if self.task_bytes_downloaded(&task_id) > bytes_before {
                        failures_without_progress = 0;
                    } else {
                        failures_without_progress += 1;
                    }
                    if failures_without_progress >= MAX_NO_PROGRESS_ATTEMPTS {
                        self.fail_task(&task_id, m);
                        return;
                    }
                    let attempt = failures_without_progress + 1;
                    let wait = retry_backoff(attempt);
                    self.update_task(&task_id, |t| {
                        t.status = DownloadStatus::Queued;
                        // Keep the reason visible while backing off: the panel shows it under the
                        // "Retrying (n/max)" line, so a geo/tunnel refusal is named right away.
                        t.error = Some(m.clone());
                        t.attempt = attempt;
                        t.max_attempts = MAX_NO_PROGRESS_ATTEMPTS;
                    });
                    tracing::warn!(
                        attempt,
                        error = %m,
                        "retrying download after backoff, resuming from .part offset"
                    );
                    tokio::time::sleep(wait).await;
                    if self.is_cancelled(&task_id) {
                        return;
                    }
                }
            }
        }
    }

    fn task_bytes_downloaded(&self, task_id: &str) -> u64 {
        match self.tasks.lock() {
            Ok(tasks) => {
                tasks.iter().find(|t| t.id == task_id).map(|t| t.bytes_downloaded).unwrap_or(0)
            }
            Err(_) => 0,
        }
    }

    async fn run_download(
        &self,
        task_id: String,
        video_id: String,
        title: String,
        artist: String,
        album: Option<String>,
        thumbnail: Option<String>,
        is_upload: bool,
        subfolder: Option<String>,
    ) -> Result<RunEnd, DlError> {
        use std::sync::atomic::Ordering;
        let _permit = loop {
            if self.is_cancelled(&task_id) {
                return Ok(RunEnd::Done);
            }
            let p = match self.semaphore.acquire().await {
                Ok(p) => p,
                Err(_) => return Ok(RunEnd::Done),
            };
            // Honor pending concurrency reductions: if the limit was lowered while permits were
            // in-flight, consume this slot to reduce semaphore capacity, then re-wait for a valid slot.
            if self.pending_reductions.load(Ordering::SeqCst) > 0 {
                if self
                    .pending_reductions
                    .try_update(Ordering::SeqCst, Ordering::SeqCst, |v| {
                        if v > 0 {
                            Some(v - 1)
                        } else {
                            None
                        }
                    })
                    .is_ok()
                {
                    p.forget();
                    continue;
                }
            }
            break p;
        };

        if self.is_cancelled(&task_id) {
            return Ok(RunEnd::Done);
        }
        if self.is_paused() {
            // Pause all landed while queued: stop before touching the network, keeping the slot
            // for nobody; the caller waits for resume.
            return Ok(RunEnd::Paused);
        }

        // Before starting any network download, check if file already exists on disk
        if let Some(existing_file) =
            self.find_existing_file(&title, &artist, &video_id, subfolder.as_deref())
        {
            let file_str = existing_file.to_string_lossy().to_string();
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs() as i64;
            let record = crate::db::DownloadedTrack {
                video_id: video_id.clone(),
                title: title.clone(),
                artist: artist.clone(),
                album: album.clone(),
                thumbnail: thumbnail.clone(),
                file_path: file_str.clone(),
                downloaded_at: now,
            };
            let _ = self.db.record_download(&record);

            self.update_task(&task_id, |t| {
                t.status = DownloadStatus::Completed;
                t.progress = 100.0;
                t.file_path = Some(file_str);
            });
            return Ok(RunEnd::Done);
        }

        self.update_task(&task_id, |t| {
            t.status = DownloadStatus::Downloading;
            t.attempt = 0;
            t.error = None;
        });

        let target_dir = match subfolder {
            Some(sub) if !sub.trim().is_empty() => {
                self.download_dir().join(sanitize_filename(&sub))
            }
            _ => self.download_dir(),
        };

        if let Err(e) = tokio::fs::create_dir_all(&target_dir).await {
            return Err(DlError::fatal(format!("Cannot create folder: {e}")));
        }

        // 1. Resolve stream via orchestrator with respect to disabled stream clients
        let app_state = self.app.try_state();
        let disabled_clients =
            app_state.as_ref().map(|s| s.disabled_clients()).unwrap_or_default();
        let playback_data =
            match self.orchestrator.resolve_download(&video_id, is_upload, &disabled_clients).await
            {
                Ok(data) => data,
                Err(e) => {
                    return Err(DlError::retryable(format!("Failed to resolve stream: {e:?}")));
                }
            };

        // 2. Determine file extension: Opus vs M4A with video_id suffix to prevent collisions
        let ext = if is_m4a_itag(playback_data.itag) { "m4a" } else { "opus" };
        let base_name = sanitize_filename(&title);
        // The naming standard is "Title.ext". Two different videos may share a title ("Hello"),
        // and the second one must not overwrite the first's file: when the plain name is taken by
        // another video, ours goes to "Title - Artist.ext" - and if even that is taken, the id
        // suffix is the last resort. The scanner and the existing-file match read them all back.
        let artist_stem = sanitize_filename(&artist);
        let stems = [
            base_name.clone(),
            if artist_stem.is_empty() || artist_stem == base_name {
                String::new()
            } else {
                format!("{base_name} - {artist_stem}")
            },
            format!("{base_name} [{video_id}]"),
        ];
        let mut final_path = target_dir.join(format!("{}.{}", stems[0], ext));
        for stem in stems.iter().skip(1).filter(|s| !s.is_empty()) {
            let candidate = target_dir.join(format!("{stem}.{ext}"));
            if candidate.exists() {
                // An existing file that belongs to this very video is fine to overwrite.
                let ours = self
                    .db
                    .get_downloaded_track(&video_id)
                    .ok()
                    .flatten()
                    .is_some_and(|t| Path::new(&t.file_path) == candidate);
                if ours {
                    final_path = candidate;
                    break;
                }
            } else {
                final_path = candidate;
                break;
            }
        }
        let part_path = PathBuf::from(format!("{}.part", final_path.to_string_lossy()));

        // 3. Download stream chunks using shared HTTP client (respects user proxy), resuming
        //    from any `.part` bytes a previous attempt reached.
        let client = crate::http::client();
        let last_emit = Mutex::new((0u32, std::time::Instant::now()));
        let on_progress = |pos: u64, total: u64| {
            let new_pct = if total > 0 { ((pos as f64 / total as f64) * 100.0) as u32 } else { 0 };
            let mut emit = last_emit.lock().unwrap();
            let now = std::time::Instant::now();
            if new_pct == emit.0 && now.duration_since(emit.1) < Duration::from_millis(250) {
                return;
            }
            *emit = (new_pct, now);
            drop(emit);
            self.update_task(&task_id, |t| {
                t.bytes_downloaded = pos;
                if total > 0 {
                    t.total_bytes = total;
                    t.progress = (pos as f64 / total as f64 * 100.0) as f32;
                }
            });
        };
        let cancelled = || self.is_cancelled(&task_id);
        let paused = || self.is_paused();
        let outcome = download_part_file(
            &client,
            &playback_data.stream_url,
            &playback_data.headers,
            &part_path,
            &format!("{video_id}:{}", playback_data.itag),
            &cancelled,
            &paused,
            &on_progress,
        )
        .await;
        match outcome {
            Ok(PartOutcome::Completed) => {}
            Ok(PartOutcome::Paused) => {
                // Keep the .part and its bytes: resume picks up from where this stopped.
                return Ok(RunEnd::Paused);
            }
            Ok(PartOutcome::Cancelled) => {
                let _ = tokio::fs::remove_file(&part_path).await;
                return Ok(RunEnd::Done);
            }
            Err(e) => return Err(e),
        }

        if self.is_cancelled(&task_id) {
            let _ = tokio::fs::remove_file(&part_path).await;
            return Ok(RunEnd::Done);
        }

        // Rename part to final path
        if let Err(e) = tokio::fs::rename(&part_path, &final_path).await {
            return Err(DlError::fatal(format!("File rename error: {e}")));
        }
        let _ = tokio::fs::remove_file(format!("{}.meta", part_path.to_string_lossy())).await;

        if self.is_cancelled(&task_id) {
            let _ = tokio::fs::remove_file(&final_path).await;
            return Ok(RunEnd::Done);
        }

        // 4. Tagging
        self.update_task(&task_id, |t| {
            t.status = DownloadStatus::Tagging;
            t.progress = 100.0;
        });

        // Download thumbnail bytes if present (request high-res 1200x1200 master, falling back if needed)
        let raw_thumb =
            thumbnail.clone().or_else(|| playback_data.thumbnail.clone()).unwrap_or_default();
        let high_res = high_res_cover_url(&raw_thumb);
        let cover_bytes = if !high_res.is_empty() {
            match client.get(&high_res).timeout(Duration::from_secs(15)).send().await {
                Ok(r) if r.status().is_success() => r.bytes().await.ok().map(|b| b.to_vec()),
                _ => {
                    let fallback_url = force_jpeg_url(&raw_thumb);
                    if !fallback_url.is_empty() && fallback_url != high_res {
                        match client
                            .get(&fallback_url)
                            .timeout(Duration::from_secs(15))
                            .send()
                            .await
                        {
                            Ok(r) if r.status().is_success() => {
                                r.bytes().await.ok().map(|b| b.to_vec())
                            }
                            _ => None,
                        }
                    } else {
                        None
                    }
                }
            }
        } else {
            None
        };

        // Cache the high-res cover image to covers_dir for offline UI and MPRIS playback
        let local_cover_path = if let Some(bytes) = &cover_bytes {
            let covers_dir = self.covers_dir();
            let _ = std::fs::create_dir_all(&covers_dir);
            let cover_file = covers_dir.join(format!("dl-{video_id}.jpg"));
            if std::fs::write(&cover_file, bytes).is_ok() {
                Some(cover_file.to_string_lossy().to_string())
            } else {
                None
            }
        } else {
            None
        };

        // Fetch lyrics for offline playback and embed in tags
        let lreq = crate::lyrics::LyricsRequest {
            video_id: video_id.clone(),
            title: title.clone(),
            artists: artist.clone(),
            album: album.clone(),
            duration: playback_data.duration.as_deref().and_then(crate::lyrics::duration_str_secs),
            searched: false,
        };
        let lrc_text = match app_state.as_ref() {
            Some(st) => match crate::lyrics::get_lyrics(st, lreq, None).await {
                Ok(Some(l)) => {
                    tracing::info!(title = %title, source = %l.source, synced = l.synced, "Fetched lyrics for download");
                    lyrics_to_lrc(&l)
                }
                Ok(None) => {
                    tracing::debug!(title = %title, "No lyrics found for download");
                    None
                }
                Err(e) => {
                    tracing::warn!(title = %title, error = %e, "Failed to fetch lyrics for download");
                    None
                }
            },
            None => None,
        };

        if self.is_cancelled(&task_id) {
            let _ = tokio::fs::remove_file(&final_path).await;
            return Ok(RunEnd::Done);
        }

        let final_path_clone = final_path.clone();
        let title_clone = title.clone();
        let video_id_clone = video_id.clone();
        let artist_clone = artist.clone();
        let album_clone = album.clone();
        let lrc_text_clone = lrc_text.clone();
        let tag_res = crate::rt::spawn_blocking(move || {
            apply_tags(
                &final_path_clone,
                &video_id_clone,
                &title_clone,
                &artist_clone,
                album_clone.as_deref(),
                cover_bytes.as_deref(),
                lrc_text_clone.as_deref(),
            )
        })
        .await;

        match tag_res {
            Ok(Ok(())) => tracing::info!(title = %title, "Tagged audio file successfully"),
            Ok(Err(e)) => tracing::warn!(title = %title, error = %e, "Tagging audio file failed"),
            Err(e) => tracing::warn!(title = %title, error = ?e, "Failed to join tagging task"),
        }

        if self.is_cancelled(&task_id) {
            let _ = tokio::fs::remove_file(&final_path).await;
            return Ok(RunEnd::Done);
        }

        let final_path_str = final_path.to_string_lossy().to_string();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        let record = crate::db::DownloadedTrack {
            video_id: video_id.clone(),
            title: title.clone(),
            artist: artist.clone(),
            album: album.clone(),
            thumbnail: local_cover_path.or_else(|| thumbnail.clone()),
            file_path: final_path_str.clone(),
            downloaded_at: now,
        };
        let _ = self.db.record_download(&record);

        self.update_task(&task_id, |t| {
            t.status = DownloadStatus::Completed;
            t.progress = 100.0;
            t.file_path = Some(final_path_str);
        });
        Ok(RunEnd::Done)
    }

    fn is_cancelled(&self, task_id: &str) -> bool {
        if let Ok(set) = self.cancelled.lock() {
            set.contains(task_id)
        } else {
            false
        }
    }

    fn update_task<F>(&self, task_id: &str, f: F)
    where
        F: FnOnce(&mut DownloadTask),
    {
        let mut task_opt = None;
        if let Ok(mut tasks) = self.tasks.lock() {
            if let Some(t) = tasks.iter_mut().find(|t| t.id == task_id) {
                f(t);
                task_opt = Some(t.clone());
            }
        }
        if let Some(t) = task_opt {
            let _ = self.app.emit("download-progress", t);
        }
    }

    fn fail_task(&self, task_id: &str, error: String) {
        tracing::error!(task_id, %error, "Download failed");
        self.update_task(task_id, |t| {
            t.status = DownloadStatus::Failed;
            t.error = Some(error);
        });
    }
}

/// Stream `stream_url` into `part_path` in bounded ranged chunks, resuming from whatever bytes
/// are already there. A `.part.meta` sidecar holds `resume_key` (video id + itag): a re-resolve
/// that lands on a different rendition restarts from 0 instead of splicing two files together.
///
/// Transient chunk failures (reset, stall) retry the same range from the current offset with a
/// growing pause. HTTP status failures are returned classified ([`classify_http`]) WITHOUT
/// deleting the `.part`, so the caller's next attempt re-resolves the (expired) URL and resumes
/// where this one stopped. `Ok(None)` means the caller cancelled.
async fn download_part_file(
    client: &reqwest::Client,
    stream_url: &str,
    headers: &std::collections::HashMap<String, String>,
    part_path: &Path,
    resume_key: &str,
    is_cancelled: &(dyn Fn() -> bool + Send + Sync),
    is_paused: &(dyn Fn() -> bool + Send + Sync),
    on_progress: &(dyn Fn(u64, u64) + Send + Sync),
) -> Result<PartOutcome, DlError> {
    use tokio::io::AsyncWriteExt as _;

    let meta_path = PathBuf::from(format!("{}.meta", part_path.to_string_lossy()));
    // read+write+append, not append alone: on Windows an append-only handle gets
    // FILE_APPEND_DATA without GENERIC_WRITE and refuses set_len (Access denied) when a chunk
    // retry needs to truncate. Write access makes the truncate legal there; elsewhere it is
    // the usual O_RDWR|O_APPEND.
    let mut file = tokio::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .append(true)
        .open(part_path)
        .await
        .map_err(|e| DlError::fatal(format!("Cannot create file: {e}")))?;
    let mut pos: u64 = file
        .metadata()
        .await
        .map_err(|e| DlError::fatal(format!("Cannot stat partial file: {e}")))?
        .len();
    let meta_ok = tokio::fs::read_to_string(&meta_path)
        .await
        .map(|s| s.trim() == resume_key)
        .unwrap_or(false);
    if pos > 0 && !meta_ok {
        file.set_len(0).await.map_err(|e| DlError::fatal(format!("File truncate error: {e}")))?;
        pos = 0;
    }
    if pos == 0 {
        let _ = tokio::fs::write(&meta_path, resume_key).await;
    }
    on_progress(pos, 0);

    let mut total_bytes: u64 = 0;

    loop {
        if is_cancelled() {
            return Ok(PartOutcome::Cancelled);
        }
        if total_bytes > 0 && pos >= total_bytes {
            break;
        }
        if is_paused() {
            let _ = file.flush().await;
            return Ok(PartOutcome::Paused);
        }

        let last = if total_bytes > 0 {
            (pos + CHUNK_SIZE - 1).min(total_bytes - 1)
        } else {
            pos + CHUNK_SIZE - 1
        };

        // One chunk = one ranged request streamed into the part file. Transient failures
        // (tunnel blip, packet loss through the WireGuard stack) retry the SAME range with a
        // growing pause, keeping the bytes already written: the retry resumes at `pos`, it
        // does not restart the chunk, let alone the file.
        let mut chunk_retries: u32 = 0;
        let chunk_bytes: u64 = loop {
            if is_cancelled() {
                return Ok(PartOutcome::Cancelled);
            }
            if is_paused() {
                let _ = file.flush().await;
                return Ok(PartOutcome::Paused);
            }
            if chunk_retries > 0 {
                let wait = Duration::from_secs(5 * u64::from(chunk_retries));
                tracing::warn!(
                    pos,
                    attempt = chunk_retries,
                    "chunk failed, retrying after backoff"
                );
                tokio::time::sleep(wait).await;
                if is_cancelled() {
                    return Ok(PartOutcome::Cancelled);
                }
                if is_paused() {
                    let _ = file.flush().await;
                    return Ok(PartOutcome::Paused);
                }
                // Truncate back to `pos` only when the file is longer (bytes of the failed
                // attempt past what `pos` counted must not leak into the stream). When the
                // lengths already match - the common drop case, every written byte counted -
                // skip it: a needless truncate is one more syscall to refuse on Windows.
                let cur_len = file.metadata().await.map(|m| m.len()).unwrap_or(pos);
                if cur_len != pos {
                    file.set_len(pos)
                        .await
                        .map_err(|e| DlError::fatal(format!("File truncate error: {e}")))?;
                    use tokio::io::AsyncSeekExt as _;
                    file.seek(std::io::SeekFrom::Start(pos))
                        .await
                        .map_err(|e| DlError::fatal(format!("File seek error: {e}")))?;
                }
            }

            let mut req = client
                .get(stream_url)
                .header(reqwest::header::RANGE, format!("bytes={pos}-{last}"))
                .timeout(Duration::from_secs(30));

            for (k, v) in headers {
                if let (Ok(hk), Ok(hv)) = (
                    reqwest::header::HeaderName::from_bytes(k.as_bytes()),
                    reqwest::header::HeaderValue::from_str(v),
                ) {
                    req = req.header(hk, hv);
                }
            }

            let resp = match req.send().await {
                Ok(r)
                    if r.status().is_success()
                        || r.status() == reqwest::StatusCode::PARTIAL_CONTENT =>
                {
                    r
                }
                Ok(r) => {
                    // A paused-and-resumed file may already hold every byte (pause landed right
                    // at the end): the next Range is past EOF and servers answer 416 rather than
                    // an empty 206. If Content-Range says the file ends at or before `pos`, the
                    // part is complete - failing the task on it would be a false failure.
                    if r.status() == reqwest::StatusCode::RANGE_NOT_SATISFIABLE && pos > 0 {
                        let total = r
                            .headers()
                            .get(reqwest::header::CONTENT_RANGE)
                            .and_then(|v| v.to_str().ok())
                            .and_then(|s| s.rsplit('/').next())
                            .and_then(|t| t.trim().parse::<u64>().ok());
                        if total.is_some_and(|t| pos >= t) {
                            return Ok(PartOutcome::Completed);
                        }
                    }
                    return Err(classify_http(r.status()));
                }
                Err(e) => {
                    chunk_retries += 1;
                    if chunk_retries > CHUNK_RETRIES {
                        return Err(DlError::retryable(format!("Download network error: {e}")));
                    }
                    continue;
                }
            };

            // For an offset > 0 the server MUST answer with the requested range. A 200 means it
            // ignored Range and is sending the whole file: restart from 0 and consume THAT
            // response instead of failing (the old code deleted the .part and gave up the
            // attempt). Any other non-206 success is not the range we asked for: retryable.
            let status = resp.status();
            if pos > 0 {
                if status == reqwest::StatusCode::OK {
                    file.set_len(0)
                        .await
                        .map_err(|e| DlError::fatal(format!("File truncate error: {e}")))?;
                    pos = 0;
                    total_bytes = 0;
                    let _ = tokio::fs::write(&meta_path, resume_key).await;
                } else if status != reqwest::StatusCode::PARTIAL_CONTENT {
                    return Err(DlError::retryable(format!(
                        "Server ignored Range request for byte {pos} (status {status})"
                    )));
                }
            }
            if pos > 0 {
                if let Some(cr) =
                    resp.headers().get(reqwest::header::CONTENT_RANGE).and_then(|v| v.to_str().ok())
                {
                    if let Some(range_part) = cr.strip_prefix("bytes ") {
                        if let Some(dash) = range_part.find('-') {
                            if let Ok(start) = range_part[..dash].trim().parse::<u64>() {
                                if start != pos {
                                    return Err(DlError::retryable(format!(
                                        "Content-Range start mismatch: expected {pos}, got {start}"
                                    )));
                                }
                            }
                        }
                    }
                }
            }

            // Extract total bytes from Content-Range
            if total_bytes == 0 {
                if let Some(cr) = resp.headers().get(reqwest::header::CONTENT_RANGE) {
                    if let Ok(s) = cr.to_str() {
                        if let Some(slash) = s.rfind('/') {
                            if let Ok(tot) = s[slash + 1..].trim().parse::<u64>() {
                                total_bytes = tot;
                            }
                        }
                    }
                }
                if total_bytes == 0 {
                    if let Some(cl) = resp.content_length() {
                        total_bytes = cl;
                    }
                }
            }

            let mut stream = resp.bytes_stream();
            let mut streamed: u64 = 0;
            let mut stream_err: Option<String> = None;
            let mut last_byte = std::time::Instant::now();
            loop {
                if is_cancelled() {
                    return Ok(PartOutcome::Cancelled);
                }
                // Pausing mid-stream: stop at the next window (max 250 ms), flush what was
                // written and let resume pick up at `pos`. A file that already holds every
                // byte is finished instead - pausing at the very end must not turn into a
                // resume past EOF (416).
                if is_paused() && !(total_bytes > 0 && pos >= total_bytes) {
                    let _ = file.flush().await;
                    return Ok(PartOutcome::Paused);
                }
                // Stall watchdog: no byte for STALL_TIMEOUT_SECS means the tunnel blackholed
                // the flow - retry the chunk from the current offset instead of hanging. The
                // wait is sliced so Pause all is noticed within a quarter second.
                if last_byte.elapsed() >= Duration::from_secs(STALL_TIMEOUT_SECS) {
                    stream_err = Some(format!(
                        "Stream read error: timed out after {STALL_TIMEOUT_SECS}s without data"
                    ));
                    break;
                }
                let slice = Duration::from_secs(STALL_TIMEOUT_SECS)
                    .saturating_sub(last_byte.elapsed())
                    .min(Duration::from_millis(250));
                let item = match tokio::time::timeout(slice, stream.next()).await {
                    Ok(item) => item,
                    Err(_) => continue,
                };
                let Some(item) = item else { break };
                match item {
                    Ok(bytes) => {
                        last_byte = std::time::Instant::now();
                        let len = bytes.len() as u64;
                        if let Err(e) = file.write_all(&bytes).await {
                            return Err(DlError::fatal(format!("File write error: {e}")));
                        }
                        pos += len;
                        streamed += len;
                        on_progress(pos, total_bytes);
                    }
                    Err(e) => {
                        stream_err = Some(format!("Stream read error: {e}"));
                        break;
                    }
                }
            }
            if let Some(err) = stream_err {
                chunk_retries += 1;
                if chunk_retries > CHUNK_RETRIES {
                    return Err(DlError::retryable(err));
                }
                continue;
            }
            break streamed;
        };
        if total_bytes > 0 && pos >= total_bytes {
            break;
        }
        if chunk_bytes == 0 {
            if total_bytes > 0 && pos < total_bytes {
                return Err(DlError::retryable(format!(
                    "Download ended early at {pos} of {total_bytes} bytes"
                )));
            }
            break;
        }
    }

    file.flush().await.map_err(|e| DlError::fatal(format!("File flush error: {e}")))?;
    Ok(PartOutcome::Completed)
}

/// Queue a user-started download for one song, mirroring it to linked devices when the setting
/// is on. Returns the task id (or the video id when it was already queued or downloaded).
pub fn download_song(
    state: &Arc<crate::state::AppState>,
    song: &innertube::models::metadata::SongItem,
    subfolder: Option<String>,
) -> Result<String, String> {
    if crate::local::is_local_song(&song.video_id) {
        return Err("Cannot download a local file".to_string());
    }
    if state.downloads.is_queued_or_downloaded(&song.video_id) {
        return Ok(song.video_id.clone());
    }
    let id = state.downloads.queue_song(
        song.video_id.clone(),
        song.title.clone(),
        song.artists.clone(),
        song.album.clone(),
        song.thumbnail.clone(),
        song.is_upload,
        subfolder,
    );
    state.link.sync_downloads(std::slice::from_ref(song));
    Ok(id)
}

/// Queue every song of a playlist (up to 500 rows; local playlists included) into a subfolder named
/// after `title` or the playlist's own. Returns how many songs the list held.
pub async fn download_playlist(
    state: &Arc<crate::state::AppState>,
    playlist_id: String,
    title: Option<String>,
) -> Result<usize, String> {
    let (items, page_title) = if crate::state::is_local_playlist(&playlist_id) {
        let page = crate::pages::local_playlist_page(state, &playlist_id)?;
        (page.items, page.title)
    } else {
        let client = crate::pages::metadata_client(state)?;
        let mut page = state
            .it
            .playlist(client, &playlist_id, None)
            .await
            .map_err(|e| e.to_string())?;
        let mut items = std::mem::take(&mut page.items);
        while let Some(continuation) = page.continuation.take() {
            if items.len() >= 500 {
                break;
            }
            if let Ok(next) = state.it.playlist_continuation(client, &continuation).await {
                page.continuation = next.continuation;
                items.extend(next.items);
            } else {
                break;
            }
        }
        (items, page.title)
    };
    let subfolder = title.or(page_title);
    let count = items.len();
    let mut mirrored = Vec::new();
    for t in items {
        if !crate::local::is_local_song(&t.video_id)
            && !state.downloads.is_queued_or_downloaded(&t.video_id)
        {
            let keep = t.clone();
            state.downloads.queue_song(
                t.video_id,
                t.title,
                t.artists,
                t.album,
                t.thumbnail,
                t.is_upload,
                subfolder.clone(),
            );
            mirrored.push(keep);
        }
    }
    state.link.sync_downloads(&mirrored);
    Ok(count)
}

/// Queue every song of an album into a subfolder named after `title` or the album's own. Returns
/// how many songs the album held.
pub async fn download_album(
    state: &Arc<crate::state::AppState>,
    album_id: String,
    title: Option<String>,
) -> Result<usize, String> {
    let album = crate::pages::album(state, album_id).await?;
    let subfolder = title.or(album.title);
    let count = album.items.len();
    let mut mirrored = Vec::new();
    for t in album.items {
        if !crate::local::is_local_song(&t.video_id)
            && !state.downloads.is_queued_or_downloaded(&t.video_id)
        {
            let keep = t.clone();
            state.downloads.queue_song(
                t.video_id,
                t.title,
                t.artists,
                t.album,
                t.thumbnail,
                t.is_upload,
                subfolder.clone(),
            );
            mirrored.push(keep);
        }
    }
    state.link.sync_downloads(&mirrored);
    Ok(count)
}

fn is_m4a_itag(itag: i64) -> bool {
    matches!(itag, 140 | 141 | 139 | 256 | 258)
}

pub fn sanitize_filename(name: &str) -> String {
    // Newlines count too: a track titled "Catching\nVillains" produced a file whose name
    // wrapped, and the scanner then saw it as two different names.
    let invalid = ['/', '\\', ':', '*', '?', '"', '<', '>', '|', '\0', '\n', '\r'];
    let s: String = name.chars().map(|c| if invalid.contains(&c) { '_' } else { c }).collect();
    let trimmed = s.trim().trim_matches('.');
    if trimmed.is_empty() {
        "untitled".to_string()
    } else {
        trimmed.to_string()
    }
}

pub fn high_res_cover_url(url: &str) -> String {
    if url.is_empty() {
        return String::new();
    }
    if url.contains("googleusercontent.com") {
        if let Some(idx) = url.find('=') {
            format!("{}=w1200-h1200-l90-rj", &url[..idx])
        } else {
            format!("{url}=w1200-h1200-l90-rj")
        }
    } else if url.contains("ytimg.com/vi/") {
        if let Some(slash) = url.rfind('/') {
            format!("{}/maxresdefault.jpg", &url[..slash])
        } else {
            url.to_string()
        }
    } else {
        url.to_string()
    }
}

pub fn force_jpeg_url(url: &str) -> String {
    if url.is_empty() {
        return String::new();
    }
    if url.contains("lh3.googleusercontent.com") || url.contains("yt3.googleusercontent.com") {
        if url.ends_with("-rj") {
            url.to_string()
        } else if url.contains('=') {
            format!("{url}-rj")
        } else {
            format!("{url}=s0-rj")
        }
    } else {
        url.to_string()
    }
}

fn lyrics_to_lrc(l: &crate::lyrics::Lyrics) -> Option<String> {
    if l.instrumental || l.lines.is_empty() {
        return None;
    }
    if l.synced {
        let has_words = l.lines.iter().any(|line| line.words.as_ref().is_some_and(|w| !w.is_empty()));
        let lrc = if has_words {
            crate::lyrics::to_elrc(&l.lines)
        } else {
            l.lines
                .iter()
                .filter_map(|line| {
                    let ms = line.time_ms?;
                    let min = ms / 60_000;
                    let sec = (ms % 60_000) / 1_000;
                    let centis = (ms % 1_000) / 10;
                    Some(format!("[{:02}:{:02}.{:02}] {}", min, sec, centis, line.text))
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        if lrc.trim().is_empty() {
            None
        } else {
            Some(lrc)
        }
    } else {
        let text = l.lines.iter().map(|line| line.text.as_str()).collect::<Vec<_>>().join("\n");
        if text.trim().is_empty() {
            None
        } else {
            Some(text)
        }
    }
}

fn apply_tags(
    path: &Path,
    video_id: &str,
    title: &str,
    artist: &str,
    album: Option<&str>,
    cover_bytes: Option<&[u8]>,
    lrc_text: Option<&str>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    use lofty::file::TaggedFileExt;
    use lofty::probe::Probe;
    use lofty::tag::{Accessor, ItemKey, TagExt};

    let mut tagged_file = Probe::open(path)?.read()?;
    let tag = match tagged_file.primary_tag_mut() {
        Some(t) => t,
        None => {
            if let Some(first) = tagged_file.first_tag_mut() {
                first
            } else {
                let tag_type = tagged_file.primary_tag_type();
                tagged_file.insert_tag(lofty::tag::Tag::new(tag_type));
                tagged_file.primary_tag_mut().ok_or_else(|| "cannot create tag")?
            }
        }
    };

    tag.set_title(title.to_string());
    tag.set_artist(artist.to_string());
    tag.set_comment(video_id.to_string());
    if let Some(alb) = album {
        tag.set_album(alb.to_string());
    }

    if let Some(lrc) = lrc_text {
        tag.insert_text(ItemKey::Lyrics, lrc.to_string());
    }

    if let Some(bytes) = cover_bytes {
        let mime = if bytes.starts_with(&[0x89, 0x50, 0x4E, 0x47]) {
            Some(lofty::picture::MimeType::Png)
        } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
            Some(lofty::picture::MimeType::Jpeg)
        } else {
            None
        };

        if let Some(m) = mime {
            let pic = lofty::picture::Picture::new_unchecked(
                lofty::picture::PictureType::CoverFront,
                Some(m),
                None,
                bytes.to_vec(),
            );
            tag.push_picture(pic);
        } else {
            tracing::warn!(title, "Cover bytes are neither JPEG nor PNG; skipping artwork tag");
        }
    }

    tag.save_to_path(path, lofty::config::WriteOptions::default())?;
    Ok(())
}

pub fn open_folder(path: &Path) {
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer").arg(path).spawn().ok();
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg(path).spawn().ok();
    }
    #[cfg(target_os = "linux")]
    {
        std::process::Command::new("xdg-open").arg(path).spawn().ok();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sanitize_filename() {
        assert_eq!(sanitize_filename("AC/DC: Back in Black?"), "AC_DC_ Back in Black_");
        assert_eq!(sanitize_filename("..."), "untitled");
        assert_eq!(sanitize_filename("Clean Name"), "Clean Name");
    }

    #[test]
    fn test_is_m4a_itag() {
        assert!(is_m4a_itag(140));
        assert!(is_m4a_itag(139));
        assert!(!is_m4a_itag(251));
    }

    #[test]
    fn test_high_res_cover_url() {
        assert_eq!(
            high_res_cover_url("https://lh3.googleusercontent.com/abc=w544-h544"),
            "https://lh3.googleusercontent.com/abc=w1200-h1200-l90-rj"
        );
        assert_eq!(
            high_res_cover_url("https://lh3.googleusercontent.com/abc=s120"),
            "https://lh3.googleusercontent.com/abc=w1200-h1200-l90-rj"
        );
        assert_eq!(
            high_res_cover_url("https://i.ytimg.com/vi/abc/hqdefault.jpg"),
            "https://i.ytimg.com/vi/abc/maxresdefault.jpg"
        );
        assert_eq!(high_res_cover_url(""), "");
    }

    #[test]
    fn test_force_jpeg_url() {
        assert_eq!(
            force_jpeg_url("https://lh3.googleusercontent.com/abc=w544-h544"),
            "https://lh3.googleusercontent.com/abc=w544-h544-rj"
        );
        assert_eq!(
            force_jpeg_url("https://lh3.googleusercontent.com/abc=w544-h544-rj"),
            "https://lh3.googleusercontent.com/abc=w544-h544-rj"
        );
        assert_eq!(
            force_jpeg_url("https://lh3.googleusercontent.com/abc"),
            "https://lh3.googleusercontent.com/abc=s0-rj"
        );
        assert_eq!(
            force_jpeg_url("https://i.ytimg.com/vi/abc/hqdefault.jpg"),
            "https://i.ytimg.com/vi/abc/hqdefault.jpg"
        );
        assert_eq!(force_jpeg_url(""), "");
    }

    #[test]
    fn classify_http_statuses() {
        use reqwest::StatusCode;
        for s in [
            StatusCode::FORBIDDEN,
            StatusCode::NOT_FOUND,
            StatusCode::GONE,
            StatusCode::TOO_MANY_REQUESTS,
            StatusCode::INTERNAL_SERVER_ERROR,
            StatusCode::BAD_GATEWAY,
        ] {
            assert!(matches!(classify_http(s), DlError::Retryable(_)), "{s}");
        }
        for s in [StatusCode::BAD_REQUEST, StatusCode::UNAUTHORIZED, StatusCode::METHOD_NOT_ALLOWED]
        {
            assert!(matches!(classify_http(s), DlError::Fatal(_)), "{s}");
        }
    }

    #[test]
    fn retry_backoff_grows_and_caps() {
        for failures in 1..=8u32 {
            let base = (5u64 << (failures - 1).min(16)).min(60);
            let secs = retry_backoff(failures).as_secs();
            assert!(
                (base..=base + 2).contains(&secs),
                "failures={failures} secs={secs} base={base}"
            );
        }
    }

    /// The regression this rework fixes: a connection drop mid-chunk, then a 403 (expired
    /// signed URL), must not lose the bytes already downloaded. The next call resumes at the
    /// offset the drop reached - the server must see Range start 4000, not 0, twice.
    #[tokio::test]
    async fn part_file_resumes_after_drop_and_403() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let data: Vec<u8> = (0..10_000u32).map(|i| (i % 251) as u8).collect();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let ranges = Arc::new(Mutex::new(Vec::<u64>::new()));
        let server_data = data.clone();
        let server_ranges = ranges.clone();
        let server = tokio::spawn(async move {
            let mut served = 0usize;
            loop {
                let Ok((mut sock, _)) = listener.accept().await else { break };
                let mut buf = vec![0u8; 8192];
                let mut req = String::new();
                loop {
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    req.push_str(&String::from_utf8_lossy(&buf[..n]));
                    if req.contains("\r\n\r\n") {
                        break;
                    }
                }
                let start: u64 = req
                    .lines()
                    .find_map(|l| {
                        let l = l.to_ascii_lowercase();
                        l.strip_prefix("range: bytes=")?.split('-').next()?.trim().parse().ok()
                    })
                    .unwrap_or(0);
                server_ranges.lock().unwrap().push(start);
                let idx = served;
                served += 1;
                let mut resp: Vec<u8> = match idx {
                    // 200 with a body that dies after 4000 bytes (dropped connection).
                    0 => format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        server_data.len()
                    )
                    .into_bytes(),
                    1 => b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        .to_vec(),
                    _ => format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {}-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        start,
                        server_data.len() - 1,
                        server_data.len(),
                        server_data.len() as u64 - start
                    )
                    .into_bytes(),
                };
                if idx == 0 {
                    resp.extend_from_slice(&server_data[..4000]);
                } else if idx >= 2 {
                    resp.extend_from_slice(&server_data[start as usize..]);
                }
                let _ = sock.write_all(&resp).await;
                let _ = sock.shutdown().await;
            }
        });

        let dir = std::env::temp_dir().join(format!("vibratunes-dl-test-{}", std::process::id()));
        tokio::fs::create_dir_all(&dir).await.unwrap();
        let part = dir.join("song.opus.part");
        let client = reqwest::Client::new();
        let headers = std::collections::HashMap::new();
        let url = format!("http://{addr}/file");
        let never = || false;
        let not_paused = || false;
        let noop = |_pos: u64, _total: u64| {};

        // First call: drop at 4000, chunk retry hits the 403 - classified retryable, and the
        // 4000 bytes on disk must survive for the caller's next attempt.
        let first = download_part_file(
            &client,
            &url,
            &headers,
            &part,
            "vid:251",
            &never,
            &not_paused,
            &noop,
        )
        .await;
        assert!(
            matches!(&first, Err(DlError::Retryable(m)) if m.contains("403")),
            "first={first:?}"
        );
        assert_eq!(tokio::fs::metadata(&part).await.unwrap().len(), 4000);

        // Second call (the retry): resumes at 4000 with a fresh request and completes.
        let second = download_part_file(
            &client,
            &url,
            &headers,
            &part,
            "vid:251",
            &never,
            &not_paused,
            &noop,
        )
        .await;
        assert!(matches!(second, Ok(PartOutcome::Completed)), "second={second:?}");
        assert_eq!(tokio::fs::read(&part).await.unwrap(), data);
        assert_eq!(*ranges.lock().unwrap(), vec![0, 4000, 4000]);

        server.abort();
        let _ = tokio::fs::remove_dir_all(&dir).await;
    }

    /// Pause all mid-transfer: the part file keeps what was written, the call returns Paused,
    /// and the next call resumes from that offset to completion (same file, byte-identical).
    #[tokio::test]
    async fn pause_stops_mid_transfer_and_resume_continues_from_offset() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let data: Vec<u8> = (0..10_000u32).map(|i| (i % 251) as u8).collect();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let ranges = Arc::new(Mutex::new(Vec::<u64>::new()));
        let server_data = data.clone();
        let server_ranges = ranges.clone();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else { break };
                let mut buf = vec![0u8; 4096];
                let mut req = String::new();
                loop {
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    req.push_str(&String::from_utf8_lossy(&buf[..n]));
                    if req.contains("\r\n\r\n") {
                        break;
                    }
                }
                let start: u64 = req
                    .lines()
                    .find_map(|l| {
                        let l = l.to_ascii_lowercase();
                        l.strip_prefix("range: bytes=")?.split('-').next()?.trim().parse().ok()
                    })
                    .unwrap_or(0);
                server_ranges.lock().unwrap().push(start);
                let head = format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {}-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    start,
                    server_data.len() - 1,
                    server_data.len(),
                    server_data.len() as u64 - start
                );
                let _ = sock.write_all(head.as_bytes()).await;
                // Dribble the body in small slices so a progress callback can flip the pause
                // flag while bytes are still arriving.
                for slice in server_data[start as usize..].chunks(500) {
                    if sock.write_all(slice).await.is_err() {
                        break;
                    }
                    let _ = sock.flush().await;
                    tokio::time::sleep(Duration::from_millis(15)).await;
                }
                let _ = sock.shutdown().await;
            }
        });

        let dir = std::env::temp_dir().join(format!("vibratunes-dl-pause-{}", std::process::id()));
        tokio::fs::create_dir_all(&dir).await.unwrap();
        let part = dir.join("paused.opus.part");
        let client = reqwest::Client::new();
        let headers = std::collections::HashMap::new();
        let url = format!("http://{addr}/file");

        let paused = Arc::new(AtomicBool::new(false));
        let paused_flag = paused.clone();
        let is_paused = move || paused_flag.load(Ordering::SeqCst);
        let never = || false;
        let trigger = paused.clone();
        let on_progress = move |pos: u64, _total: u64| {
            if pos >= 4000 {
                trigger.store(true, Ordering::SeqCst);
            }
        };

        let first = download_part_file(
            &client,
            &url,
            &headers,
            &part,
            "vid:251",
            &never,
            &is_paused,
            &on_progress,
        )
        .await;
        assert!(matches!(first, Ok(PartOutcome::Paused)), "first={first:?}");
        let held = tokio::fs::metadata(&part).await.unwrap().len();
        assert!((4000..10_000).contains(&held), "paused mid-file, held={held}");
        assert_eq!(*ranges.lock().unwrap(), vec![0]);

        // Resume: same file continues at `held`, not 0.
        paused.store(false, Ordering::SeqCst);
        let noop = |_pos: u64, _total: u64| {};
        let second = download_part_file(
            &client, &url, &headers, &part, "vid:251", &never, &is_paused, &noop,
        )
        .await;
        assert!(matches!(second, Ok(PartOutcome::Completed)), "second={second:?}");
        assert_eq!(tokio::fs::read(&part).await.unwrap(), data);
        assert_eq!(*ranges.lock().unwrap(), vec![0, held]);

        server.abort();
        let _ = tokio::fs::remove_dir_all(&dir).await;
    }
}
/// Walk `dir` recursively and recover every audio file this app wrote. The video id comes from
/// the comment tag (written on every download); the `[id]` filename suffix is the fallback for
/// files whose tags were edited afterwards. Titles/artists come from the tags, falling back to
/// the file name; `downloaded_at` is the file's modification time.
fn scan_download_dir(dir: &Path) -> Vec<crate::db::DownloadedTrack> {
    use lofty::file::TaggedFileExt;
    use lofty::tag::Accessor;

    let exts = ["m4a", "mp3", "opus"];
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];

    while let Some(current) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&current) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            match entry.file_type() {
                Ok(ft) if ft.is_dir() => stack.push(path),
                Ok(_) => {
                    let Some(name) = path.file_name().and_then(|n| n.to_str()) else { continue };
                    if !exts.iter().any(|e| name.to_lowercase().ends_with(e)) {
                        continue;
                    }
                    let Ok(tagged) = lofty::probe::Probe::open(&path).and_then(|p| p.read()) else {
                        continue;
                    };
                    let tag = tagged.primary_tag().or_else(|| tagged.first_tag());
                    let comment = tag.and_then(|t| t.comment()).map(|c| c.into_owned());

                    // The id lives in the comment tag - every download writes it, and the naming
                    // standard ("Title.ext") carries none. An 11-character id is unmistakable.
                    let video_id = comment.filter(|c| c.len() == 11);
                    let Some(video_id) = video_id else { continue };

                    let stem = name.rsplit_once('.').map(|(s, _)| s).unwrap_or(name);
                    let title = tag
                        .and_then(|t| t.title())
                        .map(|t| t.into_owned())
                        .unwrap_or_else(|| stem.to_owned());
                    let artist =
                        tag.and_then(|t| t.artist()).map(|a| a.into_owned()).unwrap_or_default();
                    let album = tag.and_then(|t| t.album()).map(|a| a.into_owned());
                    let downloaded_at = entry
                        .metadata()
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_secs() as i64)
                        .unwrap_or(0);

                    out.push(crate::db::DownloadedTrack {
                        video_id,
                        title,
                        artist,
                        album,
                        thumbnail: None,
                        file_path: path.to_string_lossy().into_owned(),
                        downloaded_at,
                    });
                }
                Err(_) => continue,
            }
        }
    }
    out
}
