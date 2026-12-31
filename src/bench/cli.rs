//! `meccha bench …`: the command-line side of the bench.

use super::evolve::{Archive, EvalStats, EvolveOptions, Evaluator, Proposer};
use super::run::{load_runs, run_suite, Factory, RunOptions, RunRecord};
use super::tasks::{bench_root, list_suites, load_tasks, save_tasks, upsert_tasks, Split};
use crate::cli_out::{self, Check};
use crate::config::PermissionMode;
use crate::theme;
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
        /// Repository to mine [default: this folder]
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
    /// Run one practice cycle on this folder's history now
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
    let app = crate::security::agreed::app_config().unwrap_or_default();
    let resolved = crate::config::resolve_provider(&crate::config::ProviderOverrides::default())?;
    let mut config = crate::daemon::DaemonConfig::from_app(&app, &resolved.config);
    config.permission_mode = mode.unwrap_or(PermissionMode::AcceptEdits);
    crate::swarm::prepare(&resolved.config, model.as_deref().unwrap_or(&resolved.config.model));
    Ok(Arc::new(move |cwd: PathBuf| {
        let config = config.clone();
        let model = model.clone();
        Box::pin(async move {
            let spec = crate::daemon::mission::MissionSpec { goal: "bench".into(), cwd: cwd.clone(), model: model.clone(), permission_mode: Some(config.permission_mode), ledger: true, allow_commands: false, full_autonomy: None };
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

/// `text` for a person, or the plain line a pipe has always had.
fn say(state: Check, text: &str, piped: &str, color: bool) {
    cli_out::put(&match cli_out::layout_width() {
        Some(_) => cli_out::check_row(state, text, None, "", color),
        None => format!("{piped}\n"),
    });
}

/// One finished run: `✓ parse-dates  trial 1 · claimed done · 1200 tok · 31s`.
fn run_line(rec: &RunRecord, indent: &str, color: bool) -> String {
    let Some(width) = cli_out::layout_width() else { return format!("{indent}{}\n", line(rec)) };
    let state = match rec.outcome.as_str() {
        _ if rec.hacked => Check::Warn,
        "pass" => Check::Ok,
        _ => Check::Fail,
    };
    let facts = line(rec);
    let facts = facts.split_once("trial ").map_or(facts.clone(), |(_, rest)| format!("trial {}", rest.split(" · ").map(str::trim).collect::<Vec<_>>().join(" · ")));
    cli_out::check_line(state, &rec.task, 22, &facts, None, width, color)
}

/// Whether a task's grader was seen to work, in a word and its color.
fn validity(valid: Option<bool>, color: bool) -> String {
    match valid {
        Some(true) => theme::paint_hex(theme::SUCCESS, "✓ valid", color),
        Some(false) => theme::paint_hex(theme::ERROR, "✗ invalid", color),
        None => cli_out::muted("· unvalidated", color),
    }
}

fn validated(t: &super::tasks::BenchTask, color: bool) {
    let ok = t.valid == Some(true);
    cli_out::put(&match cli_out::layout_width() {
        Some(width) => cli_out::check_line(if ok { Check::Ok } else { Check::Fail }, &t.id, 22, &t.validation, None, width, color),
        None => format!("  {} {} · {}\n", if ok { "valid  " } else { "invalid" }, t.id, t.validation),
    });
}

/// A report for a person sits at the margin under a bold title.
fn report_text(report: &super::report::Report, color: bool) -> String {
    let text = super::report::render(report);
    if cli_out::layout_width().is_none() {
        return text;
    }
    let (head, rest) = text.split_once('\n').unwrap_or((&text, ""));
    format!("{}\n{rest}", cli_out::title(head, color))
}

pub async fn run(action: BenchAction, cwd: &Path, model: Option<String>, color: bool) -> Result<i32> {
    let config_dir = crate::config::config_dir();
    let root = bench_root(&config_dir);
    match action {
        BenchAction::Mine { repo, suite, check, scan, max_tasks, no_validate } => {
            let repo = repo.map(|r| if r.is_absolute() { r } else { cwd.join(r) }).unwrap_or_else(|| cwd.to_path_buf());
            let repo = meccha_sys::path::canonicalize(&repo).unwrap_or(repo);
            let suite = suite.unwrap_or_else(|| crate::autonomy::profile::model_slug(&repo.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "history".into())));
            let mut opts = super::mine::MineOptions::new(&repo);
            opts.check = check;
            opts.scan = scan;
            opts.max_tasks = max_tasks;
            let (mut tasks, skipped) = super::mine::mine(&opts)?;
            let mined = format!("Mined {} task{} from {} ({} commits skipped)", tasks.len(), if tasks.len() == 1 { "" } else { "s" }, repo.display(), skipped.len());
            say(Check::Ok, &mined, &mined, color);
            if !no_validate {
                let scratch = config_dir.join("bench-work").join("validate");
                for t in tasks.iter_mut() {
                    super::mine::validate(t, &scratch.join(&t.id), crate::harness::check_timeout_secs()).await;
                    validated(t, color);
                }
            }
            let added = upsert_tasks(&root, &suite, tasks)?;
            let path = super::tasks::tasks_path(&root, &suite);
            say(Check::Ok, &format!("Suite {suite}: {added} new · {}", theme::short_path(&path)), &format!("Suite {suite}: {added} new · {}", path.display()), color);
            Ok(0)
        }
        BenchAction::Builtin => {
            let tasks = super::builtin::build(&root)?;
            let n = tasks.len();
            save_tasks(&root, super::builtin::SUITE, &tasks)?;
            let written = format!("Built-in suite written: {n} tasks");
            say(Check::Ok, &written, &format!("{written} · run `meccha bench validate` then `meccha bench run`"), color);
            if cli_out::layout_width().is_some() {
                cli_out::put(&cli_out::next_step("`meccha bench validate`, then `meccha bench run`", 4, color));
            }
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
                validated(t, color);
            }
            save_tasks(&root, &suite, &tasks)?;
            let summary = format!("{} of {} valid", tasks.len() - bad, tasks.len());
            say(if bad > 0 { Check::Fail } else { Check::Ok }, &summary, &summary, color);
            Ok(if bad > 0 { 1 } else { 0 })
        }
        BenchAction::List { suite } => {
            let suites = match suite {
                Some(s) => vec![s],
                None => list_suites(&root),
            };
            if suites.is_empty() {
                cli_out::put(cli_out::pick("  No suites yet\n", "  No suites yet · `meccha bench builtin` or `meccha bench mine`\n"));
                if cli_out::layout_width().is_some() {
                    cli_out::put(&cli_out::next_step("`meccha bench builtin` or `meccha bench mine` makes one", 2, color));
                }
            }
            for (i, s) in suites.into_iter().enumerate() {
                let tasks = load_tasks(&root, &s);
                let runs = load_runs(&root, &s).len();
                let kind = |t: &super::tasks::BenchTask| format!("{:?}", t.kind).to_ascii_lowercase();
                if let Some(width) = cli_out::layout_width() {
                    let facts = format!("{} task{} · {runs} run{}", tasks.len(), if tasks.len() == 1 { "" } else { "s" }, if runs == 1 { "" } else { "s" });
                    let rows: Vec<Vec<String>> = tasks.iter().map(|t| vec![t.id.clone(), kind(t), t.split.label().to_string(), validity(t.valid, color)]).collect();
                    let gap = if i > 0 { "\n" } else { "" };
                    let table = cli_out::table(&["TASK", "KIND", "SPLIT", "GRADER"], &rows, &[false; 4], color);
                    cli_out::put(&format!("{gap}{}\n{table}", cli_out::title_with(&s, &facts, width, color)));
                    continue;
                }
                cli_out::put(&format!("  {s} · {} tasks · {runs} runs recorded\n", tasks.len()));
                for t in tasks {
                    cli_out::put(&format!("    {:<22} {:<8} {:<10} {}\n", t.id, kind(&t), t.split.label(), match t.valid { Some(true) => "valid", Some(false) => "invalid", None => "unvalidated" }));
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
                    cli_out::put(&run_line(r, "", color));
                }
            })
            .await?;
            let report = super::report::summarize(&runs);
            if json {
                cli_out::raw_line(&serde_json::to_string_pretty(&serde_json::json!({"batch": batch, "report": report, "runs": runs}))?);
            } else {
                cli_out::put(cli_out::pick("\n", ""));
                cli_out::put(&report_text(&report, color));
                cli_out::put(&format!("  batch {batch} · results in {}\n", super::tasks::runs_path(&root, &suite).display()));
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
                cli_out::raw_line(&serde_json::to_string_pretty(&reports)?);
            } else {
                for (i, r) in reports.iter().enumerate() {
                    cli_out::put(if i > 0 { cli_out::pick("\n", "") } else { "" });
                    cli_out::put(&report_text(r, color));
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
                    match run_suite(&opts, &factory, &|r| cli_out::put(&run_line(r, "    ", color))).await {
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
            let summary = super::evolve::evolve(&mut archive, &opts, &evaluator, Some(&proposer), &|m| cli_out::put(&format!("  {m}\n"))).await?;
            let done = format!(
                "Evolution · {} iteration{} · {} variants · accepted {} · incumbent {}",
                summary.iterations,
                if summary.iterations == 1 { "" } else { "s" },
                summary.variants,
                if summary.accepted.is_empty() { "none".to_string() } else { summary.accepted.join(", ") },
                summary.incumbent
            );
            say(Check::Ok, &done, &done, color);
            if let Some(path) = summary.written {
                cli_out::put(&cli_out::follow_up(&format!("harness section written for {model}: {path}"), cli_out::pick(4, 2), color));
            }
            cli_out::put(&cli_out::follow_up(&format!("archive: {}", archive.path.display()), cli_out::pick(4, 2), color));
            Ok(0)
        }
        BenchAction::Practice { tasks, mode } => {
            let factory = configured_factory(model, mode)?;
            let report = super::practice::cycle(cwd, &config_dir, &factory, tasks).await?;
            let done = format!("Practice · suite {} · {} newly mined · {} valid · {} run · {} proposed to memory", report.suite, report.mined, report.valid, report.ran.len(), report.proposed);
            say(Check::Ok, &done, &done, color);
            for r in &report.ran {
                cli_out::put(&run_line(r, "  ", color));
            }
            Ok(0)
        }
    }
}
