//! The speech model: Cohere Transcribe 2 (a Conformer encoder and a small
//! Transformer decoder) in ONNX form, run by `rten` on the CPU.
//!
//! One call transcribes one clip of up to [`LONGEST`]. The model hears the
//! whole clip at once, so live text comes from transcribing the newest
//! stretch again (`live.rs`).

use std::path::Path;

use rten::{ModelOptions, NodeId, RunOptions, ThreadPool, ValueOrView};
use rten_tensor::prelude::*;
use rten_tensor::{NdTensor, Tensor};

use super::alignment::Aligner;
use super::features::{self, BANDS, RATE};

/// The model may skip words in longer clips.
pub const LONGEST: usize = 35 * RATE;
/// Below this there is nothing to recognize.
const SHORTEST: usize = RATE / 10;

pub type Error = Box<dyn std::error::Error + Send + Sync>;

/// A piece of text the decoder wrote, and how sure it was (0 to 1).
#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    pub token: u32,
    pub probability: f32,
}

pub struct SpeechModel {
    encoder: rten::Model,
    decoder: rten::Model,
    encoder_in: NodeId,
    encoder_out: [NodeId; 2],
    /// The new pieces, and what the encoder heard.
    decoder_in: [NodeId; 2],
    /// What the decoder remembers, as input and as output.
    memory: Vec<(NodeId, NodeId)>,
    /// Shapes of an empty memory: heads and width of each.
    empty: Vec<[usize; 4]>,
    scores: NodeId,
    /// Inside the decoder: its state at every position, and the state of the
    /// last position, from which it computes the scores. Asking for the one
    /// and supplying the other gives the scores of many positions at once.
    states: NodeId,
    last_state: NodeId,
    pub vocabulary: Vocabulary,
    pub aligner: Aligner,
    longest_text: usize,
    listening: RunOptions,
    hurrying: RunOptions,
    writing: RunOptions,
}

/// What the encoder heard in one clip; the decoder can read it repeatedly.
pub struct Heard {
    sound: Tensor<f32>,
    /// For [`super::alignment`].
    pub evidence: Tensor<f32>,
    seconds: f32,
}

/// What the decoder keeps from one step to the next. The first half of each
/// layer's four tensors grows with the text, the second is the sound.
struct Memory(Vec<Tensor<f32>>);

impl Memory {
    /// Whether tensor `n` is about the text.
    fn is_text(n: usize) -> bool {
        n % 4 < 2
    }

    /// Forgets the text after its first `length` pieces.
    fn cut(&mut self, length: usize) {
        for (_, tensor) in self.0.iter_mut().enumerate().filter(|(n, _)| Memory::is_text(*n)) {
            *tensor = tensor.slice((.., .., ..length)).to_tensor();
        }
    }
}

/// The text pieces and the control tokens of the model.
pub struct Vocabulary {
    /// The bytes of each text piece; `None` for control tokens.
    pieces: Vec<Option<Vec<u8>>>,
    names: std::collections::HashMap<String, u32>,
    languages: std::collections::BTreeMap<String, u32>,
}

#[derive(serde::Deserialize)]
struct Config {
    language_slots: std::collections::BTreeMap<String, u32>,
    max_sequence_length: usize,
    decoder_layers: usize,
}

impl Vocabulary {
    fn read(text: &str, languages: std::collections::BTreeMap<String, u32>) -> Vocabulary {
        let mut pieces = Vec::new();
        let mut names = std::collections::HashMap::new();
        for line in text.lines() {
            let Some((piece, id)) = line.rsplit_once(' ') else { continue };
            let Ok(id) = id.parse::<u32>() else { continue };
            let piece = piece.replace('▁', " ");
            if pieces.len() <= id as usize {
                pieces.resize(id as usize + 1, None);
            }
            let byte = piece.strip_prefix("<0x").and_then(|p| p.strip_suffix('>')).and_then(|p| u8::from_str_radix(p, 16).ok());
            pieces[id as usize] = match byte {
                Some(byte) => Some(vec![byte]),
                None if piece.starts_with("<|") || piece == "<unk>" || piece == "<pad>" => None,
                None => Some(piece.as_bytes().to_vec()),
            };
            names.insert(piece, id);
        }
        Vocabulary { pieces, names, languages }
    }

    fn control(&self, name: &str) -> Result<u32, Error> {
        self.names.get(name).copied().ok_or_else(|| format!("the model has no token {name:?}").into())
    }

    /// The bytes a token writes; nothing for control tokens.
    pub fn bytes(&self, token: u32) -> &[u8] {
        self.pieces.get(token as usize).and_then(|p| p.as_deref()).unwrap_or_default()
    }

    pub fn text(&self, pieces: &[Piece]) -> String {
        let bytes: Vec<u8> = pieces.iter().flat_map(|p| self.bytes(p.token)).copied().collect();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    /// The pieces the model writes `text` with: byte-pair encoding, where the
    /// pieces are numbered in the order in which pairs are joined.
    pub fn pieces_of(&self, text: &str) -> Vec<u32> {
        let id = |s: &str| self.names.get(s).copied().filter(|id| self.pieces[*id as usize].is_some());
        let parts = join_pairs(text.chars().map(String::from).collect(), |a, b| id(&format!("{a}{b}")));
        let unknown = |part: &str| part.bytes().filter_map(|b| id(&format!("<0x{b:02X}>"))).collect::<Vec<_>>();
        parts.iter().flat_map(|part| id(part).map_or_else(|| unknown(part), |id| vec![id])).collect()
    }

    /// Language codes the model can be told to expect.
    pub fn languages(&self) -> impl Iterator<Item = &str> {
        self.languages.keys().map(String::as_str)
    }

    pub fn len(&self) -> usize {
        self.pieces.len()
    }
}

/// Byte-pair encoding: joins neighbours, always the pair of lowest rank
/// first, until no pair has one.
pub fn join_pairs<R: Ord>(mut parts: Vec<String>, rank: impl Fn(&str, &str) -> Option<R>) -> Vec<String> {
    loop {
        let pairs = parts.windows(2).enumerate().filter_map(|(at, p)| Some((rank(&p[0], &p[1])?, at)));
        let Some((_, at)) = pairs.min() else { return parts };
        let right = parts.remove(at + 1);
        parts[at].push_str(&right);
    }
}

/// How to transcribe a clip.
#[derive(Clone, Debug, Default)]
pub struct Request {
    /// A code of [`Vocabulary::languages`]; anything else detects it.
    pub language: Option<String>,
    /// Leave out fillers and repeated words, as the model was trained to.
    pub clean: bool,
}

fn threads(count: usize) -> RunOptions {
    RunOptions::default().with_thread_pool(Some(std::sync::Arc::new(ThreadPool::with_num_threads(count))))
}

impl SpeechModel {
    pub fn load(folder: &Path, encoder: &str, decoder: &str) -> Result<SpeechModel, Error> {
        let open = |name: &str| ModelOptions::with_all_ops().prepack_weights(true).load_file(folder.join(name));
        let config: Config = serde_json::from_slice(&std::fs::read(folder.join("config.json"))?)?;
        let vocabulary = Vocabulary::read(&std::fs::read_to_string(folder.join("vocab.txt"))?, config.language_slots);
        let (encoder, decoder) = (open(encoder)?, open(decoder)?);
        // More threads than this are slower as soon as anything else runs, and
        // while someone dictates to an agent something else usually does.
        let cores = std::thread::available_parallelism().map_or(4, usize::from);
        let id = |name: &str| decoder.node_id(name);
        let (mut memory, mut empty) = (Vec::new(), Vec::new());
        for layer in 0..config.decoder_layers {
            for (part, heads) in [("decoder.key", 4), ("decoder.value", 4), ("encoder.key", 8), ("encoder.value", 8)] {
                memory.push((id(&format!("past_key_values.{layer}.{part}"))?, id(&format!("present.{layer}.{part}"))?));
                empty.push([1, heads, 0, 128]);
            }
        }
        Ok(SpeechModel {
            encoder_in: encoder.node_id("input_features")?,
            encoder_out: [encoder.node_id("last_hidden_state")?, encoder.node_id("word_timestamp_logits")?],
            decoder_in: [id("input_ids")?, id("encoder_hidden_states")?],
            memory,
            empty,
            scores: id("logits")?,
            states: id("/layers.3/Add_2_output_0")?,
            last_state: id("/Slice_1_output_0")?,
            longest_text: config.max_sequence_length,
            listening: threads((cores / 3).clamp(1, 8)),
            hurrying: threads((cores / 2).clamp(1, 8)),
            writing: threads((cores / 3).clamp(1, 2)),
            encoder,
            decoder,
            vocabulary,
            aligner: Aligner::load(&folder.join("alignment.json"))?,
        })
    }

    /// Listens to one clip (16 kHz, at most [`LONGEST`]); `None` when it is
    /// too short to hold speech.
    /// `hurry`: somebody reads along, and each word counts more than what
    /// else this machine does.
    pub fn hear(&self, sound: &[f32], hurry: bool) -> Result<Option<Heard>, Error> {
        if sound.len() < SHORTEST {
            return Ok(None);
        }
        let (features, frames) = features::log_mel(&sound[..sound.len().min(LONGEST)]);
        // The model wants the bands of each moment together.
        let features = NdTensor::from_data([1, BANDS, frames], features);
        let features = features.permuted([0, 2, 1]).to_tensor();
        let inputs = vec![(self.encoder_in, ValueOrView::from(features.view()))];
        let threads = if hurry { &self.hurrying } else { &self.listening };
        let mut out = self.encoder.run(inputs, &self.encoder_out, Some(threads.clone()))?.into_iter();
        let mut next = || out.next().ok_or("the encoder returned too little");
        Ok(Some(Heard { sound: next()?.try_into()?, evidence: next()?.try_into()?, seconds: frames as f32 / 100.0 }))
    }

    /// Runs the decoder over `input` after what is in `memory`. Returns its
    /// state at each position of `input`; [`Self::scores`] turns states into
    /// choices.
    fn advance(&self, heard: &Heard, memory: &mut Memory, input: &[u32]) -> Result<Tensor<f32>, Error> {
        let ids = NdTensor::from_data([1, input.len()], input.iter().map(|id| *id as i32).collect::<Vec<_>>());
        let mut inputs: Vec<(NodeId, ValueOrView)> =
            vec![(self.decoder_in[0], ids.view().into()), (self.decoder_in[1], heard.sound.view().into())];
        inputs.extend(self.memory.iter().map(|m| m.0).zip(memory.0.drain(..).map(|t| t.into())));
        let wanted: Vec<NodeId> = [self.states].into_iter().chain(self.memory.iter().map(|m| m.1)).collect();
        let mut out = self.decoder.run(inputs, &wanted, Some(self.writing.clone()))?.into_iter();
        let states = out.next().ok_or("the decoder returned nothing")?.try_into()?;
        memory.0 = out.map(TryInto::try_into).collect::<Result<_, _>>()?;
        Ok(states)
    }

    /// Log probabilities of every token at the positions from `from` on, one
    /// row for each.
    fn scores(&self, states: &Tensor<f32>, from: usize) -> Result<Vec<Vec<f32>>, Error> {
        let part = states.slice((.., from..));
        let inputs = vec![(self.last_state, ValueOrView::from(part))];
        let scores: Tensor<f32> = self.decoder.run(inputs, &[self.scores], Some(self.writing.clone()))?.remove(0).try_into()?;
        let width = scores.size(scores.ndim() - 1).max(1);
        let rows = scores.to_vec();
        Ok(rows.chunks_exact(width).map(log_probabilities).collect())
    }

    fn prompt(&self, request: &Request) -> Result<Vec<u32>, Error> {
        let v = &self.vocabulary;
        let language = request.language.as_ref().and_then(|code| v.languages.get(code)).copied();
        Ok(vec![
            v.control(" ")?,
            v.control("<|startofcontext|>")?,
            v.control("<|startoftranscript|>")?,
            v.control("<|pnc|>")?,
            v.control(if request.clean { "<|clean|>" } else { "<|verbatim|>" })?,
            language.map_or_else(|| v.control("<|unklang|>"), Ok)?,
        ])
    }

    fn no_memory(&self) -> Memory {
        Memory(self.empty.iter().map(|shape| Tensor::zeros(shape)).collect())
    }

    /// Writes down what was heard, at each point the likeliest piece.
    ///
    /// `draft` is a guess at the result: the text of the previous, shorter
    /// clip. The decoder checks many pieces of a guess in one step, so only
    /// what changed costs a step per piece. A wrong guess changes nothing.
    pub fn write(&self, heard: &Heard, request: &Request, draft: &[Piece]) -> Result<Vec<Piece>, Error> {
        /// After a wrong guess, this many right pieces in a row show that the
        /// draft fits again. A step with a guess costs several without.
        const FITS: usize = 3;
        let end = self.vocabulary.control("<|endoftext|>")?;
        let mut feed = self.prompt(request)?;
        let mut memory = self.no_memory();
        let mut length = 0;
        let mut pieces: Vec<Piece> = Vec::new();
        let mut draft = draft;
        let mut fits = FITS;
        // No language is spoken faster than this. A decoder that repeats
        // itself forever is stopped here.
        let most = (heard.seconds * 12.0) as usize + 16;
        while pieces.len() < most && length + feed.len() < self.longest_text {
            let room = self.longest_text - length - feed.len();
            let guess = if fits >= FITS { &draft[..draft.len().min(room)] } else { &[] };
            let known = feed.len();
            feed.extend(guess.iter().map(|p| p.token));
            let states = self.advance(heard, &mut memory, &feed)?;
            let scores = self.scores(&states, known - 1)?;
            let mut right = 0;
            let chosen = loop {
                let row = &scores[right];
                let best = (0..row.len()).max_by(|&a, &b| row[a].total_cmp(&row[b])).unwrap_or(end as usize);
                let piece = Piece { token: best as u32, probability: row[best].exp() };
                if guess.get(right).is_none_or(|g| g.token != piece.token) {
                    break piece;
                }
                pieces.push(piece);
                right += 1;
            };
            length += known + right;
            if chosen.token == end {
                break;
            }
            if right < guess.len() {
                memory.cut(length);
            }
            // Where the draft goes on after this piece: right here, or a few
            // pieces further on when something changed.
            draft = &draft[right..];
            fits = match draft.iter().take(6).position(|p| p.token == chosen.token) {
                Some(0) => fits + 1,
                Some(_) => 1,
                None => 0,
            };
            let past = draft.iter().take(6).position(|p| p.token == chosen.token).unwrap_or(0);
            draft = &draft[(past + 1).min(draft.len())..];
            feed = vec![chosen.token];
            pieces.push(chosen);
        }
        pieces.retain(|p| self.vocabulary.pieces.get(p.token as usize).is_some_and(Option::is_some));
        Ok(pieces)
    }

    /// The model's log probability of each piece of `text` after the first
    /// `from`, had it written that, and of ending there. For comparing two
    /// readings of the same sound.
    pub fn judge(&self, heard: &Heard, request: &Request, text: &[u32], from: usize) -> Result<Vec<f32>, Error> {
        let mut feed = self.prompt(request)?;
        let known = feed.len();
        feed.extend(text);
        let states = self.advance(heard, &mut self.no_memory(), &feed)?;
        let scores = self.scores(&states, known - 1 + from)?;
        let end = self.vocabulary.control("<|endoftext|>")?;
        Ok(text[from..].iter().chain([&end]).zip(scores).map(|(token, row)| row[*token as usize]).collect())
    }
}

fn log_probabilities(scores: &[f32]) -> Vec<f32> {
    let most = scores.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let total = most + scores.iter().map(|s| (s - most).exp()).sum::<f32>().ln();
    scores.iter().map(|s| s - total).collect()
}
