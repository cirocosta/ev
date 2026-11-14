//! The Speech framework behind [`Speech`]. The recognizer, request, and
//! task live on the dictation worker that runs the engine. Only the result
//! handler runs elsewhere: on the recognizer's own serial queue, where it
//! copies text into the inbox and returns.
use super::{Authorization, Inbox, Outcome, Recognition, Speech};
use crate::Error;
use block2::RcBlock;
use objc2::{AnyThread, rc::Retained};
use objc2_avf_audio::{AVAudioFormat, AVAudioPCMBuffer};
use objc2_foundation::{NSBundle, NSError, NSLocale, NSOperationQueue, NSString, ns_string};
use objc2_speech::{
    SFSpeechAudioBufferRecognitionRequest, SFSpeechRecognitionResult, SFSpeechRecognitionTask,
    SFSpeechRecognitionTaskHint, SFSpeechRecognizer, SFSpeechRecognizerAuthorizationStatus,
};
use std::{panic::AssertUnwindSafe, sync::Arc, sync::Mutex};
use tokio::sync::oneshot;

/// Turns an Objective-C exception into an error instead of an abort.
fn native<T>(work: impl FnOnce() -> Result<T, Error>) -> Result<T, Error> {
    objc2::exception::catch(AssertUnwindSafe(|| objc2::rc::autoreleasepool(|_| work())))
        .map_err(|_| -> Error { "speech recognition failed in the framework; try again".into() })?
}

pub(super) struct Native;
impl Speech for Native {
    fn authorization(&self) -> Result<Authorization, Error> {
        // SAFETY: a class method without arguments. It reads the stored
        // answer and never prompts.
        let status = unsafe { SFSpeechRecognizer::authorizationStatus() };
        Ok(match status {
            SFSpeechRecognizerAuthorizationStatus::Authorized => Authorization::Authorized,
            SFSpeechRecognizerAuthorizationStatus::Denied => Authorization::Denied,
            SFSpeechRecognizerAuthorizationStatus::Restricted => Authorization::Restricted,
            _ => Authorization::NotDetermined,
        })
    }
    fn can_ask(&self) -> bool {
        NSBundle::mainBundle()
            .objectForInfoDictionaryKey(ns_string!("NSSpeechRecognitionUsageDescription"))
            .and_then(|value| value.downcast::<NSString>().ok())
            .is_some_and(|text| !text.to_string().trim().is_empty())
    }
    fn ask(&self) -> oneshot::Receiver<Authorization> {
        let (tx, rx) = oneshot::channel();
        let tx = Mutex::new(Some(tx));
        let answer = RcBlock::new(move |status: SFSpeechRecognizerAuthorizationStatus| {
            let status = match status {
                SFSpeechRecognizerAuthorizationStatus::Authorized => Authorization::Authorized,
                SFSpeechRecognizerAuthorizationStatus::Restricted => Authorization::Restricted,
                _ => Authorization::Denied,
            };
            if let Some(tx) = tx.lock().ok().and_then(|mut tx| tx.take()) {
                let _ = tx.send(status);
            }
        });
        // SAFETY: the framework copies the block and calls it once, on a
        // queue of its own. The caller checked `can_ask`: without the usage
        // string this call crashes the process.
        let _ = native(|| {
            unsafe { SFSpeechRecognizer::requestAuthorization(&answer) };
            Ok(())
        });
        rx
    }
    fn check(&self, locale: Option<&str>) -> Result<(), Error> {
        native(|| recognizer(locale).map(|_| ()))
    }
    fn start(
        &self,
        locale: Option<&str>,
        inbox: Arc<Inbox>,
    ) -> Result<Box<dyn Recognition>, Error> {
        native(|| {
            let recognizer = recognizer(locale)?;
            let format = format()?;
            // the default queue is the main queue, which `ev dictate` never
            // runs: results would never arrive. One operation at a time keeps
            // results in order.
            let queue = NSOperationQueue::new();
            queue.setMaxConcurrentOperationCount(1);
            queue.setName(Some(ns_string!("ev dictation speech")));
            // SAFETY: a new request, and plain property setters on objects
            // this function owns. `Running` keeps the queue as long as the
            // recognizer that uses it.
            let request = unsafe { SFSpeechAudioBufferRecognitionRequest::new() };
            unsafe {
                recognizer.setQueue(&queue);
                request.setRequiresOnDeviceRecognition(true);
                request.setShouldReportPartialResults(true);
                request.setTaskHint(SFSpeechRecognitionTaskHint::Dictation);
                request.setAddsPunctuation(true);
            }
            let sink = inbox.clone();
            let handler = RcBlock::new(
                move |result: *mut SFSpeechRecognitionResult, error: *mut NSError| {
                    // SAFETY: the framework passes, for this call, a live result
                    // and error or null pointers.
                    let (partial, outcome) = unsafe { read(result.as_ref(), error.as_ref()) };
                    sink.deliver(partial, outcome);
                },
            );
            // SAFETY: the request and handler are valid; the framework copies
            // the handler and calls it on `queue`.
            let task =
                unsafe { recognizer.recognitionTaskWithRequest_resultHandler(&request, &handler) };
            Ok(Box::new(Running {
                _recognizer: recognizer,
                _queue: queue,
                request,
                task,
                format,
                inbox,
            }) as Box<dyn Recognition>)
        })
    }
}

/// A recognizer for `locale` that recognizes on the device in the language
/// asked for. Apple may substitute another language for an unsupported one;
/// that is refused rather than transcribed.
fn recognizer(locale: Option<&str>) -> Result<Retained<SFSpeechRecognizer>, Error> {
    let requested = match locale {
        Some(id) => NSLocale::initWithLocaleIdentifier(NSLocale::alloc(), &NSString::from_str(id)),
        None => NSLocale::currentLocale(),
    };
    let wanted = requested.localeIdentifier().to_string();
    // SAFETY: an initializer taking a valid locale; it returns nil for an
    // unsupported one.
    let recognizer = unsafe {
        SFSpeechRecognizer::initWithLocale(SFSpeechRecognizer::alloc(), &requested)
    }
    .ok_or_else(|| {
        format!("speech recognition does not support {wanted}; choose codex for the dictation role")
    })?;
    // SAFETY: read-only properties of a live recognizer.
    let (effective, on_device, available) = unsafe {
        (
            recognizer.locale(),
            recognizer.supportsOnDeviceRecognition(),
            recognizer.isAvailable(),
        )
    };
    if effective.languageCode() != requested.languageCode() {
        return Err(format!(
            "speech recognition would use {} instead of {wanted}; choose codex for the dictation role",
            effective.localeIdentifier()
        )
        .into());
    }
    if !on_device {
        return Err(format!(
            "on-device speech recognition for {wanted} is not installed; turn on Dictation for that language in System Settings > Keyboard, then try again"
        )
        .into());
    }
    if !available {
        return Err("speech recognition is unavailable right now; try again".into());
    }
    Ok(recognizer)
}

/// The format frames are appended in: mono 32-bit float at the capture rate.
fn format() -> Result<Retained<AVAudioFormat>, Error> {
    // SAFETY: an initializer with a valid rate and one channel.
    unsafe {
        AVAudioFormat::initStandardFormatWithSampleRate_channels(
            AVAudioFormat::alloc(),
            f64::from(crate::audio::SAMPLE_RATE),
            1,
        )
    }
    .ok_or_else(|| "speech audio format unavailable; try again".into())
}

/// A buffer of `format` holding the PCM16 little-endian samples of `pcm`.
fn buffer(format: &AVAudioFormat, pcm: &[u8]) -> Result<Retained<AVAudioPCMBuffer>, Error> {
    let samples = pcm.as_chunks::<2>().0;
    let frames = u32::try_from(samples.len()).map_err(|_| "speech audio frame too large")?;
    // SAFETY: the buffer holds `frames` samples of one deinterleaved float
    // channel, so its first channel pointer is valid for `frames` writes.
    unsafe {
        let buffer = AVAudioPCMBuffer::initWithPCMFormat_frameCapacity(
            AVAudioPCMBuffer::alloc(),
            format,
            frames,
        )
        .ok_or("speech audio buffer unavailable; try again")?;
        buffer.setFrameLength(frames);
        let channel = (*buffer.floatChannelData()).as_ptr();
        let out = std::slice::from_raw_parts_mut(channel, samples.len());
        for (out, sample) in out.iter_mut().zip(samples) {
            *out = f32::from(i16::from_le_bytes(*sample)) / 32768.0;
        }
        Ok(buffer)
    }
}

/// Copies what one result handler call reports into owned values.
fn read(
    result: Option<&SFSpeechRecognitionResult>,
    error: Option<&NSError>,
) -> (Option<String>, Option<Outcome>) {
    if let Some(error) = error {
        // the recognizer reports silence as this error.
        let no_speech =
            error.domain().to_string() == "kAFAssistantErrorDomain" && error.code() == 1110;
        let message = format!(
            "speech recognition failed: {}; try again",
            error.localizedDescription()
        );
        return (None, Some(Outcome::Failed { message, no_speech }));
    }
    let Some(result) = result else {
        return (None, None);
    };
    // SAFETY: read-only properties of a live result.
    let (text, last) = unsafe {
        (
            result.bestTranscription().formattedString().to_string(),
            result.isFinal(),
        )
    };
    if last {
        (None, Some(Outcome::Final(text)))
    } else {
        (Some(text), None)
    }
}

/// One recognition and the objects it needs alive. Dropping it closes the
/// inbox and cancels the native task, so late results go nowhere and the
/// framework releases the model.
struct Running {
    _recognizer: Retained<SFSpeechRecognizer>,
    _queue: Retained<NSOperationQueue>,
    request: Retained<SFSpeechAudioBufferRecognitionRequest>,
    task: Retained<SFSpeechRecognitionTask>,
    format: Retained<AVAudioFormat>,
    inbox: Arc<Inbox>,
}
impl Recognition for Running {
    fn append(&mut self, pcm: &[u8]) -> Result<(), Error> {
        native(|| {
            let buffer = buffer(&self.format, pcm)?;
            // SAFETY: a valid buffer in a PCM format the request accepts.
            unsafe { self.request.appendAudioPCMBuffer(&buffer) };
            Ok(())
        })
    }
    fn end(&mut self) {
        // SAFETY: ending the audio of a live request; later appends do not
        // happen because the audio channel has closed.
        let _ = native(|| {
            unsafe { self.request.endAudio() };
            Ok(())
        });
    }
}
impl Drop for Running {
    fn drop(&mut self) {
        self.inbox.close();
        // SAFETY: cancelling a live task; a finished task ignores it.
        let _ = native(|| {
            unsafe { self.task.cancel() };
            Ok(())
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // no recognizer or permission: AVFAudio buffers only.
    #[test]
    fn frames_become_float_buffers_at_the_capture_rate() {
        let format = format().unwrap();
        let pcm: Vec<u8> = [0_i16, i16::MIN, 16384, -16384]
            .iter()
            .flat_map(|sample| sample.to_le_bytes())
            .collect();
        let buffer = buffer(&format, &pcm).unwrap();
        // SAFETY: the buffer holds four samples of one float channel.
        unsafe {
            assert_eq!(buffer.frameLength(), 4);
            let samples = std::slice::from_raw_parts((*buffer.floatChannelData()).as_ptr(), 4);
            assert_eq!(samples, [0.0, -1.0, 0.5, -0.5]);
            assert_eq!(format.sampleRate(), 24000.0);
        }
    }

    // a test binary has no app bundle, so ev never asks from one.
    #[test]
    fn a_bare_binary_cannot_ask_for_speech_permission() {
        assert!(!Native.can_ask());
    }
}
