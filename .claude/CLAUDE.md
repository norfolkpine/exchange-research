# Exchange Project Rules

## On Compiler Errors

- Always run `cargo build` after making changes to verify they compile
- If a build fails, read the full compiler error output carefully before attempting a fix
- Fix errors one at a time starting from the first error - later errors are often caused by earlier ones
- Do not guess at lifetime annotations or borrow checker fixes - reason through ownership and borrowing step by step
- If stuck on the same error after 2 attempts, stop and explain the problem to the user rather than thrashing
- Run `cargo clippy` after the build succeeds to catch warnings and style issues

## On Test Failures

- Read the full test output including the assertion message before attempting a fix
- Check if the test expectation is wrong before assuming the implementation is wrong
- Do not modify tests to make them pass unless the test itself is incorrect

## General

- Always `source "$HOME/.cargo/env"` before running cargo commands
- Prefer `cargo check` for quick validation when only verifying types/lifetimes
- Use `cargo test` to run the test suite after changes

## Workspace Rules

- Work on one crate at a time. Do not start Phase N+1 until Phase N compiles and passes all tests.
- Keep PRs/changes scoped to a single crate when possible.
- Run `cargo test --workspace` to verify the full suite after cross-crate changes.

dont use unwrap for production