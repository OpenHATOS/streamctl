# Contributing to streamctl

Thanks for helping. This guide covers how to build the project, check your
change, and send it in.

## Prerequisites

- Rust 1.88 or newer (`rustup update stable`)
- The udev development headers (`systemd-devel` on Fedora, `libudev-dev` on
  Debian and Ubuntu)
- [`just`](https://github.com/casey/just) for the scan recipes (optional)
- A Stream Deck is only needed to try a change on real hardware. The tests
  run without one.

## Build and test

```bash
git clone https://github.com/OpenHATOS/streamctl
cd streamctl
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets
```

All three commands should finish with no failures and no warnings before you
open a pull request.

## Scan for secrets and vulnerabilities

`just scan` runs gitleaks, trivy and trufflehog over the repository. Install
the three tools first, then run:

```bash
just scan
```

Never commit your personal `streamctl.toml`. It is in `.gitignore`. Start from
`streamctl.example.toml` instead, and use placeholder host names in examples,
docs and tests.

## Making a change

1. Fork the repository and create a branch from `main`.
2. Keep the change focused. One fix or feature per pull request.
3. Add or update tests for behavior you change. Telemetry tests use the
   capture helper in `streamctl-telemetry`; see the tests in
   `crates/streamctld/src/device.rs` for examples.
4. Keep exported telemetry free of serials, file paths, host names and
   command arguments. `docs/telemetry.md` lists what is and is not recorded.
5. Update `README.md` and the files in `docs/` when behavior changes.
6. Open a pull request that says what changed and why.

## Reporting problems

Open an [issue](https://github.com/OpenHATOS/streamctl/issues) with the
deck model, your Linux distribution, and the output of
`journalctl --user -u streamctld`. Report security problems privately, as
described in [SECURITY.md](SECURITY.md).

## Code of conduct

By taking part you agree to follow the [Code of Conduct](CODE_OF_CONDUCT.md).

## License

By contributing, you agree that your work is licensed under the project's
terms: MIT or Apache 2.0, at the user's choice. See [LICENSE-MIT](LICENSE-MIT)
and [LICENSE-APACHE](LICENSE-APACHE).
