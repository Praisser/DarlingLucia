#[test]
fn skippable_after_steps_guards_barriers_queries_and_named_textures() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let has_barrier = AtomicBool::new(false);
    let queries = crate::query::OnList::default();
    assert!(super::skippable_after_steps_parts(&has_barrier, &queries, true));

    // Named texture prevents skipping.
    assert!(!super::skippable_after_steps_parts(&has_barrier, &queries, false));

    // Buffer/global barrier guards `skippable_after_steps` and clears on reset.
    has_barrier.store(true, Ordering::Relaxed);
    assert!(!super::skippable_after_steps_parts(&has_barrier, &queries, true));
    has_barrier.store(false, Ordering::Relaxed);
    assert!(super::skippable_after_steps_parts(&has_barrier, &queries, true));

    // Occlusion query activity guards `skippable_after_steps` and clears on query reset.
    queries.mark_touched_for_test();
    assert!(!super::skippable_after_steps_parts(&has_barrier, &queries, true));
    queries.reset_for_test();
    assert!(super::skippable_after_steps_parts(&has_barrier, &queries, true));
}

#[test]
fn skip_untouched_lists_flag_defaults_on_and_honors_zero_override() {
    use std::ffi::OsStr;

    if std::env::var_os("LARP_OPT_SKIP_UNTOUCHED_LISTS").is_none() {
        assert!(crate::perf_flags::opt_skip_untouched_lists());
    }
    assert!(crate::perf_flags::parse_default_on_flag(None));
    assert!(!crate::perf_flags::parse_default_on_flag(Some(OsStr::new("0"))));
    assert!(!crate::perf_flags::parse_default_on_flag(Some(OsStr::new("off"))));
    assert!(!crate::perf_flags::parse_default_on_flag(Some(OsStr::new("false"))));
}
