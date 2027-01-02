//! LLM provider client. Supports Anthropic-style and OpenAI-style chat APIs,
//! streaming SSE, tool calls, and model discovery. Provider-agnostic by design.

#[cfg(test)]
mod golden;
mod head_start;
pub mod ollama;
pub mod probe;
pub mod reach;
pub mod shape;
pub mod silence;
mod steps;
pub mod think;
pub(crate) mod unkept;
mod upload;

use crate::config::{Protocol, ProviderConfig};
use crate::models::{CallOptions, Lane};
use futures_util::future::BoxFuture;
use anyhow::{anyhow, Context as _, Result};
use futures_util::StreamExt;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub(crate) mod stream;
pub use stream::SseDecoder;
use stream::{AnthropicReply, OpenAiReply, ReplyGrammar, ReplyReader};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Usage {
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_read_input_tokens: u64,
    #[serde(default)]
    pub cache_creation_input_tokens: u64,
}

impl Usage {
    /// What came on top of `before`.
    pub fn since(&self, before: &Usage) -> Usage {
        Usage {
            input_tokens: self.input_tokens.saturating_sub(before.input_tokens),
            output_tokens: self.output_tokens.saturating_sub(before.output_tokens),
            cache_read_input_tokens: self.cache_read_input_tokens.saturating_sub(before.cache_read_input_tokens),
            cache_creation_input_tokens: self.cache_creation_input_tokens.saturating_sub(before.cache_creation_input_tokens),
        }
    }

    pub fn add_assign(&mut self, other: &Usage) {
        self.input_tokens += other.input_tokens;
        self.output_tokens += other.output_tokens;
        self.cache_read_input_tokens += other.cache_read_input_tokens;
        self.cache_creation_input_tokens += other.cache_creation_input_tokens;
    }

    pub fn total(&self) -> u64 {
        self.input_tokens + self.output_tokens + self.cache_read_input_tokens + self.cache_creation_input_tokens
    }

    /// Estimated USD cost from configured per-million token prices.
    pub fn cost_usd(&self, pricing: &crate::config::ProviderPricing) -> f64 {
        (self.input_tokens as f64 * pricing.input_per_million
            + self.output_tokens as f64 * pricing.output_per_million
            + self.cache_read_input_tokens as f64 * pricing.cache_read_per_million
            + self.cache_creation_input_tokens as f64 * pricing.cache_creation_per_million)
            / 1_000_000.0
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Message {
    pub role: String,
    pub content: Vec<Block>,
    /// What the person typed, word for word, when `content` carries it
    /// (reworded, wrapped, or with context beside it); empty when Meccha
    /// wrote the message. Never sent. None on tool results, on the model's
    /// messages, and in logs older than this mark.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub said: Option<String>,
}

impl Message {
    pub fn user_text(text: impl Into<String>) -> Self {
        Self {
            role: "user".to_string(),
            content: vec![Block::Text { text: text.into() }],
            said: None,
        }
    }

    /// `text` as the model gets it, for what the person typed as `said`.
    pub fn from_person(text: impl Into<String>, said: impl Into<String>) -> Self {
        Self { said: Some(said.into()), ..Self::user_text(text) }
    }

    /// A message in the person's place that Meccha wrote.
    pub fn from_meccha(text: impl Into<String>) -> Self {
        Self::from_person(text, "")
    }

    /// The person's own words in this message, if it holds any. A log from
    /// before the mark is read by its tags.
    pub fn person_said(&self) -> Option<String> {
        if self.role != "user" {
            return None;
        }
        let words = match &self.said {
            Some(said) => said.trim().to_string(),
            None if self.typed_in_old_log().is_some() => self.typed_in_old_log().unwrap_or_default(),
            None if self.content.iter().any(|b| matches!(b, Block::ToolResult { .. })) => return None,
            None => {
                let text = self.prompt_text();
                let text = text.split("\n\n<session_resumed>").next().unwrap_or("").trim();
                match text.strip_prefix("<steer>").and_then(|t| t.strip_suffix("</steer>")) {
                    Some(steer) => steer.trim().to_string(),
                    None if text.starts_with('<') || UNTAGGED.iter().any(|open| text.starts_with(open)) => return None,
                    None => text.to_string(),
                }
            }
        };
        (!words.is_empty()).then_some(words)
    }

    /// The prompt this message was, as typed. None for what was sent while a
    /// turn ran and for what Meccha wrote.
    pub fn prompt_shown(&self) -> Option<String> {
        self.person_said().filter(|_| !self.is_steer())
    }

    fn tagged(&self, tag: &str) -> Option<String> {
        self.content.iter().find_map(|b| match b {
            Block::Text { text } => Some(text.strip_prefix(&format!("<{tag}>\n"))?.split(&format!("\n</{tag}>")).next()?.trim().to_string()),
            _ => None,
        })
    }

    /// Up to 0.15 a reworded prompt was sent in place of the typed one,
    /// which stood in a block of its own.
    pub fn typed_in_old_log(&self) -> Option<String> {
        self.tagged("original_message")
    }

    /// The rewording that went along with what was typed (`crate::polish`).
    pub fn reworded(&self) -> Option<String> {
        self.tagged("reworded_message").or_else(|| self.typed_in_old_log().map(|_| self.prompt_text().trim().to_string()))
    }

    /// Whether the person sent it while a turn ran.
    pub fn is_steer(&self) -> bool {
        let wrapped = |text: &str| ["<steer>\n", "<quick_request>\n"].iter().any(|open| text.starts_with(open));
        let opens = matches!(self.content.first(), Some(Block::Text { text }) if wrapped(text.trim_start()));
        opens && !self.said.as_deref().is_some_and(wrapped)
    }

    pub fn assistant_text(text: impl Into<String>) -> Self {
        Self {
            role: "assistant".to_string(),
            content: vec![Block::Text { text: text.into() }],
            said: None,
        }
    }

    pub fn user_blocks(content: Vec<Block>) -> Self {
        Self {
            role: "user".to_string(),
            content,
            said: None,
        }
    }

    pub fn assistant_blocks(content: Vec<Block>) -> Self {
        Self {
            role: "assistant".to_string(),
            content,
            said: None,
        }
    }

    pub fn text(&self) -> String {
        self.content
            .iter()
            .filter_map(|b| match b {
                Block::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// What the person typed: the text without context blocks the harness
    /// attached after it (a later `Text` block that opens with a tag, such
    /// as the one-time `<environment>` snapshot).
    pub fn prompt_text(&self) -> String {
        self.content
            .iter()
            .filter_map(|b| match b {
                Block::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .enumerate()
            .filter(|(index, text)| *index == 0 || !text.trim_start().starts_with('<'))
            .map(|(_, text)| text)
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn has_tool_use(&self) -> bool {
        self.content.iter().any(|b| matches!(b, Block::ToolUse { .. }))
    }
}

/// How messages Meccha wrote began in logs from before they were marked.
const UNTAGGED: [&str; 4] = ["Stop hook feedback", "Auto-review findings", "Your final response did not match", "Repeated tool call"];

/// Opens a block of volatile harness state (date, mission ledger, todos).
/// It goes out with the newest message when the state changed and is
/// replayed there ever after (see `agent::live_state`), so everything the
/// server has read stays byte-identical and its prompt cache keeps matching.
pub const TURN_CONTEXT_OPEN: &str = "<turn_context>";
pub const TURN_CONTEXT_CLOSE: &str = "</turn_context>";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum Block {
    #[serde(rename = "text")]
    Text { text: String },
    #[serde(rename = "thinking")]
    Thinking {
        thinking: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signature: Option<String>,
        /// The response field it arrived in (`reasoning_content`,
        /// `reasoning`, `thinking`, `reasoning_details`, or `content` when
        /// written inline): it is replayed in that same field.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        field: Option<String>,
        /// The exact bytes to replay when they are not `thinking` itself:
        /// inline tags with their whitespace, a `reasoning_details` array.
        /// For signed thinking a hash of what it followed (never sent).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        raw: Option<Value>,
    },
    #[serde(rename = "tool_use")]
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    #[serde(rename = "tool_result")]
    ToolResult {
        tool_use_id: String,
        content: String,
        #[serde(default)]
        is_error: bool,
    },
    /// An image a tool showed the model (Read of a PNG), right after that
    /// tool's result. `source` names it when the pixels are not attached.
    #[serde(rename = "image")]
    Image {
        media_type: String,
        data: String,
        source: String,
        #[serde(default)]
        width: u32,
        #[serde(default)]
        height: u32,
    },
}

/// Pictures stay in the request while they fit: a quarter of the model's
/// window (`shape::Render::image_tokens`), and what one request can carry.
/// Then the agent makes the older ones smaller, and the oldest go where that
/// is not enough, down to three quarters of the room, so it happens seldom: each time
/// the server reads the prompt anew from there. On a slow line it does so
/// sooner, when that pays (see [`ProviderClient::older_pictures`]).
const IMAGE_BYTES: usize = 16 * 1024 * 1024;
const IMAGES: usize = 96;
/// Servers take more than twenty in one request only if none is larger.
const IMAGES_WITH_LARGE: usize = 20;
const LARGE_SIDE: u32 = 2_000;
/// So many of the newest a server gets that refused more, and stay where
/// older ones cost too much on the line.
pub const FEW_IMAGES: usize = 3;
/// What an older picture costs once room is short: about 600 pixels each way,
/// where the writing of a page can still be read.
const SMALL_TOKENS: usize = 500;
/// The pictures the work started with (the person's own, or the real thing
/// it is held against) stay in sight to the end. Dropping one would also
/// make the server read everything after it again: over a minute, measured.
const OPENING_IMAGES: usize = 4;
/// Refused by a server that wants one type for each input of a tool.
const MIXED_TYPES: &str = "tool inputs of several types";
/// Refused by a server that takes images, but not this many.
const MANY_IMAGES: &str = "images.many";

/// Pictures left out of one request after a refusal that may have been about
/// them. Whatever ends the request without an answer clears them.
struct Doubted<'a> {
    models: &'a crate::models::Registry,
    keys: Vec<u64>,
}

impl Drop for Doubted<'_> {
    fn drop(&mut self) {
        self.models.clear_pictures(&self.keys);
    }
}

fn picture_key(data: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    data.hash(&mut hasher);
    hasher.finish()
}

fn names_pictures(refusal: &str) -> bool {
    let said = refusal.to_lowercase();
    ["image", "picture", "vision", "multimodal", "media"].iter().any(|w| said.contains(w))
}

/// The server says that it takes no pictures at all. What it says of the
/// kind or size of one is not that.
fn takes_no_pictures(refusal: &str) -> bool {
    let said = refusal.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| said.contains(w));
    names_pictures(refusal)
        && has(&["not support", "n't support", "unsupported", "only supported", "that support", "not accept", "n't accept", "not multimodal", "not enabled", "at most 0"])
        && !has(&["format", "size", "large", "dimension", "exceed", "pixel", "mime", "media type", "media_type", "image/"])
}

/// A picture in the history, as far as its room goes.
#[derive(Clone, Copy)]
struct Taken {
    bytes: usize,
    tokens: usize,
    large: bool,
    /// The message it came in: what came together is seen together.
    message: usize,
}

fn taken(block: &Block, message: usize) -> Option<Taken> {
    let Block::Image { data, width, height, .. } = block else { return None };
    Some(Taken { bytes: data.len(), tokens: crate::tools::picture::tokens(*width, *height), large: *width.max(height) > LARGE_SIDE, message })
}

/// Whether these fit into so many percent of the room.
fn fit(images: &[Taken], tokens: usize, percent: usize) -> bool {
    let count = if images.iter().any(|i| i.large) { IMAGES_WITH_LARGE - OPENING_IMAGES } else { IMAGES };
    images.len() <= count * percent / 100 && images.iter().map(|i| i.bytes).sum::<usize>() <= IMAGE_BYTES / 100 * percent && images.iter().map(|i| i.tokens).sum::<usize>() <= tokens.saturating_mul(percent) / 100
}

/// The first of the newest that stay: `least` of them, those of the last
/// message as far as they fit, and older ones that fit into `percent` of it.
fn first_kept(images: &[Taken], tokens: usize, least: usize, percent: Option<usize>) -> usize {
    let mut first = images.len().saturating_sub(least);
    let last = images.last().map(|i| i.message);
    while first > 0 && (Some(images[first - 1].message) == last && fit(&images[first - 1..], tokens, 100) || percent.is_some_and(|percent| fit(&images[first - 1..], tokens, percent))) {
        first -= 1;
    }
    first
}

/// What the model has of a picture.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Sight {
    Sent,
    /// It was sent when it came.
    Seen,
    /// Too many came at once.
    Never,
}

/// How things stand after each message in turn. Depends only on what came
/// before, so one more picture brings back or drops none unless they no
/// longer fit.
fn sights(images: &[Taken], tokens: usize) -> Vec<Sight> {
    let mut sights = vec![Sight::Sent; images.len()];
    let mut first = 0;
    for end in 1..=images.len() {
        let message = images[end - 1].message;
        if images.get(end).is_some_and(|next| next.message == message) || fit(&images[first..end], tokens, 100) {
            continue;
        }
        // A server that refused many gets the newest few.
        let (least, percent) = if tokens == 0 { (FEW_IMAGES, None) } else { (1, Some(50)) };
        let kept = first_kept(&images[..end], tokens, least, percent).max(first);
        for i in first..kept {
            sights[i] = if images[i].message == message { Sight::Never } else { Sight::Seen };
        }
        first = kept;
    }
    sights
}

/// What is sent of each `Block::Image` in `messages`, in order.
fn attached_images(messages: &[Message], render: &shape::Render) -> Vec<Sight> {
    // The real thing may be found while the work goes on; it stays as well.
    let started = messages.iter().take_while(|m| m.role != "assistant").count();
    let found = |m: &Message| matches!(m.content.first(), Some(Block::Text { text }) if text.starts_with(crate::first_look::OPEN));
    let images: Vec<(Taken, bool)> = messages.iter().enumerate().flat_map(|(i, m)| m.content.iter().filter_map(move |b| Some((taken(b, i)?, i < started || found(m))))).collect();
    if !render.images {
        return vec![Sight::Never; images.len()];
    }
    let mut room = if render.image_tokens == 0 { 0 } else { OPENING_IMAGES };
    let stays: Vec<bool> = images.iter().map(|(_, opening)| { let stays = *opening && room > 0; room -= usize::from(stays); stays }).collect();
    let others: Vec<Taken> = images.iter().zip(&stays).filter(|(_, stays)| !**stays).map(|(i, _)| i.0).collect();
    let mut others = sights(&others, render.image_tokens).into_iter();
    let mut attached: Vec<Sight> = stays.iter().map(|stays| if *stays { Sight::Sent } else { others.next().unwrap_or(Sight::Sent) }).collect();
    if !render.refused_images.is_empty() {
        for (attached, data) in attached.iter_mut().zip(pictures(messages)) {
            if render.refused_images.contains(&picture_key(data)) {
                *attached = Sight::Never;
            }
        }
    }
    attached
}

/// Which pictures stay when the history is rewritten.
pub enum Keep {
    /// What fits into three quarters of the room, so that the next ones find
    /// some; older ones smaller if they need to be.
    Most,
    /// Those just come, and of the older ones so many.
    Few(usize),
    /// Those just come, and each older one, made smaller, until it has gone
    /// along with so many requests that they came to so many bytes.
    Worth(usize),
}

/// A key for each picture here.
pub fn picture_keys(messages: &[Message]) -> std::collections::HashSet<u64> {
    pictures(messages).map(picture_key).collect()
}

/// The pictures tools returned take room; the person's own always stay.
fn all_taken(messages: &[Message]) -> Vec<Taken> {
    let mut images = Vec::new();
    for (index, message) in messages.iter().enumerate() {
        let mut result = false;
        for block in &message.content {
            if let Some(image) = taken(block, index) {
                images.push(if result { image } else { Taken { bytes: 0, tokens: 0, large: false, message: index } });
            } else {
                result = matches!(block, Block::ToolResult { .. });
            }
        }
    }
    images
}

fn overflow(messages: &[Message], tokens: usize) -> bool {
    let images = all_taken(messages);
    let last = images.last().map(|i| i.message);
    // Those a server refused to take together are not sent anyway.
    tokens > 0 && images.iter().any(|i| i.bytes > 0 && Some(i.message) != last) && !fit(&images, tokens, 100)
}

struct Staying {
    /// The first picture that stays.
    first: usize,
    /// What the model has seen of all.
    sights: Vec<Sight>,
    /// What each of the older ones may cost.
    cost: usize,
}

/// Which stay. Older ones take at most `small` characters each.
fn staying(messages: &[Message], tokens: usize, keep: &Keep, small: usize) -> Staying {
    let mut images = all_taken(messages);
    let sights = sights(&images, tokens);
    let cost = if matches!(keep, Keep::Most) && !fit(&images, tokens, 75) { SMALL_TOKENS } else { usize::MAX };
    if let (SMALL_TOKENS, Some(last)) = (cost, images.last().map(|i| i.message)) {
        for image in images.iter_mut().filter(|i| i.message != last) {
            *image = Taken { bytes: image.bytes.min(small), tokens: image.tokens.min(cost), large: false, ..*image };
        }
    }
    let first = match keep {
        _ if tokens == 0 => first_kept(&images, tokens, FEW_IMAGES, None),
        Keep::Most => first_kept(&images, tokens, 1, Some(75)),
        Keep::Few(least) => first_kept(&images, tokens, *least, None),
        Keep::Worth(bytes) => {
            let sent = |i: &Taken| messages[i.message..].iter().filter(|m| m.role == "assistant").count();
            let worn = images.iter().take_while(|i| i.bytes == 0 || i.bytes.min(small).saturating_mul(sent(i)) >= *bytes).count();
            worn.min(first_kept(&images, tokens, FEW_IMAGES, None))
        }
    };
    Staying { first, sights, cost }
}

/// Drop the pixels of older images for good: for when the server reads the
/// history again anyway. Of those that stay, what came last keeps its full
/// size; the others get smaller where the line has no room for more (`small`
/// characters each).
fn drop_older_images(messages: &mut [Message], tokens: usize, keep: &Keep, small: usize) {
    let Staying { first, sights, cost } = staying(messages, tokens, keep, small);
    let last = last_with_pictures(messages);
    let (mut at, newest) = (0, messages.len().saturating_sub(1));
    // After hours they are dozens: made side by side, then put in place.
    let mut ready = crate::tools::picture::smaller_all(older_ones(messages, first, last), small, cost).into_iter();
    for (index, message) in messages.iter_mut().enumerate() {
        let mut kept: Vec<Block> = Vec::with_capacity(message.content.len());
        // Where the result stands that the next pictures belong to: one may
        // bring several.
        let mut result = None;
        let mut blocks = std::mem::take(&mut message.content).into_iter().peekable();
        while let Some(mut block) = blocks.next() {
            if !matches!(block, Block::Image { .. }) {
                result = matches!(block, Block::ToolResult { .. }).then_some(kept.len());
                kept.push(block);
                continue;
            }
            at += 1;
            let Some(place) = result else {
                kept.push(block);
                continue;
            };
            if at > first && Some(index) == last {
                kept.push(block);
                continue;
            }
            let before = block_size(&block);
            if at > first {
                block = ready.next().unwrap_or(block);
            }
            let (Block::Image { source, .. }, Some(Block::ToolResult { content, .. })) = (&block, kept.get_mut(place)) else { continue };
            if at <= first {
                let unseen = index == newest || sights[at - 1] == Sight::Never;
                *content = format!("{}\n{}", without_larger(content, source).0, put_away(source, if unseen { Sight::Never } else { Sight::Seen }));
            } else if block_size(&block).0 < before.0 {
                let (text, came) = without_larger(content, source);
                *content = format!("{text}\n{}", larger(source, came.unwrap_or(before), block_size(&block)));
            }
            if at > first {
                kept.push(block);
            } else if place + 1 == kept.len() && !matches!(blocks.peek(), Some(Block::Image { .. })) {
                // None is left of what came with this result.
                if let Some(Block::ToolResult { content, .. }) = kept.get_mut(place) {
                    *content = not_below(content);
                }
            }
        }
        message.content = kept;
    }
}

/// The pictures from the `first` that stays on that came with a result, but
/// for those of the `last` message that has some.
fn older_ones(messages: &[Message], first: usize, last: Option<usize>) -> Vec<Block> {
    let (mut at, mut older) = (0, Vec::new());
    for (index, message) in messages.iter().enumerate() {
        let mut result = false;
        for block in &message.content {
            if !matches!(block, Block::Image { .. }) {
                result = matches!(block, Block::ToolResult { .. });
                continue;
            }
            at += 1;
            if result && at > first && Some(index) != last {
                older.push(block.clone());
            }
        }
    }
    older
}

const LOOK_AGAIN: &str = "For its details, look again.]";

fn larger_opens(source: &str) -> String {
    format!("[When it came you saw this picture ({source}) larger, ")
}

/// What stands beside a picture that was made smaller. The words that came
/// with it name its size then, and places read off it are placed by that.
fn larger(source: &str, came: (u32, u32), now: (u32, u32)) -> String {
    format!(
        "{}{}x{}; now it is {}x{}, and a point here times {:.2} is the point there. {LOOK_AGAIN}",
        larger_opens(source),
        came.0,
        came.1,
        now.0,
        now.1,
        f64::from(came.0) / f64::from(now.0.max(1))
    )
}

/// A result without that line on this picture, and the size it came in.
fn without_larger(result: &str, source: &str) -> (String, Option<(u32, u32)>) {
    let Some((text, line)) = result.rsplit_once(&larger_opens(source)) else { return (result.to_string(), None) };
    let Some((line, rest)) = line.split_once(LOOK_AGAIN) else { return (result.to_string(), None) };
    let size = line.split_once(';').and_then(|(size, _)| size.split_once('x')).and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)));
    (format!("{}{rest}", text.trim_end()), size)
}

fn block_size(block: &Block) -> (u32, u32) {
    if let Block::Image { width, height, .. } = block { (*width, *height) } else { (0, 0) }
}

fn last_with_pictures(messages: &[Message]) -> Option<usize> {
    messages.iter().rposition(|m| m.content.iter().any(|b| matches!(b, Block::Image { .. })))
}

/// A result that said its picture follows, without that.
fn not_below(result: &str) -> String {
    result.replace(crate::tools::fs_tools::IMAGE_ATTACHED, "").trim_end().to_string()
}

/// Whether another picture of the same result comes after this one.
fn more_follow(message: &Message, place: usize) -> bool {
    matches!(message.content.get(place + 1), Some(Block::Image { .. }))
}

fn says_not_below(text: Option<&mut Value>) {
    if let Some(Value::String(text)) = text {
        *text = not_below(text);
    }
}

fn put_away(source: &str, sight: Sight) -> String {
    match sight {
        Sight::Never => format!("[This picture ({source}) did not fit beside the others that came with it: you have not seen it. Look at it again, with fewer at once.]"),
        _ => format!("[You saw this picture ({source}) when it came. It was put away to make room: they do not all fit at once, so note in words what you need from each. To see it again, Read the file again or take a new picture of the page.]"),
    }
}

/// What stands where a picture is not sent.
fn left_out(source: &str, data: &str, render: &shape::Render, sight: Sight) -> String {
    if render.images && !render.refused_images.is_empty() && render.refused_images.contains(&picture_key(data)) {
        return format!("[image {source} not shown: the model server refused it]");
    }
    if !render.images {
        return format!("[image {source} not shown: the model server does not accept images]");
    }
    put_away(source, sight)
}

fn pictures(messages: &[Message]) -> impl Iterator<Item = &str> {
    messages.iter().flat_map(|m| &m.content).filter_map(|b| match b {
        Block::Image { data, .. } => Some(data.as_str()),
        _ => None,
    })
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

impl ToolDef {
    pub fn new(name: &str, description: &str, input_schema: Value) -> Self {
        Self {
            name: name.to_string(),
            description: description.to_string(),
            input_schema,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ChatRequest {
    pub model: String,
    pub system: String,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolDef>,
    pub max_tokens: u32,
    pub temperature: Option<f32>,
}

impl ChatRequest {
    /// Whether the server would be asked exactly the same.
    pub fn same_as(&self, other: &ChatRequest) -> bool {
        self.model == other.model
            && self.system == other.system
            && (self.max_tokens, self.temperature) == (other.max_tokens, other.temperature)
            && (self.messages.len(), self.tools.len()) == (other.messages.len(), other.tools.len())
            && self.tools.iter().zip(&other.tools).all(|(a, b)| format!("{a:?}") == format!("{b:?}"))
            // The newest first: that is where two differ.
            && self.messages.iter().zip(&other.messages).rev().all(|(a, b)| format!("{a:?}") == format!("{b:?}"))
    }

    pub fn new(model: &str, system: &str, messages: Vec<Message>, tools: Vec<ToolDef>, max_tokens: u32) -> Self {
        Self {
            model: model.to_string(),
            system: system.to_string(),
            messages,
            tools,
            max_tokens,
            temperature: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct LlmResponse {
    pub content: Vec<Block>,
    pub stop_reason: String,
    pub usage: Usage,
    pub model: String,
    /// Measured speed of this reply (the server's own timings when it
    /// sends them, else the clock).
    pub timings: Option<Timings>,
}

/// The stop reason of a reply whose line broke, when what had arrived is kept.
pub const LINE_BROKE: &str = "connection_lost";

impl LlmResponse {
    /// What was thought in it, as far as it was shown.
    pub fn thought(&self) -> String {
        let parts = self.content.iter().filter_map(|b| if let Block::Thinking { thinking, .. } = b { Some(thinking.as_str()) } else { None });
        parts.collect::<Vec<_>>().join("\n")
    }

    /// Its line broke while there was hardly more of it than a thought.
    pub fn broke_in_thought(&self) -> bool {
        self.stop_reason == LINE_BROKE && self.text().trim().len() <= WORTH_KEEPING && !self.content.iter().any(|b| matches!(b, Block::ToolUse { .. }))
    }

    /// It stops in the middle: at the output limit, or where its line broke.
    pub fn cut_off(&self) -> bool {
        matches!(self.stop_reason.as_str(), "max_tokens" | LINE_BROKE)
    }
}

/// Tokens a second for one reply.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Timings {
    pub generation_tps: Option<f64>,
    pub prefill_tps: Option<f64>,
    /// From the server (llama.cpp `timings`), not the clock.
    pub from_server: bool,
}

impl Timings {
    /// llama.cpp's `timings` object.
    pub fn from_llama(value: &Value) -> Option<Timings> {
        let t = value.get("timings")?;
        let rate = |per_second: &str, n: &str, ms: &str| {
            t.get(per_second).and_then(Value::as_f64).filter(|v| *v > 0.0).or_else(|| {
                let n = t.get(n).and_then(Value::as_f64)?;
                let ms = t.get(ms).and_then(Value::as_f64).filter(|v| *v > 0.0)?;
                Some(n * 1000.0 / ms)
            })
        };
        let timings = Timings {
            generation_tps: rate("predicted_per_second", "predicted_n", "predicted_ms"),
            prefill_tps: rate("prompt_per_second", "prompt_n", "prompt_ms"),
            from_server: true,
        };
        (timings.generation_tps.is_some() || timings.prefill_tps.is_some()).then_some(timings)
    }
}

impl LlmResponse {
    pub fn text(&self) -> String {
        self.content
            .iter()
            .filter_map(|b| match b {
                Block::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[derive(Clone, Debug)]
pub enum Delta {
    /// How much of the request the server has read, of how much, in tokens:
    /// a sign of life before the first word, and no part of the reply.
    Reading(u64, u64),
    Text(String),
    Thinking(String),
    /// Characters of a tool call's arguments streamed so far in this piece
    /// (a long Write streams for minutes): progress, not content.
    ToolInput(usize),
    /// The same piece itself, with the name of the call it belongs to: for
    /// whoever breaks the reply off and hands back what there was of it.
    Arguments(String, String),
    /// A tool call is whole while the reply goes on: the reply up to and with
    /// it. Only for a caller that goes on from a broken reply
    /// ([`CallOptions::goes_on`]): once told, it is never asked for again.
    /// Behind a call that waits for the end ([`STAY`]) only the call itself.
    Call(Vec<Block>),
    /// The same for a call that is still being written, with the steps of it
    /// that are whole.
    Writing(Vec<Block>),
}

/// The arguments of a call as far as they came, when they are whole beyond
/// any doubt. None at all may be more to come.
fn whole_arguments(raw: &str) -> Option<Value> {
    serde_json::from_str::<Value>(raw.trim()).ok().filter(|v| v.as_object().is_some_and(|o| !o.is_empty()))
}

/// Calls that need the whole reply, the talk as it stands or the agent's
/// place among others: from the first of them on all wait for the end.
pub(crate) const STAY: &[&str] = &["Agent", "AgentWait", "Tell", "Wait", "AskUserQuestion", "Consult", "ExitPlanMode", "Board", "Talk", "ContextStatus", "Handoff"];

pub type DeltaCallback<'a> = &'a (dyn Fn(Delta) + Send + Sync);

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owned_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct ModelList {
    pub models: Vec<ModelInfo>,
    pub server_version: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    #[error("HTTP {status}: {body}")]
    Http {
        status: u16,
        body: String,
        retryable: bool,
        /// From a `Retry-After` (or `retry-after-ms`) response header.
        retry_after: Option<Duration>,
    },
    #[error("network error: {0}")]
    Network(String),
    /// No connection could be made (refused, DNS, no route): the server was
    /// never reached, as opposed to a connection lost midway.
    #[error("network error: {0}")]
    Connect(String),
    #[error("invalid provider response: {0}")]
    Invalid(String),
    #[error("provider stream error: {0}")]
    Stream(String),
    /// The prompt does not fit the model's context window.
    #[error("the prompt does not fit the model's context window{}: {body}", window_text(*limit, *used))]
    Overflow { limit: Option<usize>, used: Option<usize>, body: String },
}

fn window_text(limit: Option<usize>, used: Option<usize>) -> String {
    match (limit, used) {
        (Some(l), Some(u)) => format!(" ({u} tokens > {l})"),
        (Some(l), None) => format!(" ({l} tokens)"),
        _ => String::new(),
    }
}

/// reqwest hides the root cause ("Connection refused", "dns error") behind
/// "error sending request"; append it so users can act on the message.
fn network_error_text(err: &reqwest::Error) -> String {
    let text = err.to_string();
    let mut root = None;
    let mut source = std::error::Error::source(err);
    while let Some(inner) = source {
        root = Some(plain_os_error(inner));
        source = inner.source();
    }
    match root {
        Some(root) if !text.contains(&root) => format!("{text}: {root}"),
        _ => text,
    }
}

/// The few failures people meet, in the words other systems use: Windows
/// says each in a sentence of its own.
fn plain_os_error(err: &(dyn std::error::Error + 'static)) -> String {
    let code = err.downcast_ref::<std::io::Error>().and_then(std::io::Error::raw_os_error);
    let plain = match code.filter(|_| cfg!(windows)) {
        Some(10061) => "Connection refused",
        Some(10054) => "Connection reset by peer",
        Some(10060) => "Connection timed out",
        Some(10065) => "No route to host",
        _ => return err.to_string(),
    };
    format!("{plain} (os error {})", code.unwrap_or(0))
}

/// How a failed request is retried.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetryClass {
    /// Outages, overload, dropped streams: retry with backoff for as long as
    /// the policy allows (unlimited by default).
    Transient,
    /// A bad sample (looping output, malformed tool JSON): a few fresh tries.
    Resample,
    /// Auth, missing model, malformed request: retrying cannot help.
    Fatal,
    /// The prompt is larger than the window: compact, then send again.
    Overflow,
}

impl ProviderError {
    pub fn retry_class(&self) -> RetryClass {
        match self {
            ProviderError::Http { retryable: true, .. } => RetryClass::Transient,
            ProviderError::Http { .. } => RetryClass::Fatal,
            ProviderError::Network(_) | ProviderError::Connect(_) | ProviderError::Stream(_) => RetryClass::Transient,
            ProviderError::Invalid(_) => RetryClass::Resample,
            ProviderError::Overflow { .. } => RetryClass::Overflow,
        }
    }

    fn retry_after(&self) -> Option<Duration> {
        match self {
            ProviderError::Http { retry_after, .. } => *retry_after,
            _ => None,
        }
    }

    /// Short, calm reason for the live status line.
    pub fn short_reason(&self) -> String {
        match self {
            ProviderError::Http { status: 429, .. } => "Rate limited".to_string(),
            ProviderError::Http { status: 529, .. } | ProviderError::Http { status: 503, .. } => {
                "Server overloaded".to_string()
            }
            ProviderError::Http { status, .. } if *status >= 500 => format!("Server error {status}"),
            ProviderError::Http { status, .. } => format!("HTTP {status}"),
            ProviderError::Network(text) => {
                let lower = text.to_ascii_lowercase();
                if lower.contains("timed out") || lower.contains("timeout") {
                    "Request timed out".to_string()
                } else if lower.contains("dns") || lower.contains("resolve") {
                    "Server unreachable (DNS)".to_string()
                } else {
                    "Connection lost".to_string()
                }
            }
            ProviderError::Connect(text) => {
                // `Can't reach 127.0.0.1:9 (connection refused)`.
                let friendly = crate::render::friendly_error(&format!("network error: {text}"));
                let lower = text.to_ascii_lowercase();
                if lower.contains("dns") || lower.contains("lookup") || lower.contains("resolve") {
                    match friendly.split_once(" (") {
                        Some((head, _)) => format!("{head} (DNS lookup failed)"),
                        None => format!("{friendly} (DNS lookup failed)"),
                    }
                } else {
                    friendly
                }
            }
            ProviderError::Stream(_) => "Connection lost".to_string(),
            ProviderError::Invalid(_) => "Malformed response".to_string(),
            ProviderError::Overflow { .. } => "Context window exceeded".to_string(),
        }
    }
}

/// Fail-fast guidance for errors that retrying cannot fix.
fn fatal_hint(status: u16) -> &'static str {
    match status {
        401 | 403 => " (check the API key and auth settings: `meccha doctor`)",
        404 => " (check the model name and base URL: `meccha doctor`)",
        413 => " (the request is too large for the server: lower context_window)",
        400 | 422 => " (the server rejected the request)",
        _ => "",
    }
}

/// Parse `Retry-After` (seconds or an HTTP date) or `retry-after-ms`.
fn parse_retry_after(headers: &HeaderMap) -> Option<Duration> {
    if let Some(ms) = headers
        .get("retry-after-ms")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<f64>().ok())
    {
        return Some(Duration::from_millis(ms.max(0.0) as u64));
    }
    let raw = headers.get(reqwest::header::RETRY_AFTER)?.to_str().ok()?.trim();
    if let Ok(secs) = raw.parse::<f64>() {
        return Some(Duration::from_millis((secs.max(0.0) * 1000.0) as u64));
    }
    let when = chrono::DateTime::parse_from_rfc2822(raw).ok()?;
    let delta = when.with_timezone(&chrono::Utc) - chrono::Utc::now();
    Some(Duration::from_millis(delta.num_milliseconds().max(0) as u64))
}

/// Retry behaviour for model requests.
#[derive(Clone, Copy, Debug)]
pub struct RetryPolicy {
    /// Transient retries before giving up; `None` retries until it works.
    pub max_retries: Option<u32>,
    /// How long one request may keep failing before giving up, counted from
    /// its first failure; `None` for as long as it takes. Set for one-shot
    /// runs, where nobody is there to stop the wait.
    pub max_retry_time: Option<Duration>,
    pub base_delay: Duration,
    pub max_delay: Duration,
    /// Fresh samples after a looping or malformed response.
    pub max_resamples: u32,
    /// How long to keep trying a provider this process has never reached
    /// (every attempt failed to connect). Once it has answered, outages are
    /// retried for as long as `max_retries` allows.
    pub unreached_grace: Duration,
    /// How long a reply may go without progress (no bytes at all, or only
    /// keep-alives) before it counts as a dropped connection.
    pub stall: Duration,
    /// The least time without a byte before a server that is known to give
    /// signs of life counts as gone (see [`silence`]).
    pub quiet: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_retries: None,
            max_retry_time: None,
            base_delay: Duration::from_secs(1),
            max_delay: Duration::from_secs(60),
            max_resamples: 2,
            unreached_grace: Duration::from_secs(300),
            stall: Duration::from_secs(STALL_TIMEOUT_SECS),
            quiet: Duration::from_secs(120),
        }
    }
}

/// The longest a server-requested `Retry-After` is honoured in one wait.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(15 * 60);

impl RetryPolicy {
    pub fn from_config(config: &ProviderConfig) -> Self {
        let env = std::env::var("MECCHA_MAX_RETRIES")
            .ok()
            .and_then(|v| v.trim().parse::<u32>().ok());
        let grace = std::env::var("MECCHA_CONNECT_GRACE")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .map(Duration::from_secs);
        Self {
            max_retries: env.or(config.max_retries),
            unreached_grace: grace.unwrap_or(Self::default().unreached_grace),
            stall: stall_timeout(),
            ..Self::default()
        }
    }

    /// Exponential backoff with jitter (between half and the full step),
    /// capped at `max_delay`. A server's `Retry-After` is a floor, never a
    /// licence to retry sooner than the backoff: a server that keeps
    /// answering 429 with `Retry-After: 0` (or a date in the past) must not
    /// be hammered in a tight loop for days.
    pub fn delay(&self, attempt: u32, retry_after: Option<Duration>) -> Duration {
        let backoff = self.backoff(attempt);
        match retry_after {
            Some(after) => after.max(backoff).min(MAX_RETRY_AFTER),
            None => backoff,
        }
    }

    fn backoff(&self, attempt: u32) -> Duration {
        let exp = attempt.saturating_sub(1).min(16);
        let step = self
            .base_delay
            .saturating_mul(1u32 << exp)
            .min(self.max_delay);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        // Cheap jitter source: mix the clock with the attempt number.
        let mixed = (nanos as u64 ^ (attempt as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)) % 1000;
        let half = step / 2;
        half + half.mul_f64(mixed as f64 / 1000.0)
    }
}

/// Base URLs that have answered at least once in this process (any HTTP
/// response counts): failing to connect to one of them is an outage to wait
/// out, not a misconfiguration.
static REACHED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

fn mark_reached(base_url: &str) {
    let mut reached = REACHED.lock().unwrap();
    if !reached.iter().any(|u| u == base_url) {
        reached.push(base_url.to_string());
    }
}

fn was_reached(base_url: &str) -> bool {
    REACHED.lock().unwrap().iter().any(|u| u == base_url)
}

/// `5m`, `90s`: a whole duration for a give-up message.
fn whole_duration(d: Duration) -> String {
    let secs = d.as_secs();
    if secs >= 60 && secs % 60 == 0 {
        format!("{}m", secs / 60)
    } else {
        format!("{secs}s")
    }
}

/// A retry about to happen, for live status ("Connection lost · retrying in 30s").
#[derive(Clone, Debug)]
pub struct RetryStatus {
    /// 1-based number of this retry.
    pub attempt: u32,
    pub max_retries: Option<u32>,
    pub delay: Duration,
    /// Short reason, e.g. "Connection lost" or "Rate limited".
    pub reason: String,
    /// Full error text.
    pub error: String,
    pub status: Option<u16>,
    /// Text or thinking had already streamed and is being thrown away.
    pub discarded_partial: bool,
}

pub type RetryCallback<'a> = &'a (dyn Fn(RetryStatus) + Send + Sync);

/// Seconds without a single byte from the server before a request counts as
/// stalled and is retried. Generous: a local server can spend many minutes
/// processing a huge prompt before the first token. `MECCHA_STALL_TIMEOUT`
/// (seconds) overrides it.
const STALL_TIMEOUT_SECS: u64 = 1800;

fn stall_timeout() -> Duration {
    let secs = std::env::var("MECCHA_STALL_TIMEOUT")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(STALL_TIMEOUT_SECS);
    Duration::from_secs(secs)
}

/// One try of a request, and what became known on the way.
#[derive(Default)]
struct Attempt {
    /// The fields Meccha added to the body.
    added: std::sync::Mutex<Vec<String>>,
    /// How often this request was given up on for the server's silence, and
    /// whether this try was too.
    gone: u32,
    silent: AtomicBool,
    /// Milliseconds until the server began to answer.
    waited: std::sync::atomic::AtomicU64,
    /// Bytes that were still to send when the request was whole, where the
    /// rest had gone ahead; else 0.
    rest: std::sync::atomic::AtomicUsize,
    /// What had arrived of the reply when the line broke.
    left: std::sync::Mutex<Option<LlmResponse>>,
}

/// What is kept of a reply whose line broke, ready to go on from: its calls
/// when the last is whole, else the long text, call or thought it broke off
/// in. `None` for so little that asking again is simpler.
fn worth_keeping(mut left: LlmResponse, inline_tags: &[(String, String)]) -> Option<LlmResponse> {
    if !inline_tags.is_empty() {
        left.content = think::split_inline(left.content, inline_tags);
    }
    loop {
        let calls = left.content.iter().filter(|b| matches!(b, Block::ToolUse { .. })).count();
        let thought = left.thought().trim().len();
        let ends = match left.content.last()? {
            Block::ToolUse { input, .. } if input.get(PARTIAL_ARGS_KEY).is_some() => LINE_BROKE,
            Block::ToolUse { input, .. } if input.get(INCOMPLETE_ARGS_KEY).is_none() && input.as_object().is_some_and(|i| !i.is_empty()) => "tool_use",
            Block::Text { text } if calls == 0 && text.trim().len().max(thought) > WORTH_KEEPING => LINE_BROKE,
            Block::Thinking { .. } if calls == 0 && thought > WORTH_KEEPING => LINE_BROKE,
            _ => {
                left.content.pop();
                continue;
            }
        };
        left.stop_reason = ends.to_string();
        return Some(left);
    }
}

pub struct ProviderClient {
    pub config: ProviderConfig,
    pub retry: RetryPolicy,
    client: Client,
    /// Model profiles for this endpoint and what this session learned
    /// about it (fields it refuses, including images: once refused they
    /// are sent as text naming them, so a text-only model keeps working
    /// after a tool showed it a picture). Shared by every copy.
    pub models: std::sync::Arc<crate::models::Registry>,
    /// Whether the server answers, shared the same way.
    pub reach: std::sync::Arc<reach::Reach>,
    /// What the work's next request begins with, already on its way.
    head_starts: std::sync::Arc<head_start::HeadStarts>,
}

impl ProviderClient {
    pub fn new(config: ProviderConfig) -> Result<Self> {
        let reach = std::sync::Arc::new(reach::Reach::default());
        let client = reach::lasting(Client::builder())
            .connector_layer(reach::Patience(reach.clone()))
            // Small writes go out at once and a pooled connection stays for the
            // next step of a long turn: the first byte of each reply arrives
            // without a handshake or a Nagle wait.
            .tcp_nodelay(true)
            .pool_idle_timeout(Duration::from_secs(300))
            // No total timeout: a slow local model may stream one long reply
            // for many minutes. A server that goes silent mid-request (no
            // bytes at all, not even SSE pings or the first token) for this
            // long is treated as a dropped connection and retried.
            .read_timeout(stall_timeout())
            .user_agent(format!("meccha/{}", crate::config::VERSION))
            .build()
            .context("building HTTP client")?;
        let retry = RetryPolicy::from_config(&config);
        let models = std::sync::Arc::new(crate::models::Registry::new(&config));
        Ok(Self { config, retry, client, models, reach, head_starts: Default::default() })
    }

    pub fn endpoint(&self) -> String {
        self.config.endpoint()
    }

    /// The same client (shared connection pool, same retry policy), for a
    /// runtime that differs only in its working directory.
    pub fn duplicate(&self) -> ProviderClient {
        Self {
            config: self.config.clone(),
            retry: self.retry.clone(),
            client: self.client.clone(),
            models: self.models.clone(),
            reach: self.reach.clone(),
            head_starts: self.head_starts.clone(),
        }
    }

    fn headers(&self) -> Result<HeaderMap> {
        let mut headers = HeaderMap::new();
        headers.insert(
            HeaderName::from_static("content-type"),
            HeaderValue::from_static("application/json"),
        );
        headers.insert(
            HeaderName::from_static("accept"),
            HeaderValue::from_static("text/event-stream, application/json"),
        );
        let auth_style = self.config.auth.as_deref().unwrap_or(match self.config.protocol {
            Protocol::Anthropic => "x-api-key",
            Protocol::Openai => "bearer",
        });
        if let Some(key) = self.config.resolved_api_key() {
            if !auth_style.eq_ignore_ascii_case("none") {
                if auth_style.eq_ignore_ascii_case("bearer") {
                    headers.insert(
                        HeaderName::from_static("authorization"),
                        HeaderValue::from_str(&format!("Bearer {key}"))
                            .context("invalid API key header value")?,
                    );
                } else if auth_style.eq_ignore_ascii_case("x-api-key")
                    || auth_style.eq_ignore_ascii_case("apikey")
                {
                    headers.insert(
                        HeaderName::from_static("x-api-key"),
                        HeaderValue::from_str(&key).context("invalid API key header value")?,
                    );
                }
            }
        }
        if self.config.protocol == Protocol::Anthropic {
            headers.insert(
                HeaderName::from_static("anthropic-version"),
                HeaderValue::from_static("2023-06-01"),
            );
        }
        for (key, value) in &self.config.headers {
            if let (Ok(name), Ok(val)) = (
                HeaderName::from_bytes(key.as_bytes()),
                HeaderValue::from_str(value),
            ) {
                headers.insert(name, val);
            }
        }
        Ok(headers)
    }

    /// Stream a chat completion. If the server ignores `stream: true`, a
    /// regular JSON response is accepted as a fallback. Transient failures
    /// are retried per the configured `RetryPolicy`.
    pub async fn stream(
        &self,
        req: &ChatRequest,
        on_delta: DeltaCallback<'_>,
    ) -> Result<LlmResponse> {
        self.stream_with_retry(req, on_delta, &|_| {}).await
    }

    /// `stream`, reporting each retry (and its wait) through `on_retry`.
    /// Outages, 429/5xx and streams cut off mid-response retry with
    /// exponential backoff (jittered, capped at a minute, `Retry-After`
    /// honoured) until `max_retries`, unlimited by default; a partial reply
    /// is discarded and requested again from scratch. Looping or malformed
    /// output gets a couple of fresh samples. Auth/4xx errors fail at once.
    /// Dropping the future (Esc) cancels a wait immediately.
    pub async fn stream_with_retry(
        &self,
        req: &ChatRequest,
        on_delta: DeltaCallback<'_>,
        on_retry: RetryCallback<'_>,
    ) -> Result<LlmResponse> {
        self.stream_with_options(req, CallOptions::default(), on_delta, on_retry).await
    }

    /// The resolved profile for this request's model.
    pub fn profile(&self, model: &str) -> std::sync::Arc<crate::models::Resolved> {
        self.models.resolve(model)
    }

    /// `stream_with_retry` for a lane (slot pinning, the cache monitor,
    /// side-call effort). A field Meccha added on its own that the server
    /// refuses is dropped and the request sent again at once (and the
    /// ledger remembers it); a prompt larger than the window comes back as
    /// [`ProviderError::Overflow`] for the caller to compact.
    pub fn stream_with_options<'a>(
        &'a self,
        req: &'a ChatRequest,
        opts: CallOptions,
        on_delta: DeltaCallback<'a>,
        on_retry: RetryCallback<'a>,
    ) -> BoxFuture<'a, Result<LlmResponse>> {
        use crate::swarm::order::{self, Need};
        Box::pin(async move {
            // Many at once: nobody stands in anybody's way.
            let room = || crate::swarm::room(&self.config, &req.model);
            if room().is_none() {
                return self.stream_with_options_unboxed(req, opts, on_delta, on_retry).await;
            }
            let (order, need) = (order::at(&self.config.base_url), opts.need());
            let mut firm = opts.firm;
            loop {
                let ticket = if opts.ticket == 0 { order::ticket() } else { opts.ticket };
                let place = order.enter(ticket, need, firm, || room().unwrap_or(order::Room::MANY)).await;
                tokio::select! {
                    biased;
                    reply = self.stream_with_options_unboxed(req, CallOptions { ticket, ..opts }, on_delta, on_retry) => {
                        place.is_over();
                        return reply;
                    }
                    _ = order.given_up(ticket), if opts.ticket == 0 || need == Need::Ahead => {}
                }
                // The connection is closed: the server has the place again.
                drop(place);
                if matches!(need, Need::Look | Need::Ahead) {
                    return Err(anyhow::Error::new(order::MadeWay));
                }
                firm |= need == Need::Aside;
            }
        })
    }

    async fn stream_with_options_unboxed(
        &self,
        req: &ChatRequest,
        opts: CallOptions,
        on_delta: DeltaCallback<'_>,
        on_retry: RetryCallback<'_>,
    ) -> Result<LlmResponse> {
        let policy = self.retry;
        let mut retries = 0u32;
        let mut resamples = 0u32;
        let mut refusals = 0u32;
        let mut doubted = Doubted { models: &self.models, keys: Vec::new() };
        let mut fewer = false;
        // When connecting first failed, while this provider has never answered.
        let mut unreached_since: Option<std::time::Instant> = None;
        // When this request first failed in a way that is retried.
        let mut failing_since: Option<std::time::Instant> = None;
        // How often its server was silent for too long.
        let mut gone = 0;
        let resolved = self.profile(&req.model);
        self.reach.begin();
        if opts.lane == Lane::Main {
            self.reach.read_out().await;
        }
        let _out = self.reach.takes(opts.lane);
        loop {
            let emitted = AtomicBool::new(false);
            let first_token: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
            // Most models write no inline reasoning tags: their text deltas
            // go straight through, with no lock and no Vec per delta.
            let inline_tags = &resolved.profile.reasoning.inline_tags;
            let inline_on = inline_tags.iter().any(|(open, close)| !open.is_empty() && !close.is_empty());
            let inline = std::sync::Mutex::new(if inline_on { Some(think::InlineThink::new(inline_tags)) } else { None });
            // A call was handed over: it may have run already.
            let called = AtomicBool::new(false);
            let parts = std::sync::Mutex::new(crate::models::calls::Parts::default());
            let tell = |delta: Delta| {
                parts.lock().unwrap().hears(&delta);
                on_delta(delta);
            };
            let wrapped = |delta: Delta| {
                let delta = match delta {
                    Delta::Reading(..) => return on_delta(delta),
                    Delta::Call(_) | Delta::Writing(_) if !opts.goes_on => return,
                    Delta::Call(so_far) if inline_on => Delta::Call(think::split_inline(so_far, inline_tags)),
                    Delta::Writing(so_far) if inline_on => Delta::Writing(think::split_inline(so_far, inline_tags)),
                    delta => delta,
                };
                if matches!(delta, Delta::Call(_) | Delta::Writing(_)) {
                    if !called.swap(true, Ordering::SeqCst) && opts.ticket != 0 {
                        crate::swarm::order::at(&self.config.base_url).holds(opts.ticket);
                    }
                    on_delta(delta);
                    return;
                }
                emitted.store(true, Ordering::SeqCst);
                first_token.lock().unwrap().get_or_insert_with(|| {
                    if opts.ticket != 0 {
                        crate::swarm::order::at(&self.config.base_url).speaks(opts.ticket);
                    }
                    std::time::Instant::now()
                });
                if !inline_on {
                    tell(delta);
                    return;
                }
                match delta {
                    Delta::Text(text) => {
                        for part in inline.lock().unwrap().as_mut().expect("inline reasoning").push(&text) {
                            tell(part);
                        }
                    }
                    other => tell(other),
                }
            };
            let attempt = Attempt { gone, ..Attempt::default() };
            let started = std::time::Instant::now();
            let result = match self.config.protocol {
                Protocol::Anthropic => self.stream_anthropic(req, opts, &attempt, &wrapped).await,
                Protocol::Openai => self.stream_openai(req, opts, &attempt, &wrapped).await,
            };
            if inline_on {
                for part in inline.lock().unwrap().as_mut().expect("inline reasoning").finish() {
                    tell(part);
                }
            }
            let err = match result {
                Ok(response) => {
                    // It was one of them, not their number.
                    if fewer && !doubted.keys.is_empty() {
                        self.models.allow(MANY_IMAGES, &req.model);
                    }
                    self.models.settle_pictures(&self.sent_pictures(req, &resolved), &std::mem::take(&mut doubted.keys));
                    crate::daemon::breaker::record(&self.config.base_url, Ok(()));
                    crate::swarm::answered(&self.config.base_url, false);
                    self.reach.clear();
                    let (first, parts) = (*first_token.lock().unwrap(), *parts.lock().unwrap());
                    return Ok(self.finish_response(req, opts, &resolved, response, started, first, parts, attempt.rest.load(Ordering::SeqCst)));
                }
                Err(err) => err,
            };
            let Some(perr) = err.downcast_ref::<ProviderError>() else {
                return Err(err);
            };
            crate::daemon::breaker::record(&self.config.base_url, Err(perr));
            gone += u32::from(attempt.silent.load(Ordering::SeqCst));
            // What had arrived is not asked for a second time.
            if opts.goes_on && (perr.retry_class() == RetryClass::Transient || called.load(Ordering::SeqCst)) {
                if let Some(kept) = attempt.left.lock().unwrap().take().and_then(|left| worth_keeping(left, &resolved.profile.reasoning.inline_tags)) {
                    return Ok(kept);
                }
            }
            // Nor is a call that may have run.
            if called.load(Ordering::SeqCst) {
                return Err(err);
            }
            if matches!(perr, ProviderError::Http { status: 429 | 529, .. }) {
                crate::swarm::answered(&self.config.base_url, true);
            }
            // The daemon parks agents on an outage instead of retrying.
            if crate::daemon::breaker::gate_open(&self.config.base_url) {
                return Err(err.context("the provider circuit is open (repeated outages)"));
            }
            if let ProviderError::Http { status: 400, body, .. } = perr {
                if self.drops_refused_thinking(body, req, &resolved) {
                    continue;
                }
            }
            if let ProviderError::Http { status, body, .. } = perr {
                if *status >= 400 && *status != 429 && *status != 401 && *status != 403 {
                    let errors = &resolved.profile.errors;
                    if let Some((limit, used)) = shape::overflow(body, &errors.overflow, &errors.overflow_numbers) {
                        self.models.observe(&req.model, |e| e.overflows += 1);
                        return Err(anyhow::Error::new(ProviderError::Overflow { limit, used, body: body.clone() }));
                    }
                }
                // A field Meccha added that this server does not take: drop
                // it for the rest of the session and send again.
                if matches!(status, 400 | 422) && refusals < 8 {
                    let candidates = attempt.added.lock().unwrap().clone();
                    // Not the wish, only this way to say it: the other way
                    // is next, and nothing is given up without a word.
                    if self.config.protocol == Protocol::Anthropic && shape::refused_thinking(body, &candidates) {
                        refusals += 1;
                        if let Some(form) = shape::refused_form(body, &candidates) {
                            self.models.reject(form, &req.model);
                        }
                        let refused = self.models.refused(&req.model, &resolved);
                        if shape::FORMS[..2].iter().all(|f| refused.contains(*f)) {
                            self.models.notice_once(&format!("refused:thinking:{}", req.model), format!("The server takes neither a number of tokens nor an effort for how much {} thinks: it decides that itself from now on.", req.model));
                        }
                        continue;
                    }
                    // With marks the system prompt is a list of blocks, which
                    // is what a server that wants plain text complains of.
                    let marks = || candidates.iter().find(|f| *f == CACHE_MARK && shape::refused_field(body, &["system".to_string()]).is_some()).cloned();
                    if let Some(field) = shape::refused_field(body, &candidates).or_else(marks) {
                        refusals += 1;
                        self.models.reject(&field, &req.model);
                        self.models.notice_once(
                            &format!("refused:{field}"),
                            format!("The server does not take `{field}`; it is left out from now on."),
                        );
                        continue;
                    }
                }
                // A server that knows only one type for each tool input
                // refuses every request with a tool that has more.
                if matches!(status, 400 | 422) && !self.models.is_rejected(MIXED_TYPES) && body.contains("type") && req.tools.iter().any(|t| shape::one_type(&t.input_schema) != t.input_schema) {
                    self.models.reject(MIXED_TYPES, &req.model);
                    continue;
                }
            }
            // Nothing it names explains it, or it names the pictures. That is
            // about those in this request, not about pictures: only a server
            // that says it takes none, and has taken none, gets none.
            if let ProviderError::Http { status: status @ (400 | 413 | 415 | 422), body, .. } = perr {
                let sent = self.sent_pictures(req, &resolved);
                // With more than the newest in it, it may have been too many.
                if sent.len() > FEW_IMAGES && !self.models.is_rejected(MANY_IMAGES) {
                    self.models.reject(MANY_IMAGES, &req.model);
                    fewer = true;
                    continue;
                }
                if !sent.is_empty() {
                    let why: String = body.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(200).collect();
                    self.models.notice_once(&format!("refused:images:{status}"), format!("The server refused a request with pictures ({status}: {why}); it was sent again without them."));
                    if takes_no_pictures(body) && !self.models.took_pictures() {
                        self.models.reject("images", &req.model);
                    } else {
                        doubted.keys.extend(self.models.refuse_pictures(&sent, names_pictures(body)));
                    }
                    continue;
                }
            }
            let class = perr.retry_class();
            if class == RetryClass::Overflow {
                return Err(err);
            }
            let status = match perr {
                ProviderError::Http { status, .. } => Some(*status),
                _ => None,
            };
            let failed = |attempt: u32, delay: Duration| RetryStatus {
                attempt,
                max_retries: policy.max_retries,
                delay,
                reason: perr.short_reason(),
                error: perr.to_string(),
                status,
                discarded_partial: emitted.load(Ordering::SeqCst),
            };
            let shut = matches!(perr, ProviderError::Connect(_)) || matches!(status, Some(401 | 403 | 404));
            if shut {
                self.reach.note(&req.model, failed(retries + 1, Duration::ZERO), true);
            }
            // A provider that has never answered in this process and still
            // cannot be connected to is most likely down or misconfigured:
            // keep trying for a bounded grace period, then say so. One that
            // answered before is in an outage, retried as long as allowed.
            if matches!(perr, ProviderError::Connect(_)) && !was_reached(&self.config.base_url) {
                let since = *unreached_since.get_or_insert_with(std::time::Instant::now);
                if since.elapsed() >= policy.unreached_grace {
                    return Err(err.context(format!(
                        "gave up after {} without ever reaching it",
                        whole_duration(policy.unreached_grace)
                    )));
                }
            } else {
                unreached_since = None;
            }
            let allowed = match class {
                RetryClass::Fatal | RetryClass::Overflow => false,
                RetryClass::Resample => resamples < policy.max_resamples,
                RetryClass::Transient => policy.max_retries.map(|max| retries < max).unwrap_or(true),
            };
            let mut left = None;
            if let (RetryClass::Transient, true, Some(limit)) = (class, allowed, policy.max_retry_time) {
                let rest = limit.saturating_sub(failing_since.get_or_insert_with(std::time::Instant::now).elapsed());
                if rest.is_zero() {
                    return Err(err.context(format!("gave up after {} of retries", whole_duration(limit))));
                }
                if let Some(after) = perr.retry_after().filter(|after| *after > rest) {
                    return Err(err.context(format!("the server asks to wait {}, past the {} of retries allowed", whole_duration(after), whole_duration(limit))));
                }
                left = Some(rest);
            }
            if !allowed {
                if let ProviderError::Http { status, .. } = perr {
                    if class == RetryClass::Fatal {
                        let hint = fatal_hint(*status);
                        return Err(err.context(format!("the provider refused the request{hint}")));
                    }
                }
                if retries > 0 {
                    return Err(err.context(format!("gave up after {retries} retries")));
                }
                return Err(err);
            }
            match class {
                RetryClass::Resample => {
                    resamples += 1;
                    self.models.observe(&req.model, |e| e.malformed += 1);
                }
                _ => retries += 1,
            }
            let attempt = retries + resamples;
            let delay = match class {
                RetryClass::Resample => Duration::from_millis(250),
                // The last attempt comes at the limit, not a backoff past it.
                _ => policy.delay(retries, perr.retry_after()).min(left.unwrap_or(Duration::MAX)),
            };
            let status = failed(attempt, delay);
            if !shut && class == RetryClass::Transient {
                self.reach.note(&req.model, status.clone(), false);
            }
            on_retry(status);
            tokio::time::sleep(delay).await;
        }
    }

    /// After a reply: inline reasoning split off (raw bytes kept), the
    /// cache monitor fed, and the measured speed recorded. `rest`: see
    /// [`Attempt::rest`].
    #[allow(clippy::too_many_arguments)]
    fn finish_response(
        &self,
        req: &ChatRequest,
        opts: CallOptions,
        resolved: &crate::models::Resolved,
        mut response: LlmResponse,
        started: std::time::Instant,
        first_token: Option<std::time::Instant>,
        parts: crate::models::calls::Parts,
        rest: usize,
    ) -> LlmResponse {
        let tags = &resolved.profile.reasoning.inline_tags;
        if !tags.is_empty() {
            response.content = think::split_inline(std::mem::take(&mut response.content), tags);
        }
        let total = started.elapsed();
        let wait = first_token.map_or(total, |first| first.duration_since(started));
        // Some servers hold a call back until it is whole: what it took them
        // to write it is no waiting, and says nothing of the line.
        let wait = if total - wait < ONE_PIECE {
            let writes = response.timings.as_ref().and_then(|t| t.generation_tps).or_else(|| self.models.pending(&req.model)?.generation_tps);
            let writing = writes.filter(|tps| *tps > 0.0).and_then(|tps| Duration::try_from_secs_f64(response.usage.output_tokens as f64 / tps).ok());
            wait.saturating_sub(writing.unwrap_or_default())
        } else {
            wait
        };
        let sent = self.sent_bytes(req, resolved);
        let mut call = crate::models::calls::Call::new(opts.lane, &req.model, wait, total, &response.usage).with(parts, first_token, self.sent_pictures(req, resolved).len(), sent);
        if rest > 0 {
            call.ahead_kb = sent.saturating_sub(rest) as u64 / 1000;
        }
        self.models.record_call(call);
        if opts.lane == Lane::Main {
            if !response.content.iter().any(|b| matches!(b, Block::ToolUse { .. })) {
                self.head_starts.let_go();
            }
            let usage = &response.usage;
            let prompt = usage.input_tokens + usage.cache_read_input_tokens + usage.cache_creation_input_tokens;
            self.models.cache_after(&req.model, usage.cache_read_input_tokens as usize, prompt as usize);
        }
        // What the server had to read, whether it kept it or not.
        let read = response.usage.input_tokens + response.usage.cache_creation_input_tokens;
        // The wait for a short new part is mostly the way there: it says how
        // fast the server reads at least, not how fast.
        let known = self.models.pending(&req.model).and_then(|seen| seen.prefill_tps);
        let short = read < 4096;
        // An answer that came in one piece hides how long it took to write;
        // only a short one still says something of the way.
        let told = total - wait >= Duration::from_millis(300) || response.usage.output_tokens <= 512;
        if short && told && matches!(opts.lane, Lane::Main | Lane::Agent) {
            let reading = known.map_or(0.0, |known| read as f64 / known);
            let server = &self.config.base_url;
            crate::tools::picture::waited(server, if rest > 0 { rest } else { sent }, (wait.as_secs_f64() - reading).max(0.0), wait.as_secs_f64());
            if let Some(rate) = crate::tools::picture::pace(server) {
                self.models.observe(&req.model, |e| e.record_line(rate));
            }
        }
        if response.timings.is_none() {
            let end = std::time::Instant::now();
            let generation = first_token.and_then(|first| {
                let secs = end.duration_since(first).as_secs_f64();
                (response.usage.output_tokens >= 16 && secs >= 0.3).then(|| response.usage.output_tokens as f64 / secs)
            });
            let prefill = first_token.and_then(|first| {
                let secs = first.duration_since(started).as_secs_f64();
                (read >= 256 && secs >= 0.05).then(|| read as f64 / secs)
            });
            if generation.is_some() || prefill.is_some() {
                response.timings = Some(Timings { generation_tps: generation, prefill_tps: prefill, from_server: false });
            }
        }
        if let Some(t) = &response.timings {
            if matches!(opts.lane, Lane::Main | Lane::Agent) {
                let (g, p) = (t.generation_tps, t.prefill_tps.filter(|p| t.from_server || !short || known.is_none_or(|known| *p > known)));
                self.models.observe(&req.model, |e| e.record_rate(g, p));
            }
        }
        response
    }

    /// About how many bytes this request took.
    fn sent_bytes(&self, req: &ChatRequest, resolved: &crate::models::Resolved) -> usize {
        let render = shape::Render::from_profile(resolved, &self.models, self.images_allowed());
        let said = unkept::filled(&req.messages, &self.config.base_url);
        let sent = attached_images(&said, &render).into_iter().zip(pictures(&said)).filter(|(sent, _)| *sent == Sight::Sent);
        sent_tokens(&req.system, &said, &render, self.config.protocol) * 4 + sent.map(|(_, data)| data.len()).sum::<usize>()
    }

    /// Characters of pictures every request carries that it would not after
    /// `drop_older_pictures`.
    pub fn older_pictures(&self, model: &str, messages: &[Message], keep: &Keep, small: usize) -> usize {
        let render = shape::Render::from_profile(&self.models.resolve(model), &self.models, self.images_allowed());
        let sent = attached_images(messages, &render);
        let Staying { first, .. } = staying(messages, render.image_tokens, keep, small);
        let last = last_with_pictures(messages);
        let (mut at, mut saved) = (0, 0);
        for (index, message) in messages.iter().enumerate() {
            let mut before: Option<&Block> = None;
            for block in &message.content {
                if let Block::Image { data, .. } = block {
                    at += 1;
                    if matches!(before, Some(Block::ToolResult { .. })) {
                        let left = if at <= first { 0 } else if Some(index) == last { data.len() } else { small };
                        saved += if sent[at - 1] == Sight::Sent { data.len().saturating_sub(left) } else { 0 };
                        continue;
                    }
                }
                before = Some(block);
            }
        }
        saved
    }

    /// Whether the pictures need more room than there is, and older ones can
    /// give way.
    pub fn pictures_overflow(&self, model: &str, messages: &[Message]) -> bool {
        let render = shape::Render::from_profile(&self.models.resolve(model), &self.models, self.images_allowed());
        render.images && overflow(messages, render.image_tokens)
    }

    /// Let older pictures go for good, the history being rewritten anyway.
    pub fn drop_older_pictures(&self, model: &str, messages: &mut [Message], keep: &Keep, small: usize) {
        let render = shape::Render::from_profile(&self.models.resolve(model), &self.models, self.images_allowed());
        drop_older_images(messages, render.image_tokens, keep, small);
    }

    /// The pictures that go out with this request as things stand.
    fn sent_pictures(&self, req: &ChatRequest, resolved: &crate::models::Resolved) -> Vec<u64> {
        let render = shape::Render::from_profile(resolved, &self.models, self.images_allowed());
        let said = unkept::filled(&req.messages, &self.config.base_url);
        let sent = attached_images(&said, &render).into_iter().zip(pictures(&said)).filter(|(sent, _)| *sent == Sight::Sent);
        let keys: Vec<u64> = sent.map(|(_, data)| picture_key(data)).collect();
        keys
    }

    pub(crate) fn images_allowed(&self) -> bool {
        !self.models.is_rejected("images")
    }

    /// Just before a request goes out: the cache monitor learns its prefix
    /// (main lane only), and `MECCHA_DEBUG_REQUESTS` gets a copy.
    fn before_send(&self, model: &str, opts: CallOptions, body: &Value) {
        if opts.lane == Lane::Main {
            self.models.cache_before(model, shape::prefix_units(body));
        }
    }

    pub async fn complete(&self, req: &ChatRequest) -> Result<LlmResponse> {
        self.stream(req, &|_| {}).await
    }

    /// The JSON body of a streaming request in the configured protocol.
    #[cfg(test)]
    pub(crate) fn request_body(&self, req: &ChatRequest) -> Value {
        let resolved = self.profile(&req.model);
        match self.config.protocol {
            Protocol::Anthropic => self.anthropic_body(req, CallOptions::default(), &resolved).0,
            Protocol::Openai => self.openai_body(req, CallOptions::default(), &resolved).0,
        }
    }

    /// The Anthropic body for `req` as the model's profile shapes it, and
    /// the fields Meccha added on its own (dropped again if refused).
    fn anthropic_body(&self, req: &ChatRequest, opts: CallOptions, resolved: &crate::models::Resolved) -> (Value, Vec<String>) {
        let render = shape::Render::from_profile(resolved, &self.models, self.images_allowed());
        let mut message_fields = Vec::new();
        let said = unkept::filled(&req.messages, &self.config.base_url);
        let messages = if self.config.context_stands_apart() {
            anthropic_messages_with(&said, &render, &mut message_fields)
        } else {
            anthropic_messages_with(&fold_turn_context(&said), &render, &mut message_fields)
        };
        let mut body = json!({
            "model": req.model,
            "max_tokens": req.max_tokens,
            "stream": true,
            "messages": messages,
        });
        let (system, native_tools) = shape::system_and_tools(req, &render);
        if !system.trim().is_empty() {
            body["system"] = json!(system);
        }
        // Anthropic's own API holds back each argument until it is whole: of a
        // file cut off at the output limit nothing would arrive.
        let as_written = self.models.probe_report().and_then(|p| Some(p.model_entry(&req.model)?.states)).unwrap_or(false) && !self.models.is_rejected(AS_WRITTEN);
        if native_tools {
            body["tools"] = Value::Array(
                req.tools
                    .iter()
                    .map(|t| {
                        let mut tool = json!({
                            "name": t.name,
                            "description": t.description,
                            "input_schema": if self.models.is_rejected(MIXED_TYPES) { shape::one_type(&t.input_schema) } else { t.input_schema.clone() },
                        });
                        if as_written {
                            tool[AS_WRITTEN] = json!(true);
                        }
                        tool
                    })
                    .collect(),
            );
        }
        let marked = self.config.prompt_cache() && !self.models.is_rejected(CACHE_MARK);
        if marked {
            add_cache_breakpoints(&mut body);
        }
        let effort = resolved.profile.effort.default;
        let mut fields = shape::shape_body(&mut body, Protocol::Anthropic, resolved, &self.models, &req.model, opts, req.temperature, native_tools, effort).fields;
        fields.extend(message_fields);
        fields.extend(marked.then(|| CACHE_MARK.to_string()));
        fields.extend((native_tools && as_written).then(|| AS_WRITTEN.to_string()));
        (body, fields)
    }

    /// The OpenAI-compatible body for `req`; see [`Self::anthropic_body`].
    fn openai_body(&self, req: &ChatRequest, opts: CallOptions, resolved: &crate::models::Resolved) -> (Value, Vec<String>) {
        let render = shape::Render::from_profile(resolved, &self.models, self.images_allowed());
        let (system, native_tools) = shape::system_and_tools(req, &render);
        let mut message_fields = Vec::new();
        let mut converted_messages: Vec<Value> = Vec::new();
        if !system.trim().is_empty() {
            converted_messages.push(json!({"role": "system", "content": system}));
        }
        let said = unkept::filled(&req.messages, &self.config.base_url);
        converted_messages.extend(openai_messages_with(&fold_turn_context(&said), &render, &mut message_fields));

        let mut body = json!({
            "model": req.model,
            "max_tokens": req.max_tokens,
            "stream": true,
            "messages": converted_messages,
        });
        if native_tools {
            body["tools"] = Value::Array(
                req.tools
                    .iter()
                    .map(|t| {
                        json!({
                            "type": "function",
                            "function": {
                                "name": t.name,
                                "description": t.description,
                                "parameters": if self.models.is_rejected(MIXED_TYPES) { shape::one_type(&t.input_schema) } else { t.input_schema.clone() },
                            }
                        })
                    })
                    .collect(),
            );
        }
        let effort = resolved.profile.effort.default;
        let mut fields = shape::shape_body(&mut body, Protocol::Openai, resolved, &self.models, &req.model, opts, req.temperature, native_tools, effort).fields;
        fields.extend(message_fields);
        (body, fields)
    }

    async fn send_stream_request(
        &self,
        url: &str,
        body: &Value,
        model: &str,
        lane: Lane,
        attempt: &Attempt,
    ) -> Result<reqwest::Response> {
        let headers = self.headers()?;
        let ahead = lane == Lane::Main && self.head_starts.helps(url);
        let (bytes, same) = if ahead { head_start::written(body)? } else { (serde_json::to_vec(body)?, 0) };
        let bytes = bytes::Bytes::from(bytes);
        let failed = |e: reqwest::Error| {
            if e.is_connect() {
                ProviderError::Connect(network_error_text(&e))
            } else {
                ProviderError::Network(network_error_text(&e))
            }
        };
        let post = |headers| self.client.post(url).headers(headers);
        let mut early = None;
        if let Some(start) = ahead.then(|| self.head_starts.take(url, &headers, &bytes)).flatten() {
            let rest = bytes.slice(start.sent()..);
            attempt.rest.store(rest.len(), Ordering::SeqCst);
            if self.reach.awaited() {
                self.reach.went_out();
            }
            early = self.answered(self.head_starts.finish(start, rest), attempt, || None).await?;
            if early.is_none() {
                attempt.rest.store(0, Ordering::SeqCst);
            }
        }
        let mut response = if let Some(response) = early {
            response
        } else if bytes.len() >= upload::LARGE {
            let (measured, pace) = upload::measured(bytes.clone());
            let response = self.answered(post(headers.clone()).body(measured).send(), attempt, || pace.last()).await?.map_err(failed)?;
            if let Some(rate) = pace.get() {
                crate::tools::picture::line(&self.config.base_url, rate);
                let rate = crate::tools::picture::pace(&self.config.base_url).unwrap_or(rate);
                self.models.observe(model, |e| e.record_line(rate));
            }
            response
        } else {
            let body = if self.reach.awaited() { upload::told(bytes.clone(), self.reach.clone()) } else { bytes.clone().into() };
            self.answered(post(headers.clone()).body(body).send(), attempt, || None).await?.map_err(failed)?
        };
        // A measured body cannot be sent on to another address by itself.
        if matches!(response.status().as_u16(), 307 | 308) {
            response = self.answered(post(headers.clone()).json(body).send(), attempt, || None).await?.map_err(failed)?;
        }
        mark_reached(&self.config.base_url);
        let status = response.status();
        if !status.is_success() {
            let code = status.as_u16();
            let retry_after = parse_retry_after(response.headers());
            let text = read_error_body(response).await;
            let body: String = text.chars().take(4000).collect();
            return Err(ProviderError::Http {
                status: code,
                body,
                retryable: http_status_is_transient(code),
                retry_after,
            }
            .into());
        }
        // The server has read this one; the line is free for what the next
        // one begins with.
        if ahead {
            let waited = Duration::from_millis(attempt.waited.load(Ordering::SeqCst));
            self.head_starts.begin(&self.client, url, &headers, bytes.slice(..same), waited);
        }
        Ok(response)
    }

    /// Send, and wait for the server to begin its answer: as long as it
    /// takes, unless this server is known to begin soon. `moved` is when the
    /// last of the request went out.
    async fn answered<T>(&self, sending: impl std::future::Future<Output = T>, attempt: &Attempt, moved: impl Fn() -> Option<std::time::Instant>) -> Result<T> {
        let began = std::time::Instant::now();
        let since = || moved().unwrap_or(began);
        let patience = self.models.signs().patience(silence::At::Before, self.retry.quiet, attempt.gone).unwrap_or(self.retry.stall);
        crate::pace::mark("sent");
        tokio::pin!(sending);
        loop {
            tokio::select! {
                biased;
                answer = &mut sending => {
                    attempt.waited.store(since().elapsed().as_millis() as u64, Ordering::SeqCst);
                    return Ok(answer);
                }
                _ = tokio::time::sleep_until((since() + patience).into()) => if since().elapsed() >= patience {
                    attempt.silent.store(true, Ordering::SeqCst);
                    return Err(silence::gone(patience).into());
                }
            }
        }
    }

    async fn stream_anthropic(
        &self,
        req: &ChatRequest,
        opts: CallOptions,
        attempt: &Attempt,
        on_delta: DeltaCallback<'_>,
    ) -> Result<LlmResponse> {
        let resolved = self.profile(&req.model);
        let (mut body, fields) = self.anthropic_body(req, opts, &resolved);
        let before = self.leave_out_moved_thinking(&mut body, &req.messages);
        *attempt.added.lock().unwrap() = fields;
        self.before_send(&req.model, opts, &body);
        let url = self.endpoint();
        let response = self.send_stream_request(&url, &body, &req.model, opts.lane, attempt).await?;
        let on_delta = &|delta: Delta| match delta {
            Delta::Call(mut so_far) => {
                note_what_it_followed(&mut so_far, before);
                on_delta(Delta::Call(so_far))
            }
            Delta::Writing(mut so_far) => {
                note_what_it_followed(&mut so_far, before);
                on_delta(Delta::Writing(so_far))
            }
            other => on_delta(other),
        };
        let mut reply = self.read_reply(response, AnthropicReply::new(&req.model, resolved.profile.calls.repair), None, &req.model, attempt, on_delta).await;
        if let Some(reply) = attempt.left.lock().unwrap().as_mut().or(reply.as_mut().ok()) {
            note_what_it_followed(&mut reply.content, before);
        }
        reply
    }

    async fn stream_openai(
        &self,
        req: &ChatRequest,
        opts: CallOptions,
        attempt: &Attempt,
        on_delta: DeltaCallback<'_>,
    ) -> Result<LlmResponse> {
        let resolved = self.profile(&req.model);
        let (body, fields) = self.openai_body(req, opts, &resolved);
        *attempt.added.lock().unwrap() = fields;
        let grammar = OpenAiReply::new(&req.model, resolved.profile.calls.repair);
        if resolved.profile.server.as_deref() == Some("ollama") && !self.models.is_rejected(ollama::NATIVE) {
            let root = probe::server_root(&self.config.base_url);
            let room = ollama::room(&format!("{root} {}", req.model), ollama::need(&body), resolved.profile.limits.window());
            let body = ollama::body(&body, room);
            self.before_send(&req.model, opts, &body);
            match self.send_stream_request(&format!("{root}/api/chat"), &body, &req.model, opts.lane, attempt).await {
                Ok(response) => return self.read_reply(response, grammar, Some(ollama::Lines::default()), &req.model, attempt, on_delta).await,
                // Also its answer for a model it does not have: the other
                // address says that then.
                Err(e) if matches!(e.downcast_ref::<ProviderError>(), Some(ProviderError::Http { status: 404 | 405, body, .. }) if !body.contains("model")) => {
                    self.models.reject(ollama::NATIVE, &req.model);
                    self.models.learn_window(&req.model, 4_096);
                }
                Err(e) => return Err(e),
            }
        }
        self.before_send(&req.model, opts, &body);
        let url = self.endpoint();
        let response = self.send_stream_request(&url, &body, &req.model, opts.lane, attempt).await?;
        self.read_reply(response, grammar, None, &req.model, attempt, on_delta).await
    }

    /// Read a reply: to its protocol's last event, or to the end of the
    /// body. A server that keeps the connection open without making progress
    /// (keep-alive comments or pings only, or bytes trickling in that never
    /// complete an event) for the stall timeout is treated like a dropped
    /// connection and retried: an agent left running for days must not hang
    /// on one wedged request. One that is known to give signs of life and
    /// gives none any more is gone much sooner (see [`silence`]).
    async fn read_reply<G: ReplyGrammar>(
        &self,
        response: reqwest::Response,
        grammar: G,
        mut lines: Option<ollama::Lines>,
        model: &str,
        attempt: &Attempt,
        on_delta: DeltaCallback<'_>,
    ) -> Result<LlmResponse> {
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let mut reader = ReplyReader::new(grammar, if lines.is_some() { "text/event-stream" } else { &content_type });
        let mut stream = response.bytes_stream();
        let stall = self.retry.stall;
        let mut deadline = tokio::time::Instant::now() + stall;
        let mut watch = silence::Watch::new(self.models.signs(), self.retry.quiet);
        watch.signs.longest_ms = watch.signs.longest_ms.max(attempt.waited.load(Ordering::SeqCst));
        let wrote = AtomicBool::new(false);
        let on_delta = &|delta: Delta| {
            if !matches!(delta, Delta::Reading(..)) {
                wrote.store(true, Ordering::SeqCst);
            }
            on_delta(delta)
        };
        let broke = loop {
            let patience = watch.signs.patience(watch.at, self.retry.quiet, attempt.gone);
            let gone = patience.map(|p| (watch.last + p, p)).filter(|(at, _)| *at < deadline);
            let next = match tokio::time::timeout_at(gone.map_or(deadline, |(at, _)| at), stream.next()).await {
                Ok(next) => next,
                Err(_) => {
                    attempt.silent.store(gone.is_some(), Ordering::SeqCst);
                    let made_none = || ProviderError::Network(format!("the server made no progress for {} (timed out)", whole_duration(stall)));
                    break Some(gone.map_or_else(made_none, |(_, p)| silence::gone(p)).into());
                }
            };
            let Some(chunk) = next else { break None };
            let chunk = match chunk {
                Ok(chunk) => chunk,
                Err(e) => break Some(ProviderError::Stream(network_error_text(&e)).into()),
            };
            let chunk = match &mut lines {
                Some(lines) => lines.feed(&chunk).into(),
                None => chunk,
            };
            let progress = match reader.feed(&chunk, on_delta) {
                Ok(progress) => progress,
                Err(err) => break Some(err),
            };
            watch.heard(tokio::time::Instant::now(), !progress && chunk.ends_with(b"\n"));
            if progress {
                deadline = tokio::time::Instant::now() + stall;
                watch.at = if wrote.load(Ordering::SeqCst) { silence::At::Within } else { silence::At::Begun };
            }
            if reader.ended() {
                // The turn goes on now: some servers close late or never,
                // and one that breaks the connection here loses nothing.
                // Reading on to the end of the body, off to the side, lets
                // the next request reuse the connection.
                tokio::spawn(tokio::time::timeout(BODY_END_GRACE, async move { while let Some(Ok(_)) = stream.next().await {} }));
                break None;
            }
        };
        self.models.note_signs(model, watch.signs);
        let lost = |err: &anyhow::Error| matches!(err.downcast_ref::<ProviderError>(), Some(ProviderError::Network(_) | ProviderError::Stream(_)));
        if let Some(err) = broke.filter(|err| !(reader.complete() && lost(err))) {
            *attempt.left.lock().unwrap() = reader.broken_off();
            return Err(err);
        }
        let rest = match &mut lines {
            Some(lines) => reader.feed(&lines.finish(), on_delta).map(drop),
            None => Ok(()),
        };
        if let Err(err) = rest.and_then(|_| reader.close(on_delta)) {
            *attempt.left.lock().unwrap() = reader.broken_off();
            return Err(err);
        }
        reader.finish(on_delta)
    }

    pub async fn list_models(&self) -> Result<ModelList> {
        let url = self.config.models_endpoint();
        let headers = self.headers()?;
        let response = self
            .client
            .get(&url)
            .headers(headers)
            .send()
            .await
            .map_err(|e| ProviderError::Network(network_error_text(&e)))?;
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(ProviderError::Http {
                status: status.as_u16(),
                body: text.chars().take(2000).collect(),
                retryable: false,
                retry_after: None,
            }
            .into());
        }
        let value: Value = serde_json::from_str(&text)
            .map_err(|e| anyhow!("model list was not JSON: {e}"))?;
        let server_version = crate::models::probe::server_version(&value);
        let mut models = Vec::new();
        if let Some(items) = value.get("data").and_then(|v| v.as_array()) {
            for item in items {
                let Some(id) = item
                    .get("id")
                    .or_else(|| item.get("name"))
                    .and_then(|v| v.as_str())
                else {
                    continue;
                };
                let context_window = item
                    .get("context_window")
                    .or_else(|| item.get("context_length"))
                    .or_else(|| item.get("max_context_length"))
                    .and_then(|v| v.as_u64())
                    .map(|v| v as usize);
                let max_output = item
                    .get("max_output_tokens")
                    .or_else(|| item.get("max_output"))
                    .and_then(|v| v.as_u64())
                    .map(|v| v as u32);
                models.push(ModelInfo {
                    id: id.to_string(),
                    owned_by: item
                        .get("owned_by")
                        .and_then(|v| v.as_str())
                        .map(str::to_string),
                    context_window,
                    max_output,
                });
            }
        }
        Ok(ModelList {
            models,
            server_version,
        })
    }
}

/// How long a body may take to end after its reply is complete before its
/// connection is dropped instead of reused.
const BODY_END_GRACE: Duration = Duration::from_secs(5);

/// The start of an error response's body: at most 64 KiB, read for at most
/// 30 seconds. A proxy's multi-megabyte error page, or one that trickles
/// in forever, must not hold up the retry.
async fn read_error_body(response: reqwest::Response) -> String {
    const CAP: usize = 64 * 1024;
    let mut body = Vec::new();
    let mut stream = response.bytes_stream();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while body.len() < CAP {
        match tokio::time::timeout_at(deadline, stream.next()).await {
            Ok(Some(Ok(chunk))) => body.extend_from_slice(&chunk),
            _ => break,
        }
    }
    body.truncate(CAP);
    unkept::told(&String::from_utf8_lossy(&body))
}

/// Statuses that mean "try again later": timeouts, conflicts, too-early,
/// rate limits, any server-side error (incl. 529 overloaded).
fn http_status_is_transient(code: u16) -> bool {
    matches!(code, 408 | 409 | 425 | 429) || code >= 500
}

fn merge_anthropic_usage(target: &mut Usage, value: &Value) {
    if let Some(v) = value.get("input_tokens").and_then(|v| v.as_u64()) {
        // message_start includes input; message_delta may repeat it. Keep max.
        target.input_tokens = target.input_tokens.max(v);
    }
    if let Some(v) = value.get("output_tokens").and_then(|v| v.as_u64()) {
        target.output_tokens = target.output_tokens.max(v);
    }
    if let Some(v) = value.get("cache_read_input_tokens").and_then(|v| v.as_u64()) {
        target.cache_read_input_tokens = target.cache_read_input_tokens.max(v);
    }
    if let Some(v) = value.get("cache_creation_input_tokens").and_then(|v| v.as_u64()) {
        target.cache_creation_input_tokens = target.cache_creation_input_tokens.max(v);
    }
}

const CACHE_MARK: &str = "cache_control";

/// Prompt-cache breakpoints on an Anthropic request body: the last tool,
/// the system prompt, the end of the newest message, and the end of the
/// message the request before this one ended with. A server looks back only
/// some twenty blocks from a breakpoint, and one step with many calls is
/// longer than that; the older mark is where the cache was written last. So
/// everything sent before is read back. These are the four breakpoints a
/// request may carry.
fn add_cache_breakpoints(body: &mut Value) {
    let mark = json!({"type": "ephemeral"});
    if let Some(last) = body.get_mut("tools").and_then(|t| t.as_array_mut()).and_then(|t| t.last_mut()) {
        last[CACHE_MARK] = mark.clone();
    }
    if let Some(system) = body.get("system").and_then(|s| s.as_str()).filter(|s| !s.trim().is_empty()).map(str::to_string) {
        body["system"] = json!([{"type": "text", "text": system, "cache_control": mark.clone()}]);
    }
    let Some(messages) = body.get_mut("messages").and_then(|m| m.as_array_mut()) else { return };
    let ends = messages.iter_mut().rev().enumerate().filter(|(i, m)| *i == 0 || m["role"] == "user").map(|(_, m)| m).take(2);
    for message in ends {
        let Some(blocks) = message.get_mut("content").and_then(|c| c.as_array_mut()) else { continue };
        // Thinking and empty text cannot carry a breakpoint.
        let target = blocks.iter_mut().rev().find(|b| match b["type"].as_str().unwrap_or("") {
            "thinking" | "redacted_thinking" => false,
            "text" => b["text"].as_str().is_some_and(|t| !t.trim().is_empty()),
            _ => true,
        });
        if let Some(block) = target {
            block[CACHE_MARK] = mark.clone();
        }
    }
}

/// OpenAI-style usage, stored the Anthropic way: `input_tokens` excludes
/// the prompt tokens served from the cache, which are counted separately
/// (OpenAI's `prompt_tokens` includes them, so summing would count them
/// twice). Cache hits come from `prompt_tokens_details.cached_tokens`, or
/// from llama.cpp's `timings.cache_n` where only that is reported.
fn merge_openai_usage(target: &mut Usage, value: &Value) {
    let cached = value
        .get("prompt_tokens_details")
        .and_then(|d| d.get("cached_tokens"))
        .and_then(|v| v.as_u64());
    if let Some(v) = value.get("prompt_tokens").and_then(|v| v.as_u64()) {
        let uncached = v.saturating_sub(cached.unwrap_or(0));
        target.input_tokens = target.input_tokens.max(uncached);
    }
    if let Some(v) = value.get("completion_tokens").and_then(|v| v.as_u64()) {
        target.output_tokens = target.output_tokens.max(v);
    }
    if let Some(v) = cached {
        target.cache_read_input_tokens = target.cache_read_input_tokens.max(v);
    }
}

/// llama.cpp's final-chunk `timings` (`prompt_n` evaluated, `cache_n`
/// reused from the cache), used when the usage object has no cache detail.
fn merge_llama_timings(target: &mut Usage, value: &Value) {
    let Some(timings) = value.get("timings") else { return };
    let (Some(cache_n), Some(prompt_n)) = (
        timings.get("cache_n").and_then(|v| v.as_u64()),
        timings.get("prompt_n").and_then(|v| v.as_u64()),
    ) else {
        return;
    };
    if target.cache_read_input_tokens == 0 && cache_n > 0 {
        target.cache_read_input_tokens = cache_n;
        target.input_tokens = prompt_n;
    }
}

fn parse_anthropic_message(value: &Value) -> Result<LlmResponse> {
    let parsed: Value = serde_json::from_value(value.clone())?;
    let mut content = Vec::new();
    if let Some(blocks) = parsed.get("content").and_then(|v| v.as_array()) {
        for block in blocks {
            match block.get("type").and_then(|v| v.as_str()).unwrap_or("") {
                "text" => {
                    let text = block.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    if !text.is_empty() {
                        content.push(Block::Text { text });
                    }
                }
                "thinking" => {
                    let thinking = block
                        .get("thinking")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let signature = block.get("signature").and_then(|v| v.as_str()).map(str::to_string);
                    if !thinking.is_empty() || signature.as_ref().is_some_and(|s| !s.is_empty()) {
                        content.push(Block::Thinking { thinking, signature, field: None, raw: None });
                    }
                }
                "tool_use" => {
                    let id = block.get("id").and_then(|v| v.as_str()).filter(|id| !id.is_empty()).map(str::to_string).unwrap_or_else(crate::models::ids::mint);
                    let name = block.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    let input = block.get("input").cloned().unwrap_or_else(|| json!({}));
                    content.push(Block::ToolUse { id, name, input });
                }
                _ => {}
            }
        }
    }
    let stop_reason = parsed
        .get("stop_reason")
        .and_then(|v| v.as_str())
        .unwrap_or("end_turn")
        .to_string();
    let usage = parsed
        .get("usage")
        .map(|u| {
            let mut usage = Usage::default();
            merge_anthropic_usage(&mut usage, u);
            usage
        })
        .unwrap_or_default();
    Ok(LlmResponse {
        content,
        stop_reason,
        usage,
        model: String::new(),
        timings: None,
    })
}

#[cfg(test)]
fn parse_openai_completion(value: &Value) -> Result<LlmResponse> {
    parse_openai_completion_with(value, true)
}

fn parse_openai_completion_with(value: &Value, repair: bool) -> Result<LlmResponse> {
    let Some(choice) = value.get("choices").and_then(|c| c.get(0)) else {
        return Err(ProviderError::Invalid("response has no choices".to_string()).into());
    };
    let message = choice.get("message").cloned().unwrap_or(Value::Null);
    let mut content = Vec::new();
    let mut reasoning = Reasoning::default();
    reasoning.absorb(&message);
    content.extend(reasoning.into_blocks());
    let cut_off = choice.get("finish_reason").and_then(|v| v.as_str()) == Some("length");
    if let Some(text) = message.get("content").and_then(|v| v.as_str()) {
        if !text.is_empty() {
            content.push(Block::Text {
                text: text.to_string(),
            });
        }
    }
    if let Some(calls) = message.get("tool_calls").and_then(|v| v.as_array()) {
        for (i, call) in calls.iter().enumerate() {
            let _ = i;
            let id = call
                .get("id")
                .and_then(|v| v.as_str())
                .filter(|id| !id.is_empty())
                .map(str::to_string)
                .unwrap_or_else(crate::models::ids::mint);
            let function = call.get("function").cloned().unwrap_or(Value::Null);
            let name = function
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let raw_args = function.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let input = match raw_args {
                Value::String(s) if s.trim().is_empty() => json!({}),
                Value::String(s) => tool_arguments(s.trim(), cut_off, repair),
                other => other,
            };
            content.push(Block::ToolUse { id, name, input });
        }
    }
    let stop_reason = match choice.get("finish_reason").and_then(|v| v.as_str()).unwrap_or("stop") {
        "tool_calls" | "function_call" => "tool_use",
        "length" => "max_tokens",
        "stop" => "end_turn",
        other => other,
    }
    .to_string();
    let mut usage = value
        .get("usage")
        .map(|u| {
            let mut usage = Usage::default();
            merge_openai_usage(&mut usage, u);
            usage
        })
        .unwrap_or_default();
    merge_llama_timings(&mut usage, value);
    Ok(LlmResponse {
        content,
        stop_reason,
        usage,
        model: String::new(),
        timings: None,
    })
}

/// Key marking a tool call whose arguments did not parse (most often cut off
/// by the output limit). The agent never runs such a call; it tells the
/// model what happened instead. Resampling would not help: the same long
/// reply would be cut off again.
pub const INCOMPLETE_ARGS_KEY: &str = "__meccha_incomplete_arguments";
/// The text itself of a call the output limit cut off, for the agent loop,
/// which takes it out again.
/// Asks for a call's arguments as they are written.
const AS_WRITTEN: &str = "eager_input_streaming";
/// More than this many bytes of a broken-off text, call or thought are kept.
const WORTH_KEEPING: usize = 400;
/// All of a reply within this time came at once.
const ONE_PIECE: Duration = Duration::from_millis(50);

pub const PARTIAL_ARGS_KEY: &str = "__meccha_partial_arguments";

/// A tool call's arguments: parsed as sent; else repaired from the common
/// slips (invalid escapes, fences, trailing commas…, marked so the agent
/// can count them); else, never run, a precise account of where the JSON
/// broke under [`INCOMPLETE_ARGS_KEY`] (or of the cut-off, when the output
/// limit ended it).
fn tool_arguments(raw: &str, cut_off: bool, repair: bool) -> Value {
    let mut value = crate::models::repair::parse_arguments(raw, cut_off, repair, INCOMPLETE_ARGS_KEY);
    if cut_off && raw.len() > WORTH_KEEPING && value.get(INCOMPLETE_ARGS_KEY).is_some() {
        value[PARTIAL_ARGS_KEY] = json!(raw);
    }
    value
}

/// Reasoning deltas of an OpenAI-style reply, by the field they came in:
/// a text field (`reasoning_content`, `reasoning`, `thinking`) and the
/// structured `reasoning_details` array, kept exactly as received.
#[derive(Clone, Default)]
struct Reasoning {
    text: String,
    field: Option<String>,
    details: Vec<Value>,
}

const REASONING_FIELDS: [&str; 3] = ["reasoning_content", "reasoning", "thinking"];

impl Reasoning {
    /// Take a delta (or a whole message); returns the text to show.
    fn absorb(&mut self, delta: &Value) -> Vec<String> {
        let mut shown = Vec::new();
        // One text field per reply: servers that send two (OpenRouter's
        // `reasoning` beside `reasoning_details`) repeat the same text.
        let field = self.field.clone().filter(|f| delta.get(f).and_then(Value::as_str).is_some()).or_else(|| {
            REASONING_FIELDS.iter().find(|f| delta.get(**f).and_then(Value::as_str).is_some_and(|s| !s.is_empty())).map(|f| f.to_string())
        });
        if let Some(field) = field {
            let part = delta.get(&field).and_then(Value::as_str).unwrap_or("");
            if !part.is_empty() {
                shown.push(part.to_string());
                self.text.push_str(part);
                self.field.get_or_insert(field);
            }
        }
        if let Some(details) = delta.get("reasoning_details").and_then(Value::as_array) {
            for detail in details {
                if self.field.is_none() {
                    if let Some(t) = detail.get("text").or_else(|| detail.get("summary")).and_then(Value::as_str) {
                        if !t.is_empty() {
                            shown.push(t.to_string());
                        }
                    }
                }
                self.details.push(detail.clone());
            }
        }
        shown
    }

    fn into_blocks(self) -> Vec<Block> {
        if !self.details.is_empty() {
            let thinking = if self.text.is_empty() {
                self.details.iter().filter_map(|d| d.get("text").or_else(|| d.get("summary")).and_then(Value::as_str)).collect::<Vec<_>>().join("")
            } else {
                self.text
            };
            return vec![Block::Thinking {
                thinking,
                signature: None,
                field: Some("reasoning_details".to_string()),
                raw: Some(Value::Array(merge_details(self.details))),
            }];
        }
        if self.text.is_empty() {
            return Vec::new();
        }
        vec![Block::Thinking { thinking: self.text, signature: None, field: self.field, raw: None }]
    }
}

/// Streamed `reasoning_details` arrive as fragments of the same entries
/// (by `index`): join their text fields so the replay is the whole entry.
fn merge_details(details: Vec<Value>) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for detail in details {
        let index = detail.get("index").cloned();
        let same = index.is_some() && out.last().is_some_and(|last| last.get("index") == index.as_ref() && last.get("type") == detail.get("type"));
        if !same {
            out.push(detail);
            continue;
        }
        let last = out.last_mut().unwrap();
        if let (Some(last), Some(next)) = (last.as_object_mut(), detail.as_object()) {
            for (key, value) in next {
                match (last.get_mut(key), value) {
                    (Some(Value::String(a)), Value::String(b)) if key != "type" && key != "format" && key != "id" => a.push_str(b),
                    (None, v) => {
                        last.insert(key.clone(), v.clone());
                    }
                    (Some(slot), v) if slot.is_null() => *slot = v.clone(),
                    _ => {}
                }
            }
        }
    }
    out
}

/// Opened what the checks of versions up to 0.15 said; older conversations
/// still hold them.
const OLD_CHECKS: [&str; 3] = ["<blind_judge>", "<held_against_the_best>", "<what_happened>"];

/// What the harness says while the work goes on: its turn context, a helper's
/// report, a decision about a held action. Nobody asked
/// anything new, so the reasoning so far still counts.
fn is_turn_context(block: &Block) -> bool {
    matches!(block, Block::Text { text } if text.starts_with(TURN_CONTEXT_OPEN) || OLD_CHECKS.iter().any(|open| text.starts_with(open)) || text.starts_with(crate::first_look::OPEN) || text.starts_with("<agent-report ") || text.starts_with(crate::agent::CUT_OFF_OPEN) || text.starts_with(crate::agent::BROKEN_OFF_OPEN) || text.starts_with(crate::agent::REPORT_OPEN) || text.starts_with(crate::agent::GO_ON_OPEN) || text.starts_with(crate::agent::ONLY_THOUGHT_OPEN) || crate::mission::is_notice(text))
}

/// A message of its own that holds only what the harness said. Meccha marks
/// what it writes ([`Message::from_meccha`]); a log from before the mark is
/// read by the tags. A prompt without a tag is a task, whoever wrote it.
fn only_harness(message: &Message) -> bool {
    let noted = |b: &Block| matches!(b, Block::Text { text } if text.starts_with('<') && !crate::compaction::is_compaction_instruction(text));
    let marked = message.said.as_deref() == Some("") && !message.content.is_empty() && message.content.iter().all(noted);
    message.role == "user" && (marked || (message.content.iter().any(is_turn_context) && message.content.iter().all(|b| is_turn_context(b) || matches!(b, Block::Image { .. }))))
}

fn has_results(message: &Message) -> bool {
    message.role == "user" && message.content.iter().any(|b| matches!(b, Block::ToolResult { .. }))
}

/// Whether the next reply is a step in the middle of work: the newest thing
/// in front of the model is what came of its calls, with no more behind it
/// than what the harness noted meanwhile.
pub fn after_a_result(messages: &[Message]) -> bool {
    messages.iter().rev().find(|m| !only_harness(m)).is_some_and(has_results)
}

/// `said` behind the last tool result in `message`.
fn say_in_result(message: &mut Message, said: Vec<Block>) {
    let Some(Block::ToolResult { content, .. }) = message.content.iter_mut().rev().find(|b| matches!(b, Block::ToolResult { .. })) else { return };
    for block in said {
        if let Block::Text { text } = block {
            content.push_str("\n\n");
            content.push_str(&text);
        }
    }
}

/// Turn context that came with tool results moved into the last of them.
/// Servers render messages through chat templates, and many treat any user
/// text after tool results as a new user query: they would drop the
/// reasoning of the tool loop in progress, which the model needs and which
/// the server's cache already holds, so every request would re-read the
/// loop. Inside the tool result it is not a new query. (With explicit cache
/// breakpoints it stays a separate block.)
fn fold_turn_context(messages: &[Message]) -> std::borrow::Cow<'_, [Message]> {
    let folds = |m: &Message| {
        m.content.iter().any(|b| matches!(b, Block::ToolResult { .. })) && m.content.iter().any(is_turn_context)
    };
    let follows = |i: usize| only_harness(&messages[i]) && has_results(&messages[i - 1]);
    if !messages.iter().any(folds) && !(1..messages.len()).any(follows) {
        return std::borrow::Cow::Borrowed(messages);
    }
    let mut out: Vec<Message> = Vec::with_capacity(messages.len());
    for message in messages {
        let mut message = message.clone();
        if only_harness(&message) && out.last().is_some_and(has_results) {
            let (said, more): (Vec<Block>, Vec<Block>) = message.content.into_iter().partition(|b| matches!(b, Block::Text { .. }));
            if let Some(last) = out.last_mut() {
                last.content.extend(more);
                say_in_result(last, said);
            }
            continue;
        }
        if folds(&message) {
            let (said, rest): (Vec<Block>, Vec<Block>) = std::mem::take(&mut message.content).into_iter().partition(is_turn_context);
            message.content = rest;
            say_in_result(&mut message, said);
        }
        out.push(message);
    }
    std::borrow::Cow::Owned(out)
}

/// Estimated tokens (chars/4) of `messages` as they are sent: the reasoning
/// the replay policy leaves out and the pictures no longer attached are not
/// counted. Follows [`anthropic_messages_with`] and [`openai_messages_with`].
fn sent_tokens(system: &str, messages: &[Message], render: &shape::Render, protocol: Protocol) -> usize {
    let loop_start = current_tool_loop_start(messages);
    let mut attach = attached_images(messages, render).into_iter();
    let shared = shared_signatures(messages);
    let mut chars = system.len();
    for (index, message) in messages.iter().enumerate() {
        let keep = render.keeps_reasoning(index, loop_start);
        for block in &message.content {
            chars += match block {
                Block::Thinking { field: Some(field), raw, .. } if field == think::INLINE_FIELD => {
                    raw.as_ref().and_then(Value::as_str).map_or(0, str::len)
                }
                Block::Thinking { .. } if !keep => 0,
                Block::Thinking { thinking, signature, field, raw } => match protocol {
                    Protocol::Anthropic if !stays_out(signature.as_deref(), render, &shared) => thinking.len(),
                    Protocol::Anthropic => 0,
                    Protocol::Openai => match field.as_deref().or(render.default_field.as_deref()).unwrap_or("reasoning_content") {
                        f if render.blocked_fields.iter().any(|b| b == f) => 0,
                        "reasoning_details" => raw.as_ref().map_or(0, crate::agent::json_len),
                        _ => thinking.len(),
                    },
                },
                Block::Image { source, data, .. } => match attach.next().unwrap_or(Sight::Never) {
                    Sight::Sent => crate::agent::block_chars(block),
                    sight => left_out(source, data, render, sight).len(),
                },
                other => crate::agent::block_chars(other),
            };
        }
    }
    chars / 4 + 1
}

impl ProviderClient {
    /// Estimated tokens (chars/4) of a request to `model`, counting what is
    /// really sent.
    pub fn estimate_sent(&self, model: &str, system: &str, messages: &[Message]) -> usize {
        let render = shape::Render::from_profile(&self.models.resolve(model), &self.models, self.images_allowed());
        sent_tokens(system, messages, &render, self.config.protocol)
    }
}

fn signatures(content: &[Block]) -> impl Iterator<Item = &str> {
    content.iter().filter_map(|b| match b {
        Block::Thinking { signature, .. } => signature.as_deref(),
        _ => None,
    })
}

/// Signatures that stand on more than one thought: a server that writes the
/// same on all of them binds none of them to a place.
fn shared_signatures(messages: &[Message]) -> std::collections::HashSet<&str> {
    let mut seen = std::collections::HashSet::new();
    messages.iter().flat_map(|m| signatures(&m.content)).filter(|s| !seen.insert(*s)).collect()
}

/// How a signature is remembered whose thought has something else before it
/// now. One the server refused is remembered as it is.
const MOVED: &str = "moved ";

/// Remembered of a server that refused a thought without a signature.
const UNSIGNED: &str = "";

/// Whether the thought with this signature stays out of the request.
fn stays_out(signature: Option<&str>, render: &shape::Render, shared: &std::collections::HashSet<&str>) -> bool {
    let Some(signature) = signature else { return !render.replay_unsigned || render.stale_thinking.contains(UNSIGNED) };
    render.stale_thinking.contains(signature) || !shared.contains(signature) && render.stale_thinking.contains(&format!("{MOVED}{signature}"))
}

/// What signed thinking followed, kept with it in the session.
const FOLLOWED: &str = "after";

/// Note in a reply's signed thinking what it followed.
fn note_what_it_followed(content: &mut [Block], before: u64) {
    for block in content {
        if let Block::Thinking { signature: Some(signature), raw: raw @ None, .. } = block {
            if !signature.is_empty() {
                *raw = Some(json!({FOLLOWED: before}));
            }
        }
    }
}

/// `before` and `part` of a request after it, cache marks aside.
fn hash_on(before: u64, part: &Value) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    let bare = part.get("cache_control").map(|_| {
        let mut part = part.clone();
        part.as_object_mut().map(|p| p.remove("cache_control"));
        part
    });
    (before, bare.as_ref().unwrap_or(part).to_string()).hash(&mut hasher);
    hasher.finish()
}

impl ProviderClient {
    /// Signed thinking can be bound to everything before it, so a server may
    /// refuse it once the history was rewritten (masked output, a dropped
    /// picture, a tool that joined the list). When the error points at a
    /// thinking block, what was sent so far is left out from now on; later
    /// thinking goes back as usual.
    fn drops_refused_thinking(&self, body: &str, req: &ChatRequest, resolved: &crate::models::Resolved) -> bool {
        if self.config.protocol != Protocol::Anthropic {
            return false;
        }
        let sent = anthropic_messages_with(&unkept::filled(&req.messages, &self.config.base_url), &shape::Render::from_profile(resolved, &self.models, self.images_allowed()), &mut Vec::new());
        let points_at_thinking = body.match_indices("messages.").any(|(at, prefix)| {
            let mut path = body[at + prefix.len()..].split(|c: char| c != '_' && !c.is_ascii_alphanumeric());
            let mut next = || path.next().unwrap_or("");
            let (message, content, block) = (next().parse::<usize>(), next(), next().parse::<usize>());
            match (message, content, block) {
                (Ok(message), "content", Ok(block)) => sent.get(message).is_some_and(|m| m["content"][block]["type"] == "thinking"),
                _ => false,
            }
        });
        points_at_thinking && self.models.drop_thinking(req.messages.iter().flat_map(|m| signatures(&m.content)).chain([UNSIGNED]).map(str::to_string).collect())
    }

    /// A signature holds for exactly what came before it: the system
    /// prompt, the tools and the messages as they were sent. Thinking that
    /// has something else before it now (cleared output, a resumed session)
    /// would be refused, so it is taken out of the request; not where one
    /// signature stands on several thoughts, which binds nothing. Returns
    /// what a reply to this request follows.
    fn leave_out_moved_thinking(&self, body: &mut Value, messages: &[Message]) -> u64 {
        let shared = shared_signatures(messages);
        let followed: HashMap<&str, u64> = messages
            .iter()
            .flat_map(|m| &m.content)
            .filter_map(|b| match b {
                Block::Thinking { signature: Some(signature), raw: Some(raw), .. } if !shared.contains(signature.as_str()) => Some((signature.as_str(), raw.get(FOLLOWED)?.as_u64()?)),
                _ => None,
            })
            .collect();
        let head = |part: Option<&Value>, before| part.and_then(Value::as_array).into_iter().flatten().fold(before, hash_on);
        let mut before = head(body.get("tools"), head(body.get("system"), body.get("system").filter(|s| s.is_string()).map_or(0, |s| hash_on(0, s))));
        let mut moved: Vec<String> = Vec::new();
        for message in body["messages"].as_array_mut().into_iter().flatten() {
            let role = message["role"].clone();
            let Some(content) = message["content"].as_array_mut() else { continue };
            content.retain(|block| {
                if block["type"] != "thinking" {
                    before = hash_on(hash_on(before, &role), block);
                    return true;
                }
                let signature = block["signature"].as_str().unwrap_or("");
                let stays = followed.get(signature).is_none_or(|then| *then == before);
                if !stays {
                    moved.push(format!("{MOVED}{signature}"));
                }
                stays
            });
        }
        if !moved.is_empty() {
            if let Some(messages) = body["messages"].as_array_mut() {
                messages.retain(|m| m["content"].as_array().is_none_or(|content| !content.is_empty()));
            }
            self.models.drop_thinking(moved);
        }
        before
    }

    /// The history is read again anyway: where the model's profile keeps
    /// reasoning only until then, drop that of the loops before this one.
    pub fn drop_older_reasoning(&self, model: &str, messages: &mut [Message]) {
        if self.models.resolve(model).profile.reasoning.replay != crate::models::Replay::UntilCompaction {
            return;
        }
        let current = current_tool_loop_start(messages);
        for message in &mut messages[..current] {
            // Written inline it is part of the text, and a message needs
            // something to say.
            let own = |b: &Block| matches!(b, Block::Thinking { field, .. } if field.as_deref() != Some(think::INLINE_FIELD));
            if !message.content.iter().all(own) {
                message.content.retain(|b| !own(b));
            }
        }
    }
}

/// Index of the first message of the current tool loop: just after the last
/// user message that is a real prompt (not only tool results).
fn current_tool_loop_start(messages: &[Message]) -> usize {
    (0..messages.len())
        // A tool's image is tool output, not a new request from the user;
        // nor is the harness's turn context, or what it noted between steps.
        .rfind(|&i| {
            let m = &messages[i];
            m.role == "user"
                && !(i > 0 && messages[i - 1].role == "user" && only_harness(m))
                && m.content.iter().any(|b| {
                    // Nor is the compaction instruction appended to the
                    // history: the summary request must replay exactly what
                    // the turns before it sent.
                    !matches!(b, Block::ToolResult { .. } | Block::Image { .. })
                        && !is_turn_context(b)
                        && !matches!(b, Block::Text { text } if crate::compaction::is_compaction_instruction(text))
                })
        })
        .map_or(0, |i| i + 1)
}

/// Messages in Anthropic form. Thinking is replayed in full to Anthropic's
/// own API, which uses it (and checks it), and to other servers until the
/// history is rewritten, unless their profile says `current_loop`: taking it
/// out earlier makes them read everything after it again.
#[cfg(test)]
fn anthropic_messages(messages: &[Message], replay_all_thinking: bool, images: bool) -> Vec<Value> {
    anthropic_messages_with(messages, &shape::Render::plain(replay_all_thinking, images), &mut Vec::new())
}

/// The names of the tools called in `messages`, by call id (text-mode
/// results name the tool they answer).
fn call_names(messages: &[Message]) -> HashMap<&str, &str> {
    messages
        .iter()
        .flat_map(|m| &m.content)
        .filter_map(|b| match b {
            Block::ToolUse { id, name, .. } => Some((id.as_str(), name.as_str())),
            _ => None,
        })
        .collect()
}

/// [`anthropic_messages`] as the profile renders it: the replay policy,
/// unsigned and inline reasoning, tool-call ids, text-mode calls.
fn anthropic_messages_with(messages: &[Message], render: &shape::Render, _fields: &mut Vec<String>) -> Vec<Value> {
    let loop_start = current_tool_loop_start(messages);
    let mut attach = attached_images(messages, render).into_iter();
    let names = if render.text_calls { call_names(messages) } else { HashMap::new() };
    let shared = shared_signatures(messages);
    let mut out = Vec::new();
    for (index, message) in messages.iter().enumerate() {
        let keep_thinking = render.keeps_reasoning(index, loop_start);
        let mut content: Vec<Value> = Vec::new();
        // Inline reasoning goes back as the text it came in, joined to the
        // text after it.
        let mut inline = String::new();
        let flush = |inline: &mut String, content: &mut Vec<Value>| {
            if !inline.is_empty() {
                content.push(json!({"type": "text", "text": std::mem::take(inline)}));
            }
        };
        let mut sent = false;
        for (place, block) in message.content.iter().enumerate() {
            match block {
                Block::Text { text } => {
                    if !inline.is_empty() {
                        content.push(json!({"type": "text", "text": std::mem::take(&mut inline) + text}));
                    } else if message.role == "assistant" || !text.is_empty() {
                        content.push(json!({"type": "text", "text": text}));
                    }
                }
                Block::Thinking { field: Some(field), raw: Some(Value::String(raw)), .. } if field == think::INLINE_FIELD => {
                    inline.push_str(raw);
                }
                Block::Thinking { signature: Some(sig), thinking, .. } if keep_thinking && !stays_out(Some(sig.as_str()), render, &shared) => {
                    flush(&mut inline, &mut content);
                    content.push(json!({"type": "thinking", "thinking": thinking, "signature": sig}));
                }
                Block::Thinking { signature: None, thinking, .. } if keep_thinking && !stays_out(None, render, &shared) => {
                    flush(&mut inline, &mut content);
                    content.push(json!({"type": "thinking", "thinking": thinking}));
                }
                Block::Thinking { .. } => {}
                Block::ToolUse { id, name, input } => {
                    flush(&mut inline, &mut content);
                    if render.text_calls {
                        content.push(json!({"type": "text", "text": crate::models::textmode::call_text(name, input)}));
                    } else {
                        content.push(json!({"type": "tool_use", "id": render.id(id), "name": name, "input": input}));
                    }
                }
                Block::ToolResult {
                    tool_use_id,
                    content: result,
                    is_error,
                } => {
                    sent = false;
                    if render.text_calls {
                        let name = names.get(tool_use_id.as_str()).copied();
                        content.push(json!({"type": "text", "text": crate::models::textmode::result_text(name, result, *is_error)}));
                        continue;
                    }
                    content.push(json!({
                        "type": "tool_result",
                        "tool_use_id": render.id(tool_use_id),
                        "content": result,
                        "is_error": is_error,
                    }));
                }
                Block::Image { media_type, data, source, .. } => {
                    let sight = attach.next().unwrap_or(Sight::Never);
                    sent |= sight == Sight::Sent;
                    let part = if sight == Sight::Sent {
                        json!({"type": "image", "source": {"type": "base64", "media_type": media_type, "data": data}})
                    } else {
                        if let Some(result) = content.last_mut().filter(|last| last["type"] == "tool_result" && !sent && !more_follow(message, place)) {
                            let text = if result["content"].is_string() { result.pointer_mut("/content") } else { result.pointer_mut("/content/0/text") };
                            says_not_below(text);
                        }
                        json!({"type": "text", "text": left_out(source, data, render, sight)})
                    };
                    // An image shown by a tool goes inside that tool's
                    // result, where every Anthropic-style server takes it.
                    match content.last_mut() {
                        Some(last) if last["type"] == "tool_result" => {
                            // Several may follow one result: the first makes the list.
                            if last["content"].is_string() {
                                let mut text = last["content"].take();
                                // Marked as an error it may hold text only:
                                // with a picture in it the words say it.
                                if last["is_error"] == true {
                                    last["is_error"] = json!(false);
                                    text = json!(format!("ERROR: {}", text.as_str().unwrap_or("")));
                                }
                                last["content"] = json!([{"type": "text", "text": text}]);
                            }
                            if let Some(parts) = last["content"].as_array_mut() {
                                parts.push(part);
                            }
                        }
                        _ => content.push(part),
                    }
                }
            }
        }
        flush(&mut inline, &mut content);
        if content.is_empty() {
            continue;
        }
        out.push(json!({"role": message.role, "content": content}));
    }
    out
}

#[cfg(test)]
fn openai_messages(messages: &[Message], images: bool) -> Vec<Value> {
    openai_messages_with(messages, &shape::Render { replay: crate::models::Replay::None, ..shape::Render::plain(false, images) }, &mut Vec::new())
}

/// Messages in OpenAI form, as the profile renders them. Reasoning goes
/// back in the field it arrived in (`reasoning_details` as the exact array
/// received, inline reasoning as the content bytes it came in), so the
/// server's chat template sees what it produced and its cache matches.
/// `fields` collects the message-level fields added (`message.<name>`), so
/// a server that refuses one can be retried without it.
fn openai_messages_with(messages: &[Message], render: &shape::Render, fields: &mut Vec<String>) -> Vec<Value> {
    let loop_start = current_tool_loop_start(messages);
    let mut attach = attached_images(messages, render).into_iter();
    let names = if render.text_calls { call_names(messages) } else { HashMap::new() };
    let mut out = Vec::new();
    for (index, message) in messages.iter().enumerate() {
        if message.role == "assistant" {
            let mut tool_calls = Vec::new();
            let mut call_texts: Vec<String> = Vec::new();
            let mut reasoning: Vec<(String, Value)> = Vec::new();
            let keep = render.keeps_reasoning(index, loop_start);
            for block in &message.content {
                match block {
                    Block::Thinking { field, raw, thinking, .. } if keep => {
                        let field = field.clone().or_else(|| render.default_field.clone()).unwrap_or_else(|| "reasoning_content".to_string());
                        if field == think::INLINE_FIELD || render.blocked_fields.contains(&field) {
                            continue;
                        }
                        let value = match (field.as_str(), raw) {
                            ("reasoning_details", Some(raw)) => raw.clone(),
                            ("reasoning_details", None) => continue,
                            _ => json!(thinking),
                        };
                        match reasoning.iter_mut().find(|(f, _)| *f == field) {
                            Some((_, Value::String(existing))) => existing.push_str(value.as_str().unwrap_or("")),
                            Some((_, Value::Array(existing))) => existing.extend(value.as_array().cloned().unwrap_or_default()),
                            Some(_) => {}
                            None => reasoning.push((field, value)),
                        }
                    }
                    Block::ToolUse { id, name, input } => {
                        if render.text_calls {
                            call_texts.push(crate::models::textmode::call_text(name, input));
                            continue;
                        }
                        tool_calls.push(json!({
                            "id": render.id(id),
                            "type": "function",
                            "function": {
                                "name": name,
                                "arguments": serde_json::to_string(input).unwrap_or_else(|_| "{}".to_string()),
                            }
                        }));
                    }
                    _ => {}
                }
            }
            let mut text = think::replay_content(&message.content);
            for call in call_texts {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(&call);
            }
            let mut rendered = if !tool_calls.is_empty() {
                json!({
                    "role": "assistant",
                    "content": if text.is_empty() { Value::Null } else { json!(text) },
                    "tool_calls": tool_calls,
                })
            } else if !text.is_empty() {
                json!({"role": "assistant", "content": text})
            } else if !reasoning.is_empty() {
                json!({"role": "assistant", "content": ""})
            } else {
                continue;
            };
            for (field, value) in reasoning {
                let key = format!("message.{field}");
                if !fields.contains(&key) {
                    fields.push(key);
                }
                rendered[field.as_str()] = value;
            }
            out.push(rendered);
        } else {
            let mut text_parts = Vec::new();
            let mut tool_results = Vec::new();
            // Tool messages carry only text: a tool's image follows the
            // results as a user message.
            let mut image_parts: Vec<Value> = Vec::new();
            let mut sent = false;
            for (place, block) in message.content.iter().enumerate() {
                match block {
                    Block::Text { text } => {
                        if !text.is_empty() {
                            text_parts.push(text.clone());
                        }
                    }
                    Block::ToolResult {
                        tool_use_id,
                        content,
                        is_error,
                    } => {
                        sent = false;
                        if render.text_calls {
                            let name = names.get(tool_use_id.as_str()).copied();
                            text_parts.push(crate::models::textmode::result_text(name, content, *is_error));
                            continue;
                        }
                        let content = if *is_error {
                            format!("ERROR: {content}")
                        } else {
                            content.clone()
                        };
                        tool_results.push(json!({
                            "role": "tool",
                            "tool_call_id": render.id(tool_use_id),
                            "content": content,
                        }));
                    }
                    Block::Image { media_type, data, source, .. } => {
                        let sight = attach.next().unwrap_or(Sight::Never);
                        sent |= sight == Sight::Sent;
                        if sight == Sight::Sent {
                            image_parts.push(json!({"type": "text", "text": format!("Image {source}:")}));
                            image_parts.push(json!({
                                "type": "image_url",
                                "image_url": {"url": format!("data:{media_type};base64,{data}")},
                            }));
                        } else {
                            if !sent && !more_follow(message, place) {
                                says_not_below(tool_results.last_mut().and_then(|r: &mut Value| r.pointer_mut("/content")));
                            }
                            image_parts.push(json!({"type": "text", "text": left_out(source, data, render, sight)}));
                        }
                    }
                    _ => {}
                }
            }
            out.extend(tool_results);
            if !image_parts.is_empty() {
                out.push(json!({"role": "user", "content": image_parts}));
            }
            if !text_parts.is_empty() {
                out.push(json!({"role": "user", "content": text_parts.join("\n\n")}));
            }
        }
    }
    shape::normalize_turns(out, render)
}

pub fn content_blocks_to_json(content: &[Block]) -> Vec<Value> {
    content
        .iter()
        .map(|block| serde_json::to_value(block).unwrap_or(Value::Null))
        .collect()
}

/// Extract a simple JSON object from a tool input, giving friendly errors.
pub fn input_object(input: &Value) -> Result<Map<String, Value>> {
    input
        .as_object()
        .cloned()
        .ok_or_else(|| anyhow!("tool input must be a JSON object"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock_server::{MockServer, Reply};
    use std::sync::Mutex as StdMutex;

    fn mock_client(url: &str) -> ProviderClient {
        let mut client = ProviderClient::new(ProviderConfig {
            protocol: Protocol::Anthropic,
            base_url: url.to_string(),
            auth: Some("none".into()),
            model: "mock".into(),
            ..ProviderConfig::default()
        })
        .unwrap();
        client.retry.base_delay = Duration::from_millis(5);
        client.retry.max_delay = Duration::from_millis(40);
        client
    }

    fn req() -> ChatRequest {
        ChatRequest::new("mock", "", vec![Message::user_text("hi")], vec![], 100)
    }

    async fn run(client: &ProviderClient) -> (Result<LlmResponse>, Vec<RetryStatus>, String) {
        let retries = StdMutex::new(Vec::new());
        let streamed = StdMutex::new(String::new());
        let result = client
            .stream_with_retry(
                &req(),
                &|d| {
                    if let Delta::Text(t) = d {
                        streamed.lock().unwrap().push_str(&t);
                    }
                },
                &|r| retries.lock().unwrap().push(r),
            )
            .await;
        (result, retries.into_inner().unwrap(), streamed.into_inner().unwrap())
    }

    fn status(code: u16, headers: Vec<(&str, &str)>) -> Reply {
        Reply::Status {
            code,
            headers: headers.into_iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            body: "{\"error\":{\"message\":\"nope\"}}".into(),
        }
    }

    /// The size estimate counts what goes over the wire: for every replay
    /// policy, adding reasoning or pictures changes it as much as the body.
    #[test]
    fn what_is_counted_is_what_is_sent() {
        use crate::models::Replay;
        let think = |signature: Option<&str>| Block::Thinking { thinking: "considering ".repeat(500), signature: signature.map(str::to_string), field: None, raw: None };
        let history = |thinking: bool, signature: Option<&str>| {
            let mut out = Vec::new();
            for i in 0..3 {
                out.push(Message::user_text(&format!("ask {i}")));
                let mut blocks = if thinking { vec![think(signature)] } else { vec![] };
                blocks.push(Block::ToolUse { id: format!("t{i}"), name: "Read".into(), input: json!({"file_path": "a"}) });
                out.push(Message::assistant_blocks(blocks));
                out.push(Message { role: "user".into(), content: vec![Block::ToolResult { tool_use_id: format!("t{i}"), content: "seen".into(), is_error: false }], said: None });
            }
            out
        };
        for replay in [Replay::None, Replay::CurrentLoop, Replay::All] {
            for unsigned in [false, true] {
                for signature in [None, Some("sig")] {
                    let render = shape::Render { replay, replay_unsigned: unsigned, ..shape::Render::plain(false, true) };
                    let (with, without) = (history(true, signature), history(false, signature));
                    let body = |m: &[Message], p: Protocol| match p {
                        Protocol::Anthropic => serde_json::to_string(&anthropic_messages_with(m, &render, &mut Vec::new())).unwrap().len() / 4,
                        Protocol::Openai => serde_json::to_string(&openai_messages_with(m, &render, &mut Vec::new())).unwrap().len() / 4,
                    };
                    for protocol in [Protocol::Anthropic, Protocol::Openai] {
                        let sent = body(&with, protocol) as i64 - body(&without, protocol) as i64;
                        let counted = sent_tokens("", &with, &render, protocol) as i64 - sent_tokens("", &without, &render, protocol) as i64;
                        assert!((sent - counted).abs() < 60, "{replay:?} unsigned {unsigned} {signature:?} {protocol:?}: sent {sent}, counted {counted}");
                    }
                }
            }
        }
    }

    #[test]
    fn sampling_is_never_left_to_a_possibly_greedy_server_default() {
        let local = ProviderConfig { base_url: "http://10.0.0.5:8000".into(), ..ProviderConfig::default() };
        assert_eq!(local.sampling(), (Some(crate::config::DEFAULT_TEMPERATURE), Some(crate::config::DEFAULT_TOP_P)));
        let tuned = ProviderConfig { temperature: Some(0.3), ..local.clone() };
        assert_eq!(tuned.sampling().0, Some(0.3));
        let hosted = ProviderConfig { base_url: "https://api.anthropic.com".into(), ..ProviderConfig::default() };
        assert_eq!(hosted.sampling(), (None, None));
        assert!(ProviderConfig { base_url: "https://api.openai.com/v1".into(), ..ProviderConfig::default() }.is_first_party());
        assert!(!ProviderConfig { base_url: "https://api.anthropic.com.evil.example".into(), ..ProviderConfig::default() }.is_first_party());
    }

    #[test]
    fn what_the_harness_says_meanwhile_does_not_end_the_tool_loop() {
        let result = |id: &str| Message::user_blocks(vec![Block::ToolResult { tool_use_id: id.into(), content: "done".into(), is_error: false }]);
        let messages = vec![Message::user_text("make a lamp"), result("a"), Message::user_text("<blind_judge>\ntoo dark\n</blind_judge>".to_string()), result("b")];
        assert_eq!(current_tool_loop_start(&messages), 1);
        let sent = fold_turn_context(&messages);
        assert_eq!(sent.len(), 3);
        assert!(matches!(&sent[1].content[..], [Block::ToolResult { content, .. }] if content.contains("too dark")));
        assert_eq!(current_tool_loop_start(&[Message::user_text("a"), result("a"), Message::user_text("now blue")]), 3);
    }

    /// Whatever its tag is: Meccha knows what it wrote itself.
    #[test]
    fn a_note_between_two_steps_is_no_new_prompt() {
        let result = |id: &str| Message::user_blocks(vec![Block::ToolResult { tool_use_id: id.into(), content: "done".into(), is_error: false }]);
        let call = |id: &str| Message::assistant_blocks(vec![Block::ToolUse { id: id.into(), name: "Bash".into(), input: json!({}) }]);
        let note = |text: &str| Message::from_meccha(text);
        let mut messages = vec![Message::from_person("make a lamp", "make a lamp"), call("a"), result("a"), note("<others_join>\nh1 draws it\n</others_join>"), note("<it_stands>\nIs it done?\n</it_stands>")];
        assert!(after_a_result(&messages) && after_a_result(&messages[..3]) && !after_a_result(&messages[..1]));
        assert_eq!(current_tool_loop_start(&messages), 1);
        let sent = fold_turn_context(&messages).into_owned();
        assert_eq!(sent.len(), 3);
        assert!(matches!(&sent[2].content[..], [Block::ToolResult { content, .. }] if content == "done\n\n<others_join>\nh1 draws it\n</others_join>\n\n<it_stands>\nIs it done?\n</it_stands>"), "{:?}", sent[2]);
        // What the person says is one, and so is a task, or what comes after an answer.
        for (last, start) in [(Message::from_person("<steer>\nblue\n</steer>", "blue"), 6), (note("Go on with the mission."), 6)] {
            messages.push(last);
            assert!(!after_a_result(&messages));
            assert_eq!(current_tool_loop_start(&messages), start);
            assert_eq!(fold_turn_context(&messages).len(), 4);
            messages.pop();
        }
        messages.extend([Message::assistant_text("It hangs."), note("<work_left>\nThe shade is missing.\n</work_left>")]);
        assert!(!after_a_result(&messages));
        assert_eq!((current_tool_loop_start(&messages), fold_turn_context(&messages).len()), (7, 5));
    }

    #[test]
    fn only_the_current_tool_loop_replays_thinking_to_other_servers() {
        let think = |t: &str| Block::Thinking { thinking: t.into(), signature: Some("sig".into()), field: None, raw: None };
        let messages = vec![
            Message::user_text("first task"),
            Message::assistant_blocks(vec![think("old reasoning"), Block::Text { text: "done".into() }]),
            Message::user_text("second task"),
            Message::assistant_blocks(vec![
                think("current reasoning"),
                Block::ToolUse { id: "t1".into(), name: "Bash".into(), input: json!({"command": "ls"}) },
            ]),
            Message::user_blocks(vec![Block::ToolResult { tool_use_id: "t1".into(), content: "a".into(), is_error: false }]),
        ];
        let rendered = serde_json::to_string(&anthropic_messages(&messages, false, true)).unwrap();
        assert!(!rendered.contains("old reasoning") && rendered.contains("current reasoning"), "{rendered}");
        let all = serde_json::to_string(&anthropic_messages(&messages, true, true)).unwrap();
        assert!(all.contains("old reasoning") && all.contains("current reasoning"));
    }

    #[tokio::test]
    async fn transient_failures_retry_until_the_server_answers() {
        let server = MockServer::start(vec![
            Reply::Hangup,
            status(503, vec![]),
            status(529, vec![]),
            Reply::Hangup,
            status(500, vec![]),
            Reply::Text("back".into()),
        ])
        .await;
        let (result, retries, _) = run(&mock_client(&server.url)).await;
        assert_eq!(result.unwrap().text(), "back");
        assert_eq!(retries.len(), 5);
        assert_eq!(retries.iter().map(|r| r.attempt).collect::<Vec<_>>(), vec![1, 2, 3, 4, 5]);
        assert_eq!(retries[1].reason, "Server overloaded");
        assert!(retries.iter().all(|r| r.delay <= Duration::from_millis(40)));
    }

    #[tokio::test]
    async fn a_stream_cut_off_midway_is_discarded_and_retried() {
        let server = MockServer::start(vec![
            Reply::DropMidStream("half an ans".into()),
            Reply::Text("whole answer".into()),
        ])
        .await;
        let (result, retries, streamed) = run(&mock_client(&server.url)).await;
        let response = result.unwrap();
        assert_eq!(response.text(), "whole answer");
        assert_eq!(response.stop_reason, "end_turn");
        assert_eq!(retries.len(), 1);
        assert!(retries[0].discarded_partial);
        assert_eq!(retries[0].reason, "Connection lost");
        // The renderer saw the partial text, then the retry, then the reply.
        assert_eq!(streamed, "half an answhole answer");
    }

    #[tokio::test]
    async fn rate_limits_honour_retry_after() {
        let server = MockServer::start(vec![
            status(429, vec![("retry-after", "1")]),
            Reply::Text("ok".into()),
        ])
        .await;
        let started = std::time::Instant::now();
        let (result, retries, _) = run(&mock_client(&server.url)).await;
        assert_eq!(result.unwrap().text(), "ok");
        assert_eq!(retries[0].reason, "Rate limited");
        assert_eq!(retries[0].delay, Duration::from_secs(1));
        assert!(started.elapsed() >= Duration::from_millis(950));
    }

    #[tokio::test]
    async fn auth_and_request_errors_fail_fast_with_a_hint() {
        for (code, hint) in [(401, "API key"), (404, "model name"), (400, "rejected")] {
            let server = MockServer::start(vec![status(code, vec![]), Reply::Text("never".into())]).await;
            let (result, retries, _) = run(&mock_client(&server.url)).await;
            let err = format!("{:#}", result.unwrap_err());
            assert!(retries.is_empty(), "{code} must not retry");
            assert!(err.contains(hint), "{err}");
            assert!(err.contains(&format!("HTTP {code}")), "{err}");
            assert_eq!(server.hits.load(Ordering::SeqCst), 1);
        }
    }

    #[tokio::test]
    async fn a_time_limit_gives_up_and_says_how_long_it_tried() {
        let server = MockServer::start((0..200).map(|_| status(500, vec![])).collect()).await;
        let mut client = mock_client(&server.url);
        client.retry.max_retry_time = Some(Duration::from_millis(200));
        let started = std::time::Instant::now();
        let (result, retries, _) = run(&client).await;
        let err = format!("{:#}", result.unwrap_err());
        assert!(err.contains("gave up after") && err.contains("of retries") && err.contains("HTTP 500"), "{err}");
        assert!(retries.len() >= 2, "{}", retries.len());
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[tokio::test]
    async fn a_retry_cap_gives_up_with_a_clear_error() {
        let server = MockServer::start(vec![Reply::Hangup]).await;
        let mut client = mock_client(&server.url);
        client.retry.max_retries = Some(3);
        let (result, retries, _) = run(&client).await;
        assert_eq!(retries.len(), 3);
        assert!(format!("{:#}", result.unwrap_err()).contains("gave up after 3 retries"));
        assert_eq!(server.hits.load(Ordering::SeqCst), 4);
    }

    /// A server or proxy that never closes the connection used to cost the
    /// whole stall timeout, after which the finished reply was thrown away
    /// and asked for again.
    #[tokio::test]
    async fn a_reply_is_over_at_its_last_event_not_when_the_connection_closes() {
        let anthropic = "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"whole\"}}\n\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":7}}\n\ndata: {\"type\":\"message_stop\"}\n\n";
        // The usage chunk comes after the finish reason and still counts.
        let openai = "data: {\"choices\":[{\"delta\":{\"content\":\"whole\"},\"finish_reason\":\"stop\"}]}\n\ndata: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":7}}\n\ndata: [DONE]\n\n";
        for (protocol, body) in [(Protocol::Anthropic, anthropic), (Protocol::Openai, openai)] {
            let server = MockServer::start(vec![Reply::Trickle {
                content_type: "text/event-stream".into(),
                head: body.as_bytes().to_vec(),
                piece: b": keep-alive\n\n".to_vec(),
                every: Duration::from_millis(50),
            }])
            .await;
            let mut client = mock_client(&server.url);
            client.config.protocol = protocol;
            client.retry.stall = Duration::from_secs(2);
            client.retry.max_retries = Some(0);
            let (result, retries, _) = run(&client).await;
            let reply = result.unwrap();
            assert_eq!((reply.text().as_str(), reply.usage.output_tokens, retries.len()), ("whole", 7, 0));
        }
    }

    /// Going on at the last event must not cost the connection: the rest of
    /// the body is read aside, and a later request finds it in the pool.
    #[test]
    fn writing_a_call_that_comes_in_one_piece_is_no_waiting() {
        let client = mock_client("http://127.0.0.1:9");
        let started = std::time::Instant::now().checked_sub(Duration::from_secs(2)).unwrap();
        let waited = |first: std::time::Instant| {
            let usage = Usage { output_tokens: 150, ..Usage::default() };
            let timings = Some(Timings { generation_tps: Some(100.0), prefill_tps: None, from_server: true });
            let reply = LlmResponse { content: Vec::new(), stop_reason: "tool_use".into(), usage, model: "mock".into(), timings };
            let before = client.models.call_totals().wait_ms;
            client.finish_response(&req(), CallOptions::lane(Lane::Main), &client.profile("mock"), reply, started, Some(first), Default::default(), 0);
            client.models.call_totals().wait_ms - before
        };
        let held_back = waited(std::time::Instant::now());
        assert!((400..1_500).contains(&held_back), "{held_back}");
        assert_eq!(waited(started + Duration::from_millis(700)), 700, "it was heard from its first word on");
    }

    #[tokio::test]
    async fn the_connection_is_reused_after_a_reply_whose_body_ended_later() {
        let listener = crate::mock_server::listener();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let reused = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let seen = reused.clone();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let seen = seen.clone();
                tokio::spawn(async move {
                    let mut served = 0;
                    while read_one_request(&mut stream).await {
                        served += 1;
                        seen.fetch_or(served > 1, Ordering::SeqCst);
                        let event = "data: {\"type\":\"message_stop\"}\n\n";
                        let head = format!("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n{:x}\r\n{event}\r\n", event.len());
                        tokio::io::AsyncWriteExt::write_all(&mut stream, head.as_bytes()).await.unwrap();
                        tokio::time::sleep(Duration::from_millis(5)).await;
                        let _ = tokio::io::AsyncWriteExt::write_all(&mut stream, b"0\r\n\r\n").await;
                    }
                });
            }
        });
        let client = mock_client(&url);
        // The end of a body arrives in its own time, so ask until a request
        // came in over a connection that had served one.
        tokio::time::timeout(Duration::from_secs(30), async {
            while !reused.load(Ordering::SeqCst) {
                run(&client).await.0.unwrap();
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("no connection was ever reused");
    }

    /// Read one HTTP request with a Content-Length body; false at the end.
    async fn read_one_request(stream: &mut tokio::net::TcpStream) -> bool {
        let mut got = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            if let Some(at) = got.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&got[..at]).to_ascii_lowercase();
                let len: usize = head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|v| v.trim().parse().ok()).unwrap_or(0);
                if got.len() >= at + 4 + len {
                    return true;
                }
            }
            match tokio::io::AsyncReadExt::read(stream, &mut chunk).await {
                Ok(n) if n > 0 => got.extend_from_slice(&chunk[..n]),
                _ => return false,
            }
        }
    }

    #[tokio::test]
    async fn a_dead_port_retries_then_recovers_when_a_server_comes_back() {
        // Nothing listens at first; a server starts there after a few failed
        // attempts.
        let port = crate::mock_server::DeadPort::reserve();
        let addr = port.addr;
        let client = mock_client(&format!("http://{addr}"));
        // Revive only after the client has really retried twice, so the test
        // does not depend on how fast a loaded machine schedules the retries.
        let attempts = std::sync::Arc::new(tokio::sync::Notify::new());
        let seen = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let revive_signal = attempts.clone();
        let revive = tokio::spawn(async move {
            revive_signal.notified().await;
            let listener = port.revive();
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 65536];
            let _ = tokio::io::AsyncReadExt::read(&mut stream, &mut buf).await;
            let body = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{}}\n\nevent: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"alive\"}}\n\nevent: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";
            let out = format!("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n{body}");
            tokio::io::AsyncWriteExt::write_all(&mut stream, out.as_bytes()).await.unwrap();
        });
        let retries = StdMutex::new(Vec::new());
        let result = client
            .stream_with_retry(&req(), &|_| {}, &|r| {
                retries.lock().unwrap().push(r);
                if seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1 == 2 {
                    attempts.notify_one();
                }
            })
            .await;
        let retries = retries.into_inner().unwrap();
        revive.await.unwrap();
        assert_eq!(result.unwrap().text(), "alive");
        assert!(retries.len() >= 2, "{}", retries.len());
        // Refused from the start: the server was never reached, not lost.
        let host = addr.to_string();
        assert!(
            retries.iter().all(|r| r.reason == format!("Can't reach {host} (connection refused)")),
            "{:?}",
            retries[0]
        );
    }

    #[tokio::test]
    async fn a_provider_never_reached_gives_up_after_the_grace_period() {
        let port = crate::mock_server::DeadPort::reserve();
        let addr = port.addr;
        // Another test's server may have answered on this port before.
        REACHED.lock().unwrap().retain(|url| !url.contains(&addr.to_string()));
        let mut client = mock_client(&format!("http://{addr}"));
        client.retry.unreached_grace = Duration::from_millis(150);
        let (result, retries, _) = run(&client).await;
        assert!(!retries.is_empty());
        let err = format!("{:#}", result.unwrap_err());
        assert!(err.contains("without ever reaching it"), "{err}");
        assert!(
            crate::render::friendly_error(&err).starts_with(&format!("Can't reach {addr} (connection refused) · gave up")),
            "{}",
            crate::render::friendly_error(&err)
        );
    }

    #[tokio::test]
    async fn a_provider_that_answered_before_keeps_retrying_an_outage() {
        // It answered once (an error status counts), then went away: the
        // grace period no longer applies.
        let port = crate::mock_server::DeadPort::reserve();
        let addr = port.addr;
        mark_reached(&format!("http://{addr}"));
        let mut client = mock_client(&format!("http://{addr}"));
        client.retry.unreached_grace = Duration::from_millis(1);
        client.retry.max_retries = Some(6);
        let (result, retries, _) = run(&client).await;
        assert_eq!(retries.len(), 6);
        assert!(format!("{:#}", result.unwrap_err()).contains("gave up after 6 retries"));
    }

    #[test]
    fn backoff_grows_exponentially_with_jitter_and_caps_at_a_minute() {
        let policy = RetryPolicy::default();
        for attempt in 1..40 {
            let d = policy.delay(attempt, None);
            let step = Duration::from_secs(1u64 << (attempt - 1).min(6)).min(Duration::from_secs(60));
            assert!(d >= step / 2 && d <= step, "attempt {attempt}: {d:?}");
        }
        assert_eq!(policy.delay(3, Some(Duration::from_secs(7))), Duration::from_secs(7));
        assert_eq!(policy.delay(3, Some(Duration::from_secs(99_999))), MAX_RETRY_AFTER);
        let mut headers = HeaderMap::new();
        headers.insert("retry-after", HeaderValue::from_static("12"));
        assert_eq!(parse_retry_after(&headers), Some(Duration::from_secs(12)));
        headers.insert("retry-after-ms", HeaderValue::from_static("250"));
        assert_eq!(parse_retry_after(&headers), Some(Duration::from_millis(250)));
    }


    #[test]
    fn sse_decoder_handles_split_chunks_and_crlf() {
        let mut decoder = SseDecoder::default();
        let mut events = Vec::new();
        events.extend(decoder.push(b"event: message\r\ndata: {\"a\":"));
        events.extend(decoder.push(b"1}\r\n\r\ndata: [DONE]\n\n"));
        assert_eq!(events, vec!["{\"a\":1}".to_string(), "[DONE]".to_string()]);
    }

    #[test]
    fn anthropic_tool_result_conversion() {
        let messages = vec![Message::user_blocks(vec![
            Block::ToolResult {
                tool_use_id: "toolu_1".to_string(),
                content: "ok".to_string(),
                is_error: false,
            },
            Block::Text {
                text: "continue".to_string(),
            },
        ])];
        let converted = anthropic_messages(&messages, true, true);
        let content = converted[0]["content"].as_array().unwrap();
        assert_eq!(content[0]["type"], "tool_result");
        assert_eq!(content[1]["type"], "text");
    }

    fn image(source: &str) -> Block {
        Block::Image { media_type: "image/png".into(), data: "AAAA".into(), source: source.into(), width: 8, height: 8 }
    }

    fn read_with_image(id: &str, source: &str) -> Vec<Message> {
        vec![
            Message::assistant_blocks(vec![Block::ToolUse { id: id.into(), name: "Read".into(), input: json!({"file_path": source}) }]),
            Message::user_blocks(vec![
                Block::ToolResult { tool_use_id: id.into(), content: format!("{source}: PNG image"), is_error: false },
                image(source),
            ]),
        ]
    }

    /// Pictures of `side` pixels each way, looked at one after the other.
    fn looks(count: usize, side: u32) -> Vec<Message> {
        let mut messages: Vec<Message> = (0..count).flat_map(|i| read_with_image(&format!("t{i}"), &format!("r{i}.png"))).collect();
        for block in messages.iter_mut().flat_map(|m| &mut m.content) {
            match block {
                Block::Image { width, height, .. } => (*width, *height) = (side, side),
                Block::ToolResult { content, .. } => *content = format!("{content}. {}", crate::tools::fs_tools::IMAGE_ATTACHED),
                _ => {}
            }
        }
        messages
    }

    /// As sent to a model with this window, in both forms.
    fn sent_with(messages: &[Message], window: usize) -> [String; 2] {
        let render = shape::Render { image_tokens: window / 4, replay: crate::models::Replay::None, ..shape::Render::plain(false, true) };
        [json!(anthropic_messages_with(messages, &render, &mut Vec::new())).to_string(), json!(openai_messages_with(messages, &render, &mut Vec::new())).to_string()]
    }

    #[test]
    fn pictures_stay_while_they_fit_the_window_and_go_several_at_once() {
        // 1,365 tokens each: how many a window holds, and how often in forty
        // looks the server has to read again.
        for (window, most, breaks) in [(200_000, 36, 1), (32_000, 5, 12), (1_000_000, 40, 0)] {
            let (mut held, mut cuts) = (0, 0);
            for count in 2..=40 {
                let (before, now) = (sent_with(&looks(count - 1, 1_012), window), sent_with(&looks(count, 1_012), window));
                let attached = now[0].matches("\"AAAA\"").count();
                assert_eq!(attached, now[1].matches("base64,AAAA").count());
                // The one just come is there, and what is there was not put away.
                assert!(attached >= 1 && now[0].matches("You saw this picture").count() == count - attached, "{window} {count}: {attached}");
                // Nothing says "below" where there is nothing below.
                assert_eq!((0..2).map(|i| now[i].matches("is attached below").count()).collect::<Vec<_>>(), [attached; 2]);
                held = held.max(attached);
                if !(0..2).all(|i| now[i].starts_with(before[i].trim_end_matches(']'))) {
                    assert!(attached <= most / 2 + 1, "{window} {count}: {attached} left");
                    cuts += 1;
                }
            }
            assert!(held == most && cuts <= breaks, "{window}: {held} held, {cuts} cuts");
        }
        // More than twenty go only where none is larger than servers take then.
        assert_eq!(sent_with(&looks(17, 2_048), 10_000_000)[0].matches("\"AAAA\"").count(), 8);
        assert_eq!(sent_with(&looks(40, 1_990), 10_000_000)[0].matches("\"AAAA\"").count(), 40);
    }

    #[test]
    fn a_picture_made_smaller_says_by_how_much() {
        let came = "Image a.png. Shown at 768x380.";
        let once = format!("{came}\n{}", larger("a [1].png", (768, 380), (576, 285)));
        assert!(once.contains("(a [1].png) larger, 768x380; now it is 576x285, and a point here times 1.33 "), "{once}");
        // Smaller once more: still by the size it came in, and said once.
        assert_eq!(without_larger(&once, "a [1].png"), (came.to_string(), Some((768, 380))));
        // Of another picture it says nothing.
        assert_eq!(without_larger(&once, "b.png"), (once.clone(), None));
    }

    /// One result may bring several pictures.
    #[test]
    fn several_pictures_of_one_result_get_smaller_and_go_like_single_ones() {
        use crate::tools::fs_tools::IMAGE_ATTACHED;
        let sheet = image::RgbImage::from_fn(1_400, 1_050, |x, y| if (x / 9 + y / 14) % 5 == 0 && y % 40 < 24 { image::Rgb([30, 30, 30]) } else { image::Rgb([250, 248, 242]) });
        let mut png = std::io::Cursor::new(Vec::new());
        sheet.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let data = crate::tools::fs_tools::base64(&png.into_inner());
        let picture = |source: String| Block::Image { media_type: "image/png".into(), data: data.clone(), source, width: 1_400, height: 1_050 };
        let mut messages = vec![Message::assistant_blocks(vec![Block::ToolUse { id: "b".into(), name: "browser".into(), input: json!({}) }])];
        let mut content = vec![Block::ToolResult { tool_use_id: "b".into(), content: format!("Six. {IMAGE_ATTACHED}"), is_error: false }];
        content.extend((0..6).map(|i| picture(format!("b{i}.png"))));
        messages.push(Message::user_blocks(content));
        messages.extend(looks(1, 8));
        let said = |messages: &[Message]| if let Block::ToolResult { content, .. } = &messages[1].content[0] { content.clone() } else { String::new() };
        drop_older_images(&mut messages, 12_000, &Keep::Most, usize::MAX);
        let widths: Vec<u32> = messages[1].content.iter().filter_map(|b| if let Block::Image { width, .. } = b { Some(*width) } else { None }).collect();
        assert!(widths.len() == 6 && widths.iter().all(|w| *w < 1_400), "{widths:?}");
        assert!((0..6).all(|i| said(&messages).matches(&larger_opens(&format!("b{i}.png"))).count() == 1), "{}", said(&messages));
        // Some go: the text still says that pictures follow, and of which not.
        drop_older_images(&mut messages, 3_000, &Keep::Most, usize::MAX);
        let (left, text) = (pictures(&messages[1..2]).count(), said(&messages));
        assert!((1..6).contains(&left) && text.contains(IMAGE_ATTACHED), "{left} {text}");
        assert_eq!((text.matches("It was put away").count(), text.matches("larger, ").count()), (6 - left, left), "{text}");
        for sent in sent_with(&messages, 200_000) {
            assert!(sent.contains(IMAGE_ATTACHED), "{sent}");
        }
        // All go, and nothing is said to be below.
        drop_older_images(&mut messages, 50_000, &Keep::Few(1), usize::MAX);
        drop_older_images(&mut messages, 100, &Keep::Most, usize::MAX);
        let text = said(&messages);
        assert_eq!((pictures(&messages[1..2]).count(), text.matches("It was put away").count()), (0, 6), "{text}");
        assert!(!text.contains(IMAGE_ATTACHED) && !text.contains("larger, "), "{text}");
    }

    /// What an agent does before each request: older pictures get smaller
    /// first, so a small window holds many more of them.
    #[test]
    fn a_small_window_keeps_older_pictures_smaller_before_any_goes() {
        let sheet = image::RgbImage::from_fn(1_400, 1_050, |x, y| if (x / 9 + y / 14) % 5 == 0 && y % 40 < 24 { image::Rgb([30, 30, 30]) } else { image::Rgb([250, 248, 242]) });
        let mut png = std::io::Cursor::new(Vec::new());
        sheet.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let data = crate::tools::fs_tools::base64(&png.into_inner());
        for (window, most_rewrites, whole_run) in [(32_000, 5, 12), (64_000, 2, 12), (200_000, 0, 12)] {
            let (mut messages, mut rewrites) = (Vec::new(), 0);
            for i in 0..whole_run {
                let mut look = looks(1, 8);
                if let Block::Image { data: d, width, height, source, .. } = &mut look[1].content[1] {
                    (*d, *width, *height, *source) = (data.clone(), 1_400, 1_050, format!("{i}.png"));
                }
                messages.extend(look);
                if overflow(&messages, window / 4) {
                    drop_older_images(&mut messages, window / 4, &Keep::Most, usize::MAX);
                    rewrites += 1;
                }
                assert!(!overflow(&messages, window / 4), "{window} {i}");
                let sizes: Vec<u32> = messages.iter().flat_map(|m| &m.content).filter_map(|b| if let Block::Image { width, .. } = b { Some(*width) } else { None }).collect();
                assert_eq!(sizes.last(), Some(&1_400), "what just came is whole");
                assert_eq!(sent_with(&messages, window)[0].matches("\"type\":\"image\"").count(), sizes.len());
            }
            let left = pictures(&messages).count();
            assert!(rewrites <= most_rewrites && left >= [8, 12][usize::from(window > 32_000)], "{window}: {rewrites} rewrites, {left} left");
        }
    }

    #[test]
    fn what_came_together_is_seen_together_and_what_did_not_fit_is_said() {
        let many = |count: usize| {
            let mut messages = looks(20, 1_012);
            messages.push(Message::assistant_blocks((0..count).map(|i| Block::ToolUse { id: format!("m{i}"), name: "Read".into(), input: json!({}) }).collect()));
            let one = |i: usize| [Block::ToolResult { tool_use_id: format!("m{i}"), content: "PNG image".into(), is_error: false }, Block::Image { media_type: "image/png".into(), data: "BBBB".into(), source: format!("m{i}.png"), width: 1_012, height: 1_012 }];
            messages.push(Message::user_blocks((0..count).flat_map(one).collect()));
            messages
        };
        let sent = sent_with(&many(30), 200_000)[0].clone();
        assert_eq!((sent.matches("\"BBBB\"").count(), sent.matches("you have not seen it").count()), (30, 0));
        let sent = sent_with(&many(50), 200_000)[0].clone();
        assert_eq!((sent.matches("\"BBBB\"").count(), sent.matches("you have not seen it").count()), (36, 14));
        assert!(sent.matches("You saw this picture").count() == 20 && sent.contains("(m13.png) did not fit") && !sent.contains("(m14.png) did not fit"));
        // It stays said when the work goes on.
        let mut later = many(50);
        later.extend(read_with_image("z", "z.png"));
        assert_eq!(sent_with(&later, 200_000)[0].matches("you have not seen it").count(), 14);
        // A history rewritten before the answer keeps what just came.
        let mut rewritten = many(9);
        drop_older_images(&mut rewritten, 50_000, &Keep::Few(1), usize::MAX);
        assert_eq!(pictures(&rewritten).filter(|d| *d == "BBBB").count(), 9);
        assert_eq!(pictures(&rewritten).count(), 9);
    }

    #[test]
    fn a_tools_image_rides_in_its_result_and_the_opening_one_stays() {
        for count in [5, 16, 60] {
            let mut messages = vec![Message::user_blocks(vec![Block::Text { text: "like this".into() }, image("goal.png")])];
            messages.extend(looks(count, 1_012));
            assert!(sent_with(&messages, 32_000)[0].starts_with(&json!(anthropic_messages(&messages[..1], false, true)).to_string()[..80]), "{count}");
        }
        // The history is read again anyway: there is room for the next ones.
        let mut rewritten = looks(80, 1_012);
        drop_older_images(&mut rewritten, 50_000, &Keep::Most, usize::MAX);
        assert_eq!(pictures(&rewritten).count(), 72);
        assert!(matches!(&rewritten[1].content[..], [Block::ToolResult { content, .. }] if content.contains("You saw this picture (r0.png)") && !content.contains("below")));

        let messages = looks(6, 1_012);
        let render = shape::Render { image_tokens: 8_000, ..shape::Render::plain(false, true) };
        let converted = anthropic_messages_with(&messages, &render, &mut Vec::new());
        let oldest = &converted[1]["content"][0];
        assert_eq!(oldest["type"], "tool_result");
        assert_eq!(oldest["content"][0]["text"], "r0.png: PNG image.");
        assert!(oldest["content"][1]["text"].as_str().unwrap().contains("You saw this picture (r0.png)"), "{oldest}");
        let newest = &converted[converted.len() - 1]["content"][0];
        assert_eq!(newest["content"][1]["type"], "image");
        assert_eq!(newest["content"][1]["source"]["data"], "AAAA");
        assert_eq!(converted.len(), messages.len());

        let openai = openai_messages(&messages, true);
        let last = openai.last().unwrap();
        assert_eq!(last["role"], "user");
        assert_eq!(last["content"][1]["image_url"]["url"], "data:image/png;base64,AAAA");
        assert_eq!(openai[openai.len() - 2]["role"], "tool");

        // A server without vision gets text naming the images instead.
        let text_only = serde_json::to_string(&anthropic_messages(&messages, false, false)).unwrap();
        assert!(!text_only.contains("AAAA") && text_only.contains("does not accept images"), "{text_only}");
        assert!(!serde_json::to_string(&openai_messages(&messages, false)).unwrap().contains("image_url"));
    }

    #[test]
    fn a_tools_image_does_not_end_the_tool_loop_so_its_thinking_is_still_replayed() {
        let mut messages = vec![
            Message::user_text("render a tower"),
            Message::assistant_blocks(vec![
                Block::Thinking { thinking: "plan the render".into(), signature: Some("s".into()), field: None, raw: None },
                Block::ToolUse { id: "t0".into(), name: "Bash".into(), input: json!({"command": "blender -b"}) },
            ]),
            Message::user_blocks(vec![Block::ToolResult { tool_use_id: "t0".into(), content: "done".into(), is_error: false }]),
        ];
        messages.extend(read_with_image("t1", "render.png"));
        let sent = serde_json::to_string(&anthropic_messages(&messages, false, true)).unwrap();
        assert!(sent.contains("plan the render"), "{sent}");
    }

    #[tokio::test]
    async fn a_server_refusing_images_gets_them_as_text_from_then_on() {
        let refused = Reply::Status { code: 400, headers: vec![], body: r#"{"error":{"message":"image input is not supported"}}"#.into() };
        let server = MockServer::start(vec![refused, Reply::Text("seen".into()), Reply::Text("again".into())]).await;
        let client = mock_client(&server.url);
        let mut request = req();
        request.messages = read_with_image("t1", "shot.png");
        let first = client.complete(&request).await.unwrap();
        assert_eq!(first.text(), "seen");
        assert!(client.complete(&request).await.is_ok());
        let bodies: Vec<String> = server.bodies.lock().unwrap().iter().map(|b| b.to_string()).collect();
        assert!(bodies[0].contains("AAAA"));
        assert!(!bodies[1].contains("AAAA") && bodies[1].contains("does not accept images"));
        assert!(!bodies[2].contains("AAAA"));
    }

    #[tokio::test]
    async fn what_a_refusal_names_goes_before_the_images_beside_it() {
        let refused = Reply::Status { code: 400, headers: vec![], body: r#"{"type":"error","error":{"type":"invalid_request_error","message":"\"thinking.type.enabled\" is not supported for this model."}}"#.into() };
        let server = MockServer::start(vec![refused, Reply::Text("a".into()), Reply::Text("b".into())]).await;
        let client = mock_client(&server.url);
        let mut request = req();
        request.max_tokens = 8_000;
        request.messages = read_with_image("t1", "shot.png");
        for _ in 0..2 {
            let options = CallOptions { effort: Some(crate::models::Effort::Low), ..CallOptions::default() };
            client.stream_with_options(&request, options, &|_| {}, &|_| {}).await.unwrap();
        }
        let sent: Vec<(bool, bool)> = server.bodies.lock().unwrap().iter().map(|b| (b.to_string().contains("AAAA"), b["thinking"].is_object())).collect();
        assert_eq!(sent, [(true, true), (true, false), (true, false)]);
        assert!(!client.models.is_rejected(MIXED_TYPES));
    }

    #[tokio::test]
    async fn one_refusal_for_another_reason_does_not_blind_the_session() {
        let server = MockServer::start(vec![status(400, vec![]), Reply::Text("a".into()), Reply::Text("b".into()), status(400, vec![]), Reply::Text("c".into()), Reply::Text("d".into())]).await;
        let client = mock_client(&server.url);
        let mut request = req();
        request.messages = read_with_image("t1", "shot.png");
        for _ in 0..4 {
            client.complete(&request).await.unwrap();
        }
        let sent: Vec<bool> = server.bodies.lock().unwrap().iter().map(|b| b.to_string().contains("AAAA")).collect();
        // Refused, left out, sent again and taken: a later refusal is a
        // new doubt.
        assert_eq!(sent, [true, false, true, true, false, true]);
    }

    fn with_pictures(names: &[&str]) -> ChatRequest {
        let mut request = req();
        request.messages = names.iter().flat_map(|name| {
            let mut read = read_with_image(name, "shot.png");
            for block in read.iter_mut().flat_map(|m| &mut m.content) {
                if let Block::Image { data, .. } = block {
                    *data = format!("DATA{name}");
                }
            }
            read
        }).collect();
        request
    }

    fn refusal(why: &str) -> Reply {
        Reply::Status { code: 400, headers: vec![], body: json!({"error": {"message": why}}).to_string() }
    }

    fn ok() -> Reply {
        Reply::Text("ok".into())
    }

    fn pictures_sent(server: &MockServer) -> Vec<String> {
        server.bodies.lock().unwrap().iter().map(|b| ["a", "b"].iter().filter(|n| b.to_string().contains(&format!("DATA{n}"))).copied().collect()).collect()
    }

    #[tokio::test]
    async fn a_refused_picture_is_left_out_and_the_others_are_not() {
        for (why, sent) in [
            // About this one: it stays out, and the next one goes along.
            ("image exceeds 5 MB maximum", vec!["a", "ab", "a", "a"]),
            ("unsupported image format", vec!["a", "ab", "a", "a"]),
            // Not about pictures: tried once more before it stays out.
            ("something is wrong", vec!["a", "ab", "a", "ab", "a", "a"]),
        ] {
            let mut replies = vec![ok()];
            for _ in 0..sent.iter().filter(|s| **s == "ab").count() {
                replies.extend([refusal(why), ok()]);
            }
            replies.push(ok());
            let server = MockServer::start(replies).await;
            let client = mock_client(&server.url);
            client.complete(&with_pictures(&["a"])).await.unwrap();
            while server.bodies.lock().unwrap().len() < sent.len() {
                client.complete(&with_pictures(&["a", "b"])).await.unwrap();
            }
            assert_eq!(pictures_sent(&server), sent, "{why}");
            assert!(client.images_allowed());
            assert!(server.bodies.lock().unwrap().last().unwrap().to_string().contains("the model server refused it"));
        }
    }

    #[tokio::test]
    async fn a_request_refused_without_its_pictures_too_clears_them() {
        let server = MockServer::start(vec![refusal("no"), refusal("no"), ok()]).await;
        let client = mock_client(&server.url);
        assert!(client.complete(&with_pictures(&["a"])).await.is_err());
        client.complete(&with_pictures(&["a"])).await.unwrap();
        assert_eq!(pictures_sent(&server), ["a", "", "a"]);
    }

    #[tokio::test]
    async fn a_mark_from_an_earlier_session_does_not_keep_pictures_away() {
        let server = MockServer::start(vec![ok()]).await;
        let client = mock_client(&server.url);
        let ledger = crate::models::ledger::LedgerEntry { rejected_fields: ["images".to_string()].into(), ..Default::default() };
        let resolved = client.models.build("mock", None, Some(&ledger));
        let render = shape::Render::from_profile(&resolved, &client.models, client.images_allowed());
        assert!(json!(anthropic_messages_with(&with_pictures(&["a"]).messages, &render, &mut Vec::new())).to_string().contains("DATAa"));
        // And none is written down any more.
        client.models.reject("images", "mock");
        assert!(client.models.pending("mock").is_none_or(|e| e.rejected_fields.is_empty()));
    }

    #[test]
    fn when_the_history_is_rewritten_the_newest_picture_stays_full_and_the_far_ones_leave_their_path() {
        let grain = image::RgbImage::from_fn(640, 400, |x, y| {
            let n = (x + 640 * y).wrapping_mul(0x85eb_ca6b) >> 11;
            image::Rgb([(n % 200) as u8, (n / 7 % 200) as u8, (x / 4) as u8])
        });
        let mut png = std::io::Cursor::new(Vec::new());
        grain.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let data = crate::tools::fs_tools::base64(&png.into_inner());
        let mut messages: Vec<Message> = (0..6).flat_map(|i| read_with_image(&format!("t{i}"), &format!("/w/r{i}.png"))).collect();
        messages.insert(0, Message::user_blocks(vec![Block::Text { text: "like this".into() }, image("goal.png")]));
        for block in messages.iter_mut().flat_map(|m| &mut m.content) {
            if let Block::Image { data: d, width, height, .. } = block {
                (*d, *width, *height) = (data.clone(), 640, 400);
            }
        }
        let small = 40 * 1024;
        let client = mock_client("http://127.0.0.1:9");
        let saved = client.older_pictures("m", &messages, &Keep::Few(FEW_IMAGES), small);
        let length = |messages: &[Message]| pictures(messages).map(str::len).sum::<usize>();
        let before = length(&messages);
        drop_older_images(&mut messages, 50_000, &Keep::Few(FEW_IMAGES), small);
        let sizes: Vec<usize> = pictures(&messages).map(str::len).collect();
        assert_eq!((sizes.len(), sizes[0], sizes[3]), (4, data.len(), data.len()), "the opening one and the newest as they were");
        assert!(sizes[1] <= small && sizes[2] <= small, "{sizes:?}");
        assert!(matches!(&messages[2].content[..], [Block::ToolResult { content, .. }] if content.contains("You saw this picture (/w/r0.png)")));
        assert!(before - length(&messages) >= saved && saved >= 3 * data.len(), "{saved}");
        assert_eq!(client.older_pictures("m", &messages, &Keep::Few(FEW_IMAGES), small), 0, "nothing left to gain");
    }

    #[test]
    fn a_failed_result_with_a_picture_says_so_in_words() {
        let mut messages = with_pictures(&["a"]).messages;
        for block in messages.iter_mut().flat_map(|m| &mut m.content) {
            if let Block::ToolResult { is_error, content, .. } = block {
                (*is_error, *content) = (true, "step 1: failed".into());
            }
        }
        let sent = anthropic_messages(&messages, false, true);
        let result = &sent.last().unwrap()["content"][0];
        assert_eq!((&result["is_error"], &result["content"][0]["text"], &result["content"][1]["type"]), (&json!(false), &json!("ERROR: step 1: failed"), &json!("image")));
    }

    #[test]
    fn only_words_about_pictures_as_such_say_that_a_server_takes_none() {
        for none in ["image input is not supported", "No endpoints found that support image input", "This model doesn't support images", "At most 0 image(s) may be provided in one request"] {
            assert!(takes_no_pictures(none), "{none}");
        }
        for one in ["image exceeds 5 MB maximum", "Could not process image", "Unsupported image format: bmp", "image/bmp is not supported", "all content must be type `text` if `is_error` is true", "\"thinking.type.enabled\" is not supported for this model."] {
            assert!(!takes_no_pictures(one), "{one}");
        }
    }

    #[tokio::test]
    async fn a_server_that_takes_only_a_few_images_keeps_getting_those() {
        let server = MockServer::start(vec![status(400, vec![]), Reply::Text("seen".into())]).await;
        let client = mock_client(&server.url);
        let mut request = req();
        request.messages = (0..5).flat_map(|i| read_with_image(&format!("t{i}"), "shot.png")).collect();
        assert_eq!(client.complete(&request).await.unwrap().text(), "seen");
        let sent: Vec<usize> = server.bodies.lock().unwrap().iter().map(|b| b.to_string().matches("AAAA").count()).collect();
        assert_eq!(sent, [5, FEW_IMAGES]);
        assert!(client.images_allowed());
    }

    #[tokio::test]
    async fn thinking_a_server_no_longer_takes_back_is_left_out_and_later_thinking_is_not() {
        let refused = Reply::Status { code: 400, headers: vec![], body: r#"{"error":{"message":"messages.1.content.0: The block does not belong here"}}"#.into() };
        let server = MockServer::start(vec![refused, Reply::Text("ok".into()), Reply::Text("ok".into())]).await;
        let mut client = mock_client(&server.url);
        client.config.profile = Some(json!({"reasoning": {"replay": "all"}}));
        let mut client = ProviderClient::new(client.config).unwrap();
        client.retry = mock_client(&server.url).retry;
        let turn = |sig: &str| {
            let thought = Block::Thinking { thinking: "hm".into(), signature: Some(sig.into()), field: None, raw: None };
            [Message::assistant_blocks(vec![thought, Block::Text { text: "a".into() }]), Message::user_text("next")]
        };
        let mut request = req();
        request.messages = vec![Message::user_text("hi")];
        request.messages.extend(turn("old"));
        // A picture in the request has nothing to do with it.
        request.messages.extend(read_with_image("t", "a.png"));
        client.complete(&request).await.unwrap();
        assert!(client.images_allowed());
        request.messages.extend(turn("new"));
        client.complete(&request).await.unwrap();
        let bodies = server.bodies.lock().unwrap();
        let has = |i: usize, sig: &str| bodies[i].to_string().contains(&format!("\"signature\":\"{sig}\""));
        assert!(has(0, "old") && !has(1, "old"));
        assert!(!has(2, "old") && has(2, "new"));
    }

    #[tokio::test]
    async fn thinking_goes_back_only_behind_what_it_followed_also_after_a_resume() {
        let thinks = |signature: &str| {
            let event = |kind: &str, data: Value| format!("event: {kind}\ndata: {data}\n\n").into_bytes();
            let pieces = vec![
                event("message_start", json!({"type": "message_start", "message": {"id": "m", "role": "assistant", "content": [], "usage": {"input_tokens": 1, "output_tokens": 1}}})),
                event("content_block_start", json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": "", "signature": ""}})),
                event("content_block_delta", json!({"type": "content_block_delta", "index": 0, "delta": {"type": "signature_delta", "signature": signature}})),
                event("content_block_stop", json!({"type": "content_block_stop", "index": 0})),
                event("content_block_start", json!({"type": "content_block_start", "index": 1, "content_block": {"type": "text", "text": ""}})),
                event("content_block_delta", json!({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "ok"}})),
                event("content_block_stop", json!({"type": "content_block_stop", "index": 1})),
                event("message_delta", json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 2}})),
                event("message_stop", json!({"type": "message_stop"})),
            ];
            Reply::Chunks { content_type: Some("text/event-stream".into()), pieces, gap: std::time::Duration::ZERO }
        };
        let server = MockServer::start(["one", "two", "three", "four", "five"].map(thinks).into()).await;
        let client = || {
            let mut config = mock_client(&server.url).config;
            config.profile = Some(json!({"reasoning": {"replay": "all"}}));
            ProviderClient::new(config).unwrap()
        };
        let mut request = req();
        request.messages = vec![Message::user_text("hi")];
        let mut now = client();
        for step in 0..5 {
            match step {
                // Another process reads the session from its log.
                2 => {
                    now = client();
                    request.messages = serde_json::from_str(&serde_json::to_string(&request.messages).unwrap()).unwrap();
                }
                // Old output is cleared: "two" and "three" stand behind it.
                3 => request.messages[2] = Message::user_text("cleared"),
                4 => request.system = "Another system prompt.".into(),
                _ => {}
            }
            let reply = now.complete(&request).await.unwrap();
            request.messages.extend([Message::assistant_blocks(reply.content), Message::user_text("next")]);
        }
        let bodies = server.bodies.lock().unwrap();
        let sent = |i: usize| ["one", "two", "three", "four"].into_iter().filter(|s| bodies[i].to_string().contains(&format!("\"signature\":\"{s}\""))).collect::<Vec<_>>();
        assert_eq!(bodies.len(), 5, "nothing was refused");
        assert_eq!((sent(1), sent(2), sent(3), sent(4)), (vec!["one"], vec!["one", "two"], vec!["one"], vec![]));
    }

    /// A stream with one thought and one word; `signature` as the server gives it.
    fn thinks(thought: &str, signature: Option<&str>) -> Reply {
        let event = |kind: &str, data: Value| format!("event: {kind}\ndata: {data}\n\n").into_bytes();
        let mut pieces = vec![
            event("message_start", json!({"type": "message_start", "message": {"id": "m", "role": "assistant", "content": [], "usage": {"input_tokens": 1, "output_tokens": 1}}})),
            event("content_block_start", json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": ""}})),
            event("content_block_delta", json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": thought}})),
        ];
        pieces.extend(signature.map(|s| event("content_block_delta", json!({"type": "content_block_delta", "index": 0, "delta": {"type": "signature_delta", "signature": s}}))));
        pieces.extend([
            event("content_block_stop", json!({"type": "content_block_stop", "index": 0})),
            event("content_block_start", json!({"type": "content_block_start", "index": 1, "content_block": {"type": "text", "text": ""}})),
            event("content_block_delta", json!({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "ok"}})),
            event("content_block_stop", json!({"type": "content_block_stop", "index": 1})),
            event("message_delta", json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 2}})),
            event("message_stop", json!({"type": "message_stop"})),
        ]);
        Reply::Chunks { content_type: Some("text/event-stream".into()), pieces, gap: std::time::Duration::ZERO }
    }

    #[tokio::test]
    async fn every_thought_goes_back_whatever_the_server_signs_it_with() {
        for how in ["the same on every thought", "none", "its own"] {
            let own: Vec<String> = (0..12).map(|i| format!("signature-{i}")).collect();
            let signature = |i: usize| match how {
                "none" => None,
                "its own" => Some(own[i].as_str()),
                _ => Some("house"),
            };
            let server = MockServer::start((0..12).map(|i| thinks(&format!("thought-{i};"), signature(i))).collect()).await;
            let client = mock_client(&server.url);
            let mut request = req();
            request.messages = vec![Message::user_text("hi")];
            for _ in 0..12 {
                let reply = client.complete(&request).await.unwrap();
                request.messages.extend([Message::assistant_blocks(reply.content), Message::user_text("next")]);
            }
            let bodies = server.bodies.lock().unwrap();
            let sent: Vec<usize> = bodies.iter().map(|b| (0..12).filter(|i| b.to_string().contains(&format!("thought-{i};"))).count()).collect();
            assert_eq!(sent, (0..12).collect::<Vec<_>>(), "signature: {how}");
        }
    }

    #[tokio::test]
    async fn a_signature_shared_by_thoughts_says_nothing_of_where_they_stood_but_a_refusal_counts() {
        let refused = Reply::Status { code: 400, headers: vec![], body: json!({"type": "error", "error": {"type": "invalid_request_error", "message": "messages.1.content.0: Invalid `signature` in `thinking` block"}}).to_string() };
        // What was sent so far goes, also what bears no signature.
        let plain = MockServer::start(vec![thinks("thought-0;", None), refused.clone(), thinks("thought-1;", None)]).await;
        let client = mock_client(&plain.url);
        let mut request = req();
        request.messages = vec![Message::user_text("hi")];
        for _ in 0..2 {
            let reply = client.complete(&request).await.unwrap();
            request.messages.extend([Message::assistant_blocks(reply.content), Message::user_text("next")]);
        }
        assert_eq!(plain.bodies.lock().unwrap().iter().map(|b| b.to_string().contains("thought-0;")).collect::<Vec<_>>(), [false, true, false]);

        let mut replies: Vec<Reply> = (0..3).map(|i| thinks(&format!("thought-{i};"), Some("house"))).collect();
        replies.extend([refused, thinks("thought-3;", Some("house"))]);
        let server = MockServer::start(replies).await;
        let client = mock_client(&server.url);
        let mut request = req();
        request.messages = vec![Message::user_text("hi")];
        for step in 0..4 {
            // The only thought so far has something else before it now.
            if step == 1 {
                request.system = "Another system prompt.".into();
            }
            let reply = client.complete(&request).await.unwrap();
            request.messages.extend([Message::assistant_blocks(reply.content), Message::user_text("next")]);
        }
        let bodies = server.bodies.lock().unwrap();
        let sent: Vec<usize> = bodies.iter().map(|b| (0..4).filter(|i| b.to_string().contains(&format!("thought-{i};"))).count()).collect();
        assert_eq!(sent, [0, 0, 2, 3, 0], "one alone may be bound, two with one signature are not; refused, all go");
    }

    #[test]
    fn a_pictures_base64_text_is_not_counted_as_prompt() {
        let mut png = std::io::Cursor::new(Vec::new());
        let noise = image::RgbImage::from_fn(300, 300, |x, y| image::Rgb([(x * 31 ^ y * 17) as u8, (x * y) as u8, (x + y * 7) as u8]));
        image::DynamicImage::ImageRgb8(noise).write_to(&mut png, image::ImageFormat::Png).unwrap();
        let data = crate::tools::fs_tools::base64(&png.into_inner());
        assert!(data.len() > 50_000);
        let mut messages = read_with_image("t", "a.png");
        messages[1].content[1] = Block::Image { media_type: "image/png".into(), data, source: "a.png".into(), width: 300, height: 300 };
        for rendered in [anthropic_messages(&messages, false, true), openai_messages(&messages, true)] {
            let units = shape::prefix_units(&json!({"messages": rendered}));
            let chars: usize = units.iter().map(|(_, chars)| chars).sum();
            assert!((480..1_500).contains(&chars), "{chars} characters for a picture of 120 tokens");
        }
    }

    #[tokio::test]
    async fn a_streaming_tool_call_reports_its_progress() {
        let content = "x".repeat(500);
        let server = MockServer::start(vec![Reply::Tool { name: "Write".into(), input: json!({"file_path": "a.txt", "content": content}) }]).await;
        let progress = StdMutex::new(0usize);
        let response = mock_client(&server.url)
            .stream(&req(), &|d| {
                if let Delta::ToolInput(chars) = d {
                    *progress.lock().unwrap() += chars;
                }
            })
            .await
            .unwrap();
        assert!(response.content.iter().any(|b| matches!(b, Block::ToolUse { .. })));
        assert!(*progress.lock().unwrap() > 500, "{}", progress.lock().unwrap());
    }

    #[test]
    fn openai_tool_result_becomes_tool_role() {
        let messages = vec![
            Message::assistant_blocks(vec![Block::ToolUse {
                id: "call_1".to_string(),
                name: "Read".to_string(),
                input: json!({"file_path": "a.txt"}),
            }]),
            Message::user_blocks(vec![Block::ToolResult {
                tool_use_id: "call_1".to_string(),
                content: "hello".to_string(),
                is_error: false,
            }]),
        ];
        let converted = openai_messages(&messages, true);
        assert_eq!(converted[0]["role"], "assistant");
        assert_eq!(converted[0]["tool_calls"][0]["function"]["name"], "Read");
        assert_eq!(converted[1]["role"], "tool");
        assert_eq!(converted[1]["tool_call_id"], "call_1");
    }

    #[test]
    fn parses_non_stream_anthropic_and_openai() {
        let a = parse_anthropic_message(&json!({
            "content": [{"type": "text", "text": "hi"}],
            "stop_reason": "end_turn",
            "usage": {"input_tokens": 3, "output_tokens": 1}
        }))
        .unwrap();
        assert_eq!(a.text(), "hi");
        assert_eq!(a.usage.input_tokens, 3);

        let o = parse_openai_completion(&json!({
            "choices": [{"message": {"content": "yo"}, "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 4, "completion_tokens": 2}
        }))
        .unwrap();
        assert_eq!(o.text(), "yo");
        assert_eq!(o.usage.output_tokens, 2);
    }

    #[test]
    fn cached_prompt_tokens_are_reported_once_whatever_the_protocol() {
        // OpenAI's prompt_tokens includes the cached part; stored Anthropic-style.
        let mut usage = Usage::default();
        merge_openai_usage(&mut usage, &json!({"prompt_tokens": 1000, "completion_tokens": 5, "prompt_tokens_details": {"cached_tokens": 900}}));
        assert_eq!((usage.input_tokens, usage.cache_read_input_tokens, usage.total()), (100, 900, 1005));
        // llama.cpp reports reuse in its timings instead.
        let mut llama = Usage::default();
        let chunk = json!({"usage": {"prompt_tokens": 1000, "completion_tokens": 5}, "timings": {"prompt_n": 40, "cache_n": 960}});
        merge_openai_usage(&mut llama, &chunk["usage"]);
        merge_llama_timings(&mut llama, &chunk);
        assert_eq!((llama.input_tokens, llama.cache_read_input_tokens), (40, 960));
        let mut anthropic = Usage::default();
        merge_anthropic_usage(&mut anthropic, &json!({"input_tokens": 12, "cache_read_input_tokens": 3000, "cache_creation_input_tokens": 40}));
        assert_eq!((anthropic.input_tokens, anthropic.cache_read_input_tokens, anthropic.cache_creation_input_tokens), (12, 3000, 40));
    }

    #[test]
    fn turn_context_after_tool_results_goes_inside_the_last_one() {
        let history = vec![
            Message::user_text("task"),
            Message::assistant_blocks(vec![Block::ToolUse { id: "t".into(), name: "Bash".into(), input: json!({}) }]),
            Message::user_blocks(vec![Block::ToolResult { tool_use_id: "t".into(), content: "ok".into(), is_error: false }]),
        ];
        let told = |messages: &[Message]| {
            let mut out = messages.to_vec();
            out.last_mut().unwrap().content.push(Block::Text { text: "<turn_context>\nstate\n</turn_context>".into() });
            out
        };
        let mut sent = told(&history);
        // An older one, further on: it stays folded where it is.
        sent.push(Message::assistant_text("done"));
        sent.push(Message::user_text("next"));
        // Servers without breakpoints get it inside the newest tool result,
        // so templates do not see a new user query and keep the loop's thinking.
        let folded = fold_turn_context(&sent);
        assert_eq!(folded[2].content.len(), 1);
        assert!(matches!(&folded[2].content[0], Block::ToolResult { content, .. } if content == "ok\n\n<turn_context>\nstate\n</turn_context>"));
        assert_eq!(current_tool_loop_start(&sent[..3]), 1, "the turn context is not a new prompt");
        let openai = openai_messages(&folded[..3], true);
        assert_eq!(openai.last().unwrap()["role"], "tool");
        // A plain prompt keeps it as its own block.
        let prompt_only = told(&history[..1]);
        assert_eq!(fold_turn_context(&prompt_only)[0].content.len(), 2);
        // The person's prompt is the first block; harness blocks after it are not.
        let prompt = Message::user_blocks(vec![
            Block::Text { text: "fix it".into() },
            Block::Text { text: "<environment>\nx\n</environment>".into() },
        ]);
        assert_eq!(prompt.prompt_text(), "fix it");
        assert_eq!(Message::user_text("<steer>\nnow\n</steer>").prompt_text(), "<steer>\nnow\n</steer>");
    }

    #[tokio::test]
    async fn cache_breakpoints_mark_the_stable_prefix_when_enabled() {
        let server = MockServer::start(vec![Reply::Text("ok".into())]).await;
        let mut messages = vec![Message::user_text("first"), Message::assistant_text("a"), Message::user_text("second")];
        messages[2].content.push(Block::Text { text: "<turn_context>\nDate\n</turn_context>".into() });
        let tools = vec![
            ToolDef::new("Read", "read", json!({"type": "object"})),
            ToolDef::new("Bash", "run", json!({"type": "object"})),
        ];
        let request = ChatRequest::new("mock", "You are Meccha.", messages, tools, 100);
        let mut plain = mock_client(&server.url);
        plain.config.prompt_cache = Some(false);
        plain.complete(&request).await.unwrap();
        let mut cached = mock_client(&server.url);
        cached.config.prompt_cache = Some(true);
        cached.complete(&request).await.unwrap();
        let bodies = server.bodies.lock().unwrap().clone();
        assert!(!bodies[0].to_string().contains("cache_control"), "{}", bodies[0]);
        let body = &bodies[1];
        assert_eq!(body["system"], json!([{"type": "text", "text": "You are Meccha.", "cache_control": {"type": "ephemeral"}}]));
        assert!(body["tools"][0].get("cache_control").is_none());
        assert_eq!(body["tools"][1]["cache_control"], json!({"type": "ephemeral"}));
        let last = body["messages"].as_array().unwrap().last().unwrap()["content"].as_array().unwrap().clone();
        assert!(last[0].get("cache_control").is_none());
        assert_eq!(last[1]["cache_control"], json!({"type": "ephemeral"}), "at the very end: all of it is sent again as it is");
        // And where the request before this one ended.
        assert_eq!(body["messages"][0]["content"][0]["cache_control"], json!({"type": "ephemeral"}));
        assert_eq!(body.to_string().matches("cache_control").count(), 4);
        // Whatever the address: a gateway passes them on.
        for base_url in ["https://api.anthropic.com", "http://127.0.0.1:8790"] {
            assert!(ProviderConfig { base_url: base_url.into(), ..ProviderConfig::default() }.prompt_cache());
        }
    }

    #[tokio::test]
    async fn a_server_without_thinking_budgets_is_told_an_effort_instead() {
        let refuse = |why: &str| Reply::Status { code: 400, headers: vec![], body: json!({"error": {"message": why}}).to_string() };
        let server = MockServer::start(vec![
            refuse("\"thinking.type.enabled\" is not supported for this model. Use \"thinking.type.adaptive\" and \"output_config.effort\" to control thinking behavior."),
            Reply::Text("ok".into()),
            Reply::Text("ok".into()),
            refuse("output_config: Extra inputs are not permitted"),
            Reply::Text("ok".into()),
        ]).await;
        let client = mock_client(&server.url);
        let request = ChatRequest::new("mock", "You are Meccha.", vec![Message::user_text("hi")], Vec::new(), 8_000);
        let options = CallOptions { effort: Some(crate::models::Effort::Low), ..CallOptions::default() };
        for _ in 0..3 {
            client.stream_with_options(&request, options, &|_| {}, &|_| {}).await.unwrap();
        }
        let sent: Vec<(bool, String)> = server.bodies.lock().unwrap().iter().map(|b| (b.get("thinking").is_some(), b["output_config"]["effort"].as_str().unwrap_or("").to_string())).collect();
        let low = || (false, "low".to_string());
        assert_eq!(sent, [(true, String::new()), low(), low(), low(), (false, String::new())]);
        assert!(client.models.take_notices().iter().any(|n| n.contains("neither a number of tokens nor an effort")));
        // What one model refuses says nothing about another one.
        let other = ChatRequest { model: "older".into(), ..request.clone() };
        client.stream_with_options(&other, options, &|_| {}, &|_| {}).await.unwrap();
        assert_eq!(server.bodies.lock().unwrap().last().unwrap()["thinking"]["budget_tokens"], 1_024);
    }

    /// The question beside the talk is the first that has a wish at all: it
    /// is not the one to find out what the server takes.
    #[tokio::test]
    async fn a_question_beside_the_talk_meets_no_refusal_the_model_list_announced() {
        let server = MockServer::start(vec![Reply::Text("ok".into())]).await;
        let no = json!({"supported": false});
        let yes = json!({"supported": true});
        server.route("/v1/models", json!({"data": [
            {"id": "newer", "capabilities": {"effort": yes, "thinking": {"supported": true, "types": {"enabled": no, "adaptive": yes, "disabled": no}}}},
            {"id": "older", "capabilities": {"effort": no, "thinking": {"supported": true, "types": {"enabled": yes, "adaptive": no, "disabled": yes}}}},
        ]}));
        *server.router.lock().unwrap() = Some(Box::new(|body: &Value| {
            let refused = if body["model"] == "newer" { body["thinking"]["type"].is_string() } else { body.get("output_config").is_some() || body["thinking"]["type"] == "adaptive" };
            Some(if refused { Reply::Status { code: 400, headers: vec![], body: json!({"error": {"message": "thinking: not supported for this model"}}).to_string() } } else { Reply::Text("ok".into()) })
        }));
        let client = mock_client(&server.url);
        let report = client.probe_server("newer").await;
        client.models.set_probe(report);
        for model in ["newer", "newer", "older"] {
            for no_thought in [false, true] {
                let options = CallOptions { effort: Some(crate::models::Effort::Low), no_thought, ..CallOptions::lane(crate::models::Lane::Side) };
                let request = ChatRequest::new(model, "Which kind of request is this?", vec![Message::user_text("hi")], Vec::new(), 8_000);
                client.stream_with_options(&request, options, &|_| {}, &|_| {}).await.unwrap();
            }
        }
        let sent: Vec<Value> = server.bodies.lock().unwrap().iter().filter(|b| b["model"].is_string()).map(|b| json!([b["output_config"]["effort"], b["thinking"]["type"]])).collect();
        let effort = || json!(["low", null]);
        assert_eq!(sent, [effort(), effort(), effort(), effort(), json!([null, "enabled"]), json!([null, "disabled"])], "each sent once, none refused");
        assert!(client.models.pending("newer").is_none_or(|e| e.rejected_fields.is_empty()));
    }

    /// Anthropic's own API sends an argument only when it is whole, unless
    /// asked; nobody else is asked for it.
    #[tokio::test]
    async fn arguments_come_as_they_are_written_where_the_server_can() {
        let server = MockServer::start(vec![Reply::Text("ok".into())]).await;
        server.route("/v1/models", json!({"data": [{"id": "own", "capabilities": {"thinking": {"supported": true}}}, {"id": "other"}]}));
        let client = mock_client(&server.url);
        let report = client.probe_server("own").await;
        client.models.set_probe(report);
        for model in ["own", "other"] {
            let request = ChatRequest::new(model, "", vec![Message::user_text("hi")], vec![ToolDef::new("Write", "Writes.", json!({"type": "object"}))], 8_000);
            client.stream_with_options(&request, CallOptions::default(), &|_| {}, &|_| {}).await.unwrap();
        }
        let asked: Vec<bool> = server.bodies.lock().unwrap().iter().filter(|b| b["tools"].is_array()).map(|b| b["tools"][0]["eager_input_streaming"] == true).collect();
        assert_eq!(asked, [true, false]);
    }

    #[tokio::test]
    async fn one_reply_without_any_thought_where_the_server_allows_it() {
        let server = MockServer::start(vec![Reply::Text("ok".into())]).await;
        *server.router.lock().unwrap() = Some(Box::new(|body: &Value| Some(match body["thinking"]["type"].as_str() {
            Some("disabled") if body["model"] == "always" => Reply::Status { code: 400, headers: vec![], body: json!({"error": {"message": "\"thinking.type.disabled\" is not supported for this model."}}).to_string() },
            _ => Reply::Text("ok".into()),
        })));
        let client = mock_client(&server.url);
        let options = CallOptions { effort: Some(crate::models::Effort::Low), no_thought: true, ..CallOptions::default() };
        for model in ["free", "always", "always"] {
            let request = ChatRequest::new(model, "You are Meccha.", vec![Message::user_text("hi")], Vec::new(), 8_000);
            client.stream_with_options(&request, options, &|_| {}, &|_| {}).await.unwrap();
        }
        let sent: Vec<String> = server.bodies.lock().unwrap().iter().map(|b| b["thinking"]["type"].as_str().unwrap_or("").to_string()).collect();
        assert_eq!(sent, ["disabled", "disabled", "enabled", "enabled"]);
    }

    #[tokio::test]
    async fn a_server_that_refuses_cache_marks_gets_none_from_then_on() {
        for why in ["tools.0.cache_control: Extra inputs are not permitted", "system: Input should be a valid string"] {
            let refused = Reply::Status { code: 400, headers: vec![], body: json!({"error": {"message": why}}).to_string() };
            let server = MockServer::start(vec![refused, Reply::Text("ok".into()), Reply::Text("ok".into())]).await;
            let client = mock_client(&server.url);
            let request = ChatRequest::new("mock", "You are Meccha.", vec![Message::user_text("hi")], Vec::new(), 100);
            client.complete(&request).await.unwrap();
            client.complete(&request).await.unwrap();
            let marked: Vec<bool> = server.bodies.lock().unwrap().iter().map(|b| b.to_string().contains("cache_control")).collect();
            assert_eq!(marked, [true, false, false], "{why}");
        }
    }
}
