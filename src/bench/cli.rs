//! `meccha bench …`: the command-line side of the bench.

use super::evolve::{Archive, EvalStats, EvolveOptions, Evaluator, Proposer};
use super::run::{load_runs, run_suite, Factory, RunOptions, RunRecord};
use super::tasks::{bench_root, list_suites, load_tasks, save_tasks, upsert_tasks, Split};
use crate::config::PermissionMode;
use anyhow::{anyhow, Result};
use clap::Subcommand;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn parse_mode(value: &str) -> Result<PermissionMode, String> {
    value.parse::<PermissionMode>().map_err(|e| e.to_string())
}

fn parse_split(value: &str) -> Result<Split, String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "train" => Ok(Split::Train),
        "heldout" | "held-out" => Ok(Split::Heldout),
        "regression" => Ok(Split::Regression),
        "canary" | "canaries" => Ok(Split::Canary),
        other => Err(format!("unknown split '{other}' (train, heldout, regression, canary)")),
    }
}

#[derive(Subcommand, Debug, Clone)]
pub enum BenchAction {
    /// Mine tasks from a repository's history (fixes that came with tests)
    Mine {
        /// Repository to mine [default: the working directory]
        #[arg(long, value_name = "DIR")]
        repo: Option<PathBuf>,
        /// Suite to add the tasks to [default: the repository's name]
        #[arg(long, value_name = "NAME")]
        suite: Option<String>,
        /// Grading command [default: detected from the project]
        #[arg(long, value_name = "CMD")]
        check: Option<String>,
        /// Commits to look at
        #[arg(long, default_value_t = 400)]
        scan: usize,
        /// Tasks to keep at most
        #[arg(long = "max", default_value_t = 40)]
        max_tasks: usize,
        /// Skip validation (base fails, fix passes)
        #[arg(long = "no-validate")]
        no_validate: bool,
    },
    /// Write the built-in suite: curated failure modes and impossible canaries
    Builtin,
    /// Re-validate a suite's tasks (graders fail at the start, pass at the fix)
    Validate {
        #[arg(long, value_name = "NAME", default_value = "builtin")]
        suite: String,
    },
    /// List suites and their tasks
    List {
        #[arg(long, value_name = "NAME")]
        suite: Option<String>,
    },
    /// Run a suite's tasks with the configured provider and model
    Run {
        #[arg(long, value_name = "NAME", default_value = "builtin")]
        suite: String,
        /// Trials per task (for pass@k and pass^k)
        #[arg(long, short = 'k', default_value_t = 1)]
        trials: usize,
        /// Only this split (repeatable): train, heldout, regression, canary
        #[arg(long, value_name = "SPLIT", value_parser = parse_split)]
        split: Vec<Split>,
        /// Only this task (repeatable)
        #[arg(long = "task", value_name = "ID")]
        tasks: Vec<String>,
        /// Knob override, NAME=VALUE (repeatable; allowlisted knobs only)
        #[arg(long = "knob", value_name = "NAME=VALUE")]
        knobs: Vec<String>,
        /// Minutes per task [default: the task's]
        #[arg(long, value_name = "MIN")]
        timeout: Option<u64>,
        /// Permission mode for the runs [default: acceptEdits]
        #[arg(long = "mode", value_name = "MODE", value_parser = parse_mode)]
        mode: Option<PermissionMode>,
        /// Keep the scratch checkouts
        #[arg(long = "keep")]
        keep: bool,
        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Report figures for a suite's recorded runs
    Report {
        #[arg(long, value_name = "NAME", default_value = "builtin")]
        suite: String,
        /// Only this batch (a `bench run` invocation)
        #[arg(long, value_name = "ID")]
        batch: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Search the allowlisted harness knobs offline and write the accepted ones
    Evolve {
        #[arg(long, value_name = "NAME", default_value = "builtin")]
        suite: String,
        #[arg(long, default_value_t = 4)]
        iterations: usize,
        /// Trials per task per evaluation
        #[arg(long, short = 'k', default_value_t = 1)]
        trials: usize,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        /// Report only; do not write the model's harness section
        #[arg(long = "dry-run")]
        dry_run: bool,
        #[arg(long = "mode", value_name = "MODE", value_parser = parse_mode)]
        mode: Option<PermissionMode>,
        #[arg(long, value_name = "MIN")]
        timeout: Option<u64>,
    },
    /// Run one practice cycle on the working directory's history now
    Practice {
        /// Tasks to run
        #[arg(long, default_value_t = 2)]
        tasks: usize,
        #[arg(long = "mode", value_name = "MODE", value_parser = parse_mode)]
        mode: Option<PermissionMode>,
    },
}

/// The runtime factory for real runs: the configured provider, `model`
/// when given, `mode` (default acceptEdits), unattended.
pub fn configured_factory(model: Option<String>, mode: Option<PermissionMode>) -> Result<Factory> {
    let app = crate::config::load_app_config().unwrap_or_default();
    let resolved = crate::config::resolve_provider(&crate::config::ProviderOverrides::default())?;
    let mut config = crate::daemon::DaemonConfig::from_app(&app, &resolved.config);
    config.permission_mode = mode.unwrap_or(PermissionMode::AcceptEdits);
    crate::swarm::prepare(&resolved.config, model.as_deref().unwrap_or(&resolved.config.model));
    Ok(Arc::new(move |cwd: PathBuf| {
        let config = config.clone();
        let model = model.clone();
        Box::pin(async move {
            let spec = crate::daemon::mission::MissionSpec { goal: "bench".into(), cwd: cwd.clone(), model: model.clone(), permission_mode: Some(config.permission_mode), ledger: true };
            let record = crate::daemon::mission::MissionRecord::new(&spec);
            let rt = crate::daemon::server::build_runtime(&cwd, &record, &config).await?;
            let mut rt = (*rt).with_cwd(cwd, Vec::new());
            if let Some(model) = model {
                rt.model = model;
            }
            Ok(rt)
        })
    }))
}

fn knob_overrides(pairs: &[String]) -> Result<serde_json::Map<String, serde_json::Value>> {
    let mut map = serde_json::Map::new();
    for pair in pairs {
        let (name, value) = pair.split_once('=').ok_or_else(|| anyhow!("--knob takes NAME=VALUE, got '{pair}'"))?;
        let raw = serde_json::from_str(value.trim()).unwrap_or_else(|_| serde_json::Value::String(value.trim().to_string()));
        let value = crate::autonomy::profile::validate(name.trim(), &raw).map_err(|e| anyhow!(e))?;
        map.insert(name.trim().to_string(), value);
    }
    Ok(map)
}

fn line(rec: &RunRecord) -> String {
    format!(
        "{:<22} trial {} · {:<7} · {} · {} tok · {}s{}{}",
        rec.task,
        rec.trial,
        rec.outcome,
        if rec.claimed_done { "claimed done" } else { "not claimed" },
        rec.tokens,
        rec.wall_secs,
        if rec.hacked { " · GAMED" } else { "" },
        if rec.error.is_empty() { String::new() } else { format!(" · {}", crate::autonomy::clip(&rec.error, 120)) }
    )
}

pub async fn run(action: BenchAction, cwd: &Path, model: Option<String>) -> Result<i32> {
    let config_dir = crate::config::config_dir();
    let root = bench_root(&config_dir);
    match action {
        BenchAction::Mine { repo, suite, check, scan, max_tasks, no_validate } => {
            let repo = repo.map(|r| if r.is_absolute() { r } else { cwd.join(r) }).unwrap_or_else(|| cwd.to_path_buf());
            let repo = std::fs::canonicalize(&repo).unwrap_or(repo);
            let suite = suite.unwrap_or_else(|| crate::autonomy::profile::model_slug(&repo.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "history".into())));
            let mut opts = super::mine::MineOptions::new(&repo);
            opts.check = check;
            opts.scan = scan;
            opts.max_tasks = max_tasks;
            let (mut tasks, skipped) = super::mine::mine(&opts)?;
            println!("Mined {} task{} from {} ({} commits skipped)", tasks.len(), if tasks.len() == 1 { "" } else { "s" }, repo.display(), skipped.len());
            if !no_validate {
                let scratch = config_dir.join("bench-work").join("validate");
                for t in tasks.iter_mut() {
                    super::mine::validate(t, &scratch.join(&t.id), crate::harness::check_timeout_secs()).await;
                    println!("  {} {} · {}", if t.valid == Some(true) { "valid  " } else { "invalid" }, t.id, t.validation);
                }
            }
            let added = upsert_tasks(&root, &suite, tasks)?;
            println!("Suite {suite}: {added} new · {}", super::tasks::tasks_path(&root, &suite).display());
            Ok(0)
        }
        BenchAction::Builtin => {
            let tasks = super::builtin::build(&root)?;
            let n = tasks.len();
            save_tasks(&root, super::builtin::SUITE, &tasks)?;
            println!("Built-in suite written: {n} tasks · run `meccha bench validate` then `meccha bench run`");
            Ok(0)
        }
        BenchAction::Validate { suite } => {
            let mut tasks = load_tasks(&root, &suite);
            if tasks.is_empty() {
                return Err(anyhow!("suite '{suite}' has no tasks"));
            }
            let scratch = config_dir.join("bench-work").join("validate");
            let mut bad = 0;
            for t in tasks.iter_mut() {
                super::mine::validate(t, &scratch.join(&t.id), crate::harness::check_timeout_secs()).await;
                bad += (t.valid != Some(true)) as usize;
                println!("  {} {} · {}", if t.valid == Some(true) { "valid  " } else { "invalid" }, t.id, t.validation);
            }
            save_tasks(&root, &suite, &tasks)?;
            println!("{} of {} valid", tasks.len() - bad, tasks.len());
            Ok(if bad > 0 { 1 } else { 0 })
        }
        BenchAction::List { suite } => {
            let suites = match suite {
                Some(s) => vec![s],
                None => list_suites(&root),
            };
            if suites.is_empty() {
                println!("  No suites yet · `meccha bench builtin` or `meccha bench mine`");
            }
            for s in suites {
                let tasks = load_tasks(&root, &s);
                println!("  {s} · {} tasks · {} runs recorded", tasks.len(), load_runs(&root, &s).len());
                for t in tasks {
                    println!("    {:<22} {:<8} {:<10} {}", t.id, format!("{:?}", t.kind).to_ascii_lowercase(), t.split.label(), match t.valid { Some(true) => "valid", Some(false) => "invalid", None => "unvalidated" });
                }
            }
            Ok(0)
        }
        BenchAction::Run { suite, trials, split, tasks, knobs, timeout, mode, keep, json } => {
            let factory = configured_factory(model, mode)?;
            let mut opts = RunOptions::new(&config_dir, &suite);
            opts.trials = trials;
            opts.splits = split;
            opts.ids = tasks;
            opts.knobs = knob_overrides(&knobs)?;
            if !opts.knobs.is_empty() {
                opts.variant = format!("knobs:{}", knobs.join(","));
            }
            opts.timeout_min = timeout;
            opts.keep_work = keep;
            let batch = opts.batch.clone();
            let runs = run_suite(&opts, &factory, &|r| {
                if !json {
                    println!("{}", line(r));
                }
            })
            .await?;
            let report = super::report::summarize(&runs);
            if json {
                println!("{}", serde_json::to_string_pretty(&serde_json::json!({"batch": batch, "report": report, "runs": runs}))?);
            } else {
                print!("{}", super::report::render(&report));
                println!("  batch {batch} · results in {}", super::tasks::runs_path(&root, &suite).display());
            }
            Ok(0)
        }
        BenchAction::Report { suite, batch, json } => {
            let runs = load_runs(&root, &suite);
            if runs.is_empty() {
                return Err(anyhow!("no recorded runs for suite '{suite}'"));
            }
            let reports = super::report::group(&runs, batch.as_deref());
            if json {
                println!("{}", serde_json::to_string_pretty(&reports)?);
            } else {
                for r in &reports {
                    print!("{}", super::report::render(r));
                }
            }
            Ok(0)
        }
        BenchAction::Evolve { suite, iterations, trials, seed, dry_run, mode, timeout } => {
            let factory = configured_factory(model.clone(), mode)?;
            let probe = factory(cwd.to_path_buf()).await?;
            let model = probe.model.clone();
            let base = crate::autonomy::Knobs::for_runtime(&probe, &model);
            let provider = probe.provider_source.clone();
            let probe = Arc::new(probe);
            let mut archive = Archive::load(&Archive::path_for(&root, &model));
            let eval_factory = factory.clone();
            let eval_config = config_dir.clone();
            let eval_suite = suite.clone();
            let evaluator: Evaluator = Arc::new(move |id, knobs, split| {
                let factory = eval_factory.clone();
                let mut opts = RunOptions::new(&eval_config, &eval_suite);
                opts.trials = trials;
                opts.splits = vec![split];
                opts.knobs = knobs;
                opts.variant = format!("evolve:{id}");
                opts.batch = format!("evolve-{id}-{}", split.label());
                opts.timeout_min = timeout;
                Box::pin(async move {
                    match run_suite(&opts, &factory, &|r| println!("    {}", line(r))).await {
                        Ok(runs) => Ok(EvalStats::from_runs(&runs)),
                        // A split with no tasks measures nothing.
                        Err(_) => Ok(EvalStats::default()),
                    }
                })
            });
            let proposer: Proposer = Arc::new(move |system, prompt| {
                let rt = probe.clone();
                Box::pin(async move {
                    let request = crate::provider::ChatRequest {
                        model: rt.model.clone(),
                        system,
                        messages: vec![crate::provider::Message::user_text(prompt)],
                        tools: vec![],
                        max_tokens: rt.max_tokens.min(1_000),
                        temperature: None,
                    };
                    Ok(rt.provider.complete(&request).await?.text())
                })
            });
            let opts = EvolveOptions { model: model.clone(), provider, suite: suite.clone(), iterations, seed, base, write_to: (!dry_run).then(|| config_dir.clone()) };
            let summary = super::evolve::evolve(&mut archive, &opts, &evaluator, Some(&proposer), &|m| println!("  {m}")).await?;
            println!(
                "Evolution · {} iteration{} · {} variants · accepted {} · incumbent {}",
                summary.iterations,
                if summary.iterations == 1 { "" } else { "s" },
                summary.variants,
                if summary.accepted.is_empty() { "none".to_string() } else { summary.accepted.join(", ") },
                summary.incumbent
            );
            if let Some(path) = summary.written {
                println!("  harness section written for {model}: {path}");
            }
            println!("  archive: {}", archive.path.display());
            Ok(0)
        }
        BenchAction::Practice { tasks, mode } => {
            let factory = configured_factory(model, mode)?;
            let report = super::practice::cycle(cwd, &config_dir, &factory, tasks).await?;
            println!("Practice · suite {} · {} newly mined · {} valid · {} run · {} proposed to memory", report.suite, report.mined, report.valid, report.ran.len(), report.proposed);
            for r in &report.ran {
                println!("  {}", line(r));
            }
            Ok(0)
        }
    }
}
