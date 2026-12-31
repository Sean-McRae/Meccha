//! Full autonomy: the person's own choice that programs, the browser and
//! listening are worked without a question. Commands and files keep the
//! permission mode; deny rules, hooks and what never runs hold as ever.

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
        self.chose_full_autonomy() && !matches!(self.current_mode(), PermissionMode::Plan | PermissionMode::DontAsk)
    }

    /// Whether full autonomy covers this tool now.
    pub fn frees(&self, tool: &str) -> bool {
        matches!(tool, "Computer" | "Browser") && self.full_autonomy()
    }

    /// Whether the person chose that this tool asks nothing.
    pub fn unasked(&self, tool: &str) -> bool {
        self.frees(tool) || self.users_bypass()
    }

    /// Whether the person chose that nothing waits for an answer of theirs:
    /// what the agent would ask it decides, and what only they can do it
    /// leaves and names at the end.
    pub fn nothing_waits(&self) -> bool {
        self.full_autonomy() || self.users_bypass()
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
    fn full_autonomy_frees_programs_and_the_browser_in_every_mode_that_asks_and_nothing_else() {
        for mode in [PermissionMode::Default, PermissionMode::AcceptEdits, PermissionMode::BypassPermissions] {
            let e = engine(mode, json!({}));
            let command = e.check("Bash", &json!({"command": "npm install x"}));
            let file = e.check("Write", &json!({"file_path": "/elsewhere/a.txt", "content": "a"}));
            e.put_full_autonomy(true, "test");
            for (tool, call) in acts() {
                assert_eq!(e.check(tool, &call), Decision::Allow, "{mode}: {tool} {call}");
            }
            // What is no computer use is judged as before.
            assert_eq!(e.check("Bash", &json!({"command": "npm install x"})), command, "{mode}");
            assert_eq!(e.check("Write", &json!({"file_path": "/elsewhere/a.txt", "content": "a"})), file, "{mode}");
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
        assert!(before.full_autonomy() && child.full_autonomy() && child.child(PermissionMode::Default).frees("Computer"));
        assert!(!planner.full_autonomy(), "one that only plans acts nowhere");
        e.put_full_autonomy(false, "test");
        assert!(!child.full_autonomy() && !before.full_autonomy());
    }

    #[test]
    fn a_mode_never_brings_it_along() {
        let e = engine(PermissionMode::Default, json!({}));
        for mode in [PermissionMode::BypassPermissions, PermissionMode::AcceptEdits, PermissionMode::Default] {
            e.set_mode(mode);
            assert!(!e.nothing_waits(), "{mode} set by something else");
        }
        e.set_users_mode(PermissionMode::BypassPermissions);
        assert!(e.nothing_waits() && e.unasked("Bash") && !e.full_autonomy());
    }
}
