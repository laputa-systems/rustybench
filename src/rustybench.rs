use std::{borrow::Cow, cell::RefCell, fmt, time::Duration};

use regex_lite::Regex;

use crate::{
    Bencher,
    benchmark::BenchOptions,
    cli::OutputFormat,
    config::{
        Action, RunIgnored, SortingAttr,
        filter::{Filter, FilterSet},
    },
    counter::{BytesCount, BytesFormat, CharsCount, CyclesCount, IntoCounter, ItemsCount},
    entry::{AnyBenchEntry, BenchEntryRunner, EntryTree},
    report::{BenchmarkRecord, BenchmarkReport},
    time::timer_precision,
    tree_painter::{TreeColumn, TreePainter},
    util::{self, IntoRegex, thread::ThreadPool},
};

/// The benchmark runner.
#[derive(Default)]
pub struct Rustybench {
    action: Action,
    reverse_sort: bool,
    sorting_attr: SortingAttr,
    output_format: OutputFormat,
    bytes_format: BytesFormat,
    filters: FilterSet,
    run_ignored: RunIgnored,
    bench_options: BenchOptions<'static>,
}

pub(crate) struct SharedContext {
    pub action: Action,

    pub thread_pool: ThreadPool,
}

impl fmt::Debug for Rustybench {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Rustybench").finish_non_exhaustive()
    }
}

impl Rustybench {
    /// Perform the configured action.
    ///
    /// By default, this will be [`Rustybench::run_benches`].
    pub fn main(&self) {
        self.run_action(self.action);
    }

    /// Benchmark registered functions.
    pub fn run_benches(&self) {
        self.run_action(Action::Bench);
    }

    /// Test registered functions as if the `--test` flag was used.
    ///
    /// Unlike [`Rustybench::run_benches`], this runs each benchmarked function only
    /// once.
    pub fn test_benches(&self) {
        self.run_action(Action::Test);
    }

    /// Print registered functions as if the `--list` flag was used.
    pub fn list_benches(&self) {
        self.run_action(Action::List);
    }

    /// Returns `true` if an entry at the given path should be considered for
    /// running.
    ///
    /// This does not take into account `entry.ignored` because that is handled
    /// separately.
    fn filter(&self, entry_path: &str) -> bool {
        self.filters.is_match(entry_path)
    }

    pub(crate) fn should_ignore(&self, ignored: bool) -> bool {
        !self.run_ignored.should_run(ignored)
    }

    pub(crate) fn run_action(&self, action: Action) {
        if let Err(error) = self.try_run_action(action) {
            eprintln!("rustybench: {error}");
            std::process::exit(2);
        }
    }

    fn try_run_action(&self, action: Action) -> Result<(), String> {
        let group_entries = &crate::entry::GROUP_ENTRIES;

        let generic_bench_entries = group_entries.iter().flat_map(|group| {
            group
                .generic_benches_iter()
                .map(AnyBenchEntry::GenericBench)
        });

        let bench_entries = crate::entry::BENCH_ENTRIES
            .iter()
            .map(AnyBenchEntry::Bench)
            .chain(generic_bench_entries);

        let mut tree = EntryTree::from_benches(bench_entries);

        for group in group_entries.iter() {
            EntryTree::insert_group(&mut tree, group);
        }

        EntryTree::retain(&mut tree, &self.bench_options, |entry_path| self.filter(entry_path));

        if tree.is_empty() {
            self.print_report(action, Vec::new());
            return Ok(());
        }

        // When run under `cargo-nextest`, it provides `--list --format terse`.
        if action.is_list_terse() {
            self.run_tree_list(&tree, None, "");
            return Ok(());
        }

        EntryTree::sort_by_attr(&mut tree, self.sorting_attr, self.reverse_sort);

        if action.is_bench() {
            eprintln!("Timer precision: {}", timer_precision());
        }

        let shared_context = SharedContext {
            action,
            thread_pool: ThreadPool::new(),
        };

        let column_widths = if action.is_bench() {
            TreeColumn::ALL.map(|column| {
                if column.is_last() {
                    0
                } else {
                    EntryTree::common_column_width(&tree, column)
                }
            })
        } else {
            [0; TreeColumn::COUNT]
        };

        let tree_painter = RefCell::new(TreePainter::new(
            EntryTree::max_name_span(&tree, 0),
            column_widths,
            self.output_format != OutputFormat::Json,
        ));

        let mut report = Vec::new();
        self.run_tree(
            action,
            &tree,
            &shared_context,
            None,
            &tree_painter,
            &mut report,
            "",
        )?;

        self.print_report(action, report);
        Ok(())
    }

    fn print_report(&self, action: Action, report: Vec<BenchmarkRecord>) {
        if self.output_format == OutputFormat::Json && action.is_bench() {
            println!(
                "{}",
                deser_json::to_string(&BenchmarkReport::new(report))
                    .expect("benchmark report serializes")
            );
        }
    }

    fn run_tree_list(
        &self,
        tree: &[EntryTree],
        parent_options: Option<&BenchOptions>,
        parent_path: &str,
    ) {
        let mut full_path = String::with_capacity(parent_path.len());

        for child in tree {
            let child_options = child.bench_options();

            let options: BenchOptions;
            let options: Option<&BenchOptions> = match (parent_options, child_options) {
                (None, None) => None,
                (Some(options), None) | (None, Some(options)) => Some(options),
                (Some(parent_options), Some(child_options)) => {
                    options = child_options.overwrite(parent_options);
                    Some(&options)
                }
            };

            full_path.clear();

            if !parent_path.is_empty() {
                full_path.push_str(parent_path);
                full_path.push_str("::");
            }

            full_path.push_str(child.display_name());

            match child {
                EntryTree::Leaf { args, .. } => {
                    let merged: BenchOptions;
                    let merged: &BenchOptions = match options {
                        None => &self.bench_options,
                        Some(options) => {
                            merged = self.bench_options.overwrite(options);
                            &merged
                        }
                    };

                    if self.should_ignore(merged.ignore.unwrap_or_default()) {
                        continue;
                    }

                    let print_path = |path: &str| {
                        for (_, name) in merged.thread_names(path) {
                            if self.filter(&name) {
                                println!("{name}: benchmark");
                            }
                        }
                    };
                    match args {
                        None => print_path(&full_path),
                        Some(args) => {
                            for arg in args {
                                print_path(&format!("{full_path}::{arg}"))
                            }
                        }
                    }
                }
                EntryTree::Parent { children, .. } => {
                    self.run_tree_list(children, options, &full_path)
                }
            }
        }
    }

    fn run_tree(
        &self,
        action: Action,
        tree: &[EntryTree],
        shared_context: &SharedContext,
        parent_options: Option<&BenchOptions>,
        tree_painter: &RefCell<TreePainter>,
        report: &mut Vec<BenchmarkRecord>,
        parent_path: &str,
    ) -> Result<(), String> {
        for (i, child) in tree.iter().enumerate() {
            let is_last = i == tree.len() - 1;

            let name = child.display_name();

            let child_options = child.bench_options();

            let options: BenchOptions;
            let options: Option<&BenchOptions> = match (parent_options, child_options) {
                (None, None) => None,
                (Some(options), None) | (None, Some(options)) => Some(options),
                (Some(parent_options), Some(child_options)) => {
                    options = child_options.overwrite(parent_options);
                    Some(&options)
                }
            };

            match child {
                EntryTree::Leaf { entry, args, .. } => self.run_bench_entry(
                    action,
                    *entry,
                    name,
                    args.as_deref(),
                    shared_context,
                    options,
                    tree_painter,
                    is_last,
                    report,
                    parent_path,
                )?,
                EntryTree::Parent { children, .. } => {
                    tree_painter.borrow_mut().start_parent(name, is_last);

                    self.run_tree(
                        action,
                        children,
                        shared_context,
                        options,
                        tree_painter,
                        report,
                        &join_path(parent_path, name),
                    )?;

                    tree_painter.borrow_mut().finish_parent();
                }
            }
        }
        Ok(())
    }

    fn run_bench_entry(
        &self,
        action: Action,
        bench_entry: AnyBenchEntry,
        entry_display_name: &str,
        bench_arg_names: Option<&[&&str]>,
        shared_context: &SharedContext,
        entry_options: Option<&BenchOptions>,
        tree_painter: &RefCell<TreePainter>,
        is_last_entry: bool,
        report: &mut Vec<BenchmarkRecord>,
        parent_path: &str,
    ) -> Result<(), String> {
        use crate::benchmark::BenchContext;

        let report_prefix = join_path(parent_path, entry_display_name);

        let options: BenchOptions;
        let options: &BenchOptions = match entry_options {
            None => &self.bench_options,
            Some(entry_options) => {
                options = self.bench_options.overwrite(entry_options);
                &options
            }
        };

        if self.should_ignore(options.ignore.unwrap_or_default()) {
            tree_painter
                .borrow_mut()
                .ignore_leaf(entry_display_name, is_last_entry);
            return Ok(());
        }

        if action.is_list() {
            let mut tree_painter = tree_painter.borrow_mut();
            tree_painter.start_leaf(entry_display_name, is_last_entry);
            tree_painter.finish_empty_leaf();
            return Ok(());
        }

        let mut run_bench = |bench_display_name: &str,
                             is_last_bench: bool,
                             report_name: &str,
                             with_bencher: &dyn Fn(Bencher)| -> Result<(), String> {
            let mut threads = options.thread_names(report_name);
            let has_thread_branches = threads.len() > 1;
            threads.retain(|(_, name)| self.filter(name));
            if threads.is_empty() {
                return Ok(());
            }
            if has_thread_branches {
                tree_painter
                    .borrow_mut()
                    .start_parent(bench_display_name, is_last_bench);
            } else {
                tree_painter
                    .borrow_mut()
                    .start_leaf(bench_display_name, is_last_bench);
            }

            for (i, (thread_count, report_name)) in threads.iter().enumerate() {
                let thread_count = *thread_count;
                let is_last_thread_count = if has_thread_branches {
                    i == threads.len() - 1
                } else {
                    is_last_bench
                };

                if has_thread_branches {
                    tree_painter
                        .borrow_mut()
                        .start_leaf(&format!("t={thread_count}"), is_last_thread_count);
                }

                let mut bench_context = BenchContext::new(shared_context, options, thread_count)
                    .map_err(|error| format!("{report_name}: {error}"))?;
                with_bencher(Bencher::new(&mut bench_context));

                if !bench_context.did_run {
                    if action.is_bench() {
                        return Err(format!("{report_name}: no benchmark function registered"));
                    }
                    eprintln!(
                        "warning: No benchmark function registered for '{bench_display_name}'"
                    );
                }

                let should_compute_stats =
                    bench_context.did_run && shared_context.action.is_bench();

                if should_compute_stats {
                    let stats = bench_context.compute_stats()
                        .map_err(|error| format!("{report_name}: {error}"))?;
                    if self.output_format == OutputFormat::Json {
                        report.push(BenchmarkRecord::from_stats(report_name, &stats));
                    }

                    tree_painter.borrow_mut().finish_leaf(
                        is_last_thread_count,
                        &stats,
                        self.bytes_format,
                    );
                } else {
                    tree_painter.borrow_mut().finish_empty_leaf();
                }
            }

            if has_thread_branches {
                tree_painter.borrow_mut().finish_parent();
            }
            Ok(())
        };

        match bench_entry.bench_runner() {
            BenchEntryRunner::Plain(bench) => {
                run_bench(entry_display_name, is_last_entry, &report_prefix, bench)
            }

            BenchEntryRunner::Args(bench_runner) => {
                tree_painter
                    .borrow_mut()
                    .start_parent(entry_display_name, is_last_entry);

                let bench_runner = bench_runner();
                let orig_arg_names = bench_runner.arg_names();
                let bench_arg_names = bench_arg_names.unwrap_or_default();

                for (i, &arg_name) in bench_arg_names.iter().enumerate() {
                    let is_last_arg = i == bench_arg_names.len() - 1;
                    let arg_index = util::slice_ptr_index(orig_arg_names, arg_name);

                    run_bench(
                        arg_name,
                        is_last_arg,
                        &format!("{report_prefix}::{arg_name}"),
                        &|bencher| {
                            bench_runner.bench(bencher, arg_index);
                        },
                    )?;
                }

                tree_painter.borrow_mut().finish_parent();
                Ok(())
            }
        }
    }
}

fn join_path(parent_path: &str, name: &str) -> String {
    if parent_path.is_empty() {
        name.to_owned()
    } else {
        format!("{parent_path}::{name}")
    }
}

/// Configuration options.
impl Rustybench {
    /// Creates an instance with options set by parsing CLI arguments.
    pub fn from_args() -> Self {
        Self::default().config_with_args()
    }

    /// Sets options by parsing CLI arguments.
    ///
    /// This may override any previously-set options.
    #[must_use]
    pub fn config_with_args(mut self) -> Self {
        let options = match crate::cli::parse() {
            Ok(options) => options,
            Err(error) => {
                eprintln!("rustybench: {error}");
                std::process::exit(2);
            }
        };
        let is_exact = options.exact;

        {
            let parse_filter = |filter: String| -> Filter {
                if is_exact {
                    Filter::Exact(filter)
                } else {
                    Filter::Regex(Regex::new(&filter).unwrap_or_else(|error| {
                        eprintln!("rustybench: invalid filter {filter:?}: {error}");
                        std::process::exit(2);
                    }))
                }
            };

            let inclusive_filters = options.filters;
            let exclusive_filters = options.skips;

            self.filters.reserve_exact({
                let inclusive_count = inclusive_filters.len();
                let exclusive_count = exclusive_filters.len();

                inclusive_count + exclusive_count
            });

            for filter in inclusive_filters {
                self.filters.include(parse_filter(filter));
            }

            for filter in exclusive_filters {
                self.filters.exclude(parse_filter(filter));
            }
        }

        self.action = if options.list {
            if options.format == OutputFormat::Terse {
                Action::ListTerse
            } else {
                Action::List
            }
        } else if options.test || !options.bench {
            // Either of:
            // `cargo bench -- --test`
            // `cargo test --benches`
            Action::Test
        } else {
            Action::Bench
        };

        if options.ignored {
            self.run_ignored = RunIgnored::Only;
        } else if options.include_ignored {
            self.run_ignored = RunIgnored::Yes;
        }

        if let Some(sorting_attr) = options.sortr {
            self.reverse_sort = true;
            self.sorting_attr = sorting_attr;
        } else if let Some(sorting_attr) = options.sort {
            self.reverse_sort = false;
            self.sorting_attr = sorting_attr;
        }

        if let Some(sample_count) = options.sample_count {
            self.bench_options.sample_count = Some(sample_count);
        }

        if let Some(sample_size) = options.sample_size {
            self.bench_options.sample_size = Some(sample_size);
        }

        if let Some(mut threads) = options.threads {
            threads.sort_unstable();
            threads.dedup();
            self.bench_options.threads = Some(Cow::Owned(threads));
        }

        if let Some(crate::config::ParsedSeconds(min_time)) = options.min_time {
            self.bench_options.min_time = Some(min_time);
        }

        if let Some(crate::config::ParsedSeconds(max_time)) = options.max_time {
            self.bench_options.max_time = Some(max_time);
        }

        if let Some(skip_ext_time) = options.skip_ext_time {
            self.bench_options.skip_ext_time = Some(skip_ext_time);
        }

        if let Some(count) = options.items_count {
            self.counter_mut(ItemsCount::new(count));
        }

        if let Some(count) = options.bytes_count {
            self.counter_mut(BytesCount::new(count));
        }

        if let Some(bytes_format) = options.bytes_format {
            self.bytes_format = bytes_format;
        }

        if let Some(count) = options.chars_count {
            self.counter_mut(CharsCount::new(count));
        }

        if let Some(count) = options.cycles_count {
            self.counter_mut(CyclesCount::new(count));
        }

        self.output_format = options.format;

        self
    }

    /// Also run benchmarks marked [`#[ignore]`](https://doc.rust-lang.org/reference/attributes/testing.html#the-ignore-attribute).
    ///
    /// This option is equivalent to the `--include-ignored` CLI argument.
    #[must_use]
    pub fn run_ignored(mut self) -> Self {
        self.run_ignored = RunIgnored::Yes;
        self
    }

    /// Only run benchmarks marked [`#[ignore]`](https://doc.rust-lang.org/reference/attributes/testing.html#the-ignore-attribute).
    ///
    /// This option is equivalent to the `--ignored` CLI argument.
    #[must_use]
    pub fn run_only_ignored(mut self) -> Self {
        self.run_ignored = RunIgnored::Only;
        self
    }

    /// Skips benchmarks that match `filter` as a regular expression pattern.
    ///
    /// This option is equivalent to the `--skip filter` CLI argument, without
    /// `--exact`.
    ///
    /// # Examples
    ///
    /// This method is commonly used with a [`&str`](prim@str) or [`String`]:
    ///
    /// ```
    /// # use rustybench::Rustybench;
    /// let filter = "(add|sub)";
    /// let rustybench = Rustybench::default().skip_regex(filter);
    /// ```
    ///
    /// A pre-built [`Regex`] can also be provided:
    ///
    /// ```
    /// # use rustybench::Rustybench;
    /// let filter = regex_lite::Regex::new("(add|sub)").unwrap();
    /// let rustybench = Rustybench::default().skip_regex(filter);
    /// ```
    ///
    /// Calling this repeatedly will add multiple skip filters:
    ///
    /// ```
    /// # use rustybench::Rustybench;
    /// let rustybench = Rustybench::default()
    ///     .skip_regex("(add|sub)")
    ///     .skip_regex("collections.*default");
    /// ```
    ///
    /// # Panics
    ///
    /// Panics if `filter` is a string and [`Regex::new`] fails.
    #[must_use]
    #[track_caller]
    pub fn skip_regex(mut self, filter: impl IntoRegex) -> Self {
        self.filters.exclude(Filter::Regex(filter.into_regex()));
        self
    }

    /// Skips benchmarks that exactly match `filter`.
    ///
    /// This option is equivalent to the `--skip filter --exact` CLI arguments.
    ///
    /// # Examples
    ///
    /// This method is commonly used with a [`&str`](prim@str) or [`String`]:
    ///
    /// ```
    /// # use rustybench::Rustybench;
    /// let filter = "arithmetic::add";
    /// let rustybench = Rustybench::default().skip_exact(filter);
    /// ```
    ///
    /// Calling this repeatedly will add multiple skip filters:
    ///
    /// ```
    /// # use rustybench::Rustybench;
    /// let rustybench = Rustybench::default()
    ///     .skip_exact("arithmetic::add")
    ///     .skip_exact("collections::vec::default");
    /// ```
    #[must_use]
    pub fn skip_exact(mut self, filter: impl Into<String>) -> Self {
        self.filters.exclude(Filter::Exact(filter.into()));
        self
    }

    /// Sets the number of sampling iterations.
    ///
    /// This option is equivalent to the `--sample-count` CLI argument.
    ///
    /// If a benchmark enables [`threads`](macro@crate::bench#threads), sample
    /// count becomes a multiple of the number of threads. This is because each
    /// thread operates over the same sample size to ensure there are always N
    /// competing threads doing the same amount of work.
    #[inline]
    pub fn sample_count(mut self, count: u32) -> Self {
        self.bench_options.sample_count = Some(count);
        self
    }

    /// Sets the number of iterations inside a single sample.
    ///
    /// This option is equivalent to the `--sample-size` CLI argument.
    #[inline]
    pub fn sample_size(mut self, count: u32) -> Self {
        self.bench_options.sample_size = Some(count);
        self
    }

    /// Run across multiple threads.
    ///
    /// This enables you to measure contention on [atomics and
    /// locks](std::sync). A value of 0 indicates [available
    /// parallelism](std::thread::available_parallelism).
    ///
    /// This option is equivalent to the `--threads` CLI argument or
    /// `RUSTYBENCH_THREADS` environment variable.
    #[inline]
    pub fn threads<T>(mut self, threads: T) -> Self
    where
        T: IntoIterator<Item = usize>,
    {
        self.bench_options.threads = {
            let mut threads: Vec<usize> = threads.into_iter().collect();
            threads.sort_unstable();
            threads.dedup();
            Some(Cow::Owned(threads))
        };
        self
    }

    /// Sets the time floor for benchmarking a function.
    ///
    /// This option is equivalent to the `--min-time` CLI argument.
    #[inline]
    pub fn min_time(mut self, time: Duration) -> Self {
        self.bench_options.min_time = Some(time);
        self
    }

    /// Sets the time ceiling for benchmarking a function.
    ///
    /// This option is equivalent to the `--max-time` CLI argument.
    #[inline]
    pub fn max_time(mut self, time: Duration) -> Self {
        self.bench_options.max_time = Some(time);
        self
    }

    /// When accounting for `min_time` or `max_time`, skip time external to
    /// benchmarked functions.
    ///
    /// This option is equivalent to the `--skip-ext-time` CLI argument.
    #[inline]
    pub fn skip_ext_time(mut self, skip: bool) -> Self {
        self.bench_options.skip_ext_time = Some(skip);
        self
    }
}

/// Use [`Counter`s](crate::counter::Counter) to get throughput across all
/// benchmarks.
impl Rustybench {
    #[inline]
    fn counter_mut<C: IntoCounter>(&mut self, counter: C) -> &mut Self {
        self.bench_options.counters.insert(counter);
        self
    }

    /// Counts the number of values processed.
    #[inline]
    pub fn counter<C: IntoCounter>(mut self, counter: C) -> Self {
        self.counter_mut(counter);
        self
    }

    /// Sets the number of items processed.
    ///
    /// This option is equivalent to the `--items-count` CLI argument or
    /// `RUSTYBENCH_ITEMS_COUNT` environment variable.
    #[inline]
    pub fn items_count<C: Into<ItemsCount>>(self, count: C) -> Self {
        self.counter(count.into())
    }

    /// Sets the number of bytes processed.
    ///
    /// This option is equivalent to the `--bytes-count` CLI argument or
    /// `RUSTYBENCH_BYTES_COUNT` environment variable.
    #[inline]
    pub fn bytes_count<C: Into<BytesCount>>(self, count: C) -> Self {
        self.counter(count.into())
    }

    /// Determines how [`BytesCount`] is scaled in benchmark outputs.
    ///
    /// This option is equivalent to the `--bytes-format` CLI argument or
    /// `RUSTYBENCH_BYTES_FORMAT` environment variable.
    #[inline]
    pub fn bytes_format(mut self, format: BytesFormat) -> Self {
        self.bytes_format = format;
        self
    }

    /// Sets the number of bytes processed.
    ///
    /// This option is equivalent to the `--chars-count` CLI argument or
    /// `RUSTYBENCH_CHARS_COUNT` environment variable.
    #[inline]
    pub fn chars_count<C: Into<CharsCount>>(self, count: C) -> Self {
        self.counter(count.into())
    }

    /// Sets the number of cycles processed, displayed as Hertz.
    ///
    /// This option is equivalent to the `--cycles-count` CLI argument or
    /// `RUSTYBENCH_CYCLES_COUNT` environment variable.
    #[inline]
    pub fn cycles_count<C: Into<CyclesCount>>(self, count: C) -> Self {
        self.counter(count.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static ZERO_BUDGET_CALLS: AtomicUsize = AtomicUsize::new(0);

    #[crate::bench(crate = crate, ignore, sample_count = 0, sample_size = 0, max_time = 0)]
    fn zero_budget_body() {
        ZERO_BUDGET_CALLS.fetch_add(1, Ordering::SeqCst);
    }

    #[test]
    #[ignore]
    fn zero_budget_probe() {
        let mode = std::env::var("RUSTYBENCH_PROBE_BUDGET").unwrap();
        let mut runner = Rustybench::default().run_only_ignored();
        runner.filters.include(Filter::Regex(Regex::new("zero_budget_body$").unwrap()));
        runner.output_format = OutputFormat::Json;
        runner = match mode.as_str() {
            "count" => runner.sample_count(0).sample_size(1).max_time(Duration::from_secs(1)),
            "size" => runner.sample_count(1).sample_size(0).max_time(Duration::from_secs(1)),
            "time" => runner.sample_count(1).sample_size(1).max_time(Duration::ZERO),
            "test" | "attribute" => runner,
            _ => unreachable!(),
        };
        if mode == "test" {
            runner.test_benches();
            assert_eq!(ZERO_BUDGET_CALLS.load(Ordering::SeqCst), 1);
        } else {
            runner.run_benches();
        }
    }

    #[test]
    fn zero_budgets_fail_timed_runs_and_execute_test_bodies_once() {
        for (mode, expected) in [("count", "sample count"), ("size", "sample size"), ("time", "maximum time"), ("attribute", "sample count"), ("test", "")] {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "rustybench::tests::zero_budget_probe", "--ignored", "--nocapture"])
                .env("RUSTYBENCH_PROBE_BUDGET", mode).output().unwrap();
            if mode == "test" {
                assert!(output.status.success(), "{output:?}");
            } else {
                assert_eq!(output.status.code(), Some(2), "{output:?}");
                assert!(String::from_utf8_lossy(&output.stderr).contains(expected), "{output:?}");
                assert!(!String::from_utf8_lossy(&output.stdout).contains("\"schema\""));
            }
        }
    }

    #[test]
    #[ignore]
    fn collision_output_probe() {
        let mut runner = Rustybench::default()
            .run_only_ignored()
            .sample_count(1)
            .sample_size(1);
        runner.filters.include(Filter::Regex(Regex::new("colliding_types").unwrap()));
        match std::env::var("RUSTYBENCH_PROBE_FORMAT").unwrap().as_str() {
            "terse" => runner.run_action(Action::ListTerse),
            "human" => runner.run_benches(),
            "json" => {
                // libtest may print the test name and progress marker without
                // a newline. Keep the actual report on its own line in this probe.
                println!();
                runner.output_format = OutputFormat::Json;
                runner.run_benches();
            }
            _ => unreachable!(),
        }
    }

    #[test]
    fn resolved_type_identities_survive_runner_output() {
        let output = |format| {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "rustybench::tests::collision_output_probe", "--ignored", "--nocapture"])
                .env("RUSTYBENCH_PROBE_FORMAT", format)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            String::from_utf8(output.stdout).unwrap()
        };
        let listed: Vec<String> = output("terse")
            .lines()
            .filter_map(|line| line.strip_suffix(": benchmark").map(str::to_owned))
            .collect();
        assert_eq!(listed.len(), 2);
        assert_ne!(listed[0], listed[1]);
        let json = output("json");
        let report: BenchmarkReport = json.lines()
            .find_map(|line| deser_json::from_str(line).ok())
            .unwrap();
        let mut names: Vec<_> = report.benchmarks.iter().map(|record| record.name.clone()).collect();
        let mut listed = listed;
        names.sort();
        listed.sort();
        assert_eq!(names, listed);
        let human = output("human");
        assert!(human.contains("collision_a::Widget"), "{human}");
        assert!(human.contains("collision_b::Widget"), "{human}");
    }
}
