//! What fills the context window, part by part, and where the older part of
//! the conversation is summed up by itself. `/context`, `/status` and the
//! state a live session tells all say it from here.

use crate::agent::{block_chars, json_len, Agent};
use crate::provider::{Block, Message};
use serde_json::{json, Value};

/// One part of the context, in this model's tokens (estimated).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Part {
    pub tokens: usize,
    /// How many of them there are: messages, files, tools.
    pub count: usize,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Filling {
    pub total: usize,
    pub window: usize,
    /// Past this many tokens the older part is summed up.
    pub compacts_at: usize,
    /// Kept free for the model's reply.
    pub answer: usize,
    /// How often this conversation was summed up already.
    pub compacted: usize,
    pub messages: Part,
    pub results: Part,
    pub pictures: Part,
    pub memory: Part,
    /// Meccha's own tools, and those of connected servers.
    pub tools: Part,
    pub servers: Part,
    pub skills: Part,
    /// How Meccha works, and what it is told of the moment.
    pub own: usize,
}

/// The characters of a prompt's section, from its heading to the next.
fn section(prompt: &str, heading: &str) -> usize {
    let Some((_, rest)) = prompt.split_once(heading) else { return 0 };
    heading.len() + rest.find("\n# ").unwrap_or(rest.len())
}

/// Messages, tool results and pictures, in characters.
fn conversation(messages: &[Message]) -> [Part; 3] {
    let mut parts = [Part { tokens: 0, count: messages.len() }, Part::default(), Part::default()];
    for block in messages.iter().flat_map(|m| &m.content) {
        let kind = match block {
            Block::ToolResult { .. } => 1,
            Block::Image { .. } => 2,
            _ => 0,
        };
        parts[kind].tokens += block_chars(block);
        parts[kind].count += usize::from(kind > 0);
    }
    parts
}

impl Filling {
    pub fn of(agent: &Agent) -> Self {
        let loaded = agent.runtime.now();
        let prompt = agent.effective_system_prompt();
        let skills = section(&prompt, "\n# Available skills\n");
        let memory = loaded.memory.len().min(prompt.len().saturating_sub(skills));
        let mut tools = [Part::default(), Part::default()];
        for tool in agent.tool_definitions() {
            let part = &mut tools[usize::from(tool.name.starts_with("mcp__"))];
            part.tokens += json_len(&tool);
            part.count += 1;
        }
        let [messages, results, pictures] = conversation(&agent.messages);
        let ratio = agent.runtime.provider.models.token_ratio(&agent.model) / 4.0;
        let in_tokens = |part: Part| Part { tokens: (part.tokens as f64 * ratio) as usize, ..part };
        let mut filling = Self {
            total: agent.estimate_request_tokens(),
            window: agent.window().max(1),
            compacts_at: agent.compacts_at(),
            answer: (agent.request_max_tokens() as usize).min(agent.window().max(8_000).saturating_sub(agent.compacts_at())),
            compacted: crate::compaction::next_compaction_number(&agent.messages).saturating_sub(1),
            messages: in_tokens(messages),
            results: in_tokens(results),
            pictures: in_tokens(pictures),
            memory: in_tokens(Part { tokens: memory, count: loaded.memory_files.len() }),
            tools: in_tokens(tools[0]),
            servers: in_tokens(tools[1]),
            skills: in_tokens(Part { tokens: skills, count: loaded.skills.len() }),
            own: 0,
        };
        filling.settle();
        filling
    }

    fn parts(&mut self) -> [&mut Part; 7] {
        [&mut self.messages, &mut self.results, &mut self.pictures, &mut self.memory, &mut self.tools, &mut self.servers, &mut self.skills]
    }

    /// The parts make up the total: what none of them is, is Meccha's own.
    /// They can be more than is sent, as older thoughts stay behind; then
    /// each is taken down by the same share.
    fn settle(&mut self) {
        let total = self.total;
        let sum: usize = self.parts().iter().map(|p| p.tokens).sum();
        if sum > total {
            for part in self.parts() {
                part.tokens = (part.tokens as u128 * total as u128 / sum as u128) as usize;
            }
        }
        let sum: usize = self.parts().iter().map(|p| p.tokens).sum();
        self.own = total.saturating_sub(sum);
    }

    pub fn percent(&self) -> usize {
        (self.total as f64 / self.window as f64 * 100.0).round() as usize
    }

    pub fn conversation(&self) -> usize {
        self.messages.tokens + self.results.tokens + self.pictures.tokens
    }

    pub fn of_window(&self) -> String {
        format!("{} of {}", crate::theme::format_tokens(self.total), crate::theme::format_tokens(self.window))
    }

    pub fn facts(&self) -> Value {
        let named = [("messages", self.messages), ("tool_results", self.results), ("pictures", self.pictures), ("memory", self.memory), ("tools", self.tools), ("servers", self.servers), ("skills", self.skills)];
        let mut parts: Vec<Value> = named.iter().filter(|(_, p)| p.tokens > 0).map(|(name, p)| json!({"name": name, "tokens": p.tokens, "count": p.count})).collect();
        parts.push(json!({"name": "own", "tokens": self.own}));
        json!({"used": self.total, "window": self.window, "compacts_at": self.compacts_at, "answer": self.answer, "compacted": self.compacted, "parts": parts,
            "conversation": self.conversation(), "memory": self.memory.tokens, "tools": self.tools.tokens + self.servers.tokens, "own": self.own + self.skills.tokens})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_parts_make_up_the_whole() {
        let part = |tokens| Part { tokens, count: 1 };
        let mut one = Filling { total: 1_000, window: 10_000, messages: part(300), results: part(200), tools: part(400), ..Default::default() };
        one.settle();
        assert_eq!((one.own, one.conversation(), one.percent()), (100, 500, 10));
        // More than is sent.
        let mut much = Filling { total: 1_000, messages: part(3_000), tools: part(1_000), ..Default::default() };
        much.settle();
        assert_eq!((much.messages.tokens, much.tools.tokens, much.own), (750, 250, 0));
        let mut none = Filling::default();
        none.settle();
        assert_eq!(none.own, 0);
        let facts = one.facts();
        let sum: u64 = facts["parts"].as_array().unwrap().iter().map(|p| p["tokens"].as_u64().unwrap()).sum();
        assert_eq!(sum, 1_000);
        assert!(facts["parts"].as_array().unwrap().iter().all(|p| p["name"] != "pictures"), "{facts}");
    }

    #[test]
    fn a_section_ends_where_the_next_begins() {
        assert_eq!(section("a\n# Skills\nbc\n# More\nd", "\n# Skills\n"), "\n# Skills\nbc".len());
        assert_eq!(section("a\n# Skills\nbc", "\n# Skills\n"), "\n# Skills\nbc".len());
        assert_eq!(section("a", "\n# Skills\n"), 0);
    }
}
