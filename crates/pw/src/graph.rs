use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use mic_settings_state::MicrophoneId;

/// What apps pick, by the name the system uses.
pub(crate) const SOURCE_NODE: &str = "mic-settings.clean";
/// Our own node in front of it, where the chain runs.
pub(crate) const FILTER_NODE: &str = "mic-settings.clean.filter";

const SOURCE_CLASS: &str = "Audio/Source";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Direction {
    Input,
    Output,
}

#[derive(Debug)]
struct Node {
    name: String,
    description: Option<String>,
    class: String,
    session_priority: i32,
    client: Option<u32>,
    /// Shared by nodes that hand sound to each other without a link. Two programs can use the same.
    link_group: Option<String>,
    current_rate_hz: Option<u32>,
    /// The first one of its list, with its place in there.
    offered_rate_hz: Option<(u32, u32)>,
}

/// Which list of a node a rate comes from.
#[derive(Debug, Clone, Copy)]
pub(crate) enum RateKind {
    Current,
    Offered,
}

#[derive(Debug)]
struct Port {
    node: u32,
    /// Counts the channels of the node in this direction.
    number: u32,
    direction: Direction,
}

/// A port, and the node it sits on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WireEnd {
    pub(crate) node: u32,
    pub(crate) port: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Wire {
    pub(crate) from: WireEnd,
    pub(crate) to: WireEnd,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Microphone {
    node: u32,
    pub(crate) id: MicrophoneId,
    /// The name people see.
    pub(crate) name: String,
}

/// What goes into our source, or why it's silent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Feed {
    Microphone(Microphone),
    Unplugged(MicrophoneId),
    /// The chosen one records our own source.
    Looped(MicrophoneId),
    Missing,
}

impl Feed {
    pub(crate) fn microphone(&self) -> Option<&Microphone> {
        match self {
            Self::Microphone(microphone) => Some(microphone),
            Self::Unplugged(_) | Self::Looped(_) | Self::Missing => None,
        }
    }
}

/// What PipeWire told us about its nodes, their ports and the links between them.
#[derive(Debug, Default)]
pub(crate) struct Graph {
    nodes: BTreeMap<u32, Node>,
    ports: BTreeMap<u32, Port>,
    wires: BTreeMap<u32, Wire>,
    default_microphone: Option<String>,
}

impl Graph {
    pub(crate) fn add_node<'a>(&mut self, id: u32, property: impl Fn(&str) -> Option<&'a str>) {
        let text = |key| property(key).map(str::to_owned);
        let node = Node {
            name: text("node.name").unwrap_or_default(),
            description: text("node.description"),
            class: text("media.class").unwrap_or_default(),
            session_priority: number(property("priority.session")).unwrap_or_default(),
            client: number(property("client.id")),
            link_group: None,
            current_rate_hz: None,
            offered_rate_hz: None,
        };

        self.nodes.insert(id, node);
    }

    pub(crate) fn add_port<'a>(&mut self, id: u32, property: impl Fn(&str) -> Option<&'a str>) {
        let direction = match property("port.direction") {
            Some("in") => Direction::Input,
            Some("out") => Direction::Output,
            _ => return,
        };
        let (Some(node), Some(number)) = (number(property("node.id")), number(property("port.id")))
        else {
            return;
        };

        self.ports.insert(id, Port { node, number, direction });
    }

    pub(crate) fn add_link<'a>(&mut self, id: u32, property: impl Fn(&str) -> Option<&'a str>) {
        let end = |node, port| {
            Some(WireEnd {
                node: number(property(node))?,
                port: number(property(port))?,
            })
        };
        if let (Some(from), Some(to)) = (
            end("link.output.node", "link.output.port"),
            end("link.input.node", "link.input.port"),
        ) {
            self.wires.insert(id, Wire { from, to });
        }
    }

    pub(crate) fn remove(&mut self, id: u32) {
        self.nodes.remove(&id);
        self.ports.remove(&id);
        self.wires.remove(&id);
    }

    /// Takes one entry of the 'default' metadata, `None` clears what it names.
    pub(crate) fn set_default(&mut self, key: Option<&str>, value: Option<&str>) {
        if !matches!(key, None | Some("default.audio.source")) {
            return;
        }

        let name = value.and_then(name_in_json);
        // Once people make us their default, we go on with the microphone from before.
        if name != Some(SOURCE_NODE) {
            self.default_microphone = name.map(str::to_owned);
        }
    }

    pub(crate) fn set_link_group(&mut self, node: u32, link_group: Option<&str>) {
        if let Some(node) = self.nodes.get_mut(&node) {
            node.link_group = link_group.map(str::to_owned);
        }
    }

    /// PipeWire sends the whole list again after a change, and `index` may start anywhere.
    pub(crate) fn set_rate(&mut self, node: u32, kind: RateKind, index: u32, rate_hz: Option<u32>) {
        let Some(node) = self.nodes.get_mut(&node) else {
            return;
        };

        match kind {
            RateKind::Current => node.current_rate_hz = rate_hz,
            RateKind::Offered => {
                let is_later = node.offered_rate_hz.is_some_and(|(first, _)| index > first);
                if !is_later {
                    node.offered_rate_hz = rate_hz.map(|rate_hz| (index, rate_hz));
                }
            }
        }
    }

    /// PipeWire tells the current one only while the device runs.
    pub(crate) fn rate_hz(&self, microphone: &Microphone) -> Option<u32> {
        let node = self.nodes.get(&microphone.node)?;
        node.current_rate_hz
            .or(node.offered_rate_hz.map(|(_, rate_hz)| rate_hz))
    }

    pub(crate) fn has_wire(&self, wire: Wire) -> bool {
        self.wires.values().any(|known| *known == wire)
    }

    /// The chosen one and no other, else the default of the system, else the best real one.
    pub(crate) fn feed(&self, chosen: Option<&MicrophoneId>) -> Feed {
        let sources = || {
            self.nodes.iter().filter(|(_, node)| {
                node.class.starts_with(SOURCE_CLASS) && node.name != SOURCE_NODE
            })
        };
        let named = |name: &str| sources().find(|(_, node)| node.name == name);
        let looped = self.fed_by_us();
        let is_free = |id: &u32| !looped.contains(id);

        let found = if let Some(chosen) = chosen.filter(|chosen| chosen.0 != SOURCE_NODE) {
            // Nobody wants another microphone to go live when the chosen one is unplugged.
            let Some(found) = named(&chosen.0) else {
                return Feed::Unplugged(chosen.clone());
            };
            if !is_free(found.0) {
                return Feed::Looped(chosen.clone());
            }
            Some(found)
        } else {
            self.default_microphone
                .as_deref()
                .and_then(named)
                .filter(|(id, _)| is_free(id))
                .or_else(|| {
                    sources()
                        .filter(|(id, node)| node.class == SOURCE_CLASS && is_free(id))
                        .max_by_key(|(id, node)| (node.session_priority, Reverse(**id)))
                })
        };

        found.map_or(Feed::Missing, |(id, node)| {
            Feed::Microphone(Microphone {
                node: *id,
                id: MicrophoneId(node.name.clone()),
                name: node.description.as_ref().unwrap_or(&node.name).clone(),
            })
        })
    }

    /// Microphone to filter and filter to source, as far as the ports are there.
    pub(crate) fn wanted_wires(&self, microphone: Option<&Microphone>) -> [Option<Wire>; 2] {
        let ours = |name| {
            let node = self.nodes.iter().find(|(_, node)| node.name == name);
            node.map(|(id, _)| *id)
        };
        let filter = ours(FILTER_NODE);
        let wire = |from: Option<u32>, to: Option<u32>| {
            Some(Wire {
                from: self.first_port(from?, Direction::Output)?,
                to: self.first_port(to?, Direction::Input)?,
            })
        };

        [
            wire(microphone.map(|microphone| microphone.node), filter),
            wire(filter, ours(SOURCE_NODE)),
        ]
    }

    /// Every node that the sound of our source reaches, our source with them.
    fn fed_by_us(&self) -> BTreeSet<u32> {
        let ours = self
            .nodes
            .iter()
            .filter(|(_, node)| node.name == SOURCE_NODE);
        let mut to_visit: Vec<u32> = ours.map(|(id, _)| *id).collect();
        let mut reached = BTreeSet::new();
        while let Some(visited) = to_visit.pop() {
            if !reached.insert(visited) {
                continue;
            }

            let wires = self.wires.values().filter(|wire| wire.from.node == visited);
            to_visit.extend(wires.map(|wire| wire.to.node));
            if let Some(node) = self.nodes.get(&visited) {
                let others = self
                    .nodes
                    .iter()
                    .filter(|(_, other)| node.is_grouped(other));
                to_visit.extend(others.map(|(id, _)| *id));
            }
        }

        reached
    }

    /// Channel 0 of the node.
    fn first_port(&self, node: u32, direction: Direction) -> Option<WireEnd> {
        self.ports
            .iter()
            .filter(|(_, port)| port.node == node && port.direction == direction)
            .min_by_key(|(_, port)| port.number)
            .map(|(id, _)| WireEnd { node, port: *id })
    }
}

impl Node {
    fn is_grouped(&self, other: &Self) -> bool {
        self.link_group.is_some()
            && self.link_group == other.link_group
            && self.client == other.client
    }
}

fn number<T: std::str::FromStr>(text: Option<&str>) -> Option<T> {
    text?.parse().ok()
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

    type Properties<'a> = &'a [(&'a str, &'a str)];

    fn from<'a>(properties: Properties<'a>) -> impl Fn(&str) -> Option<&'a str> {
        move |key| {
            let (_, value) = properties.iter().find(|(known, _)| *known == key)?;
            Some(*value)
        }
    }

    fn add_node(graph: &mut Graph, id: u32, name: &str, class: &str, priority: &str) {
        let properties = [
            ("node.name", name),
            ("media.class", class),
            ("priority.session", priority),
        ];
        graph.add_node(id, from(&properties));
    }

    fn add_port(graph: &mut Graph, id: u32, node: u32, number: u32, direction: &str) {
        let (node, number) = (node.to_string(), number.to_string());
        let properties = [
            ("node.id", node.as_str()),
            ("port.id", &number),
            ("port.direction", direction),
        ];
        graph.add_port(id, from(&properties));
    }

    fn set_default(graph: &mut Graph, name: &str) {
        let value = format!("{{ \"name\": \"{name}\" }}");
        graph.set_default(Some("default.audio.source"), Some(&value));
    }

    /// Two real microphones, a virtual one, our two nodes and a speaker.
    fn desk() -> Graph {
        let mut graph = Graph::default();
        add_node(&mut graph, 30, "alsa_output.speaker", "Audio/Sink", "1000");
        add_node(&mut graph, 31, "alsa_input.webcam", "Audio/Source", "1900");
        add_node(&mut graph, 32, "alsa_input.fifine", "Audio/Source", "2009");
        add_node(&mut graph, 33, "effects", "Audio/Source/Virtual", "9999");
        add_node(&mut graph, 34, SOURCE_NODE, "Audio/Source/Virtual", "9999");
        add_node(&mut graph, 35, FILTER_NODE, "", "");

        graph
    }

    fn feed(graph: &Graph, chosen: Option<&str>) -> Feed {
        let chosen = chosen.map(|name| MicrophoneId(name.to_owned()));
        graph.feed(chosen.as_ref())
    }

    fn unplugged(name: &str) -> Feed {
        Feed::Unplugged(MicrophoneId(name.to_owned()))
    }

    #[track_caller]
    fn assert_microphone(graph: &Graph, chosen: Option<&str>, expected: Option<&str>) {
        let feed = feed(graph, chosen);
        let found = feed.microphone().map(|found| found.id.0.as_str());
        assert_eq!(found, expected);
    }

    #[test]
    fn the_chosen_microphone_wins_over_the_default() {
        let mut graph = desk();
        set_default(&mut graph, "alsa_input.fifine");

        assert_microphone(&graph, Some("alsa_input.webcam"), Some("alsa_input.webcam"));
        assert_microphone(&graph, Some("effects"), Some("effects"));
    }

    #[test]
    fn no_other_microphone_stands_in_for_a_chosen_one_that_is_gone() {
        let mut graph = desk();
        set_default(&mut graph, "alsa_input.webcam");
        assert_microphone(&graph, None, Some("alsa_input.webcam"));

        graph.remove(32);
        let gone = feed(&graph, Some("alsa_input.fifine"));
        assert_eq!(gone, unplugged("alsa_input.fifine"));
        add_node(&mut graph, 77, "alsa_input.fifine", "Audio/Source", "");
        assert_microphone(&graph, Some("alsa_input.fifine"), Some("alsa_input.fifine"));
    }

    #[test]
    fn our_own_source_is_never_the_microphone() {
        let mut graph = desk();
        set_default(&mut graph, SOURCE_NODE);
        for chosen in [None, Some(SOURCE_NODE)] {
            assert_microphone(&graph, chosen, Some("alsa_input.fifine"));
        }

        graph.remove(31);
        graph.remove(32);
        assert_eq!(feed(&graph, None), Feed::Missing);
    }

    #[test]
    fn making_our_source_the_default_keeps_the_microphone() {
        let mut graph = desk();
        set_default(&mut graph, "effects");
        set_default(&mut graph, SOURCE_NODE);
        assert_microphone(&graph, None, Some("effects"));

        graph.remove(33);
        assert_microphone(&graph, None, Some("alsa_input.fifine"));
    }

    #[test]
    fn a_source_that_records_ours_is_left_out_until_it_records_something_else() {
        let mut graph = desk();
        set_default(&mut graph, "effects");
        add_node(&mut graph, 36, "effects.in", "Stream/Input/Audio", "");
        for id in [33, 36] {
            graph.set_link_group(id, Some("loopback-1"));
        }
        let link = |graph: &mut Graph, from: &str, to: &str| {
            let properties = [
                ("link.output.node", from),
                ("link.output.port", "1"),
                ("link.input.node", to),
                ("link.input.port", "2"),
            ];
            graph.add_link(50, self::from(&properties));
        };
        link(&mut graph, "32", "36");
        assert_microphone(&graph, None, Some("effects"));

        // People make us their default, and the effects follow it.
        set_default(&mut graph, SOURCE_NODE);
        link(&mut graph, "34", "36");
        assert_microphone(&graph, None, Some("alsa_input.fifine"));
        let looped = Feed::Looped(MicrophoneId("effects".to_owned()));
        assert_eq!(feed(&graph, Some("effects")), looped);

        // Two nodes without a group have nothing to do with each other.
        graph.set_link_group(33, None);
        graph.set_link_group(36, None);
        assert_microphone(&graph, None, Some("effects"));
        for (id, client) in [(37, "70"), (38, "71")] {
            graph.add_node(id, from(&[("node.name", "loop"), ("client.id", client)]));
            graph.set_link_group(id, Some("loopback-1"));
        }
        link(&mut graph, "34", "37");
        assert_eq!(graph.fed_by_us(), BTreeSet::from([34, 37]));
        link(&mut graph, "34", "33");
        assert_microphone(&graph, None, Some("alsa_input.fifine"));
        graph.remove(50);
        assert_microphone(&graph, None, Some("effects"));
    }

    #[test]
    fn a_speaker_is_no_microphone() {
        let mut graph = desk();
        set_default(&mut graph, "alsa_output.speaker");

        assert_microphone(&graph, None, Some("alsa_input.fifine"));
        let chosen = feed(&graph, Some("alsa_output.speaker"));
        assert_eq!(chosen, unplugged("alsa_output.speaker"));
    }

    #[test]
    fn a_default_that_is_cleared_no_longer_counts() {
        for key in [None, Some("default.audio.source")] {
            let mut graph = desk();
            set_default(&mut graph, "alsa_input.webcam");
            graph.set_default(Some("default.audio.sink"), None);
            assert_microphone(&graph, None, Some("alsa_input.webcam"));

            graph.set_default(key, None);
            assert_microphone(&graph, None, Some("alsa_input.fifine"));
        }
    }

    #[test]
    fn the_name_is_found_however_the_session_manager_writes_the_json() {
        for json in [
            r#"{"name":"mic"}"#,
            r#"{ "name": "mic" }"#,
            r#"{ "other": "x", "name" : "mic" }"#,
        ] {
            assert_eq!(name_in_json(json), Some("mic"), "{json}");
        }
        for json in ["", "{}", "null", r#"{"name":"#, r#"{"name"}"#] {
            assert_eq!(name_in_json(json), None, "{json}");
        }
    }

    #[test]
    fn people_see_the_description_and_the_node_name_only_without_one() {
        let mut graph = Graph::default();
        let mut properties = vec![("node.name", "mic"), ("media.class", "Audio/Source")];
        graph.add_node(1, from(&properties));
        let name = |graph: &Graph| graph.feed(None).microphone().unwrap().name.clone();
        assert_eq!(name(&graph), "mic");

        properties.push(("node.description", "FIFINE K669"));
        graph.add_node(1, from(&properties));
        assert_eq!(name(&graph), "FIFINE K669");
    }

    #[test]
    fn the_rate_in_use_counts_before_the_first_one_on_offer() {
        let mut graph = desk();
        let feed = graph.feed(None);
        let rate_hz = |graph: &Graph| graph.rate_hz(feed.microphone().unwrap());

        assert_eq!(rate_hz(&graph), None);

        graph.set_rate(32, RateKind::Offered, 1, Some(48_000));
        graph.set_rate(32, RateKind::Offered, 2, Some(96_000));
        graph.set_rate(31, RateKind::Current, 0, Some(8_000));
        assert_eq!(rate_hz(&graph), Some(48_000));
        graph.set_rate(32, RateKind::Current, 0, Some(44_100));
        assert_eq!(rate_hz(&graph), Some(44_100));
        graph.set_rate(32, RateKind::Current, 0, None);
        assert_eq!(rate_hz(&graph), Some(48_000));
    }

    #[test]
    fn channel_0_of_the_microphone_goes_through_the_filter_into_the_source() {
        let mut graph = desk();
        let feed = graph.feed(None);
        let microphone = feed.microphone();
        assert_eq!(graph.wanted_wires(microphone), [None, None]);

        // The ports come in any order, and the numbers count per direction.
        add_port(&mut graph, 41, 32, 1, "out");
        add_port(&mut graph, 42, 32, 0, "out");
        add_port(&mut graph, 43, 35, 0, "in");
        add_port(&mut graph, 44, 35, 0, "out");
        add_port(&mut graph, 45, 34, 0, "out");
        add_port(&mut graph, 46, 34, 0, "in");
        let to_filter = Wire {
            from: WireEnd { node: 32, port: 42 },
            to: WireEnd { node: 35, port: 43 },
        };
        let to_source = Wire {
            from: WireEnd { node: 35, port: 44 },
            to: WireEnd { node: 34, port: 46 },
        };
        assert_eq!(
            graph.wanted_wires(microphone),
            [Some(to_filter), Some(to_source)]
        );
        assert_eq!(graph.wanted_wires(None), [None, Some(to_source)]);

        graph.remove(42);
        graph.remove(46);
        let from_channel_1 = Wire { from: WireEnd { node: 32, port: 41 }, ..to_filter };
        assert_eq!(graph.wanted_wires(microphone), [Some(from_channel_1), None]);
    }

    #[test]
    fn a_link_is_known_until_it_is_removed() {
        let mut graph = Graph::default();
        let wire = Wire {
            from: WireEnd { node: 1, port: 2 },
            to: WireEnd { node: 3, port: 4 },
        };
        let properties = [
            ("link.output.node", "1"),
            ("link.output.port", "2"),
            ("link.input.node", "3"),
            ("link.input.port", "4"),
        ];
        assert!(!graph.has_wire(wire));

        graph.add_link(9, from(&properties));
        assert!(graph.has_wire(wire));
        assert!(!graph.has_wire(Wire { from: wire.to, to: wire.from }));

        graph.remove(9);
        assert!(!graph.has_wire(wire));
    }

    #[test]
    fn a_port_without_a_node_or_a_direction_is_left_out() {
        let mut graph = desk();
        let feed = graph.feed(None);
        for properties in [
            &[("port.id", "0"), ("port.direction", "out")][..],
            &[("port.id", "0"), ("node.id", "32")],
            &[
                ("port.id", "x"),
                ("node.id", "32"),
                ("port.direction", "out"),
            ],
            &[
                ("port.id", "0"),
                ("node.id", "32"),
                ("port.direction", "notify"),
            ],
        ] {
            graph.add_port(50, from(properties));
        }

        add_port(&mut graph, 51, 35, 0, "in");
        assert_eq!(graph.wanted_wires(feed.microphone()), [None, None]);
    }
}
