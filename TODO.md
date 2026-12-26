Prefix: RUST
Next: 42
### RUST-40 · P2 · Qualify mutation testing for critical code

- **Area:** tests
- **Where:** src/benchmark/mod.rs; test suites; Makefile
- **Problem:** Unproven: the bounded median mutation trial does not qualify diff-based mutant selection or a retained mutation gate, and the previous test-work acceptance called for undispositioned critical-code survivors to be resolved.
- **Recommendation:** Qualify diff-based selection and timeouts on critical code, disposition survivors, and qualify a retained gate where the required tools are available; do not count missing gates or unconfirmed timeouts as passes.
- **Fix with:** test-audit
- **Effort:** M

### RUST-41 · P2 · Qualify the warm test suite cost comparison

- **Area:** tests
- **Where:** Makefile; AGENTS.md verification
- **Problem:** Unproven: the warm test suite cost comparison has not been measured on a qualified host, so the test cost budget has not been established.
- **Recommendation:** Compare warm suite costs on a host passing perf-gate-ready before and immediately after measurement, and assess the result against the observed spread.
- **Fix with:** benchmark-checklist
- **Effort:** M

### RUST-38 · P3 · Measure harness and allocation profiler overhead

- **Area:** benchmarks
- **Where:** benches/bench.rs; docs/timing.md
- **Problem:** The ignored controls time operations after runner calibration, not total per-sample harness cost, and the target does not install AllocProfiler. No matched profiler-on/off workload measures its cost or allocation growth; the historical macOS baselines do not supply this evidence.
- **Recommendation:** Add a checked representative consumer and matched profiler-on/off and per-sample controls; define completed work, scope and host-qualified interleaved comparisons before setting a budget.
- **Fix with:** refactor-benchmarks
- **Effort:** M

### RUST-39 · P3 · Qualify collector and baseline performance evidence

- **Area:** benchmarks
- **Where:** benches/bench.rs; src/bin/rustybench.rs; docs/reports.md
- **Problem:** Baseline collection records wall time but the existing target does not isolate CLI startup, collection, comparison or process-tree resource cost. The three historical macOS files do not share one inventory (two cover ordinary workloads, one covers ignored harness controls) and are not interleaved or qualified as budgets; raw process resources are not retained in baselines.
- **Recommendation:** Add a checked realistic report corpus and separate collector, diff and check workloads; measure process-tree resources and interleaved reference pairs with a host gate and attribution tools before proposing limits.
- **Fix with:** refactor-benchmarks
- **Effort:** M

