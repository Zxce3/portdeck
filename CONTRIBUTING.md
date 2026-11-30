# Contributing

Build and test steps are in the [README](README.md#develop).

- Tests must never touch real ports. Use `MockBackend` or a fake sysfs tree.
- Every new hardware write is a variant of `Op` in `crates/core/src/backend.rs`. There is
  no "write this path" operation, and there should not be one.
- A control that the hardware cannot do must say why, rather than disappear.
- Use [Conventional Commits](https://www.conventionalcommits.org/) and sign off with
  `git commit -s`.
- Before a pull request: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
  `cargo test`, and in `app/`: `bun run check` and `bun test src`.

Hardware reports are welcome: include `lsusb -t`, your laptop or hub model, and the output
of `portdeck list --all`. Remove serial numbers first.
