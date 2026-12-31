use std::env;
use std::f64::consts::TAU;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use hound::{SampleFormat, WavReader, WavSpec, WavWriter};

pub const MICROPHONE: &str = "test-mic";
pub const SPEAKER: &str = "test-speaker";
pub const TONE_PEAK: f32 = 0.5;
const TONE_HZ: f64 = 1_000.0;
const TONE_SECONDS: usize = 120;
const PATIENCE: Duration = Duration::from_secs(20);

#[track_caller]
pub fn wait_until(what: &str, mut is_true: impl FnMut() -> bool) {
    let start = Instant::now();
    while !is_true() {
        assert!(start.elapsed() < PATIENCE, "waited too long for {what}");
        sleep(Duration::from_millis(20));
    }
}

/// How much of `samples` is our tone, whatever its phase. Silence isn't.
pub fn share_of_tone(samples: &[f32]) -> f64 {
    let factor = 2.0 * (TAU * TONE_HZ / 48_000.0).cos() as f32;
    let is_tone = |three: &&[f32]| {
        let is_smooth = (three[0] + three[2] - factor * three[1]).abs() < 1.0e-4;
        is_smooth && three.iter().any(|sample| sample.abs() > 0.01)
    };

    let threes = samples.windows(3);
    threes.len().min(1) as f64 * threes.clone().filter(is_tone).count() as f64 / threes.len() as f64
}

pub fn read_wav(path: &Path) -> (WavSpec, Vec<f32>) {
    let mut reader = WavReader::open(path).unwrap();
    let samples = reader.samples().map(Result::unwrap).collect();

    (reader.spec(), samples)
}

/// The PipeWire that `private-session.sh` made room for, and all a test starts in it.
pub struct Desk {
    folder: PathBuf,
    servers: Vec<Child>,
    programs: Vec<Child>,
}

impl Desk {
    pub fn start() -> Self {
        let folder = PathBuf::from(env::var_os("XDG_RUNTIME_DIR").unwrap());
        let is_private = folder.to_string_lossy().contains("mic-settings-devices-");
        assert!(is_private, "run this with private-session.sh");
        write_tone(&folder.join("tone.wav"));

        let mut desk = Self { folder, servers: Vec::new(), programs: Vec::new() };
        desk.start_pipewire();
        desk
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.folder.join(name)
    }

    fn spawn(&self, program: &str, arguments: &[&str]) -> Child {
        let log = File::options()
            .create(true)
            .append(true)
            .open(self.path("programs.log"))
            .unwrap();

        Command::new(program)
            .args(arguments)
            .stdin(Stdio::null())
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap()
    }

    fn output(&self, program: &str, arguments: &[&str]) -> String {
        let output = Command::new(program).args(arguments).output().unwrap();
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    pub fn start_pipewire(&mut self) {
        let pipewire = self.spawn("pipewire", &[]);
        self.servers.push(pipewire);
        wait_until("PipeWire", || {
            self.output("pw-cli", &["ls", "Node"])
                .contains("Dummy-Driver")
        });

        let session_manager = self.spawn("wireplumber", &[]);
        self.servers.push(session_manager);
        wait_until("WirePlumber", || {
            self.output("pw-cli", &["ls", "Metadata"])
                .contains("\"default\"")
        });
    }

    /// The hard way, so nobody can say goodbye.
    pub fn kill_pipewire(&mut self) {
        for mut server in self.servers.drain(..) {
            server.kill().unwrap();
            server.wait().unwrap();
        }
    }

    pub fn freeze_pipewire(&self) {
        self.signal(&self.servers[0], "STOP");
    }

    pub fn thaw_pipewire(&self) {
        self.signal(&self.servers[0], "CONT");
    }

    fn signal(&self, child: &Child, signal: &str) {
        self.output("kill", &["-s", signal, &child.id().to_string()]);
    }

    pub fn node_id(&self, name: &str) -> Option<String> {
        let nodes = self.output("pw-cli", &["ls", "Node"]);
        let mut id = None;
        for line in nodes.lines().map(str::trim) {
            if let Some(rest) = line.strip_prefix("id ") {
                id = rest.split(',').next();
            } else if line == format!("node.name = \"{name}\"") {
                return id.map(str::to_owned);
            }
        }

        None
    }

    fn add_node(&self, name: &str, properties: &str) {
        let properties = format!(
            "{{ factory.name=support.null-audio-sink node.name={name} object.linger=true \
             {properties} }}"
        );
        self.output("pw-cli", &["create-node", "adapter", &properties]);
        wait_until(name, || self.node_id(name).is_some());
    }

    /// `extra` holds more properties, such as a rate the node can't leave.
    pub fn add_microphone(&self, name: &str, extra: &str) {
        self.add_node(
            name,
            &format!(
                "node.description=\"The {name}\" media.class=Audio/Source/Virtual \
                 audio.position=[MONO] priority.driver=2000 {extra}"
            ),
        );
    }

    pub fn add_speaker(&self, name: &str) {
        self.add_node(name, "media.class=Audio/Sink audio.position=[FL FR]");
    }

    pub fn remove_node(&self, name: &str) {
        let id = self.node_id(name).unwrap();
        self.output("pw-cli", &["destroy", &id]);
        wait_until("its end", || self.node_id(name).is_none());
    }

    pub fn default_is(&self, kind: &str, name: &str) -> bool {
        self.output("pw-metadata", &["0"]).lines().any(|line| {
            line.contains(&format!("'default.audio.{kind}'"))
                && line.contains(&format!("\"{name}\""))
        })
    }

    /// The key that a session manager sets, so ours has to follow the real one.
    pub fn set_default_source(&self, name: &str) {
        let value = format!("{{ \"name\": \"{name}\" }}");
        let key = "default.configured.audio.source";
        self.output("pw-metadata", &["0", key, &value, "Spa:String:JSON"]);
        // PipeWire drops a change for everyone else while a program like 'pw-metadata' connects.
        sleep(Duration::from_secs(1));
        wait_until("the new default", || self.default_is("source", name));
    }

    /// Runs the whole graph at this rate, and 0 lets PipeWire choose again.
    pub fn force_rate(&self, rate_hz: u32) {
        let settings = ["-n", "settings", "0", "clock.force-rate"];
        self.output(
            "pw-metadata",
            &[&settings[..], &[&rate_hz.to_string()]].concat(),
        );
    }

    fn link(&self, from: &str, to: &str) {
        wait_until(&format!("a link from {from} to {to}"), || {
            let linked = Command::new("pw-link").args([from, to]).output().unwrap();
            linked.status.success()
        });
    }

    pub fn play_tone_into(&mut self, microphone: &str) {
        let tone = self.path("tone.wav");
        let tone = tone.to_str().unwrap();
        let player = self.spawn("pw-cat", &["-p", "--target", "0", tone]);
        self.programs.push(player);
        self.link("pw-cat:output_FL", &format!("{microphone}:input_MONO"));
    }

    /// Records what the speaker plays, left and right, until the returned program ends.
    pub fn listen_to(&self, speaker: &str) -> Listener {
        let path = self.path("heard.wav");
        let arguments = ["-r", "--target", "0", "--channels", "2", "--format", "f32"];
        let program = self.spawn(
            "pw-cat",
            &[&arguments[..], &[path.to_str().unwrap()]].concat(),
        );
        for side in ["FL", "FR"] {
            let from = format!("{speaker}:monitor_{side}");
            self.link(&from, &format!("pw-cat:input_{side}"));
        }

        Listener { program, path }
    }

    pub fn start_daemon(&mut self) {
        let daemon = self.spawn(&mic_settings(), &["daemon"]);
        self.programs.push(daemon);
        wait_until("our source", || {
            self.node_id("mic-settings.clean").is_some()
        });
    }

    pub fn run_mic_settings(&self, arguments: &[&str]) -> Output {
        Command::new(mic_settings())
            .args(arguments)
            .output()
            .unwrap()
    }
}

impl Drop for Desk {
    fn drop(&mut self) {
        if std::thread::panicking() {
            println!("{}", self.output("pw-link", &["-iol"]));
            println!("{}", self.output("pw-metadata", &["0"]));
            println!(
                "{}",
                fs::read_to_string(self.path("programs.log")).unwrap_or_default()
            );
        }
        for mut program in self.programs.drain(..) {
            let _ = program.kill();
            let _ = program.wait();
        }
        self.kill_pipewire();
    }
}

pub struct Listener {
    program: Child,
    path: PathBuf,
}

impl Listener {
    /// The left and the right side of all it heard.
    pub fn stop(mut self) -> [Vec<f32>; 2] {
        let id = self.program.id().to_string();
        Command::new("kill")
            .args(["-s", "INT", &id])
            .status()
            .unwrap();
        self.program.wait().unwrap();

        let (_, samples) = read_wav(&self.path);
        let side = |side: usize| samples.iter().skip(side).step_by(2).copied().collect();
        [side(0), side(1)]
    }
}

fn mic_settings() -> String {
    env::var("MIC_SETTINGS_BIN").expect("private-session.sh sets MIC_SETTINGS_BIN")
}

fn write_tone(path: &Path) {
    let spec = WavSpec {
        channels: 1,
        sample_rate: 48_000,
        bits_per_sample: 32,
        sample_format: SampleFormat::Float,
    };
    let mut writer = WavWriter::create(path, spec).unwrap();
    for sample in 0..TONE_SECONDS * 48_000 {
        let turns = TONE_HZ * sample as f64 / 48_000.0;
        let value = f64::from(TONE_PEAK) * (TAU * turns).sin();
        writer.write_sample(value as f32).unwrap();
    }
    writer.finalize().unwrap();
}
