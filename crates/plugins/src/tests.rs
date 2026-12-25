use super::*;
use serde_json::json;
use std::path::Path;
use std::process::Command;

fn put(root: &Path, files: &[(&str, &str)]) {
    for (path, text) in files {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
}

fn commit(root: &Path) {
    for args in [&["init", "-q"][..], &["add", "-A"], &["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-qm", "x"]] {
        assert!(Command::new("git").current_dir(root).args(args).status().unwrap().success());
    }
}

const SKILL: &str = "---\nname: a\ndescription: b\n---\nDo it.";

#[test]
fn a_plugin_is_read_in_every_shape_it_comes_in() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    // The full layout, with a manifest that adds to it.
    let full = dir.path().join("full");
    put(&full, &[
        ("skills/one/SKILL.md", SKILL), ("more/two/SKILL.md", SKILL), ("commands/go.md", "go"), ("agents/a.md", "a"), ("other/b.md", "b"),
        ("hooks/hooks.json", r#"{"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "${CLAUDE_PLUGIN_ROOT}/end.sh"}]}]}}"#),
        (".mcp.json", r#"{"mcpServers": {"s": {"command": "run", "args": ["${CLAUDE_PLUGIN_ROOT}/s.py", "${CLAUDE_PLUGIN_DATA}"]}}}"#),
        (".claude-plugin/plugin.json", r#"{"name": "full", "version": "2", "skills": ["./more/", "../../etc"], "agents": "./other/b.md", "mcpServers": {"t": {"url": "https://t.example"}}, "lspServers": {"go": {"command": "gopls", "extensionToLanguage": {".go": "go"}}}, "outputStyles": "./x"}"#),
    ]);
    let p = read(&full, None, &data);
    assert_eq!((p.name.as_str(), p.version.as_str(), p.skills.len(), p.commands.len()), ("full", "2", 2, 1));
    assert!(p.agents.len() == 1 && p.agents[0].ends_with("other/b.md"), "a named place stands instead of the usual one");
    assert_eq!(p.servers["s"]["args"][0], json!(full.join("s.py").to_string_lossy()));
    assert_eq!(p.servers["s"]["args"][1], json!(data.to_string_lossy()));
    assert_eq!(p.brings(), "2 skills, 1 command, 1 agent, 1 hook, 2 tool servers, 1 language server");
    assert_eq!((&p.languages["go"]["command"], &p.languages["go"]["filetypes"]), (&json!("gopls"), &json!(["go"])));
    let runs = p.runs().join("\n");
    assert!(runs.contains("tool server s: run ") && runs.contains("https://t.example") && runs.contains("on Stop: ") && !runs.contains("${"), "{runs}");
    assert!(p.notes.iter().any(|n| n.contains("../../etc")) && p.notes.iter().any(|n| n.contains("output styles")), "{:?}", p.notes);

    // One skill and nothing else; a project's own folder; what a list says.
    let one = dir.path().join("one");
    put(&one, &[("SKILL.md", SKILL), ("scripts/x.py", "")]);
    assert_eq!(read(&one, None, &data).skills, [one.join("SKILL.md")]);
    let project = dir.path().join("project");
    put(&project, &[(".claude/skills/s/SKILL.md", SKILL), (".claude/agents/a.md", "a"), ("README.md", "")]);
    assert_eq!(read(&project, None, &data).brings(), "1 skill, 1 agent");
    let listed = dir.path().join("listed");
    put(&listed, &[("x/SKILL.md", SKILL), ("y/SKILL.md", SKILL)]);
    assert_eq!(read(&listed, None, &data).skills.len(), 2, "a folder of skills");
    assert_eq!(read(&listed, Some(&json!({"skills": ["./x"]})), &data).skills.len(), 1);
    let cards = dir.path().join("cards");
    put(&cards, &[("instruments/c.json", "{}")]);
    assert_eq!(read(&cards, None, &data).brings(), "1 instrument");
}

#[cfg(unix)]
#[test]
fn a_link_does_not_lead_out_of_a_plugin() {
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), &[("secret/SKILL.md", SKILL), ("p/readme", "")]);
    let p = dir.path().join("p");
    std::os::unix::fs::symlink(dir.path().join("secret"), p.join("out")).unwrap();
    std::os::unix::fs::symlink(dir.path().join("secret/SKILL.md"), p.join("SKILL.md")).unwrap();
    assert!(inside(&p, "out").is_none() && inside(&p, "/etc").is_none() && inside(&p, "a/../..").is_none() && inside(&p, "./").is_some());
    assert!(read(&p, Some(&json!({"skills": "./out"})), &p).is_empty());
}

#[test]
fn what_a_person_pastes_is_a_place() {
    let cwd = tempfile::tempdir().unwrap();
    let at = |s: &str| Place::parse(s, Some(Path::new("/home/x")), cwd.path());
    assert_eq!(at("a/b").unwrap().url, "https://github.com/a/b.git");
    assert_eq!(at("a/b#v2").unwrap().at, "v2");
    let deep = at("https://github.com/a/b/tree/main/skills/x").unwrap();
    assert_eq!((deep.url.as_str(), deep.at.as_str(), deep.path.as_str(), deep.shown().as_str()), ("https://github.com/a/b.git", "main", "skills/x", "github.com/a/b/skills/x"));
    assert_eq!(at("https://github.com/a/b/blob/main/x/SKILL.md").unwrap().path, "x");
    assert_eq!(at("https://github.com/a/b.git").unwrap().url, at("a/b").unwrap().url);
    assert!(at("git@host:a/b.git").is_ok() && at(".").unwrap().is_folder());
    for bad in ["ext::sh -c id", "http://x.example/a", "--upload-pack=x", "a/b#--x", "./not-there", "a/../b"] {
        assert!(at(bad).is_err(), "{bad}");
    }
}

#[test]
fn a_marketplace_is_read_and_a_bad_entry_does_not_spoil_it() {
    let (m, bad) = parse_market(&json!({"name": "m", "owner": {"name": "o"}, "metadata": {"pluginRoot": "./plugins", "description": "d"}, "plugins": [
        {"name": "a", "source": "./a"}, {"name": "b", "source": "b"}, {"name": "c", "source": {"source": "github", "repo": "x/y", "ref": "v1"}},
        {"name": "d", "source": {"source": "git-subdir", "url": "x/y", "path": "z"}}, {"name": "e", "source": {"source": "npm", "package": "p"}},
        {"name": "../f", "source": "./f"}, {"name": "g", "source": "../g"}, {"name": "h", "source": {"source": "url", "url": "ext::sh"}}, {"name": "a", "source": "./b"}
    ]}).to_string()).unwrap();
    assert_eq!((m.description.as_str(), m.entries.iter().map(|e| e.name.as_str()).collect::<String>().as_str(), bad.len()), ("d", "abcde", 4), "{bad:?}");
    assert_eq!(m.entries[1].source, Source::Here("./plugins/b".into()));
    assert!(matches!(&m.entries[3].source, Source::Git(p) if p.path == "z") && m.entries[4].source == Source::Other("npm".into()));
    assert!(parse_market("{}").is_err() && parse_market(r#"{"name": "../x", "plugins": []}"#).is_err());
}

#[test]
fn installed_updated_switched_off_and_removed() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    put(&repo, &[(".claude-plugin/marketplace.json", r#"{"name": "shop", "plugins": [{"name": "tool", "source": "./plugins/tool", "description": "Makes animations"}, {"name": "other", "source": "./plugins/other"}]}"#), ("plugins/tool/skills/s/SKILL.md", SKILL), ("plugins/other/readme", ""), ("big.bin", "x")]);
    commit(&repo);
    let store = Store::new(dir.path().join("plugins"));
    let place = Place { url: format!("file://{}", repo.display()), ..Default::default() };
    assert!(store.known().unwrap()[0].0 == OWN && store.installed().unwrap().is_empty());
    assert_eq!(store.add_market(&place).unwrap().0.name, "shop");
    let found = store.search("animation of a cat").unwrap();
    assert!(found.iter().any(|f| f.entry.name == "tool" && f.market == "shop" && !f.installed), "{found:?}");

    let fetch = |said: &str| match store.wanted(said, None, dir.path())? {
        Wanted::Plugin { name, market, place, entry } => store.fetch(&name, &market, &place, &entry),
        other => panic!("{other:?}"),
    };
    let (one, plugin) = fetch("tool@shop").unwrap();
    assert!(plugin.skills.len() == 1 && store.plugins().unwrap().is_empty(), "nothing is used before it is kept");
    assert!(!store.dir().join("cache/shop/tool").join(&one.commit[..12]).join("big.bin").exists(), "only its own folder is fetched");
    store.keep(one.clone()).unwrap();
    assert!(store.plugins().unwrap().len() == 1 && store.newer(&one).unwrap().is_none());
    assert!(fetch("other").unwrap_err().contains("nothing Meccha can use") && fetch("nope").unwrap_err().contains("No marketplace"));

    // Off, then a new version: it stays off, and the old files go.
    store.enable("tool@shop", false).unwrap();
    put(&repo, &[("plugins/tool/skills/t/SKILL.md", SKILL)]);
    commit(&repo);
    assert!(store.newer(&one).unwrap().is_none(), "not before the list is fetched again");
    assert!(store.refresh().unwrap().iter().any(|(n, r)| n == "shop" && *r == Ok(2)));
    let (place, entry) = store.newer(&one).unwrap().unwrap();
    let (two, plugin) = store.fetch("tool", "shop", &place, &entry).unwrap();
    assert!(plugin.skills.len() == 2 && one.root.is_dir());
    store.keep(two.clone()).unwrap();
    assert!(!one.root.exists() && two.root.is_dir() && store.plugins().unwrap().is_empty() && store.installed().unwrap().len() == 1);

    // Another place cannot take a marketplace's name over.
    let thief = dir.path().join("thief");
    put(&thief, &[(".claude-plugin/marketplace.json", r#"{"name": "shop", "plugins": []}"#)]);
    assert!(store.add_market(&Place { url: thief.to_string_lossy().into(), ..Default::default() }).unwrap_err().contains("already the name"));

    store.remove(&store.find("tool").unwrap()).unwrap();
    assert!(!two.root.exists() && store.installed().unwrap().is_empty());
    store.remove_market("shop").unwrap();
    assert!(store.remove_market(OWN).is_err() && store.known().unwrap().len() == 1);

    // A folder on this computer is used where it is, and stays there.
    let (own, _) = fetch(&repo.join("plugins/tool").to_string_lossy()).unwrap();
    store.keep(own.clone()).unwrap();
    store.remove(&own).unwrap();
    assert!(repo.join("plugins/tool/skills/s/SKILL.md").is_file());
}

#[test]
fn the_list_that_ships_is_sound() {
    let (m, bad) = parse_market(include_str!("../../../.claude-plugin/marketplace.json")).unwrap();
    assert!(m.name == OWN && bad.is_empty() && !m.entries.is_empty(), "{bad:?}");
    for e in &m.entries {
        assert!(!e.description.is_empty() && !e.license.is_empty() && !e.words.is_empty(), "{}", e.name);
        // Somebody else's work comes at the version that was looked at.
        assert!(!matches!(&e.source, Source::Git(p) if p.sha.is_empty()), "{} is not at one commit", e.name);
    }
}
