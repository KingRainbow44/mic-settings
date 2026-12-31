use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::io;
use std::rc::Rc;
use std::time::Instant;

use pipewire::context::ContextRc;
use pipewire::core::{self, CoreRc, PW_ID_CORE};
use pipewire::keys;
use pipewire::loop_::Timeout;
use pipewire::main_loop::MainLoopRc;
use pipewire::metadata::{Metadata, MetadataListener};
use pipewire::node::{Node, NodeListener};
use pipewire::properties::{PropertiesBox, properties};
use pipewire::registry::{self, GlobalObject, RegistryRc};
use pipewire::spa::param::ParamType;
use pipewire::spa::pod::Pod;
use pipewire::types::ObjectType;

use crate::progress::PATIENCE;
use crate::pw::answer::Answer;
use crate::pw::format::device_format;
use crate::pw::graph::{FormatKind, Graph};
use crate::{CaptureDevice, DeviceError};

/// What the server sends when the connection is gone.
const BROKEN_PIPE: i32 = -32;

/// Asks PipeWire for every microphone it has. It forgets one that isn't plugged in.
pub fn list_capture_devices() -> Result<Vec<CaptureDevice>, DeviceError> {
    let session = Session::open(&new_main_loop()?, Purpose::Devices)?;
    let microphones = session.graph().microphones().into_iter();

    Ok(microphones.map(|microphone| microphone.device).collect())
}

pub(super) fn new_main_loop() -> Result<MainLoopRc, DeviceError> {
    pipewire::init();
    MainLoopRc::new(None).map_err(failed("starting a loop"))
}

pub(super) fn failed(action: &'static str) -> impl Fn(pipewire::Error) -> DeviceError {
    move |_| DeviceError::System {
        action,
        code: io::Error::last_os_error()
            .raw_os_error()
            .unwrap_or_default(),
    }
}

/// What a connection is for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Purpose {
    Devices,
    /// Asks for a realtime audio thread, which also raises the priority of the calling one.
    Sound,
}

/// What a callback heard, kept until it's over, as a panic in one would end the program.
enum Notice {
    Added(GlobalObject<PropertiesBox>),
    Removed(u32),
    Default {
        key: Option<String>,
        value: Option<String>,
    },
    Format {
        node: u32,
        kind: FormatKind,
        index: u32,
        pod: Option<Vec<u8>>,
    },
}

type Notices = Rc<RefCell<Vec<Notice>>>;

/// One connection to PipeWire, and what the server told us over it.
pub(super) struct Session {
    // Order matters: fields drop from the top, and a listener goes before what it listens to.
    nodes: BTreeMap<u32, (NodeListener, Node)>,
    default_metadata: Option<(u32, MetadataListener, Metadata)>,
    _registry_listener: registry::Listener,
    registry: RegistryRc,
    _core_listener: core::Listener,
    core: CoreRc,
    main_loop: MainLoopRc,
    notices: Notices,
    is_lost: Rc<Cell<bool>>,
    graph: Graph,
}

impl Session {
    /// Returns once it knows every device. Fails when PipeWire can't be reached.
    pub(super) fn open(main_loop: &MainLoopRc, purpose: Purpose) -> Result<Self, DeviceError> {
        // The default file of older versions gives us no realtime thread.
        let properties = (purpose == Purpose::Sound)
            .then(|| properties! { *keys::CONFIG_NAME => "client-rt.conf" });
        let context = ContextRc::new(main_loop, properties).map_err(failed("starting PipeWire"))?;
        let core = context
            .connect_rc(None)
            .map_err(|_| DeviceError::ServiceStopped)?;

        let is_lost = Rc::new(Cell::new(false));
        let lost = Rc::clone(&is_lost);
        let core_listener = core
            .add_listener_local()
            // Other errors are about one object, and we see in the graph what became of it.
            .error(move |id, _, result, _| {
                if id == PW_ID_CORE && result == BROKEN_PIPE {
                    lost.set(true);
                }
            })
            .register();
        let registry = core
            .get_registry_rc()
            .map_err(failed("opening the device list"))?;
        let notices = Notices::default();
        let registry_listener = listen_to_registry(&registry, &notices);

        let mut session = Self {
            nodes: BTreeMap::new(),
            default_metadata: None,
            _registry_listener: registry_listener,
            registry,
            _core_listener: core_listener,
            core,
            main_loop: main_loop.clone(),
            notices,
            is_lost,
            graph: Graph::default(),
        };
        // The first answer names the devices. We then ask for more, and the second has it all.
        session.wait_for_answer()?;
        session.wait_for_answer()?;

        Ok(session)
    }

    pub(super) fn graph(&self) -> &Graph {
        &self.graph
    }

    pub(super) fn core(&self) -> &CoreRc {
        &self.core
    }

    /// Waits for news and takes it in. Fails when the connection is gone.
    pub(super) fn wait(&mut self, longest: Timeout) -> Result<(), DeviceError> {
        self.main_loop.loop_().iterate(longest);
        for notice in self.notices.take() {
            self.note(notice)?;
        }

        if self.is_lost.get() {
            Err(DeviceError::ServiceStopped)
        } else {
            Ok(())
        }
    }

    fn wait_for_answer(&mut self) -> Result<(), DeviceError> {
        let answer = Answer::ask(&self.core)?;
        let deadline = Instant::now() + PATIENCE;
        while !answer.is_here() {
            let rest = deadline.saturating_duration_since(Instant::now());
            if rest.is_zero() {
                return Err(DeviceError::Stalled);
            }
            self.wait(Timeout::Finite(rest))?;
        }

        Ok(())
    }

    fn note(&mut self, notice: Notice) -> Result<(), DeviceError> {
        match notice {
            Notice::Added(global) => return self.add(&global),
            Notice::Removed(id) => {
                self.nodes.remove(&id);
                self.graph.remove(id);
                if self
                    .default_metadata
                    .take_if(|(own, ..)| *own == id)
                    .is_some()
                {
                    self.graph.set_default(None, None);
                }
            }
            Notice::Default { key, value } => {
                self.graph.set_default(key.as_deref(), value.as_deref());
            }
            Notice::Format { node, kind, index, pod } => {
                let format = pod.as_deref().and_then(device_format);
                self.graph.set_format(node, kind, index, format);
            }
        }

        Ok(())
    }

    fn add(&mut self, global: &GlobalObject<PropertiesBox>) -> Result<(), DeviceError> {
        let Some(properties) = &global.props else {
            return Ok(());
        };

        let property = |key: &str| properties.get(key);
        match global.type_ {
            ObjectType::Port => self.graph.add_port(global.id, property),
            ObjectType::Node => {
                self.graph.add_node(global.id, property);
                if self.graph.is_microphone(global.id) {
                    let bound = listen_to_formats(&self.registry, global, &self.notices)?;
                    self.nodes.insert(global.id, bound);
                }
            }
            ObjectType::Metadata if property("metadata.name") == Some("default") => {
                let (listener, metadata) =
                    listen_to_defaults(&self.registry, global, &self.notices)?;
                self.default_metadata = Some((global.id, listener, metadata));
            }
            _ => {}
        }

        Ok(())
    }
}

fn listen_to_registry(registry: &RegistryRc, notices: &Notices) -> registry::Listener {
    let (added, removed) = (Rc::clone(notices), Rc::clone(notices));

    registry
        .add_listener_local()
        .global(move |global| added.borrow_mut().push(Notice::Added(global.to_owned())))
        .global_remove(move |id| removed.borrow_mut().push(Notice::Removed(id)))
        .register()
}

fn listen_to_formats(
    registry: &RegistryRc,
    global: &GlobalObject<PropertiesBox>,
    notices: &Notices,
) -> Result<(NodeListener, Node), DeviceError> {
    let node: Node = registry
        .bind(global)
        .map_err(failed("asking for the format of a microphone"))?;
    let (id, notices) = (global.id, Rc::clone(notices));
    let listener = node
        .add_listener_local()
        .param(move |_, parameter, index, _, pod| {
            let kind = match parameter {
                ParamType::Format => FormatKind::Current,
                ParamType::EnumFormat => FormatKind::Offered,
                _ => return,
            };
            let pod = pod.map(|pod| Pod::as_bytes(pod).to_vec());
            notices
                .borrow_mut()
                .push(Notice::Format { node: id, kind, index, pod });
        })
        .register();
    node.subscribe_params(&[ParamType::EnumFormat, ParamType::Format]);

    Ok((listener, node))
}

fn listen_to_defaults(
    registry: &RegistryRc,
    global: &GlobalObject<PropertiesBox>,
    notices: &Notices,
) -> Result<(MetadataListener, Metadata), DeviceError> {
    let metadata: Metadata = registry
        .bind(global)
        .map_err(failed("asking for the default devices"))?;
    let notices = Rc::clone(notices);
    let listener = metadata
        .add_listener_local()
        .property(move |_, key, _, value| {
            let (key, value) = (key.map(str::to_owned), value.map(str::to_owned));
            notices.borrow_mut().push(Notice::Default { key, value });
            0
        })
        .register();

    Ok((listener, metadata))
}
