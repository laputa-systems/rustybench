# Development and source map

[`rust-toolchain.toml`](../rust-toolchain.toml) selects the development
nightly. CI runs `cargo check` and tests on Linux and macOS with that pin.

The allocator feature gate supports the Rust 1.100 minimum declared in
[`Cargo.toml`](../Cargo.toml). Rust 1.101 and later use the stabilized
allocator API. To check both paths, run the workspace on a Rust 1.100
nightly and on the pinned toolchain. On the pin, use
`RUSTFLAGS=-Dstable_features` and `RUSTDOCFLAGS=-Dstable_features` to
check that the compatibility gate stays inactive.

## Maintainer targets

The [`Makefile`](../Makefile) defines these local workflows:

- `make test` runs `cargo test --locked`.
- `make lint` runs `cargo check` with warnings denied.
- `make publish` runs [`tools/bump_minor_release.sh`](../tools/bump_minor_release.sh).
- `make docker-build-arm64`, `make docker-test-arm64`, and
  `make docker-bench-arm64` build the Linux ARM64 image and run its test or
  benchmark command.

`sh tools/test_bump_minor_release.sh` checks the release script's version
comparison and planning functions without publishing.

Coverage does not establish assertion quality. A missing mutation gate or an
unconfirmed timeout is not a passing mutation result.

The path-filtered critical statistics mutation workflow uses cargo-mutants
27.1.0 on native Linux ARM64 musl. Its configured scope is the statistics
aggregation, median selection and sample collection functions; it prints
inventory and selected counts for each function, proves actual diff selection
and mismatch rejection, and checks an isolated real timeout at two bounds
before testing product mutants. Product timeouts, unexplained survivors and
missing outcome records fail the gate. The entire job is capped at ten runner
minutes; the product trial is capped separately.

The runner is a Bash boundary around cargo-mutants, Git and jq. This checkout
pins Kache via Buildlib but has no consumer XSH/XSHT runtime lock or shared
mutation runner; Buildlib's setup uses its own pinned XSH internally without
exporting it to consumer scripts. Keep the native tool receipt stable rather
than introducing an unqualified XSH dependency for this diagnostic alone.


The repository's supported targets, public names, timing backend, and schema
constraints are summarized in [AGENTS.md](../AGENTS.md).


The first native ARM-musl full-library mutation baseline exposed a test-only
framing failure, independently reproduced on unchanged `b518634c`. In the
[diagnostic run](https://github.com/laputa-systems/rustybench/actions/runs/52002930027/job/160787176096),
both pre-change and candidate parent tests exited 101; the ignored JSON child
probe exited 0 and emitted a valid schema-1 report for both identities, but
musl's libtest progress prefix appeared on the same line as that report. The
test's whole-line parser therefore found no JSON. The first corrected run reached
the expected-name assertion and exposed the same prefix on the first terse
listing line, also visible in both exact diagnostic child outputs. The probe
now separates each format's actual output from libtest's prefix, not just JSON.
The parsers, assertions, product report format, ordinary full tests, and full
native mutation baseline remain unchanged. The corrected native trial
must establish the actual outcome.


[The first complete native product trial](https://github.com/laputa-systems/rustybench/actions/runs/52004384175/job/160791874150)
at `1af7ceffe4be0171e9c54c8619d50b35e2042d57` passed the unmutated
ARM-musl library baseline (106 passed, four existing ignores), real diff
selection controls, and both isolated timeout controls. The product scope
selected and executed all 53 mutants: 40 caught, nine compiler-unviable,
four missed, zero timeout. The four survivors are division-to-remainder and
division-to-multiplication changes at the slowest allocation operation count
and byte-size normalization. The sparse allocation fixture deliberately
expects zero for its slowest sample, so those arithmetic changes were not
distinguished there. The existing nonzero slowest sample allocates ten
objects/bytes across two iterations; two literal 5.0 assertions protect that
contract independently while retaining the sparse scenario. The exact rerun
must confirm all four misses are resolved.
