use std::io::Cursor;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use pipewire::context::ContextRc;
use pipewire::keys;
use pipewire::main_loop::MainLoopRc;
use pipewire::properties::properties;
use pipewire::spa::param::ParamType;
use pipewire::spa::param::audio::{AudioFormat, AudioInfoRaw};
use pipewire::spa::pod::serialize::PodSerializer;
use pipewire::spa::pod::{Object, Pod, Value};
use pipewire::spa::sys as spa_sys;
use pipewire::spa::utils::{Direction, SpaTypes};
use pipewire::stream::{StreamBox, StreamFlags};

use super::desk::{Desk, wait_until};

const RATE_HZ: usize = 48_000;
/// Quieter than this, a sample fits any gain.
const LOUD: f32 = 0.05;
/// A machine without a sound card loses blocks. One silent block in eight must not pass.
const LEAST_MATCH: f64 = 0.9;
const TOLERANCE: f32 = 1.0e-5;

/// The microphone and our source, sample by sample.
type Pair = [f32; 2];

/// An app that records the microphone on its left and our source on its right.
pub struct Recorder {
    taken: Arc<Mutex<Vec<Pair>>>,
    is_stopped: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Recorder {
    pub fn start(desk: &Desk) -> Self {
        let taken = Arc::new(Mutex::new(Vec::with_capacity(RATE_HZ * 150)));
        let is_stopped = Arc::new(AtomicBool::new(false));
        let socket = desk.socket().to_str().unwrap().to_owned();
        let thread = std::thread::spawn({
            let (taken, is_stopped) = (Arc::clone(&taken), Arc::clone(&is_stopped));
            move || record(&socket, taken, is_stopped)
        });

        Self { taken, is_stopped, thread: Some(thread) }
    }

    fn count(&self) -> usize {
        self.taken.lock().unwrap().len()
    }

    /// Records this long from now on and gives back what came in.
    fn listen(&self, seconds: f64) -> Vec<Pair> {
        let start = self.count();
        let end = start + (seconds * RATE_HZ as f64) as usize;
        while self.count() < end {
            let before = self.count();
            wait_until("sound", || self.count() > before);
        }

        self.taken.lock().unwrap()[start..end].to_vec()
    }

    pub fn wait(&self, seconds: f64) {
        self.listen(seconds);
    }

    /// Our source must be the microphone, late by `delay_samples` and `gain` times as loud.
    #[track_caller]
    pub fn expect(&self, what: &str, seconds: f64, delay_samples: usize, gain: f32) {
        // The daemon looks at its files once a second.
        self.wait(1.5);
        let pairs = self.listen(seconds);
        let found = matching(&pairs, delay_samples, gain);
        println!("{what}: {found:.5} of the samples match at {delay_samples} samples, gain {gain}");
        for miss in misses(&pairs, delay_samples, gain).iter().take(8) {
            println!("  {}", describe(&pairs, miss, gain));
        }
        assert!(found >= LEAST_MATCH, "{what}: {found} is too little");
    }

    #[track_caller]
    pub fn expect_silence(&self, what: &str, seconds: f64) {
        let pairs = self.listen(seconds);
        let loud = pairs.iter().filter(|pair| pair[1] != 0.0).count();
        println!("{what}: {loud} of {} samples are not silent", pairs.len());
        assert_eq!(loud, 0);
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.is_stopped.store(true, Ordering::Relaxed);
        let ended = self.thread.take().map(JoinHandle::join);
        assert!(matches!(ended, Some(Ok(()))) || std::thread::panicking());
    }
}

fn matching(pairs: &[Pair], delay_samples: usize, gain: f32) -> f64 {
    let late = pairs.iter().skip(delay_samples).zip(pairs);
    let (mut loud, mut right) = (0, 0);
    for ([_, clean], [microphone, _]) in late {
        if microphone.abs() > LOUD {
            loud += 1;
            right += usize::from((clean - gain * microphone).abs() < TOLERANCE);
        }
    }

    right as f64 / f64::max(1.0, f64::from(loud))
}

/// Where our source isn't what it should be, near misses taken together.
fn misses(pairs: &[Pair], delay_samples: usize, gain: f32) -> Vec<Range<usize>> {
    let mut misses: Vec<Range<usize>> = Vec::new();
    for index in delay_samples..pairs.len() {
        let expected = gain * pairs[index - delay_samples][0];
        if (pairs[index][1] - expected).abs() < TOLERANCE {
            continue;
        }
        match misses.last_mut() {
            Some(last) if index - last.end < 32 => last.end = index + 1,
            _ => misses.push(index..index + 1),
        }
    }

    misses
}

fn describe(pairs: &[Pair], miss: &Range<usize>, gain: f32) -> String {
    let is_silent = |channel: usize| pairs[miss.clone()].iter().all(|pair| pair[channel] == 0.0);
    let kind = if is_silent(1) {
        "our source is silent".to_owned()
    } else {
        let fits = |delay: &usize| {
            *delay <= miss.start
                && miss.clone().all(|index| {
                    (pairs[index][1] - gain * pairs[index - delay][0]).abs() < TOLERANCE
                })
        };
        format!("our source fits a delay of {:?}", (0..9_000).find(fits))
    };

    format!("at {}, {} samples: {kind}", miss.start, miss.len())
}

fn record(socket: &str, taken: Arc<Mutex<Vec<Pair>>>, is_stopped: Arc<AtomicBool>) {
    pipewire::init();
    let main_loop = MainLoopRc::new(None).unwrap();
    let realtime = properties! { *keys::CONFIG_NAME => "client-rt.conf" };
    let context = ContextRc::new(&main_loop, Some(realtime)).unwrap();
    let core = context
        .connect_rc(Some(properties! { *keys::REMOTE_NAME => socket }))
        .unwrap();
    let properties = properties! {
        *keys::NODE_NAME => "test-recorder",
        *keys::MEDIA_TYPE => "Audio",
        *keys::MEDIA_CATEGORY => "Capture",
    };
    let stream = StreamBox::new(&core, "test-recorder", properties).unwrap();
    let _listener = stream
        .add_local_listener::<()>()
        .process(move |stream, _| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let Some(data) = buffer.datas_mut().first_mut() else {
                return;
            };
            let start = data.chunk().offset() as usize;
            let end = start + data.chunk().size() as usize;
            if let Some(bytes) = data.data().and_then(|bytes| bytes.get(start..end)) {
                let sample = |at: &[u8]| f32::from_le_bytes(at.try_into().unwrap());
                let pairs = bytes
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .map(|pair| [sample(&pair[..4]), sample(&pair[4..])]);
                taken.lock().unwrap().extend(pairs);
            }
        })
        .register()
        .unwrap();

    let format = stereo();
    stream
        .connect(
            Direction::Input,
            None,
            StreamFlags::MAP_BUFFERS | StreamFlags::RT_PROCESS,
            &mut [Pod::from_bytes(&format).unwrap()],
        )
        .unwrap();

    let stopping = main_loop.clone();
    let timer = main_loop.loop_().add_timer(move |_| {
        if is_stopped.load(Ordering::Relaxed) {
            stopping.quit();
        }
    });
    let period = Some(Duration::from_millis(50));
    timer.update_timer(period, period).into_result().unwrap();
    main_loop.run();
}

fn stereo() -> Vec<u8> {
    let mut info = AudioInfoRaw::new();
    info.set_format(AudioFormat::F32LE);
    info.set_rate(RATE_HZ as u32);
    info.set_channels(2);
    let mut position = [0; spa_sys::SPA_AUDIO_MAX_CHANNELS as usize];
    position[0] = spa_sys::SPA_AUDIO_CHANNEL_FL;
    position[1] = spa_sys::SPA_AUDIO_CHANNEL_FR;
    info.set_position(position);
    let object = Value::Object(Object {
        type_: SpaTypes::ObjectParamFormat.as_raw(),
        id: ParamType::EnumFormat.as_raw(),
        properties: info.into(),
    });

    let (bytes, _) = PodSerializer::serialize(Cursor::new(Vec::new()), &object).unwrap();
    bytes.into_inner()
}
