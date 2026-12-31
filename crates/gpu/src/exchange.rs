use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering, fence};

use memmap2::{MmapOptions, MmapRaw};
use mic_settings_dsp::{FRAME_SAMPLES, RemoverControls};

use crate::error::GpuError;

const MAGIC: u32 = u32::from_le_bytes(*b"MICG");
/// Raise it with every change of the layout.
const LAYOUT_VERSION: u32 = 1;
const LAYOUT_BYTES: usize = size_of::<Layout>();
const SLOTS: usize = 4;
/// A slot that was never written, or that somebody is writing right now.
const NOTHING_WHOLE: u64 = 0;

const KEYBOARD: u32 = 1;
const MOUSE: u32 = 2;
const HISS: u32 = 4;

// The file is little endian and we store plain numbers.
const _: () = assert!(cfg!(target_endian = "little"));

pub(crate) type Frame = [f32; FRAME_SAMPLES];

/// The GPU file that belongs to a state file. Creates nothing.
pub fn exchange_file(state_file: &Path) -> PathBuf {
    state_file.with_file_name("gpu.bin")
}

/// The whole GPU file, as the audio engine and the helper map it.
#[repr(C)]
pub(crate) struct Layout {
    magic: AtomicU32,
    layout_version: AtomicU32,
    layout_bytes: AtomicU32,
    /// 0 while there is no helper. One that was killed leaves its ID behind.
    pub(crate) helper_process_id: AtomicU32,
    pub(crate) requests: [RequestSlot; SLOTS],
    pub(crate) answers: [AnswerSlot; SLOTS],
}

#[repr(C)]
pub(crate) struct RequestSlot {
    pub(crate) sequence: Sequence,
    switches: AtomicU32,
    _unused: AtomicU32,
    samples: Samples,
}

#[repr(C)]
pub(crate) struct AnswerSlot {
    pub(crate) sequence: Sequence,
    samples: Samples,
}

/// The number of the frame in a slot. It vouches for everything else in there.
#[repr(transparent)]
pub(crate) struct Sequence(AtomicU64);

impl Sequence {
    pub(crate) fn number(&self) -> u64 {
        self.0.load(Ordering::Acquire)
    }

    /// Who dies in `write` leaves a slot that nobody believes.
    pub(crate) fn write_whole(&self, number: u64, write: impl FnOnce()) {
        self.0.store(NOTHING_WHOLE, Ordering::Relaxed);
        fence(Ordering::Release);
        write();

        self.0.store(number, Ordering::Release);
    }

    /// Nothing when the slot holds another frame, or got a new one while we read.
    fn read_whole<T>(&self, number: u64, read: impl FnOnce() -> T) -> Option<T> {
        if number == NOTHING_WHOLE || self.number() != number {
            return None;
        }
        let value = read();
        fence(Ordering::Acquire);

        (self.0.load(Ordering::Relaxed) == number).then_some(value)
    }
}

#[repr(transparent)]
struct Samples([AtomicU32; FRAME_SAMPLES]);

impl Samples {
    fn store(&self, frame: &Frame) {
        for (place, sample) in self.0.iter().zip(frame) {
            place.store(sample.to_bits(), Ordering::Relaxed);
        }
    }

    fn load(&self) -> Frame {
        std::array::from_fn(|index| f32::from_bits(self.0[index].load(Ordering::Relaxed)))
    }
}

impl RequestSlot {
    fn write(&self, number: u64, frame: &Frame, controls: &RemoverControls) {
        let bit = |is_on: bool, bit: u32| if is_on { bit } else { 0 };
        let switches = bit(controls.remove_keyboard, KEYBOARD)
            | bit(controls.remove_mouse, MOUSE)
            | bit(controls.remove_hiss, HISS);
        self.sequence.write_whole(number, || {
            self.switches.store(switches, Ordering::Relaxed);
            self.samples.store(frame);
        });
    }

    fn read(&self, number: u64) -> Option<(Frame, RemoverControls)> {
        self.sequence.read_whole(number, || {
            let switches = self.switches.load(Ordering::Relaxed);
            let controls = RemoverControls {
                remove_keyboard: switches & KEYBOARD != 0,
                remove_mouse: switches & MOUSE != 0,
                remove_hiss: switches & HISS != 0,
                use_gpu: true,
            };

            (self.samples.load(), controls)
        })
    }
}

impl Layout {
    fn has_good_header(&self) -> bool {
        self.magic.load(Ordering::Acquire) == MAGIC
            && self.layout_version.load(Ordering::Relaxed) == LAYOUT_VERSION
            && self.layout_bytes.load(Ordering::Relaxed) as usize == LAYOUT_BYTES
    }

    fn initialize(&self) {
        self.magic.store(0, Ordering::Relaxed);
        self.helper_process_id.store(0, Ordering::Relaxed);
        for sequence in self.sequences() {
            sequence.0.store(NOTHING_WHOLE, Ordering::Relaxed);
        }
        self.layout_version.store(LAYOUT_VERSION, Ordering::Relaxed);
        self.layout_bytes
            .store(LAYOUT_BYTES as u32, Ordering::Relaxed);

        // The magic goes last, so whoever trusts it sees the rest too.
        self.magic.store(MAGIC, Ordering::Release);
    }

    fn sequences(&self) -> impl Iterator<Item = &Sequence> {
        let requests = self.requests.iter().map(|slot| &slot.sequence);
        requests.chain(self.answers.iter().map(|slot| &slot.sequence))
    }

    /// The highest number in the file, whoever wrote it.
    pub(crate) fn last_number(&self) -> u64 {
        self.sequences()
            .map(Sequence::number)
            .max()
            .unwrap_or(NOTHING_WHOLE)
    }

    pub(crate) fn write_request(&self, number: u64, frame: &Frame, controls: &RemoverControls) {
        self.requests[slot_of(number)].write(number, frame, controls);
    }

    pub(crate) fn newest_request(&self) -> u64 {
        let numbers = self.requests.iter().map(|slot| slot.sequence.number());
        numbers.max().unwrap_or(NOTHING_WHOLE)
    }

    pub(crate) fn read_request(&self, number: u64) -> Option<(Frame, RemoverControls)> {
        self.requests[slot_of(number)].read(number)
    }

    pub(crate) fn write_answer(&self, number: u64, frame: &Frame) {
        let slot = &self.answers[slot_of(number)];
        slot.sequence
            .write_whole(number, || slot.samples.store(frame));
    }

    pub(crate) fn read_answer(&self, number: u64) -> Option<Frame> {
        let slot = &self.answers[slot_of(number)];
        slot.sequence.read_whole(number, || slot.samples.load())
    }
}

pub(crate) fn slot_of(number: u64) -> usize {
    (number % SLOTS as u64) as usize
}

/// The mapped GPU file. Its size and header are good.
pub struct Exchange {
    map: MmapRaw,
    file: File,
}

impl Exchange {
    pub fn open(path: &Path) -> Result<Self, GpuError> {
        let mut options = OpenOptions::new();
        let file = options.read(true).write(true).open(path);
        let exchange = file
            .and_then(Self::map)
            .map_err(|source| open_error(path, source))?;

        exchange
            .filter(|exchange| exchange.layout().has_good_header())
            .ok_or_else(|| GpuError::WrongFile { path: path.to_owned() })
    }

    /// Makes the file, not its folder, or mends a damaged one. A good one stays as it is.
    pub fn create(path: &Path) -> Result<Self, GpuError> {
        Self::create_unchecked(path).map_err(|source| open_error(path, source))
    }

    fn create_unchecked(path: &Path) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        if file.metadata()?.len() != LAYOUT_BYTES as u64 {
            file.set_len(LAYOUT_BYTES as u64)?;
        }

        let exchange = Self::map(file)?.ok_or(io::ErrorKind::InvalidData)?;
        if !exchange.layout().has_good_header() {
            exchange.layout().initialize();
        }

        Ok(exchange)
    }

    /// Nothing for a file of another size.
    fn map(file: File) -> io::Result<Option<Self>> {
        if file.metadata()?.len() != LAYOUT_BYTES as u64 {
            return Ok(None);
        }
        let map = MmapOptions::new().len(LAYOUT_BYTES).map_raw(&file)?;

        Ok(Some(Self { map, file }))
    }

    pub(crate) fn layout(&self) -> &Layout {
        // SAFETY: `map` mapped `LAYOUT_BYTES` at the start of a page, `self` keeps them mapped, and
        // every field is an atomic, for which any bits are a valid value.
        unsafe { &*self.map.as_mut_ptr().cast::<Layout>() }
    }

    pub(crate) fn file(&self) -> &File {
        &self.file
    }
}

fn open_error(path: &Path, source: io::Error) -> GpuError {
    GpuError::Open { path: path.to_owned(), source }
}

#[cfg(test)]
mod tests {
    use std::mem::offset_of;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::atomic::AtomicBool;
    use std::{fs, thread};

    use super::*;
    use crate::test_folder::TestFolder;

    const CONTROLS: RemoverControls = RemoverControls {
        remove_keyboard: true,
        remove_mouse: false,
        remove_hiss: true,
        use_gpu: true,
    };

    #[test]
    fn every_field_has_its_place_in_the_file() {
        assert_eq!(offset_of!(Layout, magic), 0);
        assert_eq!(offset_of!(Layout, layout_version), 4);
        assert_eq!(offset_of!(Layout, layout_bytes), 8);
        assert_eq!(offset_of!(Layout, helper_process_id), 12);
        assert_eq!(offset_of!(Layout, requests), 16);
        assert_eq!(offset_of!(RequestSlot, sequence), 0);
        assert_eq!(offset_of!(RequestSlot, switches), 8);
        assert_eq!(offset_of!(RequestSlot, samples), 16);
        assert_eq!(size_of::<RequestSlot>(), 1_936);
        assert_eq!(offset_of!(Layout, answers), 7_760);
        assert_eq!(offset_of!(AnswerSlot, sequence), 0);
        assert_eq!(offset_of!(AnswerSlot, samples), 8);
        assert_eq!(size_of::<AnswerSlot>(), 1_928);
        assert_eq!(LAYOUT_BYTES, 15_472);
    }

    /// A file with one request and one answer, put together by hand.
    fn golden_bytes() -> Vec<u8> {
        let words = |words: &[u32]| words.iter().flat_map(|word| word.to_le_bytes()).collect();
        let mut bytes: Vec<u8> = words(&[0x4743_494D, 1, 15_472, 77]);
        bytes.resize(15_472, 0);
        let request: Vec<u8> = words(&[6, 1, 0b101, 0, 0x3F00_0000]);
        let answer: Vec<u8> = words(&[6, 1, 0xBE80_0000]);
        bytes[16 + 2 * 1_936..][..request.len()].copy_from_slice(&request);
        bytes[7_760 + 2 * 1_928..][..answer.len()].copy_from_slice(&answer);

        bytes
    }

    #[test]
    fn the_golden_bytes_decode_and_encode() {
        const NUMBER: u64 = 0x1_0000_0006;
        let mut request = [0.0; FRAME_SAMPLES];
        request[0] = 0.5;
        let mut answer = [0.0; FRAME_SAMPLES];
        answer[0] = -0.25;

        let folder = TestFolder::new();
        fs::write(folder.gpu_file(), golden_bytes()).unwrap();
        let exchange = Exchange::open(&folder.gpu_file()).unwrap();
        let layout = exchange.layout();
        assert_eq!(layout.helper_process_id.load(Ordering::Relaxed), 77);
        assert_eq!(layout.newest_request(), NUMBER);
        assert_eq!(layout.read_request(NUMBER), Some((request, CONTROLS)));
        assert_eq!(layout.read_answer(NUMBER), Some(answer));

        let folder = TestFolder::new();
        let exchange = Exchange::open(&folder.gpu_file()).unwrap();
        let layout = exchange.layout();
        layout.helper_process_id.store(77, Ordering::Relaxed);
        layout.write_request(NUMBER, &request, &CONTROLS);
        layout.write_answer(NUMBER, &answer);
        drop(exchange);
        assert!(fs::read(folder.gpu_file()).unwrap() == golden_bytes());
    }

    #[test]
    fn a_file_with_a_wrong_header_or_size_is_refused_and_mended() {
        type Damage = fn(&mut Vec<u8>);
        let damages: [Damage; 7] = [
            |bytes| bytes[0] = b'X',
            |bytes| bytes[4] = 2,
            |bytes| bytes[8] = 0,
            |bytes| bytes.truncate(15_471),
            |bytes| bytes.push(0),
            |bytes| bytes.clear(),
            |bytes| bytes.fill(0xFF),
        ];
        for (index, damage) in damages.iter().enumerate() {
            let folder = TestFolder::new();
            let mut bytes = golden_bytes();
            damage(&mut bytes);
            fs::write(folder.gpu_file(), bytes).unwrap();
            let refused = Exchange::open(&folder.gpu_file());
            assert!(
                matches!(refused, Err(GpuError::WrongFile { .. })),
                "damage {index}"
            );

            drop(Exchange::create(&folder.gpu_file()).unwrap());
            Exchange::open(&folder.gpu_file()).unwrap();
        }
    }

    #[test]
    fn a_good_file_is_never_replaced_and_a_missing_one_is_not_made_by_opening() {
        let folder = TestFolder::new();
        fs::write(folder.gpu_file(), golden_bytes()).unwrap();
        drop(Exchange::create(&folder.gpu_file()).unwrap());
        assert!(fs::read(folder.gpu_file()).unwrap() == golden_bytes());

        let missing = folder.gpu_file().with_file_name("missing.bin");
        let refused = Exchange::open(&missing);
        assert!(matches!(refused, Err(GpuError::Open { .. })));
        assert!(!missing.exists());
    }

    #[test]
    fn a_slot_whose_writer_died_is_never_believed() {
        let folder = TestFolder::new();
        let exchange = Exchange::open(&folder.gpu_file()).unwrap();
        let layout = exchange.layout();
        layout.write_answer(6, &[0.5; FRAME_SAMPLES]);
        let slot = &layout.answers[slot_of(6)];
        let death = catch_unwind(AssertUnwindSafe(|| {
            slot.sequence.write_whole(10, || {
                slot.samples.0[0].store(1.0_f32.to_bits(), Ordering::Relaxed);
                panic!("asked for by the test");
            });
        }));

        assert!(death.is_err());
        for number in [NOTHING_WHOLE, 6, 10] {
            if slot_of(number) == slot_of(6) {
                assert_eq!(layout.read_answer(number), None, "{number}");
            }
        }
        layout.write_answer(10, &[0.25; FRAME_SAMPLES]);
        assert_eq!(layout.read_answer(10), Some([0.25; FRAME_SAMPLES]));
    }

    #[test]
    fn a_slot_that_changes_while_it_is_read_gives_a_whole_frame_or_nothing() {
        const LAST: u64 = 200_000;
        let folder = TestFolder::new();
        let exchange = Exchange::open(&folder.gpu_file()).unwrap();
        let layout = exchange.layout();
        let is_done = AtomicBool::new(false);
        thread::scope(|scope| {
            scope.spawn(|| {
                for number in (4..=LAST).step_by(4) {
                    layout.write_answer(number, &[number as f32; FRAME_SAMPLES]);
                }
                is_done.store(true, Ordering::Release);
            });

            while !is_done.load(Ordering::Acquire) {
                let number = layout.answers[0].sequence.number();
                if let Some(frame) = layout.read_answer(number) {
                    assert!(frame.iter().all(|sample| *sample == number as f32));
                }
            }
        });

        assert!(layout.read_answer(LAST).is_some());
    }
}
