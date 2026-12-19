//! Asynchronous image loading for repository avatars and Markdown README images.
//!
//! * Avatars: fetched on worker threads (disk cache under `<store>/cache/images/avatars`), decoded
//!   once to a small RGBA bitmap and kept in a bounded LRU cache in memory.
//! * Markdown images: [`crate::markdown::MarkdownView`] maps remote/local URLs to deterministic
//!   cache paths under `<store>/cache/images/markdown`; this service loads/decodes them to
//!   [`Picture`]s, rasterizes them to the physical size needed for drawing, and reports back via
//!   [`BgMsg`]. Decoded pictures are released by the view as soon as pixels exist.
//!
//! Nothing here blocks the UI thread: every fetch, disk read, decode and rasterize runs on a
//! small bounded worker pool (2–6 persistent threads, started lazily on the first request) and
//! wakes the app through the CPUI waker.

use std::collections::{HashMap, HashSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

use cpui::{Bitmap, Waker};
use winc_preview::image::{self, Picture};

use crate::bg::BgMsg;
use crate::util::{fnv1a64, hex64};

/// Maximum decoded bytes kept for avatars (LRU eviction beyond this).
pub const AVATAR_BUDGET_BYTES: usize = 32 * 1024 * 1024;
/// Maximum size of a single downloaded image.
const MAX_FETCH_BYTES: u64 = 12 * 1024 * 1024;
/// Edge length avatars are decoded to (enough for 72dp tiles at 150–175% scaling).
const AVATAR_EDGE: u32 = 128;

// ---------------------------------------------------------------------------
// Bounded worker pool
// ---------------------------------------------------------------------------

type Job = Box<dyn FnOnce() + Send + 'static>;

/// Fixed-size worker pool: jobs are queued FIFO and executed by at most `size` persistent threads.
struct Pool {
    queue: Mutex<VecDeque<Job>>,
    ready: Condvar,
}

impl Pool {
    fn new(size: usize) -> Arc<Pool> {
        let size = size.max(1);
        let pool = Arc::new(Pool {
            queue: Mutex::new(VecDeque::new()),
            ready: Condvar::new(),
        });
        for index in 0..size {
            let worker = Arc::clone(&pool);
            let _ = std::thread::Builder::new()
                .name(format!("komi-image-{index}"))
                .spawn(move || worker.run());
        }
        pool
    }

    fn run(&self) {
        loop {
            let job = {
                let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    if let Some(job) = queue.pop_front() {
                        break job;
                    }
                    queue = self.ready.wait(queue).unwrap_or_else(|e| e.into_inner());
                }
            };
            // Job bodies catch panics to report errors; this outer guard keeps a worker alive
            // even if a job panics outside its own guard.
            let _ = catch_unwind(AssertUnwindSafe(job));
        }
    }

    fn submit(&self, job: Job) {
        let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        queue.push_back(job);
        self.ready.notify_one();
    }
}

/// Worker count for the shared image pool (`available_parallelism`, clamped to 2..=6).
pub fn image_worker_count() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(2)
        .clamp(2, 6)
}

fn pool() -> &'static Arc<Pool> {
    static POOL: OnceLock<Arc<Pool>> = OnceLock::new();
    POOL.get_or_init(|| Pool::new(image_worker_count()))
}

/// Queues `job` on the shared bounded image worker pool (starts the pool on first use).
fn submit(job: Job) {
    pool().submit(job);
}

/// Cache file for a remote avatar URL.
pub fn avatar_cache_path(cache_dir: &Path, url: &str) -> PathBuf {
    cache_dir.join("avatars").join(format!("{}.img", hex64(fnv1a64(url.as_bytes()))))
}

/// Lowercase file extension for a URL path (`png`, `jpg`, `svg`, …), or `img` when unknown.
pub fn url_extension(url: &str) -> &'static str {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let last = path.rsplit('/').next().unwrap_or("");
    let ext = last.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "png" => "png",
        "jpg" | "jpeg" => "jpg",
        "gif" => "gif",
        "webp" => "webp",
        "bmp" => "bmp",
        "ico" => "ico",
        "svg" => "svg",
        _ => "img",
    }
}

/// Deterministic cache file for a Markdown image URL.
pub fn markdown_cache_path(cache_dir: &Path, url: &str) -> PathBuf {
    let name = format!("{}.{}", hex64(fnv1a64(url.as_bytes())), url_extension(url));
    cache_dir.join("markdown").join(name)
}

/// Shared HTTP agent cached per proxy string (keeps TLS sessions warm across image requests).
#[derive(Default)]
struct AgentSlot {
    proxy: Option<String>,
    agent: Option<ureq::Agent>,
}

type Agents = Arc<Mutex<AgentSlot>>;

fn agent_for(agents: &Agents, proxy: Option<&str>) -> Result<ureq::Agent, String> {
    let proxy = proxy.map(str::trim).filter(|p| !p.is_empty()).map(str::to_string);
    let mut slot = agents.lock().unwrap_or_else(|e| e.into_inner());
    if slot.agent.is_some() && slot.proxy == proxy {
        return Ok(slot.agent.clone().expect("agent present"));
    }
    let mut builder = ureq::AgentBuilder::new()
        .user_agent(kormi_core::USER_AGENT)
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(20))
        .timeout_write(Duration::from_secs(20))
        .timeout(Duration::from_secs(40))
        .redirects(8);
    if let Some(p) = proxy.as_deref() {
        let parsed = ureq::Proxy::new(p).map_err(|e| format!("invalid proxy: {e}"))?;
        builder = builder.proxy(parsed);
    }
    let agent = builder.build();
    slot.proxy = proxy;
    slot.agent = Some(agent.clone());
    Ok(agent)
}

fn fetch_bytes(agents: &Agents, proxy: Option<&str>, url: &str) -> Result<Vec<u8>, String> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err(format!("unsupported image URL: {url}"));
    }
    let agent = agent_for(agents, proxy)?;
    let resp = agent.get(url).call().map_err(|e| match e {
        ureq::Error::Status(code, _) => format!("HTTP {code}"),
        ureq::Error::Transport(t) => t.to_string(),
    })?;
    let len = resp.header("Content-Length").and_then(|v| v.trim().parse::<u64>().ok());
    if len.is_some_and(|l| l > MAX_FETCH_BYTES) {
        return Err("image too large".to_string());
    }
    use std::io::Read;
    let mut bytes = Vec::new();
    resp.into_reader()
        .take(MAX_FETCH_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_FETCH_BYTES {
        return Err("image too large".to_string());
    }
    Ok(bytes)
}

/// Decodes image bytes into a [`Picture`] (raster formats via `winc-preview`, or SVG text).
fn decode_picture(path: &Path, bytes: &[u8]) -> Result<Picture, String> {
    if path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("svg"))
        || bytes.iter().position(|b| !b.is_ascii_whitespace()).is_some_and(|i| bytes[i..].starts_with(b"<"))
    {
        let text = std::str::from_utf8(bytes).map_err(|e| e.to_string())?;
        return winc_preview::svg::load(text, path.parent(), None);
    }
    image::load_bytes(bytes)
}

/// Decodes an avatar picture into a small square RGBA bitmap.
fn decode_avatar(path: &Path, bytes: &[u8]) -> Result<Arc<Bitmap>, String> {
    let picture = decode_picture(path, bytes)?;
    let px = picture.render(AVATAR_EDGE, AVATAR_EDGE);
    Bitmap::from_rgba(px.width, px.height, px.rgba).map(Arc::new).ok_or_else(|| "bad avatar pixels".to_string())
}

/// Fetches (or reads from disk cache) and decodes an avatar. Runs on a worker thread.
fn load_avatar_blocking(agents: &Agents, proxy: Option<&str>, cache_dir: &Path, url: &str) -> Result<Arc<Bitmap>, String> {
    let path = avatar_cache_path(cache_dir, url);
    if let Ok(bytes) = std::fs::read(&path)
        && let Ok(bmp) = decode_avatar(&path, &bytes)
    {
        return Ok(bmp);
    }
    let bytes = fetch_bytes(agents, proxy, url)?;
    // Decode before writing so junk is never cached.
    let bmp = decode_avatar(&path, &bytes)?;
    let _ = kormi_core::store::write_atomic(&path, &bytes);
    Ok(bmp)
}

/// Loads (from disk cache, downloading when missing) and decodes a Markdown image.
fn load_markdown_blocking(agents: &Agents, proxy: Option<&str>, path: &Path, url: &str) -> Result<Arc<Picture>, String> {
    if let Ok(bytes) = std::fs::read(path)
        && let Ok(picture) = decode_picture(path, &bytes)
    {
        return Ok(Arc::new(picture));
    }
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err(format!("image not found: {}", path.display()));
    }
    let bytes = fetch_bytes(agents, proxy, url)?;
    let picture = decode_picture(path, &bytes)?;
    let _ = kormi_core::store::write_atomic(path, &bytes);
    Ok(Arc::new(picture))
}

/// Runs `load` on a pool worker, converts a panic into an `Err("… panicked")` result, sends the
/// avatar result back to the app and wakes it.
fn spawn_avatar_load<F>(tx: Sender<BgMsg>, waker: Option<Waker>, url: String, load: F)
where
    F: FnOnce() -> Result<Arc<Bitmap>, String> + Send + 'static,
{
    submit(Box::new(move || {
        let result = catch_unwind(AssertUnwindSafe(load)).unwrap_or_else(|_| Err("image load panicked".to_string()));
        let _ = tx.send(BgMsg::Avatar { url, result });
        if let Some(w) = waker {
            w.wake();
        }
    }));
}

/// Bounded LRU cache of decoded avatars.
#[derive(Default)]
pub struct AvatarLru {
    entries: HashMap<String, (Arc<Bitmap>, usize, u64)>,
    total: usize,
    tick: u64,
    budget: usize,
}

impl AvatarLru {
    pub fn new(budget: usize) -> Self {
        AvatarLru { budget, ..Default::default() }
    }

    fn bytes_of(bmp: &Bitmap) -> usize {
        let (w, h) = bmp.size();
        w as usize * h as usize * 4
    }

    pub fn get(&mut self, url: &str) -> Option<Arc<Bitmap>> {
        self.tick += 1;
        let tick = self.tick;
        let entry = self.entries.get_mut(url)?;
        entry.2 = tick;
        Some(Arc::clone(&entry.0))
    }

    pub fn insert(&mut self, url: String, bmp: Arc<Bitmap>) {
        let bytes = Self::bytes_of(&bmp);
        if bytes > self.budget {
            return;
        }
        if let Some((old, old_bytes, _)) = self.entries.remove(&url) {
            self.total = self.total.saturating_sub(old_bytes);
            drop(old);
        }
        self.tick += 1;
        let tick = self.tick;
        self.entries.insert(url, (bmp, bytes, tick));
        self.total += bytes;
        while self.total > self.budget {
            let Some(oldest) = self.entries.iter().min_by_key(|(_, (_, _, t))| *t).map(|(k, _)| k.clone()) else {
                break;
            };
            if let Some((_, freed, _)) = self.entries.remove(&oldest) {
                self.total = self.total.saturating_sub(freed);
            }
        }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.total = 0;
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub fn total_bytes(&self) -> usize {
        self.total
    }
}

/// Image loader handle owned by the app.
pub struct ImageService {
    tx: Sender<BgMsg>,
    waker: Option<Waker>,
    cache_dir: PathBuf,
    agents: Agents,
    proxy: Option<String>,
    avatars: AvatarLru,
    avatar_inflight: HashSet<String>,
    avatar_failed: HashSet<String>,
}

impl ImageService {
    pub fn new(tx: Sender<BgMsg>, cache_dir: PathBuf) -> Self {
        ImageService {
            tx,
            waker: None,
            cache_dir,
            agents: Arc::new(Mutex::new(AgentSlot::default())),
            proxy: None,
            avatars: AvatarLru::new(AVATAR_BUDGET_BYTES),
            avatar_inflight: HashSet::new(),
            avatar_failed: HashSet::new(),
        }
    }

    pub fn set_waker(&mut self, waker: Waker) {
        self.waker = Some(waker);
    }

    /// Updates the proxy used for image downloads (called when settings change).
    pub fn set_proxy(&mut self, proxy: Option<String>) {
        let proxy = proxy.map(|p| p.trim().to_string()).filter(|p| !p.is_empty());
        if self.proxy != proxy {
            self.proxy = proxy;
            self.avatar_failed.clear();
        }
    }

    /// The proxy URL used for image downloads.
    pub fn proxy(&self) -> Option<&str> {
        self.proxy.as_deref()
    }

    /// Returns a cached avatar bitmap, starting a background fetch on first request.
    pub fn avatar(&mut self, url: &str) -> Option<Arc<Bitmap>> {
        let url = url.trim();
        if url.is_empty() {
            return None;
        }
        if let Some(bmp) = self.avatars.get(url) {
            return Some(bmp);
        }
        if self.avatar_inflight.contains(url) || self.avatar_failed.contains(url) {
            return None;
        }
        self.avatar_inflight.insert(url.to_string());
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        let agents = Arc::clone(&self.agents);
        let cache_dir = self.cache_dir.clone();
        let proxy = self.proxy.clone();
        let owned = url.to_string();
        spawn_avatar_load(tx, waker, url.to_string(), move || {
            load_avatar_blocking(&agents, proxy.as_deref(), &cache_dir, &owned)
        });
        None
    }

    /// Clears the failed-avatar set so a manual refresh/retry requests failed avatars again.
    pub fn retry_failed_avatars(&mut self) {
        self.avatar_failed.clear();
    }

    /// Applies a finished avatar load.
    pub fn on_avatar(&mut self, url: String, result: Result<Arc<Bitmap>, String>) {
        self.avatar_inflight.remove(&url);
        match result {
            Ok(bmp) => {
                self.avatar_failed.remove(&url);
                self.avatars.insert(url, bmp);
            }
            Err(_) => {
                self.avatar_failed.insert(url);
            }
        }
    }

    /// Drops all cached bitmaps (used when the cache is cleared).
    pub fn clear_memory(&mut self) {
        self.avatars.clear();
        self.avatar_failed.clear();
    }

    /// Starts loading/decoding a Markdown image into its disk cache path on the worker pool.
    pub fn request_markdown_load(&mut self, path: PathBuf, url: String, proxy: Option<String>) {
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        let agents = Arc::clone(&self.agents);
        submit(Box::new(move || {
            let result = catch_unwind(AssertUnwindSafe(|| {
                load_markdown_blocking(&agents, proxy.as_deref(), &path, &url)
            }))
            .unwrap_or_else(|_| Err("image load panicked".to_string()));
            let _ = tx.send(BgMsg::MarkdownLoaded { path, result });
            if let Some(w) = waker {
                w.wake();
            }
        }));
    }

    /// Rasterizes a decoded Markdown picture to `size` physical pixels on the worker pool.
    pub fn request_markdown_render(&mut self, path: PathBuf, picture: Arc<Picture>, size: (u32, u32)) {
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        submit(Box::new(move || {
            let result = catch_unwind(AssertUnwindSafe(|| picture.render(size.0, size.1)))
                .map(Arc::new)
                .map_err(|_| "image render failed".to_string());
            let _ = tx.send(BgMsg::MarkdownRendered { path, size, result });
            if let Some(w) = waker {
                w.wake();
            }
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny_bitmap(edge: u32) -> Arc<Bitmap> {
        let bytes = vec![255u8; (edge * edge * 4) as usize];
        Arc::new(Bitmap::from_rgba(edge, edge, bytes).expect("bitmap"))
    }

    #[test]
    fn avatar_cache_paths_are_deterministic_and_distinct() {
        let dir = Path::new("cache");
        let a = avatar_cache_path(dir, "https://avatars.githubusercontent.com/u/1?v=4");
        let b = avatar_cache_path(dir, "https://avatars.githubusercontent.com/u/2?v=4");
        assert_eq!(a, avatar_cache_path(dir, "https://avatars.githubusercontent.com/u/1?v=4"));
        assert_ne!(a, b);
        assert_eq!(a.parent(), Some(Path::new("cache/avatars")));
        assert_eq!(a.extension().and_then(|e| e.to_str()), Some("img"));
    }

    #[test]
    fn markdown_cache_paths_keep_safe_extensions() {
        let dir = Path::new("cache");
        let png = markdown_cache_path(dir, "https://example.com/assets/logo.PNG?raw=1");
        assert_eq!(png.extension().and_then(|e| e.to_str()), Some("png"));
        assert_eq!(png.parent(), Some(Path::new("cache/markdown")));
        let svg = markdown_cache_path(dir, "https://example.com/badge.svg#foo");
        assert_eq!(svg.extension().and_then(|e| e.to_str()), Some("svg"));
        let unknown = markdown_cache_path(dir, "https://example.com/image?id=3");
        assert_eq!(unknown.extension().and_then(|e| e.to_str()), Some("img"));
        assert_ne!(png, markdown_cache_path(dir, "https://example.com/assets/logo.png"));
        let file = png.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let (stem, ext) = file.rsplit_once('.').unwrap_or((file, ""));
        assert_eq!(stem.len(), 16);
        assert!(stem.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(ext, "png");
        assert_eq!(url_extension("https://x/y.JPEG"), "jpg");
    }

    #[test]
    fn decode_picture_handles_svg_images() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><rect width="16" height="16" fill="#ff0000"/></svg>"##;
        let picture = decode_picture(Path::new("diagram.svg"), svg).expect("SVG decodes");
        assert_eq!((picture.width, picture.height), (16, 16));
        let pixels = picture.render(16, 16);
        assert_eq!((pixels.width, pixels.height), (16, 16));
        assert!(
            pixels.rgba.chunks_exact(4).any(|p| p[0] > 200 && p[1] < 50 && p[2] < 50),
            "SVG rectangle rendered red"
        );
        // Bytes without an .svg extension but starting with markup are also treated as SVG.
        let inline = br#"  <svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" fill="blue"/></svg>"#;
        assert!(decode_picture(Path::new("cached.img"), inline).is_ok());
    }

    #[test]
    #[ignore = "needs network access"]
    fn live_markdown_image_load_single() {
        let agents = Agents::default();
        let cache = std::env::temp_dir().join("kormi-store-tests").join("live-image");
        let _ = std::fs::remove_dir_all(&cache);
        for url in [
            "https://raw.githubusercontent.com/komi-store/komi-store/main/media-resources/screenshots/mobile/01.jpg",
            "https://raw.githubusercontent.com/komi-store/komi-store/main/media-resources/app_icon.png",
        ] {
            let path = markdown_cache_path(&cache, url);
            let started = std::time::Instant::now();
            let result = load_markdown_blocking(&agents, None, &path, url);
            match &result {
                Ok(pic) => println!("live image ok: {:?} {}x{} in {:.0} ms", pic.format, pic.width, pic.height, started.elapsed().as_millis() as f32),
                Err(e) => println!("live image err: {e}"),
            }
            println!("live image cached: {} exists={}", path.display(), path.exists());
            assert!(result.is_ok(), "image load failed: {result:?}");
        }
    }

    #[test]
    fn worker_pool_caps_concurrency_and_survives_panics() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::mpsc;

        // Shared pool size stays within the documented 2..=6 bound (lazily started on first job).
        assert!((2..=6).contains(&image_worker_count()));

        let pool = Pool::new(3);
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let started = Arc::new((Mutex::new(0usize), Condvar::new()));
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let (done_tx, done_rx) = mpsc::channel::<usize>();
        for i in 0..8usize {
            let done_tx = done_tx.clone();
            let gate = Arc::clone(&gate);
            let started = Arc::clone(&started);
            let active = Arc::clone(&active);
            let peak = Arc::clone(&peak);
            pool.submit(Box::new(move || {
                let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(now, Ordering::SeqCst);
                {
                    let mut count = started.0.lock().unwrap_or_else(|e| e.into_inner());
                    *count += 1;
                    started.1.notify_all();
                }
                let (lock, cv) = &*gate;
                let mut open = lock.lock().unwrap_or_else(|e| e.into_inner());
                while !*open {
                    open = cv.wait(open).unwrap_or_else(|e| e.into_inner());
                }
                active.fetch_sub(1, Ordering::SeqCst);
                let _ = done_tx.send(i);
            }));
        }
        // All three workers pick up one job and block on the gate; none runs a fourth job.
        let mut running = started.0.lock().unwrap_or_else(|e| e.into_inner());
        while *running < 3 {
            running = started.1.wait(running).unwrap_or_else(|e| e.into_inner());
        }
        assert_eq!(*running, 3, "pool must run at most its worker count at once");
        assert_eq!(peak.load(Ordering::SeqCst), 3);
        drop(running);
        {
            let (lock, cv) = &*gate;
            *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
            cv.notify_all();
        }
        let mut finished = 0usize;
        while finished < 8 {
            done_rx.recv_timeout(Duration::from_secs(3)).expect("pool job finished");
            finished += 1;
        }
        assert_eq!(peak.load(Ordering::SeqCst), 3, "concurrency never exceeded the pool size");
        assert_eq!(active.load(Ordering::SeqCst), 0);

        // A panicking job is contained: the pool keeps processing later jobs.
        let (signal_tx, signal_rx) = mpsc::channel::<()>();
        pool.submit(Box::new(|| panic!("simulated worker panic")));
        let tx = signal_tx.clone();
        pool.submit(Box::new(move || {
            let _ = tx.send(());
        }));
        signal_rx.recv_timeout(Duration::from_secs(3)).expect("worker survived a panicking job");
    }

    #[test]
    fn panicking_avatar_job_clears_inflight_and_retry_clears_failed() {
        use std::sync::mpsc;

        let cache = std::env::temp_dir().join("kormi-store-tests").join("image-panic");
        let url = "https://example.test/boom.png";
        let (tx, rx) = mpsc::channel();
        let mut service = ImageService::new(tx.clone(), cache);

        // Pretend `avatar(url)` reserved the URL, then the decoder panics inside the worker.
        service.avatar_inflight.insert(url.to_string());
        spawn_avatar_load(tx, None, url.to_string(), || panic!("simulated decoder panic"));
        let msg = rx.recv_timeout(Duration::from_secs(5)).expect("panic converted into a result");
        match msg {
            BgMsg::Avatar { url: got, result } => {
                assert_eq!(got, url);
                assert!(result.is_err(), "panic is reported as an error");
                service.on_avatar(got, result);
            }
            _ => panic!("expected an avatar message"),
        }
        assert!(!service.avatar_inflight.contains(url), "inflight entry removed after panic");
        assert!(service.avatar_failed.contains(url), "failed avatar recorded");

        // Manual refresh/retry clears the failed set so `avatar(url)` can enqueue a new attempt.
        service.retry_failed_avatars();
        assert!(!service.avatar_failed.contains(url));
        assert!(service.avatar_failed.is_empty());

        // The retried job succeeds: inflight/failed are cleared and the bitmap is cached.
        service.avatar_inflight.insert(url.to_string());
        let (tx2, rx2) = mpsc::channel();
        spawn_avatar_load(tx2, None, url.to_string(), || Ok(tiny_bitmap(4)));
        match rx2.recv_timeout(Duration::from_secs(5)).expect("retry result") {
            BgMsg::Avatar { url: got, result } => {
                assert!(result.is_ok());
                service.on_avatar(got, result);
            }
            _ => panic!("expected an avatar message"),
        }
        assert!(!service.avatar_inflight.contains(url));
        assert!(!service.avatar_failed.contains(url));
        assert!(service.avatars.get(url).is_some(), "retried avatar cached");
    }

    #[test]
    fn avatar_lru_evicts_least_recently_used() {
        // 4x4 RGBA = 64 bytes per bitmap; budget holds three.
        let mut lru = AvatarLru::new(64 * 3);
        lru.insert("a".into(), tiny_bitmap(4));
        lru.insert("b".into(), tiny_bitmap(4));
        lru.insert("c".into(), tiny_bitmap(4));
        assert_eq!(lru.len(), 3);
        assert!(lru.get("a").is_some(), "touch a so b becomes the oldest");
        lru.insert("d".into(), tiny_bitmap(4));
        assert_eq!(lru.len(), 3);
        assert_eq!(lru.total_bytes(), 64 * 3);
        assert!(lru.get("b").is_none(), "b was evicted");
        assert!(lru.get("a").is_some() && lru.get("c").is_some() && lru.get("d").is_some());
        // Re-inserting replaces without growing the total.
        lru.insert("a".into(), tiny_bitmap(4));
        assert_eq!(lru.len(), 3);
        assert_eq!(lru.total_bytes(), 64 * 3);
        // An entry larger than the budget is ignored.
        lru.insert("huge".into(), tiny_bitmap(16));
        assert!(lru.get("huge").is_none());
        lru.clear();
        assert_eq!(lru.len(), 0);
        assert_eq!(lru.total_bytes(), 0);
    }
}
