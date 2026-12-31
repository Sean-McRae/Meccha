//! `/config`: every setting a person may change, on one page, with its
//! value and where that comes from. A change is saved to the user's own
//! files and used at once. A folder's settings are shown where they decide,
//! and never written here.

use super::*;
use crate::input::Key;
use crate::page::{self, Page};
use std::time::Duration;

/// Where a setting is saved.
#[derive(Clone, Copy)]
enum Saved {
    /// `config.json`, which only the user writes.
    Config(&'static [&'static str]),
    /// The user's `settings.json`; a folder may have its own value.
    Settings(&'static [&'static str]),
    /// `config.json`, unless the user's `settings.json` has it already.
    Either(&'static [&'static str], &'static [&'static str]),
    /// The command that Enter runs saves it.
    ByCommand,
}

/// A value: as JSON, as a person reads it, and what it means.
struct Opt(&'static str, &'static str, &'static str);

struct Setting {
    section: &'static str,
    label: &'static str,
    what: What,
    saved: Saved,
    /// The first one is the default. None: Enter opens the command.
    options: &'static [Opt],
    /// What Enter runs, and whether the page comes back after it.
    opens: Option<(&'static str, bool)>,
    about: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum What {
    Provider,
    Model,
    Effort,
    LookFirst,
    Camera,
    Permissions,
    Sandbox,
    Review,
    Security,
    Logins,
    Theme,
    Motion,
    ScreenReader,
    Voice,
    Polish,
    Notify,
    Desktop,
    Title,
    Questions,
    Advisers,
    Agents,
    Methods,
    Recheck,
    Remember,
    Tidy,
    Memory,
    OwnCursor,
    SharedMouse,
    Pictures,
    PicturesLimit,
    Autonomy,
}

pub(crate) const SUBCOMMANDS: &[(&str, &str)] = &[("set <setting> <value>", "Change one setting, by its name")];

const ON_OFF: &[Opt] = &[Opt("true", "on", ""), Opt("false", "off", "")];
const OFF_ON: &[Opt] = &[Opt("false", "off", ""), Opt("true", "on", "")];

const SETTINGS: &[Setting] = &[
    Setting { section: "Model", label: "Provider", what: What::Provider, saved: Saved::ByCommand, options: &[], opens: Some(("/provider", true)), about: "The service or local server that runs the model" },
    Setting { section: "Model", label: "Model", what: What::Model, saved: Saved::ByCommand, options: &[], opens: Some(("/model", true)), about: "The model for this session; the one you connect with /provider is kept" },
    Setting {
        section: "Model",
        label: "Reasoning",
        what: What::Effort,
        saved: Saved::Config(&["provider", "effort"]),
        options: &[Opt("null", "automatic", "As much as the model does by itself"), Opt("\"off\"", "off", "Answers without thinking first"), Opt("\"low\"", "low", ""), Opt("\"medium\"", "medium", ""), Opt("\"high\"", "high", ""), Opt("\"max\"", "most", "Slowest and most thorough")],
        opens: None,
        about: "How long the model thinks before it acts, from the next session on",
    },
    Setting { section: "Work", label: "Look first", what: What::LookFirst, saved: Saved::Config(&["lookFirst"]), options: ON_OFF, opens: None, about: "Look at the real thing on the web before starting work that rests on it" },
    Setting { section: "Work", label: "Camera", what: What::Camera, saved: Saved::Config(&["camera"]), options: OFF_ON, opens: None, about: "New: see you through your camera when you ask for it. Small pictures go to your model's server, and none is kept unless you say so" },
    Setting { section: "Work", label: "Second opinion", what: What::Review, saved: Saved::Either(&["autoVerify"], &["auto_verify"]), options: ON_OFF, opens: None, about: "Have larger changes reviewed by a separate agent" },
    Setting {
        section: "Work",
        label: "Agents at once",
        what: What::Agents,
        saved: Saved::Config(&["max_parallel_agents"]),
        options: &[Opt("\"auto\"", "automatic", "As many as the model serves well"), Opt("1", "1", ""), Opt("2", "2", ""), Opt("4", "4", ""), Opt("8", "8", ""), Opt("16", "16", "")],
        opens: Some(("/swarm", false)),
        about: "How many agents may work side by side",
    },
    Setting {
        section: "Work",
        label: "Questions",
        what: What::Questions,
        saved: Saved::Settings(&["missions", "questionDeadlineSecs"]),
        options: &[Opt("300", "wait 5 minutes", ""), Opt("900", "wait 15 minutes", ""), Opt("3600", "wait an hour", ""), Opt("0", "do not wait", "Decided at once, and you can overrule it"), Opt("60", "wait a minute", "")],
        opens: None,
        about: "How long a mission's question waits for you before Meccha decides it",
    },
    Setting { section: "Work", label: "Advisers", what: What::Advisers, saved: Saved::Settings(&["missions", "collectiveSize"]), options: &[Opt("3", "3", ""), Opt("4", "4", ""), Opt("5", "5", "")], opens: None, about: "How many independent advisers Meccha hears before it decides a question you did not answer in time" },
    Setting {
        section: "Safety",
        label: "Permissions",
        what: What::Permissions,
        saved: Saved::Either(&["permissions", "defaultMode"], &["permission_mode"]),
        // Bypass is not one arrow press away: Enter leads to it.
        options: &[Opt("\"default\"", "ask first", ""), Opt("\"acceptEdits\"", "accept edits", ""), Opt("\"plan\"", "plan only", ""), Opt("\"dontAsk\"", "never ask", "")],
        opens: Some(("/permissions", true)),
        about: "",
    },
    Setting {
        section: "Safety",
        label: "Sandbox",
        what: What::Sandbox,
        saved: Saved::Settings(&["sandbox", "mode"]),
        options: &[Opt("\"off\"", "off", "Commands run as you would run them"), Opt("\"workspace-write\"", "write here only", "Commands write only in this folder, without network"), Opt("\"read-only\"", "read only", "Commands change nothing, without network")],
        opens: None,
        about: "",
    },
    Setting { section: "Safety", label: "Trust and secrets", what: What::Security, saved: Saved::ByCommand, options: &[], opens: Some(("/security", false)), about: "Whether this folder's own settings count, which hosts may be reached, known secrets" },
    Setting {
        section: "Safety",
        label: "Browser sign-ins",
        what: What::Logins,
        saved: Saved::Config(&["browser", "keep_logins"]),
        options: &[Opt("true", "keep", "Sites know you again next time; only you can read them"), Opt("false", "keep none", "The browser forgets every sign-in when it closes")],
        opens: Some(("/browser", true)),
        about: "",
    },
    Setting {
        section: "Computer",
        label: "Autonomy",
        what: What::Autonomy,
        saved: Saved::Config(&["computer", "autonomy"]),
        options: &[Opt("\"ask\"", "ask me", "Asks as Permissions says, and before it works in a program or on a site, sends, deletes, shares or buys"), Opt("\"full\"", "full autonomy", "Never asks: runs commands, changes files, works in your programs, sends, deletes, shares and buys by itself")],
        opens: None,
        about: "Whether the work stops for your yes",
    },
    Setting { section: "Computer", label: "Own cursor", what: What::OwnCursor, saved: Saved::Config(&["computer", "own_cursor"]), options: ON_OFF, opens: None, about: "Show where Meccha points and clicks on the desktop" },
    Setting {
        section: "Computer",
        label: "Shared mouse",
        what: What::SharedMouse,
        saved: Saved::Config(&["computer", "shared_mouse"]),
        options: &[Opt("\"ask\"", "ask me", ""), Opt("\"idle\"", "when I am idle", "In a pause of yours, for a moment"), Opt("\"never\"", "never", "Meccha says what it could not do")],
        opens: None,
        about: "Use my mouse and keyboard when a program listens to nothing else",
    },
    Setting {
        section: "Computer",
        label: "Pictures it saw",
        what: What::Pictures,
        saved: Saved::Config(&["computer", "pictures"]),
        options: &[Opt("\"keep\"", "keep", "Until you delete them"), Opt("30", "30 days", "After the chat was last used"), Opt("90", "90 days", "After the chat was last used")],
        opens: None,
        about: "How long the pictures of programs and pages stay with the chat, for reports and guides; only you can read them, and what a report uses stays",
    },
    Setting {
        section: "Computer",
        label: "Pictures per chat",
        what: What::PicturesLimit,
        saved: Saved::Config(&["computer", "pictures_limit"]),
        options: &[Opt("null", "no limit", ""), Opt("500", "500 MB", ""), Opt("2000", "2 GB", "")],
        opens: None,
        about: "When the pictures of one chat take more, the oldest go; what a report uses stays",
    },
    Setting { section: "Look", label: "Theme", what: What::Theme, saved: Saved::ByCommand, options: &[], opens: Some(("/appearance", true)), about: "Colours, light or dark, and the background, with a live preview" },
    Setting {
        section: "Look",
        label: "Motion",
        what: What::Motion,
        saved: Saved::Config(&["motion"]),
        options: &[Opt("null", "automatic", "Everything moves; over ssh only colours change"), Opt("\"full\"", "full", ""), Opt("\"subtle\"", "subtle", "Colours change, nothing travels"), Opt("\"off\"", "off", "Nothing but the clock is redrawn")],
        opens: None,
        about: "How much moves on the screen",
    },
    Setting { section: "Look", label: "Screen reader", what: What::ScreenReader, saved: Saved::Config(&["screen_reader"]), options: OFF_ON, opens: None, about: "Plain lines, without rules, running clocks or redraws" },
    Setting { section: "Input", label: "Voice", what: What::Voice, saved: Saved::ByCommand, options: &[], opens: Some(("/voice", false)), about: "Speak instead of typing; recognized on this machine" },
    Setting {
        section: "Input",
        label: "Prompt polish",
        what: What::Polish,
        saved: Saved::Config(&["polish"]),
        options: &[Opt("\"on\"", "on", "What was sent is shown under your prompt"), Opt("\"preview\"", "ask me", "You see the clearer prompt first"), Opt("\"off\"", "off", "Sent as you typed it")],
        opens: None,
        about: "Turn what you type into a clear prompt before it is sent",
    },
    Setting {
        section: "Notices",
        label: "Notify me",
        what: What::Notify,
        saved: Saved::Settings(&["notify", "when"]),
        options: &[Opt("\"away\"", "when I am away", ""), Opt("\"always\"", "always", ""), Opt("\"never\"", "never", "")],
        opens: Some(("/notify", false)),
        about: "Tell you when something needs you or is done",
    },
    Setting { section: "Notices", label: "On the desktop too", what: What::Desktop, saved: Saved::Settings(&["notify", "desktop"]), options: OFF_ON, opens: None, about: "Also as a notification of your system" },
    Setting { section: "Notices", label: "Window title", what: What::Title, saved: Saved::Settings(&["terminal", "title"]), options: ON_OFF, opens: None, about: "Show in the title of the terminal's window what Meccha is doing" },
    Setting { section: "Memory", label: "Keep what worked", what: What::Methods, saved: Saved::Settings(&["memory", "keepMethods"]), options: ON_OFF, opens: None, about: "When a check proves a result, note the steps for similar work, on this machine only" },
    Setting { section: "Memory", label: "Remember by itself", what: What::Remember, saved: Saved::Settings(&["memory", "remember"]), options: OFF_ON, opens: None, about: "While you are quiet, keep what goes on holding of what you wrote, for later chats" },
    Setting { section: "Memory", label: "Merge what is twice", what: What::Tidy, saved: Saved::Settings(&["memory", "tidy"]), options: OFF_ON, opens: None, about: "While you are quiet, make one of what is remembered twice, also in other words" },
    Setting { section: "Memory", label: "Recheck notes", what: What::Recheck, saved: Saved::Settings(&["memory", "verifyWhenIdle"]), options: ON_OFF, opens: None, about: "While idle in the background, check notes that became doubtful" },
    Setting { section: "Memory", label: "Memory", what: What::Memory, saved: Saved::ByCommand, options: &[], opens: Some(("/memory", true)), about: "What Meccha remembers: read it, change it, forget it" },
];

/// Who decided a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    Default,
    You,
    Folder,
    /// The command line, the environment or a key pressed since.
    Session,
}

impl Source {
    fn word(self) -> &'static str {
        match self {
            Source::Default => "default",
            Source::You => "yours",
            Source::Folder => "this folder",
            Source::Session => "this session",
        }
    }
}

fn parsed(json: &str) -> Value {
    serde_json::from_str(json).unwrap_or(Value::Null)
}

fn at<'a>(root: &'a Value, path: &[&str]) -> Option<&'a Value> {
    path.iter().try_fold(root, |v, key| v.get(key)).filter(|v| !v.is_null())
}

pub(super) fn read_json(path: &Path) -> Value {
    std::fs::read_to_string(path).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or(Value::Null)
}

/// The files as they are now.
struct Files {
    config: Value,
    user: Value,
    /// The folder's, the one that wins first; only what it may decide.
    folder: Vec<Value>,
}

impl Files {
    fn read(agent: &Agent) -> Self {
        let cwd = &agent.runtime.cwd;
        let trusted = !crate::security::trust::state(&agent.runtime.config_dir, cwd).restricted() || agent.runtime.loaded.restricted.is_empty();
        let read = |name: &str| {
            let path = cwd.join(name);
            // A session that did not load it is not decided by it.
            let loaded = agent.runtime.loaded.setting_files.iter().any(|f| Path::new(f) == path);
            loaded.then(|| crate::context::folder_settings(read_json(&path), trusted))
        };
        let mut config = read_json(&crate::config::config_file());
        // Polish may have more to it than its mode.
        if let Some(mode) = config.pointer("/polish/mode").cloned() {
            config["polish"] = mode;
        }
        Self {
            config,
            user: read_json(&agent.runtime.config_dir.join("settings.json")),
            folder: [".meccha/settings.local.json", ".meccha/settings.json"].into_iter().filter_map(read).collect(),
        }
    }

    /// The value that wins among the files.
    fn decided(&self, saved: Saved) -> Option<(Value, Source)> {
        let (settings, config) = match saved {
            Saved::Config(path) => (None, Some(path)),
            Saved::Settings(path) => (Some(path), None),
            Saved::Either(settings, config) => (Some(settings), Some(config)),
            Saved::ByCommand => return None,
        };
        let folder = settings.and_then(|path| self.folder.iter().find_map(|f| at(f, path)));
        folder.map(|v| (v.clone(), Source::Folder)).or_else(|| {
            let mine = settings.and_then(|path| at(&self.user, path)).or_else(|| config.and_then(|path| at(&self.config, path)));
            mine.map(|v| (v.clone(), Source::You))
        })
    }
}

/// The value in use now.
fn now(agent: &Agent, setting: &Setting, files: &Files) -> Value {
    let settings = &agent.runtime.loaded.settings;
    match setting.what {
        What::Permissions => json!(agent.permissions.chosen_mode().to_string()),
        What::Sandbox => json!(settings.sandbox.mode.as_deref().unwrap_or("off")),
        What::Review => json!(agent.runtime.auto_verify),
        What::LookFirst => json!(agent.runtime.app_config.look_first.unwrap_or(true)),
        What::Camera => json!(agent.runtime.app_config.camera.unwrap_or(false)),
        What::Agents => crate::swarm::limit().to_value(),
        What::Logins => json!(crate::browser::kept::logins_kept_in().is_some()),
        What::Questions => json!(settings.missions.deadline_secs(false)),
        What::Advisers => json!(settings.missions.collective()),
        What::Motion if crate::motion::is_default() => Value::Null,
        What::Motion => json!(crate::motion::level().name()),
        What::ScreenReader => json!(crate::motion::screen_reader()),
        What::Polish => json!(crate::polish::settings(&agent.runtime.app_config).mode.name()),
        What::Notify => json!(settings.notify.when.as_deref().unwrap_or("away")),
        What::Desktop => json!(supervise::notify_prefs(agent).desktop.unwrap_or(false)),
        What::Title => json!(settings.terminal.title.unwrap_or(true)),
        What::Methods => json!(settings.memory.limits().keep_methods),
        What::Remember => json!(crate::memory::tidy::May::by(&settings.memory).remember),
        What::Tidy => json!(crate::memory::tidy::May::by(&settings.memory).merge),
        What::Recheck => json!(settings.memory.limits().verify_when_idle),
        What::OwnCursor => json!(crate::tools::computer::own_cursor(&agent.runtime.app_config)),
        What::SharedMouse => json!(crate::tools::computer::shared_mouse(&agent.runtime.app_config)),
        What::Pictures => crate::kept::days(&agent.runtime.app_config).map_or(json!("keep"), |d| json!(d)),
        What::PicturesLimit => json!(crate::kept::limit(&agent.runtime.app_config)),
        What::Autonomy => json!(if agent.permissions.chose_full_autonomy() { "full" } else { "ask" }),
        // Fixed when the session starts: what is saved is what comes.
        What::Effort => files.decided(setting.saved).map(|(v, _)| v).unwrap_or(Value::Null),
        _ => Value::Null,
    }
}

/// What a setting without values of its own is at.
fn shown(agent: &Agent, what: What) -> String {
    match what {
        What::Provider => provider_line(agent),
        What::Model => crate::setup::shown_model(&agent.model).unwrap_or("not set").to_string(),
        What::Theme => theme::choice().describe(),
        What::Voice => voice_setting_line(),
        What::Security if !agent.runtime.loaded.restricted.is_empty() => "restricted folder".to_string(),
        What::Security => match crate::security::trust::state(&agent.runtime.config_dir, &agent.runtime.cwd) {
            crate::security::trust::TrustState::Trusted => "trusted folder".to_string(),
            _ => "nothing to trust here".to_string(),
        },
        What::Memory => {
            let lessons = evolve::load_lessons(&agent.runtime.cwd).len();
match lessons {
                0 => "nothing asked yet".to_string(),
                1 => "1 thing you asked for".to_string(),
                n => format!("{n} things you asked for"),
            }
        }
        _ => String::new(),
    }
}

/// Use `value` from now on in this session.
fn apply(agent: &mut Agent, what: What, value: &Value) -> Option<String> {
    let text = || value.as_str().map(str::to_string);
    match what {
        What::Permissions => {
            if let Some(mode) = value.as_str().and_then(|m| m.parse().ok()) {
                agent.permissions.set_users_mode(mode);
            }
            return None;
        }
        What::Agents => {
            if let Some(limit) = crate::swarm::Limit::from_value(value) {
                crate::swarm::set_limit(limit);
            }
            return None;
        }
        What::Motion | What::ScreenReader => {
            crate::motion::settings_changed();
            return None;
        }
        What::Logins => {
            // One that is open goes on as it was opened.
            let keep = value.as_bool().unwrap_or(true);
            crate::browser::kept::keep_logins_in(keep.then(crate::tools::browser::logins_dir));
            return Some("Counts from the next browser that opens".to_string());
        }
        _ => {}
    }
    if what == What::Autonomy {
        if let Err(why) = agent.permissions.choose_full_autonomy(value == "full", "in /config") {
            return Some(why);
        }
    }
    let runtime = commands::runtime_mut(agent);
    let settings = &mut runtime.loaded.settings;
    match what {
        What::Sandbox => settings.sandbox.mode = text(),
        What::Review => runtime.auto_verify = value.as_bool().unwrap_or(true),
        What::LookFirst => runtime.app_config.look_first = value.as_bool(),
        What::Camera => runtime.app_config.camera = value.as_bool(),
        What::OwnCursor | What::SharedMouse | What::Pictures | What::PicturesLimit | What::Autonomy => {
            let key = match what {
                What::OwnCursor => "own_cursor",
                What::SharedMouse => "shared_mouse",
                What::Pictures => "pictures",
                What::PicturesLimit => "pictures_limit",
                _ => "autonomy",
            };
            let _ = crate::config::set_json_key(runtime.app_config.computer.get_or_insert(Value::Null), &[key], Some(value.clone()));
        }
        What::Questions => settings.missions.question_deadline_secs = value.as_u64(),
        What::Advisers => settings.missions.collective_size = value.as_u64().map(|n| n as usize),
        What::Notify => settings.notify.when = text(),
        What::Desktop => settings.notify.desktop = value.as_bool(),
        What::Title => settings.terminal.title = value.as_bool(),
        What::Methods => settings.memory.keep_methods = value.as_bool(),
        What::Remember => settings.memory.remember = value.as_bool(),
        What::Tidy => settings.memory.tidy = value.as_bool(),
        What::Recheck => settings.memory.verify_when_idle = value.as_bool(),
        _ => {}
    }
    match what {
        What::Sandbox => {
            let runtime = agent.runtime.clone();
            let resolved = crate::tools::sandbox::configure(&agent.permissions, &runtime.loaded.settings.sandbox, &runtime.cwd, &runtime.add_dirs);
            if let crate::tools::sandbox::Resolved::Unavailable(why) = resolved {
                return Some(format!("Saved, but there is no sandbox here: {why}"));
            }
        }
        What::Notify | What::Desktop | What::Title => supervise::configure_notices(agent),
        // One that is open is shut with it.
        What::Camera if value != true => crate::tools::watch::stop_camera(&agent.session_id),
        _ => {}
    }
    None
}

/// Save `value` as the user's; the default is no entry at all.
fn save(agent: &Agent, setting: &Setting, value: &Value, files: &Files) -> Result<()> {
    let is_default = parsed(setting.options[0].0) == *value;
    let entry = (!is_default).then(|| value.clone());
    if setting.what == What::Polish {
        let mode = value.as_str().and_then(crate::polish::PolishMode::parse).unwrap_or(crate::polish::PolishMode::Off);
        return crate::polish::set_mode(mode);
    }
    let in_config = |path: &[&str]| {
        let mut result = Ok(());
        crate::config::update_app_config(|app| {
            result = (|| {
                let mut value = serde_json::to_value(&*app)?;
                crate::config::set_json_key(&mut value, path, entry.clone())?;
                *app = serde_json::from_value(value)?;
                Ok(())
            })();
        })?;
        result
    };
    let in_settings = |path: &[&str]| crate::config::update_user_settings(&agent.runtime.config_dir, path, entry.clone());
    // They choose it here: it counts, also where the file said so already.
    let also = if setting.what == What::Autonomy { vec![crate::security::agreed::AUTONOMY.to_string()] } else { Vec::new() };
    crate::security::agreed::by_the_person(&agent.runtime.config_dir, &also, || match setting.saved {
        Saved::Config(["provider", ..]) if files.config.get("provider").is_none_or(Value::is_null) => Err(anyhow!("connect a provider with /provider first")),
        Saved::Config(path) => in_config(path),
        Saved::Settings(path) => in_settings(path),
        Saved::Either(settings, _) if at(&files.user, settings).is_some() => in_settings(settings),
        Saved::Either(_, config) => in_config(config),
        Saved::ByCommand => Ok(()),
    })
}

/// One row, ready to be shown.
struct Row {
    setting: &'static Setting,
    value: String,
    /// What the value means, and what the setting is for.
    about: String,
    source: Option<Source>,
}

fn row(agent: &Agent, setting: &'static Setting, files: &Files) -> Row {
    if setting.options.is_empty() {
        return Row { setting, value: meccha_stage::clean::clean(&shown(agent, setting.what)), about: setting.about.to_string(), source: None };
    }
    let value = now(agent, setting, files);
    let option = setting.options.iter().find(|o| parsed(o.0) == value);
    let label = match (option, setting.what, &value) {
        (Some(option), _, _) => option.1.to_string(),
        (None, What::Permissions, _) => mode_name(agent.permissions.chosen_mode()).to_string(),
        (None, What::Questions, Value::Number(n)) => format!("wait {}", crate::mission::short_duration(n.as_i64().unwrap_or(0))),
        (None, _, Value::String(s)) => meccha_stage::clean::clean(s),
        (None, _, other) => other.to_string(),
    };
    let source = match files.decided(setting.saved) {
        Some((decided, source)) if decided == value => source,
        None if parsed(setting.options[0].0) == value => Source::Default,
        _ => Source::Session,
    };
    let means = match (setting.what, option) {
        (What::Permissions, _) if agent.permissions.full_autonomy() => "Comes back when full autonomy is switched off; choosing one that asks switches it off",
        (What::Permissions, _) => commands::mode_about(agent.permissions.chosen_mode()),
        (What::SharedMouse, _) if agent.permissions.full_autonomy() => "In full autonomy it is used without asking, whatever is chosen here, and in a pause of yours",
        (What::SharedMouse, _) if agent.permissions.users_bypass() && value != "never" => "With bypass permissions it is used without asking, in a pause of yours",
        (_, Some(option)) => option.2,
        _ => "",
    };
    let about = [setting.about, means].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(". ");
    Row { setting, value: label, about, source: Some(source) }
}

struct ConfigPage<'a> {
    agent: &'a mut Agent,
    color: bool,
    files: Files,
    at: What,
    query: String,
    notice: String,
    /// The command Enter asked for, and whether to come back.
    open: Option<(&'static str, bool)>,
    /// What was changed: its label, the value before, the value now.
    changed: Vec<(&'static str, String, String)>,
    /// Full autonomy is not one key press away: the second one in a row
    /// counts.
    once: bool,
    sure: bool,
}

impl<'a> ConfigPage<'a> {
    fn new(agent: &'a mut Agent, at: What, query: &str, color: bool) -> Self {
        let files = Files::read(agent);
        Self { agent, color, files, at, query: query.to_string(), notice: String::new(), open: None, changed: Vec::new(), once: false, sure: false }
    }

    fn found(&self) -> Vec<&'static Setting> {
        let words: Vec<String> = self.query.to_lowercase().split_whitespace().map(str::to_string).collect();
        let text = |s: &Setting| format!("{} {} {} {}", s.section, s.label, s.about, s.options.iter().map(|o| o.1).collect::<Vec<_>>().join(" ")).to_lowercase();
        // What is called so comes before what only mentions it.
        let mut found: Vec<&Setting> = SETTINGS.iter().filter(|s| words.iter().all(|w| text(s).contains(w))).collect();
        if !words.is_empty() {
            found.sort_by_key(|s| !words.iter().all(|w| s.label.to_lowercase().contains(w)));
        }
        found
    }

    fn step(&mut self, by: isize) {
        let found = self.found();
        let here = found.iter().position(|s| s.what == self.at).unwrap_or(0) as isize;
        if let Some(setting) = found.get((here + by).clamp(0, found.len().saturating_sub(1) as isize) as usize) {
            self.at = setting.what;
        }
    }

    fn current(&self) -> Option<&'static Setting> {
        let found = self.found();
        found.iter().find(|s| s.what == self.at).or(found.first()).copied()
    }

    /// Take the value `by` places from the one in use.
    fn change(&mut self, by: isize) {
        let Some(setting) = self.current() else { return };
        self.at = setting.what;
        if setting.options.is_empty() {
            self.notice = "Enter opens it".to_string();
            return;
        }
        let count = setting.options.len() as isize;
        let value = now(self.agent, setting, &self.files);
        let to = match setting.options.iter().position(|o| parsed(o.0) == value) {
            Some(here) => (here as isize + by).rem_euclid(count),
            // A value of the user's own: the default is next.
            None => 0,
        };
        let to = &setting.options[to as usize];
        if setting.what == What::Autonomy && to.0.contains("full") && !self.sure {
            self.once = true;
            self.notice = "Once more to switch it on: it then sends, deletes and buys without asking".to_string();
            return;
        }
        self.put(setting, to);
    }

    fn put(&mut self, setting: &'static Setting, option: &'static Opt) {
        let before = row(self.agent, setting, &self.files).value;
        let value = parsed(option.0);
        if setting.what == What::Autonomy && value == "full" {
            // Not even saved when it is no choice of theirs.
            if let Err(why) = crate::security::daemon_guard::refuse_from_agent("switch on full autonomy") {
                self.notice = format!("Not saved: {why}");
                return;
            }
        }
        if let Err(err) = save(self.agent, setting, &value, &self.files) {
            self.notice = format!("Not saved: {err:#}");
            return;
        }
        self.files = Files::read(self.agent);
        // A folder's own value stays in force; a mode chosen here is for now.
        let decided = self.files.decided(setting.saved);
        let folder = decided.as_ref().filter(|(v, source)| *source == Source::Folder && *v != value).map(|(v, _)| v.clone());
        let used = match &folder {
            Some(theirs) if setting.what != What::Permissions => theirs.clone(),
            _ => value,
        };
        if let Some(problem) = apply(self.agent, setting.what, &used) {
            self.notice = problem;
        } else if folder.is_some() {
            self.notice = "Saved as yours, but this folder's own settings decide here".to_string();
        } else if now(self.agent, setting, &self.files) != used {
            self.notice = "Saved, but how this session was started decides until the next one".to_string();
        }
        note_change(&mut self.changed, setting.label, before, option.1.to_string());
    }

    /// Where the selected setting is kept.
    fn place(&self, row: &Row) -> String {
        let config = || theme::short_path(&crate::config::config_file());
        let user = || theme::short_path(&self.agent.runtime.config_dir.join("settings.json"));
        let kept = match row.setting.saved {
            Saved::Config(_) => config(),
            Saved::Settings(_) => user(),
            Saved::Either(path, _) if at(&self.files.user, path).is_some() => user(),
            Saved::Either(..) => config(),
            Saved::ByCommand => return format!("{} opens it", row.setting.opens.map(|(c, _)| c).unwrap_or("enter")),
        };
        match row.source {
            Some(Source::Folder) => "Decided by this folder's .meccha settings; your own value is used everywhere else".to_string(),
            Some(Source::Session) => format!("For this session; yours is saved in {kept}"),
            Some(Source::You) => format!("Yours, in {kept}"),
            _ => format!("The default; a change is saved in {kept}"),
        }
    }
}

/// Keep the last word on each setting; one that is back where it was has
/// not changed.
fn note_change(changed: &mut Vec<(&'static str, String, String)>, label: &'static str, before: String, now: String) {
    match changed.iter_mut().find(|(l, ..)| *l == label) {
        Some(entry) => entry.2 = now,
        None => changed.push((label, before, now)),
    }
    changed.retain(|(_, before, now)| before != now);
}

const SECTION_W: usize = 10;
const LABEL_W: usize = 20;

/// The rows of the list, and where the selected one is.
fn list(rows: &[Row], here: Option<What>, width: usize, color: bool) -> (Vec<String>, usize) {
    let muted = |text: &str| theme::paint_hex(theme::MUTED, text, color);
    let sections = width >= 80;
    let lead = if sections { SECTION_W } else { 0 };
    let source_w = if width >= 56 { 14 } else { 0 };
    let room = width.saturating_sub(4 + lead + LABEL_W + source_w).max(8);
    let (mut out, mut at) = (Vec::new(), 0);
    let mut section = "";
    for row in rows {
        let begins = row.setting.section != section;
        if begins && !section.is_empty() {
            out.push(String::new());
        }
        section = row.setting.section;
        let chosen = here == Some(row.setting.what);
        if chosen {
            at = out.len();
        }
        let pointer = if chosen { theme::paint_bold(theme::BRAND, theme::glyph::POINTER, color) } else { " ".into() };
        let label = if chosen { theme::paint_bold(theme::BRAND, row.setting.label, color) } else { theme::paint_hex(theme::TEXT, row.setting.label, color) };
        let fits = |text: &str, room: usize| theme::truncate_visible(text, room);
        // A changed value is not only told by its colour: its source says so.
        let value = match chosen && !row.setting.options.is_empty() {
            true => theme::paint_bold(theme::BRAND, &format!("‹ {} ›", fits(&row.value, room.saturating_sub(6))), color),
            false => theme::paint_hex(if row.source == Some(Source::Default) { theme::MUTED } else { theme::TEXT }, &fits(&row.value, room.saturating_sub(2)), color),
        };
        let source = row.source.map(Source::word).unwrap_or("");
        let source = if source_w == 0 { String::new() } else { theme::paint_hex(if row.source == Some(Source::Folder) { theme::WARNING } else { theme::SUBTLE }, source, color) };
        let head = theme::pad_visible(&if begins && sections { muted(section) } else { String::new() }, lead);
        out.push(format!("  {head}{pointer} {}{}{source}", theme::pad_visible(&label, LABEL_W), theme::pad_visible(&value, room)).trim_end().to_string());
    }
    (out, at)
}

impl Page for ConfigPage<'_> {
    fn rows(&mut self, width: usize, height: usize) -> Vec<String> {
        let color = self.color;
        let found = self.found();
        if !found.iter().any(|s| s.what == self.at) {
            self.at = found.first().map(|s| s.what).unwrap_or(self.at);
        }
        let rows: Vec<Row> = found.iter().map(|s| row(self.agent, s, &self.files)).collect();
        let (lines, at) = list(&rows, Some(self.at), width, color);
        let mut out = vec![if self.query.is_empty() {
            sheet_title("Config", "a change is saved and used at once", width, color)
        } else {
            format!("  {}  {}", theme::paint_bold(theme::TEXT, "Config", color), theme::paint_bold(theme::BRAND, &format!("{}▏", self.query), color))
        }];
        out.push(String::new());
        // Below the list: what the selected one is, where it is kept.
        let mut below: Vec<String> = Vec::new();
        if let Some(row) = rows.iter().find(|r| r.setting.what == self.at) {
            let about = theme::wrap_plain(&row.about, width.saturating_sub(4));
            below.extend(about.iter().take(2).map(|l| format!("  {}", theme::paint_hex(theme::TEXT, l, color))));
            let place = if self.notice.is_empty() { theme::paint_hex(theme::MUTED, &self.place(row), color) } else { theme::paint_hex(theme::WARNING, &self.notice, color) };
            below.push(format!("  {}", theme::truncate_visible(&place, width.saturating_sub(4))));
        } else {
            below.push(format!("  {}", theme::paint_hex(theme::MUTED, "No setting is called that", color)));
        }
        below.resize(3, String::new());
        let body = height.saturating_sub(out.len() + below.len() + 3).max(1);
        let top = crate::viewer::pager::reveal(0, at, at + 1, lines.len(), body);
        out.extend(lines.into_iter().skip(top).take(body));
        out.resize(height.saturating_sub(below.len() + 2), String::new());
        out.extend(below);
        out.push(String::new());
        let setting = self.current();
        let mut keys = Vec::new();
        if setting.is_some_and(|s| !s.options.is_empty()) {
            keys.push(("←→", "change"));
        }
        if setting.is_some_and(|s| s.opens.is_some()) {
            keys.push(("enter", if setting.is_some_and(|s| s.options.is_empty()) { "open" } else { "more" }));
        }
        keys.extend([("esc", if self.query.is_empty() { "done" } else { "show all" }), ("↑↓", "choose"), ("type", "to search")]);
        out.push(page::footer(&keys, width, color));
        out
    }

    fn key(&mut self, key: Key) -> bool {
        self.notice.clear();
        self.sure = std::mem::take(&mut self.once);
        match key {
            Key::Ctrl('c' | 'd') => return false,
            Key::Esc if self.query.is_empty() => return false,
            Key::Esc => self.query.clear(),
            Key::Up | Key::Ctrl('p') | Key::BackTab | Key::Mouse { button: 64, .. } => self.step(-1),
            Key::Down | Key::Ctrl('n') | Key::Tab | Key::Mouse { button: 65, .. } => self.step(1),
            Key::Home => self.step(isize::MIN / 2),
            Key::End => self.step(isize::MAX / 2),
            Key::PageUp => self.step(-8),
            Key::PageDown => self.step(8),
            Key::Left => self.change(-1),
            Key::Right => self.change(1),
            Key::Enter => match self.current().and_then(|s| s.opens) {
                Some(open) => {
                    self.open = Some(open);
                    return false;
                }
                None => self.change(1),
            },
            Key::Backspace => drop(self.query.pop()),
            Key::Char(' ') if self.query.is_empty() => self.change(1),
            Key::Char(c) => self.query.push(c),
            _ => {}
        }
        true
    }

    fn next_look(&self) -> Option<Duration> {
        None
    }
}

/// A name as one word of a command line: `Look first` is `look-first`.
fn one_word(name: &str) -> String {
    name.to_lowercase().split_whitespace().collect::<Vec<_>>().join("-")
}

/// `/config set <setting> <value>`.
fn set_config(agent: &mut Agent, words: &str, color: bool) {
    let (name, value) = words.split_once(char::is_whitespace).unwrap_or((words, ""));
    let value = one_word(value);
    let Some(setting) = SETTINGS.iter().find(|s| one_word(s.label) == name.to_lowercase()) else {
        return out_err(&format!("There is no setting {name} · /config lists them"), color);
    };
    let Some(option) = setting.options.iter().find(|o| one_word(o.1) == value || o.0.trim_matches('"').eq_ignore_ascii_case(&value)) else {
        let values: Vec<String> = setting.options.iter().map(|o| one_word(o.1)).collect();
        let opens = setting.opens.map(|(command, _)| format!("{command} changes it"));
        let how = if values.is_empty() { opens.unwrap_or_default() } else { format!("one of {}", values.join(", ")) };
        return out_usage(&format!("/config set {} <value> · {how}", one_word(setting.label)), color);
    };
    let mut page = ConfigPage::new(agent, setting.what, "", color);
    page.put(setting, option);
    let (notice, changed) = (std::mem::take(&mut page.notice), !page.changed.is_empty());
    if notice.starts_with("Not saved") {
        return out_err(&notice, color);
    }
    out_ok(&format!("{}: {}{}", setting.label, option.1, if changed { "" } else { " · as it was" }), color);
    if !notice.is_empty() {
        out_note(&notice, color);
    }
}

/// The page in a live session.
fn say_config(page: &ConfigPage) {
    use crate::live::page as md;
    let rows: Vec<Row> = page.found().iter().map(|s| row(page.agent, s, &page.files)).collect();
    if rows.is_empty() {
        return md::note(&format!("No setting has the words {} · /config lists all", page.query));
    }
    md::heading("Config", &format!("Yours are saved in {}. /config set <setting> <value> changes one.", theme::short_path(&crate::config::config_file())));
    let mut sections: Vec<&str> = rows.iter().map(|r| r.setting.section).collect();
    sections.dedup();
    for section in sections {
        md::say(&format!("### {section}"));
        let cells = |r: &Row| vec![r.setting.label.to_string(), r.value.clone(), r.source.map(Source::word).unwrap_or("").to_string(), r.about.clone()];
        md::table(&["Setting", "Value", "From", "What it does"], &rows.iter().filter(|r| r.setting.section == section).map(cells).collect::<Vec<_>>());
    }
    let settings = rows.iter().map(|r| {
        let s = r.setting;
        let mut actions: Vec<Value> = s.options.iter().map(|o| md::action(o.1, format!("/config set {} {}", one_word(s.label), one_word(o.1)))).collect();
        if let Some((command, _)) = s.opens {
            actions.push(md::action("More", if command == "/voice" { "/voice settings" } else { command }));
        }
        json!({"name": one_word(s.label), "label": s.label, "section": s.section, "value": r.value, "from": r.source.map(Source::word), "about": r.about, "kept": page.place(r), "actions": actions})
    });
    md::data("config", json!({"settings": settings.collect::<Vec<_>>()}));
}

/// `/config [word]`: the page, searched for `word` when one is given. In a
/// terminal that cannot host one, the same rows are printed.
pub(crate) async fn config_command(agent: &mut Agent, word: &str, color: bool) -> Result<()> {
    if let Some(words) = word.strip_prefix("set ") {
        set_config(agent, words.trim(), color);
        return Ok(());
    }
    if crate::live::on() {
        say_config(&ConfigPage::new(agent, SETTINGS[0].what, word, color));
        return Ok(());
    }
    let (mut at, mut query) = (SETTINGS[0].what, word.to_string());
    let mut changed: Vec<(&'static str, String, String)> = Vec::new();
    let next = loop {
        let mut page = ConfigPage::new(agent, at, &query, color);
        if !page::show(&mut page, color) {
            let rows: Vec<Row> = page.found().iter().map(|s| row(page.agent, s, &page.files)).collect();
            write_out(&format!("{}\n\n", sheet_title("Config", &theme::short_path(&crate::config::config_file()), out_width(), color)));
            print_lines(&list(&rows, None, out_width(), color).0);
            write_out("\n");
            out_note("/model, /permissions, /appearance, /polish, /swarm and /voice change theirs · the rest is in config.json and settings.json", color);
            return Ok(());
        }
        (at, query) = (page.at, page.query.clone());
        for (label, before, value) in std::mem::take(&mut page.changed) {
            note_change(&mut changed, label, before, value);
        }
        match page.open.take() {
            Some(("/voice", _)) if crate::dictate::settings().on => break Some("/voice settings"),
            Some((command, true)) => drop(Box::pin(handle_slash(agent, command, color, false)).await?),
            Some((command, false)) => break Some(command),
            None => break None,
        }
    };
    if !changed.is_empty() {
        out_ok(&changed.iter().map(|(label, _, value)| format!("{label}: {value}")).collect::<Vec<_>>().join(" · "), color);
    }
    if let Some(command) = next {
        Box::pin(handle_slash(agent, command, color, false)).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_value_can_be_read_back_and_the_first_is_the_default() {
        for setting in SETTINGS {
            assert_eq!(setting.options.is_empty(), matches!(setting.saved, Saved::ByCommand), "{}", setting.label);
            assert!(!setting.options.is_empty() || setting.opens.is_some(), "{} can be changed", setting.label);
            assert!(theme::str_width(setting.label) < LABEL_W, "{}", setting.label);
            // `/config set` tells them apart.
            assert_eq!(SETTINGS.iter().filter(|s| one_word(s.label) == one_word(setting.label)).count(), 1, "{}", setting.label);
            for option in setting.options {
                assert!(serde_json::from_str::<Value>(option.0).is_ok(), "{}: {}", setting.label, option.0);
            }
            // Bypass takes a deliberate choice, not an arrow.
            assert!(!setting.options.iter().any(|o| o.0.contains("bypass")));
        }
        // The app finds this one by its name and its words, and it is off
        // until the person switches it on.
        let free = SETTINGS.iter().find(|s| one_word(s.label) == "autonomy").unwrap();
        assert!(free.options[0].0 == "\"ask\"" && !free.options[0].1.contains("full") && one_word(free.options[1].1) == "full-autonomy");
        // The settings files understand what the page writes.
        for setting in SETTINGS {
            let (Saved::Settings(path) | Saved::Either(path, _)) = setting.saved else { continue };
            for option in setting.options {
                let mut root = Value::Null;
                crate::config::set_json_key(&mut root, path, Some(parsed(option.0))).unwrap();
                assert!(serde_json::from_value::<crate::context::Settings>(root.clone()).is_ok(), "{root}");
            }
        }
        for setting in SETTINGS {
            let Saved::Config(path) = setting.saved else { continue };
            for option in setting.options {
                let mut root = json!({"provider": crate::config::ProviderConfig::default()});
                crate::config::set_json_key(&mut root, path, Some(parsed(option.0))).unwrap();
                let app: crate::config::AppConfigFile = serde_json::from_value(root.clone()).unwrap();
                assert!(app.unknown.is_empty(), "{root}");
            }
        }
    }

    #[test]
    fn the_folder_wins_over_the_user_only_where_it_has_a_say() {
        let files = Files { config: json!({"lookFirst": false, "auto_verify": false}), user: json!({"missions": {"collectiveSize": 5}}), folder: vec![json!({"lookFirst": true, "missions": {"collectiveSize": 4}})] };
        let of = |what: What| files.decided(SETTINGS.iter().find(|s| s.what == what).unwrap().saved);
        assert_eq!(of(What::LookFirst), Some((json!(false), Source::You)));
        assert_eq!(of(What::Advisers), Some((json!(4), Source::Folder)));
        assert_eq!(of(What::Review), Some((json!(false), Source::You)));
        assert_eq!(of(What::Sandbox), None);
    }

    #[test]
    fn the_list_fits_every_width() {
        let rows: Vec<Row> = SETTINGS.iter().map(|setting| Row { setting, value: "a value of some length that goes on".into(), about: String::new(), source: Some(Source::Folder) }).collect();
        for width in [40, 59, 80, 140] {
            let (lines, at) = list(&rows, Some(What::Motion), width, false);
            assert!(lines.iter().all(|l| theme::visible_width(l) <= width), "{width}: {lines:#?}");
            assert!(lines[at].contains("❯ Motion"));
        }
    }
}
