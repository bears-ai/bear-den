//! Postgres-backed tests for collaborative page bodies. They skip silently without
//! `TEST_DATABASE_URL`/`DATABASE_URL`, like the rest of the Cabinet service tests.
mod compaction;
mod lifecycle;
mod routing;
mod support;
