use std::collections::VecDeque;

/// How long the delay is averaged before it is corrected.
const WINDOW_PULLS: usize = 100;
const TOLERATED_SAMPLES: isize = 48;
const FIRST_SLACK_SAMPLES: usize = 96;
const SLACK_STEP_SAMPLES: usize = 48;
const MAX_SLACK_SAMPLES: usize = 960;

/// Bridges the clocks of two devices by dropping or repeating single samples.
pub(super) struct MonitorQueue {
    samples: VecDeque<f32>,
    capacity_samples: usize,
    packet_samples: usize,
    slack_samples: usize,
    is_playing: bool,
    watched_pulls: usize,
    watched_level_samples: usize,
    surplus_samples: isize,
}

impl MonitorQueue {
    /// `packet_samples` is what the mic delivers at once, `pull_samples` the largest pull.
    pub(super) fn new(packet_samples: usize, pull_samples: usize) -> Self {
        let capacity_samples = 2 * (packet_samples + pull_samples) + MAX_SLACK_SAMPLES;
        Self {
            samples: VecDeque::with_capacity(capacity_samples),
            capacity_samples,
            packet_samples,
            slack_samples: FIRST_SLACK_SAMPLES,
            is_playing: false,
            watched_pulls: 0,
            watched_level_samples: 0,
            surplus_samples: 0,
        }
    }

    /// Keeps the newest samples when more arrive than the queue holds.
    pub(super) fn push(&mut self, samples: &[f32]) {
        let newest = &samples[samples.len().saturating_sub(self.capacity_samples)..];
        let excess = (self.samples.len() + newest.len()).saturating_sub(self.capacity_samples);
        self.samples.drain(..excess);
        self.samples.extend(newest);
    }

    /// Fills `output`, with silence until `age_samples` after the last push enough is waiting.
    pub(super) fn pull(&mut self, output: &mut [f32], age_samples: usize) {
        let age_samples = age_samples.min(self.packet_samples);
        let start_samples = self.target_samples() + output.len();
        if !self.is_playing && self.samples.len() + age_samples < start_samples {
            output.fill(0.0);
            return;
        }
        self.is_playing = true;

        let count = output.len().min(self.samples.len());
        for (sample, queued) in output.iter_mut().zip(self.samples.drain(..count)) {
            *sample = queued;
        }
        if count < output.len() {
            output[count..].fill(0.0);
            self.restart_after_gap();
            return;
        }

        self.correct_delay(output.last().copied().unwrap_or(0.0));
        self.watch_delay(age_samples);
    }

    /// The level that still holds enough just before the next packet arrives.
    fn target_samples(&self) -> usize {
        self.packet_samples + self.slack_samples
    }

    fn restart_after_gap(&mut self) {
        self.is_playing = false;
        self.slack_samples = (self.slack_samples + SLACK_STEP_SAMPLES).min(MAX_SLACK_SAMPLES);
        self.surplus_samples = 0;
        self.watched_pulls = 0;
        self.watched_level_samples = 0;
    }

    /// Moves one sample per pull, so the change isn't heard.
    fn correct_delay(&mut self, last_sample: f32) {
        if self.surplus_samples > 0 && self.samples.pop_front().is_some() {
            self.surplus_samples -= 1;
        } else if self.surplus_samples < 0 && self.samples.len() < self.capacity_samples {
            self.samples.push_front(last_sample);
            self.surplus_samples += 1;
        }
    }

    fn watch_delay(&mut self, age_samples: usize) {
        if self.surplus_samples != 0 {
            return;
        }

        self.watched_level_samples += self.samples.len() + age_samples;
        self.watched_pulls += 1;
        if self.watched_pulls == WINDOW_PULLS {
            let level_samples = self.watched_level_samples / WINDOW_PULLS;
            let surplus_samples = level_samples as isize - self.target_samples() as isize;
            if surplus_samples.abs() > TOLERATED_SAMPLES {
                self.surplus_samples = surplus_samples;
            }
            self.watched_pulls = 0;
            self.watched_level_samples = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::allocations::allocations_in;

    struct Run {
        silent_samples: usize,
        most_left_samples: usize,
    }

    /// Plays two minutes of a constant signal while the mic runs `drift_ppm` faster.
    fn run_with_drift(packet_samples: usize, pull_samples: usize, drift_ppm: f64) -> Run {
        let mut queue = MonitorQueue::new(packet_samples, pull_samples);
        let packet = vec![1.0; packet_samples];
        let mut output = vec![0.0; pull_samples];
        let mut run = Run { silent_samples: 0, most_left_samples: 0 };
        let mut owed_samples = 0.0;
        for _ in 0..120 * 48_000 / pull_samples {
            owed_samples += pull_samples as f64 * (1.0 + drift_ppm / 1e6);
            while owed_samples >= packet_samples as f64 {
                queue.push(&packet);
                owed_samples -= packet_samples as f64;
            }

            queue.pull(&mut output, owed_samples as usize);
            run.silent_samples += output.iter().filter(|sample| **sample == 0.0).count();
            run.most_left_samples = run.most_left_samples.max(queue.samples.len());
        }

        run
    }

    #[test]
    fn nothing_plays_until_the_pull_leaves_a_packet_and_the_slack() {
        let mut queue = MonitorQueue::new(480, 480);
        let mut output = [9.0; 480];

        queue.push(&[1.0; 960]);
        queue.pull(&mut output, 0);
        assert_eq!(output, [0.0; 480]);

        queue.push(&[1.0; 480]);
        queue.pull(&mut output, 0);
        assert_eq!(output, [1.0; 480]);
    }

    #[test]
    fn samples_keep_their_order_and_value() {
        let mut queue = MonitorQueue::new(4, 50);
        let input: Vec<f32> = (1..=200).map(|sample| sample as f32).collect();
        let mut output = [0.0; 50];

        queue.push(&input);
        queue.pull(&mut output, 0);
        assert_eq!(output[..], input[..50]);

        queue.pull(&mut output, 0);
        assert_eq!(output[..], input[50..100]);
    }

    #[test]
    fn clocks_that_drift_apart_leave_no_gap_and_no_growing_delay() {
        for drift_ppm in [-200.0, -50.0, 0.0, 50.0, 200.0] {
            for (packet_samples, pull_samples) in [(128, 480), (480, 128), (480, 480), (480, 448)] {
                let run = run_with_drift(packet_samples, pull_samples, drift_ppm);
                let case = format!("{drift_ppm} ppm, {packet_samples} in, {pull_samples} out");

                // Only the start is silent.
                let start_samples = 2 * (packet_samples + pull_samples) + FIRST_SLACK_SAMPLES;
                assert!(
                    run.silent_samples <= start_samples,
                    "{} silent samples at {case}",
                    run.silent_samples
                );

                let most_samples = 2 * packet_samples.max(pull_samples) + 2 * FIRST_SLACK_SAMPLES;
                assert!(
                    run.most_left_samples <= most_samples,
                    "{} samples left at {case}",
                    run.most_left_samples
                );
            }
        }
    }

    #[test]
    fn a_mic_that_stops_gives_silence_and_then_comes_back() {
        let mut queue = MonitorQueue::new(480, 480);
        let mut output = [9.0; 480];
        queue.push(&[1.0; 1440]);
        for _ in 0..5 {
            queue.pull(&mut output, 0);
        }
        assert_eq!(output, [0.0; 480]);

        queue.push(&[1.0; 1440]);
        queue.pull(&mut output, 0);
        assert_eq!(output, [1.0; 480]);
    }

    #[test]
    fn a_stalled_output_keeps_the_newest_sound_only() {
        let mut queue = MonitorQueue::new(480, 480);
        for packet in 0..100 {
            queue.push(&[packet as f32; 480]);
        }

        assert!(queue.samples.len() <= queue.capacity_samples);
        assert_eq!(queue.samples.back(), Some(&99.0));
    }

    #[test]
    fn a_push_larger_than_the_queue_is_cut() {
        let mut queue = MonitorQueue::new(1, 1);
        let input: Vec<f32> = (0..4096).map(|sample| sample as f32).collect();
        queue.push(&input);

        assert_eq!(queue.samples.len(), queue.capacity_samples);
        assert_eq!(queue.samples.back(), Some(&4095.0));
    }

    #[test]
    fn bridging_never_allocates() {
        for samples in [1, 480, 4096] {
            let mut queue = MonitorQueue::new(samples, samples);
            let input = vec![0.5; samples];
            let mut output = vec![0.0; samples];

            let calls = allocations_in(|| {
                for _ in 0..3000 {
                    queue.push(&input);
                    queue.pull(&mut output, samples / 2);
                }
                for _ in 0..3000 {
                    queue.pull(&mut output, 0);
                }
            });
            assert_eq!(calls, 0, "{samples} samples");
        }
    }
}
