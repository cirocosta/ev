//! `AVAudioEngine` objects belong exclusively to a lazy, parked audio worker.
use super::{
    Arc, AtomicBool, Audio, Duration, Error, FRAME_BYTES, Notify, Ordering, Updates, async_mpsc,
    mpsc, send_frame, thread,
};
use block2::RcBlock;
use objc2::{AnyThread, rc::Retained, runtime::ProtocolObject};
use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeAudio};
use objc2_avf_audio::{
    AVAudioBuffer, AVAudioCommonFormat, AVAudioConverter, AVAudioConverterInputStatus,
    AVAudioConverterOutputStatus, AVAudioEngine, AVAudioEngineConfigurationChangeNotification,
    AVAudioFormat, AVAudioInputNode, AVAudioPCMBuffer, AVAudioSinkNode, AVAudioTime,
};
use objc2_foundation::{NSNotificationCenter, NSObjectProtocol};
use std::{cell::Cell, ptr::NonNull, sync::OnceLock};

fn native_result<T>(work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    objc2::exception::catch(std::panic::AssertUnwindSafe(|| {
        objc2::rc::autoreleasepool(|_| work())
    }))
    .map_err(|_| {
        "microphone device operation failed; check System Settings and try again".to_string()
    })?
}

struct Buffer {
    frames: u32,
    planes: Vec<Vec<u8>>,
}
const CLOSED: usize = 1 << (usize::BITS - 1);
struct Admission {
    state: std::sync::atomic::AtomicUsize,
    worker: thread::Thread,
}
struct Admitted<'a>(&'a Admission);
impl Admission {
    fn enter(&self) -> Option<Admitted<'_>> {
        self.state
            .try_update(Ordering::AcqRel, Ordering::Acquire, |state| {
                (state & CLOSED == 0).then_some(state + 1)
            })
            .ok()?;
        Some(Admitted(self))
    }
    fn close(&self) {
        self.state.fetch_or(CLOSED, Ordering::AcqRel);
        while self.state.load(Ordering::Acquire) & !CLOSED != 0 {
            thread::park();
        }
    }
}
impl Drop for Admitted<'_> {
    fn drop(&mut self) {
        self.0.state.fetch_sub(1, Ordering::Release);
        self.0.worker.unpark();
    }
}

struct Feed {
    tx: async_mpsc::Sender<Audio>,
    updates: Arc<Updates>,
    started: Arc<AtomicBool>,
    changed: Arc<Notify>,
    failed: mpsc::Sender<String>,
    active: Arc<AtomicBool>,
    startup_cancel: Arc<AtomicBool>,
}
impl Feed {
    fn fail(&self, message: &str) {
        if self.active.swap(false, Ordering::AcqRel) {
            let _ = self.failed.send(message.into());
            self.changed.notify_one();
        }
    }
}
struct Start {
    feed: Feed,
    reply: tokio::sync::oneshot::Sender<Result<(), String>>,
}
enum Request {
    Start(Start),
    Stop(mpsc::SyncSender<Result<(), String>>),
}
#[derive(Clone)]
struct Worker {
    requests: mpsc::SyncSender<Request>,
    thread: thread::Thread,
}
impl Worker {
    fn get() -> Result<&'static Self, Error> {
        static WORKER: OnceLock<Result<Worker, String>> = OnceLock::new();
        WORKER
            .get_or_init(|| {
                let (requests, receive) = mpsc::sync_channel(2);
                let handle = thread::Builder::new()
                    .name("dictation-audio".into())
                    .spawn(move || unsafe { audio_worker(&receive) })
                    .map_err(|error| format!("start microphone worker: {error}"))?;
                Ok(Worker {
                    requests,
                    thread: handle.thread().clone(),
                })
            })
            .as_ref()
            .map_err(|error| error.clone().into())
    }
    fn send(&self, request: Request) -> Result<(), Error> {
        self.requests
            .try_send(request)
            .map_err(|_| "microphone worker unavailable; restart ev-view")?;
        self.thread.unpark();
        Ok(())
    }
}

pub(super) struct Attempt {
    worker: Worker,
}
impl Attempt {
    pub(super) async fn start(
        tx: async_mpsc::Sender<Audio>,
        updates: Arc<Updates>,
        started: Arc<AtomicBool>,
        changed: Arc<Notify>,
        failed: mpsc::Sender<String>,
        controls: Arc<super::ControlState>,
    ) -> Result<Self, Error> {
        Self::start_on(
            Worker::get()?,
            tx,
            updates,
            started,
            changed,
            failed,
            controls,
        )
        .await
    }
    async fn start_on(
        worker: &Worker,
        tx: async_mpsc::Sender<Audio>,
        updates: Arc<Updates>,
        started: Arc<AtomicBool>,
        changed: Arc<Notify>,
        failed: mpsc::Sender<String>,
        controls: Arc<super::ControlState>,
    ) -> Result<Self, Error> {
        let (reply, mut result) = tokio::sync::oneshot::channel();
        let active = Arc::new(AtomicBool::new(true));
        worker.send(Request::Start(Start {
            feed: Feed {
                tx,
                updates,
                started,
                changed,
                failed,
                active: active.clone(),
                startup_cancel: controls.startup_cancel.clone(),
            },
            reply,
        }))?;
        let deadline = tokio::time::sleep(Duration::from_secs(10));
        tokio::pin!(deadline);
        loop {
            if controls.startup_cancel.load(Ordering::Acquire) {
                active.store(false, Ordering::Release);
                let (reply, _) = mpsc::sync_channel(1);
                let _ = worker.send(Request::Stop(reply));
                return Err("dictation cancelled".into());
            }
            tokio::select! {
                ack = &mut result => {
                    ack.map_err(|_| "microphone worker failed; restart ev-view")??;
                    break;
                },
                () = controls.changed.notified() => {},
                () = &mut deadline => {
                    active.store(false, Ordering::Release);
                    let (reply, _) = mpsc::sync_channel(1);
                    let _ = worker.send(Request::Stop(reply));
                    return Err("microphone worker did not start; restart ev-view and try again".into());
                },
            }
        }
        Ok(Self {
            worker: worker.clone(),
        })
    }
    pub(super) fn stop(&mut self) -> Result<(), Error> {
        let (reply, result) = mpsc::sync_channel(1);
        self.worker.send(Request::Stop(reply))?;
        result
            .recv_timeout(Duration::from_secs(2))
            .map_err(|_| "microphone worker did not stop; restart ev-view")??;
        Ok(())
    }
}

struct Engine {
    native: Retained<AVAudioEngine>,
    observer: Retained<ProtocolObject<dyn NSObjectProtocol>>,
    changed: Arc<AtomicBool>,
}
impl Drop for Engine {
    fn drop(&mut self) {
        // the observer cannot outlive the worker-owned engine or its callback state.
        unsafe {
            let _ = objc2::exception::catch(std::panic::AssertUnwindSafe(|| {
                NSNotificationCenter::defaultCenter().removeObserver((*self.observer).as_ref());
                self.native.stop();
            }));
        }
    }
}
struct Recording {
    pcm: Conversion,
    input: Retained<AVAudioInputNode>,
    buffers: mpsc::Receiver<Buffer>,
    admission: Arc<Admission>,
    fast: Option<FastSink>,
}
// the IO block owns only this generation's atomic state and validated metadata.
// it never borrows Recording and does not use Admission (whose drop unparks).
struct FastSink {
    node: Retained<AVAudioSinkNode>,
    engine: Retained<AVAudioEngine>,
    envelope: Arc<super::FastEnvelope>,
    attached: bool,
}
impl FastSink {
    fn detach(&mut self) -> Result<(), String> {
        self.envelope.deactivate();
        if self.attached {
            native_result(|| unsafe {
                self.engine.detachNode(&self.node);
                Ok(())
            })?;
            self.attached = false;
        }
        Ok(())
    }
}
impl Drop for FastSink {
    fn drop(&mut self) {
        self.envelope.deactivate();
        if self.attached {
            // also covers start/prepare exceptions and cancellation after attach.
            let _ = native_result(|| unsafe {
                self.engine.pause();
                Ok(())
            });
            let _ = self.detach();
        }
    }
}

#[derive(Clone, Copy)]
struct FloatLayout {
    channels: usize,
    interleaved: bool,
    rate: f64,
}
impl FloatLayout {
    unsafe fn for_format(format: &AVAudioFormat) -> Option<Self> {
        use objc2_core_audio_types::{
            kAudioFormatFlagIsFloat, kAudioFormatFlagIsNonInterleaved, kAudioFormatFlagIsPacked,
            kAudioFormatLinearPCM,
        };
        unsafe {
            let description = format.streamDescription().as_ref();
            let interleaved = format.isInterleaved();
            let channels = format.channelCount();
            let flags = kAudioFormatFlagIsFloat
                | kAudioFormatFlagIsPacked
                | if interleaved {
                    0
                } else {
                    kAudioFormatFlagIsNonInterleaved
                };
            (format.commonFormat() == AVAudioCommonFormat::PCMFormatFloat32
                && (8000.0..=384_000.0).contains(&format.sampleRate())
                && (1..=32).contains(&channels)
                && description.mFormatID == kAudioFormatLinearPCM
                && description.mFormatFlags == flags
                && description.mBitsPerChannel == 32
                && description.mFramesPerPacket == 1
                && description.mBytesPerFrame == 4 * if interleaved { channels } else { 1 }
                && description.mBytesPerPacket == description.mBytesPerFrame)
                .then_some(Self {
                    channels: channels as usize,
                    interleaved,
                    rate: format.sampleRate(),
                })
        }
    }

    unsafe fn receive(
        self,
        envelope: &super::FastEnvelope,
        frames: u32,
        list: NonNull<objc2_core_audio_types::AudioBufferList>,
    ) {
        unsafe {
            if frames == 0 || frames > 8192 {
                return;
            }
            let count = if self.interleaved { 1 } else { self.channels };
            if list.as_ref().mNumberBuffers as usize != count {
                return;
            }
            let planes = std::slice::from_raw_parts(
                std::ptr::addr_of!((*list.as_ptr()).mBuffers)
                    .cast::<objc2_core_audio_types::AudioBuffer>(),
                count,
            );
            let width = if self.interleaved { self.channels } else { 1 };
            if planes.iter().any(|plane| {
                plane.mNumberChannels as usize != width
                    || plane.mData.is_null()
                    || !plane.mData.cast::<f32>().is_aligned()
                    || (plane.mDataByteSize as usize) < frames as usize * width * 4
            }) {
                return;
            }
            envelope.push(frames as usize, self.rate, |frame| {
                let mut peak = 0.0_f32;
                for plane in planes {
                    let samples = plane.mData.cast::<f32>();
                    for channel in 0..width {
                        let sample = (*samples.add(frame * width + channel)).abs();
                        if sample.is_finite() {
                            peak = peak.max(sample);
                        }
                    }
                }
                peak
            });
        }
    }
}

unsafe fn fast_sink(
    native: &Retained<AVAudioEngine>,
    input: &AVAudioInputNode,
    source: &AVAudioFormat,
    updates: &Updates,
) -> Result<Option<FastSink>, String> {
    unsafe {
        if !updates.waveform_enabled {
            return Ok(None);
        }
        let Some(layout) = FloatLayout::for_format(source) else {
            return Ok(None);
        };
        let envelope = Arc::new(super::FastEnvelope::new());
        let state = envelope.clone();
        let block = RcBlock::new(
            move |_: NonNull<objc2_core_audio_types::AudioTimeStamp>,
                  frames: u32,
                  list: NonNull<objc2_core_audio_types::AudioBufferList>| {
                layout.receive(&state, frames, list);
                0_i32
            },
        );
        let node = AVAudioSinkNode::initWithReceiverBlock(
            AVAudioSinkNode::alloc(),
            RcBlock::as_ptr(&block),
        );
        let mut sink = FastSink {
            node,
            engine: native.clone(),
            envelope,
            attached: false,
        };
        // mark before attach so an Objective-C exception also takes cleanup.
        sink.attached = true;
        native_result(|| {
            native.attachNode(&sink.node);
            native.connect_to_format(input, &sink.node, Some(source));
            Ok(())
        })?;
        let _ = updates.fast.set(sink.envelope.clone());
        Ok(Some(sink))
    }
}

struct Conversion {
    feed: Feed,
    converter: Retained<AVAudioConverter>,
    target: Retained<AVAudioFormat>,
    source: Retained<AVAudioFormat>,
    frames: usize,
    loudest: f64,
    pending: Vec<u8>,
}

// all calls below execute on this one worker. Native callbacks only copy and
// try_send bounded buffers; they never convert, call providers, or wait for I/O.
unsafe fn audio_worker(requests: &mpsc::Receiver<Request>) {
    let mut engine: Option<Engine> = None;
    let mut recording: Option<Recording> = None;
    loop {
        if engine
            .as_ref()
            .is_some_and(|e| e.changed.swap(false, Ordering::AcqRel))
        {
            if let Some(mut active) = recording.take() {
                active.pcm.feed.fail("microphone device changed; try again");
                let _ =
                    native_result(|| unsafe { stop(engine.as_ref().unwrap(), &mut active, false) });
            }
            engine = None;
        }
        if let Ok(request) = requests.try_recv() {
            match request {
                Request::Start(start) => {
                    let result = if recording.is_some() {
                        Err("microphone is already active; try again".into())
                    } else {
                        native_result(|| unsafe { begin(&mut engine, start.feed) })
                            .map(|active| recording = Some(active))
                    };
                    if result.is_err() && recording.is_none() {
                        engine = None;
                    }
                    let _ = start.reply.send(result);
                }
                Request::Stop(reply) => {
                    let result = if let Some(mut active) = recording.take() {
                        native_result(|| unsafe {
                            stop(
                                engine.as_ref().expect("recording engine"),
                                &mut active,
                                true,
                            )
                        })
                    } else {
                        Ok(())
                    };
                    if result.is_err() {
                        engine = None;
                    }
                    let _ = reply.send(result);
                }
            }
            continue;
        }
        if let Some(active) = recording.as_mut() {
            if !active.pcm.feed.active.load(Ordering::Acquire) {
                let mut active = recording.take().unwrap();
                let _ =
                    native_result(|| unsafe { stop(engine.as_ref().unwrap(), &mut active, false) });
                engine = None;
                continue;
            }
            if let Ok(buffer) = active.buffers.try_recv() {
                if let Err(error) =
                    native_result(|| unsafe { convert_raw(&mut active.pcm, &buffer) })
                {
                    active.pcm.feed.fail(&error);
                }
                continue;
            }
        }
        thread::park();
    }
}

unsafe fn new_engine() -> Engine {
    unsafe {
        let native = AVAudioEngine::new();
        let changed = Arc::new(AtomicBool::new(false));
        let flag = changed.clone();
        let worker = thread::current();
        let observer = NSNotificationCenter::defaultCenter()
            .addObserverForName_object_queue_usingBlock(
                Some(AVAudioEngineConfigurationChangeNotification),
                Some(&native),
                None,
                &RcBlock::new(move |_: NonNull<objc2_foundation::NSNotification>| {
                    flag.store(true, Ordering::Release);
                    worker.unpark();
                }),
            );
        Engine {
            native,
            observer,
            changed,
        }
    }
}

unsafe fn target_format() -> Option<Retained<AVAudioFormat>> {
    unsafe {
        AVAudioFormat::initWithCommonFormat_sampleRate_channels_interleaved(
            AVAudioFormat::alloc(),
            AVAudioCommonFormat::PCMFormatInt16,
            24000.0,
            1,
            true,
        )
    }
}

#[allow(clippy::too_many_lines)]
unsafe fn begin(engine: &mut Option<Engine>, feed: Feed) -> Result<Recording, String> {
    unsafe {
        if !feed.active.load(Ordering::Acquire) || feed.startup_cancel.load(Ordering::Acquire) {
            return Err("dictation cancelled".into());
        }
        if AVCaptureDevice::authorizationStatusForMediaType(
            AVMediaTypeAudio.ok_or("microphone media type unavailable")?,
        ) != AVAuthorizationStatus::Authorized
        {
            return Err(
                "microphone needs permission in System Settings; restart ev and try again".into(),
            );
        }
        if engine.is_none() {
            *engine = Some(new_engine());
        }
        let native = &engine.as_ref().unwrap().native;
        let input = native.inputNode();
        let source = input.outputFormatForBus(0);
        if !(8000.0..=384_000.0).contains(&source.sampleRate())
            || source.channelCount() == 0
            || source.channelCount() > 32
        {
            return Err("microphone format unavailable; try again".into());
        }
        let target = target_format().ok_or("microphone target format unavailable; try again")?;
        let converter =
            AVAudioConverter::initFromFormat_toFormat(AVAudioConverter::alloc(), &source, &target)
                .ok_or("microphone converter unavailable; try again")?;
        let (send, buffers) = mpsc::sync_channel(32);
        let active = feed.active.clone();
        let failure = feed.failed.clone();
        let changed = feed.changed.clone();
        let worker = thread::current();
        let admission = Arc::new(Admission {
            state: std::sync::atomic::AtomicUsize::new(0),
            worker: worker.clone(),
        });
        let gate = admission.clone();
        let tap = RcBlock::new(
            move |buffer: NonNull<AVAudioPCMBuffer>, _: NonNull<AVAudioTime>| {
                let Some(_admitted) = gate.enter() else {
                    return;
                };
                if !active.load(Ordering::Acquire) {
                    return;
                }
                let buffer = buffer.as_ref();
                let copy = native_result(|| {
                    copy_buffer(buffer).map_err(|()| "invalid capture buffer".into())
                })
                .map_err(|_| ());
                if copy
                    .and_then(|buffer| send.try_send(buffer).map_err(|_| ()))
                    .is_err()
                    && active.swap(false, Ordering::AcqRel)
                {
                    let _ = failure.send("microphone capture queue overflow; try again".into());
                    changed.notify_one();
                }
                worker.unpark();
            },
        );
        if feed.startup_cancel.load(Ordering::Acquire) {
            return Err("dictation cancelled".into());
        }
        let fast = fast_sink(native, &input, &source, &feed.updates)?;
        input.installTapOnBus_bufferSize_format_block(0, 512, Some(&source), RcBlock::as_ptr(&tap));
        native.prepare();
        if feed.startup_cancel.load(Ordering::Acquire) {
            admission.close();
            input.removeTapOnBus(0);
            return Err("dictation cancelled".into());
        }
        if native.startAndReturnError().is_err() {
            feed.active.store(false, Ordering::Release);
            admission.close();
            native.pause();
            input.removeTapOnBus(0);
            return Err("microphone capture failed; check System Settings and try again".into());
        }
        if !feed.active.load(Ordering::Acquire) || feed.startup_cancel.load(Ordering::Acquire) {
            admission.close();
            native.pause();
            input.removeTapOnBus(0);
            return Err("dictation cancelled".into());
        }
        Ok(Recording {
            input,
            admission,
            fast,
            buffers,
            pcm: Conversion {
                feed,
                converter,
                target,
                source,
                frames: 0,
                loudest: 0.0,
                pending: Vec::with_capacity(FRAME_BYTES),
            },
        })
    }
}

unsafe fn copy_buffer(buffer: &AVAudioPCMBuffer) -> Result<Buffer, ()> {
    unsafe {
        let list = buffer.audioBufferList();
        let count = list.as_ref().mNumberBuffers as usize;
        if buffer.frameLength() > 8192 || count == 0 || count > 32 {
            return Err(());
        }
        let planes = std::slice::from_raw_parts(
            std::ptr::addr_of!((*list.as_ptr()).mBuffers)
                .cast::<objc2_core_audio_types::AudioBuffer>(),
            count,
        );
        if planes
            .iter()
            .map(|plane| u64::from(plane.mDataByteSize))
            .sum::<u64>()
            > 2 * 1024 * 1024
        {
            return Err(());
        }
        let mut copied = Vec::with_capacity(count);
        for plane in planes {
            if plane.mData.is_null() {
                return Err(());
            }
            copied.push(
                std::slice::from_raw_parts(plane.mData.cast::<u8>(), plane.mDataByteSize as usize)
                    .to_vec(),
            );
        }
        Ok(Buffer {
            frames: buffer.frameLength(),
            planes: copied,
        })
    }
}
unsafe fn convert_raw(active: &mut Conversion, raw: &Buffer) -> Result<(), String> {
    if raw.frames == 0 {
        return Ok(());
    }
    unsafe {
        let buffer = AVAudioPCMBuffer::initWithPCMFormat_frameCapacity(
            AVAudioPCMBuffer::alloc(),
            &active.source,
            raw.frames,
        )
        .ok_or("microphone input buffer unavailable; try again")?;
        buffer.setFrameLength(raw.frames);
        let list = buffer.mutableAudioBufferList();
        if list.as_ref().mNumberBuffers as usize != raw.planes.len() {
            return Err("microphone format changed; try again".into());
        }
        let planes = std::slice::from_raw_parts_mut(
            std::ptr::addr_of_mut!((*list.as_ptr()).mBuffers)
                .cast::<objc2_core_audio_types::AudioBuffer>(),
            raw.planes.len(),
        );
        for (plane, data) in planes.iter_mut().zip(&raw.planes) {
            if plane.mData.is_null() || (plane.mDataByteSize as usize) < data.len() {
                return Err("microphone format changed; try again".into());
            }
            std::ptr::copy_nonoverlapping(data.as_ptr(), plane.mData.cast::<u8>(), data.len());
            plane.mDataByteSize = u32::try_from(data.len())
                .map_err(|_| "microphone input buffer too large; try again")?;
        }
        convert(active, Some(&buffer)).map(|_| ())
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
unsafe fn convert(
    active: &mut Conversion,
    buffer: Option<&AVAudioPCMBuffer>,
) -> Result<AVAudioConverterOutputStatus, String> {
    unsafe {
        let capacity = buffer.map_or(4096, |buffer| {
            ((f64::from(buffer.frameLength()) * 24000.0 / buffer.format().sampleRate()).ceil()
                as u32)
                .saturating_add(32)
        });
        let pcm = AVAudioPCMBuffer::initWithPCMFormat_frameCapacity(
            AVAudioPCMBuffer::alloc(),
            &active.target,
            capacity,
        )
        .ok_or("microphone output buffer unavailable; try again")?;
        let supplied = Cell::new(false);
        let buffer = buffer.map(|buffer| {
            Retained::retain(std::ptr::from_ref(buffer).cast_mut()).expect("live input buffer")
        });
        let input = RcBlock::new(
            move |_: u32, mut status: NonNull<AVAudioConverterInputStatus>| {
                if let Some(buffer) = &buffer {
                    if !supplied.replace(true) {
                        *status.as_mut() = AVAudioConverterInputStatus::HaveData;
                        return (Retained::as_ptr(buffer))
                            .cast_mut()
                            .cast::<AVAudioBuffer>();
                    }
                    *status.as_mut() = AVAudioConverterInputStatus::NoDataNow;
                } else {
                    *status.as_mut() = AVAudioConverterInputStatus::EndOfStream;
                }
                std::ptr::null_mut()
            },
        );
        let mut error = None;
        let status = active.converter.convertToBuffer_error_withInputFromBlock(
            &pcm,
            Some(&mut error),
            RcBlock::as_ptr(&input),
        );
        if error.is_some() || status == AVAudioConverterOutputStatus::Error {
            return Err("microphone conversion failed; try again".into());
        }
        let count = pcm.frameLength() as usize;
        if count > 0 {
            let channels = pcm.int16ChannelData();
            if channels.is_null() {
                return Err("microphone returned no PCM samples; try again".into());
            }
            let samples = std::slice::from_raw_parts((*channels).as_ptr(), count);
            for sample in samples {
                active.pending.extend_from_slice(&sample.to_le_bytes());
                if active.pending.len() == FRAME_BYTES {
                    let bytes =
                        std::mem::replace(&mut active.pending, Vec::with_capacity(FRAME_BYTES));
                    if !send_frame(
                        &active.feed.tx,
                        bytes,
                        &active.feed.updates,
                        &mut active.frames,
                        &mut active.loudest,
                    ) {
                        return Err("dictation audio buffer overflow; try again".into());
                    }
                }
            }
            if !active.feed.started.swap(true, Ordering::AcqRel) {
                active.feed.changed.notify_one();
            }
        }
        Ok(status)
    }
}
unsafe fn stop(engine: &Engine, active: &mut Recording, drain: bool) -> Result<(), String> {
    unsafe {
        // close admission and wait for accepted callbacks before draining. Late
        // callbacks see CLOSED; no native storage or queue crosses attempts.
        if let Some(fast) = &active.fast {
            fast.envelope.deactivate();
        }
        active.pcm.feed.active.store(false, Ordering::Release);
        active.admission.close();
        engine.native.pause();
        if let Some(mut fast) = active.fast.take() {
            fast.detach()?;
        }
        active.input.removeTapOnBus(0);
        if drain {
            while let Ok(buffer) = active.buffers.try_recv() {
                convert_raw(&mut active.pcm, &buffer)?;
            }
            finish_conversion(&mut active.pcm)?;
        }
        Ok(())
    }
}

unsafe fn finish_conversion(active: &mut Conversion) -> Result<(), String> {
    unsafe {
        let mut ended = false;
        for _ in 0..16 {
            if convert(active, None)? == AVAudioConverterOutputStatus::EndOfStream {
                ended = true;
                break;
            }
        }
        if !ended {
            return Err("microphone converter did not drain; try again".into());
        }
        if !active.pending.is_empty() {
            let bytes = std::mem::take(&mut active.pending);
            if !send_frame(
                &active.feed.tx,
                bytes,
                &active.feed.updates,
                &mut active.frames,
                &mut active.loudest,
            ) {
                return Err("dictation audio buffer overflow; try again".into());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // synthetic buffers only: no engine input, device or permission access.
    #[test]
    fn fast_float_layouts_validate_bounds_and_unsupported_formats_keep_tap_fallback() {
        unsafe {
            let unsupported = target_format().unwrap();
            assert!(FloatLayout::for_format(&unsupported).is_none());
            let updates = Updates::with_waveform(true);
            assert!(updates.fast.get().is_none());
            updates.waveform(&i16::MIN.to_le_bytes().repeat(120));
            assert_eq!(updates.pending.lock().unwrap().waveform.unwrap()[31], 1.0);
            for interleaved in [false, true] {
                let format = AVAudioFormat::initWithCommonFormat_sampleRate_channels_interleaved(
                    AVAudioFormat::alloc(),
                    AVAudioCommonFormat::PCMFormatFloat32,
                    48000.0,
                    2,
                    interleaved,
                )
                .unwrap();
                let layout = FloatLayout::for_format(&format).unwrap();
                let buffer = AVAudioPCMBuffer::initWithPCMFormat_frameCapacity(
                    AVAudioPCMBuffer::alloc(),
                    &format,
                    240,
                )
                .unwrap();
                buffer.setFrameLength(240);
                let list = buffer.mutableAudioBufferList();
                let count = if interleaved { 1 } else { 2 };
                let planes = std::slice::from_raw_parts_mut(
                    std::ptr::addr_of_mut!((*list.as_ptr()).mBuffers)
                        .cast::<objc2_core_audio_types::AudioBuffer>(),
                    count,
                );
                for plane in &mut *planes {
                    std::slice::from_raw_parts_mut(
                        plane.mData.cast::<f32>(),
                        plane.mDataByteSize as usize / 4,
                    )
                    .fill(-0.5);
                }
                let envelope = super::super::FastEnvelope::new();
                let bytes = planes[0].mDataByteSize;
                planes[0].mDataByteSize = 0;
                layout.receive(&envelope, 240, list);
                assert!(envelope.snapshot(0).is_none());
                planes[0].mDataByteSize = bytes;
                let channels = planes[0].mNumberChannels;
                planes[0].mNumberChannels = 0;
                layout.receive(&envelope, 240, list);
                assert!(envelope.snapshot(0).is_none());
                planes[0].mNumberChannels = channels;
                layout.receive(&envelope, 8193, list);
                assert!(envelope.snapshot(0).is_none());
                layout.receive(&envelope, 240, list);
                assert_eq!(envelope.snapshot(0).unwrap().1[31], 0.5);
            }
        }
    }

    #[test]
    fn fast_sink_detaches_and_deactivates_on_worker_without_input_access() {
        unsafe {
            let engine = AVAudioEngine::new();
            let envelope = Arc::new(super::super::FastEnvelope::new());
            let state = envelope.clone();
            let block = RcBlock::new(
                move |_: NonNull<objc2_core_audio_types::AudioTimeStamp>,
                      _: u32,
                      _: NonNull<objc2_core_audio_types::AudioBufferList>| {
                    state.push(240, 48000.0, |_| 0.5);
                    0_i32
                },
            );
            let node = AVAudioSinkNode::initWithReceiverBlock(
                AVAudioSinkNode::alloc(),
                RcBlock::as_ptr(&block),
            );
            engine.attachNode(&node);
            let mut sink = FastSink {
                node,
                engine: engine.clone(),
                envelope: envelope.clone(),
                attached: true,
            };
            sink.detach().unwrap();
            assert!(!sink.attached);
            envelope.push(240, 48000.0, |_| unreachable!());
            assert!(envelope.snapshot(0).is_none());
            sink.detach().unwrap();
            drop(sink);
            // same engine can host another node; no inputNode or hardware start.
            let node = AVAudioSinkNode::initWithReceiverBlock(
                AVAudioSinkNode::alloc(),
                RcBlock::as_ptr(&block),
            );
            engine.attachNode(&node);
            engine.detachNode(&node);
        }
    }

    #[test]
    fn admission_close_waits_for_accepted_callback_and_rejects_stale_generation() {
        let admission = Arc::new(Admission {
            state: std::sync::atomic::AtomicUsize::new(0),
            worker: thread::current(),
        });
        let callback = admission.clone();
        let (entered, ready) = mpsc::sync_channel(1);
        let (release, released) = mpsc::sync_channel(1);
        let (published, received) = mpsc::sync_channel(1);
        let worker = thread::spawn(move || {
            let _admitted = callback.enter().unwrap();
            entered.send(()).unwrap();
            released.recv().unwrap();
            published.send(vec![1, 2, 3]).unwrap();
        });
        ready.recv().unwrap();
        release.send(()).unwrap();
        admission.close();
        assert_eq!(received.try_recv().unwrap(), vec![1, 2, 3]);
        assert!(admission.enter().is_none());
        let next = Admission {
            state: std::sync::atomic::AtomicUsize::new(0),
            worker: thread::current(),
        };
        assert!(next.enter().is_some());
        assert!(
            admission.enter().is_none(),
            "old callbacks cannot enter a new generation"
        );
        worker.join().unwrap();
    }

    #[test]
    fn closed_admission_cannot_gain_inflight_work_from_late_callbacks() {
        let admission = Arc::new(Admission {
            state: std::sync::atomic::AtomicUsize::new(CLOSED),
            worker: thread::current(),
        });
        thread::scope(|scope| {
            for _ in 0..4 {
                let admission = &admission;
                scope.spawn(move || {
                    for _ in 0..10000 {
                        assert!(admission.enter().is_none());
                    }
                });
            }
            for _ in 0..10000 {
                assert_eq!(
                    admission.state.load(Ordering::Acquire),
                    CLOSED,
                    "close may park only for callbacks admitted before closure"
                );
            }
        });
    }

    #[tokio::test]
    async fn canceled_native_start_ack_is_prompt_and_cannot_activate_later() {
        let (requests, receive) = mpsc::sync_channel(2);
        let (entered, entered_rx) = mpsc::sync_channel(1);
        let (release, release_rx) = mpsc::sync_channel(1);
        let native = thread::spawn(move || {
            let Request::Start(start) = receive.recv().unwrap() else {
                panic!("expected start");
            };
            entered.send(()).unwrap();
            release_rx.recv().unwrap();
            assert!(start.feed.startup_cancel.load(Ordering::Acquire));
            assert!(!start.feed.active.load(Ordering::Acquire));
            let _ = start.reply.send(Err("dictation cancelled".into()));
            let Request::Stop(reply) = receive.recv().unwrap() else {
                panic!("expected stop");
            };
            let _ = reply.send(Ok(()));
        });
        let worker = Worker {
            requests,
            thread: native.thread().clone(),
        };
        let (control, controls) = super::super::channel();
        let (tx, _audio) = async_mpsc::channel(2);
        let (failed, _failure) = mpsc::channel();
        let pending = tokio::spawn(async move {
            Attempt::start_on(
                &worker,
                tx,
                Arc::new(Updates::default()),
                Arc::new(AtomicBool::new(false)),
                Arc::new(Notify::new()),
                failed,
                controls.state,
            )
            .await
        });
        // the async task must run before waiting on the fake native worker.
        tokio::task::yield_now().await;
        entered_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        control.send(super::super::Command::Cancel);
        let result = tokio::time::timeout(Duration::from_millis(200), pending)
            .await
            .unwrap()
            .unwrap();
        assert!(result.err().unwrap().to_string().contains("cancelled"));
        release.send(()).unwrap();
        native.join().unwrap();
    }

    #[tokio::test]
    async fn finish_request_does_not_mark_capture_aborted_before_worker_drains() {
        let (requests, receive) = mpsc::sync_channel(2);
        let (drained, drain_rx) = mpsc::sync_channel(1);
        let native = thread::spawn(move || {
            let Request::Start(start) = receive.recv().unwrap() else {
                panic!("expected start");
            };
            start.reply.send(Ok(())).unwrap();
            let Request::Stop(reply) = receive.recv().unwrap() else {
                panic!("expected stop");
            };
            // this is the worker's abort check before servicing the stop request.
            assert!(
                start.feed.active.load(Ordering::Acquire),
                "finish must not take the discard-on-abort path"
            );
            let pending_pcm = vec![7, 8, 9, 10];
            start.feed.active.store(false, Ordering::Release);
            drained.send(pending_pcm).unwrap();
            reply.send(Ok(())).unwrap();
        });
        let worker = Worker {
            requests,
            thread: native.thread().clone(),
        };
        let (tx, _audio) = async_mpsc::channel(2);
        let (failed, _failure) = mpsc::channel();
        let mut attempt = Attempt::start_on(
            &worker,
            tx,
            Arc::new(Updates::default()),
            Arc::new(AtomicBool::new(false)),
            Arc::new(Notify::new()),
            failed,
            super::super::channel().1.state,
        )
        .await
        .unwrap();
        attempt.stop().unwrap();
        assert_eq!(drain_rx.recv().unwrap(), vec![7, 8, 9, 10]);
        native.join().unwrap();
    }

    #[tokio::test]
    #[ignore = "requires explicit local microphone authorization; memory-only capture, no provider"]
    async fn authorized_capture_only_startup_timing_five_attempts() {
        let _lease = crate::audio::MicrophoneLease::for_dictation().unwrap();
        let attempts = std::env::var("EV_DICTATION_TIMING_ATTEMPTS")
            .map_or(5, |value| value.parse::<usize>().expect("attempt count"));
        assert!((1..=5).contains(&attempts));
        for attempt in 1..=attempts {
            let (audio, _discard) = async_mpsc::channel(15001);
            let (failed, failure) = mpsc::channel();
            let started = Arc::new(AtomicBool::new(false));
            let changed = Arc::new(Notify::new());
            let request = std::time::Instant::now();
            let mut capture = Attempt::start(
                audio,
                Arc::new(Updates::default()),
                started.clone(),
                changed.clone(),
                failed,
                super::super::channel().1.state,
            )
            .await
            .unwrap();
            let native_started = std::time::Instant::now();
            let ready = tokio::time::timeout(Duration::from_secs(1), async {
                while !started.load(Ordering::Acquire) {
                    if let Ok(error) = failure.try_recv() {
                        return Err(error);
                    }
                    changed.notified().await;
                }
                Ok(())
            })
            .await;
            let first_pcm = std::time::Instant::now();
            // stop even on readiness failure, before inspecting the result.
            let stopped = capture.stop();
            let stop_time = std::time::Instant::now();
            stopped.unwrap();
            ready
                .expect("no PCM within one second of native start")
                .unwrap();
            println!(
                "capture-only attempt={attempt} request_to_native_ms={:.3} request_to_first_pcm_ms={:.3} capture_to_stop_ms={:.3}",
                native_started.duration_since(request).as_secs_f64() * 1000.0,
                first_pcm.duration_since(request).as_secs_f64() * 1000.0,
                stop_time.duration_since(native_started).as_secs_f64() * 1000.0
            );
        }
    }

    // no engine/inputNode/permission access: actual native conversion of synthetic buffers.
    #[test]
    fn synthetic_native_copy_resamples_reframes_and_drains_tail_without_microphone() {
        unsafe {
            for size in [256_u32, 1024] {
                let source = AVAudioFormat::initWithCommonFormat_sampleRate_channels_interleaved(
                    AVAudioFormat::alloc(),
                    AVAudioCommonFormat::PCMFormatFloat32,
                    48000.0,
                    2,
                    false,
                )
                .unwrap();
                let target = target_format().unwrap();
                let converter = AVAudioConverter::initFromFormat_toFormat(
                    AVAudioConverter::alloc(),
                    &source,
                    &target,
                )
                .unwrap();
                let (tx, mut audio) = async_mpsc::channel(128);
                let (failed, errors) = mpsc::channel();
                let started = Arc::new(AtomicBool::new(false));
                let mut conversion = Conversion {
                    feed: Feed {
                        tx,
                        updates: Arc::new(Updates::default()),
                        started: started.clone(),
                        changed: Arc::new(Notify::new()),
                        failed,
                        active: Arc::new(AtomicBool::new(true)),
                        startup_cancel: Arc::new(AtomicBool::new(false)),
                    },
                    converter,
                    source: source.clone(),
                    target,
                    frames: 0,
                    loudest: 0.0,
                    pending: Vec::new(),
                };
                // 8192 source samples plus an awkward final buffer exercise partial-frame drain.
                let lengths = std::iter::repeat_n(size, (8192 / size) as usize).chain([118]);
                for length in lengths {
                    let buffer = AVAudioPCMBuffer::initWithPCMFormat_frameCapacity(
                        AVAudioPCMBuffer::alloc(),
                        &source,
                        length,
                    )
                    .unwrap();
                    buffer.setFrameLength(length);
                    let pointers = buffer.floatChannelData();
                    for channel in 0..2 {
                        std::slice::from_raw_parts_mut(
                            (*pointers.add(channel)).as_ptr(),
                            length as usize,
                        )
                        .fill(0.25);
                    }
                    let raw = copy_buffer(&buffer).unwrap();
                    for channel in 0..2 {
                        std::slice::from_raw_parts_mut(
                            (*pointers.add(channel)).as_ptr(),
                            length as usize,
                        )
                        .fill(0.0);
                    }
                    assert!(
                        raw.planes[0].iter().any(|byte| *byte != 0),
                        "copy owns independent sample storage"
                    );
                    convert_raw(&mut conversion, &raw).unwrap();
                }
                assert!(started.load(Ordering::Acquire));
                finish_conversion(&mut conversion).unwrap();
                let mut frames = Vec::new();
                while let Ok(frame) = audio.try_recv() {
                    frames.push(frame.pcm);
                }
                assert!(
                    frames[..frames.len() - 1]
                        .iter()
                        .all(|frame| frame.len() == FRAME_BYTES)
                );
                assert!(frames.last().unwrap().len() < FRAME_BYTES);
                let bytes = frames.concat();
                assert_eq!(
                    bytes.len(),
                    8_310,
                    "48k stereo -> 24k mono preserves sample duration including converter tail"
                );
                assert!(
                    bytes
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .any(|sample| i16::from_le_bytes(*sample) > 1000)
                );
                assert!(errors.try_recv().is_err());
            }
        }
    }
}
