use crate::weights::{Sizes, WeightFile};

/// Sums side by side, enough to keep the wide registers busy.
const LANES: usize = 32;

/// Below this a memory that fades out is empty. Denormals start far below it.
const SMALLEST_MEMORY: f32 = 1.0e-20;

/// A matrix, row by row, and what is added to each result.
struct Dense {
    weights: Box<[f32]>,
    bias: Box<[f32]>,
}

impl Dense {
    fn read(file: &mut WeightFile, inputs: usize, outputs: usize) -> Self {
        Self {
            weights: file.take(inputs * outputs),
            bias: file.take(outputs),
        }
    }

    fn run(&self, input: &[f32], output: &mut [f32]) {
        #[cfg(target_arch = "x86_64")]
        if is_x86_feature_detected!("avx2") {
            // SAFETY: the processor has AVX2, we just asked.
            unsafe { self.run_with_avx2(input, output) };
            return;
        }
        self.run_anywhere(input, output);
    }

    /// The same steps in wider registers, so the result is the same to the last bit.
    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    fn run_with_avx2(&self, input: &[f32], output: &mut [f32]) {
        self.run_anywhere(input, output);
    }

    // Not a hint: only code that is inlined there is built for AVX2.
    #[inline(always)]
    fn run_anywhere(&self, input: &[f32], output: &mut [f32]) {
        let rows = self.weights.chunks_exact(input.len());
        for ((row, bias), output) in rows.zip(&self.bias).zip(output) {
            *output = dot(row, input) + bias;
        }
    }
}

#[inline(always)]
fn dot(left: &[f32], right: &[f32]) -> f32 {
    let (left, left_rest) = left.as_chunks::<LANES>();
    let (right, right_rest) = right.as_chunks::<LANES>();
    let mut sums = [0.0; LANES];
    for (left, right) in left.iter().zip(right) {
        for ((sum, left), right) in sums.iter_mut().zip(left).zip(right) {
            *sum += left * right;
        }
    }

    let rest = left_rest.iter().zip(right_rest);
    sums.iter().sum::<f32>() + rest.map(|(left, right)| left * right).sum::<f32>()
}

/// Gated recurrent units, the way PyTorch builds them.
struct Gru {
    from_input: Dense,
    from_memory: Dense,
    memory: Box<[f32]>,
    input_sums: Box<[f32]>,
    memory_sums: Box<[f32]>,
}

impl Gru {
    fn read(file: &mut WeightFile, hidden: usize) -> Self {
        let sums = 3 * hidden;
        let (input_weights, memory_weights) = (file.take(sums * hidden), file.take(sums * hidden));
        let (input_bias, memory_bias) = (file.take(sums), file.take(sums));

        Self {
            from_input: Dense { weights: input_weights, bias: input_bias },
            from_memory: Dense { weights: memory_weights, bias: memory_bias },
            memory: vec![0.0; hidden].into(),
            input_sums: vec![0.0; sums].into(),
            memory_sums: vec![0.0; sums].into(),
        }
    }

    fn run(&mut self, input: &[f32]) -> &[f32] {
        self.from_input.run(input, &mut self.input_sums);
        self.from_memory.run(&self.memory, &mut self.memory_sums);

        let hidden = self.memory.len();
        let (reset_in, rest) = self.input_sums.split_at(hidden);
        let (keep_in, fresh_in) = rest.split_at(hidden);
        let (reset_old, rest) = self.memory_sums.split_at(hidden);
        let (keep_old, fresh_old) = rest.split_at(hidden);
        for (index, memory) in self.memory.iter_mut().enumerate() {
            let reset = sigmoid(reset_in[index] + reset_old[index]);
            let keep = sigmoid(keep_in[index] + keep_old[index]);
            // PyTorch applies the reset gate after the matrix, most write-ups before.
            let fresh = (fresh_in[index] + reset * fresh_old[index]).tanh();
            let next = (1.0 - keep) * fresh + keep * *memory;
            *memory = if next.abs() < SMALLEST_MEMORY {
                0.0
            } else {
                next
            };
        }

        &self.memory
    }
}

/// What the network decides about one frame.
#[derive(Clone, Copy)]
pub(crate) struct Decision<'a> {
    pub(crate) band_gains: &'a [f32],
    /// By tap, then bin, then the real and the imaginary part.
    pub(crate) filter: &'a [f32],
}

pub(crate) struct Network {
    encode: Dense,
    layers: Box<[Gru]>,
    gains: Dense,
    filter: Dense,
    hidden: Box<[f32]>,
    band_gains: Box<[f32]>,
    filter_values: Box<[f32]>,
}

impl Network {
    /// Takes all tensors, in the order of the file.
    pub(crate) fn read(file: &mut WeightFile) -> Self {
        let sizes: Sizes = file.sizes;
        let hidden = sizes.hidden;

        Self {
            encode: Dense::read(file, sizes.features, hidden),
            layers: (0..sizes.layers).map(|_| Gru::read(file, hidden)).collect(),
            gains: Dense::read(file, hidden, sizes.bands),
            filter: Dense::read(file, hidden, sizes.filter_values()),
            hidden: vec![0.0; hidden].into(),
            band_gains: vec![0.0; sizes.bands].into(),
            filter_values: vec![0.0; sizes.filter_values()].into(),
        }
    }

    pub(crate) fn run(&mut self, features: &[f32]) -> Decision<'_> {
        self.encode.run(features, &mut self.hidden);
        for value in &mut self.hidden {
            *value = value.max(0.0);
        }
        for layer in &mut self.layers {
            let known = layer.run(&self.hidden);
            for (value, known) in self.hidden.iter_mut().zip(known) {
                *value += known;
            }
        }

        self.gains.run(&self.hidden, &mut self.band_gains);
        for gain in &mut self.band_gains {
            *gain = sigmoid(*gain);
        }
        self.filter.run(&self.hidden, &mut self.filter_values);
        for value in &mut self.filter_values {
            *value = value.tanh();
        }

        Decision {
            band_gains: &self.band_gains,
            filter: &self.filter_values,
        }
    }

    pub(crate) fn reset(&mut self) {
        for layer in &mut self.layers {
            layer.memory.fill(0.0);
        }
    }

    #[cfg(test)]
    pub(crate) fn memories(&self) -> impl Iterator<Item = &f32> {
        self.layers.iter().flat_map(|layer| &layer.memory)
    }
}

fn sigmoid(value: f32) -> f32 {
    1.0 / (1.0 + (-value).exp())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::golden::{FEATURES_ALL, NETWORK_ALL, assert_close, floats};
    use crate::remover::BUILT_IN;

    #[test]
    fn the_network_decides_like_the_one_in_python() {
        let mut file = WeightFile::read(BUILT_IN).unwrap();
        let sizes = file.sizes;
        let mut network = Network::read(&mut file);
        let (features, expected) = (floats(FEATURES_ALL), floats(NETWORK_ALL));
        let features = features.chunks(sizes.features);
        let expected = expected.chunks(sizes.bands + sizes.filter_values());
        assert_eq!((features.len(), expected.len()), (100, 100));
        for (features, expected) in features.zip(expected) {
            let decision = network.run(features);
            let (band_gains, filter) = expected.split_at(sizes.bands);
            assert_close(decision.band_gains, band_gains, 1.0e-5);
            assert_close(decision.filter, filter, 1.0e-5);
        }
    }

    #[test]
    fn a_product_counts_every_value_at_any_length() {
        for length in 0..=3 * LANES {
            let ones = vec![1.0; length];
            let values: Vec<f32> = (0..length).map(|index| index as f32).collect();
            let sum = (0..length).sum::<usize>() as f32;
            assert_eq!(dot(&ones, &values), sum, "{length} values");
        }
    }

    #[test]
    fn a_processor_without_wide_registers_gets_the_same_numbers() {
        let mut file = WeightFile::read(BUILT_IN).unwrap();
        let Sizes { features, hidden, .. } = file.sizes;
        let encode = Dense::read(&mut file, features, hidden);
        for features in floats(FEATURES_ALL).chunks(features) {
            let (mut picked, mut plain) = (vec![0.0; hidden], vec![0.0; hidden]);
            encode.run(features, &mut picked);
            encode.run_anywhere(features, &mut plain);
            assert_eq!(picked, plain);
        }
    }
}
