use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use pipewire::keys;
use pipewire::link::Link;
use pipewire::loop_::Timeout;
use pipewire::main_loop::MainLoopRc;
use pipewire::properties::properties;

use crate::progress::Progress;
use crate::pw::filter::{Cycle, Filter};
use crate::pw::graph::Wire;
use crate::pw::session::{Purpose, Session, failed};
use crate::stream_thread::Control;
use crate::{DeviceError, DeviceId, STREAM_RATE_HZ};

/// How often the loop looks at what the audio thread did.
const LOOK_PERIOD: Duration = Duration::from_millis(50);

/// Where the sound of a stream comes from and goes to.
#[derive(Clone, Copy)]
pub(super) enum Route<'a> {
    Record(&'a DeviceId),
    Play,
    Monitor(&'a DeviceId),
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum End {
    Stopped,
    Done,
}

/// What the audio thread tells the loop.
struct Report {
    moved_samples: AtomicUsize,
    /// The rate of the graph in its last cycle.
    rate_hz: AtomicU32,
}

/// Our node in the graph and its links, watched by the loop of one thread.
pub(super) struct Stream {
    // Order matters: fields drop from the top, and the links go before the nodes.
    links: Vec<Link>,
    filter: Filter,
    session: Session,
    report: Arc<Report>,
}

impl Stream {
    /// `process` returns how many samples it moved, and `extra` are properties of the node.
    pub(super) fn open(
        main_loop: &MainLoopRc,
        name: &str,
        extra: &[(&str, &str)],
        mut process: impl FnMut(Cycle<'_>) -> usize + Send + 'static,
    ) -> Result<Self, DeviceError> {
        let session = Session::open(main_loop, Purpose::Sound)?;
        let report = Arc::new(Report {
            moved_samples: AtomicUsize::new(0),
            rate_hz: AtomicU32::new(STREAM_RATE_HZ),
        });
        let from_thread = Arc::clone(&report);
        let filter = Filter::new(session.core(), name, extra, move |cycle| {
            let rate_hz = cycle.clock.rate_hz;
            from_thread.rate_hz.store(rate_hz, Ordering::Relaxed);
            // Nobody resamples for a filter, and a graph can need a moment to come to our rate.
            if rate_hz != STREAM_RATE_HZ {
                return;
            }

            from_thread
                .moved_samples
                .fetch_add(process(cycle), Ordering::Relaxed);
        })?;

        Ok(Self { links: Vec::new(), filter, session, report })
    }

    /// Moves sound along the route until a stop, until it's done or until a device goes away.
    pub(super) fn run(
        &mut self,
        route: Route<'_>,
        control: &Control,
        is_done: impl Fn() -> bool,
    ) -> Result<End, DeviceError> {
        let (microphone, output) = self.ends_of(route)?;
        self.links.clear();

        let mut progress = Progress::start();
        let mut known_samples = self.report.moved_samples.load(Ordering::Relaxed);
        loop {
            if control.stop.is_set() {
                return Ok(End::Stopped);
            }
            if is_done() {
                return Ok(End::Done);
            }

            self.check(microphone, output)?;
            if self.links.is_empty() {
                self.link(microphone, output)?;
            }
            let moved_samples = self.report.moved_samples.load(Ordering::Relaxed);
            if moved_samples != known_samples {
                control.mark_running();
            }
            let is_moving = progress.note(moved_samples - known_samples, Instant::now());
            is_moving.map_err(|error| self.reason_for(error))?;
            known_samples = moved_samples;

            self.session.wait(Timeout::Finite(LOOK_PERIOD))?;
        }
    }

    fn ends_of(&self, route: Route<'_>) -> Result<(Option<u32>, Option<u32>), DeviceError> {
        let graph = self.session.graph();
        let microphone = |id| graph.source(id).ok_or(DeviceError::DeviceGone);
        let output = || graph.default_output().ok_or(DeviceError::NoDefaultOutput);

        Ok(match route {
            Route::Record(id) => (Some(microphone(id)?), None),
            Route::Play => (None, Some(output()?)),
            Route::Monitor(id) => (Some(microphone(id)?), Some(output()?)),
        })
    }

    fn check(&self, microphone: Option<u32>, output: Option<u32>) -> Result<(), DeviceError> {
        let graph = self.session.graph();
        if [microphone, output]
            .into_iter()
            .flatten()
            .any(|node| !graph.has_node(node))
        {
            return Err(DeviceError::DeviceGone);
        }

        // PipeWire would resample a microphone at another rate and not tell anyone.
        let format = microphone.and_then(|node| graph.format(node));
        match format.map(|format| format.rate_hz) {
            None | Some(STREAM_RATE_HZ) => Ok(()),
            Some(rate_hz) => Err(DeviceError::WrongRate { rate_hz }),
        }
    }

    /// Sound also stands still for us while the graph runs at a rate that isn't ours.
    fn reason_for(&self, stall: DeviceError) -> DeviceError {
        match self.report.rate_hz.load(Ordering::Relaxed) {
            STREAM_RATE_HZ => stall,
            rate_hz => DeviceError::WrongRate { rate_hz },
        }
    }

    /// Links nothing as long as a port is missing. The news of it wakes the loop again.
    fn link(&mut self, microphone: Option<u32>, output: Option<u32>) -> Result<(), DeviceError> {
        let graph = self.session.graph();
        let Some(wires) = graph.wires(self.filter.node_id(), microphone, output) else {
            return Ok(());
        };

        let links = wires.iter().map(|wire| self.make(wire));
        self.links = links.collect::<Result<_, _>>()?;

        Ok(())
    }

    fn make(&self, wire: &Wire) -> Result<Link, DeviceError> {
        let properties = properties! {
            *keys::LINK_OUTPUT_NODE => wire.from_node.to_string(),
            *keys::LINK_OUTPUT_PORT => wire.from_port.to_string(),
            *keys::LINK_INPUT_NODE => wire.to_node.to_string(),
            *keys::LINK_INPUT_PORT => wire.to_port.to_string(),
        };

        self.session
            .core()
            .create_object("link-factory", &properties)
            .map_err(failed("connecting our node"))
    }
}
