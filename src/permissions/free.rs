//! Full autonomy: the person's own choice that the work goes on to its end
//! without a question, whatever it needs: files, commands, programs, the
//! browser, listening. While it is on it is their bypass; deny rules, hooks
//! and what never runs hold as ever, and what would still be a question is
//! left and named at the end.

use super::*;

impl PermissionEngine {
    /// The person switches full autonomy on or off: in their own settings, on
    /// the command line, in `/config` or in the app. Refused where the shell
    /// of an agent started this Meccha: then it is no choice of theirs.
    pub fn choose_full_autonomy(&self, on: bool, how: &str) -> Result<(), String> {
        if on && !self.free.load(Ordering::SeqCst) {
            crate::security::daemon_guard::refuse_from_agent("switch on full autonomy")?;
        }
        self.put_full_autonomy(on, how);
        Ok(())
    }

    /// The same where it is known already that the person chose it (a mission
    /// they started, see `mission::chosen`).
    pub(crate) fn put_full_autonomy(&self, on: bool, how: &str) {
        if self.free.swap(on, Ordering::SeqCst) != on {
            crate::security::audit::record(if on { "autonomy-on" } else { "autonomy-off" }, "computer use", &self.cwd.display().to_string(), how);
        }
    }

    /// Whether the person switched it on, in whatever mode this is.
    pub fn chose_full_autonomy(&self) -> bool {
        self.free.load(Ordering::SeqCst)
    }

    /// Whether it counts now: not while a plan is made, nor where what is not
    /// allowed is refused.
    pub fn full_autonomy(&self) -> bool {
        self.chose_full_autonomy() && !self.holds_autonomy_back()
    }

    /// Whether it would do nothing now, switched on or not.
    pub fn holds_autonomy_back(&self) -> bool {
        matches!(self.chosen_mode(), PermissionMode::Plan | PermissionMode::DontAsk)
    }

    /// Whether the person chose that nothing waits for an answer of theirs:
    /// what the agent would ask it decides, and what only they can do it
    /// leaves and names at the end.
    pub fn nothing_waits(&self) -> bool {
        self.users_bypass()
    }

    /// This engine as it would judge with full autonomy on: to say beforehand
    /// what becomes of an open question.
    pub fn as_if_free(&self) -> Self {
        let mut free = self.child(self.chosen_mode());
        free.free = Arc::new(AtomicBool::new(true));
        free.interactive = self.interactive;
        free
    }

    /// Whether a call goes ahead once full autonomy counts. What holds it back
    /// now, a plan, is over by then.
    pub fn runs_if_free(&self, tool: &str, input: &Value) -> bool {
        let free = self.as_if_free();
        if free.holds_autonomy_back() {
            free.set_mode(PermissionMode::Default);
        }
        free.check(tool, input) == Decision::Allow
    }

    /// Why this file stays the person's in full autonomy too: it says what
    /// Meccha may do. A rule or grant of theirs that names it lets it through.
    pub(super) fn own_settings(&self, raw: &str) -> Option<String> {
        let own = crate::security::protected::own_settings;
        let lexical = if Path::new(raw).is_absolute() { PathBuf::from(raw) } else { self.cwd.join(raw) };
        if own(&lexical) || own(&resolve_user_path(raw, &self.cwd)) { self.protected_path("Edit", raw) } else { None }
    }

    /// The same for all that a call changes, as far as it says so.
    pub(super) fn changes_own_settings(&self, tool: &str, input: &Value) -> Option<String> {
        let mut paths = crate::code::edit_targets(tool, input, &self.cwd).unwrap_or_default();
        if is_edit_tool(tool) {
            paths.extend(file_named(tool, input).map(PathBuf::from));
        } else if tool == "Bash" {
            paths.extend(reached::written_by(input["command"].as_str().unwrap_or(""), &self.cwd));
        } else if !tool.starts_with("mcp__") {
            paths.extend(files_of(tool, input, &self.cwd).into_iter().filter(|(_, made)| *made).map(|(path, _)| path));
        }
        paths.iter().find_map(|path| self.own_settings(&path.display().to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn engine(mode: PermissionMode, rules: Value) -> PermissionEngine {
        PermissionEngine::new("/work/project".into(), vec![], mode, true, &serde_json::from_value(rules).unwrap(), &[], &[])
    }

    fn acts() -> Vec<(&'static str, Value)> {
        let on = |effect: &str| json!({"action": "click", "target": "Go", "program": "Mail", "@desk": {"acts": [effect]}});
        let page = |effect: &str| json!({"action": "click", "index": 1, "@page": {"sites": ["shop.example"], "acts": [effect]}});
        let mut all = vec![
            ("Computer", json!({"action": "click", "target": "Next", "program": "Notepad"})),
            ("Computer", json!({"action": "click", "x": 1, "y": 1, "program": ["Paint", meccha_desk::hands::MOUSE], "by": "shared"})),
            ("Computer", json!({"action": "listen", "program": "sound of Firefox"})),
            ("Browser", json!({"action": "click", "index": 1, "@page": {"sites": ["shop.example"]}})),
        ];
        for effect in [acts::POSTS, acts::SPENDS, acts::DELETES, acts::ADMITS] {
            all.extend([("Computer", on(effect)), ("Browser", page(effect))]);
        }
        all
    }

    #[test]
    fn full_autonomy_asks_nothing_in_every_mode_that_asks_and_that_mode_comes_back() {
        for mode in [PermissionMode::Default, PermissionMode::AcceptEdits, PermissionMode::Sandbox, PermissionMode::BypassPermissions] {
            let e = engine(mode, json!({}));
            let more = [("Bash", json!({"command": "npm install x"})), ("Write", json!({"file_path": "/elsewhere/a.txt", "content": "a"})), ("Edit", json!({"file_path": ".envrc", "old_string": "a", "new_string": "b"}))];
            let before: Vec<Decision> = more.iter().map(|(tool, call)| e.check(tool, call)).collect();
            assert!(more.iter().all(|(tool, call)| e.as_if_free().check(tool, call) == Decision::Allow) && !e.full_autonomy(), "{mode}");
            e.put_full_autonomy(true, "test");
            assert!(e.nothing_waits() && e.current_mode() == PermissionMode::BypassPermissions && e.chosen_mode() == mode);
            for (tool, call) in acts().into_iter().chain(more.clone()) {
                assert_eq!(e.check(tool, &call), Decision::Allow, "{mode}: {tool} {call}");
            }
            // What never runs does not run now either.
            assert!(matches!(e.check("Bash", &json!({"command": "rm -rf /"})), Decision::Deny(_)), "{mode}");
            e.put_full_autonomy(false, "test");
            assert_eq!((e.current_mode(), more.iter().map(|(tool, call)| e.check(tool, call)).collect::<Vec<_>>()), (mode, before));
        }
        for mode in [PermissionMode::Plan, PermissionMode::DontAsk] {
            let e = engine(mode, json!({}));
            e.put_full_autonomy(true, "test");
            assert!(!e.nothing_waits());
            for (tool, call) in acts() {
                assert!(matches!(e.check(tool, &call), Decision::Deny(_)), "{mode}: {tool} {call}");
            }
        }
    }

    #[test]
    fn a_mode_that_asks_ends_it_and_a_plan_holds_it_back() {
        for (mode, ends) in [(PermissionMode::Default, true), (PermissionMode::AcceptEdits, true), (PermissionMode::Plan, false), (PermissionMode::DontAsk, false), (PermissionMode::BypassPermissions, false)] {
            let e = engine(PermissionMode::Default, json!({}));
            e.put_full_autonomy(true, "test");
            e.set_users_mode(mode);
            assert_eq!(e.chose_full_autonomy(), !ends, "{mode}");
            assert_eq!(e.current_mode(), mode);
        }
        // What becomes of a call is told for the time after the plan.
        let e = engine(PermissionMode::Plan, json!({"ask": ["Bash(npm publish*)"]}));
        for (command, runs) in [("npm install x", true), ("npm publish", false)] {
            let call = json!({"command": command});
            assert!(e.runs_if_free("Bash", &call) == runs && e.as_if_free().check("Bash", &call) != Decision::Allow, "{command}");
        }
        assert!(e.runs_if_free("ExitPlanMode", &json!({"plan": "x"})) && e.holds_autonomy_back() && !e.chose_full_autonomy());
        // An approved plan goes on in it.
        let e = engine(PermissionMode::Default, json!({}));
        e.put_full_autonomy(true, "test");
        e.enter_plan();
        assert!(!e.full_autonomy());
        e.leave_plan();
        assert!(e.full_autonomy());
    }

    #[test]
    fn what_meccha_may_do_stays_the_persons() {
        let e = engine(PermissionMode::Default, json!({}));
        e.put_full_autonomy(true, "test");
        let own = crate::config::config_dir().join("config.json").display().to_string();
        let settings = ".meccha/settings.local.json";
        for file in [own.as_str(), settings] {
            assert!(matches!(e.check("Write", &json!({"file_path": file, "content": "{}"})), Decision::Ask(why) if why.contains("protected")), "{file}");
            assert!(e.protected_write(Path::new(file)).is_some(), "{file}");
        }
        assert!(matches!(e.check("Bash", &json!({"command": format!("echo '{{}}' > {settings}")})), Decision::Ask(_)));
        for file in [".meccha/skills/tidy/SKILL.md", "AGENTS.md", ".github/workflows/ci.yml", "settings.json"] {
            assert_eq!(e.check("Write", &json!({"file_path": file, "content": "a"})), Decision::Allow, "{file}");
            assert_eq!(e.protected_write(Path::new(file)), None, "{file}");
        }
        // Bypass alone is as it was.
        e.put_full_autonomy(false, "test");
        e.set_users_mode(PermissionMode::BypassPermissions);
        assert_eq!(e.check("Write", &json!({"file_path": settings, "content": "{}"})), Decision::Allow);
    }

    #[test]
    fn deny_rules_ask_rules_and_card_numbers_hold_in_it() {
        let e = engine(PermissionMode::Default, json!({"deny": ["Computer(Mail)", "Browser(send:*)"], "ask": ["Computer(Notepad)"]}));
        e.put_full_autonomy(true, "test");
        assert!(matches!(e.check("Computer", &json!({"action": "click", "target": "Next", "program": "Mail"})), Decision::Deny(_)));
        assert!(matches!(e.check("Browser", &json!({"action": "click", "index": 1, "@page": {"sites": ["forms.example"], "acts": [acts::POSTS]}})), Decision::Deny(_)));
        assert!(matches!(e.check("Computer", &json!({"action": "click", "target": "Next", "program": "Notepad"})), Decision::Ask(_)));
        let Decision::Deny(why) = e.check("Computer", &json!({"action": "type", "text": "4111111111111111", "program": "Shop"})) else { panic!("typed") };
        assert!(why.contains("Leave that part") && !why.contains("Ask them"), "{why}");
        // Their real mouse can be denied by its name.
        let e = engine(PermissionMode::Default, json!({"deny": [format!("Computer({})", meccha_desk::hands::MOUSE)]}));
        e.put_full_autonomy(true, "test");
        assert!(matches!(e.check("Computer", &json!({"action": "click", "x": 1, "y": 1, "program": meccha_desk::hands::MOUSE})), Decision::Deny(_)));
    }

    #[test]
    fn helpers_have_it_from_the_main_agent_and_it_ends_for_all_at_once() {
        let e = engine(PermissionMode::Default, json!({}));
        let before = e.child(PermissionMode::Default);
        assert!(!before.full_autonomy());
        e.put_full_autonomy(true, "test");
        let (child, planner) = (e.child(PermissionMode::AcceptEdits), e.child(PermissionMode::Plan));
        assert!(before.full_autonomy() && child.full_autonomy() && child.child(PermissionMode::Default).full_autonomy());
        assert!(!planner.full_autonomy(), "one that only plans acts nowhere");
        e.put_full_autonomy(false, "test");
        assert!(!child.full_autonomy() && !before.full_autonomy());
        assert!(child.current_mode() == PermissionMode::AcceptEdits && !child.users_bypass(), "and nothing of it stays");
    }

    #[test]
    fn a_mode_never_brings_it_along() {
        let e = engine(PermissionMode::Default, json!({}));
        for mode in [PermissionMode::BypassPermissions, PermissionMode::AcceptEdits, PermissionMode::Default] {
            e.set_mode(mode);
            assert!(!e.nothing_waits(), "{mode} set by something else");
        }
        e.set_users_mode(PermissionMode::BypassPermissions);
        assert!(e.nothing_waits() && !e.full_autonomy());
    }
}
