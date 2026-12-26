//! The real examples a piece of work is held against, and which of two
//! results is better.
//!
//! The first look finds the examples; a look at the maker's own picture shows
//! one of them beside it (`crate::look`). Between several attempts at one task
//! (`BestOf`) somebody who made none of them decides, asked in both orders.

use crate::provider::{Block, ChatRequest, Message};
use crate::tools::ToolContext;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const TIME: Duration = Duration::from_secs(60);

/// The real ones this work is held against, and what was made since.
#[derive(Clone, Debug)]
pub struct Held {
    pub what: String,
    pub examples: Vec<PathBuf>,
    pub since: SystemTime,
    /// The result as the agent last named it (Paint's file, Compare's result).
    pub made: Option<PathBuf>,
    /// How the real ones read at a glance.
    glances: Option<Vec<[f64; 3]>>,
    /// What was measured beside them last.
    said: String,
}

impl Held {
    pub fn new(what: &str, examples: Vec<PathBuf>) -> Held {
        Held { what: what.to_string(), examples, since: SystemTime::now(), made: None, glances: None, said: String::new() }
    }

    /// Written since these examples were found: the agent's own work.
    pub fn is_newer(&self, written: Option<SystemTime>) -> bool {
        written.is_some_and(|t| t >= self.since)
    }

    /// The agent looked at a picture of its own work: say how the `whole` of
    /// it reads beside the real ones where that is plainly different. Measured,
    /// no opinion, and not the same thing twice in a row.
    pub fn looked(&mut self, whole: Option<&[u8]>) -> Option<String> {
        let examples = &self.examples;
        let real = self.glances.get_or_insert_with(|| examples.iter().take(8).filter_map(|p| meccha_compare::glance(p)).collect());
        let said = meccha_compare::at_a_glance(whole?, real).join("; ");
        if said == self.said {
            return None;
        }
        self.said = said;
        (!self.said.is_empty()).then(|| format!("Measured beside the real ones ({}): {}. Meant so by what this view shows, or a fault?", self.what, self.said))
    }

    /// A new request in the same conversation: the examples stay for the piece
    /// they were found for, and say nothing about other work.
    pub fn next_request(held: &mut Option<Held>) {
        if !held.as_ref().and_then(|h| h.made.as_ref()).is_some_and(|made| made.is_file()) {
            *held = None;
        }
    }

    /// The agent worked on this file as its result.
    pub fn note(&mut self, file: &Path) {
        if !self.examples.iter().any(|e| e == file) {
            self.made = Some(file.to_path_buf());
        }
    }
}

fn is_page(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "html" | "htm" | "svg"))
}

/// A picture of a page, gone when it was used.
struct Shot(PathBuf);

impl Drop for Shot {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// What a person sees of a file: a picture is itself, a page is opened and
/// photographed. The place of the picture, kept as long as it is needed.
async fn seen(ctx: &ToolContext, file: &Path) -> Option<(PathBuf, Option<Shot>)> {
    if !is_page(file) {
        return Some((file.to_path_buf(), None));
    }
    let url = url::Url::from_file_path(file).ok()?.to_string();
    let browser = |input: Value| async move { crate::tools::registry::guarded_call(ctx, "Browser", &input).await };
    if browser(json!({"action": "navigate", "params": {"url": url}})).await.is_error {
        return None;
    }
    // Scenes load and move: give it the time a person would.
    tokio::time::sleep(Duration::from_secs(3)).await;
    let shot = browser(json!({"action": "screenshot", "params": {}})).await;
    let Some(Block::Image { data, .. }) = shot.image else { return None };
    let to = std::env::temp_dir().join(format!("meccha-seen-{}.png", uuid::Uuid::new_v4().simple()));
    let shot = Shot(to.clone());
    std::fs::write(&to, base64::Engine::decode(&base64::engine::general_purpose::STANDARD, data).ok()?).ok()?;
    Some((to, Some(shot)))
}

/// What one of several attempts made.
pub struct Made {
    /// The file a person would look at.
    pub file: Option<PathBuf>,
    /// The result in words: the file's text, or the report and the changes.
    pub text: String,
}

/// Files judged by how they look.
pub fn is_seen(path: &Path) -> bool {
    is_page(path) || path.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "png" | "gif" | "jpg" | "jpeg" | "webp" | "bmp"))
}

const BETTER_SEEN: &str = "Two people did the same task. The last picture but one in this row is the result of X, the last one the result of Y; pictures before them, if there are any, are real examples to measure them by. Decide which result serves the person who asked better: does it show what was asked for, does it hold together, is it as well made as the best work of its kind. Look closely before you decide.\nAnswer with JSON only: {\"why\": \"the biggest difference\", \"better\": \"X\" or \"Y\"}";
const BETTER_READ: &str = "Two people did the same task, X and Y. Decide which result serves the person who asked better: is it right, is it complete, does it do what was asked and nothing that was not, is it well made. Length is no merit, nor is how sure somebody sounds; what is said to have been checked counts only where it shows.\nAnswer with JSON only: {\"why\": \"the biggest difference\", \"better\": \"X\" or \"Y\"}";

/// The choice in a judge's reply.
fn choice(reply: &str, key: &str) -> Option<char> {
    let after = reply.rsplit_once("</think>").map_or(reply, |(_, r)| r);
    after.rsplit_once(&format!("\"{key}\"")).and_then(|(_, r)| r.chars().find(|c| matches!(c, 'X' | 'Y')))
}

/// Whether `new` is better than `old` for this task, asked in both orders:
/// `None` when the judge does not hold to one answer.
pub async fn better(ctx: &ToolContext, task: &str, old: &Made, new: &Made) -> Option<bool> {
    let model = ctx.runtime.model.clone();
    let mut looks = None;
    if let (Some(a), Some(b)) = (old.file.as_ref().filter(|f| is_seen(f)), new.file.as_ref().filter(|f| is_seen(f))) {
        let bytes = |p: PathBuf| std::fs::read(p).ok();
        let (a, _shot_a) = seen(ctx, a).await?;
        let (b, _shot_b) = seen(ctx, b).await?;
        let real: Vec<Vec<u8>> = ctx.state.held.lock().unwrap().as_ref().map(|h| h.examples.clone()).unwrap_or_default().into_iter().take(4).filter_map(bytes).collect();
        looks = Some((real, bytes(a)?, bytes(b)?));
    }
    let clip = |t: &str| t.chars().take(16_000).collect::<String>();
    let mut wins = 0;
    for new_last in [true, false] {
        let mut content = vec![Block::Text { text: format!("The task:\n{}", clip(task)) }];
        let system = match &looks {
            Some((real, a, b)) => {
                let mut row = real.clone();
                row.extend(if new_last { [a.clone(), b.clone()] } else { [b.clone(), a.clone()] });
                let picture = tokio::task::spawn_blocking(move || meccha_compare::row(&row)).await.ok().flatten()?;
                content.push(crate::tools::paint::attach(picture, "the row".into())?);
                BETTER_SEEN
            }
            None => {
                let (x, y) = if new_last { (old, new) } else { (new, old) };
                content.push(Block::Text { text: format!("<result_of_X>\n{}\n</result_of_X>\n\n<result_of_Y>\n{}\n</result_of_Y>", clip(&x.text), clip(&y.text)) });
                BETTER_READ
            }
        };
        let request = ChatRequest::new(&model, system, vec![Message::user_blocks(content)], Vec::new(), 8_000);
        let Ok(Ok(reply)) = tokio::time::timeout(TIME * 2, ctx.runtime.provider.complete(&request)).await else { return None };
        wins += match choice(&reply.text(), "better")? {
            'Y' if new_last => 1,
            'X' if !new_last => 1,
            _ => -1,
        };
    }
    match wins {
        2 => Some(true),
        -2 => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_choice_is_read_behind_reasons() {
        assert_eq!(choice("<think>\"better\": \"Y\"</think>{\"why\": \"Y is flat\", \"better\": \"X\"}", "better"), Some('X'));
        assert_eq!(choice("Both are fine", "better"), None);
    }

    #[test]
    fn the_examples_stay_for_the_piece_they_were_found_for() {
        let dir = tempfile::tempdir().unwrap();
        let (real, mine) = (dir.path().join("real.png"), dir.path().join("mine.png"));
        std::fs::write(&mine, "x").unwrap();
        let mut held = Some(Held::new("lamps", vec![real.clone()]));
        held.as_mut().unwrap().note(&mine);
        held.as_mut().unwrap().note(&real);
        assert_eq!(held.as_ref().unwrap().made.as_ref(), Some(&mine), "an example is not the result");
        Held::next_request(&mut held);
        assert!(held.is_some());
        held.as_mut().unwrap().made = None;
        Held::next_request(&mut held);
        assert!(held.is_none());
    }
}
