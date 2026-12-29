# The layer law

> Dependencies go **down**. Data comes back **up** through return values
> (`Result`), never through an import. An edge that goes up is a dead
> design. Mechanical truth: `bash tools/watchdogs/check_layers.sh`.

## The stack

```text
 L4   findery-mcp            findery-cli              the edges: MCP stdio, `findery`
       │                  │                 they speak HTTP, nothing else
       ▼                  ▼
 L3   findery-server                             HTTP transport (axum)
       │                                    validate → 1 Indexer call → serialize
       ▼
 L2   findery-index                              THE ENGINE
       │                                    sync, search, jobs, watch
       ├──────────┬──────────┬───────────┐
       ▼          ▼          ▼           ▼
 L1   findery-chunk  findery-embed  findery-store    findery-client
       │          │          │           │      (findery-client points up at nothing:
       └──────────┴──────────┴───────────┘       it stands alone)
                       │
                       ▼
 L0   findery-core                               THE VOCABULARY
                                            types, ids, errors, config, traits
                                            no internal dependency, no I/O
```

## What each layer is allowed to know

| Crate                        | Layer | Knows                                | Doesn't know                             |
|------------------------------|-------|--------------------------------------|------------------------------------------|
| `findery-core`               | L0    | types, contracts, config             | that a disk or a network exists          |
| `findery-chunk`              | L1    | how to chunk text                    | where the text comes from, what it's for |
| `findery-embed`              | L1    | how to talk to an embeddings runtime | what a project or a chunk is             |
| `findery-store`              | L1    | how to persist and search            | what produced the vectors                |
| `findery-walk`               | L1    | which files belong to a project      | who will read them                       |
| `findery-client`             | L1    | the HTTP API                         | the rest of the daemon                   |
| `findery-index`              | L2    | orchestrating the four               | that a transport exists                  |
| `findery-server`             | L3    | HTTP, auth, status codes             | how a sync works                         |
| `findery-mcp`, `findery-cli` | L4    | rendering readable results           | that a bucket exists                     |

## The four rules that are verified

| Rule     | Statement | Why |
|----------|-----------|-----|
| **R-01** | No edge goes up or crosses at the same level | a cycle of layers is a cycle of responsibilities |
| **R-02** | `findery-core` depends on no workspace crate | L0 must stay importable everywhere, including in an isolated test |
| **R-03** | `findery-client` carries no store, index, chunk, or embed | it can be dropped into any project; it must not pull in SQLite |
| **R-04** | `findery-mcp` doesn't touch the engine | the bridge is a wire, not a second daemon |

## Why this split, and not a single crate

Three concrete reasons, not aesthetics:

1. **The client** — `findery-client` has to be able to land in a third-party
   project without dragging `rusqlite`, `ignore` and `notify` along. Without
   the L0/L1 cut, that's impossible.
2. **Swapping backends** — `VectorStore` has two implementations that share
   no line of code. The day a third one shows up, it only has to honor a
   trait — nothing in `findery-index` moves.
3. **The cost of a bug** — "What does a sync do" has ONE home. When the
   behavior is wrong, there's one file to read, not three transports to
   compare.

## Where to put something new

| What you're adding             | Where |
|--------------------------------|-------|
| A field a client can see       | `findery-core::model` or `findery-core::api` |
| A rule about which files count | `findery-walk` — both feeding sides get it |
| A language to chunk            | `findery-chunk`, + one line in `Registry` |
| An embeddings provider         | `findery-embed` — often **zero code**: it's config |
| A vector database              | `findery-store::vectors`, impl of `VectorStore`, + a branch in `build_vector_store` |
| A sync or ranking rule         | `findery-index` — **never** in a handler |
| An HTTP route                  | `findery-server::routes` + a `findery-client` method + an MCP tool |
| A tool for Claude Code         | `findery-mcp::tools` |
| A CLI command                  | `findery-cli::commands` + its arguments in `args` + one arm in `dispatch` |

## Inside each crate

A crate's root holds its entry point and the few types everything in it leans
on; everything else lives in a directory named for what it is for. A file
alone at the root is a file nobody could place — which is the signal to find
it a home, not to add a neighbor.

| Crate | Root | Directories |
|-------|------|-------------|
| `findery-core` | `error`, `ids`, `traits`, `manifest` | `model/` (what is indexed and how it is asked for, `filter` included) · `api/` (the wire) · `config/` (the daemon's settings and profiles) · `intent/` (the intent library and the plans it resolves to) · `embedding/` (`recipe`, `prompt`) · `support/` (`clock`, `path_map`, `serde_str`) |
| `findery-store` | `lib` (the factories), `export` | `bucket/` (the SQLite file: `projects`, `chunks`, its `schema/` with one SQL file per version, `embeddings/` for the cache and the live set, its disk `space`) · `files/` (`layout`, `journal`, `registry`, `adopt`, `migrate`: which files make a bucket and how they move) · `vectors/` (`sqlite`, `qdrant`) |
| `findery-index` | `lib` (the `Indexer` and its boot order), `gates`, `models` | `storage/` (families, members, boot, the blocking pool) · `projects/` (registration, spec, documents, status) · `lifecycle/` (drain, `detach` / `rm`, `bucket rm`, removals and tombstones) · `jobs/` (the registry, progress, watchers) · `sync/` · `search/` (legs, fusion, intents, pairing, `read`) · `duplicates/` (the copies across a project) |
| `findery-cli` | `main` (the entry), `dispatch` (one arm per command) | `args/` (the clap surface, its grouped `help/`, its `complete/`ion, the `vocab` it advertises) · `commands/` (one module per command or family) · `settings/` (the settings file, the endpoint) · `workspace/` (the project around the cwd, its manifest) · `ui/` (palette, renderers, the search view, the sync board) |

`findery-chunk` already splits by concern (`langs/`, `scanner/`, the shared
`brace` / `header` / `items` / `sizing` passes). `findery-embed`, `findery-walk`,
`findery-client` and `findery-server` are a handful of files each, one concern
per file, and stay flat.
`findery-mcp` splits what a tool takes (`args`), what it does (`tools/`), how
its answer reads (`render/`) and the playbooks it serves (`prompts/`).

## The trap we already dodged once

The DTOs nearly ended up living in `findery-server`. Result:

- `findery-client` couldn't see them;
- `findery-mcp` would have redefined its own;
- and the three would have diverged at the first field added.

They live in L0 (`findery-core::api`) — adding a field breaks everyone's
compilation, which is **exactly** the desired failure mode.
