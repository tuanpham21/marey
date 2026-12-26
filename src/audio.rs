//! Short, synthesized mechanical cues. COM and the render client never leave their worker.
use std::{
    sync::{
        atomic::{AtomicBool, AtomicU8, Ordering},
        mpsc::{self, Receiver, SyncSender},
        Arc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows::Win32::{Media::Audio::*, System::Com::*, UI::WindowsAndMessaging::IsGUIThread};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum TactileCue {
    ShutterFreeze,
    VernierTick,
    WitnessCaught,
    FaultPing,
}
const RATE: usize = 48_000;
const LIMIT: f32 = 0.075; // -22.50 dBFS, including simultaneous cues.
const CUES: [TactileCue; 4] = [
    TactileCue::ShutterFreeze,
    TactileCue::VernierTick,
    TactileCue::WitnessCaught,
    TactileCue::FaultPing,
];
type ImpulseSpec = ([(f32, f32, f32); 3], f32, Option<(f32, f32)>);

fn impulse(cue: TactileCue) -> Vec<f32> {
    // Each tuple is a damped mode: Hz, amplitude-decay seconds, gain.
    let (modes, duration, second): ImpulseSpec = match cue {
        TactileCue::ShutterFreeze => (
            [
                (730., 0.012, 0.031),
                (1870., 0.008, 0.022),
                (3330., 0.005, 0.012),
            ],
            0.095,
            Some((0.016, 0.45)),
        ),
        TactileCue::VernierTick => (
            [
                (980., 0.008, 0.021),
                (2310., 0.0045, 0.010),
                (3890., 0.003, 0.007),
            ],
            0.044,
            None,
        ),
        TactileCue::WitnessCaught => (
            [
                (510., 0.018, 0.027),
                (1020., 0.013, 0.016),
                (1530., 0.010, 0.008),
            ],
            0.145,
            Some((0.047, 0.78)),
        ),
        TactileCue::FaultPing => (
            [
                (205., 0.017, 0.029),
                (422., 0.011, 0.012),
                (690., 0.007, 0.007),
            ],
            0.092,
            None,
        ),
    };
    let strike = |t: f32| {
        let attack = (t / 0.00085).clamp(0., 1.);
        modes
            .iter()
            .map(|&(hz, tau, g)| g * (-t / tau).exp() * (std::f32::consts::TAU * hz * t).sin())
            .sum::<f32>()
            * attack
    };
    let n = (duration * RATE as f32) as usize;
    (0..n)
        .map(|i| {
            let t = i as f32 / RATE as f32;
            let tail = ((n - 1 - i) as f32 / 96.).min(1.);
            (strike(t)
                + second
                    .filter(|&(delay, _)| t >= delay)
                    .map_or(0., |(delay, g)| g * strike(t - delay)))
                * tail
        })
        .collect()
}
struct Mixer {
    bank: [Vec<f32>; 4],
    voices: [Option<(usize, usize)>; 8],
    gain: f32,
}
impl Mixer {
    fn new() -> Self {
        Self {
            bank: CUES.map(impulse),
            voices: [None; 8],
            gain: 1.,
        }
    }
    fn hit(&mut self, c: TactileCue) {
        if let Some(v) = self.voices.iter_mut().find(|v| v.is_none()) {
            *v = Some((c as usize, 0))
        }
    }
    fn sample(&mut self, muted: bool) -> f32 {
        let mut sum = 0.;
        for v in &mut self.voices {
            if let Some((id, i)) = *v {
                sum += self.bank[id][i];
                *v = if i + 1 < self.bank[id].len() {
                    Some((id, i + 1))
                } else {
                    None
                };
            }
        }
        let goal = if muted { 0. } else { 1. };
        self.gain += (goal - self.gain).clamp(-1. / 128., 1. / 128.);
        sum.clamp(-LIMIT, LIMIT) * self.gain
    }
}
const STARTING: u8 = 0;
const LIVE: u8 = 1;
const OFFLINE: u8 = 2;
struct State {
    mute: AtomicBool,
    stop: AtomicBool,
    backend: AtomicU8,
    silent: bool,
}
pub struct TactileAudio {
    state: Arc<State>,
    tx: SyncSender<TactileCue>,
    worker: Option<(JoinHandle<()>, Receiver<()>)>,
}
impl TactileAudio {
    pub fn new(silent_mode: bool) -> Self {
        let (tx, rx) = mpsc::sync_channel(12);
        let (done, finished) = mpsc::sync_channel(1);
        let state = Arc::new(State {
            mute: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            backend: AtomicU8::new(STARTING),
            silent: silent_mode,
        });
        let s = state.clone();
        let worker = thread::Builder::new()
            .name("marey-tactile".into())
            .spawn(move || {
                unsafe {
                    if CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() {
                        let _ = render(&s, rx);
                        CoUninitialize();
                    }
                }
                s.backend.store(OFFLINE, Ordering::Release);
                let _ = done.send(());
            })
            .ok()
            .map(|h| (h, finished));
        if worker.is_none() {
            state.backend.store(OFFLINE, Ordering::Release);
        }
        Self { state, tx, worker }
    }
    pub fn trigger(&self, cue: TactileCue) {
        if !self.is_muted() && self.state.backend.load(Ordering::Acquire) != OFFLINE {
            let _ = self.tx.try_send(cue);
        }
    }
    pub fn set_muted(&self, muted: bool) {
        self.state.mute.store(muted, Ordering::Release)
    }
    pub fn is_muted(&self) -> bool {
        self.state.silent || self.state.mute.load(Ordering::Acquire)
    }
    pub fn backend_label(&self) -> &'static str {
        if self.state.silent {
            "Silent mode"
        } else if self.is_muted() {
            "Muted"
        } else {
            match self.state.backend.load(Ordering::Acquire) {
                LIVE => "WASAPI 48 kHz",
                OFFLINE => "No audio endpoint",
                _ => "Audio starting",
            }
        }
    }
}
struct Stream(IAudioClient);
impl Drop for Stream {
    fn drop(&mut self) {
        unsafe {
            let _ = self.0.Stop();
        }
    }
}
// IMMDevice::Activate's generated wrapper requires Win32_System_Variant even when its
// optional PROPVARIANT is NULL. Use the SDK's IUnknown + Activate prefix only.
unsafe fn activate_client(device: &IMMDevice) -> windows::core::Result<IAudioClient> {
    use std::ffi::c_void;
    use windows::core::{IUnknown_Vtbl, Interface, GUID, HRESULT};
    #[repr(C)]
    struct DevicePrefix {
        base: IUnknown_Vtbl,
        activate: unsafe extern "system" fn(
            *mut c_void,
            *const GUID,
            CLSCTX,
            *const c_void,
            *mut *mut c_void,
        ) -> HRESULT,
    }
    let vt = &*(device.vtable() as *const IMMDevice_Vtbl as *const DevicePrefix);
    let mut out = std::ptr::null_mut();
    (vt.activate)(
        device.as_raw(),
        &IAudioClient::IID,
        CLSCTX_ALL,
        std::ptr::null(),
        &mut out,
    )
    .ok()?;
    if out.is_null() {
        return Err(windows::Win32::Foundation::E_POINTER.into());
    }
    Ok(IAudioClient::from_raw(out))
}
unsafe fn render(s: &State, rx: Receiver<TactileCue>) -> windows::core::Result<()> {
    let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    let ep = en.GetDefaultAudioEndpoint(eRender, eConsole)?;
    let client = activate_client(&ep)?;
    let fmt = WAVEFORMATEX {
        wFormatTag: 3,
        nChannels: 2,
        nSamplesPerSec: 48000,
        nAvgBytesPerSec: 384000,
        nBlockAlign: 8,
        wBitsPerSample: 32,
        cbSize: 0,
    };
    client.Initialize(
        AUDCLNT_SHAREMODE_SHARED,
        AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
        200_000,
        0,
        &fmt,
        None,
    )?;
    let writer: IAudioRenderClient = client.GetService()?;
    let frames = client.GetBufferSize()?;
    let silent = AUDCLNT_BUFFERFLAGS_SILENT.0 as u32;
    writer.GetBuffer(frames)?;
    writer.ReleaseBuffer(frames, silent)?;
    let mut mix = Mixer::new();
    client.Start()?;
    let stream = Stream(client);
    s.backend.store(LIVE, Ordering::Release);
    let mut ending = None;
    loop {
        let stop = s.stop.load(Ordering::Acquire);
        if stop {
            let start = ending.get_or_insert_with(Instant::now);
            if start.elapsed() > Duration::from_millis(70) {
                break;
            }
        }
        let mute = s.mute.load(Ordering::Acquire) || s.silent || stop;
        for _ in 0..12 {
            let Ok(c) = rx.try_recv() else { break };
            if !mute {
                mix.hit(c)
            }
        }
        let n = frames.saturating_sub(stream.0.GetCurrentPadding()?);
        if n > 0 {
            let buf = writer.GetBuffer(n)?;
            if !s.silent {
                let samples = std::slice::from_raw_parts_mut(buf.cast::<f32>(), 2 * n as usize);
                for stereo in samples.as_chunks_mut::<2>().0 {
                    stereo.fill(mix.sample(mute));
                }
            }
            writer.ReleaseBuffer(n, if s.silent { silent } else { 0 })?;
            if stop && (s.silent || mix.gain == 0.) {
                let end = Instant::now() + Duration::from_millis(35);
                while Instant::now() < end && stream.0.GetCurrentPadding()? > 0 {
                    thread::sleep(Duration::from_millis(2));
                }
                break;
            }
        }
        thread::sleep(Duration::from_millis(3));
    }
    Ok(())
}
impl Drop for TactileAudio {
    fn drop(&mut self) {
        self.state.stop.store(true, Ordering::Release);
        if let Some((h, done)) = self.worker.take() {
            let join = move || {
                if done.recv_timeout(Duration::from_millis(200)).is_ok() || h.is_finished() {
                    let _ = h.join();
                }
            };
            if unsafe { IsGUIThread(false) }.as_bool() {
                // Driver stalls must never freeze the message pump. All COM ownership stays on worker.
                let _ = thread::Builder::new()
                    .name("marey-audio-join".into())
                    .spawn(join);
            } else {
                join()
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn four_distinct_finite_clicks_and_overlap_ceiling() {
        let mut mix = Mixer::new();
        let mut peaks = Vec::new();
        for cue in CUES {
            let sound = &mix.bank[cue as usize];
            let peak = sound.iter().map(|x| x.abs()).fold(0., f32::max);
            assert!(sound.iter().all(|v| v.is_finite()));
            assert!(peak > 0.005 && peak <= LIMIT);
            assert_eq!(sound[0], 0.);
            assert_eq!(sound.last(), Some(&0.));
            peaks.push(peak);
            mix.hit(cue);
            mix.hit(cue);
        }
        assert!(peaks.windows(2).all(|v| v[0] != v[1]));
        for _ in 0..8000 {
            let x = mix.sample(false);
            assert!(x.is_finite() && x.abs() <= LIMIT);
        }
        assert_eq!(mix.sample(false), 0.);
    }
    #[test]
    fn mute_envelope_reaches_zero() {
        let mut mix = Mixer::new();
        mix.hit(TactileCue::ShutterFreeze);
        for _ in 0..128 {
            mix.sample(true);
        }
        assert_eq!(mix.sample(true), 0.);
    }
    #[test]
    fn silent_init_trigger_and_bounded_drop() {
        let a = TactileAudio::new(true);
        let end = Instant::now() + Duration::from_secs(2);
        while a.state.backend.load(Ordering::Acquire) == STARTING && Instant::now() < end {
            thread::sleep(Duration::from_millis(5));
        }
        assert_ne!(a.state.backend.load(Ordering::Acquire), STARTING);
        assert_eq!(a.backend_label(), "Silent mode");
        a.set_muted(false);
        assert!(a.is_muted());
        for cue in CUES {
            a.trigger(cue);
        }
        eprintln!(
            "silent test: initialized WASAPI = {}",
            a.state.backend.load(Ordering::Acquire) == LIVE
        );
        let state = a.state.clone();
        let start = Instant::now();
        drop(a);
        assert!(start.elapsed() < Duration::from_millis(450));
        while state.backend.load(Ordering::Acquire) != OFFLINE && Instant::now() < end {
            thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(state.backend.load(Ordering::Acquire), OFFLINE);
    }
}
