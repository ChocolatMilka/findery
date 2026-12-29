<div align="center">

# 🔎 findery

### A local semantic index of your codebases — so you, and your coding agent, find code by **what it does** instead of the word you guessed

**Not a grep wrapper, and not a cloud service.** One embedding model, loaded once in the background, serves every project and every client: a CLI, an HTTP API, a Rust client, and an MCP bridge that puts `search` and `read` into Claude Code. Locating one function in an unfamiliar repository usually costs a `glob`, three to six `grep` and three to eight `Read` — 25,000 to 60,000 input tokens. With findery it is one call, tens of milliseconds, and a citation.

<p align="center">
  <img alt="Built with Rust" src="https://img.shields.io/badge/built%20with-Rust-FF7A45?style=for-the-badge&labelColor=1b1b2b">
  <img alt="MCP for Claude Code" src="https://img.shields.io/badge/MCP-Claude%20Code-5B4BE1?style=for-the-badge&labelColor=1b1b2b">
</p>
<p align="center">
  <img alt="Version 0.6.0" src="https://img.shields.io/badge/version-0.6.0-2E7D32?style=flat-square&labelColor=1b1b2b">
  <img alt="Rust 1.99+" src="https://img.shields.io/badge/rust-1.99%2B-FF7A45?style=flat-square&labelColor=1b1b2b">
  <img alt="Chunkers: 10 languages" src="https://img.shields.io/badge/chunkers-10%20languages-1D6FB8?style=flat-square&labelColor=1b1b2b">
  <img alt="Tests: 936" src="https://img.shields.io/badge/tests-936-9C27B0?style=flat-square&labelColor=1b1b2b">
</p>
<p align="center">
  <img alt="Search: hybrid vector + BM25" src="https://img.shields.io/badge/search-vector%20%2B%20BM25-5B4BE1?style=flat-square&labelColor=1b1b2b">
  <img alt="Re-sync: zero embeddings" src="https://img.shields.io/badge/re--sync-0%20embeddings-2E7D32?style=flat-square&labelColor=1b1b2b">
  <img alt="Store: SQLite or Qdrant" src="https://img.shields.io/badge/store-SQLite%20%C2%B7%20Qdrant-1D6FB8?style=flat-square&labelColor=1b1b2b">
  <img alt="Model: any /v1/embeddings" src="https://img.shields.io/badge/model-any%20%2Fv1%2Fembeddings-FF7A45?style=flat-square&labelColor=1b1b2b">
  <img alt="License: MIT OR Apache-2.0" src="https://img.shields.io/badge/license-MIT%20%7C%20Apache--2.0-555555?style=flat-square&labelColor=1b1b2b">
</p>

<img src="docs/img/search.png" width="100%" alt="findery search returning a doc section by keyword and a Rust enum by meaning, each with a path:start-end locator">

<sub>One question in plain words. Each hit is a `path:start-end` locator you can quote, the file to open, and the excerpt — here a doc section found by its words and a Rust enum found by its meaning.</sub>

<br>

<sub><a href="#-at-a-glance">At a glance</a> · <a href="#-highlights">Highlights</a> · <a href="#use-it">Use it</a> · <a href="#choosing-your-model">Models</a> · <a href="#what-this-changes">What it saves</a> · <a href="#architecture">Architecture</a> · <a href="docs/getting-started.md">Getting started</a> · <a href="docs/deploying.md">Deploying</a> · <a href="CLAUDE.md">Contributing</a></sub>

</div>

---

> **findery** *(n.)* — a place where finding gets done. The model is warm, the index is yours, and a question
> in plain words comes back as a line number.

> **Status.** `0.6.x`: the engine, the CLI, the HTTP API and the MCP bridge run natively on Windows (an
> `.msi` ships), on Linux, and in Docker. The suite is 936 tests under `clippy -D warnings`, with three
> watchdogs on the structure. Open work is in [`.claude/roadmap/`](.claude/roadmap/README.md), not hidden here.

## 📊 At a glance

| | |
|---|---|
| **Language** | 100% Rust — a five-layer workspace, one `findery` CLI, one `finderyd` daemon, one `findery-mcp` bridge |
| **Search** | Hybrid: vectors for the concept, BM25 for the exact identifier, fused by **rank** (RRF) — no calibration between two incomparable scales. Named intents (`usage`, `review`, `doc-sync`…) shape the query for the task |
| **Chunking** | Syntactic, per item, with a symbol and a breadcrumb: **Rust, JavaScript / TypeScript, Python, PHP, Axle, Java, Kotlin, Go, Markdown, JSON**; line windows for everything else. No tree-sitter, no C toolchain — a lexical scanner that never mistakes a brace in a string for a structural one |
| **Cost model** | A vector is keyed by `(recipe, content_hash)`, never by place. An unchanged tree, a re-clone, a `--full` or a reordered file cost **zero embeddings** |
| **Model** | Nothing hardcoded: any `/v1/embeddings` endpoint, local or hosted. Run Harrier or Qwen3-Embedding locally with the bundled llama.cpp runtime ([`runtime/`](runtime/)) or in Docker; keep several as profiles, each in its own file, and switch with `findery model use` |
| **Store** | Embedded SQLite — exact in-RAM scan, **12 ms at 50k chunks**, no service to run — or Qdrant (HNSW) beyond ~150k chunks. Switching re-embeds nothing |
| **Feeding it** | The daemon walks what it can see; a client walks what it cannot and pushes the contents. Same walk, same write path, so a container or another machine needs **nothing mounted** |
| **Failure** | A file that cannot be read becomes a `warning` in the sync report, never a silent skip. A search whose vectors cannot be had answers from keywords and says so |
| **Verification** | `make check`: `fmt`, `clippy -D warnings`, 936 tests, and three watchdogs — `check_layers.sh` (the layer law), `check_file_size.sh` (≤ 450 lines of code per file), `check_imports.sh` (imports grouped by layer). Performance claims are reproducible with `make bench` |
| **Exit** | Your vectors export as JSONL / JSON / raw `float32`. The bucket is the durable truth, the vector store is reconstructible from it |

---

## ✨ Highlights

- 🔍 **Hybrid search** — `"where is retrying handled"` and `"with_backoff"` both land, with no second index and no re-tuning.
- ⚡ **Re-syncing is free** — three gates (size and mtime, content hash, vector cache) make an unchanged repository cost zero embeddings; a re-sync after ten modified files takes seconds.
- 🔁 **Models are profiles** — `findery model use harrier` switches every project without a pin at the next command, no restart. Each model's vectors live in their own file, so switching back re-embeds nothing.
- 🖥️ **A local model in two commands** — [`runtime/`](runtime/) installs llama.cpp (Vulkan GPU, or CPU) behind llama-swap on Windows and Linux, with pinned versions and checked downloads, and can start it at login.
- 📡 **Works with nothing mounted** — the daemon reads your files, or the CLI reads them and pushes the contents: a container, another machine, any disk, no bind mounts.
- 🗄️ **A pluggable store** — SQLite until you outgrow it, Qdrant after; the numbers behind that threshold are measured and reproducible, including why an *embedded* ANN index was tried and ruled out.
- 🧭 **Scopes, not second indexes** — a `[scopes]` table in the project manifest names a restriction (`findery search --scope api "…"`) that filters the same index before scoring.
- 👯 **`findery duplicates`** — the code written more than once, across the whole project, from the vectors already stored: no model call.
- 🩺 **`findery doctor`** — names what is missing and the command that fixes it, model by model, including a daemon older than the CLI.
- 🤖 **Six MCP tools and seven prompts** — `search` and `read` become the agent's first reflex for locating code, in place of `glob` + `grep` + three `Read`; the project is found from the working directory, and `/mcp__findery__review` hands the agent a playbook with a checklist for the project's own languages.
- 🧱 **A layer law, checked by a script** — dependencies go down, data comes back up through `Result`, and the three swappable seams (`Embedder`, `VectorStore`, `Chunker`) are the only places an implementation changes.

> **New here?** [`docs/getting-started.md`](docs/getting-started.md) walks the
> whole setup step by step, with sizing tables and a troubleshooting section.
>
> **Handing it to a team?** [`docs/deploying.md`](docs/deploying.md).

---

## Use it

### 1. Install findery

```bash
git clone <this-repo> && cd findery
make install        # findery, finderyd, findery-mcp → ~/.cargo/bin
```

**On Windows**, where there is no `make`, the same task list is a PowerShell
script — same names, same commands:

```powershell
.\tools\tasks.ps1 install
.\tools\tasks.ps1 help        # every task
```

**Without a Rust toolchain**, every release ships a Windows installer — three
binaries in `Program Files`, `findery` on your `PATH`:

```powershell
msiexec /i findery-0.6.0-x64.msi     # from the latest release
findery --version
```

**Tab completion** — commands, flags, and names too: project ids after `-p`,
intents after `--intent`, model aliases, buckets, scopes. `findery completions
install` prints the one line to add to your shell's profile; on PowerShell,
that is this line in `$PROFILE`:

```powershell
findery completions powershell | Out-String | Invoke-Expression
```

`findery --help` lists the commands by theme; `findery <command> --help` ends
with examples to copy.

### 2. Give it a model

findery talks to any `/v1/embeddings` endpoint. Pick one way to run a model,
then point findery at it — two settings, written to the file the daemon reads.

**A — Natively, with the bundled runtime** *(a GPU without Docker)*. llama.cpp
behind llama-swap on `127.0.0.1:8090`, both pinned and checked by sha256. The
models are read from your LM Studio library when it has them, downloaded
otherwise (~1.3 GB for the two):

```bash
make models-install && make models-start           # Linux; Windows: .\tools\tasks.ps1 models-install, models-start
findery config set url   http://127.0.0.1:8090
findery config set model harrier-oss-v1-0.6b
```

`runtime/models.sh status` (or `models.ps1`) says what is up and loaded;
`autostart on` starts it at every login. Details in
[Choosing your model](#choosing-your-model).

**B — In Docker**, Hugging Face TEI serving Harrier on CPU (`make up-model-gpu`
for CUDA). The first start downloads about 1.2 GB of weights, once:

```bash
make up-model
findery config set url   http://127.0.0.1:8080
findery config set model microsoft/harrier-oss-v1-0.6b
```

**C — A runtime you already run** — LM Studio (`:1234`), Ollama (`:11434`),
vLLM, or a hosted provider: set `url` to it and `model` to the name it reports.

### 3. Index a project, then search it

In **any project, on any disk**:

```bash
cd D:/work/my-project
findery init                              # registers the directory, writes .findery/config.toml
findery sync                              # indexes it, with a progress bar
findery search "where is retry handled"   # the project is read from the manifest
```

No path to type, no mount to declare, **and nothing to start** — the first command
brings the index up in the background and says nothing about it, because it is not
something you asked to manage. Nothing to keep open.

Each hit is a `path:start-end` locator you can quote, an absolute path you can
open, and the excerpt itself.

The first index of a large repository takes minutes; everything after is
incremental. Run `findery doctor` whenever something looks wrong: it names what
is missing and the command that fixes it.

`init` leaves two things behind in the project: the manifest below, and the
index itself, which lives inside the project by default. Both are yours; the
index is gitignored for you.

```toml
# .findery/config.toml
project = "my-project"

[bucket]
name = "my-project"
path = ".findery/bucket.db"

[scopes.api]
paths = ["crates/server/**"]
```

`init` and `sync` are two steps on purpose: a repository can be registered and
its bucket chosen **before** any model is reachable. `findery init --sync`
does both in one go when you are ready.

### 4. Hand it to Claude Code

`.mcp.json` at the root of the project to index:

```json
{
  "mcpServers": {
    "findery": {
      "command": "C:/Program Files/findery/findery-mcp.exe"
    }
  }
}
```

That is the path the installer produces:

- **From a source checkout** — `<repo>/target/release/findery-mcp`
- **From `make install`** — whatever `~/.cargo/bin` resolves to

Whichever you name, it must be the bridge from the same build as the server it
talks to.

Restart Claude Code, then `/mcp`: six tools appear — `search`, `read`,
`duplicates`, `projects`, `sync`, `note` — and seven prompts. `search` becomes the agent's
first reflex for locating code, in place of `glob` + `grep` + three `Read`.

The bridge is launched by Claude Code rather than by your shell, so it takes its
daemon address from the `env` block of this file — add
`"env": { "FINDERY_SERVER_URL": "https://findery.internal.example.com" }` when
the daemon is not on loopback. Leave it out for a local one.

Details and the Docker variant: [`.claude/docs/mcp/README.md`](.claude/docs/mcp/README.md).

### Day to day

```bash
findery projects                  # your projects, the current one marked with a *
findery status                    # files, chunks, vectors
findery sync                      # after coding — near instant
findery watch                     # or let it resync on its own
findery search -p axle "retry"    # target another project from anywhere
findery search --intent usage "Indexer::sync"            # the call sites, not the definition
findery search --scope api "where is the retry policy"   # a named restriction from the manifest
findery duplicates                # the code written more than once
findery model ls                  # the model profiles, and which one is the default
findery bucket ls                 # the indexes it serves, one line per model file
findery detach                    # off the server, index kept and unlocked; `init` attaches it again
```

### The two ways to run this

|                      | Native daemon *(default)*         | All in Docker                          |
|----------------------|-----------------------------------|----------------------------------------|
| Commands             | a model (step 2) + `findery`      | `make up`                              |
| What's containerized | nothing, or the model alone       | model + daemon                         |
| Who reads your files | the daemon                        | **the CLI, and pushes them**           |
| Indexable projects   | anywhere, any disk                | anywhere, any disk                     |
| Bind mounts          | none                              | none                                   |
| Watching             | background                        | `findery watch`, foreground            |
| Who it's for         | a dev machine                     | a shared server, a CI, a remote daemon |

The daemon is a ~15 MB Rust binary with an embedded SQLite — containerizing it
on a dev machine gains nothing and costs the mount boundary.

The all-Docker mode needs no mounts either: when the daemon cannot see a
directory, the CLI reads it and sends the contents.

That is also what lets the daemon live on **another machine** —
`findery config set server <url>` and index normally.

### Naming a daemon

The address lives in the same settings file as everything else, so a client
finds its daemon without an environment variable:

```bash
findery config set server https://findery.internal.example.com
findery config set token  <the bearer token it asks for>
```

Precedence, narrowest last:

1. `--server` / `--token`
2. `FINDERY_SERVER_URL` / `FINDERY_API_TOKEN`
3. the settings file
4. loopback

The environment stays on top so one container image can serve every
deployment. `findery config set` warns when a variable is masking what it just
wrote.

### Buckets — your index, and anyone else's

A **bucket** is the set of SQLite files holding everything the daemon knows
about a set of projects — one file per model, named after it. **By default it
lives inside the project**, under `.findery/`: the index travels with the code,
and nothing is shared that you did not ask to share.

A bucket becomes shared when two projects point at the *same path* — a team
index on a shared drive is one name and one place:

```toml
[bucket]
name = "team"
path = "D:/shared/team.db"
```

```bash
findery bucket ls                   # what each one holds, file by file
findery bucket rm work --force      # projects and vectors go with it
```

The choice is made once, at registration: every later command follows the
project, so nobody has to remember which index a directory belongs to.

A `[scopes]` table in the same manifest declares named restrictions a search can
ask for — `findery search --scope api "…"` — which filter the same index before
scoring, never a second one.

---

## Using it from another Rust project

```toml
[dependencies]
findery-client = { path = "../findery/crates/client" }
findery-core   = { path = "../findery/crates/core" }
```

```rust
use findery_client::Client;
use findery_core::{ids::ProjectId, model::SearchRequest};

let client = Client::from_env()?;              // FINDERY_SERVER_URL / FINDERY_API_TOKEN
let project = ProjectId::new("my-project")?;
let answer = client.search(&SearchRequest::new(project, "where is retry handled")).await?;
for hit in answer.hits {
    println!("{}  {:.3}\n{}", hit.chunk.locator(), hit.score, hit.chunk.text);
}
```

`findery-client` depends on `findery-core`, `reqwest` and `tokio`: no SQLite, no
walker, no chunkers.

---

## What this changes

Without an index, locating something in an unfamiliar codebase costs one
`glob`, three to six `grep` and three to eight `Read` — commonly **25,000 to
60,000 input tokens**. With findery's `search`, the same question costs one call
and **2,500 to 3,500 tokens**; add the zero to two targeted `Read` it sometimes
needs and you are at **3,000 to 9,000** — about 85% less per exploration.

Exploration typically accounts for 40 to 60% of the input tokens of an agent
session on a codebase it doesn't know. Not every exploration is a lookup, so
count on cutting that share by ~70% rather than 85%: the **net gain is on the
order of 30 to 40% of the session** (28% to 42%), and just as much latency
saved — which often matters more.

The assumptions and the full calculation are detailed just below in
[ESTIMATE](#estimate--gains-and-savings).

---

## ESTIMATE — gains and savings

> Orders of magnitude, with the assumptions stated. Recalibrate on your own
> sessions: `/cost` in Claude Code gives the real measurement.

### Cost of an exploration, without and with the index

|                   | Without an index             | With findery's `search`      |
|-------------------|------------------------------|------------------------------|
| Tool calls        | 1 glob + 3-6 grep + 3-8 read | 1 search + 0-2 targeted read |
| Input tokens      | 25k – 60k                    | 3k – 9k                      |
| Round trips       | 8 – 15                       | 2 – 4                        |
| Perceived latency | 30 – 90 s                    | 3 – 8 s                      |

### Over a full session

Taking the midpoint — exploration is 50% of the input tokens of a work session
on an unfamiliar codebase, and 70% of it is removed, i.e. 35% of the session:

| Session            | Input without index | Input with index | Savings |
|--------------------|---------------------|------------------|---------|
| Short (1 question) | ~80k                | ~52k             | ~35%    |
| Medium (a feature) | ~500k               | ~325k            | ~35%    |
| Long (refactor)    | ~2M                 | ~1.3M            | ~35%    |

At **$5 per million input tokens** (substitute your model's price), a medium
session goes from about $2.50 to $1.63 of input cost, i.e. **~$0.90 saved per
session**. Ten sessions a day, twenty days a month: **~$175/month** per
developer.

On a flat subscription, the gain isn't monetary but shows up in quota: that
many more sessions before hitting the limit.

Real side effect: fewer reads of never-before-seen files means a more stable
context prefix, hence a **better cache hit rate** — cached reads are billed
at a tenth of the input rate.

### Productivity

The token savings aren't the main gain. What really changes:

- **Time to locate** drops from tens of seconds to a few seconds. Over
  20 to 40 lookups a day, that's 15 to 30 minutes.
- **First-try success rate** goes up: the agent finds semantically relevant
  code that a grep on the wrong keyword would have missed.
- **The context window stays useful longer**: fewer whole files swallowed,
  so fewer mid-task compactions.
- **The marginal cost of a new project is zero**: the model is already
  warm, indexing one more repository is a single command.

### Running cost

A ~500k-line workspace makes ~50k chunks. The scan and RAM figures are
measured (`make bench`), the disk one is taken from a real bucket
([`store/`](.claude/docs/store/README.md)); the indexing times are estimates
until the end-to-end benchmark exists ([roadmap R8](.claude/roadmap/README.md)).

| Item                                 | Order of magnitude                        |
|--------------------------------------|-------------------------------------------|
| First indexing, 500k lines, CPU      | 10 – 25 min                               |
| Same, GPU                            | 1 – 3 min                                 |
| Re-sync, nothing changed             | < 1 s, **zero embeddings**                |
| Re-sync after 10 modified files      | 2 – 10 s                                  |
| Vector scan, 50k chunks at 1024 dims | 5 ms                                      |
| Search, end to end (query embedded)  | 15 – 60 ms                                |
| Daemon RAM, 50k chunks at 1024 dims  | ~75 MB (51 MB of it the vectors)          |
| Disk, bucket + cache                 | ~400 MB (~8 kB per chunk at 1024 dims)    |

The break-even point is reached within a handful of sessions: a single
avoided exploration pays back several minutes of indexing.

---

## Architecture

<img src="docs/img/layers.png" width="100%" alt="The five layers of the findery workspace and the three swappable seams">

<sub>The five layers and the three seams. Every arrow goes down; `tools/watchdogs/check_layers.sh` fails the build if one goes up.</sub>

```text
 L4   findery-mcp (MCP stdio)      findery-cli (`findery`)        the edges
 L3   findery-server (axum)                              HTTP transport
 L2   findery-index                                      sync, search, jobs, watch
 L1   findery-chunk  findery-embed  findery-store  findery-walk  findery-client    one responsibility each
 L0   findery-core                                       vocabulary, zero I/O
```

Dependencies flow down, data flows back up through `Result`. Verified by
`make layers`.

| Page | Contents |
|------|---------|
| [`usage/`](.claude/docs/usage/README.md) | every flag, every knob, and when to reach for it |
| [`overview/pipeline.md`](.claude/docs/overview/pipeline.md) | from file to cited hit |
| [`overview/layers.md`](.claude/docs/overview/layers.md) | the law of the layers, and how each crate is laid out |
| [`chunk/`](.claude/docs/chunk/README.md) | chunking per language, lexical scanner, merging |
| [`embed/`](.claude/docs/embed/README.md) | models, profiles, the instruction, providers, the native runtime |
| [`store/`](.claude/docs/store/README.md) | bucket, backends, measurements, export |
| [`index/`](.claude/docs/index/README.md) | sync, hybrid search, jobs, watch, detach and rm |
| [`server/`](.claude/docs/server/README.md) | HTTP API reference |
| [`mcp/`](.claude/docs/mcp/README.md) | MCP tools, prompts and setup |

Two pages sit outside that set, written for readers rather than contributors:
[`docs/getting-started.md`](docs/getting-started.md) and
[`docs/deploying.md`](docs/deploying.md) — the latter for handing findery to a
team.

---

## Choosing your model

Nothing is hardcoded. `findery config set` writes the settings file the daemon
reads — same command as everywhere else on this page, so the choice survives the
terminal it was made in.

```bash
# The bundled native runtime (runtime/, see step 2)
findery config set url   http://127.0.0.1:8090
findery config set model harrier-oss-v1-0.6b

# A local runtime you already have (LM Studio :1234, Ollama :11434, vLLM…)
findery config set url   http://127.0.0.1:1234
findery config set model <the name that runtime reports>

# A remote provider
findery config set url   https://api.openai.com
findery config set model text-embedding-3-large
findery config set dim   3072
findery config set key   sk-...
```

Left untouched, the configuration points at DashScope's hosted
`qwen3.7-text-embedding`, which needs a key (`findery config set key …`).

Each setting also has a `FINDERY_EMBED_*` environment variable, and the
environment wins over the file, in the same order as `server` and `token`
above.

- `findery config show` prints what is set, secrets masked.
- `findery config set` warns when a variable is masking what it just wrote.

**Several models at once.** A `[models.<alias>]` table in the settings file is
a profile; [`config/findery.toml`](config/findery.toml) ships `harrier` and
`qwen3` as examples. `findery model use <alias>` makes one the default at the
next command, a project can pin its own (`findery init --model <alias>`), and
each model's vectors live in their own file of the bucket — switching back
re-embeds nothing. Changing a model's name or width, on the other hand, opens a
new vector space: the next `sync` embeds again.

**The native runtime.** [`runtime/models.ps1`](runtime/models.ps1) (Windows)
and [`runtime/models.sh`](runtime/models.sh) (Linux) take the same commands:

```text
install                llama.cpp + llama-swap, pinned and sha256-checked, and the models
                       (--backend cpu without a GPU; -Backend cpu on Windows)
pull                   the models only, into the LM Studio library or <runtime>/models
start | stop | restart | status | logs | ui | devices
autostart on|off       at every logon (Windows) or as a systemd user service (Linux)
uninstall              the binaries go; the config and the models stay
```

The versions and checksums live in [`runtime/pins.txt`](runtime/pins.txt), and
the served model names are the ones LM Studio uses, so vectors computed through
LM Studio are reused.

---

## Choosing your vector store

```bash
findery config set store qdrant                        # sqlite by default
findery config set store.qdrant.url http://127.0.0.1:6333
```

| Backend | Search | Service | When |
|---------|-----------|---------|-------|
| `sqlite` (default) | exact in-RAM scan — **12 ms at 50k chunks**, 50 ms at 200k | none | up to ~150k chunks |
| `qdrant` | HNSW, filters, int8 quantization | a local container | beyond that, or a shared index |

The switch **re-embeds nothing**: the bucket does not move, every vector is
already in the content-addressed cache, and the next `sync` fills the new store
from it.

The numbers are reproducible: `make bench`. The full reasoning — including why
an **embedded** ANN index was measured and then ruled out — is in
[`.claude/docs/store/README.md`](.claude/docs/store/README.md).

---

## Development

```bash
make check     # fmt-check + clippy -D warnings + test + the three watchdogs
make test      # 936 tests
make bench     # vector scan measurement
```

Windows: `.\tools\tasks.ps1 check` — it needs Git for Windows, because the
watchdogs are shell scripts and it finds that bash rather than WSL's.

The repository keeps the two kinds of scripts apart: [`tools/`](tools/) is the
repository's own development tooling (the task runner, the watchdogs), and
[`runtime/`](runtime/) is what a user runs to host a model.

- **The repo's rules** — [`.claude/rules/CONVENTIONS.md`](.claude/rules/CONVENTIONS.md)
- **Open work** — [`.claude/roadmap/README.md`](.claude/roadmap/README.md)

---

## License

MIT OR Apache-2.0
