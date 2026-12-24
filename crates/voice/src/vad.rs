//! Is someone speaking? Silero VAD, a small network that hears 32 ms at a
//! time and remembers a little of what came before.

use std::path::Path;

use rten::{ModelOptions, NodeId, RunOptions, ThreadPool, ValueOrView};
use rten_tensor::prelude::*;
use rten_tensor::{NdTensor, Tensor};

use super::model::Error;

/// Samples judged at once.
pub const FRAME: usize = 512;
/// Samples of the previous frame it hears again.
const CONTEXT: usize = 64;

pub struct SpeechDetector {
    model: rten::Model,
    input: [NodeId; 3],
    output: [NodeId; 2],
    /// One thread of its own: it must keep up while the speech model has
    /// every other core busy.
    options: RunOptions,
}

/// What the detector remembers of one recording.
pub struct Memory {
    state: Tensor<f32>,
    heard: Vec<f32>,
}

impl Default for Memory {
    fn default() -> Memory {
        Memory { state: Tensor::zeros(&[2, 1, 128]), heard: vec![0.0; CONTEXT] }
    }
}

impl SpeechDetector {
    pub fn load(file: &Path) -> Result<SpeechDetector, Error> {
        let model = ModelOptions::with_all_ops().load_file(file)?;
        let id = |name: &str| model.node_id(name);
        Ok(SpeechDetector {
            input: [id("input")?, id("state")?, id("sr")?],
            output: [id("output")?, id("stateN")?],
            options: RunOptions::default().with_thread_pool(Some(std::sync::Arc::new(ThreadPool::with_num_threads(1)))),
            model,
        })
    }

    /// The probability (0 to 1) that the next [`FRAME`] samples hold speech.
    pub fn hear(&self, memory: &mut Memory, frame: &[f32]) -> Result<f32, Error> {
        memory.heard.extend_from_slice(frame);
        let sound = NdTensor::from_data([1, memory.heard.len()], std::mem::take(&mut memory.heard));
        let rate = NdTensor::from_data([], vec![super::features::RATE as i32]);
        let inputs: Vec<(NodeId, ValueOrView)> =
            vec![(self.input[0], sound.view().into()), (self.input[1], memory.state.view().into()), (self.input[2], rate.view().into())];
        let mut out = self.model.run(inputs, &self.output, Some(self.options.clone()))?.into_iter();
        let mut next = || out.next().ok_or("the speech detector returned too little");
        let speech: Tensor<f32> = next()?.try_into()?;
        memory.state = next()?.try_into()?;
        memory.heard = frame[frame.len() - CONTEXT..].to_vec();
        Ok(speech.to_vec().first().copied().unwrap_or(0.0))
    }
}
