//! The image store: loads on worker threads, keeps what it loaded within
//! two byte budgets, and answers the UI thread without waiting.
//!
//! Threads and locks. Workers run the application's loader (decode,
//! rasterize) and the texture upload with no lock held; they take the table
//! lock only to read what to do and to install the result. The UI thread
//! takes the table's read lock to look a key up (`get` on a ready image,
//! `resolve`) and the write lock only to start a load or to evict, both
//! short. Nothing on the UI thread decodes, copies pixels, or waits for a
//! worker.
//!
//! Budgets. `textures` bounds the bytes of images the store holds (four a
//! pixel, whether they are GPU textures or pixels of the headless
//! renderer); `decoded` bounds the CPU copies it keeps to upload an evicted
//! texture again without decoding. When either is over, the entries drawn
//! longest ago lose that part first. An entry drawn in the last two frames
//! of a renderer that advances the clock is never evicted, so what the
//! current frame draws stays even over budget. An entry with neither part
//! is `Evicted`: asking for it again runs its loader again, off-thread.
//! Images from [`ImageStore::insert_rgba`] have no loader and are never
//! evicted; [`ImageStore::remove`] drops them.
//!
//! Handles outside the store (a renderer's frames in flight) keep their
//! texture alive past an eviction, so bytes alive can exceed the budget
//! for a frame or two; [`ImageStats::live_bytes`] counts them.

use std::any::Any;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex, RwLock};
use rustc_hash::FxHashMap;

use super::{Image, ImageKey, ImageState, Live, Pixels};

/// Makes the GPU texture of an image; a renderer attaches one.
pub trait TextureFactory: Send + Sync {
    /// Creates a texture holding `pixels`. Called on worker threads.
    fn create(&self, pixels: &Pixels) -> Result<Box<dyn Any + Send + Sync>, String>;

    /// Takes a texture that something else drew, when the renderer can
    /// draw it as an image: returns its size in pixels and the texture as
    /// `create` would have. The default takes none.
    fn adopt(&self, _drawn: Box<dyn Any + Send + Sync>) -> Result<Adopted, String> {
        Err("this renderer takes no drawn textures".to_string())
    }
}

/// A texture a [`TextureFactory`] adopted: its size, and the texture.
pub type Adopted = ((u32, u32), Box<dyn Any + Send + Sync>);

/// What a loader made: pixels, or a finished texture from
/// [`LoadCtx::adopt`].
pub struct Loaded(Made);

enum Made {
    Pixels(Pixels),
    Texture(Adopted),
}

impl From<Pixels> for Loaded {
    fn from(pixels: Pixels) -> Self {
        Self(Made::Pixels(pixels))
    }
}

/// What the loader of a key can tell the store while it works.
pub struct LoadCtx<'a> {
    shared: &'a Shared,
    key: ImageKey,
}

impl LoadCtx<'_> {
    pub fn key(&self) -> ImageKey {
        self.key
    }

    /// Whether a renderer makes this store's textures: without one, a
    /// loader has only pixels to return.
    pub fn has_textures(&self) -> bool {
        self.shared.factory.read().is_some()
    }

    /// Makes an image of a texture that something else drew on the GPU,
    /// such as a renderer of vector tiles: no pixels cross the CPU, and
    /// the store keeps no copy, so after an eviction the loader runs
    /// again. The texture must be complete (its command buffer done) and
    /// never written again. Fails when the store's renderer cannot draw
    /// it; return pixels then.
    pub fn adopt(&self, drawn: Box<dyn Any + Send + Sync>) -> Result<Loaded, String> {
        let factory = self.shared.factory.read().clone();
        let factory = factory.ok_or("the store has no renderer to draw a texture")?;
        let (size, texture) = factory.adopt(drawn)?;
        if size.0 == 0 || size.1 == 0 || size.0 > super::MAX_SIDE || size.1 > super::MAX_SIDE {
            return Err(format!("a {}x{} texture cannot be drawn", size.0, size.1));
        }
        Ok(Loaded(Made::Texture((size, texture))))
    }

    /// Tells the size of the final image as soon as it is known (after
    /// reading a header), so rows can reserve their space before the
    /// pixels exist. The store wakes the application.
    pub fn set_size(&self, width: u32, height: u32) {
        let changed = {
            let mut table = self.shared.table.write();
            let changed = table.map.get_mut(&self.key).is_some_and(|entry| {
                let changed = entry.size != Some((width, height));
                entry.size = Some((width, height));
                changed
            });
            if changed {
                table.changed_watched(self.key);
            }
            changed
        };
        if changed {
            self.shared.notify();
        }
    }
}

/// Runs off the UI thread and returns premultiplied pixels (or a texture,
/// see [`LoadCtx::adopt`]), or the reason the image cannot be shown. It
/// may run again after an eviction, so it should hold a blob reference
/// rather than megabytes of bytes.
pub type Loader = Arc<dyn Fn(&LoadCtx<'_>) -> Result<Loaded, String> + Send + Sync>;

/// How many bytes of images the store holds.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Budgets {
    /// CPU copies of decoded images, kept to upload again.
    pub decoded: usize,
    /// Textures (and the pixels of the headless renderer).
    pub textures: usize,
}

impl Default for Budgets {
    fn default() -> Self {
        Self {
            decoded: 256 << 20,
            textures: 256 << 20,
        }
    }
}

/// What the store holds and did, see [`ImageStore::stats`].
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct ImageStats {
    pub entries: usize,
    pub ready: usize,
    pub pending: usize,
    pub failed: usize,
    /// Bytes of images the store holds.
    pub texture_bytes: usize,
    pub decoded_bytes: usize,
    /// Textures alive anywhere: the store's and frames in flight.
    pub live_images: u64,
    pub live_bytes: u64,
    /// Loaders that returned pixels.
    pub loads: u64,
    pub load_failures: u64,
    /// Time the loaders took, all workers together.
    pub load_time: Duration,
    /// Textures made from kept pixels, without a loader run.
    pub uploads: u64,
    /// Entries that lost a texture or their pixels.
    pub evictions: u64,
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
enum Kind {
    /// Registered; no load started.
    Idle,
    Loading,
    Ready,
    Failed,
    /// Nothing resident: the loader runs again, or the kept pixels upload.
    Evicted,
}

struct Entry {
    kind: Kind,
    size: Option<(u32, u32)>,
    loader: Option<Loader>,
    image: Option<Image>,
    decoded: Option<Arc<Pixels>>,
    failed: Option<Arc<str>>,
    /// The clock when it was last drawn or asked for.
    used: AtomicU64,
    watched: bool,
    pinned: bool,
}

impl Entry {
    fn new(kind: Kind, loader: Option<Loader>, used: u64) -> Self {
        Self {
            kind,
            size: None,
            loader,
            image: None,
            decoded: None,
            failed: None,
            used: AtomicU64::new(used),
            watched: false,
            pinned: false,
        }
    }
}

#[derive(Default)]
struct Table {
    map: FxHashMap<ImageKey, Entry>,
    texture_bytes: usize,
    decoded_bytes: usize,
    changed: Vec<ImageKey>,
    /// Set by a sweep that left a budget exceeded: what held the bytes it
    /// could not take (protected, not pinned). Until one of them is no
    /// longer protected, or something that holds bytes changes, a sweep
    /// would reclaim nothing, so none runs. Every change that could make
    /// bytes reclaimable calls `rearm`.
    stalled: Option<Vec<ImageKey>>,
}

impl Table {
    /// Allows the next `advance_frame` to sweep again.
    fn rearm(&mut self) {
        self.stalled = None;
    }

    /// Records `key` for the application when a row asked to be told.
    fn changed_watched(&mut self, key: ImageKey) {
        if let Some(entry) = self.map.get_mut(&key)
            && std::mem::take(&mut entry.watched)
        {
            self.changed.push(key);
        }
    }

    fn drop_image(&mut self, key: ImageKey) {
        if let Some(entry) = self.map.get_mut(&key)
            && let Some(image) = entry.image.take()
        {
            self.texture_bytes -= image.bytes();
        }
    }

    fn drop_decoded(&mut self, key: ImageKey) {
        if let Some(entry) = self.map.get_mut(&key)
            && let Some(pixels) = entry.decoded.take()
        {
            self.decoded_bytes -= pixels.bytes();
        }
    }
}

#[derive(Default)]
struct Queue {
    jobs: Vec<ImageKey>,
    running: usize,
    shutdown: bool,
}

struct Shared {
    table: RwLock<Table>,
    queue: Mutex<Queue>,
    work: Condvar,
    idle: Condvar,
    /// Counts frames of the renderer that draws from this store.
    clock: AtomicU64,
    generation: AtomicU64,
    decoded_budget: AtomicUsize,
    texture_budget: AtomicUsize,
    factory: RwLock<Option<Arc<dyn TextureFactory>>>,
    waker: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    live: Arc<Live>,
    threads: usize,
    started: AtomicBool,
    loads: AtomicU64,
    load_failures: AtomicU64,
    load_nanos: AtomicU64,
    uploads: AtomicU64,
    evictions: AtomicU64,
    /// Sweeps that walked the table, for tests.
    #[cfg(test)]
    sweeps: AtomicU64,
}

impl Shared {
    /// Something a row or a frame can show changed: tell the application.
    fn notify(&self) {
        self.generation.fetch_add(1, Ordering::Release);
        let waker = self.waker.lock().clone();
        if let Some(wake) = waker {
            wake();
        }
    }

    fn now(&self) -> u64 {
        self.clock.load(Ordering::Relaxed)
    }

    /// Whether a frame near now drew or asked for the entry.
    fn protected(&self, entry: &Entry) -> bool {
        let now = self.now();
        now > 0 && entry.used.load(Ordering::Relaxed) + 1 >= now
    }

    fn make_image(
        &self,
        key: ImageKey,
        pixels: &Arc<Pixels>,
        gpu: Option<Box<dyn Any + Send + Sync>>,
    ) -> Image {
        let kept = gpu.is_none().then(|| Arc::clone(pixels));
        Image::new(
            key,
            (pixels.width(), pixels.height()),
            kept,
            gpu,
            &self.live,
        )
    }

    fn texture(&self, pixels: &Pixels) -> Result<Option<Box<dyn Any + Send + Sync>>, String> {
        let factory = self.factory.read().clone();
        factory.map(|f| f.create(pixels)).transpose()
    }

    /// Drops what the budgets do not allow, the least recently drawn
    /// first, never what a recent frame drew. Returns whether it did.
    /// Leaves `table.stalled` set when a budget is still exceeded, which
    /// can only be because of what a frame drew or what is pinned.
    fn evict(&self, table: &mut Table) -> bool {
        let textures = self.texture_budget.load(Ordering::Relaxed);
        let decoded = self.decoded_budget.load(Ordering::Relaxed);
        let mut any = false;
        table.rearm();
        #[cfg(test)]
        if table.texture_bytes > textures || table.decoded_bytes > decoded {
            self.sweeps.fetch_add(1, Ordering::Relaxed);
        }
        if table.texture_bytes > textures {
            let mut order: Vec<(u64, ImageKey)> = table
                .map
                .iter()
                .filter(|(_, e)| e.image.is_some() && !e.pinned && !self.protected(e))
                .map(|(k, e)| (e.used.load(Ordering::Relaxed), *k))
                .collect();
            order.sort_unstable();
            for (_, key) in order {
                if table.texture_bytes <= textures {
                    break;
                }
                table.drop_image(key);
                self.after_eviction(table, key);
                any = true;
            }
        }
        if table.decoded_bytes > decoded {
            let mut order: Vec<(u64, ImageKey)> = table
                .map
                .iter()
                .filter(|(_, e)| e.decoded.is_some() && !e.pinned && !self.protected(e))
                .map(|(k, e)| (e.used.load(Ordering::Relaxed), *k))
                .collect();
            order.sort_unstable();
            for (_, key) in order {
                if table.decoded_bytes <= decoded {
                    break;
                }
                table.drop_decoded(key);
                self.after_eviction(table, key);
                any = true;
            }
        }
        let (over_textures, over_decoded) = (
            table.texture_bytes > textures,
            table.decoded_bytes > decoded,
        );
        if over_textures || over_decoded {
            // every unprotected entry is gone: only a protected one still
            // holding bytes can make the next sweep useful, once it lapses
            table.stalled = Some(
                table
                    .map
                    .iter()
                    .filter(|(_, e)| {
                        !e.pinned
                            && self.protected(e)
                            && ((over_textures && e.image.is_some())
                                || (over_decoded && e.decoded.is_some()))
                    })
                    .map(|(k, _)| *k)
                    .collect(),
            );
        }
        any
    }

    /// Whether a sweep could reclaim something now: a budget is exceeded
    /// and either no sweep has found it stuck, or an entry that held it
    /// stuck has since left the protected window or been removed.
    fn worth_sweeping(&self, table: &Table) -> bool {
        let over = table.texture_bytes > self.texture_budget.load(Ordering::Relaxed)
            || table.decoded_bytes > self.decoded_budget.load(Ordering::Relaxed);
        over && table.stalled.as_ref().is_none_or(|blockers| {
            blockers
                .iter()
                .any(|key| table.map.get(key).is_none_or(|e| !self.protected(e)))
        })
    }

    fn after_eviction(&self, table: &mut Table, key: ImageKey) {
        self.evictions.fetch_add(1, Ordering::Relaxed);
        if let Some(entry) = table.map.get_mut(&key)
            && entry.image.is_none()
            && entry.kind == Kind::Ready
        {
            entry.kind = Kind::Evicted;
        }
    }

    /// Starts the load of an `Idle` or `Evicted` entry. The table lock is
    /// held by the caller.
    fn start(self: &Arc<Self>, entry: &mut Entry, key: ImageKey) {
        entry.kind = Kind::Loading;
        self.queue.lock().jobs.push(key);
        self.ensure_threads();
        self.work.notify_one();
    }

    fn ensure_threads(self: &Arc<Self>) {
        if self
            .started
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        for n in 0..self.threads {
            let shared = Arc::clone(self);
            let spawned = std::thread::Builder::new()
                .name(format!("ev-image-{n}"))
                .spawn(move || shared.work_loop());
            if spawned.is_err() {
                break;
            }
        }
    }

    fn work_loop(self: &Arc<Self>) {
        loop {
            let key = {
                let mut queue = self.queue.lock();
                loop {
                    if queue.shutdown {
                        return;
                    }
                    // the newest request first: it is what the view wants now
                    if let Some(key) = queue.jobs.pop() {
                        queue.running += 1;
                        break key;
                    }
                    self.work.wait(&mut queue);
                }
            };
            self.run(key);
            let mut queue = self.queue.lock();
            queue.running -= 1;
            if queue.running == 0 && queue.jobs.is_empty() {
                self.idle.notify_all();
            }
        }
    }

    /// One load: kept pixels upload again, else the loader runs; then the
    /// result is installed.
    fn run(self: &Arc<Self>, key: ImageKey) {
        let (loader, kept) = {
            let table = self.table.read();
            match table.map.get(&key) {
                Some(e) if e.kind == Kind::Loading => (e.loader.clone(), e.decoded.clone()),
                _ => return,
            }
        };
        let started = Instant::now();
        // what to install: the image, the pixels to keep for another
        // upload, and whether this was such an upload
        let made = match (kept, loader) {
            (Some(pixels), _) => self.upload(key, pixels, true),
            (None, Some(loader)) => {
                let ctx = LoadCtx { shared: self, key };
                match std::panic::catch_unwind(AssertUnwindSafe(|| loader(&ctx))) {
                    Ok(Ok(Loaded(Made::Pixels(pixels)))) => {
                        self.upload(key, Arc::new(pixels), false)
                    }
                    Ok(Ok(Loaded(Made::Texture((size, texture))))) => {
                        let image = Image::new(key, size, None, Some(texture), &self.live);
                        Ok((image, None, false))
                    }
                    Ok(Err(reason)) => Err(reason),
                    Err(_) => Err("the image loader panicked".to_string()),
                }
            }
            (None, None) => Err("the image cannot be loaded again".to_string()),
        };
        let ready = made.is_ok();
        {
            let mut table = self.table.write();
            match made {
                Ok((image, keep, again)) => self.install(&mut table, key, image, keep, again),
                Err(reason) => {
                    if let Some(entry) = table.map.get_mut(&key)
                        && entry.kind == Kind::Loading
                    {
                        entry.kind = Kind::Failed;
                        entry.failed = Some(reason.into());
                        entry.loader = None;
                        table.changed_watched(key);
                    }
                    self.load_failures.fetch_add(1, Ordering::Relaxed);
                }
            }
            self.evict(&mut table);
        }
        if ready {
            let nanos = u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX);
            self.load_nanos.fetch_add(nanos, Ordering::Relaxed);
        }
        self.notify();
    }

    /// The image of `pixels`, and the pixels to keep when they were just
    /// loaded (`again` is an upload of kept ones).
    fn upload(
        &self,
        key: ImageKey,
        pixels: Arc<Pixels>,
        again: bool,
    ) -> Result<Installing, String> {
        let gpu = self.texture(&pixels)?;
        let image = self.make_image(key, &pixels, gpu);
        Ok((image, (!again).then_some(pixels), again))
    }

    fn install(
        &self,
        table: &mut Table,
        key: ImageKey,
        image: Image,
        keep: Option<Arc<Pixels>>,
        again: bool,
    ) {
        if !table.map.get(&key).is_some_and(|e| e.kind == Kind::Loading) {
            // removed while loading
            return;
        }
        let now = self.now();
        table.rearm();
        table.texture_bytes += image.bytes();
        if let Some(pixels) = &keep {
            table.decoded_bytes += pixels.bytes();
        }
        let Some(entry) = table.map.get_mut(&key) else {
            return;
        };
        entry.kind = Kind::Ready;
        // a row that placed the image with another size (or none) must be
        // prepared again; one that placed the size it got needs nothing
        let moved = entry.size != Some(image.size());
        entry.size = Some(image.size());
        entry.image = Some(image);
        if keep.is_some() {
            entry.decoded = keep;
        }
        entry.used.store(now, Ordering::Relaxed);
        if moved {
            table.changed_watched(key);
        }
        if again {
            self.uploads.fetch_add(1, Ordering::Relaxed);
        } else {
            self.loads.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// A loaded image on its way into the table: the image, the pixels to
/// keep with it, and whether it is an upload of kept pixels.
type Installing = (Image, Option<Arc<Pixels>>, bool);

struct Handle {
    shared: Arc<Shared>,
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.shared.queue.lock().shutdown = true;
        self.shared.work.notify_all();
    }
}

/// Loads, keeps, and evicts images; see the module documentation. Cloning
/// is cheap and shares the store.
#[derive(Clone)]
pub struct ImageStore {
    handle: Arc<Handle>,
}

impl Default for ImageStore {
    fn default() -> Self {
        Self::new()
    }
}

impl ImageStore {
    /// A store with the default budgets (256 MiB each) and two workers.
    pub fn new() -> Self {
        Self::with_threads(Budgets::default(), 2)
    }

    pub fn with_budgets(budgets: Budgets) -> Self {
        Self::with_threads(budgets, 2)
    }

    /// Workers start with the first load, not here.
    pub fn with_threads(budgets: Budgets, threads: usize) -> Self {
        let shared = Arc::new(Shared {
            table: RwLock::new(Table::default()),
            queue: Mutex::new(Queue::default()),
            work: Condvar::new(),
            idle: Condvar::new(),
            clock: AtomicU64::new(0),
            generation: AtomicU64::new(0),
            decoded_budget: AtomicUsize::new(budgets.decoded),
            texture_budget: AtomicUsize::new(budgets.textures),
            factory: RwLock::new(None),
            waker: Mutex::new(None),
            live: Arc::new(Live::default()),
            threads: threads.max(1),
            started: AtomicBool::new(false),
            loads: AtomicU64::new(0),
            load_failures: AtomicU64::new(0),
            load_nanos: AtomicU64::new(0),
            uploads: AtomicU64::new(0),
            evictions: AtomicU64::new(0),
            #[cfg(test)]
            sweeps: AtomicU64::new(0),
        });
        Self {
            handle: Arc::new(Handle { shared }),
        }
    }

    fn shared(&self) -> &Arc<Shared> {
        &self.handle.shared
    }

    /// The process's store: the one `ev_ui::run` attaches to its renderer
    /// and wakes the UI thread through, and the one an application
    /// places images from. (The toolkit's `Context` does not carry a
    /// store; until it does, this is how the application and the window
    /// stack find the same one.)
    pub fn process() -> Self {
        static PROCESS: std::sync::OnceLock<ImageStore> = std::sync::OnceLock::new();
        PROCESS.get_or_init(Self::new).clone()
    }

    /// Sets what the store calls, from a worker thread, when an image
    /// becomes ready or fails or its size becomes known. Give it the
    /// host's waker; the host coalesces wakes.
    pub fn set_waker(&self, waker: Arc<dyn Fn() + Send + Sync>) {
        *self.shared().waker.lock() = Some(waker);
    }

    /// Makes textures with `factory` from now on. A renderer calls this
    /// when it takes the store; attach before the first load.
    pub fn attach_textures(&self, factory: Arc<dyn TextureFactory>) {
        *self.shared().factory.write() = Some(factory);
    }

    pub fn budgets(&self) -> Budgets {
        let s = self.shared();
        Budgets {
            decoded: s.decoded_budget.load(Ordering::Relaxed),
            textures: s.texture_budget.load(Ordering::Relaxed),
        }
    }

    /// Changes the budgets; evicts at once what no longer fits.
    pub fn set_budgets(&self, budgets: Budgets) {
        let s = self.shared();
        s.decoded_budget.store(budgets.decoded, Ordering::Relaxed);
        s.texture_budget.store(budgets.textures, Ordering::Relaxed);
        // evict rearms: a changed budget can make held bytes reclaimable
        s.evict(&mut s.table.write());
    }

    /// Adds an image the application already has, with straight alpha.
    /// It is never evicted; [`ImageStore::remove`] drops it. The texture
    /// is made on the calling thread, so keep these small.
    pub fn insert_rgba(
        &self,
        key: ImageKey,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    ) -> Result<Image, String> {
        let s = self.shared();
        let pixels = Arc::new(Pixels::from_straight(width, height, rgba)?);
        let gpu = s.texture(&pixels)?;
        let image = s.make_image(key, &pixels, gpu);
        {
            let mut table = s.table.write();
            table.drop_image(key);
            table.drop_decoded(key);
            table.rearm();
            table.texture_bytes += image.bytes();
            let mut entry = Entry::new(Kind::Ready, None, s.now());
            entry.size = Some(image.size());
            entry.image = Some(image.clone());
            entry.pinned = true;
            table.map.insert(key, entry);
            table.changed_watched(key);
            s.evict(&mut table);
        }
        s.notify();
        Ok(image)
    }

    /// Declares `key` and starts loading it on a worker. Does nothing for
    /// a key already known (same content, same image), whatever its state.
    pub fn request(
        &self,
        key: ImageKey,
        loader: impl Fn(&LoadCtx<'_>) -> Result<Pixels, String> + Send + Sync + 'static,
    ) {
        self.begin(
            key,
            None,
            Arc::new(move |ctx| loader(ctx).map(Into::into)),
            true,
        );
    }

    /// Declares `key`, with its size when the application knows it, but
    /// loads it only when a frame draws it or comes near drawing it, or
    /// [`ImageStore::demand`] asks: the tiles of a big diagram.
    pub fn register(
        &self,
        key: ImageKey,
        size: Option<(u32, u32)>,
        loader: impl Fn(&LoadCtx<'_>) -> Result<Pixels, String> + Send + Sync + 'static,
    ) {
        self.register_loaded(key, size, move |ctx| loader(ctx).map(Into::into));
    }

    /// [`ImageStore::register`] for a loader that may return a texture
    /// ([`LoadCtx::adopt`]) where it would return pixels.
    pub fn register_loaded(
        &self,
        key: ImageKey,
        size: Option<(u32, u32)>,
        loader: impl Fn(&LoadCtx<'_>) -> Result<Loaded, String> + Send + Sync + 'static,
    ) {
        self.begin(key, size, Arc::new(loader), false);
    }

    fn begin(&self, key: ImageKey, size: Option<(u32, u32)>, loader: Loader, now: bool) {
        let s = self.shared();
        let mut table = s.table.write();
        let used = s.now();
        if let Some(entry) = table.map.get_mut(&key) {
            if entry.size.is_none() {
                entry.size = size;
            }
            if now && entry.kind == Kind::Idle {
                s.start(entry, key);
            }
        } else {
            let mut entry = Entry::new(Kind::Idle, Some(loader), used);
            entry.size = size;
            if now {
                s.start(&mut entry, key);
            }
            table.map.insert(key, entry);
        }
    }

    /// Where `key` stands. A key evicted or registered but not started
    /// starts loading here; the answer is `Pending` until it is ready.
    pub fn get(&self, key: ImageKey) -> ImageState {
        let s = self.shared();
        {
            let table = s.table.read();
            if let Some(entry) = table.map.get(&key) {
                entry.used.store(s.now(), Ordering::Relaxed);
                match (&entry.kind, &entry.image) {
                    (Kind::Ready, Some(image)) => return ImageState::Ready(image.clone()),
                    (Kind::Loading, _) => return ImageState::Pending { size: entry.size },
                    (Kind::Failed, _) => {
                        return ImageState::Failed(
                            entry.failed.clone().unwrap_or_else(|| "".into()),
                        );
                    }
                    _ => {}
                }
            } else {
                return ImageState::Failed("the image was not requested".into());
            }
        }
        let mut table = s.table.write();
        let Some(entry) = table.map.get_mut(&key) else {
            return ImageState::Failed("the image was not requested".into());
        };
        if matches!(entry.kind, Kind::Idle | Kind::Evicted) {
            s.start(entry, key);
        }
        match (&entry.kind, &entry.image) {
            (Kind::Ready, Some(image)) => ImageState::Ready(image.clone()),
            (Kind::Failed, _) => {
                ImageState::Failed(entry.failed.clone().unwrap_or_else(|| "".into()))
            }
            _ => ImageState::Pending { size: entry.size },
        }
    }

    /// Where `key` stands, without starting a load: a registered key stays
    /// idle until a frame draws or comes near drawing it. For tiles that
    /// load only when they near the view.
    pub fn peek(&self, key: ImageKey) -> ImageState {
        let s = self.shared();
        let table = s.table.read();
        let Some(entry) = table.map.get(&key) else {
            return ImageState::Failed("the image was not requested".into());
        };
        match (&entry.kind, &entry.image) {
            (Kind::Ready, Some(image)) => ImageState::Ready(image.clone()),
            (Kind::Failed, _) => {
                ImageState::Failed(entry.failed.clone().unwrap_or_else(|| "".into()))
            }
            _ => ImageState::Pending { size: entry.size },
        }
    }

    /// The size of `key` in pixels when known, without starting anything.
    pub fn size(&self, key: ImageKey) -> Option<(u32, u32)> {
        self.shared()
            .table
            .read()
            .map
            .get(&key)
            .and_then(|e| e.size)
    }

    /// The ready image of `key`, marked as drawn now; starts nothing.
    /// Renderers resolve a frame's draws through this.
    pub fn resolve(&self, key: ImageKey) -> Option<Image> {
        let s = self.shared();
        let table = s.table.read();
        let entry = table.map.get(&key)?;
        entry.used.store(s.now(), Ordering::Relaxed);
        entry.image.clone()
    }

    /// Starts loading `key` when it is registered or evicted and not
    /// loading; marks it as wanted. Cheap when there is nothing to start.
    pub fn demand(&self, key: ImageKey) {
        let s = self.shared();
        {
            let table = s.table.read();
            match table.map.get(&key) {
                None => return,
                Some(entry) => {
                    entry.used.store(s.now(), Ordering::Relaxed);
                    if !matches!(entry.kind, Kind::Idle | Kind::Evicted) {
                        return;
                    }
                }
            }
        }
        let mut table = s.table.write();
        if let Some(entry) = table.map.get_mut(&key)
            && matches!(entry.kind, Kind::Idle | Kind::Evicted)
        {
            s.start(entry, key);
        }
    }

    /// Forgets `key`, freeing what it holds (frames in flight keep their
    /// handles). A key that failed can be requested again after this.
    pub fn remove(&self, key: ImageKey) {
        let mut table = self.shared().table.write();
        table.drop_image(key);
        table.drop_decoded(key);
        table.map.remove(&key);
        table.rearm();
    }

    /// Rises each time any image becomes ready, fails, or learns its
    /// size. An application that does not track keys compares it with the
    /// value it last saw in `App::wake`.
    pub fn generation(&self) -> u64 {
        self.shared().generation.load(Ordering::Acquire)
    }

    /// Asks to be told when a row that placed `key` must be prepared
    /// again: `key` then appears once in [`ImageStore::drain_changed`]. That
    /// is when the load fails, when the size becomes known or turns out
    /// different from the one the row placed, and not when the image
    /// arrives at the size the row already holds.
    /// [`place_image`](super::place_image) asks for every pending image.
    pub fn watch(&self, key: ImageKey) {
        if let Some(entry) = self.shared().table.write().map.get_mut(&key) {
            entry.watched = true;
        }
    }

    /// Moves the watched keys that changed since the last call into `out`
    /// (appending), and returns how many. The application maps keys to the
    /// rows that placed them and bumps those rows' revisions.
    pub fn drain_changed(&self, out: &mut Vec<ImageKey>) -> usize {
        let mut table = self.shared().table.write();
        let n = table.changed.len();
        out.append(&mut table.changed);
        n
    }

    /// Starts a frame of the renderer that draws from this store: images
    /// resolved from now on count as drawn in it, and the budgets are
    /// enforced. Returns the frame number, from 1.
    pub fn advance_frame(&self) -> u64 {
        let s = self.shared();
        let now = s.clock.fetch_add(1, Ordering::AcqRel) + 1;
        // a steady frame only reads: it is under budget, or the last sweep
        // found the budget held by what frames drew and none has lapsed
        let over = s.worth_sweeping(&s.table.read());
        if over {
            s.evict(&mut s.table.write());
        }
        now
    }

    /// Counts and bytes, for reports and tests.
    pub fn stats(&self) -> ImageStats {
        let s = self.shared();
        let table = s.table.read();
        let mut stats = ImageStats {
            entries: table.map.len(),
            texture_bytes: table.texture_bytes,
            decoded_bytes: table.decoded_bytes,
            live_images: s.live.images(),
            live_bytes: s.live.bytes(),
            loads: s.loads.load(Ordering::Relaxed),
            load_failures: s.load_failures.load(Ordering::Relaxed),
            load_time: Duration::from_nanos(s.load_nanos.load(Ordering::Relaxed)),
            uploads: s.uploads.load(Ordering::Relaxed),
            evictions: s.evictions.load(Ordering::Relaxed),
            ..ImageStats::default()
        };
        for entry in table.map.values() {
            match entry.kind {
                Kind::Ready => stats.ready += 1,
                Kind::Failed => stats.failed += 1,
                Kind::Loading => stats.pending += 1,
                Kind::Idle | Kind::Evicted => {}
            }
        }
        stats
    }

    /// Whether the key is known to the store in any state.
    pub fn contains(&self, key: ImageKey) -> bool {
        self.shared().table.read().map.contains_key(&key)
    }

    /// Blocks until no load is queued or running, or `limit` passes;
    /// returns whether the store went idle. For tests, reports, and
    /// capture runs, never for the UI thread.
    pub fn wait_idle(&self, limit: Duration) -> bool {
        let s = self.shared();
        let deadline = Instant::now() + limit;
        let mut queue = s.queue.lock();
        while !(queue.jobs.is_empty() && queue.running == 0) {
            if s.idle.wait_until(&mut queue, deadline).timed_out() {
                return queue.jobs.is_empty() && queue.running == 0;
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bytes of one 16x16 image, in both budgets.
    const IMG: usize = 16 * 16 * 4;

    fn loader(_: &LoadCtx<'_>) -> Result<Pixels, String> {
        Pixels::from_straight(16, 16, vec![7; IMG])
    }

    fn key(n: u8) -> ImageKey {
        ImageKey::of(&[n])
    }

    fn sweeps(store: &ImageStore) -> u64 {
        store.shared().sweeps.load(Ordering::Relaxed)
    }

    fn budgets(bytes: usize) -> Budgets {
        Budgets {
            decoded: bytes,
            textures: bytes,
        }
    }

    /// A frame that draws `drawn`: starts it, then marks them drawn.
    fn frame(store: &ImageStore, drawn: &[ImageKey]) {
        store.advance_frame();
        for key in drawn {
            assert!(store.resolve(*key).is_some());
        }
    }

    /// Three loaded images, all drawn by the current frame, over budgets
    /// of two: the sweep after the loads found nothing it could take.
    fn stalled() -> (ImageStore, [ImageKey; 3]) {
        let store = ImageStore::with_threads(budgets(2 * IMG), 1);
        // the clock must run first, or nothing counts as drawn
        store.advance_frame();
        let keys = [key(1), key(2), key(3)];
        for k in keys {
            store.request(k, loader);
        }
        assert!(store.wait_idle(Duration::from_secs(10)));
        let stats = store.stats();
        assert_eq!((stats.ready, stats.evictions), (3, 0));
        assert!(stats.texture_bytes > 2 * IMG && stats.decoded_bytes > 2 * IMG);
        (store, keys)
    }

    #[test]
    fn a_fruitless_sweep_is_not_repeated() {
        let (store, keys) = stalled();
        let before = sweeps(&store);
        for _ in 0..5 {
            frame(&store, &keys);
        }
        assert_eq!(sweeps(&store), before, "the table was walked again");
        assert_eq!(store.stats().ready, 3, "what a frame draws stays");
    }

    #[test]
    fn a_lapsed_protection_arms_one_sweep_that_reclaims() {
        let (store, keys) = stalled();
        frame(&store, &keys);
        let before = sweeps(&store);
        // keys[2] was drawn in the frame before: still protected
        frame(&store, &keys[..2]);
        assert_eq!(sweeps(&store), before);
        // now it is not
        frame(&store, &keys[..2]);
        assert_eq!(sweeps(&store), before + 1);
        let stats = store.stats();
        assert_eq!(stats.texture_bytes, 2 * IMG);
        assert_eq!(stats.decoded_bytes, 2 * IMG);
        assert!(store.resolve(keys[0]).is_some());
        assert!(store.resolve(keys[2]).is_none());
        // under budget now: no more sweeps
        frame(&store, &keys[..2]);
        assert_eq!(sweeps(&store), before + 1);
    }

    #[test]
    fn a_budget_change_arms_one_sweep() {
        let (store, keys) = stalled();
        let before = sweeps(&store);
        // lowered: swept, nothing reclaimable, all drawn
        store.set_budgets(budgets(IMG));
        assert_eq!(sweeps(&store), before + 1);
        assert_eq!(store.stats().ready, 3);
        frame(&store, &keys);
        assert_eq!(sweeps(&store), before + 1);
        // raised but still over: swept once again, then quiet
        store.set_budgets(budgets(5 * IMG / 2));
        assert_eq!(sweeps(&store), before + 2);
        frame(&store, &keys);
        assert_eq!(sweeps(&store), before + 2);
        // raised above the bytes held: nothing to walk
        store.set_budgets(budgets(8 * IMG));
        frame(&store, &keys);
        assert_eq!(sweeps(&store), before + 2);
        // lowered again, with one image no longer drawn: it goes
        frame(&store, &keys[..2]);
        frame(&store, &keys[..2]);
        store.set_budgets(budgets(2 * IMG));
        assert_eq!(sweeps(&store), before + 3);
        assert_eq!(store.stats().texture_bytes, 2 * IMG);
        assert!(store.resolve(keys[2]).is_none());
    }

    #[test]
    fn an_image_gaining_bytes_arms_one_sweep() {
        let (store, keys) = stalled();
        // known but without bytes: the sweep walks it and takes nothing
        let late = key(9);
        store.register(late, None, loader);
        frame(&store, &keys);
        let before = sweeps(&store);
        frame(&store, &keys);
        assert_eq!(sweeps(&store), before);
        store.demand(late);
        assert!(store.wait_idle(Duration::from_secs(10)));
        assert_eq!(sweeps(&store), before + 1, "the install swept once");
        assert_eq!(store.stats().ready, 4);
        let after = sweeps(&store);
        frame(&store, &keys);
        assert!(store.resolve(late).is_some());
        frame(&store, &keys);
        assert_eq!(sweeps(&store), after);
        // the newcomer is not drawn from here on: it is what goes
        frame(&store, &keys);
        frame(&store, &keys);
        assert_eq!(sweeps(&store), after + 1);
        assert!(store.resolve(late).is_none());
        assert_eq!(store.stats().ready, 3);
    }

    #[test]
    fn a_removal_arms_one_sweep() {
        let (store, keys) = stalled();
        let idle = key(8);
        store.register(idle, None, loader);
        frame(&store, &keys);
        let before = sweeps(&store);
        frame(&store, &keys);
        assert_eq!(sweeps(&store), before);
        store.remove(idle);
        frame(&store, &keys);
        assert_eq!(sweeps(&store), before + 1);
        frame(&store, &keys);
        assert_eq!(sweeps(&store), before + 1);
        // removing one that holds bytes brings the rest under budget
        store.remove(keys[2]);
        frame(&store, &keys[..2]);
        assert_eq!(sweeps(&store), before + 1);
        assert_eq!(store.stats().ready, 2);
    }

    #[test]
    fn a_pinned_image_is_never_evicted() {
        let (store, keys) = stalled();
        store.insert_rgba(key(5), 16, 16, vec![1; IMG]).unwrap();
        let before = sweeps(&store);
        for _ in 0..4 {
            frame(&store, &keys);
        }
        assert_eq!(sweeps(&store), before);
        // nothing is drawn: loaded images go until the budget holds, the
        // pinned one stays
        frame(&store, &[]);
        frame(&store, &[]);
        assert_eq!(sweeps(&store), before + 1);
        let stats = store.stats();
        assert_eq!((stats.ready, stats.texture_bytes), (2, 2 * IMG));
        assert!(store.resolve(key(5)).is_some());
    }

    /// A renderer that takes any drawn texture as 16x16.
    struct Adopts;

    impl TextureFactory for Adopts {
        fn create(&self, _: &Pixels) -> Result<Box<dyn Any + Send + Sync>, String> {
            Ok(Box::new(()))
        }

        fn adopt(&self, drawn: Box<dyn Any + Send + Sync>) -> Result<Adopted, String> {
            Ok(((16, 16), drawn))
        }
    }

    #[test]
    fn a_loader_hands_over_a_texture_it_drew() {
        let store = ImageStore::with_threads(Budgets::default(), 1);
        let drawn = |ctx: &LoadCtx<'_>| ctx.adopt(Box::new(7u8));
        // without a renderer there is nothing to draw a texture with
        store.register_loaded(key(1), None, move |ctx| {
            assert!(!ctx.has_textures());
            drawn(ctx)
        });
        store.demand(key(1));
        assert!(store.wait_idle(Duration::from_secs(10)));
        assert!(matches!(store.peek(key(1)), ImageState::Failed(_)));

        store.attach_textures(Arc::new(Adopts));
        store.register_loaded(key(2), None, drawn);
        store.demand(key(2));
        assert!(store.wait_idle(Duration::from_secs(10)));
        let ImageState::Ready(image) = store.peek(key(2)) else {
            panic!("not ready");
        };
        // the size is the texture's, and no pixels are kept beside it
        assert_eq!((image.size(), image.gpu::<u8>()), ((16, 16), Some(&7)));
        let stats = store.stats();
        assert_eq!((stats.texture_bytes, stats.decoded_bytes), (IMG, 0));
    }
}
