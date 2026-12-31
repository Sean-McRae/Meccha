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
        ("hooks/hooks.json", r#"{"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "${MECCHA_PLUGIN_ROOT}/end.sh"}]}]}}"#),
        (".mcp.json", r#"{"mcpServers": {"s": {"command": "run", "args": ["${MECCHA_PLUGIN_ROOT}/s.py", "${MECCHA_PLUGIN_DATA}"]}}}"#),
        (".meccha-plugin/plugin.json", r#"{"name": "full", "version": "2", "skills": ["./more/", "../../etc"], "agents": "./other/b.md", "mcpServers": {"t": {"url": "https://t.example"}}, "lspServers": {"go": {"command": "gopls", "extensionToLanguage": {".go": "go"}}}, "outputStyles": "./x"}"#),
    ]);
    let p = read(&full, None, &data);
    assert_eq!((p.name.as_str(), p.version.as_str(), p.skills.len(), p.commands.len()), ("full", "2", 2, 1));
    assert!(p.agents.len() == 1 && p.agents[0].ends_with("other/b.md"), "a named place stands instead of the usual one");
    assert_eq!(p.servers["s"]["args"][0], json!(meccha_sys::path::shown(full.join("s.py"))));
    assert_eq!(p.servers["s"]["env"]["MECCHA_PLUGIN_ROOT"], json!(meccha_sys::path::shown(&full)));
    assert_eq!(p.servers["s"]["args"][1], json!(meccha_sys::path::shown(&data)));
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
    put(&project, &[(".meccha/skills/s/SKILL.md", SKILL), (".meccha/agents/a.md", "a"), ("README.md", "")]);
    let p = read(&project, None, &data);
    assert_eq!((p.brings().as_str(), p.home), ("1 skill, 1 agent", Some(".meccha")));
    let listed = dir.path().join("listed");
    put(&listed, &[("x/SKILL.md", SKILL), ("y/SKILL.md", SKILL)]);
    assert_eq!(read(&listed, None, &data).skills.len(), 2, "a folder of skills");
    assert_eq!(read(&listed, Some(&json!({"skills": ["./x"]})), &data).skills.len(), 1);
    let cards = dir.path().join("cards");
    put(&cards, &[("instruments/c.json", "{}")]);
    assert_eq!(read(&cards, None, &data).brings(), "1 instrument");
}

#[test]
fn a_plugin_works_by_every_name_its_format_goes_by() {
    use crate::formats::{fill, names, HOMES, MANIFESTS};
    let dir = tempfile::tempdir().unwrap();
    for (i, manifest) in MANIFESTS.iter().enumerate() {
        let root = dir.path().join(format!("m{i}"));
        put(&root, &[(*manifest, r#"{"name": "made"}"#), ("skills/s/SKILL.md", SKILL)]);
        let p = read(&root, None, dir.path());
        assert_eq!((p.name.as_str(), p.skills.len()), ("made", 1), "{manifest}");
    }
    for (i, home) in HOMES.iter().enumerate() {
        let root = dir.path().join(format!("h{i}"));
        put(&root, &[(format!("{home}/skills/s/SKILL.md").as_str(), SKILL)]);
        assert_eq!(read(&root, None, dir.path()).home, Some(*home));
    }
    let root = dir.path().join("v");
    for name in names("PLUGIN_ROOT") {
        put(&root, &[(".mcp.json", format!(r#"{{"mcpServers": {{"s": {{"command": "${{{name}}}/run"}}}}}}"#).as_str())]);
        let p = read(&root, None, dir.path());
        assert_eq!(p.servers["s"]["command"], json!(meccha_sys::path::shown(root.join("run"))), "{name}");
        assert_eq!(p.servers["s"]["env"][&name], json!(meccha_sys::path::shown(&root)), "{name}");
        assert_eq!(fill(&format!("${{{name}}}/x"), "PLUGIN_ROOT", "/p"), "/p/x");
    }
}

#[test]
fn what_plugins_rely_on() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path().join("store"));
    let made = dir.path().join("made");
    put(&made, &[
        ("skills/one/SKILL.md", SKILL), ("agents/art/painter.md", "a"), ("agents/README.md", "for people"), ("bin/tool", ""), ("output-styles/x.md", ""),
        ("hooks/hooks.json", r#"{"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "node", "args": ["${MECCHA_PLUGIN_ROOT}/a b.js", "${user_config.place}"]}, {"type": "prompt", "prompt": "Done?"}, {"type": "command", "command": "x ${user_config.key}"}]}], "WorktreeCreate": [{"hooks": [{"type": "command", "command": "y"}]}]}}"#),
        (".mcp.json", r#"{"db": {"command": "run", "args": ["--key", "${user_config.key}"], "env": {"A": "1"}}}"#),
        (".meccha-plugin/plugin.json", r#"{"name": "made", "dependencies": ["base", {"name": "more", "marketplace": "m"}], "userConfig": {"key": {"type": "string", "title": "Key", "description": "From its site", "required": true, "sensitive": true}, "place": {"type": "string", "title": "Place", "description": "Where", "default": "here"}}}"#),
    ]);
    let place = Place { url: made.to_string_lossy().into(), ..Default::default() };
    let (one, p) = store.fetch("made", "direct", &place, &json!(null)).unwrap();
    store.keep(one.clone()).unwrap();
    assert!(p.agents.len() == 1 && p.bin.is_some() && p.needs == ["base", "more@m"], "{p:?}");
    assert_eq!(p.brings(), "1 skill, 1 agent, 1 hook, 1 tool server, 1 shell command");
    let hook = &p.hooks[0]["Stop"][0]["hooks"];
    assert!(hook.as_array().unwrap().len() == 1 && p.hooks[0]["WorktreeCreate"].is_null(), "{hook}");
    assert_eq!(hook[0]["args"], json!([meccha_sys::path::shown(made.join("a b.js")), "here"]));
    assert_eq!((&hook[0]["env"]["MECCHA_PLUGIN_OPTION_PLACE"], &hook[0]["env"]["MECCHA_PLUGIN_ROOT"]), (&json!("here"), &json!(meccha_sys::path::shown(&made))));
    for said in ["prompt hook on Stop", "hook on WorktreeCreate", "straight into a shell", "output styles"] {
        assert!(p.notes.iter().any(|n| n.contains(said)), "{said}: {:?}", p.notes);
    }

    // A value is asked for, kept, used, and a secret one never shown.
    assert_eq!(p.unset().map(|s| s.key.as_str()).collect::<Vec<_>>(), ["key"]);
    assert!(store.set(&one, "nope", "x").unwrap_err().contains("place"));
    store.set(&one, "key", "s3cret").unwrap();
    let p = store.read(&one);
    assert!(p.unset().next().is_none() && p.servers["db"]["args"][1] == "s3cret" && p.servers["db"]["env"]["A"] == "1");
    assert!(!p.runs().join(" ").contains("s3cret"), "{:?}", p.runs());
    assert_eq!(p.fill("${user_config.place} ${user_config.key} mcp__plugin_made_db__ask ${MECCHA_PLUGIN_ROOT}/x"), format!("here [key is kept secret] mcp__db__ask {}/x", meccha_sys::path::shown(&made)));

    // A list that is its own plugins' folder and names some of the skills.
    put(&made, &[("skills/two/SKILL.md", SKILL)]);
    std::fs::remove_dir_all(made.join(".meccha-plugin")).unwrap();
    assert_eq!(read(&made, Some(&json!({"source": "./", "skills": ["./skills/two"]})), dir.path()).skills, [made.join("skills/two/SKILL.md")]);
}

#[test]
fn mecchas_own_plugins_come_with_the_program() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path().join("plugins"));
    let own: Vec<Entry> = store.market(OWN).unwrap().entries.into_iter().filter(|e| matches!(e.source, Source::Bundled(_))).collect();
    assert!(!own.is_empty());
    for entry in own {
        let Wanted::Plugin { name, market, place, entry } = store.wanted(&entry.name, None, dir.path()).unwrap() else { panic!() };
        // No repository, no internet: it is written from the program.
        let (one, plugin) = store.fetch(&name, &market, &place, &entry).unwrap();
        assert!(!plugin.skills.is_empty() && plugin.runs().is_empty() && plugin.notes.is_empty() && !plugin.version.is_empty(), "{plugin:?}");
        assert!(one.root.starts_with(dir.path().join("plugins/cache/meccha").join(&name)));
        store.keep(one.clone()).unwrap();
        assert!(store.newer(&one).unwrap().is_none());
        let mut old = one.clone();
        (old.entry["version"], old.commit) = (json!("0"), "0".repeat(16));
        assert!(store.newer(&old).unwrap().is_some());
        store.remove(&one).unwrap();
        assert!(!one.root.exists());
    }
}

#[cfg(unix)]
#[test]
fn a_plugin_added_from_its_address_is_found_and_one_whose_folder_went_is_named() {
    let dir = tempfile::tempdir().unwrap();
    let made = dir.path().join("made");
    put(&made, &[("skills/glassblowing/SKILL.md", SKILL), ("skills/glassblowing/inner/SKILL.md", SKILL), (".hidden/SKILL.md", SKILL), (".meccha-plugin/plugin.json", r#"{"name": "made", "engines": {"kiln": ">=2", "-x": "1", "n": 3}}"#)]);
    let store = Store::new(dir.path().join("plugins"));
    let place = Place::parse(&made.to_string_lossy(), None, dir.path()).unwrap();
    let (one, plugin) = store.fetch("made", "direct", &place, &json!({"engines": {"kiln": ">=1", "torch": "*"}})).unwrap();
    assert_eq!(plugin.engines, [("kiln".to_string(), ">=2".to_string()), ("torch".into(), "*".into())]);
    assert_eq!((plugin.skills.len(), plugin.more()), (1, vec![made.join("skills/glassblowing/inner/SKILL.md")]));
    store.keep(one).unwrap();
    for words in ["", "glassblowing"] {
        assert!(store.search(words).unwrap().iter().any(|f| f.entry.name == "made" && f.installed), "{words}");
    }
    assert!(store.gone().unwrap().is_empty());
    std::fs::rename(&made, dir.path().join("elsewhere")).unwrap();
    assert!(store.plugins().unwrap().is_empty() && store.gone().unwrap()[0].name == "made");
    store.enable("made@direct", false).unwrap();
    assert!(store.gone().unwrap().is_empty(), "one that is off is not missed");
}

// Making a link takes special rights on Windows.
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
    put(&repo, &[(".meccha-plugin/marketplace.json", r#"{"name": "shop", "plugins": [{"name": "tool", "source": "./plugins/tool", "description": "Makes animations"}, {"name": "other", "source": "./plugins/other"}]}"#), ("plugins/tool/skills/s/SKILL.md", SKILL), ("plugins/other/readme", ""), ("big.bin", "x")]);
    commit(&repo);
    let store = Store::new(dir.path().join("plugins"));
    let place = Place { url: format!("file://{}{}", if cfg!(windows) { "/" } else { "" }, meccha_sys::path::shown(&repo)), ..Default::default() };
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
    put(&thief, &[(".meccha-plugin/marketplace.json", r#"{"name": "shop", "plugins": []}"#)]);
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
    let (m, bad) = parse_market(include_str!("../../../.meccha-plugin/marketplace.json")).unwrap();
    assert!(m.name == OWN && bad.is_empty() && !m.entries.is_empty(), "{bad:?}");
    for e in &m.entries {
        assert!(!e.description.is_empty() && !e.license.is_empty() && !e.words.is_empty(), "{}", e.name);
        // Somebody else's work comes at the version that was looked at.
        assert!(!matches!(&e.source, Source::Git(p) if p.sha.is_empty()), "{} is not at one commit", e.name);
    }
}

/// What people say, none of it written with the list in view, and the plugins that would do.
const SAID: &[(&str, &[&str])] = &[
    ("make my character talk", &["local-voice"]),
    ("music for my game", &["music-model", "music-production"]),
    ("turn this photo into a 3d thing", &["photo-to-3d", "blender-image-to-3d"]),
    ("i need someone to read my story out loud", &["local-voice"]),
    ("put subtitles on my video", &["word-and-beat-timing", "hyperframes", "ai-motion-studio"]),
    ("write down what is said in this recording", &["word-and-beat-timing"]),
    ("cut the clips so they hit the beat", &["word-and-beat-timing", "video-shotcraft"]),
    ("a birthday song for my daughter with singing", &["music-model"]),
    ("sound when the sword hits", &["sound-effects"]),
    ("the enemies should walk around the walls", &["game-engines"]),
    ("things should fall over and crash into each other", &["game-engines"]),
    ("big explosion when the ship dies", &["game-engines", "sound-effects"]),
    ("little retro guy that runs and jumps", &["pixel-and-block-art", "phaser"]),
    ("a minecraft style pig", &["pixel-and-block-art"]),
    ("mountains and a valley to walk through", &["materials-and-terrain", "cinematic-scenes"]),
    ("the wall should look like old brick", &["materials-and-terrain"]),
    ("i want to make a jump and run for the phone", &["phaser", "threejs-game", "godogen", "game-studios"]),
    ("help me build a game, i have never done it", &["game-studios", "godogen", "threejs-game", "phaser", "game-engines"]),
    ("something in unity", &["unity"]),
    ("a short clip explaining how a volcano works", &["explainer-video", "cinetic"]),
    ("video that looks like an oil painting", &["lemo-opuscar", "huashu-art-motion"]),
    ("draw me a picture of a dragon", &["z-image-turbo"]),
    ("fix the page numbers in my word file", &["document-skills"]),
    ("slides for the school meeting", &["document-skills"]),
    ("can somebody break into my website", &["security-review"]),
    ("why is my web page so slow", &["chrome-devtools"]),
    ("find studies about sleep and memory", &["research-and-data"]),
    ("rebuild this chair in blender", &["blender-studio", "mcp-for-blender", "blender-live", "blender-image-to-3d"]),
    ("launch video for our new app", &["cinetic", "video-shotcraft", "explainer-video"]),
    ("run my comfy workflow twenty times with other colours", &["comfyui"]),
];

#[test]
fn a_persons_own_words_find_the_plugin() {
    let (list, _) = parse_market(include_str!("../../../.meccha-plugin/marketplace.json")).unwrap();
    let entries: Vec<&Entry> = list.entries.iter().collect();
    let mut missed = Vec::new();
    for (said, good) in SAID {
        let mut found: Vec<(f64, &str)> = search::scores(&entries, said).into_iter().zip(entries.iter().map(|e| e.name.as_str())).filter(|(s, _)| s.0 > 0.0).map(|(s, n)| (s.0, n)).collect();
        found.sort_by(|a, b| b.0.total_cmp(&a.0));
        println!("{said}: {}", found.iter().take(5).map(|(s, n)| format!("{n} {s:.1}")).collect::<Vec<_>>().join(", "));
        assert!(good.iter().all(|g| entries.iter().any(|e| e.name == **g)), "{good:?}");
        if !found.iter().take(3).any(|(_, n)| good.contains(n)) {
            missed.push(*said);
        }
    }
    // Words alone never find all: a search that fits little shows everything,
    // and the model sees the rest of the list with every answer.
    assert!(missed.len() <= SAID.len() / 10, "not among the first three: {missed:#?}");
    let share = |said: &str| search::scores(&entries, said).into_iter().fold((0.0, 0.0), |a, b| if b.0 > a.0 { b } else { a }).1;
    assert!(share("knit a woollen music pullover") < 0.5 && share("make some music") >= 0.5);
}
