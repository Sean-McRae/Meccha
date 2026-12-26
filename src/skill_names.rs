//! Which skill a name means. Everything that is here opens by name: what
//! stands in the list, what lies inside another skill's folder, what a
//! marketplace left out of its list, and what was installed since the
//! session began. A plugin's name before it (`plugin:skill`) always says
//! which one is meant, and a part of a name does when only one fits.

use crate::context::{opens_by, plugin_skill, Skill};
use crate::runtime::Runtime;
use meccha_plugins::Plugin;
use std::path::{Path, PathBuf};

/// A skill, by the name that opens it.
struct One {
    opens: String,
    skill: Skill,
}

/// What a name led to.
pub enum Hit {
    Skill(Box<Skill>),
    /// It fits these alike.
    Several(Vec<String>),
    None,
}

fn there(skill: &Skill) -> bool {
    skill.plugin.as_ref().is_none_or(|p| p.root.is_dir())
}

/// The plugins in use, and those installed since; what was replaced or
/// taken away since is not among them.
pub fn packs(rt: &Runtime) -> Vec<Plugin> {
    let mut out: Vec<Plugin> = rt.loaded.plugins.iter().map(|b| b.pack.clone()).filter(|p| p.root.is_dir()).collect();
    for plugin in crate::plugins::store(&rt.config_dir).plugins().unwrap_or_default() {
        if !out.iter().any(|p| p.root == plugin.root) {
            out.push(plugin);
        }
    }
    out
}

fn add(out: &mut Vec<One>, plugin: &Plugin, paths: &[PathBuf]) {
    for path in paths {
        if out.iter().any(|o| o.skill.path == *path) {
            continue;
        }
        let Some(mut skill) = plugin_skill(plugin, path) else { continue };
        skill.name = opens_by(&skill, |n| out.iter().any(|o| o.opens == n));
        out.push(One { opens: skill.name.clone(), skill });
    }
}

/// Every skill there is. The names the session began with stay as they are.
fn all(rt: &Runtime) -> Vec<One> {
    let mut out: Vec<One> = rt.loaded.skills.iter().filter(|(_, s)| there(s)).map(|(n, s)| One { opens: n.clone(), skill: s.clone() }).collect();
    let packs = packs(rt);
    packs.iter().for_each(|p| add(&mut out, p, &p.skills));
    packs.iter().for_each(|p| add(&mut out, p, &p.more()));
    out
}

/// The words of a name: `blender_hardsurface modeling` is written in many ways.
fn words(name: &str) -> Vec<String> {
    name.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect()
}

/// The names one skill goes by, without its plugin: the one its maker gave
/// it, and its folders.
fn called(one: &One) -> Vec<Vec<String>> {
    let plugin = one.skill.plugin.as_ref();
    let own = plugin.and_then(|p| one.opens.strip_prefix(&format!("{}:", p.name))).unwrap_or(&one.opens);
    let folder = plugin.and_then(|p| one.skill.base_dir.strip_prefix(&p.root).ok()).or(one.skill.base_dir.file_name().map(Path::new).filter(|_| !one.skill.builtin));
    std::iter::once(words(own)).chain(folder.map(|f| words(&f.to_string_lossy()))).filter(|w| !w.is_empty()).collect()
}

/// Of these, the one `said` names: in full, else by a part no other has.
fn pick(among: Vec<One>, said: &str) -> Hit {
    let said = words(said);
    if said.is_empty() {
        return Hit::None;
    }
    type Fits = fn(&[String], &[String]) -> bool;
    let ways: [Fits; 3] = [|name, said| name == said, |name, said| name.ends_with(said), |name, said| name.windows(said.len()).any(|w| w == said)];
    for fits in ways {
        let mut hits: Vec<&One> = among.iter().filter(|o| called(o).iter().any(|name| fits(name, &said))).collect();
        match hits.len() {
            0 => {}
            1 => return Hit::Skill(Box::new(hits.remove(0).skill.clone())),
            _ => return Hit::Several(hits.into_iter().map(|o| o.opens.clone()).collect()),
        }
    }
    Hit::None
}

/// What `said` names: a skill's own name first, then `plugin:skill`, then
/// a part of a name that fits only one.
pub fn find(rt: &Runtime, said: &str) -> Hit {
    let said = said.trim().trim_start_matches('/').trim();
    if let Some(skill) = rt.loaded.skills.get(said).filter(|s| there(s)) {
        return Hit::Skill(Box::new(skill.clone()));
    }
    let all = all(rt);
    if let Some(one) = all.iter().find(|o| o.opens == said) {
        return Hit::Skill(Box::new(one.skill.clone()));
    }
    if let Some((pack, name)) = said.split_once([':', '/']) {
        let is = |s: &Skill| s.plugin.as_ref().is_some_and(|p| p.name.eq_ignore_ascii_case(pack.trim()));
        if all.iter().any(|o| is(&o.skill)) {
            return pick(all.into_iter().filter(|o| is(&o.skill)).collect(), name);
        }
    }
    pick(all, said)
}

/// How much two names have in common, by the pairs of letters in them.
fn alike(a: &str, b: &str) -> f64 {
    let pairs = |s: &str| { let c: Vec<char> = words(s).concat().chars().collect(); c.windows(2).map(|w| (w[0], w[1])).collect::<Vec<_>>() };
    let (a, mut b) = (pairs(a), pairs(b));
    let total = a.len() + b.len();
    let same = a.iter().filter(|p| b.iter().position(|q| q == *p).map(|i| b.swap_remove(i)).is_some()).count();
    if total == 0 { 0.0 } else { 2.0 * same as f64 / total as f64 }
}

/// What to say when nothing has that name: the nearest, and where to see more.
pub fn unknown(rt: &Runtime, said: &str) -> String {
    let all = all(rt);
    let own = |name: &str| said.rsplit(':').next().map_or(0.0, |s| alike(s, name.rsplit(':').next().unwrap_or(name))).max(alike(said, name));
    let mut near: Vec<(f64, &str)> = all.iter().map(|o| (own(&o.opens), o.opens.as_str())).filter(|(s, _)| *s >= 0.4).collect();
    near.sort_by(|a, b| b.0.total_cmp(&a.0));
    near.truncate(5);
    let join = |names: Vec<&str>| names.join(", ");
    let packs = packs(rt);
    let mut out = format!("There is no skill '{said}'.");
    if !near.is_empty() {
        out.push_str(&format!(" The nearest: {}.", join(near.into_iter().map(|(_, n)| n).collect())));
    }
    let single: Vec<&str> = all.iter().filter(|o| o.skill.plugin.is_none() && o.skill.listed).map(|o| o.opens.as_str()).collect();
    if !single.is_empty() {
        out.push_str(&format!(" Skills by themselves: {}.", join(single)));
    }
    if !packs.is_empty() {
        out.push_str(&format!(" Plugins, each opened by its name to see its skills: {}.", join(packs.iter().filter(|p| !p.skills.is_empty()).map(|p| p.name.as_str()).collect())));
    }
    out
}

/// The skills of these plugins as they open here, each with what it is for.
pub fn of(rt: &Runtime, plugin: &str) -> Vec<Skill> {
    let packs = packs(rt);
    // One replaced since the session began is there twice: the newer counts.
    let Some(pack) = packs.iter().rev().find(|p| p.name.eq_ignore_ascii_case(plugin)) else { return Vec::new() };
    all(rt).into_iter().filter(|o| pack.skills.contains(&o.skill.path)).map(|o| o.skill).collect()
}

/// What is inside a plugin that came since the session began, for whoever
/// opens it by its name.
pub fn contents(rt: &Runtime, plugin: &str) -> Option<String> {
    let pack = packs(rt).into_iter().find(|p| p.name == plugin)?;
    let skills: String = of(rt, plugin).iter().map(|s| format!("- {}: {}\n", s.name, s.description)).collect();
    let mut out = format!("{}: {}\n", pack.name, if pack.description.is_empty() { pack.brings() } else { pack.description.clone() });
    if !skills.is_empty() {
        out.push_str(&format!("\nSkills (open one with the Skill tool before you use it):\n{skills}"));
    }
    if let Some(later) = crate::plugins::when(&pack) {
        out.push_str(&format!("\n{later}\n"));
    }
    Some(out)
}

/// `text` has `name` in it as a name: one that is a plain word (`light`)
/// counts only where it is set apart from the sentence.
fn speaks_of(text: &str, name: &str) -> bool {
    let part = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_');
    let plain = !name.contains(['-', '_', ':']);
    !name.is_empty() && text.match_indices(name).any(|(at, _)| {
        let (before, after) = (&text[..at], &text[at + name.len()..]);
        !before.ends_with(part) && !after.starts_with(part) && (!plain || before.ends_with(['`', '/', '*', '$', '"']) || after.starts_with('/'))
    })
}

/// What stands beside a skill when it is opened: which skills are inside
/// it, by what name those it speaks of open here, and what it needs.
pub fn beside(rt: &Runtime, skill: &Skill) -> String {
    let mut out = String::new();
    if !skill.needs.is_empty() {
        out.push_str(&format!("Its maker says it needs: {}\n", skill.needs));
    }
    let Some(part) = &skill.plugin else { return out };
    let Some(pack) = packs(rt).into_iter().find(|p| p.root == part.root) else { return out };
    out.extend(crate::plugins::lacking(&rt.config_dir, &pack).into_iter().map(|l| format!("{l}\n")));
    let all = all(rt);
    let sisters = || all.iter().filter(|o| o.skill.path != skill.path && o.skill.plugin.as_ref().is_some_and(|p| p.root == part.root));
    let list = |names: Vec<&One>| names.iter().map(|o| o.opens.as_str()).collect::<Vec<_>>().join(", ");
    let whole = skill.base_dir == part.root;
    let inside: Vec<&One> = sisters().filter(|o| !whole && o.skill.base_dir.starts_with(&skill.base_dir)).collect();
    // The maker's name for a sister, where it opens by another name or is
    // not in the list.
    let given = |o: &One| o.skill.base_dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let named: Vec<&One> = sisters().filter(|o| !inside.iter().any(|i| i.skill.path == o.skill.path)).filter(|o| {
        let plain = o.opens.strip_prefix(&format!("{}:", part.name)).unwrap_or(&o.opens);
        (plain != o.opens || !pack.skills.contains(&o.skill.path)) && (speaks_of(&skill.body, plain) || speaks_of(&skill.body, &given(o)))
    }).collect();
    if !inside.is_empty() {
        out.push_str(&format!("Inside it are more skills, each opened with the Skill tool by its name: {}\n", list(inside)));
    }
    if !named.is_empty() {
        out.push_str(&format!("Skills it speaks of, by the names that open them here: {}\n", list(named)));
    }
    out
}

#[cfg(test)]
mod tests;
