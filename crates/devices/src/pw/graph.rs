use std::collections::BTreeMap;

use crate::{CaptureDevice, DeviceEvent, DeviceFormat, DeviceId, DeviceState};

/// Our own source, never in the list. Keep in sync with `SOURCE_NODE` in `pw`.
const CLEAN_SOURCE: &str = "mic-settings.clean";
const SOURCE_CLASSES: [&str; 2] = ["Audio/Source", "Audio/Source/Virtual"];
const OUTPUT_CLASSES: [&str; 2] = ["Audio/Sink", "Audio/Sink/Virtual"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Direction {
    Input,
    Output,
}

/// Which of its two format parameters a node told us about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FormatKind {
    /// Only there while the device runs.
    Current,
    Offered,
}

#[derive(Debug)]
struct Node {
    name: String,
    description: Option<String>,
    class: String,
    current_format: Option<DeviceFormat>,
    /// The first one it offers that we can read, and its index in the list.
    offered_format: Option<(u32, DeviceFormat)>,
}

#[derive(Debug)]
struct Port {
    node: u32,
    /// Counts the channels of the node in this direction.
    number: u32,
    direction: Direction,
}

/// From one port to another, each with the node it sits on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Wire {
    pub(super) from_node: u32,
    pub(super) from_port: u32,
    pub(super) to_node: u32,
    pub(super) to_port: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Microphone {
    /// Changes when the device is unplugged and comes back, the ID of the device doesn't.
    pub(super) node: u32,
    pub(super) device: CaptureDevice,
}

/// What PipeWire told us about its nodes and their ports.
#[derive(Debug, Default)]
pub(super) struct Graph {
    nodes: BTreeMap<u32, Node>,
    ports: BTreeMap<u32, Port>,
    default_microphone: Option<String>,
    default_output: Option<String>,
}

impl Graph {
    pub(super) fn add_node<'a>(&mut self, id: u32, property: impl Fn(&str) -> Option<&'a str>) {
        let Some(name) = property("node.name") else {
            return;
        };
        let node = Node {
            name: name.to_owned(),
            description: property("node.description").map(str::to_owned),
            class: property("media.class").unwrap_or_default().to_owned(),
            current_format: None,
            offered_format: None,
        };
        self.nodes.insert(id, node);
    }

    pub(super) fn add_port<'a>(&mut self, id: u32, property: impl Fn(&str) -> Option<&'a str>) {
        let direction = match property("port.direction") {
            Some("in") => Direction::Input,
            Some("out") => Direction::Output,
            _ => return,
        };
        let number = |key| property(key)?.parse().ok();
        if let (Some(node), Some(number)) = (number("node.id"), number("port.id")) {
            self.ports.insert(id, Port { node, number, direction });
        }
    }

    pub(super) fn remove(&mut self, id: u32) {
        self.nodes.remove(&id);
        self.ports.remove(&id);
    }

    /// Takes one entry of the 'default' metadata, `None` clears what it names.
    pub(super) fn set_default(&mut self, key: Option<&str>, value: Option<&str>) {
        let name = || value.and_then(name_in_json).map(str::to_owned);
        if matches!(key, None | Some("default.audio.source")) {
            self.default_microphone = name();
        }
        if matches!(key, None | Some("default.audio.sink")) {
            self.default_output = name();
        }
    }

    /// PipeWire sends the whole list again after a change, and `index` may start anywhere.
    pub(super) fn set_format(
        &mut self,
        node: u32,
        kind: FormatKind,
        index: u32,
        format: Option<DeviceFormat>,
    ) {
        let Some(node) = self.nodes.get_mut(&node) else {
            return;
        };

        match kind {
            FormatKind::Current => node.current_format = format,
            FormatKind::Offered => {
                let is_later = node.offered_format.is_some_and(|(first, _)| index > first);
                if !is_later {
                    node.offered_format = format.map(|format| (index, format));
                }
            }
        }
    }

    pub(super) fn has_node(&self, id: u32) -> bool {
        self.nodes.contains_key(&id)
    }

    pub(super) fn is_microphone(&self, id: u32) -> bool {
        self.nodes.get(&id).is_some_and(Node::is_microphone)
    }

    pub(super) fn microphones(&self) -> Vec<Microphone> {
        let nodes = self.nodes.iter().filter(|(_, node)| node.is_microphone());
        nodes
            .map(|(id, node)| Microphone {
                node: *id,
                device: CaptureDevice {
                    id: DeviceId::new(&node.name),
                    name: node.description.as_ref().unwrap_or(&node.name).clone(),
                    is_default: self.default_microphone.as_ref() == Some(&node.name),
                    // PipeWire removes the node of a device that can't be used.
                    state: DeviceState::Active,
                    format: node.format(),
                },
            })
            .collect()
    }

    /// Finds what a stream may record: any microphone, and our own source to hear the chain.
    pub(super) fn source(&self, id: &DeviceId) -> Option<u32> {
        let mut nodes = self.nodes.iter();
        nodes
            .find(|(_, node)| node.is_source() && node.name == id.as_str())
            .map(|(id, _)| *id)
    }

    pub(super) fn default_output(&self) -> Option<u32> {
        let name = self.default_output.as_ref()?;
        let mut nodes = self.nodes.iter();
        nodes
            .find(|(_, node)| node.is_output() && node.name == *name)
            .map(|(id, _)| *id)
    }

    pub(super) fn format(&self, node: u32) -> Option<DeviceFormat> {
        self.nodes.get(&node)?.format()
    }

    /// Channel 0 of the microphone into our node, and that to the front of the output.
    pub(super) fn wires(
        &self,
        own: u32,
        microphone: Option<u32>,
        output: Option<u32>,
    ) -> Option<Vec<Wire>> {
        let mut wires = Vec::new();
        if let Some(from_node) = microphone {
            wires.push(Wire {
                from_node,
                from_port: *self.ports(from_node, Direction::Output).first()?,
                to_node: own,
                to_port: *self.ports(own, Direction::Input).first()?,
            });
        }

        if let Some(to_node) = output {
            let from_port = *self.ports(own, Direction::Output).first()?;
            let front = self.ports(to_node, Direction::Input);
            front.first()?;
            wires.extend(front.into_iter().take(2).map(|to_port| Wire {
                from_node: own,
                from_port,
                to_node,
                to_port,
            }));
        }

        Some(wires)
    }

    /// In the order of the channels.
    fn ports(&self, node: u32, direction: Direction) -> Vec<u32> {
        let ports = self.ports.iter();
        let mut ports: Vec<_> = ports
            .filter(|(_, port)| port.node == node && port.direction == direction)
            .map(|(id, port)| (port.number, *id))
            .collect();
        ports.sort_unstable();

        ports.into_iter().map(|(_, id)| id).collect()
    }
}

impl Node {
    fn is_source(&self) -> bool {
        SOURCE_CLASSES.contains(&self.class.as_str())
    }

    fn is_microphone(&self) -> bool {
        self.is_source() && self.name != CLEAN_SOURCE
    }

    /// PipeWire tells the current one only while the device runs.
    fn format(&self) -> Option<DeviceFormat> {
        self.current_format
            .or(self.offered_format.map(|(_, format)| format))
    }

    fn is_output(&self) -> bool {
        OUTPUT_CLASSES.contains(&self.class.as_str())
    }
}

/// What to tell a caller who knows `before`.
pub(super) fn changes(before: &[Microphone], after: &[Microphone]) -> Vec<DeviceEvent> {
    let is_in = |list: &[Microphone], wanted: &Microphone| {
        list.iter()
            .any(|known| known.node == wanted.node && known.device.id == wanted.device.id)
    };
    let default_of = |list: &[Microphone]| {
        let mut defaults = list.iter().filter(|known| known.device.is_default);
        defaults.next().map(|known| known.device.id.clone())
    };

    let gone = before.iter().filter(|known| !is_in(after, known));
    let mut events: Vec<_> = gone
        .map(|known| DeviceEvent::Removed(known.device.id.clone()))
        .collect();
    let new = after.iter().filter(|now| !is_in(before, now));
    events.extend(new.map(|now| DeviceEvent::Added(now.device.id.clone())));
    let other_format = after.iter().filter(|now| {
        before
            .iter()
            .any(|known| known.node == now.node && known.device.format != now.device.format)
    });
    events.extend(other_format.map(|now| DeviceEvent::FormatChanged(now.device.id.clone())));
    let default = default_of(after);
    if default != default_of(before) {
        events.push(DeviceEvent::DefaultChanged(default));
    }

    events
}

/// Reads the name out of `{ "name": "alsa_input.usb" }`.
fn name_in_json(json: &str) -> Option<&str> {
    let mut quoted = json.split('"').skip(1).step_by(2);
    quoted.find(|text| *text == "name")?;

    quoted.next()
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT_48_KHZ: DeviceFormat = DeviceFormat { rate_hz: 48_000, channels: 1, bits: 16 };
    const AT_44_KHZ: DeviceFormat = DeviceFormat { rate_hz: 44_100, channels: 1, bits: 16 };

    fn from<'a>(properties: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<&'a str> {
        move |key| {
            let (_, value) = properties.iter().find(|(known, _)| *known == key)?;
            Some(*value)
        }
    }

    fn add_node(graph: &mut Graph, id: u32, name: &str, class: &str) {
        graph.add_node(id, from(&[("node.name", name), ("media.class", class)]));
    }

    fn add_port(graph: &mut Graph, id: u32, node: &str, number: &str, direction: &str) {
        let properties = [
            ("node.id", node),
            ("port.id", number),
            ("port.direction", direction),
        ];
        graph.add_port(id, from(&properties));
    }

    fn set_default(graph: &mut Graph, kind: &str, name: &str) {
        let value = format!("{{ \"name\": \"{name}\" }}");
        graph.set_default(Some(&format!("default.audio.{kind}")), Some(&value));
    }

    /// Two microphones, our own source with its filter, a speaker and an app that records.
    fn desk() -> Graph {
        let mut graph = Graph::default();
        add_node(&mut graph, 30, "alsa_output.speaker", "Audio/Sink");
        add_node(&mut graph, 31, "alsa_input.fifine", "Audio/Source");
        add_node(&mut graph, 32, "effects", "Audio/Source/Virtual");
        add_node(&mut graph, 33, CLEAN_SOURCE, "Audio/Source/Virtual");
        add_node(&mut graph, 34, "mic-settings.clean.filter", "");
        add_node(&mut graph, 35, "Discord", "Stream/Input/Audio");

        graph
    }

    fn names(graph: &Graph) -> Vec<String> {
        let microphones = graph.microphones().into_iter();
        microphones
            .map(|microphone| microphone.device.id.as_str().to_owned())
            .collect()
    }

    #[test]
    fn every_source_is_a_microphone_except_our_own() {
        assert_eq!(names(&desk()), ["alsa_input.fifine", "effects"]);
    }

    #[test]
    fn our_own_source_is_not_listed_but_can_be_recorded() {
        let graph = desk();
        let source = |name: &str| graph.source(&DeviceId::new(name));

        assert_eq!(source("alsa_input.fifine"), Some(31));
        assert_eq!(source(CLEAN_SOURCE), Some(33));
        for name in ["alsa_output.speaker", "mic-settings.clean.filter", "gone"] {
            assert_eq!(source(name), None, "{name}");
        }
    }

    #[test]
    fn a_microphone_has_the_name_people_see_and_the_node_name_only_without_one() {
        let mut graph = Graph::default();
        let mut properties = vec![("node.name", "mic"), ("media.class", "Audio/Source")];
        graph.add_node(1, from(&properties));
        properties.push(("node.description", "FIFINE K669"));
        graph.add_node(2, from(&properties));

        let microphones = graph.microphones();
        assert_eq!(microphones[0].device.name, "mic");
        assert_eq!(microphones[1].device.name, "FIFINE K669");
        assert_eq!(microphones[1].device.id, DeviceId::new("mic"));
        assert_eq!(microphones[1].device.state, DeviceState::Active);
    }

    #[test]
    fn only_the_default_source_is_the_default_and_ours_never_is() {
        let defaults = |graph: &Graph| -> Vec<bool> {
            let microphones = graph.microphones().into_iter();
            microphones
                .map(|microphone| microphone.device.is_default)
                .collect()
        };
        let mut graph = desk();
        assert_eq!(defaults(&graph), [false, false]);

        set_default(&mut graph, "sink", "effects");
        set_default(&mut graph, "source", "alsa_input.fifine");
        assert_eq!(defaults(&graph), [true, false]);
        set_default(&mut graph, "source", CLEAN_SOURCE);
        assert_eq!(defaults(&graph), [false, false]);
        set_default(&mut graph, "source", "effects");
        assert_eq!(defaults(&graph), [false, true]);
        graph.set_default(None, None);
        assert_eq!(defaults(&graph), [false, false]);
    }

    #[test]
    fn the_format_in_use_wins_over_the_one_on_offer() {
        let format = |graph: &Graph| graph.microphones()[0].device.format;
        let mut graph = desk();
        assert_eq!(format(&graph), None);

        graph.set_format(31, FormatKind::Offered, 0, Some(AT_48_KHZ));
        assert_eq!(format(&graph), Some(AT_48_KHZ));
        graph.set_format(31, FormatKind::Current, 0, Some(AT_44_KHZ));
        assert_eq!(format(&graph), Some(AT_44_KHZ));
        graph.set_format(99, FormatKind::Current, 0, Some(AT_44_KHZ));
    }

    #[test]
    fn the_first_format_on_offer_that_we_can_read_counts_until_the_list_comes_again() {
        let mut graph = desk();
        let mut format_after = |index, format| {
            graph.set_format(31, FormatKind::Offered, index, format);
            graph.microphones()[0].device.format
        };

        assert_eq!(format_after(29, None), None);
        assert_eq!(format_after(30, Some(AT_48_KHZ)), Some(AT_48_KHZ));
        assert_eq!(format_after(31, Some(AT_44_KHZ)), Some(AT_48_KHZ));
        assert_eq!(format_after(29, Some(AT_44_KHZ)), Some(AT_44_KHZ));
        assert_eq!(format_after(30, Some(AT_48_KHZ)), Some(AT_44_KHZ));
    }

    #[test]
    fn the_default_output_is_a_speaker_that_exists() {
        let mut graph = desk();
        assert_eq!(graph.default_output(), None);

        set_default(&mut graph, "sink", "alsa_output.speaker");
        assert_eq!(graph.default_output(), Some(30));
        graph.remove(30);
        assert_eq!(graph.default_output(), None);
        set_default(&mut graph, "sink", "effects");
        assert_eq!(graph.default_output(), None);
    }

    #[test]
    fn channel_0_of_the_microphone_goes_through_our_node_to_the_front_of_the_output() {
        let mut graph = desk();
        let ports = [
            (41, "30", "1", "in"),
            (42, "30", "0", "in"),
            (43, "30", "2", "in"),
            (44, "30", "0", "out"),
            (45, "31", "1", "out"),
            (46, "31", "0", "out"),
            (47, "31", "0", "in"),
            (48, "50", "0", "in"),
        ];
        for (id, node, number, direction) in ports {
            add_port(&mut graph, id, node, number, direction);
        }
        let wire = |from_node, from_port, to_node, to_port| Wire {
            from_node,
            from_port,
            to_node,
            to_port,
        };
        let into_ours = wire(31, 46, 50, 48);
        assert_eq!(graph.wires(50, Some(31), None), Some(vec![into_ours]));
        assert_eq!(
            graph.wires(50, None, Some(30)),
            None,
            "our output is missing"
        );

        add_port(&mut graph, 49, "50", "0", "out");
        let (left, right) = (wire(50, 49, 30, 42), wire(50, 49, 30, 41));
        assert_eq!(graph.wires(50, None, Some(30)), Some(vec![left, right]));
        assert_eq!(
            graph.wires(50, Some(31), Some(30)),
            Some(vec![into_ours, left, right])
        );
        assert_eq!(graph.wires(50, Some(32), Some(30)), None);
        assert_eq!(graph.wires(99, Some(31), None), None);

        graph.remove(41);
        graph.remove(43);
        assert_eq!(graph.wires(50, None, Some(30)), Some(vec![left]));
    }

    #[test]
    fn a_port_without_a_node_a_number_or_a_direction_is_left_out() {
        let mut graph = desk();
        add_port(&mut graph, 41, "31", "x", "out");
        add_port(&mut graph, 42, "", "0", "out");
        add_port(&mut graph, 43, "31", "0", "notify");
        add_port(&mut graph, 48, "50", "0", "in");

        assert_eq!(graph.wires(50, Some(31), None), None);
    }

    #[test]
    fn the_name_is_found_however_the_session_manager_writes_the_json() {
        for json in [r#"{"name":"mic"}"#, r#"{ "other": "x", "name" : "mic" }"#] {
            assert_eq!(name_in_json(json), Some("mic"), "{json}");
        }
        for json in ["", "{}", r#"{"name":"#, r#"{"name"}"#] {
            assert_eq!(name_in_json(json), None, "{json}");
        }
    }

    #[test]
    fn a_microphone_that_comes_goes_or_changes_is_reported() {
        let mut graph = desk();
        let before = graph.microphones();
        assert_eq!(changes(&before, &before), []);

        let (fifine, webcam) = (
            DeviceId::new("alsa_input.fifine"),
            DeviceId::new("alsa_input.webcam"),
        );
        graph.remove(32);
        add_node(&mut graph, 40, "alsa_input.webcam", "Audio/Source");
        add_node(&mut graph, 41, "alsa_output.other", "Audio/Sink");
        graph.set_format(31, FormatKind::Current, 0, Some(AT_44_KHZ));
        set_default(&mut graph, "source", "alsa_input.fifine");
        assert_eq!(
            changes(&before, &graph.microphones()),
            [
                DeviceEvent::Removed(DeviceId::new("effects")),
                DeviceEvent::Added(webcam.clone()),
                DeviceEvent::FormatChanged(fifine.clone()),
                DeviceEvent::DefaultChanged(Some(fifine.clone())),
            ]
        );

        assert_eq!(
            changes(&graph.microphones(), &[]),
            [
                DeviceEvent::Removed(fifine),
                DeviceEvent::Removed(webcam),
                DeviceEvent::DefaultChanged(None),
            ]
        );
    }

    #[test]
    fn a_microphone_that_was_replugged_between_two_looks_is_removed_and_added() {
        let mut graph = desk();
        let before = graph.microphones();
        graph.remove(31);
        add_node(&mut graph, 77, "alsa_input.fifine", "Audio/Source");

        let id = DeviceId::new("alsa_input.fifine");
        assert_eq!(
            changes(&before, &graph.microphones()),
            [DeviceEvent::Removed(id.clone()), DeviceEvent::Added(id)]
        );
    }
}
