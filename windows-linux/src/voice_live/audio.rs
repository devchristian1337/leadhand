//! The microphone and the speaker of a voice session, through WASAPI.
//!
//! The microphone is opened as a communications stream, which is what makes
//! Windows cancel the speaker's sound out of it (the driver's own processing,
//! or Windows 11's); it is told which speaker to listen for. Where nothing
//! cancels the echo, `EchoGate` keeps the assistant from hearing itself.
//! Windows converts both streams to the sample rates the model uses.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, AUDIO_EFFECT, AUDIO_EFFECT_STATE_ON,
    AUDIO_STREAM_CATEGORY, AudioCategory_Communications, AudioCategory_Speech, AudioClientProperties, EDataFlow, ERole,
    IAcousticEchoCancellationControl, IAudioCaptureClient, IAudioClient2, IAudioEffectsManager, IAudioRenderClient,
    IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, WAVE_FORMAT_PCM, WAVEFORMATEX, eCapture, eCommunications,
    eConsole, eRender,
};
use windows::Win32::Media::KernelStreaming::AUDIO_EFFECT_TYPE_ACOUSTIC_ECHO_CANCELLATION;
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::{PCWSTR, Result};

use super::gemini::{INPUT_RATE, OUTPUT_RATE};
use super::lock;

/// Microphone audio is handed on in pieces this long.
pub const PIECE_MS: u32 = 10;
pub const PIECE: usize = (INPUT_RATE * PIECE_MS / 1000) as usize;
/// How much speech is given to the speaker ahead of time, which is what still
/// plays after the person interrupts.
const AHEAD_MS: u32 = 40;
/// How often to look whether the person switched to another device.
const DEVICE_CHECK: Duration = Duration::from_secs(2);
/// A stream's buffer, 100 ms in the 100 ns units WASAPI counts in.
const BUFFER: i64 = 1_000_000;

/// What the audio threads, the session and the indicator share.
pub struct Audio {
    queue: Mutex<VecDeque<i16>>,
    /// Loudness from 0 to 1, as f32 bits.
    mic_level: AtomicU32,
    out_level: AtomicU32,
    muted: AtomicBool,
    closed: AtomicBool,
    /// Whether Windows cancels the echo; None until the microphone is open.
    echo_cancelled: Mutex<Option<bool>>,
    /// Why there is no microphone, or no speaker, right now.
    no_mic: Mutex<Option<String>>,
    no_speaker: Mutex<Option<String>>,
}

/// Root mean square, 0 to 1.
pub fn loudness(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples.iter().map(|&sample| (f64::from(sample) / 32768.0).powi(2)).sum();
    (sum / samples.len() as f64).sqrt() as f32
}

impl Audio {
    /// Open both devices. `heard` gets the microphone's audio in 20 ms pieces.
    pub fn start(heard: impl Fn(Vec<i16>) + Send + 'static) -> Arc<Self> {
        let audio = Arc::new(Self {
            queue: Mutex::default(),
            mic_level: AtomicU32::new(0),
            out_level: AtomicU32::new(0),
            muted: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            echo_cancelled: Mutex::new(None),
            no_mic: Mutex::new(None),
            no_speaker: Mutex::new(None),
        });
        let mic = Arc::clone(&audio);
        let _ = thread::Builder::new().name("leadhand-voice-mic".into()).spawn(move || {
            mic.keep_open("microphone", &mic.no_mic, || if mic.muted() { Ok(()) } else { mic.capture(&heard) });
        });
        let speaker = Arc::clone(&audio);
        let _ = thread::Builder::new()
            .name("leadhand-voice-speaker".into())
            .spawn(move || speaker.keep_open("speaker", &speaker.no_speaker, || speaker.render()));
        audio
    }

    /// Run a stream, and open it again when its device goes or changes.
    fn keep_open(&self, what: &str, problem: &Mutex<Option<String>>, stream: impl Fn() -> Result<()>) {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        while !self.closed.load(Ordering::SeqCst) {
            if let Err(error) = stream() {
                let said = format!("no {what}: {}", error.message());
                if lock(problem).replace(said.clone()).as_ref() != Some(&said) {
                    eprintln!("leadhand: voice: {said}");
                }
                thread::sleep(Duration::from_millis(700));
            }
            thread::sleep(Duration::from_millis(30));
        }
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
    }

    pub fn problem(&self) -> Option<String> {
        lock(&self.no_mic).clone().or_else(|| lock(&self.no_speaker).clone())
    }

    pub fn echo_cancelled(&self) -> Option<bool> {
        *lock(&self.echo_cancelled)
    }

    /// Muting closes the microphone, so Windows shows it as not in use.
    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::SeqCst);
        if muted {
            self.mic_level.store(0, Ordering::Relaxed);
        }
    }

    fn muted(&self) -> bool {
        self.muted.load(Ordering::SeqCst)
    }

    pub fn mic_level(&self) -> f32 {
        f32::from_bits(self.mic_level.load(Ordering::Relaxed))
    }

    pub fn out_level(&self) -> f32 {
        f32::from_bits(self.out_level.load(Ordering::Relaxed))
    }

    fn capture(&self, heard: &impl Fn(Vec<i16>)) -> Result<()> {
        let stream = Stream::open(eCapture, eCommunications, AudioCategory_Communications, INPUT_RATE)?;
        let cancelled = unsafe { cancel_echo(&stream) };
        let capture: IAudioCaptureClient = unsafe { stream.client.GetService()? };
        unsafe { stream.client.Start()? };
        if lock(&self.echo_cancelled).replace(cancelled) != Some(cancelled) {
            eprintln!("leadhand: voice: microphone on, echo {}", if cancelled { "cancelled by Windows" } else { "kept out here" });
        }
        *lock(&self.no_mic) = None;
        let mut gate = EchoGate::default();
        let mut pending: Vec<i16> = Vec::with_capacity(PIECE * 4);
        let mut checked = Instant::now();
        while !self.closed.load(Ordering::SeqCst) && !self.muted() {
            unsafe { WaitForSingleObject(stream.ready, 200) };
            while unsafe { capture.GetNextPacketSize()? } > 0 {
                let (mut data, mut count, mut flags) = (std::ptr::null_mut(), 0u32, 0u32);
                unsafe {
                    capture.GetBuffer(&mut data, &mut count, &mut flags, None, None)?;
                    if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                        pending.resize(pending.len() + count as usize, 0);
                    } else {
                        pending.extend_from_slice(std::slice::from_raw_parts(data.cast::<i16>(), count as usize));
                    }
                    capture.ReleaseBuffer(count)?;
                }
            }
            while pending.len() >= PIECE {
                let mut piece: Vec<i16> = pending.drain(..PIECE).collect();
                let mut level = loudness(&piece);
                if !cancelled && !gate.passes(level, self.out_level()) {
                    // Silence rather than nothing: the model tells that the
                    // person stopped talking from the stream going on.
                    piece.fill(0);
                    level = 0.0;
                }
                self.mic_level.store(level.to_bits(), Ordering::Relaxed);
                heard(piece);
            }
            if checked.elapsed() >= DEVICE_CHECK {
                checked = Instant::now();
                if stream.replaced() {
                    break;
                }
            }
        }
        let _ = unsafe { stream.client.Stop() };
        Ok(())
    }

    fn render(&self) -> Result<()> {
        let stream = Stream::open(eRender, eConsole, AudioCategory_Speech, OUTPUT_RATE)?;
        let render: IAudioRenderClient = unsafe { stream.client.GetService()? };
        let ahead = (OUTPUT_RATE * AHEAD_MS / 1000).min(unsafe { stream.client.GetBufferSize()? });
        unsafe { stream.client.Start()? };
        *lock(&self.no_speaker) = None;
        let mut checked = Instant::now();
        while !self.closed.load(Ordering::SeqCst) {
            unsafe { WaitForSingleObject(stream.ready, 200) };
            let room = ahead.saturating_sub(unsafe { stream.client.GetCurrentPadding()? });
            if room > 0 {
                let mut samples: Vec<i16> = {
                    let mut queue = lock(&self.queue);
                    let count = queue.len().min(room as usize);
                    queue.drain(..count).collect()
                };
                let level = loudness(&samples);
                samples.resize(room as usize, 0);
                unsafe {
                    let buffer = render.GetBuffer(room)?;
                    std::ptr::copy_nonoverlapping(samples.as_ptr(), buffer.cast::<i16>(), samples.len());
                    render.ReleaseBuffer(room, 0)?;
                }
                // Falls off slowly: the echo of a sound outlasts it.
                self.out_level.store(level.max(self.out_level() * 0.93).to_bits(), Ordering::Relaxed);
            }
            if checked.elapsed() >= DEVICE_CHECK {
                checked = Instant::now();
                if stream.replaced() {
                    break;
                }
            }
        }
        let _ = unsafe { stream.client.Stop() };
        Ok(())
    }
}

impl super::Speaker for Audio {
    fn play(&self, samples: &[i16]) {
        lock(&self.queue).extend(samples);
    }

    fn flush(&self) {
        lock(&self.queue).clear();
    }

    fn playing(&self) -> bool {
        !lock(&self.queue).is_empty()
    }
}

/// One open audio stream, in the format the model uses.
struct Stream {
    client: IAudioClient2,
    ready: HANDLE,
    enumerator: IMMDeviceEnumerator,
    flow: EDataFlow,
    role: ERole,
    id: String,
}

impl Stream {
    fn open(flow: EDataFlow, role: ERole, category: AUDIO_STREAM_CATEGORY, rate: u32) -> Result<Self> {
        unsafe {
            let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let device = enumerator.GetDefaultAudioEndpoint(flow, role)?;
            let id = device_id(&device)?;
            let client: IAudioClient2 = device.Activate(CLSCTX_ALL, None)?;
            client.SetClientProperties(&AudioClientProperties {
                cbSize: std::mem::size_of::<AudioClientProperties>() as u32,
                eCategory: category,
                ..Default::default()
            })?;
            let format = WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_PCM as u16,
                nChannels: 1,
                nSamplesPerSec: rate,
                nAvgBytesPerSec: rate * 2,
                nBlockAlign: 2,
                wBitsPerSample: 16,
                cbSize: 0,
            };
            let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, BUFFER, 0, &format, None)?;
            let ready = CreateEventW(None, false, false, None)?;
            let stream = Self { client, ready, enumerator, flow, role, id };
            stream.client.SetEventHandle(ready)?;
            Ok(stream)
        }
    }

    /// Whether the person chose another default device since this was opened.
    fn replaced(&self) -> bool {
        unsafe { self.enumerator.GetDefaultAudioEndpoint(self.flow, self.role) }
            .and_then(|device| device_id(&device))
            .is_ok_and(|id| id != self.id)
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.ready) };
    }
}

fn device_id(device: &IMMDevice) -> Result<String> {
    unsafe {
        let raw = device.GetId()?;
        let id = raw.to_string().unwrap_or_default();
        CoTaskMemFree(Some(raw.0.cast()));
        Ok(id)
    }
}

/// Point the microphone's echo cancellation at the speaker the assistant uses,
/// and say whether there is any.
unsafe fn cancel_echo(stream: &Stream) -> bool {
    unsafe {
        if let Ok(control) = stream.client.GetService::<IAcousticEchoCancellationControl>()
            && let Ok(speaker) = stream.enumerator.GetDefaultAudioEndpoint(eRender, eConsole)
            && let Ok(id) = speaker.GetId()
        {
            let _ = control.SetEchoCancellationRenderEndpoint(PCWSTR(id.0));
            CoTaskMemFree(Some(id.0.cast()));
        }
        let Ok(effects) = stream.client.GetService::<IAudioEffectsManager>() else { return false };
        let (mut list, mut count): (*mut AUDIO_EFFECT, u32) = (std::ptr::null_mut(), 0);
        if effects.GetAudioEffects(&mut list, &mut count).is_err() || list.is_null() {
            return false;
        }
        let on = std::slice::from_raw_parts(list, count as usize).iter().any(|effect| {
            effect.id == AUDIO_EFFECT_TYPE_ACOUSTIC_ECHO_CANCELLATION && effect.state == AUDIO_EFFECT_STATE_ON
        });
        CoTaskMemFree(Some(list.cast()));
        on
    }
}

/// Tells the person's voice from the assistant's own coming back through the
/// microphone, when Windows does not cancel it: while the assistant speaks,
/// only what is clearly louder than its echo gets through. It learns how loud
/// that echo is from what it holds back.
#[derive(Debug)]
struct EchoGate {
    /// The microphone's level over the speaker's, for echo alone.
    ratio: f32,
    /// Pieces still let through after the last loud one, so the quiet ends of
    /// words are not cut off.
    open_for: u32,
}

impl Default for EchoGate {
    fn default() -> Self {
        Self { ratio: 0.35, open_for: 0 }
    }
}

impl EchoGate {
    const AUDIBLE: f32 = 0.004;
    const LOUDER: f32 = 2.2;
    const HOLD: u32 = 400 / PIECE_MS;

    fn passes(&mut self, mic: f32, out: f32) -> bool {
        if out < Self::AUDIBLE {
            self.open_for = 0;
            return true;
        }
        if mic > (out * self.ratio * Self::LOUDER).max(0.02) {
            self.open_for = Self::HOLD;
            return true;
        }
        if self.open_for > 0 {
            self.open_for -= 1;
            return true;
        }
        self.ratio = (self.ratio * 0.985 + (mic / out) * 0.015).clamp(0.02, 2.0);
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loudness_is_zero_for_silence_and_one_at_full_scale() {
        assert_eq!(loudness(&[]), 0.0);
        assert_eq!(loudness(&[0; 320]), 0.0);
        assert!((loudness(&[i16::MIN; 320]) - 1.0).abs() < 0.001);
    }

    #[test]
    fn the_echo_is_held_back_and_a_voice_over_it_is_not() {
        let mut gate = EchoGate::default();
        assert!(gate.passes(0.001, 0.0), "nothing playing: everything passes");
        for _ in 0..200 {
            assert!(!gate.passes(0.03, 0.2), "the assistant's own voice");
        }
        assert!(gate.passes(0.12, 0.2), "the person talking over it");
        for _ in 0..EchoGate::HOLD {
            assert!(gate.passes(0.01, 0.2), "the end of their word");
        }
        assert!(!gate.passes(0.03, 0.2), "echo again");
    }
}
