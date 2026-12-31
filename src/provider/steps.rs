//! The steps of a call that is still being written: what is whole of its list
//! so far. Every piece is read once.

use serde_json::Value;

/// Arguments that hold steps, one after the other: a list, or a text with one
/// step a line.
const NAMES: &[&str] = &["steps", "actions", "lines"];

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum In {
    /// Before the steps, or past them.
    #[default]
    Other,
    List,
    Lines,
}

#[derive(Debug, Default)]
pub struct Steps {
    read: usize,
    depth: usize,
    text: bool,
    escaped: bool,
    /// Where the text began that is being read, and the last one at the top.
    from: usize,
    key: String,
    /// A value follows its name.
    value: bool,
    here: In,
}

impl Steps {
    /// The call's arguments up to and with the last whole step, when `args`
    /// has more of them than before.
    pub fn more(&mut self, args: &str) -> Option<Value> {
        let bytes = args.as_bytes();
        let mut whole = None;
        while let Some(&byte) = bytes.get(self.read) {
            let at = self.read;
            self.read += 1;
            if self.escaped {
                self.escaped = false;
                if byte == b'n' && self.here == In::Lines {
                    whole = Some((at + 1, "\"}"));
                }
            } else if self.text {
                match byte {
                    b'\\' => self.escaped = true,
                    b'"' => {
                        self.text = false;
                        match self.here {
                            In::List if self.depth == 2 => whole = Some((at + 1, "]}")),
                            In::Lines => self.here = In::Other,
                            _ if self.depth == 1 && !self.value => self.key = args[self.from..at].to_string(),
                            _ => {}
                        }
                    }
                    // A list written as text is read when it is whole.
                    b'[' | b'{' if self.here == In::Lines && at == self.from => self.here = In::Other,
                    _ => {}
                }
            } else {
                match byte {
                    b'"' => {
                        (self.text, self.from) = (true, at + 1);
                        if self.depth == 1 && self.value && NAMES.contains(&self.key.as_str()) {
                            self.here = In::Lines;
                        }
                    }
                    b'{' | b'[' => {
                        if byte == b'[' && self.depth == 1 && self.value && NAMES.contains(&self.key.as_str()) {
                            self.here = In::List;
                        }
                        self.depth += 1;
                    }
                    b'}' | b']' => {
                        self.depth = self.depth.saturating_sub(1);
                        if self.here == In::List {
                            match self.depth {
                                2 => whole = Some((at + 1, "]}")),
                                0 | 1 => self.here = In::Other,
                                _ => {}
                            }
                        }
                    }
                    b':' if self.depth == 1 => self.value = true,
                    b',' if self.depth == 1 => self.value = false,
                    _ => {}
                }
            }
        }
        let (end, close) = whole?;
        serde_json::from_str(&format!("{}{close}", &args[..end])).ok()
    }
}

/// What is known of a call that is still being written.
#[derive(Debug, Default)]
pub struct Written {
    steps: Steps,
    pub so_far: Option<Value>,
}

impl Written {
    /// The arguments so far when `args` holds another whole step of a tool
    /// that does them one by one.
    pub fn more(&mut self, name: &str, args: &str) -> Option<Value> {
        if !crate::tools::computer::takes_steps(name) {
            return None;
        }
        self.so_far = Some(self.steps.more(args)?);
        self.so_far.clone()
    }

    /// A call that never came to its end is as long as what is whole of it:
    /// that may have been done.
    pub fn or(self, input: Value) -> Value {
        let broken = [super::INCOMPLETE_ARGS_KEY, super::PARTIAL_ARGS_KEY].iter().any(|k| input.get(k).is_some());
        self.so_far.filter(|_| broken).unwrap_or(input)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// What is told when `args` comes in pieces of `size` bytes.
    fn told(args: &str, size: usize) -> Vec<Value> {
        let mut steps = Steps::default();
        let ends = (0..args.len()).filter(|i| args.is_char_boundary(*i) && i % size == 0).skip(1).chain([args.len()]);
        ends.filter_map(|end| steps.more(&args[..end])).collect()
    }

    #[test]
    fn each_step_is_told_when_it_is_whole() {
        let args = r#"{"action":"batch", "steps": ["click 1,2", {"action":"type","text":"a]\"},"}, "key \"é\""], "since": 3, "note":"a\nb"}"#;
        let all = json!(["click 1,2", {"action": "type", "text": "a]\"},"}, "key \"é\""]);
        for size in 1..40 {
            let told = told(args, size);
            let last = told.last().unwrap();
            assert_eq!(last, &json!({"action": "batch", "steps": all}), "{size}");
            assert!(told.windows(2).all(|w| w[0]["steps"].as_array().unwrap().len() < w[1]["steps"].as_array().unwrap().len()), "{told:?}");
        }
        assert_eq!(told(args, 1).len(), 3);
    }

    #[test]
    fn a_text_is_told_line_by_line() {
        let told = told(r#"{"action":"batch","lines":"click 1,2\ntype C:\\new\nkey enter","x":"a\nb"}"#, 1);
        assert_eq!(told, [json!({"action": "batch", "lines": "click 1,2\n"}), json!({"action": "batch", "lines": "click 1,2\ntype C:\\new\n"})]);
    }

    #[test]
    fn what_is_no_step_is_not_told() {
        for args in [r#"{"file":"a","content":"steps\n[1,2]"}"#, r#"{"a":{"steps":["x"]}}"#, r#"{"steps":"[\"click 1,2\",\n\"key a\"]"}"#, r#"{"steps":[]}"#, "steps", ""] {
            assert!(told(args, 1).is_empty(), "{args}");
        }
    }
}
