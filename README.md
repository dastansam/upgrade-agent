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
