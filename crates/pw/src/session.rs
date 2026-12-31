use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use mic_settings_state::{MicrophoneId, StateSlot};
use pipewire::context::ContextRc;
use pipewire::core::{self, CoreRc, PW_ID_CORE};
use pipewire::keys;
use pipewire::link::Link;
use pipewire::metadata::{Metadata, MetadataListener};
use pipewire::node::{Node, NodeChangeMask, NodeListener};
use pipewire::properties::properties;
use pipewire::proxy::ProxyT;
use pipewire::registry::{self, GlobalObject};
use pipewire::spa::param::ParamType;
use pipewire::spa::pod::Pod;
use pipewire::spa::utils::dict::DictRef;
use pipewire::types::ObjectType;

use crate::file_watch::{FileIdentity, FileWatch};
use crate::filter::Filter;
use crate::graph::{Feed, Graph, RateKind, SOURCE_NODE, Wire};
use crate::host::{HostError, HostEvent, SOURCE_NAME};
use crate::node_rate::rate_hz;
use crate::sound_path::{SoundPath, build_remover};

/// What the server sends when the connection is gone.
const BROKEN_PIPE: i32 = -32;

pub(crate) type OnEvent = Rc<dyn Fn(HostEvent)>;

/// One connection to PipeWire, with all we have in its graph.
pub(crate) struct Session {
    // Order matters: fields drop from the top, and nobody may call into what is already gone.
    _registry_listener: registry::Listener,
    _core_listener: core::Listener,
    wiring: Rc<RefCell<Wiring>>,
    _source: Node,
    _filter: Filter,
    is_lost: Rc<Cell<bool>>,
    state_slot: StateSlot,
    state_watch: FileWatch<FileIdentity>,
}

impl Session {
    pub(crate) fn open(
        context: &ContextRc,
        state_file: &Path,
        chosen: Option<MicrophoneId>,
        on_event: &OnEvent,
    ) -> Result<Self, HostError> {
        let core = context.connect_rc(None).map_err(HostError::Unreachable)?;
        let state_watch = FileWatch::start(state_file);
        let sound = SoundPath::open(build_remover(), state_file);
        let state_slot = sound.state_slot();
        let microphone_rate_hz = sound.microphone_rate_hz();
        let filter = Filter::new(&core, sound)?;
        let source = create_source(&core)?;

        let wiring = Rc::new(RefCell::new(Wiring {
            core: core.clone(),
            graph: Graph::default(),
            chosen,
            links: [None, None],
            default_metadata: None,
            nodes: BTreeMap::new(),
            microphone_rate_hz,
            is_settled: false,
            announced: None,
            on_event: Rc::clone(on_event),
        }));
        let is_lost = Rc::new(Cell::new(false));
        let core_listener = listen_to_core(&core, &is_lost, &wiring);
        let registry_listener = listen_to_registry(&core, &wiring)?;

        Ok(Self {
            _registry_listener: registry_listener,
            _core_listener: core_listener,
            wiring,
            _source: source,
            _filter: filter,
            is_lost,
            state_slot,
            state_watch,
        })
    }

    pub(crate) fn is_lost(&self) -> bool {
        self.is_lost.get()
    }

    pub(crate) fn choose(&self, chosen: Option<MicrophoneId>) {
        let mut wiring = self.wiring.borrow_mut();
        wiring.chosen = chosen;
        wiring.update();
    }

    /// The once-a-second check of the state file and of our links.
    pub(crate) fn check(&mut self) {
        if self.state_watch.has_changed() {
            self.state_slot.offer(self.state_watch.path());
        }

        self.wiring.borrow_mut().check();
    }
}

/// A virtual source of the server's own, which feeds PulseAudio apps too. A filter can't.
fn create_source(core: &CoreRc) -> Result<Node, pipewire::Error> {
    let properties = properties! {
        *keys::FACTORY_NAME => "support.null-audio-sink",
        *keys::NODE_NAME => SOURCE_NODE,
        *keys::NODE_DESCRIPTION => SOURCE_NAME,
        *keys::NODE_VIRTUAL => "true",
        *keys::NODE_PASSIVE => "true",
        // With 'Audio/Source' it gets no ports at all.
        *keys::MEDIA_CLASS => "Audio/Source/Virtual",
        "audio.position" => "[ MONO ]",
        "monitor.passthrough" => "true",
    };

    core.create_object("adapter", &properties)
}

fn listen_to_core(
    core: &CoreRc,
    is_lost: &Rc<Cell<bool>>,
    wiring: &Rc<RefCell<Wiring>>,
) -> core::Listener {
    let (is_lost, weak_wiring) = (Rc::clone(is_lost), Rc::downgrade(wiring));
    core.add_listener_local()
        .error(move |id, _, result, message| {
            if id == PW_ID_CORE && result == BROKEN_PIPE {
                is_lost.set(true);
            } else if let Some(wiring) = weak_wiring.upgrade() {
                let wiring = wiring.borrow();
                // PipeWire calls it an error to ask a node at rest for its format.
                if !wiring.is_node_proxy(id) {
                    let message = format!("PipeWire says: {message}");
                    (wiring.on_event)(HostEvent::Problem(message));
                }
            }
        })
        .register()
}

fn listen_to_registry(
    core: &CoreRc,
    wiring: &Rc<RefCell<Wiring>>,
) -> Result<registry::Listener, pipewire::Error> {
    let registry = core.get_registry_rc()?;
    let (on_new, on_removed) = (Rc::clone(wiring), Rc::clone(wiring));
    let binding = registry.clone();

    Ok(registry
        .add_listener_local()
        .global(move |global| {
            if is_default_metadata(global) {
                match binding.bind::<Metadata, _>(global) {
                    Ok(metadata) => listen_to_metadata(metadata, &on_new),
                    Err(error) => on_new.borrow().report(&error),
                }
            }
            on_new.borrow_mut().add(global);
            if global.type_ == ObjectType::Node {
                match binding.bind::<Node, _>(global) {
                    Ok(node) => listen_to_node(node, global.id, &on_new),
                    Err(error) => on_new.borrow().report(&error),
                }
            }
        })
        .global_remove(move |id| on_removed.borrow_mut().remove(id))
        .register())
}

fn is_default_metadata(global: &GlobalObject<&DictRef>) -> bool {
    let name = global.props.and_then(|props| props.get("metadata.name"));

    global.type_ == ObjectType::Metadata && name == Some("default")
}

fn listen_to_metadata(metadata: Metadata, wiring: &Rc<RefCell<Wiring>>) {
    let weak_wiring = Rc::downgrade(wiring);
    let listener = metadata
        .add_listener_local()
        .property(move |_, key, _, value| {
            if let Some(wiring) = weak_wiring.upgrade() {
                let mut wiring = wiring.borrow_mut();
                wiring.graph.set_default(key, value);
                wiring.update();
            }
            0
        })
        .register();

    wiring.borrow_mut().default_metadata = Some((listener, metadata));
}

fn listen_to_node(node: Node, id: u32, wiring: &Rc<RefCell<Wiring>>) {
    let (weak_wiring, on_info) = (Rc::downgrade(wiring), Rc::downgrade(wiring));
    let listener = node
        .add_listener_local()
        .info(move |info| {
            // Without the bit the properties are empty and say nothing.
            if !info.change_mask().contains(NodeChangeMask::PROPS) {
                return;
            }
            if let Some(wiring) = on_info.upgrade() {
                let mut wiring = wiring.borrow_mut();
                let properties = info.props();
                let link_group = properties.and_then(|props| props.get("node.link-group"));
                wiring.graph.set_link_group(id, link_group);
                wiring.update();
            }
        })
        .param(move |_, parameter, index, _, pod| {
            let kind = match parameter {
                ParamType::Format => RateKind::Current,
                ParamType::EnumFormat => RateKind::Offered,
                _ => return,
            };
            if let Some(wiring) = weak_wiring.upgrade() {
                let mut wiring = wiring.borrow_mut();
                let rate_hz = pod.and_then(|pod| rate_hz(Pod::as_bytes(pod)));
                wiring.graph.set_rate(id, kind, index, rate_hz);
                wiring.update();
            }
        })
        .register();
    node.subscribe_params(&[ParamType::EnumFormat, ParamType::Format]);

    wiring.borrow_mut().nodes.insert(id, (listener, node));
}

struct HeldLink {
    wire: Wire,
    /// Was it missing in the graph at the last check?
    is_missing: bool,
    // Dropping it removes the link from the graph.
    _link: Link,
}

/// Keeps the links the way the graph and the chosen microphone want them.
struct Wiring {
    links: [Option<HeldLink>; 2],
    default_metadata: Option<(MetadataListener, Metadata)>,
    nodes: BTreeMap<u32, (NodeListener, Node)>,
    /// For the audio thread, 0 while we don't know it.
    microphone_rate_hz: Arc<AtomicU32>,
    core: CoreRc,
    graph: Graph,
    chosen: Option<MicrophoneId>,
    /// Did PipeWire have the time to tell us all it has?
    is_settled: bool,
    announced: Option<Feed>,
    on_event: OnEvent,
}

impl Wiring {
    fn report(&self, error: &pipewire::Error) {
        (self.on_event)(HostEvent::Problem(error.to_string()));
    }

    fn is_node_proxy(&self, id: u32) -> bool {
        let mut nodes = self.nodes.values();
        nodes.any(|(_, node)| node.upcast_ref().id() == id)
    }

    fn add(&mut self, global: &GlobalObject<&DictRef>) {
        let Some(properties) = global.props else {
            return;
        };
        let property = |key: &str| properties.get(key);
        match global.type_ {
            ObjectType::Node => self.graph.add_node(global.id, property),
            ObjectType::Port => self.graph.add_port(global.id, property),
            ObjectType::Link => self.graph.add_link(global.id, property),
            _ => return,
        }

        self.update();
    }

    fn remove(&mut self, id: u32) {
        self.nodes.remove(&id);
        self.graph.remove(id);
        self.update();
    }

    fn update(&mut self) {
        // Sooner we would link the wrong microphone first.
        if !self.is_settled {
            return;
        }

        let feed = self.graph.feed(self.chosen.as_ref());
        let rate_hz = feed.microphone().and_then(|own| self.graph.rate_hz(own));
        self.microphone_rate_hz
            .store(rate_hz.unwrap_or_default(), Ordering::Relaxed);
        let wanted = self.graph.wanted_wires(feed.microphone());
        for (index, wire) in wanted.into_iter().enumerate() {
            let held = self.links[index].as_ref().map(|held| held.wire);
            if held != wire {
                self.links[index] = None;
                self.links[index] = wire.and_then(|wire| self.link(wire));
            }
        }

        if self.announced.as_ref() != Some(&feed) {
            (self.on_event)(match &feed {
                Feed::Microphone(microphone) => HostEvent::Cleaning {
                    name: microphone.name.clone(),
                    id: microphone.id.clone(),
                },
                Feed::Unplugged(id) => HostEvent::Unplugged(id.clone()),
                Feed::Looped(id) => HostEvent::Looped(id.clone()),
                Feed::Missing => HostEvent::NoMicrophone,
            });
            self.announced = Some(feed);
        }
    }

    fn link(&self, wire: Wire) -> Option<HeldLink> {
        let properties = properties! {
            *keys::LINK_OUTPUT_NODE => wire.from.node.to_string(),
            *keys::LINK_OUTPUT_PORT => wire.from.port.to_string(),
            *keys::LINK_INPUT_NODE => wire.to.node.to_string(),
            *keys::LINK_INPUT_PORT => wire.to.port.to_string(),
            // Or the microphone would stay open while no app records.
            *keys::LINK_PASSIVE => "true",
        };
        match self.core.create_object("link-factory", &properties) {
            Ok(link) => Some(HeldLink { wire, is_missing: false, _link: link }),
            Err(error) => {
                self.report(&error);
                None
            }
        }
    }

    /// Lets go of a link that the graph refused or lost, and then makes what is missing.
    fn check(&mut self) {
        // The first check comes a second after the start. A sync won't do, the crate asserts on it.
        self.is_settled = true;
        for held in &mut self.links {
            let Some(link) = held else {
                continue;
            };
            let was_missing = link.is_missing;
            link.is_missing = !self.graph.has_wire(link.wire);
            // One check later, as a new link needs a moment to show up.
            if was_missing && link.is_missing {
                *held = None;
            }
        }

        self.update();
    }
}
