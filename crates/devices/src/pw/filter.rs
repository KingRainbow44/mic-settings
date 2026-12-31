use std::ffi::c_void;
use std::io;
use std::mem;
use std::ptr::{self, NonNull};

use pipewire::core::CoreRc;
use pipewire::keys;
use pipewire::properties::{PropertiesBox, properties};
use pipewire::spa::sys as spa_sys;
use pipewire::spa::utils::Direction;
use pipewire::sys as pw_sys;

use crate::DeviceError;

/// What the buffer of a DSP port holds at least, and the largest block of a graph.
const PORT_BUFFER_SAMPLES: u64 = 8192;

/// The clock of the graph at the start of a block.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Clock {
    pub(super) id: u32,
    pub(super) position_samples: u64,
    pub(super) block_samples: u64,
    pub(super) rate_hz: u32,
}

/// One turn of the graph.
pub(super) struct Cycle<'a> {
    pub(super) clock: Clock,
    /// Nothing while no microphone is linked, or when it sent nothing.
    pub(super) input: Option<&'a [f32]>,
    /// Silent until it's written to, and nothing while no output is linked.
    pub(super) output: Option<&'a mut [f32]>,
}

/// Runs on the audio thread, so it may not allocate, lock, log, wait or panic.
type Process = Box<dyn FnMut(Cycle<'_>) + Send>;

/// What the audio thread works on.
struct Callback {
    input: *mut c_void,
    output: *mut c_void,
    process: Process,
}

/// Our node in the graph: one input, one output, and sound at the rate of the graph.
pub(super) struct Filter {
    filter: NonNull<pw_sys::pw_filter>,
    callback: *mut Callback,
    // PipeWire keeps pointers to these two until the filter is destroyed.
    events: Box<pw_sys::pw_filter_events>,
    hook: Box<spa_sys::spa_hook>,
    _core: CoreRc,
}

impl Filter {
    /// `extra` are properties of the node beside those that every node of ours has.
    pub(super) fn new(
        core: &CoreRc,
        name: &str,
        extra: &[(&str, &str)],
        process: impl FnMut(Cycle<'_>) + Send + 'static,
    ) -> Result<Self, DeviceError> {
        let mut properties = properties! {
            *keys::NODE_NAME => name,
            *keys::NODE_DESCRIPTION => "mic-settings",
            // PipeWire then runs the graph at our rate, if it may.
            *keys::NODE_RATE => "1/48000",
            *keys::MEDIA_TYPE => "Audio",
            *keys::MEDIA_CATEGORY => "Filter",
            *keys::MEDIA_ROLE => "DSP",
        };
        for (key, value) in extra {
            properties.insert(*key, *value);
        }

        // SAFETY: the core is alive, `_core` keeps it so, and the filter takes the properties.
        let filter = unsafe {
            pw_sys::pw_filter_new(
                core.as_raw_ptr(),
                c"mic-settings".as_ptr(),
                properties.into_raw(),
            )
        };
        let filter = NonNull::new(filter).ok_or_else(failed)?;

        // SAFETY: zero is a valid value for a table of optional callbacks.
        let mut events = Box::new(unsafe { mem::zeroed::<pw_sys::pw_filter_events>() });
        events.version = pw_sys::PW_VERSION_FILTER_EVENTS;
        events.process = Some(on_process);
        // SAFETY: zero is a hook that isn't in any list.
        let hook = Box::new(unsafe { mem::zeroed::<spa_sys::spa_hook>() });
        let callback = Callback {
            input: ptr::null_mut(),
            output: ptr::null_mut(),
            process: Box::new(process),
        };

        let mut this = Self {
            filter,
            callback: Box::into_raw(Box::new(callback)),
            events,
            hook,
            _core: core.clone(),
        };

        this.connect()?;
        Ok(this)
    }

    fn connect(&mut self) -> Result<(), DeviceError> {
        let filter = self.filter.as_ptr();
        // SAFETY: the table, the hook and the callback live until `drop` destroyed the filter.
        unsafe {
            pw_sys::pw_filter_add_listener(
                filter,
                &mut *self.hook,
                &*self.events,
                self.callback.cast(),
            );
        }

        let input = self.add_port(Direction::Input, "input_MONO")?;
        let output = self.add_port(Direction::Output, "output_MONO")?;
        // SAFETY: we made it from a box, and before the connect no other thread has it.
        let callback = unsafe { &mut *self.callback };
        (callback.input, callback.output) = (input, output);

        let flags = pw_sys::pw_filter_flags_PW_FILTER_FLAG_RT_PROCESS;
        // SAFETY: the filter is alive, and zero params need no list.
        match unsafe { pw_sys::pw_filter_connect(filter, flags, ptr::null_mut(), 0) } {
            result if result < 0 => Err(DeviceError::System { action: ACTION, code: result }),
            _ => Ok(()),
        }
    }

    fn add_port(&self, direction: Direction, name: &str) -> Result<*mut c_void, DeviceError> {
        let properties: PropertiesBox = properties! {
            *keys::FORMAT_DSP => "32 bit float mono audio",
            *keys::PORT_NAME => name,
            *keys::AUDIO_CHANNEL => "MONO",
        };
        // SAFETY: the filter is alive and takes the properties, and zero params need no list.
        let port = unsafe {
            pw_sys::pw_filter_add_port(
                self.filter.as_ptr(),
                direction.as_raw(),
                pw_sys::pw_filter_port_flags_PW_FILTER_PORT_FLAG_MAP_BUFFERS,
                // Without any data of its own a port still has an address to call it by.
                0,
                properties.into_raw(),
                ptr::null_mut(),
                0,
            )
        };

        if port.is_null() {
            Err(failed())
        } else {
            Ok(port)
        }
    }

    /// No node has this ID until the server has answered.
    pub(super) fn node_id(&self) -> u32 {
        // SAFETY: the filter is alive.
        unsafe { pw_sys::pw_filter_get_node_id(self.filter.as_ptr()) }
    }
}

impl Drop for Filter {
    fn drop(&mut self) {
        // SAFETY: we own it. This waits until the audio thread let go of the node.
        unsafe { pw_sys::pw_filter_destroy(self.filter.as_ptr()) };
        // SAFETY: it came from `Box::into_raw`, and no callback runs any more.
        drop(unsafe { Box::from_raw(self.callback) });
    }
}

const ACTION: &str = "adding our node to PipeWire";

fn failed() -> DeviceError {
    let code = io::Error::last_os_error().raw_os_error();
    DeviceError::System { action: ACTION, code: code.unwrap_or_default() }
}

unsafe extern "C" fn on_process(data: *mut c_void, position: *mut spa_sys::spa_io_position) {
    // SAFETY: it's the callback of a live filter, and only the audio thread uses it by now.
    let callback = unsafe { &mut *data.cast::<Callback>() };
    // SAFETY: PipeWire passes the position of this cycle, or null.
    let Some(position) = (unsafe { position.as_ref() }) else {
        return;
    };

    let clock = Clock {
        id: position.clock.id,
        position_samples: position.clock.position,
        block_samples: position.clock.duration.min(PORT_BUFFER_SAMPLES),
        rate_hz: position.clock.rate.denom,
    };

    let block_samples = clock.block_samples as u32;
    // SAFETY: the port is one of this filter, and we are in its process call.
    let input = unsafe { pw_sys::pw_filter_get_dsp_buffer(callback.input, block_samples) };
    // SAFETY: as above.
    let output = unsafe { pw_sys::pw_filter_get_dsp_buffer(callback.output, block_samples) };
    let samples = block_samples as usize;
    // SAFETY: null is no link, and a buffer holds the samples we asked for.
    let input = (!input.is_null())
        .then(|| unsafe { std::slice::from_raw_parts(input.cast::<f32>(), samples) });
    // SAFETY: as above, and an input port never shares its buffer with an output port.
    let mut output = (!output.is_null())
        .then(|| unsafe { std::slice::from_raw_parts_mut(output.cast::<f32>(), samples) });
    if let Some(output) = &mut output {
        output.fill(0.0);
    }

    (callback.process)(Cycle { clock, input, output });
}
