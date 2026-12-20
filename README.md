# upgrade-agent

Bump a dependency across a breaking version, commit, and run `upgrade-agent`. It loops over `cargo check` and `cargo test`, asks [Fireworks Nexus](https://docs.fireworks.ai/nexus/auto) (model `auto`) for each fix, and stops when both are green.

```
export FIREWORKS_API_KEY=...
cargo run --release -- path/to/crate
```

## How it works

1. It refuses to start on a dirty git tree, then works on a new branch, `upgrade-agent/<unix-ts>`. Your branch is never touched.
2. Each round sends one failure to Nexus: the first compiler error with its whole file (or 25 lines around it when the file is over 100,000 bytes), the other errors in that file, and hints from the source of the dependency: its public items, a module outline and the changelog part for the new version. Or, once the check is clean, the first failing test with its output, its source and `src/`.
3. The reply is a list of exact find and replace edits. An edit is applied only if `find` matches once, in a tracked `.rs` file inside the crate. `Cargo.toml` is closed, so undoing the bump is not a way out. Neither is losing a test: an edit that removes one, or adds `#[ignore]` or `#[should_panic]`, is refused.
4. Every round with an applied edit is a commit. If it made things worse it is rolled back, and the model is told what it broke.
5. `upgrade-report.md` on the branch lists every round: the error, the model Nexus picked, time, tokens and result.

Worse means more compiler errors, or more failing tests. There is one exception: a library that does not compile hides the errors in its tests and binaries, so a round that gets more targets to compile counts as progress even if the count goes up.

`--max-rounds` (15 by default) caps the Nexus calls over both stages. Virtual workspaces and members are not supported yet, run it on a crate that is its own workspace root.

## Results on real crates

On December 20, 2026 I ran the release build, default settings, on ten dependency upgrades that maintainers merged in public crates. Each case is the commit before the upgrade, with only `Cargo.toml` and `Cargo.lock` taken from the upgrade. A case counts as green when the agent ends with `cargo check` and `cargo test` passing; the tests were then run again on the branch it left.

| Crate | Upgrade | Errors at start | Rounds | Result | Tests passed | Time |
| --- | --- | --- | --- | --- | --- | --- |
| [chumsky](https://github.com/zesterer/chumsky/pull/723) | winnow 0.7 | 9 | 3 | green | 112 | 61s |
| [icalendar](https://github.com/hoodie/icalendar/pull/125) | nom 8 | 12 | 6 | green | 98 | 60s |
| [ghr](https://github.com/siketyan/ghr/pull/631) | git2 0.21 | 7 | 4 | green | 15 | 61s |
| [imara-diff](https://github.com/pascalkuthe/imara-diff/pull/16) | hashbrown 0.15 | 2 | 2 | green | 8 | 63s |
| [atom](https://github.com/rust-syndication/atom/pull/86) | quick-xml 0.37 | 29 | 2 | green | 203 | 54s |
| [rouille](https://github.com/tomaka/rouille/pull/283) | base64 0.21 | 2 | 1 | green | 169 | 39s |
| [huginn-net](https://github.com/biandratti/huginn-net/pull/62) | nom 8 | 10 | 1 | green | 26 | 20s |
| [lru-rs](https://github.com/jeromefroe/lru-rs/pull/202) | hashbrown 0.15 | 2 | 1 | green | 81 | 18s |
| [faketty](https://github.com/dtolnay/faketty/pull/17) | nix 0.29 | 4 | 1 | green | 2 | 5s |
| [kdl-rs](https://github.com/kdl-org/kdl-rs/pull/143) | winnow 0.7 | 39 | 15 | gave up | 0 | 241s |

Nine of ten ended green, in 21 rounds and 381 seconds in total, with all 811 tests passing. Nexus Auto routed 32 of the 36 calls to deepseek-v4p1-flash-1214-ultrafast and 4 to glm-5p3. The fixes are small: from one line in `atom` to 43 lines in `imara-diff`, and a round that makes things worse is rolled back (chumsky needed one).

kdl-rs failed. It has 39 errors in an 85,000-byte parser file, and the model kept answering with edits for the whole file at once, which ran past the 16,384-token reply limit. The first version, which sent only the 25 lines around one error and nothing about the new library version, went green on 6 of 10: it also failed on icalendar (nom 8) and left 32 errors in kdl-rs. Showing the public items, module outline and release notes of the new version, and the other errors of the same file, is what closed icalendar and imara-diff.

These are single runs. Which model Nexus picks, and what it writes, varies between runs, so treat the numbers as one measurement, not a benchmark.

Limits a user should know:

- It needs a crate that is its own workspace root, and good tests. It cannot tell a weaker assertion from a stronger one: it only refuses edits that remove a test or add `#[ignore]` or `#[should_panic]`.
- Big files can push a reply past the token limit, and it keeps trying until `--max-rounds` even after several cut-off replies on the same error.
- Read the diff before merging. In imara-diff an earlier attempt replaced hashbrown's table with a small one of its own that passed the tests; the kept fix uses hashbrown's `HashTable` as the maintainer's did.

`eval/cases.tsv` lists the ten cases and `examples/real_crates.rs` runs them all: `cargo run --release --example real_crates -- <work dir> [names...]`. It builds and passes clippy; the table above was measured with the same steps run by a script, not by the example itself.

Parts of this tool were written with Claude Code. After the first real-crate runs, Claude Code was connected to Fireworks Nexus Auto while it added the dependency hints and the module-path test lookup.

## Demo

`demo/` is a small config crate that was written for `toml` 0.5 and bumped to `toml` 1. Two errors stop the library from compiling, a third one hides in the integration test, and after that two tests fail, because `str::parse::<toml::Value>()` now parses a single value instead of a document. A third fails if the `line_col` fix gets the error position wrong.

```
cp -R demo demo-run
git -C demo-run init -b main && git -C demo-run add . && git -C demo-run commit -m "Bump toml to 1"
cargo run --release -- demo-run
```

To run it again, go back with `git -C demo-run switch main`.

## Tests

`cargo test` runs the real binary against a local server that plays Nexus, so it needs no key.
