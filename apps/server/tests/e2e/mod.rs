//! End-to-end tests module
//!
//! Contains tests that use the real Sentry SDK to send events to Rustrak.

#[cfg(all(feature = "sqlite", unix))]
mod bootstrap_file_test;
#[cfg(all(feature = "sqlite", unix))]
mod crash_test;
#[cfg(all(feature = "sqlite", unix))]
mod sentry_cli_test;
mod sentry_sdk_test;
// The merge's own SQL differs by backend (row locks, upserts): its tests run
// here too, the one suite CI builds against PostgreSQL.
#[cfg(feature = "postgres")]
#[path = "../integration/issue_merge_test.rs"]
mod issue_merge_test;
#[cfg(feature = "postgres")]
#[path = "../integration/issue_unmerge_test.rs"]
mod issue_unmerge_test;
