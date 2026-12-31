use std::collections::HashMap;
use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use hound::{SampleFormat, WavSpec, WavWriter};

use super::CLEAN;

const PATIENCE: Duration = Duration::from_secs(20);

#[track_caller]
pub fn wait_until(what: &str, mut is_true: impl FnMut() -> bool) {
    let start = Instant::now();
    while !is_true() {
        assert!(start.elapsed() < PATIENCE, "waited too long for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

pub struct Object {
    pub id: u32,
    properties: HashMap<String, String>,
}

impl Object {
    pub fn property(&self, key: &str) -> Option<&str> {
        self.properties.get(key).map(String::as_str)
    }
}

/// A PipeWire of our own with its session manager, and everything a test starts in it.
pub struct Desk {
    folder: PathBuf,
    servers: Vec<Child>,
    player: Option<Child>,
    loopbacks: Vec<Child>,
    daemon: Option<Child>,
}

impl Desk {
    pub fn start() -> Self {
        // In memory, like a real runtime folder.
        let folder =
            Path::new("/dev/shm").join(format!("mic-settings-desk-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        // WirePlumber 0.4.17 ends without systemd's logind, and only its bluetooth part asks for it.
        let bluetooth = folder.join("config/wireplumber/bluetooth.lua.d");
        for path in [
            folder.join("run"),
            folder.join("config/mic-settings"),
            bluetooth.clone(),
        ] {
            fs::create_dir_all(path).unwrap();
        }
        fs::set_permissions(folder.join("run"), fs::Permissions::from_mode(0o700)).unwrap();
        let off =
            "bluez_monitor.enabled = false\nbluez_monitor.properties[\"with-logind\"] = false\n";
        fs::write(bluetooth.join("51-off.lua"), off).unwrap();
        write_noise(&folder.join("noise.wav"));

        let mut desk = Self {
            folder,
            servers: Vec::new(),
            player: None,
            loopbacks: Vec::new(),
            daemon: None,
        };
        desk.start_pipewire();
        desk
    }

    fn command(&self, program: impl AsRef<std::ffi::OsStr>) -> Command {
        let mut command = Command::new(program);
        command
            .env("XDG_RUNTIME_DIR", self.folder.join("run"))
            .env("XDG_CONFIG_HOME", self.folder.join("config"))
            .env("XDG_STATE_HOME", self.folder.join("state"))
            .env_remove("PIPEWIRE_REMOTE")
            .stdin(Stdio::null());

        command
    }

    fn log(&self, name: &str) -> File {
        File::options()
            .create(true)
            .append(true)
            .open(self.folder.join(name))
            .unwrap()
    }

    fn output(&self, program: &str, arguments: &[&str]) -> String {
        let output = self.command(program).args(arguments).output().unwrap();
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    pub fn socket(&self) -> PathBuf {
        self.folder.join("run/pipewire-0")
    }

    pub fn state_file(&self) -> PathBuf {
        self.folder.join("run/mic-settings/state.bin")
    }

    pub fn settings_file(&self) -> PathBuf {
        self.folder.join("config/mic-settings/settings.toml")
    }

    pub fn start_pipewire(&mut self) {
        for (name, is_up) in [
            (
                "pipewire",
                (|desk| desk.node("Dummy-Driver").is_some()) as fn(&Self) -> bool,
            ),
            ("wireplumber", |desk| {
                desk.objects("Metadata")
                    .iter()
                    .any(|metadata| metadata.property("metadata.name") == Some("default"))
            }),
        ] {
            let log = self.log("servers.log");
            let server = self
                .command(name)
                .stdout(log.try_clone().unwrap())
                .stderr(log)
                .spawn()
                .unwrap();
            self.servers.push(server);
            wait_until(name, || is_up(self));
        }
    }

    /// The hard way, so nobody can say goodbye.
    pub fn stop_pipewire(&mut self) {
        for mut server in self.servers.drain(..) {
            server.kill().unwrap();
            server.wait().unwrap();
        }
    }

    pub fn objects(&self, kind: &str) -> Vec<Object> {
        let mut objects = Vec::new();
        for line in self.output("pw-cli", &["ls", kind]).lines() {
            let line = line.trim();
            if let Some(rest) = line.strip_prefix("id ") {
                let id = rest.split(',').next().unwrap().parse().unwrap();
                objects.push(Object { id, properties: HashMap::new() });
            } else if let (Some(object), Some((key, value))) =
                (objects.last_mut(), line.split_once(" = "))
            {
                let value = value.trim_matches('"').to_owned();
                object.properties.insert(key.to_owned(), value);
            }
        }

        objects
    }

    pub fn node(&self, name: &str) -> Option<Object> {
        let mut nodes = self.objects("Node").into_iter();
        nodes.find(|node| node.property("node.name") == Some(name))
    }

    /// The port parameters have no room in `pw-cli ls`, and older versions leave the delay out.
    pub fn reports_delay(&self) -> bool {
        self.output("pw-dump", &[]).contains("\"minRate\": 480")
    }

    pub fn link_ids(&self) -> Vec<u32> {
        self.objects("Link").iter().map(|link| link.id).collect()
    }

    /// The node whose sound goes into our filter.
    pub fn fed_by(&self) -> Option<String> {
        let filter = self.node(&format!("{CLEAN}.filter"))?.id.to_string();
        let links = self.objects("Link");
        let link = links
            .iter()
            .find(|link| link.property("link.input.node") == Some(&filter))?;
        let from = link.property("link.output.node")?;
        let nodes = self.objects("Node");
        let node = nodes.iter().find(|node| node.id.to_string() == from)?;

        node.property("node.name").map(str::to_owned)
    }

    #[track_caller]
    pub fn wait_until_fed_by(&self, microphone: &str) {
        wait_until(microphone, || self.fed_by().as_deref() == Some(microphone));
    }

    pub fn add_microphone(&self, name: &str) {
        self.add_microphone_with(name, "priority.driver=2000");
    }

    pub fn add_microphone_with(&self, name: &str, more: &str) {
        let properties = format!(
            "{{ factory.name=support.null-audio-sink node.name={name} node.description={name} \
             media.class=Audio/Source/Virtual object.linger=true audio.position=[MONO] {more} }}"
        );
        self.output("pw-cli", &["create-node", "adapter", &properties]);
        wait_until(name, || self.node(name).is_some());
    }

    /// A source of the real class. With `follows_default` it's like an app for effects.
    pub fn start_loopback(&mut self, name: &str, priority: u32, follows_default: bool) {
        let loopback = self
            .command("pw-loopback")
            .arg(format!(
                "--capture-props={{ node.name={name}.in node.autoconnect={follows_default} }}"
            ))
            .arg(format!(
                "--playback-props={{ node.name={name} media.class=Audio/Source \
                 priority.session={priority} audio.position=[MONO] }}"
            ))
            .stdout(Stdio::null())
            .stderr(self.log("servers.log"))
            .spawn()
            .unwrap();
        self.loopbacks.push(loopback);
        wait_until(name, || self.node(name).is_some());
    }

    pub fn remove_node(&self, name: &str) {
        let id = self.node(name).unwrap().id.to_string();
        self.output("pw-cli", &["destroy", &id]);
        wait_until("its end", || self.node(name).is_none());
    }

    pub fn play_into(&mut self, microphone: &str) {
        self.stop_playing();
        let player = self
            .command("pw-cat")
            .args(["-p", "--target", "0", "--latency", "1024"])
            .arg(self.folder.join("noise.wav"))
            .stdout(Stdio::null())
            .stderr(self.log("servers.log"))
            .spawn()
            .unwrap();
        self.player = Some(player);
        self.link("pw-cat:output_FL", &format!("{microphone}:input_MONO"));
    }

    pub fn stop_playing(&mut self) {
        if let Some(mut player) = self.player.take() {
            player.kill().unwrap();
            player.wait().unwrap();
        }
    }

    pub fn link(&self, from: &str, to: &str) {
        wait_until(&format!("a link from {from} to {to}"), || {
            let linked = self.command("pw-link").args([from, to]).output().unwrap();
            linked.status.success()
        });
    }

    pub fn set(&self, key: &str, value: &str) {
        self.output("pw-metadata", &["-n", "settings", "0", key, value]);
    }

    /// The key that a session manager sets, so ours has to follow the real one.
    pub fn set_default(&self, name: &str) {
        let value = format!("{{ \"name\": \"{name}\" }}");
        let key = "default.configured.audio.source";
        self.output("pw-metadata", &["0", key, &value, "Spa:String:JSON"]);
        // PipeWire drops a change for everyone else while a program like 'pw-metadata' connects.
        std::thread::sleep(Duration::from_secs(1));
        wait_until("the new default", || {
            let defaults = self.output("pw-metadata", &["0"]);
            defaults
                .lines()
                .any(|line| line.contains("'default.audio.source'") && line.contains(name))
        });
    }

    pub fn write_settings(&self, microphone: &str) {
        let settings = mic_settings_state::Settings {
            microphone_id: Some(mic_settings_state::MicrophoneId(microphone.to_owned())),
            ..Default::default()
        };
        settings.save(&self.settings_file()).unwrap();
    }

    fn program_command(&self, subcommand: &str) -> Command {
        let program =
            std::env::var_os("MIC_SETTINGS_BIN").expect("MIC_SETTINGS_BIN is the program");
        let mut command = self.command(program);
        command.arg(subcommand);

        command
    }

    pub fn daemon_command(&self) -> Command {
        self.program_command("daemon")
    }

    pub fn start_daemon(&mut self) {
        let _ = fs::remove_file(self.folder.join("daemon.log"));
        let log = self.log("daemon.log");
        let daemon = self
            .daemon_command()
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap();
        self.daemon = Some(daemon);
        wait_until("the daemon's line", || !self.daemon_output().is_empty());
        wait_until("our source", || self.node(CLEAN).is_some());
    }

    pub fn daemon_output(&self) -> String {
        fs::read_to_string(self.folder.join("daemon.log")).unwrap_or_default()
    }

    pub fn end_daemon(&mut self, signal: &str) -> ExitStatus {
        let mut daemon = self.daemon.take().unwrap();
        self.output("kill", &["-s", signal, &daemon.id().to_string()]);

        daemon.wait().unwrap()
    }

    /// What `daemon --status` says, and whether it calls that a success.
    pub fn status(&self) -> (bool, String) {
        Self::answer(self.daemon_command().arg("--status"))
    }

    /// The same question, asked with the short `status`.
    pub fn short_status(&self) -> (bool, String) {
        Self::answer(&mut self.program_command("status"))
    }

    fn answer(command: &mut Command) -> (bool, String) {
        let output = command.output().unwrap();
        let said = [output.stdout, output.stderr].concat();

        (
            output.status.success(),
            String::from_utf8(said).unwrap().trim().to_owned(),
        )
    }

    /// Does one of the daemon's threads run as SCHED_FIFO?
    pub fn is_daemon_realtime(&self) -> bool {
        let id = self.daemon.as_ref().unwrap().id().to_string();
        let threads = fs::read_dir(Path::new("/proc").join(id).join("task")).unwrap();
        let policy = |stat: String| {
            let (_, fields) = stat.rsplit_once(')').unwrap();
            fields.split_whitespace().nth(38).unwrap().to_owned()
        };

        threads
            .map(|thread| fs::read_to_string(thread.unwrap().path().join("stat")).unwrap())
            .any(|stat| policy(stat) == "1")
    }

    /// The CPU time of the daemon so far, in the kernel's steps of 10 ms.
    pub fn daemon_cpu(&self) -> Duration {
        let id = self.daemon.as_ref().unwrap().id();
        let stat =
            fs::read_to_string(Path::new("/proc").join(id.to_string()).join("stat")).unwrap();
        let (_, fields) = stat.rsplit_once(')').unwrap();
        let ticks: u64 = fields
            .split_whitespace()
            .skip(11)
            .take(2)
            .map(|ticks| ticks.parse::<u64>().unwrap())
            .sum();

        Duration::from_millis(ticks * 10)
    }
}

impl Drop for Desk {
    fn drop(&mut self) {
        if std::thread::panicking() {
            println!("{}", self.output("pw-link", &["-iol"]));
            println!("{}", self.output("pw-metadata", &["0"]));
            println!("{}", self.daemon_output());
        }
        let loopbacks = self.loopbacks.drain(..);
        for mut child in loopbacks
            .chain(self.daemon.take())
            .chain(self.player.take())
        {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.stop_pipewire();
        let _ = fs::remove_dir_all(&self.folder);
    }
}

fn write_noise(path: &Path) {
    let spec = WavSpec {
        channels: 1,
        sample_rate: 48_000,
        bits_per_sample: 32,
        sample_format: SampleFormat::Float,
    };
    let mut writer = WavWriter::create(path, spec).unwrap();
    let mut state = 0x1234_5678_u32;
    for _ in 0..48_000 * 150 {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        writer
            .write_sample(state as f32 / u32::MAX as f32 - 0.5)
            .unwrap();
    }
    writer.finalize().unwrap();
}
