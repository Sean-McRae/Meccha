# Code intelligence

`src/code/` gives the model the editor's knowledge of the code: what a
symbol is and where it is used, whether an edit broke something, which tests
a change affects, and what a program actually does at runtime. Every part is
model, provider and OS agnostic and degrades to a labelled fallback when a
language server, debugger or tool is missing; none of it is required.

## Loading and permissions

The nine tools (`Lsp`, `CodeSearch`, `SymbolEdit`, `AstGrep`, `TestImpact`,
`Debug`, `ApplyPatch`, `Checkpoint`, `DepSource`) are `ExtTool` entries in
`tools::registry::EXT_TOOLS`, so they take the one deferral path every
extension tool takes: the session's tier (under the user's and the model
table's tool profile) keeps them behind ToolSearch, whose catalog lists them
one line each, and `select:Name` loads a schema. A subagent without
ToolSearch gets the ones its allow-list names up front (Explore and Plan:
CodeSearch and Lsp; code-reviewer: Lsp; test-runner: TestImpact). ApplyPatch
is up front for patch-trained families through the model table's
`patch-format` entry (`"tools": {"load": ["ApplyPatch"]}`); a user who wants
patches only defers Edit and MultiEdit in `"tools"`.

`code::access` decides each call for the permission engine. Lookups only
read (every Lsp action but rename, CodeSearch, DepSource, dry-run AstGrep,
TestImpact without run, Checkpoint list/diff, Debug stack, vars, output and
status) and are allowed in plan mode and without approval. Writes whose
files are known up front (SymbolEdit, ApplyPatch, `apply_patch` in Bash,
AstGrep's path, a Checkpoint restore of a file) follow Edit's accept-edits,
scratch and protected-path rules for each file. Files a call finds while
running (an AstGrep rewrite's matches, an Lsp rename's edits, a Checkpoint
restore of the last N writes or of a snapshot) pass the protected-path check
before anything is written (`code::guard_protected`): a protected file is
refused, nothing is changed, and the model is told to edit it with Edit so
the user approves it; bypass mode and the user's rules or grants naming the
file let it through.

Programs the tools start run the project's code or read its config, so each
is decided as the command line it runs, as Bash would be: a Debug launch as
`python3 app.py args` (or the binary), each TestImpact command when it runs
(asking the user when the engine asks), a language server's command line on
an Lsp call (asked the same way) and, for the diagnostics after an edit,
only when the engine allows it outright (otherwise the syntax check stands
in). Prettier runs on format-on-write only when its command is allowed
outright (a project-local binary or a JavaScript config runs the project's
code). Server, adapter and formatter commands come from the built-in table
and the user's `code` settings; a restricted (untrusted) folder's
`.meccha/settings.json` is ignored at load, so it can never name one.
Syntax checks run Python with `-I`; `go env` runs with `GOTOOLCHAIN=local`;
TestImpact's `git status` runs with `core.fsmonitor=false`.

## Post-edit checks (`code/checks.rs`)

Write, Edit, MultiEdit and every code tool that writes pass through one path:

1. **Placeholder guard.** In source files, an edit that introduces a lazy
   placeholder the old text did not have (`// ... rest of code unchanged`,
   `# existing code here`, `/* ... */`, `{/* ... other components ... */}`,
   in any comment syntax; a bare `...` is code, not a placeholder) is refused
   with the phrase quoted, before anything is written. Markdown and
   prose are never checked. `code.placeholderGuard: false` turns it off.
2. **Whitespace-tolerant Edit.** An `old_string` that matches nowhere
   exactly but matches exactly one run of whole lines once indentation and
   runs of spaces are ignored is applied there, re-indented to the file
   (`code/lenient.rs`); the result says `applied to the whitespace-equivalent
   lines A–B`. Two candidates refuse as before. `code.whitespaceTolerantEdit`.
3. **Format** (off by default, `code.formatOnWrite`): rustfmt, ruff/black,
   gofmt, zig fmt, clang-format (only with a config) or prettier (only when
   the project has it), and the result says the file changed and to Read it
   before the next exact Edit.
4. **Diagnostics, only the new ones.** With the file's language server
   running (or startable), the diagnostics before the edit are compared with
   the ones published after it (the wait: a mark before the change, a
   publication past it, 300 ms to settle, 1 s warm or 3 s cold), keyed by
   severity, code, message and the line's text so line shifts do not count.
   Errors the edit caused in other files are reported too. Without a server,
   a syntax check stands in (rustfmt's parser, Python's `ast`, `gofmt -e`,
   `bash -n`, `node --check`, a JSON parser, a bracket balance check), again
   reporting only problems the old text did not have. The line reads `Checks:
   no new problems via rust-analyzer` or `Checks: 2 new errors via pyright`
   and the errors, at most 10 per file.

## Language servers (`code/lsp/`)

The client (`code/transport.rs` framing and JSON-RPC on threads, `lsp/mod.rs`
document sync, diagnostics and position encodings) is ours; `lsp-types` is
pinned for the types only. `lsp/servers.rs` knows rust-analyzer,
basedpyright/pyright/pylsp, typescript-language-server, gopls, clangd, jdtls,
lua-language-server, zls, sourcekit-lsp, ruby-lsp, csharp-ls,
kotlin-language-server and bash-language-server; each is probed with
`--version` before use (a rustup proxy without the component fails the
probe) and missing ones are named with how to install them. Servers start on
first use per (server, project root), at most three tries, exit with
Meccha's stdin, and are reconfigured through `code.lsp.<name>` (command,
args, extensions, rootMarkers, initialization, settings, env, disabled).
Open documents changed on disk by anything else are re-sent before a query.
The reader hands over each message with the connection it came from (the
debug adapters use the same transport), so a request sent the moment the
server starts is answered.

`Lsp` actions: definition (with `include_body`), references (grouped by
file), hover, symbols, workspace_symbols, implementations, type_definition,
incoming_calls, outgoing_calls, rename (applied as one undoable change set,
refused when it would touch files outside the workspace or create/rename
files), diagnostics and restart. A target is a symbol name (`name`,
`Type::method`, `Class.method`), optionally with a file, or a file, line
and column. Without a server, every action but rename answers from outlines
and word-boundary text search with comments and strings excluded, and says
`via text search (no language server: <how to install one>)`.

Outlines (`code/outline.rs`) come from the server's document symbols, else a
per-language heuristic (ranges by brace or indentation matching), else the
code map's definition tags (`memory::codemap::tags`, which adds Elixir and
Haskell), each range running to the next definition. A parser-backed engine
can be put first with `outline::set_provider`.

## Other tools

- **CodeSearch** (`code/search.rs`): BM25 over symbol-sized chunks, tokens
  split on camelCase and snake_case and singularised, names and paths
  weighted, files edited this session slightly ahead; the index is kept in
  memory and only changed files are re-read. With the `embeddings` cargo
  feature and `code.embeddings` (a local OpenAI-compatible `/embeddings`
  endpoint), dense similarity is fused by reciprocal rank.
- **SymbolEdit** (`code/symbol_edit.rs`): replace, insert before or after, or
  delete a whole symbol by name, re-indented to its place, keeping its doc
  comment and attributes unless the new text starts with its own.
- **AstGrep** (`code/astgrep.rs`): `$A`, `$$$A`, `$_` patterns. The ast-grep
  library behind the default-off `ast-grep` feature (tree-sitter needs a C
  toolchain; 0.36 is the newest whose tree-sitter accepts our regex and
  serde_json pins), else the ast-grep CLI when `ast-grep`/`sg --version` says
  so, else a built-in token matcher (comments and layout ignored, brackets
  balanced, approximate, and labelled so). Rewrites are dry runs unless
  `dry_run: false`.
- **TestImpact** (`code/test_impact.rs`): tests in the changed file, naming
  conventions, test code using a changed symbol or importing the module, git
  co-change (Jaccard over the last 500 commits), tests that failed earlier
  this session; the exact command per runner (cargo, pytest, go, vitest,
  jest, mocha, node --test); `run` reports pass/fail per test and REGRESSION
  for a test that passed earlier; `baseline` first runs the same tests on the
  pre-session code in a temporary git worktree. It is the agent's to call:
  nothing is injected when a turn ends without a test run.
- **Debug** (`code/dap.rs`): a DAP client on the same transport. debugpy,
  lldb-dap/lldb-vscode, gdb 14+ (`-i dap`), dlv (TCP), or `code.debugAdapters`.
  Launch and every stop return a snapshot: location with source, the stack,
  locals and the program's output. One session per agent session, stopped
  after 30 idle minutes.
- **ApplyPatch** (`code/patch.rs`): the `*** Begin Patch` format (add,
  delete, update, move) with a four-pass context seek, applied
  atomically and checked. Shell calls of `apply_patch <<'EOF'` are routed to
  it. Up front beside Edit for the model table's patch-trained families
  (the ones `assets/models.json` marks so); `"tools": {"load":
  ["ApplyPatch"], "defer": ["Edit", "MultiEdit"]}` makes it the edit tool.
- **Checkpoint** (`code/checkpoint.rs`): the model's own undo over the
  per-file checkpoints (list, diff since the session started, restore a file,
  undo the last N writes), plus whole-workspace `save`/`restore` by name in
  the session's shadow repository (`snapshot.rs`).
- **DepSource** (`code/dep_source.rs`): the locked version's source on disk
  (Cargo.lock → CARGO_HOME registry or git checkout; node_modules checked
  against package-lock; the project virtualenv or interpreter site-packages
  checked against poetry/uv/requirements pins; go.mod → GOMODCACHE), with a
  symbol's definition or a file inside the package.
