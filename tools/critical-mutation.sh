#!/bin/bash
# Bounded mutation qualification of the timing/allocation/counter aggregation
# boundary. The ordinary suite remains responsible for all other behavior.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
base=${1:?usage: critical-mutation.sh BASE}
[[ "$base" =~ ^[0-9a-f]{40}$ ]]
git cat-file -e "$base^{commit}"
root=$PWD
mkdir -p .work/tmp .work/critical-mutations
work=$(mktemp -d "$root/.work/critical-mutations/run.XXXXXXXX")
export TMPDIR="$root/.work/tmp"
printf '\n.work/\n' >> "$(git rev-parse --git-path info/exclude)"
printf 'base: %s; head: %s\n' "$base" "$(git rev-parse HEAD)"
cargo mutants --version
rustc -vV
printf 'target: %s\n' "${CARGO_BUILD_TARGET:-native}"

# Portable critical arithmetic: no full-package sweep. Gate/test inputs select
# this fixed contract; production-only changes select its actual changed lines.
files=(src/benchmark/mod.rs src/stats/sample.rs src/util/mod.rs)
args=(--gitignore true)
for path in "${files[@]}"; do args+=(--file "$path"); done
args+=(--re 'compute_stats|slice_middle|SampleCollection::(iter_count|total_duration|sorted_samples)')
whole=0
production=0
git diff --no-renames --name-status -z "$base"...HEAD > "$work/changed-paths.bin"
while IFS= read -r -d '' status && IFS= read -r -d '' path; do
    case "$path" in
        src/benchmark/mod.rs|src/stats/sample.rs|src/util/mod.rs)
            test "$status" != D
            printf 'production: %s\n' "$path"
            production=1
            ;;
        src/benchmark/tests.rs|Cargo.toml|Cargo.lock|rust-toolchain.toml|.cargo/*|.github/tools.lock.json|.github/workflows/critical-mutation.yml|tools/critical-mutation.sh)
            printf 'critical input: %s\n' "$path"
            whole=1
            ;;
        *.md|.github/workflows/actions.lock)
            printf 'irrelevant: %s\n' "$path"
            ;;
        *)
            printf 'outside this bounded statistics contract: %s\n' "$path"
            ;;
    esac
done < "$work/changed-paths.bin"
if [ "$whole" = 0 ] && [ "$production" = 0 ]; then
    printf 'No relevant critical statistics changes.\n'
    exit 0
fi

cargo mutants "${args[@]}" --list --json > "$work/critical.json"
jq -e 'type == "array" and length > 0' "$work/critical.json"
jq -r '.[].name' "$work/critical.json" | LC_ALL=C sort > "$work/critical.txt"

families=(compute_stats slice_middle iter_count total_duration sorted_samples)
for family in "${families[@]}"; do
    count=$(grep -Ec "(::| in |replace )${family}([ <]|$)" "$work/critical.txt") || {
        printf 'Critical function has no enumerated mutants: %s\n' "$family" >&2
        exit 1
    }
    printf 'critical family %s: %s mutants\n' "$family" "$count"
done

# Positive and negative real-tool diff controls. The old line is a deliberate
# arithmetic fault, the added line is the exact source preimage being qualified.
line=$(grep -nF 'picos: sum / median_samples.len() as u128,' src/benchmark/mod.rs | cut -d: -f1)
[[ "$line" =~ ^[0-9]+$ ]]
actual=$(sed -n "${line}p" src/benchmark/mod.rs)
old=${actual/ \/ / \* }
test "$old" != "$actual"
make_diff() {
    printf 'diff --git a/src/benchmark/mod.rs b/src/benchmark/mod.rs\n--- a/src/benchmark/mod.rs\n+++ b/src/benchmark/mod.rs\n@@ -%s +%s @@\n-%s\n+%s\n' "$line" "$line" "$old" "$1"
}
make_diff "$actual" > "$work/diff-positive.patch"
cargo mutants "${args[@]}" --in-diff "$work/diff-positive.patch" --list --json > "$work/diff-positive.json"
jq -r '.[].name' "$work/diff-positive.json" | LC_ALL=C sort > "$work/diff-positive.txt"
# A whole-function replacement starts earlier but overlaps this line;
# use actual mutation spans, not the line number embedded in the name.
jq -r --argjson line "$line" '
    .[] | select(.file == "src/benchmark/mod.rs" and
        .span.start.line <= $line and .span.end.line >= $line) | .name
' "$work/critical.json" | LC_ALL=C sort > "$work/diff-expected.txt"
test -s "$work/diff-expected.txt"
cmp "$work/diff-positive.txt" "$work/diff-expected.txt"
test "$(wc -l < "$work/diff-positive.txt")" -lt "$(wc -l < "$work/critical.txt")"

make_diff "$actual /* mismatched receipt */" > "$work/diff-negative.patch"
status=0
cargo mutants "${args[@]}" --in-diff "$work/diff-negative.patch" --list --json > "$work/diff-negative.json" 2> "$work/diff-negative.log" || status=$?
test "$status" = 5

# Select real PR changes if present. When tests or gate inputs changed, their
# critical scope contains the changed-line subset; take that exact union.
if [ "$production" = 1 ]; then
    git diff --no-renames --unified=0 "$base"...HEAD -- "${files[@]}" > "$work/pr.patch"
    cargo mutants "${args[@]}" --in-diff "$work/pr.patch" --list --json > "$work/pr.json"
    jq -r '.[].name' "$work/pr.json" | LC_ALL=C sort > "$work/pr.txt"
    if [ -n "$(LC_ALL=C comm -23 "$work/pr.txt" "$work/critical.txt")" ]; then
        printf 'Changed-line selection is outside the critical inventory.\n' >&2
        exit 1
    fi
    if [ ! -s "$work/pr.txt" ]; then
        printf 'No critical changed-line mutants; qualify the bounded critical contract instead.\n'
        whole=1
    fi
fi
run_args=("${args[@]}")
if [ "$whole" = 0 ] && [ "$production" = 1 ]; then
    run_args+=(--in-diff "$work/pr.patch")
fi
cargo mutants "${run_args[@]}" --list --json > "$work/selected.json"
jq -r '.[].name' "$work/selected.json" | LC_ALL=C sort > "$work/selected.txt"
test -s "$work/selected.txt"
if [ "$whole" = 1 ]; then cmp "$work/critical.txt" "$work/selected.txt"; fi
for family in "${families[@]}"; do
    count=$(grep -Ec "(::| in |replace )${family}([ <]|$)" "$work/selected.txt") || count=0
    printf 'selected family %s: %s mutants\n' "$family" "$count"
done

# Real timeout control: a tiny standalone native crate, with one mutant that
# changes a completion predicate and thus hangs its only test. This control
# must fail with cargo-mutants' Timeout outcome at both bounds, not a build
# failure or a missing result. It is never counted in product outcomes.
fixture="$work/timeout-control"
mkdir -p "$fixture/src"
cat > "$fixture/Cargo.toml" <<'TOML'
[package]
name = "mutation-timeout-control"
version = "0.0.0"
edition = "2024"

[workspace]
TOML
cat > "$fixture/src/lib.rs" <<'RUST'
pub fn complete(value: u8) -> bool {
    value == 1
}

#[cfg(test)]
mod tests {
    #[test]
    fn completion() {
        while !super::complete(1) {
            std::hint::spin_loop();
        }
    }
}
RUST
(
    cd "$fixture"
    git init -q
    cargo generate-lockfile --offline
    git add Cargo.toml Cargo.lock src/lib.rs
    timeout_args=(--file src/lib.rs --re 'replace == with != in complete$')
    cargo mutants "${timeout_args[@]}" --list --json > "$work/timeout-selected.json"
    jq -e 'length == 1' "$work/timeout-selected.json"
    identity=$(jq -r '.[0].name' "$work/timeout-selected.json")
    for seconds in 2 5; do
        out="$work/timeout-$seconds"
        mkdir "$out"
        result=0
        cargo mutants "${timeout_args[@]}" --baseline run --jobs 1 --timeout "$seconds" --build-timeout 120 --output "$out" -- --locked --offline --lib || result=$?
        test "$result" = 3
        jq -e --arg identity "$identity" '
            .total_mutants == 1 and .timeout == 1 and .caught == 0 and .missed == 0 and .unviable == 0 and
            ([.outcomes[] | select(.scenario == "Baseline" and .summary == "Success")] | length) == 1 and
            ([.outcomes[] | select(.summary == "Timeout") | .scenario.Mutant.name] == [$identity])
        ' "$out/mutants.out/outcomes.json"
        logfile=$(jq -r '.outcomes[] | select(.summary == "Timeout") | .log_path' "$out/mutants.out/outcomes.json")
        [[ "$logfile" == log/* && "$logfile" != *..* ]]
        grep -F 'running 1 test' "$out/mutants.out/$logfile"
    done
)

# Baseline and every selected actual product mutant use the existing library
# tests, with serial fail-fast to surface real assertion failures promptly.
mkdir "$work/product"
result=0
timeout --kill-after=10s 420s cargo mutants "${run_args[@]}" --baseline run --jobs 2 --timeout 25 --build-timeout 180 --output "$work/product" -- --locked --lib -- -Zunstable-options --fail-fast --test-threads=1 || result=$?
out="$work/product/mutants.out"
jq -r '.outcomes[] | select(.scenario != "Baseline") | .scenario.Mutant.name' "$out/outcomes.json" | LC_ALL=C sort > "$work/observed.txt"
cmp "$work/selected.txt" "$work/observed.txt"
jq '{total_mutants,caught,missed,unviable,timeout}' "$out/outcomes.json"
jq -e --argjson count "$(wc -l < "$work/selected.txt")" '
    .total_mutants == $count and .total_mutants == (.caught + .missed + .unviable + .timeout) and
    ([.outcomes[] | select(.scenario == "Baseline" and .summary == "Success")] | length) == 1 and
    .caught > 0 and .missed == 0 and .timeout == 0
' "$out/outcomes.json"
test "$result" = 0
