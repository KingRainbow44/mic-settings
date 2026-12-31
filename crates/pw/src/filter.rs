use std::ffi::c_void;
use std::io::Cursor;
use std::mem;
use std::ptr::{self, NonNull};

use pipewire::core::CoreRc;
use pipewire::keys;
use pipewire::properties::properties;
use pipewire::spa::param::ParamType;
use pipewire::spa::pod::serialize::PodSerializer;
use pipewire::spa::pod::{Object, Property, Value};
use pipewire::spa::sys as spa_sys;
use pipewire::spa::utils::result::SpaResult;
use pipewire::spa::utils::{Direction, SpaTypes};
use pipewire::sys as pw_sys;

use crate::graph::FILTER_NODE;
use crate::pause::PauseWatch;
use crate::sound_path::SoundPath;

/// What the buffer of a DSP port holds at least, and the largest quantum of a graph.
const PORT_BUFFER_SAMPLES: u64 = 8192;

/// What the audio thread works on.
struct Callback {
    input: *mut c_void,
    output: *mut c_void,
    pause: PauseWatch,
    sound: SoundPath,
}

/// Our node in the graph: the microphone in, the cleaned sound out, in the same cycle.
pub(crate) struct Filter {
    filter: NonNull<pw_sys::pw_filter>,
    callback: *mut Callback,
    // PipeWire keeps pointers to these two until the filter is destroyed.
    events: Box<pw_sys::pw_filter_events>,
    hook: Box<spa_sys::spa_hook>,
    _core: CoreRc,
}

impl Filter {
    pub(crate) fn new(core: &CoreRc, sound: SoundPath) -> Result<Self, pipewire::Error> {
        let latency = process_latency(sound.latency_samples())?;
        let properties = properties! {
            *keys::NODE_NAME => FILTER_NODE,
            *keys::NODE_DESCRIPTION => "mic-settings",
            *keys::NODE_PASSIVE => "true",
            *keys::NODE_RATE => "1/48000",
            *keys::MEDIA_TYPE => "Audio",
            *keys::MEDIA_CATEGORY => "Filter",
            *keys::MEDIA_ROLE => "DSP",
        };
        // SAFETY: the core is alive, `_core` keeps it so, and the filter takes the properties.
        let filter = unsafe {
            pw_sys::pw_filter_new(
                core.as_raw_ptr(),
                c"mic-settings".as_ptr(),
                properties.into_raw(),
            )
        };
        let filter = NonNull::new(filter).ok_or(pipewire::Error::CreationFailed)?;

        // SAFETY: zero is a valid value for a table of optional callbacks.
        let mut events = Box::new(unsafe { mem::zeroed::<pw_sys::pw_filter_events>() });
        events.version = pw_sys::PW_VERSION_FILTER_EVENTS;
        events.process = Some(on_process);
        // SAFETY: zero is a hook that isn't in any list.
        let hook = Box::new(unsafe { mem::zeroed::<spa_sys::spa_hook>() });
        let callback = Callback {
            input: ptr::null_mut(),
            output: ptr::null_mut(),
            pause: PauseWatch::default(),
            sound,
        };
        let mut this = Self {
            filter,
            callback: Box::into_raw(Box::new(callback)),
            events,
            hook,
            _core: core.clone(),
        };

        this.connect(&latency)?;
        Ok(this)
    }

    fn connect(&mut self, latency: &[u8]) -> Result<(), pipewire::Error> {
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
        let output = self.add_port(Direction::Output, "capture_MONO")?;
        // SAFETY: we made it from a box, and before the connect no other thread has it.
        let callback = unsafe { &mut *self.callback };
        (callback.input, callback.output) = (input, output);

        let flags = pw_sys::pw_filter_flags_PW_FILTER_FLAG_RT_PROCESS;
        // SAFETY: the filter is alive, and zero params need no list.
        check(unsafe { pw_sys::pw_filter_connect(filter, flags, ptr::null_mut(), 0) })?;
        let mut params = [latency.as_ptr().cast::<spa_sys::spa_pod>()];
        // SAFETY: the pod lives across the call, which copies it. No port means the whole node.
        check(unsafe {
            pw_sys::pw_filter_update_params(filter, ptr::null_mut(), params.as_mut_ptr(), 1)
        })
    }

    fn add_port(&self, direction: Direction, name: &str) -> Result<*mut c_void, pipewire::Error> {
        let properties = properties! {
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
            Err(pipewire::Error::CreationFailed)
        } else {
            Ok(port)
        }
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

fn check(result: i32) -> Result<(), pipewire::Error> {
    SpaResult::from_c(result)
        .into_result()
        .map(|_| ())
        .map_err(pipewire::Error::SpaError)
}

unsafe extern "C" fn on_process(data: *mut c_void, position: *mut spa_sys::spa_io_position) {
    // SAFETY: it's the callback of a live filter, and only the audio thread uses it by now.
    let callback = unsafe { &mut *data.cast::<Callback>() };
    // SAFETY: PipeWire passes the position of this cycle, or null.
    let Some(position) = (unsafe { position.as_ref() }) else {
        return;
    };
    let block_samples = position.clock.duration.min(PORT_BUFFER_SAMPLES) as u32;
    let (clock, rate_hz) = (&position.clock, position.clock.rate.denom);
    let is_new = callback
        .pause
        .is_new_recording(clock.nsec, clock.duration, rate_hz);
    if is_new {
        callback.sound.forget();
    }

    // SAFETY: the port is one of this filter, and we are in its process call.
    let input = unsafe { pw_sys::pw_filter_get_dsp_buffer(callback.input, block_samples) };
    // SAFETY: as above.
    let output = unsafe { pw_sys::pw_filter_get_dsp_buffer(callback.output, block_samples) };
    // Nobody is linked to our output, so there is nothing to write to.
    if output.is_null() {
        return;
    }

    let samples = block_samples as usize;
    // After a pause the buffer still holds the last block from before it.
    let has_input = !input.is_null() && !is_new;
    // SAFETY: null is no microphone, and a buffer holds the samples we asked for.
    let input =
        has_input.then(|| unsafe { std::slice::from_raw_parts(input.cast::<f32>(), samples) });
    // SAFETY: as above, and an input port never shares its buffer with an output port.
    let output = unsafe { std::slice::from_raw_parts_mut(output.cast::<f32>(), samples) };
    callback.sound.process(rate_hz, input, output);
}

/// The delay of the chain, the way a node reports it to the graph.
fn process_latency(samples: u32) -> Result<Vec<u8>, pipewire::Error> {
    let samples = Value::Int(samples as i32);
    let object = Value::Object(Object {
        type_: SpaTypes::ObjectParamProcessLatency.as_raw(),
        id: ParamType::ProcessLatency.as_raw(),
        properties: vec![
            Property::new(
                spa_sys::SPA_PARAM_PROCESS_LATENCY_quantum,
                Value::Float(0.0),
            ),
            Property::new(spa_sys::SPA_PARAM_PROCESS_LATENCY_rate, samples),
            Property::new(spa_sys::SPA_PARAM_PROCESS_LATENCY_ns, Value::Long(0)),
        ],
    });

    let (bytes, _) = PodSerializer::serialize(Cursor::new(Vec::new()), &object)
        .map_err(|_| pipewire::Error::CreationFailed)?;
    Ok(bytes.into_inner())
}
