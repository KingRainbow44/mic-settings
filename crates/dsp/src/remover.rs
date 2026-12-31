use crate::FRAME_SAMPLES;

/// Takes the switched-on classes of noise out of the sound.
pub trait Remover: Send {
    /// Constant for the life of the value.
    fn latency_samples(&self) -> u32;
    /// Delays the frame by `latency_samples` and takes out the switched-on classes.
    fn process_frame(&mut self, frame: &mut [f32; FRAME_SAMPLES], controls: &RemoverControls);
    fn reset(&mut self);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoverControls {
    pub remove_keyboard: bool,
    pub remove_mouse: bool,
    pub remove_hiss: bool,
    /// Only a remover with a GPU looks at this one.
    pub use_gpu: bool,
}

/// Removes nothing and adds no delay.
#[derive(Debug, Clone, Copy, Default)]
pub struct NullRemover;

impl Remover for NullRemover {
    fn latency_samples(&self) -> u32 {
        0
    }

    fn process_frame(&mut self, _frame: &mut [f32; FRAME_SAMPLES], _controls: &RemoverControls) {}

    fn reset(&mut self) {}
}
