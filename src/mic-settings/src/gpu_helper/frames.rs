use std::time::{Duration, Instant};

use mic_settings_gpu::{Helper, Request};

use crate::gpu_helper::failure::Failure;
use crate::gpu_helper::gpu_switch::GpuSwitch;
use crate::gpu_helper::network::{Frame, Memory};

/// Somebody who switches us off wants the GPU now, and our process needs a while to end too.
const LOOK_EVERY: Duration = Duration::from_millis(50);

/// Answers the newest frame, and knows when the network has to forget the ones before it.
pub struct Answers<Clean> {
    clean: Clean,
    next_number: Option<u64>,
}

impl<Clean> Answers<Clean>
where
    Clean: FnMut(&Request, Memory) -> anyhow::Result<Frame>,
{
    pub fn new(clean: Clean) -> Self {
        Self { clean, next_number: None }
    }

    fn answer_newest(&mut self, helper: &mut Helper) -> anyhow::Result<()> {
        let Some(request) = helper.take() else {
            return Ok(());
        };
        let memory = if self.next_number == Some(request.number) {
            Memory::OfLastFrame
        } else {
            Memory::Empty
        };
        let cleaned = (self.clean)(&request, memory)?;
        // The network finishes the frame before this one, and without memory that's silence.
        if memory == Memory::OfLastFrame {
            helper.answer(request.number, &cleaned);
        }

        // One NaN in the memory of the network would never leave it again.
        let is_sane = cleaned.iter().all(|sample| sample.is_finite());
        self.next_number = is_sane.then(|| request.number.wrapping_add(1));

        Ok(())
    }
}

pub fn answer_until_switched_off<Clean>(
    helper: &mut Helper,
    switch: &mut GpuSwitch,
    mut answers: Answers<Clean>,
) -> Result<(), Failure>
where
    Clean: FnMut(&Request, Memory) -> anyhow::Result<Frame>,
{
    let mut next_look = Instant::now();
    loop {
        let has_frame = helper.wait(LOOK_EVERY)?;
        if has_frame {
            answers.answer_newest(helper).map_err(Failure::Stopped)?;
        }

        let now = Instant::now();
        if !has_frame || now >= next_look {
            if !switch.is_on(now).map_err(Failure::Files)? {
                return Ok(());
            }
            next_look = now + LOOK_EVERY;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::channel;
    use std::{fs, thread};

    use anyhow::bail;
    use mic_settings_dsp::{FRAME_SAMPLES, Remover, RemoverControls};
    use mic_settings_gpu::{GpuRemover, RemoverStatus};
    use mic_settings_model::SelectiveRemover;

    use super::*;
    use crate::gpu_helper::test_folder::TestFolder;

    const GPU_ON: RemoverControls = RemoverControls {
        remove_keyboard: true,
        remove_mouse: true,
        remove_hiss: false,
        use_gpu: true,
    };

    fn open_audio(folder: &TestFolder) -> GpuRemover {
        let cpu = SelectiveRemover::built_in();
        let audio = GpuRemover::open(cpu, &folder.gpu_file(), &folder.event_name);
        assert_eq!(audio.status().read(), RemoverStatus::Off);

        audio
    }

    fn hear(audio: &mut GpuRemover, input: f32) -> Frame {
        let mut frame = [input; FRAME_SAMPLES];
        audio.process_frame(&mut frame, &GPU_ON);

        frame
    }

    #[test]
    fn each_frame_goes_through_the_network_once_and_its_answer_is_heard() {
        let folder = TestFolder::new();
        let mut audio = open_audio(&folder);
        let mut helper = Helper::open(&folder.gpu_file(), &folder.event_name).unwrap();
        let mut taken = Vec::new();
        let mut answers = Answers::new(|request: &Request, _| {
            assert_eq!(request.controls, GPU_ON);
            taken.push(request.samples[0]);
            Ok(request.samples.map(|sample| -sample))
        });
        answers.answer_newest(&mut helper).unwrap();
        for index in 0..20 {
            let heard = hear(&mut audio, index as f32);
            // The first frame gets no answer, and the answer to the second one is faded in.
            if index > 2 {
                assert_eq!(heard, [1.0 - index as f32; FRAME_SAMPLES]);
            }
            answers.answer_newest(&mut helper).unwrap();
            answers.answer_newest(&mut helper).unwrap();
        }

        let sent: Vec<f32> = (0..20).map(|index| index as f32).collect();
        assert_eq!(taken, sent);
    }

    #[test]
    fn the_network_forgets_after_every_jump_and_only_then() {
        let folder = TestFolder::new();
        let mut audio = open_audio(&folder);
        let mut helper = Helper::open(&folder.gpu_file(), &folder.event_name).unwrap();
        let mut memories = Vec::new();
        let mut answers = Answers::new(|request: &Request, memory| {
            memories.push(memory);
            Ok(request.samples)
        });
        let mut answer_frames = |audio: &mut GpuRemover, count: usize| {
            for _ in 0..count {
                hear(audio, 0.1);
                answers.answer_newest(&mut helper).unwrap();
            }
        };

        answer_frames(&mut audio, 3);
        // Two frames that the helper was too late for.
        hear(&mut audio, 0.1);
        answer_frames(&mut audio, 2);
        audio.reset();
        answer_frames(&mut audio, 2);
        // Another app opens the microphone, and later the first one is alone again.
        let mut newer = open_audio(&folder);
        answer_frames(&mut newer, 2);
        drop(newer);
        for _ in 0..20 {
            hear(&mut audio, 0.1);
        }
        answer_frames(&mut audio, 2);

        let starts = memories.iter().map(|memory| *memory == Memory::Empty);
        let starts: Vec<bool> = starts.collect();
        let expected = [
            true, false, false, true, false, true, false, true, false, true, false,
        ];
        assert_eq!(starts, expected);
    }

    #[test]
    fn what_the_network_makes_without_memory_is_never_heard() {
        const HOLE: f32 = 9.0;
        let folder = TestFolder::new();
        let mut audio = open_audio(&folder);
        let mut helper = Helper::open(&folder.gpu_file(), &folder.event_name).unwrap();
        let mut answers = Answers::new(|request: &Request, memory| {
            Ok(match memory {
                Memory::Empty => [HOLE; FRAME_SAMPLES],
                Memory::OfLastFrame => request.samples,
            })
        });
        let status = audio.status();
        for index in 0..30 {
            let heard = hear(&mut audio, 0.1);
            assert!(heard.iter().all(|sample| *sample < 1.0), "frame {index}");
            // Every tenth frame comes too late for the helper.
            if index % 10 != 5 {
                answers.answer_newest(&mut helper).unwrap();
            }
        }
        assert_eq!(status.read(), RemoverStatus::Active);
    }

    #[test]
    fn a_network_that_went_wrong_starts_over() {
        let folder = TestFolder::new();
        let mut audio = open_audio(&folder);
        let mut helper = Helper::open(&folder.gpu_file(), &folder.event_name).unwrap();
        let mut memories = Vec::new();
        let mut answers = Answers::new(|request: &Request, memory| {
            memories.push(memory);
            let is_broken = request.samples[0] == 3.0;
            Ok([if is_broken { f32::NAN } else { 0.0 }; FRAME_SAMPLES])
        });
        for index in 0..6 {
            hear(&mut audio, index as f32);
            answers.answer_newest(&mut helper).unwrap();
        }

        let starts = memories.iter().map(|memory| *memory == Memory::Empty);
        let starts: Vec<bool> = starts.collect();
        assert_eq!(starts, [true, false, false, false, true, false]);
    }

    /// Runs the loop until it ends by itself. `act` runs after the first answer.
    fn run_loop(
        clean: impl FnMut(&Request, Memory) -> anyhow::Result<Frame> + Send,
        act: impl FnOnce(&TestFolder),
    ) -> Result<(), Failure> {
        let folder = TestFolder::new();
        folder.switch_gpu(true);
        let mut audio = open_audio(&folder);
        let mut helper = Helper::open(&folder.gpu_file(), &folder.event_name).unwrap();
        let mut switch = GpuSwitch::new(&folder.state_file());
        let (first_frame, first_frames) = channel();
        let mut clean = clean;
        let answers = Answers::new(move |request: &Request, memory| {
            let _ = first_frame.send(());
            clean(request, memory)
        });
        thread::scope(|scope| {
            let helper =
                scope.spawn(move || answer_until_switched_off(&mut helper, &mut switch, answers));
            hear(&mut audio, 0.1);
            first_frames.recv_timeout(Duration::from_secs(10)).unwrap();
            act(&folder);

            helper.join().unwrap()
        })
    }

    #[test]
    fn the_loop_ends_soon_after_the_switch_goes_off() {
        let mut switched_off = None;
        let ending = run_loop(
            |request, _| Ok(request.samples),
            |folder| {
                folder.switch_gpu(false);
                switched_off = Some(Instant::now());
            },
        );
        ending.unwrap();
        // Only a loop that waits for a frame, and none comes any more, would need longer.
        assert!(switched_off.unwrap().elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn the_loop_ends_with_a_reason_of_its_own_when_something_breaks() {
        let ending = run_loop(
            |request, _| Ok(request.samples),
            |folder| fs::remove_file(folder.state_file()).unwrap(),
        );
        assert!(matches!(ending, Err(Failure::Files(_))));

        let ending = run_loop(|_, _| bail!("the card is gone"), |_| {});
        assert!(matches!(ending, Err(Failure::Stopped(_))));
    }
}
