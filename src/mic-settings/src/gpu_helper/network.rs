use std::path::Path;

use anyhow::{Context, bail};
use mic_settings_dsp::FRAME_SAMPLES;
use mic_settings_gpu::Request;
use ort::environment::Environment;
use ort::ep::DirectML;
use ort::memory::{AllocationDevice, Allocator, AllocatorType, MemoryInfo, MemoryType};
use ort::session::{IoBinding, Session};
use ort::value::{Shape, Tensor, ValueType};

pub const NETWORK_FILE: &str = "gpu_net.onnx";

const SAMPLES: &str = "samples";
const SWITCHES: &str = "switches";
const CLEANED: &str = "cleaned";

pub type Frame = [f32; FRAME_SAMPLES];

/// What the network still knows when a frame comes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Memory {
    Empty,
    OfLastFrame,
}

pub enum Device {
    Gpu,
    #[cfg(test)]
    Cpu,
}

/// Loads both libraries from `folder`. Windows has others of the same names.
pub fn load_runtime(folder: &Path) -> anyhow::Result<Environment> {
    // ONNX Runtime asks for it by name, and gets the one that is already loaded.
    let directml = folder.join("DirectML.dll");
    ort::util::preload_dylib(&directml)
        .with_context(|| format!("could not load {}", directml.display()))?;
    let environment = ort::init_from(folder.join("onnxruntime.dll"))?;

    // Microsoft's builds report to Microsoft unless we say no.
    Ok(environment.with_telemetry(false).build()?)
}

/// One step of the network for one frame. What it remembers stays on the GPU.
pub struct Network {
    session: Session,
    /// The first starts from zeros. The other two hand the memory back and forth.
    steps: [IoBinding; 3],
    next_step: usize,
}

impl Network {
    pub fn start(environment: &Environment, file: &Path, device: Device) -> anyhow::Result<Self> {
        let session = open_session(environment, file, &device)?;
        let allocator = match device {
            Device::Gpu => {
                let (kind, memory) = (AllocatorType::Device, MemoryType::Default);
                let place = MemoryInfo::new(AllocationDevice::DIRECTML, 0, kind, memory)?;
                Allocator::new(&session, place)?
            }
            #[cfg(test)]
            Device::Cpu => Allocator::default(),
        };

        let states = states(&session)?;
        let on_device = |(_, shape): &(String, Shape)| Tensor::new(&allocator, shape.clone());
        let zeros = |(_, shape): &(String, Shape)| {
            Tensor::from_array((shape.clone(), vec![0.0; shape.num_elements()]))
        };
        let empty = states.iter().map(zeros).collect::<ort::Result<Vec<_>>>()?;
        let mut one = states
            .iter()
            .map(on_device)
            .collect::<ort::Result<Vec<_>>>()?;
        let mut other = states
            .iter()
            .map(on_device)
            .collect::<ort::Result<Vec<_>>>()?;
        let steps = [
            bind(&session, &states, &empty, &mut one)?,
            bind(&session, &states, &one, &mut other)?,
            bind(&session, &states, &other, &mut one)?,
        ];

        Ok(Self { session, steps, next_step: 0 })
    }

    pub fn clean(&mut self, request: &Request, memory: Memory) -> anyhow::Result<Frame> {
        let step = match memory {
            Memory::Empty => 0,
            Memory::OfLastFrame => self.next_step,
        };
        self.next_step = if step == 1 { 2 } else { 1 };

        let controls = &request.controls;
        let switches = [
            controls.remove_keyboard,
            controls.remove_mouse,
            controls.remove_hiss,
        ];
        let binding = &mut self.steps[step];
        let samples = Tensor::from_array(([1, FRAME_SAMPLES], request.samples.to_vec()))?;
        binding.bind_input(SAMPLES, &samples)?;
        let switches = switches.map(|is_on| if is_on { 1.0_f32 } else { 0.0 });
        let switches = Tensor::from_array(([1, switches.len()], switches.to_vec()))?;
        binding.bind_input(SWITCHES, &switches)?;

        let outputs = self.session.run_binding(binding)?;
        let (_, cleaned) = outputs[CLEANED].try_extract_tensor::<f32>()?;

        cleaned
            .try_into()
            .context("the network gave no whole frame")
    }
}

fn open_session(environment: &Environment, file: &Path, device: &Device) -> ort::Result<Session> {
    // A pool of one is this thread alone, so nobody spins between two frames.
    let builder = Session::builder(environment)?.with_intra_threads(1)?;
    let mut builder = match device {
        Device::Gpu => builder
            // DirectML doesn't work with it.
            .with_memory_pattern(false)?
            .with_execution_providers([DirectML::default().build().error_on_failure()])?,
        #[cfg(test)]
        Device::Cpu => builder,
    };

    builder.commit_from_file(file)
}

/// The names and sizes of what the network remembers. Each `x` comes back as `x_next`.
fn states(session: &Session) -> anyhow::Result<Vec<(String, Shape)>> {
    let inputs = session.inputs().iter();
    let states = inputs.filter(|input| ![SAMPLES, SWITCHES].contains(&input.name()));

    states
        .map(|input| match input.dtype() {
            ValueType::Tensor { shape, .. } => Ok((input.name().to_owned(), shape.clone())),
            _ => bail!("{} is no tensor", input.name()),
        })
        .collect()
}

/// A step that reads its memory from `old` and leaves it in `new`, wherever those are.
fn bind(
    session: &Session,
    states: &[(String, Shape)],
    old: &[Tensor<f32>],
    new: &mut [Tensor<f32>],
) -> ort::Result<IoBinding> {
    let mut binding = session.create_binding()?;
    for ((name, _), (old, new)) in states.iter().zip(old.iter().zip(new)) {
        binding.bind_input(name, old)?;
        binding.bind_output(format!("{name}_next"), new)?;
    }
    let cleaned = Tensor::<f32>::new(&Allocator::default(), [1, FRAME_SAMPLES])?;
    binding.bind_output(CLEANED, cleaned)?;

    Ok(binding)
}

#[cfg(test)]
mod tests {
    use std::sync::OnceLock;

    use mic_settings_dsp::RemoverControls;

    use super::*;

    const INPUT: &[u8] = include_bytes!("../../../../crates/model/tests/golden/input.f32");
    const CLICKS: &[u8] = include_bytes!("../../../../crates/gpu/tests/golden/output_clicks.f32");
    const HISS: &[u8] = include_bytes!("../../../../crates/gpu/tests/golden/output_hiss.f32");
    const ALL: &[u8] = include_bytes!("../../../../crates/gpu/tests/golden/output_all.f32");

    fn frames(golden: &[u8]) -> Vec<Frame> {
        let words = golden.as_chunks::<4>().0.iter();
        let samples: Vec<f32> = words.map(|word| f32::from_le_bytes(*word)).collect();
        assert_eq!(samples.len(), 192_000);

        samples.as_chunks().0.to_vec()
    }

    /// The release job runs this one, because its runner has no graphics card.
    #[test]
    #[ignore = "needs tools/fetch-onnxruntime.ps1"]
    fn a_step_gives_the_golden_output_on_the_cpu() {
        assert_golden_output(Device::Cpu);
    }

    #[test]
    #[ignore = "needs tools/fetch-onnxruntime.ps1 and a GPU"]
    fn a_step_gives_the_golden_output_on_the_gpu() {
        assert_golden_output(Device::Gpu);
    }

    /// ONNX Runtime takes one environment per process, and the tests share theirs.
    static RUNTIME: OnceLock<Environment> = OnceLock::new();

    fn assert_golden_output(device: Device) {
        let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let load = || load_runtime(&repository.join("tools/onnxruntime")).unwrap();
        let runtime = RUNTIME.get_or_init(load);
        let file = repository.join("crates/gpu/net").join(NETWORK_FILE);
        let cases = [
            ("clicks", [true, true, false], CLICKS),
            ("hiss", [false, false, true], HISS),
            ("all", [true, true, true], ALL),
        ];
        let mut network = Network::start(runtime, &file, device).unwrap();
        for (switches, [remove_keyboard, remove_mouse, remove_hiss], golden) in cases {
            let controls = RemoverControls {
                remove_keyboard,
                remove_mouse,
                remove_hiss,
                use_gpu: true,
            };
            let mut largest = 0.0_f32;
            let mut memory = Memory::Empty;
            for (samples, golden) in frames(INPUT).iter().zip(&frames(golden)) {
                let request = Request { number: 1, controls, samples: *samples };
                let cleaned = network.clean(&request, memory).unwrap();
                memory = Memory::OfLastFrame;
                let gaps = cleaned.iter().zip(golden).map(|(one, other)| one - other);
                largest = gaps.map(f32::abs).fold(largest, f32::max);
            }
            println!("{switches}: off by {largest:.1e} at most");
            assert!(largest <= 1.0e-4);
        }
    }
}
